/**
 * 在线列表分页 / 排序的纯计算（不依赖 Vue，便于单测）。
 *
 * 背景（第 104 轮修正）：官方 `/Find` 的 `start` 是**页码（1 起）**，不是条目偏移量
 * （`src-tauri/src/online_index.rs` 的抓包注释与 `PLAN_VERSION=4` 均已确认）。
 *
 * - 第 N 个服务器页 = `start=N`，与这一页实际返回 10 / 12 / 24 条无关；
 * - DESC（最新发布 / 最近更新）：显示第 i 页（0 起）请求 `start=i+1`；
 * - ASC（最早发布 / 最久未更新）：接口的页序仍是「最新页 → 旧页」，但页内升序。
 *   要展示「最旧在前」，显示第 i 页应请求**倒数第 i+1 页**：
 *   `start = ceil(total/count) - i`，再用 DESC 取回该页并页内反转。
 *
 * 不能再按「已消费条数」推进 `start`：缓存页 12 条、服务器页 10 条时，
 * 旧公式会让下一页从 13 起算，直接跳过第 2 页。
 */
import type { OnlineMod } from "../../online/types";
import { ONLINE_SIZE_SORT } from "./sortOnlineMods";

export type SortOrder = "DESC" | "ASC";

/** fileSize 没有服务端排序参数，请求回落到默认排序。 */
export function resolveServerSort(sort: string): string {
  return sort === ONLINE_SIZE_SORT ? "recentpopular" : sort;
}

/** fileSize 由前端对已加载子集排序，服务端方向固定 DESC。 */
export function resolveServerOrder(sort: string, order: SortOrder): SortOrder {
  return sort === ONLINE_SIZE_SORT ? "DESC" : order;
}

/**
 * 显示页序号（0 起）→ `/Find` 的 `start`（页码，1 起）。
 * - 未拿到 total 时 ASC 返回 1，调用方必须先探测 total；
 * - 始终 clamp 到 1，避免 total 变化后越界。
 */
export function serverStartForPage(args: {
  order: SortOrder;
  pageIndex: number;
  pageSize: number;
  total: number | null;
}): number {
  const { order, pageIndex, pageSize, total } = args;
  const index = Math.max(0, Math.floor(pageIndex));
  if (order === "DESC") return index + 1;
  if (total === null || !Number.isFinite(total) || total <= 0) return 1;
  const totalPages = Math.max(1, Math.ceil(total / Math.max(1, pageSize)));
  return Math.max(1, totalPages - index);
}

/** 服务器总页数；total 未知时返回 null。 */
export function totalPagesOf(total: number | null, pageSize: number): number | null {
  if (total === null || !Number.isFinite(total) || total < 0) return null;
  if (total === 0) return 0;
  return Math.max(1, Math.ceil(total / Math.max(1, pageSize)));
}

/** ASC 走 DESC 请求取回的是降序窗口，展示前必须页内反转。 */
export function shouldReversePage(order: SortOrder): boolean {
  return order === "ASC";
}

export function reversePage<T>(items: T[]): T[] {
  return [...items].reverse();
}

/**
 * 缓存页是否与列表首批属于同一次抓取批次。
 * 陈旧深页拼到新列表里会造成边界错位 / 漏条，必须拒绝。
 */
export function cachePageInBatch(
  anchorMs: number,
  pageSavedAtMs: number,
  toleranceMs: number,
): boolean {
  if (!anchorMs || !pageSavedAtMs) return false;
  return Math.abs(pageSavedAtMs - anchorMs) <= toleranceMs;
}

/** 总数是否可用于定位（正整数或 0；不能是 NaN / 小数 / 负数 / null）。 */
export function isValidTotalCount(total: number | null): total is number {
  return total !== null && Number.isInteger(total) && total >= 0;
}

export type PageInvalidReason =
  | "bad-start"
  | "bad-total"
  | "missing-total"
  | "empty-before-end"
  | "past-end"
  | "too-many-items";

export interface PageCheck {
  ok: boolean;
  reason?: PageInvalidReason;
}

/**
 * 校验一页 `/Find` 结果是否可信。
 *
 * `start` 是页码（1 起），不是条目偏移量；越界判断必须用 `ceil(total/pageSize)`。
 *
 * 关键区分（第 89 轮审计）：
 * - `totalCount = 0` + 0 条 = 官方明确的合法空列表；
 * - `totalCount > 0` + 0 条 + `start <= totalPages` = 异常空响应（可能是服务端拒绝深页 / schema 漂移），
 *   绝不能当成“刷新成功”或“没有结果”；
 * - 总数缺失时，空数组无法自证合法，按异常处理；
 * - `start > totalPages` 的请求本身说明页号已经错位，不接受。
 */
export function validateFindPage(args: {
  itemsLength: number;
  total: number | null;
  start: number;
  pageSize: number;
  requireTotal: boolean;
}): PageCheck {
  const { itemsLength, total, start, pageSize, requireTotal } = args;
  if (!Number.isInteger(start) || start < 1) return { ok: false, reason: "bad-start" };
  if (total !== null && !isValidTotalCount(total)) return { ok: false, reason: "bad-total" };
  if (requireTotal && total === null) return { ok: false, reason: "missing-total" };
  if (itemsLength > pageSize) return { ok: false, reason: "too-many-items" };
  if (total === 0) {
    return itemsLength === 0 ? { ok: true } : { ok: false, reason: "bad-total" };
  }

  if (total !== null) {
    const totalPages = totalPagesOf(total, pageSize) ?? 0;
    if (start > totalPages) return { ok: false, reason: "past-end" };
  }

  if (itemsLength === 0) {
    if (total === null) return { ok: false, reason: "missing-total" };
    return { ok: false, reason: "empty-before-end" };
  }

  return { ok: true };
}

/** `/Installed` 仍按已消费条数判断是否到底（该接口未被本轮改成页码）。 */
export function isPageComplete(args: {
  fetchedCount: number;
  total: number | null;
  lastPageLength: number;
  pageSize: number;
}): boolean {
  const { fetchedCount, total, lastPageLength, pageSize } = args;
  if (total !== null && Number.isFinite(total)) return fetchedCount >= total;
  return lastPageLength < pageSize;
}

/** 分页结束判定：按服务器页码，而不是已消费条数。 */
export function isPageNumberComplete(args: {
  pageNumber: number;
  total: number | null;
  lastPageLength: number;
  pageSize: number;
}): boolean {
  const { pageNumber, total, lastPageLength, pageSize } = args;
  const totalPages = totalPagesOf(total, pageSize);
  if (totalPages !== null) return pageNumber >= totalPages;
  return lastPageLength < pageSize;
}

/** 能在本地可靠比较的排序键（列表项里真实带值的字段）。 */
export type LocalSortKey = "modName" | "creatorName";

export function localSortKey(sort: string): LocalSortKey | null {
  if (sort === "modName") return "modName";
  if (sort === "creatorName") return "creatorName";
  // lastUpdate / createDate 在列表项里不存在（第 87 轮实测 0/5,924），
  // rating / popular / recentpopular 没有单一可比字段 → 一律交给服务端页序。
  return null;
}

function nameOf(mod: OnlineMod, key: LocalSortKey): string {
  if (key === "modName") return mod.title ?? "";
  return mod.creator ?? "";
}

/** 名称排序比较器；返回 null = 当前排序不能本地比较（调用方按服务端页序追加）。 */
export function comparatorForSort(
  sort: string,
  order: SortOrder,
): ((a: OnlineMod, b: OnlineMod) => number) | null {
  const key = localSortKey(sort);
  if (!key) return null;
  const sign = order === "ASC" ? 1 : -1;
  return (a, b) => {
    const av = nameOf(a, key);
    const bv = nameOf(b, key);
    if (!av && bv) return 1;
    if (av && !bv) return -1;
    const diff = av.localeCompare(bv, undefined, { numeric: true, sensitivity: "base" });
    if (diff !== 0) return diff * sign;
    return a.modId - b.modId;
  };
}
