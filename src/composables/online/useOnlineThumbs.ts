/**
 * 在线页的封面图缓存。
 *
 * 本地优先，零网络：
 * 1. 一次 invoke 批量问 Rust 本地有没有对应 jpg；
 * 2. 有就转成 asset: URL 直接渲染；
 * 3. 缺的交给 Rust 后台线程下载，下完通过 `online://images-ready` 事件推回来再补 UI。
 *
 * 组件内部临时状态（不需要跨页面共享）：`localThumbs` / `requested`。
 */
import { reactive } from "vue";
import { assetUrl, fetchImages, localImagesDetailed, type LocalImage } from "../../online/images";
import { isNetworkError } from "../../online/networkError";
import type { OnlineMod } from "../../online/types";

/** 一次最多排队补多少张封面（剩下的等下一次滚动 / 列表变化） */
const IMAGE_BATCH = 60;

export function useOnlineThumbs() {
  /** 本地封面映射（modId → asset URL），命中就直接读本机 jpg，零网络 */
  const localThumbs = reactive<Record<number, string>>({});
  /** 本地封面缓存记录的原始 URL（modId → url）；旧缓存无边车元数据时为 null */
  const localThumbUrls = reactive<Record<number, string | null>>({});
  /** 本次会话已排队下载过的 modId：避免每次重渲染都重复排队 */
  const requested = new Set<number>();
  /** 已确认有效的详情封面 URL（modId → url）：与列表 thumbnail 并列作为缓存复用可信来源 */
  const detailCoverUrls = reactive<Record<number, string>>({});
  /**
   * 本地缓存是否已经查过。未查完前不能把官网 URL 交给 <img>：
   * 否则已缓存的封面会先被浏览器发起一次网络请求，本地查询回来后才替换，
   * 表现为“缓存命中仍下载 / 滚动时封面延迟”。
   */
  const localChecked = reactive<Record<number, boolean>>({});

  function markChecked(ids: number[]): void {
    for (const id of ids) localChecked[id] = true;
  }

  /**
   * 作废某 Mod 的本次会话下载去重标记：封面 URL 刷新 / 切换后允许按新 URL 重新排队。
   */
  function forgetRequested(modId: number): void {
    requested.delete(modId);
  }

  /** 登记当前详情已确认有效的封面 URL；空值 / 空串表示清除登记 */
  function setDetailCover(modId: number, url: string | null): void {
    const text = (url ?? "").trim();
    if (text) {
      detailCoverUrls[modId] = text;
    } else {
      delete detailCoverUrls[modId];
    }
  }

  /** 列表变化后同步封面：本地命中直接填，缺失的排队后台下载 */
  async function syncImages(list: OnlineMod[]): Promise<void> {
    if (!list.length) return;
    const ids = list.map((mod) => mod.modId);
    try {
      const detailed = await localImagesDetailed(ids);
      for (const id of ids) {
        const hit = detailed[id];
        if (hit) {
          localThumbs[id] = hit.asset;
          localThumbUrls[id] = hit.url;
        }
      }
    } catch {
      /* 图片缓存不可用时退回官网 URL */
    } finally {
      // 查询成功或失败都算“已查过”，失败时才允许走远程兜底。
      markChecked(ids);
    }
    // 缓存 URL 与可信封面来源失配：旧缓存不能冒充新封面，按 miss 清出本地映射后重下。
    // 可信来源并列两类：列表 thumbnail、已登记有效的详情封面。sidecar URL 命中任一即保留；
    // 只有两边都对不上、且无法证明旧缓存仍有效时才驱逐。旧缓存无边车元数据（url 为 null）
    // 时按命中保留，不全部失效重下。
    for (const mod of list) {
      const cachedUrl = localThumbUrls[mod.modId];
      if (!localThumbs[mod.modId] || cachedUrl === null) continue;
      const listUrl = (mod.thumbnail ?? "").trim();
      const detailUrl = (detailCoverUrls[mod.modId] ?? "").trim();
      const trusted = [listUrl, detailUrl].filter(Boolean);
      if (!trusted.includes(cachedUrl)) {
        delete localThumbs[mod.modId];
        delete localThumbUrls[mod.modId];
      }
    }
    // 本地来源（本机已安装副本）的封面只允许来自磁盘：缺图也不排队官网下载
    const missing = list
      .filter((mod) => mod.origin !== "local")
      .filter((mod) => !!mod.thumbnail && !localThumbs[mod.modId] && !requested.has(mod.modId))
      .slice(0, IMAGE_BATCH)
      .map((mod) => ({ modId: mod.modId, url: mod.thumbnail as string }));
    if (!missing.length) return;
    // 断网时不要把一批封面下载请求全部撞上去（终端会满屏 DNS 失败）
    if (isNetworkError.value) return;
    for (const task of missing) requested.add(task.modId);
    void fetchImages(missing).catch(() => {
      // 排队本身失败（命令层异常）时释放去重标记，下一次列表同步可重试。
      for (const task of missing) requested.delete(task.modId);
    });
  }

  /** `online://images-ready` 事件：后台下完一批就把本地 asset URL 补进映射 */
  function applyImages(images: LocalImage[]): void {
    for (const item of images) {
      localThumbs[item.modId] = assetUrl(item.path);
      localThumbUrls[item.modId] = item.url ?? null;
      localChecked[item.modId] = true;
    }
  }

  /** 后台下载失败：释放去重标记，滚动/刷新时可再次尝试；已有有效缓存不受影响 */
  function markFailed(images: Array<{ modId: number }>): void {
    for (const item of images) requested.delete(item.modId);
  }

  /** 本地查询是否完成（页面装配层据此决定是否允许回落到官网 URL） */
  function isChecked(modId: number): boolean {
    return localChecked[modId] === true;
  }

  /** 卡片 / 详情封面：本地 jpg 优先；本地尚未查完时返回 null，绝不先打网络 */
  function thumbOf(mod: OnlineMod | null): string | null {
    if (!mod) return null;
    const local = localThumbs[mod.modId];
    if (local) return local;
    if (!isChecked(mod.modId)) return null;
    if (isNetworkError.value) return null;
    return mod.thumbnail || null;
  }

  return { localThumbs, localThumbUrls, detailCoverUrls, syncImages, applyImages, markFailed, forgetRequested, setDetailCover, isChecked, thumbOf };
}

export type OnlineThumbs = ReturnType<typeof useOnlineThumbs>;
