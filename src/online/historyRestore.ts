/**
 * 历史区恢复：只从已经持久化的数据源取一页，绝不把 4 万条索引一次性转成 UI。
 *
 * 优先 `online_cache`（已经有完整列表项，字段可直接渲染）；
 * 缓存没有可用条目时才读 `online_index` 的一页（createDate 升序，真实存在的字段）。
 * 只保留 limit 条，且排除当前最新区与已有历史条目，避免重复卡片。
 */
import type { OnlineMod } from "./types";

export const HISTORY_RESTORE_LIMIT = 50;
/** 历史区展示顺序：只保存 ID，不保存任何伪造字段。 */
export const HISTORY_ORDER_STORAGE_KEY = "aoe2mm.history.restoreIds.v1";

/** 读取上次历史区的 modId 顺序；损坏 / 不可用时返回空数组。 */
export function readHistoryOrder(storage: Pick<Storage, "getItem"> = window.localStorage): number[] {
  try {
    const raw = storage.getItem(HISTORY_ORDER_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw) as unknown;
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((id): id is number => typeof id === "number" && Number.isInteger(id) && id > 0);
  } catch {
    return [];
  }
}

/** 记录本次历史区顺序，重启后优先从缓存里恢复同一批 Mod。 */
export function saveHistoryOrder(ids: number[], storage: Pick<Storage, "setItem"> = window.localStorage): void {
  try {
    storage.setItem(HISTORY_ORDER_STORAGE_KEY, JSON.stringify(ids.slice(-HISTORY_RESTORE_LIMIT)));
  } catch {
    // 隐私模式 / 存储配额失败不能影响列表本身。
  }
}

/** 按上次历史顺序优先排列候选；未记录的候选保持原顺序排在后面。 */
export function prioritizeHistoryCandidates(candidates: OnlineMod[], preferredIds: number[]): OnlineMod[] {
  if (!preferredIds.length) return candidates;
  const byId = new Map(candidates.map((mod) => [mod.modId, mod]));
  const preferred: OnlineMod[] = [];
  for (const id of preferredIds) {
    const mod = byId.get(id);
    if (!mod) continue;
    preferred.push(mod);
    byId.delete(id);
  }
  return [...preferred, ...candidates.filter((mod) => byId.has(mod.modId))];
}

/** 合并候选：排除最新区 / 已有的重复项，最多补到 limit 条。 */
export function mergeHistoryItems(args: {
  candidates: OnlineMod[];
  official: OnlineMod[];
  existing: OnlineMod[];
  limit?: number;
}): OnlineMod[] {
  const limit = Math.max(0, args.limit ?? HISTORY_RESTORE_LIMIT);
  const seen = new Set<number>([
    ...args.official.map((mod) => mod.modId),
    ...args.existing.map((mod) => mod.modId),
  ]);
  const fresh: OnlineMod[] = [];
  for (const mod of args.candidates) {
    if (!mod || typeof mod.modId !== "number" || mod.modId <= 0 || seen.has(mod.modId)) continue;
    seen.add(mod.modId);
    fresh.push(mod);
    if (args.existing.length + fresh.length >= limit) break;
  }
  return [...args.existing, ...fresh];
}

/**
 * 从持久化缓存 / 索引恢复历史区。
 * 加载函数由调用方注入，测试可以完全不碰真实 Tauri invoke。
 */
export async function restorePersistedHistory(args: {
  official: OnlineMod[];
  existing: OnlineMod[];
  preferredIds?: number[];
  limit?: number;
  loadCachedItems: () => Promise<OnlineMod[]>;
  loadIndexPage?: () => Promise<{ items: OnlineMod[] }>;
}): Promise<OnlineMod[]> {
  const limit = Math.max(0, args.limit ?? HISTORY_RESTORE_LIMIT);
  if (args.existing.length >= limit) return args.existing;
  let restored = args.existing;
  try {
    const cached = prioritizeHistoryCandidates(await args.loadCachedItems(), args.preferredIds ?? []);
    restored = mergeHistoryItems({
      candidates: cached,
      official: args.official,
      existing: restored,
      limit,
    });
  } catch {
    // 缓存读取失败不阻断索引兜底，也不清空已有历史。
  }
  if (restored.length >= limit || !args.loadIndexPage) return restored;
  try {
    const page = await args.loadIndexPage();
    return mergeHistoryItems({
      candidates: prioritizeHistoryCandidates(page.items, args.preferredIds ?? []),
      official: args.official,
      existing: restored,
      limit,
    });
  } catch {
    return restored;
  }
}
