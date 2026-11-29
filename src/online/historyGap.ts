/**
 * 历史补齐卡片的边界计算（纯函数，便于单测）。
 *
 * 只做两件事：
 * 1. 从真实 `createDate` 原文取日期（非法/缺失返回 null，绝不推断）；
 * 2. 判断“最新刷新周期的已加载范围”与“本地历史区的已加载范围”之间是否存在未验证缝隙。
 *
 * 注意：这里只能证明“已加载”，不能证明连续覆盖。卡片文案必须同时展示 verified 状态。
 */

export interface DateSpan {
  from: string;
  to: string;
}

/** `YYYY-MM-DD...` → `YYYY-MM-DD`；其他格式一律丢弃，不猜测时区或补日期。 */
export function dayOfDate(raw: string | null | undefined): string | null {
  const text = (raw ?? "").trim();
  return /^\d{4}-\d{2}-\d{2}/.test(text) ? text.slice(0, 10) : null;
}

/** 一组发布时间 → 最早/最晚日期；没有任何有效值时返回 null。 */
export function spanOfDates(values: (string | null | undefined)[]): DateSpan | null {
  const days = values.map(dayOfDate).filter((day): day is string => day !== null).sort();
  return days.length ? { from: days[0], to: days[days.length - 1] } : null;
}

export type GapState =
  | { kind: "unknown" }
  | { kind: "gap"; from: string; to: string }
  | { kind: "overlap" };

/**
 * 最新列表最早日期 > 历史批次最新日期 → 中间存在缝隙；
 * 否则两段已重叠，但中间连续性仍不能由相邻两条推断，显示 overlap 提醒。
 */
export function gapBetween(latest: DateSpan | null, history: DateSpan | null): GapState {
  if (!latest || !history) return { kind: "unknown" };
  if (latest.from > history.to) return { kind: "gap", from: latest.from, to: history.to };
  return { kind: "overlap" };
}

export interface HistoryCardContext {
  localMode: boolean;
  subscribed: boolean;
  localEarliest: boolean;
  query: string;
  tag: number | null;
  sort: string;
  latestCount: number;
  /** 历史区已有条目；最新区为空时卡片仍要出现在历史区之前 */
  historyCount?: number;
}

/** 卡片只属于 createDate 服务器“最近发布”页面；其他排序/筛选/本地视图一律不显示。 */
export function canShowHistoryCard(context: HistoryCardContext): boolean {
  const hasRows = context.latestCount > 0 || (context.historyCount ?? 0) > 0;
  return (
    !context.localMode &&
    !context.subscribed &&
    !context.localEarliest &&
    !context.query.trim() &&
    context.tag === null &&
    context.sort === "createDate" &&
    hasRows
  );
}
