/**
 * Gallery 图集图片的本地缓存解析层（在线 / 本地 / 收藏三入口共用同一套机制）。
 *
 * 加载链路：
 * - 情况 A（本地缓存命中）：Detail/index 里的图片 URL → 批量查现有图片缓存 → 命中 →
 *   读取本地图片 → 转 asset URL → 主图 / 缩略图引用同一份原图，仅 CSS 缩放。
 * - 情况 B（未命中）：保留官方 CDN URL 正常显示 → 后台下载原始图片 → 写入现有图片缓存 →
 *   下载完成回填本地 asset URL，下次打开优先用本地图。
 *
 * 约束：
 * - 不生成独立缩略图文件；主图与缩略图栏引用同一份原图，缩略图只是 CSS 尺寸变化。
 * - 缓存只是优化层：后台下载失败 / 缓存损坏都不阻塞 Gallery，远程兜底与现有失败占位逻辑保持不变。
 * - 同一 URL 单次解析、按 url 去重，不重复查询缓存、不重复排队下载。
 */
import { reactive } from "vue";
import {
  assetUrl,
  fetchGalleryImages,
  localGalleryImages,
  type GalleryImageHit,
} from "../../online/images";
import { isRemoteThumbnail } from "../../online/modSource";
import { isNetworkError } from "../../online/networkError";

export interface GallerySource {
  /** Detail 归一化后的图片地址（身份标识） */
  url: string;
  /**
   * 解析后给 `<img>` 的地址。
   * `null` = 本地缓存查询尚未完成，先不绑远程地址，避免已缓存图片仍先向 CDN 发请求。
   */
  src: string | null;
  /** 是否来自本地缓存（asset / file / data 等非远程地址） */
  local: boolean;
}

/**
 * 主封面引用：仅在单图（最终 Gallery 只有一张）场景下使用。
 * 业务分流已由 `normalizeGalleryImages` 按 API 图片数量完成；本层只负责把已传入的
 * 封面 asset 直接消费掉，不做 URL 相等 / 内容 / 身份比对，也不把 Cover 拼进多图列表。
 */
export interface CoverRef {
  /** 调用方已掌握的封面缓存 asset URL；为空时单图只保留远程兜底，归属既有封面下载链路 */
  asset: string | null;
}

interface ResolvedEntry {
  src: string | null;
  local: boolean;
}

/** 非远程地址（asset / file / data）视为已是本地图片，不查缓存、不排队下载 */
function isLocalPassthrough(url: string): boolean {
  return !!url && !isRemoteThumbnail(url);
}

export function useGalleryImageSources() {
  /** url → 解析结果（响应式，回填后触发模板刷新） */
  const resolved = reactive<Record<string, ResolvedEntry>>({});
  /** 已完成本地缓存查询的 url */
  const checked = new Set<string>();
  /** 本次会话已排队后台下载的 url：避免每次重渲染重复排队 */
  const requested = new Set<string>();
  /** 单图场景下唯一一张封面图的 url；封面后台落地后回填该条目。多图场景为 null */
  let coverEntry: string | null = null;
  /**
   * 单图场景下这张封面所属的模组。封面落地事件是全局批量广播（一次可能带上别的模组），
   * 必须按 modId 比对，否则别的模组的封面会把当前详情图换成另一张图。
   */
  let coverModId: number | null = null;

  /**
   * 同步一组 Gallery 图片：批量查本地缓存，命中回填 asset URL；未命中保留远程 URL 并后台补缓存。
   * 同一 url 在重复渲染 / 切换模组时不会重复查询或重复下载。
   */
  async function sync(modId: number, images: string[], cover?: CoverRef): Promise<void> {
    const urls = [...new Set(images.filter((u) => !!u && u.trim().length > 0))];

    const remote: string[] = [];
    for (const url of urls) {
      if (isLocalPassthrough(url)) {
        resolved[url] = { src: url, local: true };
        checked.add(url);
      } else {
        remote.push(url);
      }
    }

    const coverAsset = (cover?.asset ?? "").trim();
    coverEntry = null;
    coverModId = null;

    // 单图：最终 Gallery 只有一张，即 Cover。归属既有封面下载链路，
    // 不查 Gallery 专用槽、不进 Gallery 下载队列，不为它写 `<modId>_<hash>.jpg` 缓存。
    if (remote.length === 1) {
      const u = remote[0];
      coverEntry = u;
      coverModId = modId;
      if (coverAsset) {
        resolved[u] = { src: coverAsset, local: true };
      } else {
        // 封面槽尚未落地：交给既有封面下载链路；Gallery 侧只保留远程兜底
        resolved[u] = { src: u, local: false };
      }
      checked.add(u);
      return;
    }

    // 批量查本地缓存；未查过的才查，已查过 / 已解析的不重复调用
    const toCheck = remote.filter((u) => !checked.has(u) && !resolved[u]);
    if (toCheck.length > 0) {
      try {
        const hits = await localGalleryImages(toCheck.map((url) => ({ modId, url })));
        for (const url of toCheck) {
          const asset = hits[url];
          if (asset) resolved[url] = { src: asset, local: true };
          else resolved[url] = { src: url, local: false };
        }
      } catch {
        // 图片缓存不可用：退回远程 URL，不阻塞 Gallery 显示
        for (const url of toCheck) resolved[url] = { src: url, local: false };
      } finally {
        for (const url of toCheck) checked.add(url);
      }
    }

    // 未命中的远程图片后台补写现有图片缓存；断网时不把一批请求全撞上去
    const missing = remote.filter((u) => !resolved[u]?.local && !requested.has(u));
    if (missing.length === 0) return;
    if (isNetworkError.value) return;
    for (const url of missing) requested.add(url);
    void fetchGalleryImages(missing.map((url) => ({ modId, url }))).catch(() => {
      for (const url of missing) requested.delete(url);
    });
  }

  /** 后台下载完成回填：url → 本地 asset URL */
  function applyReady(hits: GalleryImageHit[]): void {
    for (const hit of hits) {
      resolved[hit.url] = { src: assetUrl(hit.path), local: true };
      requested.delete(hit.url);
    }
  }

  /** 后台下载失败：释放去重标记，允许下次同步重试；已有有效缓存不受影响 */
  function markFailed(failed: Array<{ url: string }>): void {
    for (const item of failed) requested.delete(item.url);
  }

  /**
   * 封面后台落地回填：仅作用于单图场景下绑定的那一张封面条目，且必须属于同一模组。
   * 封面归属既有封面下载链路；落地后单图 Gallery 直接复用同一份封面 asset，
   * 不会为同一资源再写 Gallery 专用缓存文件。多图场景没有封面绑定条目，忽略本回填。
   */
  function applyCoverReady(modId: number, asset: string): void {
    const entryUrl = coverEntry;
    if (!entryUrl || coverModId === null || modId !== coverModId) return;
    const trimmed = asset.trim();
    if (!trimmed) return;
    const entry = resolved[entryUrl];
    if (!entry) return;
    entry.src = trimmed;
    entry.local = true;
  }

  /** 按 images 顺序对齐的解析结果数组 */
  function sourcesFor(images: string[]): GallerySource[] {
    return images.map((url) => {
      const entry = resolved[url];
      return { url, src: entry?.src ?? null, local: entry?.local ?? false };
    });
  }

  /** url → 解析 src 映射（供 Gallery 按 url 反查本地 / 远程地址） */
  function sourceMap(): Record<string, string | null> {
    const map: Record<string, string | null> = {};
    for (const [url, entry] of Object.entries(resolved)) map[url] = entry.src;
    return map;
  }

  /** 已完成本地缓存查询的 url（未查完的先不绑远程，避免已缓存图片仍先向 CDN 发请求） */
  function checkedUrls(): string[] {
    return [...checked];
  }

  return { sync, applyReady, markFailed, applyCoverReady, sourcesFor, sourceMap, checkedUrls, resolved };
}

export type GalleryImageSources = ReturnType<typeof useGalleryImageSources>;
