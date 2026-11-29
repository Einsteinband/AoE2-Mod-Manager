import { describe, expect, it } from "vitest";
import { canShowHistoryCard, dayOfDate, gapBetween, spanOfDates } from "../historyGap";

describe("历史补齐卡片边界计算", () => {
  it("只接受真实 YYYY-MM-DD 前缀，非法/缺失不伪造日期", () => {
    expect(dayOfDate("2026-10-23T12:00:00")).toBe("2026-10-23");
    expect(dayOfDate("bad")).toBeNull();
    expect(dayOfDate("")).toBeNull();
    expect(dayOfDate(null)).toBeNull();
  });

  it("按时序取最早/最晚日期，忽略无效日期", () => {
    expect(
      spanOfDates(["2026-10-23T00:00:00", "bad", null, "2026-11-27T00:00:00"]),
    ).toEqual({ from: "2026-10-23", to: "2026-11-27" });
    expect(spanOfDates(["bad", null])).toBeNull();
  });

  it("最新列表与历史区之间形成缝隙时返回真实两端", () => {
    expect(
      gapBetween({ from: "2026-10-23", to: "2026-11-27" }, { from: "2019-01-01", to: "2026-10-20" }),
    ).toEqual({ kind: "gap", from: "2026-10-23", to: "2026-10-20" });
  });

  it("两段日期重叠时只能标记 overlap，不能推断连续性", () => {
    expect(
      gapBetween({ from: "2026-10-01", to: "2026-11-27" }, { from: "2026-10-10", to: "2026-10-25" }),
    ).toEqual({ kind: "overlap" });
  });

  it("缺少任一段有效日期时返回 unknown，不硬编码范围", () => {
    expect(gapBetween(null, { from: "2020-01-01", to: "2020-01-02" })).toEqual({ kind: "unknown" });
    expect(gapBetween({ from: "2026-01-01", to: "2026-01-02" }, null)).toEqual({ kind: "unknown" });
  });

  it("卡片只属于 createDate 服务器最近发布页面，其他排序一律不显示", () => {
    const base = {
      localMode: false,
      subscribed: false,
      localEarliest: false,
      query: "",
      tag: null,
      sort: "createDate",
      latestCount: 24,
    };
    expect(canShowHistoryCard(base)).toBe(true);
    expect(canShowHistoryCard({ ...base, query: "tree" })).toBe(false);
    expect(canShowHistoryCard({ ...base, tag: 17 })).toBe(false);
    expect(canShowHistoryCard({ ...base, localMode: true })).toBe(false);
    expect(canShowHistoryCard({ ...base, subscribed: true })).toBe(false);
    expect(canShowHistoryCard({ ...base, localEarliest: true })).toBe(false);
    expect(canShowHistoryCard({ ...base, sort: "recentpopular" })).toBe(false);
    expect(canShowHistoryCard({ ...base, sort: "popular" })).toBe(false);
    expect(canShowHistoryCard({ ...base, sort: "lastUpdate" })).toBe(false);
    expect(canShowHistoryCard({ ...base, sort: "rating" })).toBe(false);
    expect(canShowHistoryCard({ ...base, sort: "fileSize" })).toBe(false);
    expect(canShowHistoryCard({ ...base, sort: "modName" })).toBe(false);
    expect(canShowHistoryCard({ ...base, sort: "creatorName" })).toBe(false);
    expect(canShowHistoryCard({ ...base, latestCount: 0 })).toBe(false);
    expect(canShowHistoryCard({ ...base, latestCount: 0, historyCount: 3 })).toBe(true);
  });
});
