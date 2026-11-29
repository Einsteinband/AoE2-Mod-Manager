/**
 * 第 104 轮：在线列表分页 / 排序纯函数单测。
 *
 * 官方 `/Find` 的 `start` 是页码（1 起），不是条目偏移：
 * DESC 第 i 页 = i+1；ASC 显示第 i 页 = 倒数第 i+1 页。
 */
import { describe, it, expect } from "vitest";
import type { OnlineMod } from "../../online/types";
import {
  cachePageInBatch,
  comparatorForSort,
  isPageComplete,
  isPageNumberComplete,
  isValidTotalCount,
  resolveServerOrder,
  resolveServerSort,
  reversePage,
  serverStartForPage,
  shouldReversePage,
  totalPagesOf,
  validateFindPage,
} from "../online/listPagination";

function mod(modId: number, title = `mod-${modId}`, creator = ""): OnlineMod {
  return {
    modId,
    title,
    creator,
    description: "",
    thumbnail: "",
    fileSize: null,
    lastUpdate: null,
    tagIds: [],
    tagNames: [],
    installs: 0,
    rating: null,
    origin: "online",
    raw: {},
  } as unknown as OnlineMod;
}

describe("resolveServerSort / resolveServerOrder", () => {
  it("fileSize 没有服务端参数：回落到 recentpopular + DESC", () => {
    expect(resolveServerSort("fileSize")).toBe("recentpopular");
    expect(resolveServerOrder("fileSize", "ASC")).toBe("DESC");
  });

  it("其余排序原样传给服务端，方向保留", () => {
    for (const sort of ["recentpopular", "popular", "rating", "lastUpdate", "createDate", "modName", "creatorName"]) {
      expect(resolveServerSort(sort)).toBe(sort);
      expect(resolveServerOrder(sort, "ASC")).toBe("ASC");
      expect(resolveServerOrder(sort, "DESC")).toBe("DESC");
    }
  });
});

describe("serverStartForPage / totalPagesOf", () => {
  it("DESC：第 i 个服务器页 = i+1，与页内条数无关", () => {
    expect(serverStartForPage({ order: "DESC", pageIndex: 0, pageSize: 24, total: 100 })).toBe(1);
    expect(serverStartForPage({ order: "DESC", pageIndex: 1, pageSize: 24, total: 100 })).toBe(2);
    expect(serverStartForPage({ order: "DESC", pageIndex: 3, pageSize: 24, total: 100 })).toBe(4);
  });

  it("ASC：从最后一页反向取页，页码绑定 count", () => {
    // total=100, pageSize=24 → 5 页；显示第 0 页请求 start=5
    expect(serverStartForPage({ order: "ASC", pageIndex: 0, pageSize: 24, total: 100 })).toBe(5);
    expect(serverStartForPage({ order: "ASC", pageIndex: 1, pageSize: 24, total: 100 })).toBe(4);
    expect(serverStartForPage({ order: "ASC", pageIndex: 4, pageSize: 24, total: 100 })).toBe(1);
    // 超出总页数时 clamp 到 1
    expect(serverStartForPage({ order: "ASC", pageIndex: 10, pageSize: 24, total: 100 })).toBe(1);
  });

  it("ASC 没有 total 时返回 1（调用方必须先探测，不能假装排序正确）", () => {
    expect(serverStartForPage({ order: "ASC", pageIndex: 0, pageSize: 24, total: null })).toBe(1);
    expect(serverStartForPage({ order: "ASC", pageIndex: 2, pageSize: 24, total: 0 })).toBe(1);
  });

  it("总页数：0 条 = 0 页；有余数进一", () => {
    expect(totalPagesOf(0, 24)).toBe(0);
    expect(totalPagesOf(24, 24)).toBe(1);
    expect(totalPagesOf(25, 24)).toBe(2);
    expect(totalPagesOf(null, 24)).toBeNull();
  });
});

describe("页内反转与批次", () => {
  it("ASC 才反转；反转不修改原数组", () => {
    expect(shouldReversePage("ASC")).toBe(true);
    expect(shouldReversePage("DESC")).toBe(false);
    const input = [3, 2, 1];
    expect(reversePage(input)).toEqual([1, 2, 3]);
    expect(input).toEqual([3, 2, 1]);
  });

  it("超出容差的旧缓存页不算同批次；0 值不算", () => {
    const anchor = 1_000_000;
    expect(cachePageInBatch(anchor, anchor + 60_000, 600_000)).toBe(true);
    expect(cachePageInBatch(anchor, anchor - 600_001, 600_000)).toBe(false);
    expect(cachePageInBatch(0, anchor, 600_000)).toBe(false);
    expect(cachePageInBatch(anchor, 0, 600_000)).toBe(false);
  });
});

describe("validateFindPage / isValidTotalCount", () => {
  it("只接受非负整数总数", () => {
    expect(isValidTotalCount(0)).toBe(true);
    expect(isValidTotalCount(41451)).toBe(true);
    expect(isValidTotalCount(null)).toBe(false);
    expect(isValidTotalCount(-1)).toBe(false);
    expect(isValidTotalCount(1.5)).toBe(false);
    expect(isValidTotalCount(Number.NaN)).toBe(false);
  });

  it("合法空列表：total=0 且 0 条", () => {
    expect(validateFindPage({ itemsLength: 0, total: 0, start: 1, pageSize: 24, requireTotal: true }).ok).toBe(true);
  });

  it("total>0 但有效页为空：拒绝（不能当成合法空结果）", () => {
    expect(validateFindPage({ itemsLength: 0, total: 41451, start: 1728, pageSize: 24, requireTotal: true })).toEqual({
      ok: false,
      reason: "empty-before-end",
    });
  });

  it("页码超过总页数：直接判越界", () => {
    expect(validateFindPage({ itemsLength: 1, total: 41451, start: 41084, pageSize: 24, requireTotal: true }).reason).toBe(
      "past-end",
    );
  });

  it("总数缺失：首屏 / ASC 拒绝，DESC 翻页有数据时允许", () => {
    expect(validateFindPage({ itemsLength: 0, total: null, start: 1, pageSize: 24, requireTotal: true }).reason).toBe(
      "missing-total",
    );
    expect(validateFindPage({ itemsLength: 0, total: null, start: 2, pageSize: 24, requireTotal: false }).ok).toBe(false);
    expect(validateFindPage({ itemsLength: 24, total: null, start: 2, pageSize: 24, requireTotal: false }).ok).toBe(true);
  });

  it("最后一页不足 24 条仍然合法；超过总页数的请求拒绝", () => {
    // total=100 → 5 页；第 5 页 4 条合法，第 6 页越界
    expect(validateFindPage({ itemsLength: 4, total: 100, start: 5, pageSize: 24, requireTotal: true }).ok).toBe(true);
    expect(validateFindPage({ itemsLength: 1, total: 100, start: 6, pageSize: 24, requireTotal: true }).reason).toBe(
      "past-end",
    );
    expect(validateFindPage({ itemsLength: 0, total: 100, start: 6, pageSize: 24, requireTotal: true }).ok).toBe(false);
  });

  it("非法 start / 超过页大小 / total=0 却有数据都拒绝", () => {
    expect(validateFindPage({ itemsLength: 1, total: 10, start: 0, pageSize: 24, requireTotal: true }).reason).toBe("bad-start");
    expect(validateFindPage({ itemsLength: 25, total: 100, start: 1, pageSize: 24, requireTotal: true }).reason).toBe(
      "too-many-items",
    );
    expect(validateFindPage({ itemsLength: 1, total: 0, start: 1, pageSize: 24, requireTotal: true }).reason).toBe("bad-total");
  });
});

describe("isPageNumberComplete / isPageComplete", () => {
  it("/Find 按页码判断：第 5 页后到底，与累计条数无关", () => {
    expect(isPageNumberComplete({ pageNumber: 4, total: 100, lastPageLength: 10, pageSize: 24 })).toBe(false);
    expect(isPageNumberComplete({ pageNumber: 5, total: 100, lastPageLength: 4, pageSize: 24 })).toBe(true);
    expect(isPageNumberComplete({ pageNumber: 5, total: 120, lastPageLength: 24, pageSize: 24 })).toBe(true);
  });

  it("/Find 无总数：退回「不满一页」；空页也算到底", () => {
    expect(isPageNumberComplete({ pageNumber: 1, total: null, lastPageLength: 24, pageSize: 24 })).toBe(false);
    expect(isPageNumberComplete({ pageNumber: 2, total: null, lastPageLength: 6, pageSize: 24 })).toBe(true);
    expect(isPageNumberComplete({ pageNumber: 2, total: null, lastPageLength: 0, pageSize: 24 })).toBe(true);
  });

  it("/Installed 仍按已消费条数判断", () => {
    expect(isPageComplete({ fetchedCount: 96, total: 100, lastPageLength: 24, pageSize: 24 })).toBe(false);
    expect(isPageComplete({ fetchedCount: 100, total: 100, lastPageLength: 4, pageSize: 24 })).toBe(true);
    expect(isPageComplete({ fetchedCount: 30, total: null, lastPageLength: 6, pageSize: 24 })).toBe(true);
  });
});

describe("comparatorForSort", () => {
  const list = [mod(3, "Zeta"), mod(1, "alpha"), mod(2, "")];

  it("名称 / 作者可本地排序；空值恒排最后；同值按 modId 稳定", () => {
    const asc = comparatorForSort("modName", "ASC")!;
    const sorted = [...list].sort(asc).map((m) => m.modId);
    expect(sorted).toEqual([1, 3, 2]);

    const desc = comparatorForSort("modName", "DESC")!;
    expect([...list].sort(desc).map((m) => m.modId)).toEqual([3, 1, 2]);

    const byCreator = comparatorForSort("creatorName", "ASC")!;
    expect(byCreator(mod(1, "a", ""), mod(2, "b", "x"))).toBe(1);
  });

  it("日期 / 热度类排序没有本地比较器（列表项缺字段，不能伪排序）", () => {
    for (const sort of ["recentpopular", "popular", "rating", "lastUpdate", "createDate", "fileSize"]) {
      expect(comparatorForSort(sort, "ASC")).toBeNull();
    }
  });
});
