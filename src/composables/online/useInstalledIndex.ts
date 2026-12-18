/**
 * 本机安装索引：WorkshopID → 目录 / 来源。
 *
 * 这是**磁盘事实**（只读目录名 + 元数据，不触发特征扫描），与服务器的订阅标记无关：
 * 详情页用它决定主按钮是「下载安装」还是「卸载本地模组」，
 * 本地页删过模组、装过模组后都要重新读一次（在线页被 KeepAlive 唤醒时也会）。
 *
 * 待处理任务（待安装 / 待完成登记）来自 `pendingStore` 的模块级共享状态：
 * 队列面板与详情面板看到的是同一份数据，任一侧操作成功后两边同时刷新。
 */
import { computed, ref } from "vue";
import { installedLocalIndex } from "../../api";
import { rawMessageOf } from "../../online/errors";
import { translateBackendMessage } from "../../format";
import { pendingEntries, refreshPending } from "../../online/pendingStore";
import type { InstalledIndexEntry } from "../../types";
import type { PendingRegistration } from "../../online/types";

export function useInstalledIndex() {
  const localIndex = ref<Record<number, InstalledIndexEntry>>({});
  const localIndexErrorRaw = ref<string | null>(null);
  const localIndexError = computed(() =>
    localIndexErrorRaw.value ? translateBackendMessage(localIndexErrorRaw.value) : null,
  );
  /** 全部待处理任务（含两种阶段） */
  const pendingList = pendingEntries;
  /** 下载已暂存、等待用户手动安装 */
  const stagedList = computed<PendingRegistration[]>(() =>
    pendingEntries.value.filter((item) => item.phase === "staged_install"),
  );
  /** 文件已在正式目录、等待用户手动完成登记 */
  const statusPendingList = computed<PendingRegistration[]>(() =>
    pendingEntries.value.filter((item) => item.phase === "status_pending"),
  );
  /** WorkshopID → 待安装任务 */
  const stagedByModId = computed<Record<number, PendingRegistration>>(() => {
    const map: Record<number, PendingRegistration> = {};
    for (const item of stagedList.value) {
      if (item.workshopId > 0) map[item.workshopId] = item;
    }
    return map;
  });
  /** WorkshopID → 待完成登记任务 */
  const statusPendingByModId = computed<Record<number, PendingRegistration>>(() => {
    const map: Record<number, PendingRegistration> = {};
    for (const item of statusPendingList.value) {
      if (item.workshopId > 0) map[item.workshopId] = item;
    }
    return map;
  });

  async function refreshLocalIndex(): Promise<void> {
    try {
      const list = await installedLocalIndex();
      const map: Record<number, InstalledIndexEntry> = {};
      for (const entry of list) {
        // local 优先：同一 modId 在 local 与 subscribed 各有一份时，
        // scan::installed_index 先扫 local 再扫 subscribed，后写的 subscribed 会覆盖前者。
        // 覆盖会让「卸载本地模组 / 打开所在文件夹」指向订阅那份，与按钮文案矛盾。
        const prev = map[entry.workshopId];
        if (prev && prev.kind === "local" && entry.kind !== "local") continue;
        map[entry.workshopId] = entry;
      }
      localIndex.value = map;
      localIndexErrorRaw.value = null;
    } catch (e) {
      localIndexErrorRaw.value = rawMessageOf(e);
    }
    // 待处理清单单独读取：失败不影响本机索引展示
    await refreshPending();
  }

  return {
    localIndex,
    localIndexError,
    pendingList,
    stagedList,
    statusPendingList,
    stagedByModId,
    statusPendingByModId,
    refreshLocalIndex,
  };
}

export type InstalledIndex = ReturnType<typeof useInstalledIndex>;
