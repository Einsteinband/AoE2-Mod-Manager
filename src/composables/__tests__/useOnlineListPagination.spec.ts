/**
 * 第 104 轮：useOnlineList 的分页 / 排序 / 缓存 / 429 行为测试。
 *
 * 关键约束：
 * - 官方 `/Find` 的 start 是页码（1 起），第 N 个缓存页 == 第 N 个服务器页；
 * - ASC 从最后一页反向取页，请求用 DESC 取同一页再页内反转；
 * - 缓存只允许拼同批次（10 分钟内）的页，旧深页必须拒绝；
 * - 切换排序要整体重建（页游标归零），旧请求 / 旧缓存不能污染新列表；
 * - 429 遵循 Retry-After 冷却，冷却期内不再发请求。
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { nextTick, ref } from "vue";
import type { OnlineMod } from "../../online/types";

vi.mock("../../online/cache", () => ({
  readCachedPages: vi.fn(async () => []),
  readInstalledPages: vi.fn(async () => []),
}));

vi.mock("../../online/service", () => ({
  findMods: vi.fn(),
  installedMods: vi.fn(),
  listIndexByCreateDate: vi.fn(),
}));

vi.mock("../../online/errors", () => ({
  messageOf: vi.fn((e: unknown) => (e as { message?: string })?.message ?? "err"),
  rawMessageOf: vi.fn(() => "err"),
}));

vi.mock("../../online/networkError", async () => {
  const { ref } = await vi.importActual<typeof import("vue")>("vue");
  return {
    isNetworkError: ref(false),
    isNetworkFailure: vi.fn(() => false),
    noteRequestFailure: vi.fn(),
  };
});

vi.mock("../../online/sessionVerdict", () => ({ isUnauthenticatedError: vi.fn(() => false) }));

vi.mock("../../sessionState", async () => {
  const { ref } = await vi.importActual<typeof import("vue")>("vue");
  return {
    sessionPhase: ref("online"),
    setStatusMessageKey: vi.fn(),
  };
});

import { readCachedPages } from "../../online/cache";
import { findMods, listIndexByCreateDate } from "../../online/service";
import { sessionPhase, setStatusMessageKey } from "../../sessionState";
import { useOnlineList } from "../online/useOnlineList";
const readCachedPagesMock = vi.mocked(readCachedPages);
const findModsMock = vi.mocked(findMods);
const listIndexByCreateDateMock = vi.mocked(listIndexByCreateDate);
const setStatusMock = vi.mocked(setStatusMessageKey);

function setSessionPhase(value: "online" | "offline" | "checking"): void {
  (sessionPhase as unknown as { value: string }).value = value;
}

function mod(modId: number, title = `mod-${modId}`): OnlineMod {
  return {
    modId,
    title,
    creator: "c",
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

function ids(mods: OnlineMod[]): number[] {
  return mods.map((m) => m.modId);
}

function result(items: OnlineMod[], total: number | null) {
  return { items, totalCount: total, serverMessage: null, isLoggedOn: true };
}

/**
 * 本地索引返回体（`online_index_list`）的最小形状：只写被测字段。
 * createDate（ASC / DESC）现在整段读它，不再走 cache / `/Find`。
 */
function localResult(items: OnlineMod[], total: number, coverage = total) {
  return {
    query: "",
    total,
    offset: 0,
    limit: 24,
    indexed: total,
    totalCount: total,
    indexDone: true,
    indexPending: false,
    cached: 0,
    hasCjk: false,
    createDateCoverage: coverage,
    createDateBackfillComplete: false,
    createDateBackfillRunning: false,
    lang: "zh",
    items: items.map((item) => ({ ...item, zhTitle: null, matchedBy: "createDate" })),
  } as never;
}

let now = 1_000_000;

function makeList(sortValue = "lastUpdate", orderValue: "DESC" | "ASC" = "DESC", queryValue = "") {
  const sort = ref(sortValue);
  const order = ref<"DESC" | "ASC">(orderValue);
  const list = useOnlineList({
    selection: { selected: ref(null), select: vi.fn() } as never,
    query: ref(queryValue),
    sort,
    order,
    scrollEl: ref(null),
    hydrateList: vi.fn(),
    syncImages: vi.fn(),
    onUnauthorized: vi.fn(),
    onNetworkInterrupted: vi.fn(),
    clearLocalSearch: () => false,
  });
  return { list, sort, order };
}

beforeEach(() => {
  vi.clearAllMocks();
  now = 1_000_000;
  vi.spyOn(Date, "now").mockImplementation(() => now);
  readCachedPagesMock.mockResolvedValue([]);
  findModsMock.mockReset();
  listIndexByCreateDateMock.mockReset();
  setSessionPhase("online");
});

describe("最新区与滚动缓存", () => {
  it("网络首屏与第 2 页都属于已加载官方结果，列表连续追加", async () => {
    findModsMock.mockImplementation(async (args) => {
      const start = args.start ?? 1;
      return result(Array.from({ length: 24 }, (_, i) => mod((start - 1) * 24 + i + 1)), 120);
    });
    const { list } = makeList();
    await list.reload();
    expect(list.items.value).toHaveLength(24);

    now += 1000;
    await list.loadMore();
    expect(list.items.value).toHaveLength(48);
    expect(ids(list.items.value)).toEqual(Array.from({ length: 48 }, (_, i) => i + 1));
  });

  it("新鲜缓存读回两页立即显示；网络慢也不阻塞首屏", async () => {
    readCachedPagesMock.mockResolvedValue([
      { key: "p1", start: 1, totalCount: 120, items: Array.from({ length: 24 }, (_, i) => mod(i + 1)), savedAtMs: now },
      { key: "p2", start: 2, totalCount: 120, items: Array.from({ length: 24 }, (_, i) => mod(25 + i)), savedAtMs: now },
    ] as never);
    findModsMock.mockReturnValue(new Promise(() => {}) as never);
    const { list } = makeList();
    const reloading = list.reload();
    await reloading;
    // 缓存已上屏；后台首屏刷新仍在飞，不改变 items / 不阻塞 reload
    expect(list.items.value).toHaveLength(48);
    expect(list.loading.value).toBe(false);
    expect(findModsMock).toHaveBeenCalledTimes(1);
  });

  it("旧批次缓存页也不等待网络：先追加第 2 页，再后台刷新", async () => {
    const stale = now - 5 * 60 * 60 * 1000;
    readCachedPagesMock.mockImplementation(async (args) => {
      if (args.start === 1) {
        return [
          { key: "p1", start: 1, totalCount: 120, items: Array.from({ length: 24 }, (_, i) => mod(i + 1)), savedAtMs: now },
        ] as never;
      }
      if (args.start === 2) {
        return [
          { key: "p2", start: 2, totalCount: 120, items: Array.from({ length: 24 }, (_, i) => mod(25 + i)), savedAtMs: stale },
        ] as never;
      }
      return [] as never;
    });
    findModsMock.mockReturnValue(new Promise(() => {}) as never);
    const { list } = makeList();
    await list.reload();
    expect(list.items.value).toHaveLength(24);

    now += 1000;
    await list.loadMore();
    // 第 2 页虽不在首屏 10 分钟批次内，仍立即展示；网络刷新不阻塞
    expect(list.items.value).toHaveLength(48);
    expect(ids(list.items.value).slice(24)).toEqual(Array.from({ length: 24 }, (_, i) => 25 + i));
    expect(findModsMock).toHaveBeenCalledTimes(2);
  });

  it("后台首屏刷新只替换第 1 页，已显示的第 2 页缓存保持不动", async () => {
    readCachedPagesMock.mockResolvedValue([
      { key: "p1", start: 1, totalCount: 120, items: Array.from({ length: 24 }, (_, i) => mod(i + 1)), savedAtMs: now },
      { key: "p2", start: 2, totalCount: 120, items: Array.from({ length: 24 }, (_, i) => mod(25 + i)), savedAtMs: now },
    ] as never);
    let resolveFirst!: (value: ReturnType<typeof result>) => void;
    findModsMock.mockReturnValue(new Promise((resolve) => { resolveFirst = resolve as never; }) as never);
    const { list } = makeList();
    await list.reload();
    expect(list.items.value).toHaveLength(48);

    resolveFirst(result(Array.from({ length: 24 }, (_, i) => mod(900 + i)), 120));
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    expect(list.items.value).toHaveLength(48);
    expect(ids(list.items.value).slice(0, 24)).toEqual(Array.from({ length: 24 }, (_, i) => 900 + i));
    expect(ids(list.items.value).slice(24)).toEqual(Array.from({ length: 24 }, (_, i) => 25 + i));
  });

  it("缓存首屏后台刷新失败时保留缓存，不清空列表", async () => {
    readCachedPagesMock.mockResolvedValue([
      {
        key: "p1",
        start: 1,
        totalCount: 120,
        items: Array.from({ length: 24 }, (_, i) => mod(i + 1)),
        savedAtMs: now,
      },
    ] as never);
    findModsMock.mockRejectedValue(new Error("network down"));
    const { list } = makeList();
    await list.reload();
    expect(list.items.value).toHaveLength(24);
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    expect(list.items.value).toHaveLength(24);
    expect(list.error.value).toBeNull();
    expect(setStatusMock).toHaveBeenCalledWith("statusbar.offlineHint");
  });

  it("缓存页后台刷新失败时保留已显示的第 2 页", async () => {
    let call = 0;
    findModsMock.mockImplementation(async () => {
      call += 1;
      if (call === 1) return result(Array.from({ length: 24 }, (_, i) => mod(i + 1)), 120);
      throw new Error("network down");
    });
    const { list } = makeList();
    await list.reload();
    expect(list.items.value).toHaveLength(24);

    readCachedPagesMock.mockResolvedValue([
      { key: "p2", start: 2, totalCount: 120, items: Array.from({ length: 24 }, (_, i) => mod(25 + i)), savedAtMs: now },
    ] as never);
    now += 1000;
    await list.loadMore();
    await Promise.resolve();
    await Promise.resolve();
    expect(list.items.value).toHaveLength(48);
    expect(list.moreError.value).toBeNull();
    expect(setStatusMock).toHaveBeenCalledWith("statusbar.refreshFailed");
  });

  it("缓存读取键跟随当前排序/方向/查询，不读取其他列表条件的缓存", async () => {
    // createDate 已整体切到本地索引：DESC 也不读 online_cache、不发 /Find
    listIndexByCreateDateMock.mockResolvedValue(localResult([mod(1)], 1));
    const { list, sort } = makeList("createDate", "DESC");
    await list.reload();
    expect(listIndexByCreateDateMock).toHaveBeenCalledWith(
      expect.objectContaining({ offset: 0, order: "DESC" }),
    );
    expect(readCachedPagesMock).not.toHaveBeenCalled();
    expect(findModsMock).not.toHaveBeenCalled();

    // 非 createDate 排序仍走缓存，且 key 跟随排序 / 方向 / 查询
    sort.value = "popular";
    now += 3000;
    await list.reload();
    expect(readCachedPagesMock).toHaveBeenLastCalledWith(
      expect.objectContaining({ sort: "popular", order: "DESC", query: "" }),
    );

    const searched = makeList("lastUpdate", "DESC", "tree");
    await searched.list.reload();
    expect(readCachedPagesMock).toHaveBeenLastCalledWith(
      expect.objectContaining({ sort: "lastUpdate", order: "DESC", query: "tree" }),
    );
  });

  it("新一轮首屏刷新成功后，官方结果整体替换，历史卡片位置由已加载官方长度决定", async () => {
    let call = 0;
    findModsMock.mockImplementation(async () => {
      call += 1;
      return call === 1
        ? result(Array.from({ length: 24 }, (_, i) => mod(i + 1)), 120)
        : result([mod(900), mod(901), mod(902)], 120);
    });
    const { list } = makeList();
    await list.reload();
    expect(list.items.value).toHaveLength(24);

    now += 3000;
    await list.reload(true);
    expect(ids(list.items.value)).toEqual([900, 901, 902]);
  });
});

describe("DESC 分页", () => {
  it("首页 start=1；翻页按服务器页号递增；lastUpdate 参数原样传，createDate 切本地索引", async () => {
    findModsMock.mockImplementation(async (args) => {
      const start = args.start ?? 1;
      const items = Array.from({ length: 24 }, (_, i) => mod((start - 1) * 24 + i + 1));
      return result(items, 120);
    });
    const { list, sort } = makeList("lastUpdate", "DESC");
    await list.reload();
    expect(findModsMock).toHaveBeenNthCalledWith(1, expect.objectContaining({ start: 1, sort: "lastUpdate", order: "DESC" }));
    expect(ids(list.items.value)).toEqual(Array.from({ length: 24 }, (_, i) => 1 + i));

    now += 1000;
    await list.loadMore();
    expect(findModsMock).toHaveBeenNthCalledWith(2, expect.objectContaining({ start: 2, order: "DESC" }));
    expect(list.items.value).toHaveLength(48);

    // 换 createDate 后改读本地索引：DESC 也只把方向交给索引，不再从 start=1 取服务器页
    findModsMock.mockClear();
    listIndexByCreateDateMock.mockResolvedValue(
      localResult(Array.from({ length: 24 }, (_, i) => mod(100 + i)), 24),
    );
    sort.value = "createDate";
    now += 3000;
    // earliestLocalMode 由 watch 驱动，必须先让 watcher 跑完再 reload
    await nextTick();
    await list.reload();
    expect(listIndexByCreateDateMock).toHaveBeenCalledWith(
      expect.objectContaining({ offset: 0, order: "DESC" }),
    );
    expect(findModsMock).not.toHaveBeenCalled();
    expect(list.items.value).toHaveLength(24);
  });
});

describe("全部服务端排序共用同一分页链路", () => {
  const serverSorts = ["recentpopular", "popular", "rating", "lastUpdate", "createDate", "modName", "creatorName"];

  for (const sort of serverSorts) {
    // createDate（ASC / DESC 都算）已整体切到本地索引，不再走服务器分页。
    if (sort === "createDate") continue;
    it(`${sort} · DESC 首屏 start=1，后续 start=2，正常追加 48 条`, async () => {
      findModsMock.mockImplementation(async (args) => {
        const start = args.start ?? 1;
        return result(Array.from({ length: 24 }, (_, i) => mod((start - 1) * 24 + i + 1)), 120);
      });
      const { list } = makeList(sort, "DESC");

      await list.reload();
      expect(findModsMock).toHaveBeenNthCalledWith(
        1,
        expect.objectContaining({ start: 1, count: 24, sort, order: "DESC" }),
      );
      expect(list.items.value).toHaveLength(24);

      now += 1000;
      await list.loadMore();
      expect(findModsMock).toHaveBeenNthCalledWith(
        2,
        expect.objectContaining({ start: 2, count: 24, sort, order: "DESC" }),
      );
      expect(list.items.value).toHaveLength(48);
      expect(list.hasMore.value).toBe(true);
      expect(list.moreError.value).toBeFalsy();
    });

    it(`${sort} · ASC 先 count=1 探针取总数，再反向 start=5 / 4`, async () => {
      findModsMock.mockImplementation(async (args) => {
        if (args.count === 1) return result([mod(999)], 120);
        const start = args.start ?? 1;
        return result(Array.from({ length: 24 }, (_, i) => mod((start - 1) * 24 + i + 1)), 120);
      });
      const { list } = makeList(sort, "ASC");

      await list.reload();
      expect(findModsMock).toHaveBeenNthCalledWith(
        1,
        expect.objectContaining({ start: 1, count: 1, sort, order: "DESC" }),
      );
      expect(findModsMock).toHaveBeenNthCalledWith(
        2,
        expect.objectContaining({ start: 5, count: 24, sort, order: "DESC" }),
      );
      expect(list.items.value).toHaveLength(24);
      expect(list.totalCount.value).toBe(120);

      now += 1000;
      await list.loadMore();
      expect(findModsMock).toHaveBeenNthCalledWith(
        3,
        expect.objectContaining({ start: 4, count: 24, sort, order: "DESC" }),
      );
      expect(list.items.value).toHaveLength(48);
    });
  }
});

describe("ASC 反向分页", () => {
  it("先探测 total，再按页码反向取窗口并页内反转", async () => {
    findModsMock.mockImplementation(async (args) => {
      if (args.count === 1) return result([mod(999)], 120);
      const start = args.start ?? 1;
      // total=120 → 5 页；start=5 是第 5 页（97..120），DESC 页内 97 最新 → 120 最旧
      const items = Array.from({ length: 24 }, (_, i) => mod((start - 1) * 24 + i + 1));
      return result(items, 120);
    });
    const { list } = makeList("lastUpdate", "ASC");
    await list.reload();

    expect(findModsMock).toHaveBeenNthCalledWith(1, expect.objectContaining({ start: 1, count: 1, order: "DESC" }));
    expect(findModsMock).toHaveBeenNthCalledWith(
      2,
      expect.objectContaining({ start: 5, count: 24, order: "DESC", sort: "lastUpdate" }),
    );
    // 页内反转：120（最旧）排第一
    expect(ids(list.items.value)[0]).toBe(120);
    expect(ids(list.items.value)[23]).toBe(97);

    findModsMock.mockClear();
    now += 1000;
    await list.loadMore();
    expect(findModsMock).toHaveBeenCalledWith(expect.objectContaining({ start: 4 }));
    expect(ids(list.items.value)[24]).toBe(96);
  });

  it("服务端没有可信 total：明确失败，不退回 DESC 首页冒充最早", async () => {
    findModsMock.mockImplementation(async (args) => {
      if (args.count === 1) return result([], null);
      return result([mod(1), mod(2)], null);
    });
    const { list } = makeList("lastUpdate", "ASC");
    await list.reload();
    expect(findModsMock).toHaveBeenCalledTimes(1);
    expect(findModsMock).toHaveBeenCalledWith(expect.objectContaining({ count: 1, order: "DESC" }));
    expect(list.items.value).toEqual([]);
    expect(setStatusMock).toHaveBeenCalledWith("statusbar.refreshFailed");
  });
});

describe("ASC 缓存优先（离线可用）", () => {
  it("先用官方 probe 拿本次 total，再按该 total 反向拼缓存页", async () => {
    findModsMock.mockImplementation(async (args) => {
      if (args.count === 1) return result([mod(999)], 48);
      return result([], 48);
    });
    readCachedPagesMock.mockImplementation(async (args) => {
      const start = args.start;
      const total = 48;
      if (start === 2) {
        return [
          {
            key: "k2",
            start: 2,
            totalCount: total,
            items: Array.from({ length: 24 }, (_, i) => mod(25 + i)),
            savedAtMs: now,
          },
        ] as never;
      }
      if (start === 1) {
        return [
          { key: "k1", start: 1, totalCount: total, items: [mod(1), mod(2)], savedAtMs: now },
        ] as never;
      }
      return [] as never;
    });
    const { list } = makeList("lastUpdate", "ASC");
    await list.reload();
    // 缓存先满足窗口；仍会发一次 total 探针 + 一次后台首屏刷新，不等待第二页列表
    expect(findModsMock).toHaveBeenCalledTimes(2);
    expect(findModsMock).toHaveBeenCalledWith(expect.objectContaining({ start: 1, count: 1, order: "DESC" }));
    // 缓存读取必须用本次 total 算出的 2/1，而不是旧头部 total
    expect(readCachedPagesMock.mock.calls.map(([args]) => args.start)).toEqual([2, 1]);
    expect(ids(list.items.value)[0]).toBe(48);
    expect(ids(list.items.value).slice(-2)).toEqual([2, 1]);
  });
});

describe("缓存批次", () => {  it("旧批次深页被拒绝：只拼同批次页，页游标只推进命中的页数", async () => {
    const fresh = Array.from({ length: 24 }, (_, i) => mod(100 + i));
    const stale = Array.from({ length: 24 }, (_, i) => mod(200 + i));
    readCachedPagesMock.mockResolvedValue([
      { key: "k1", start: 1, totalCount: 120, items: fresh, savedAtMs: now },
      { key: "k2", start: 2, totalCount: 120, items: stale, savedAtMs: now - 10 * 24 * 3600 * 1000 },
    ] as never);

    const { list } = makeList();
    await list.reload();
    expect(ids(list.items.value)).toEqual(ids(fresh));

    // 下一次 loadMore 的缓存 key 必须从服务器第 2 页开始，而不是把旧页拼进来
    readCachedPagesMock.mockClear();
    readCachedPagesMock.mockResolvedValue([]);
    findModsMock.mockImplementation(async (args) => result([mod((args.start ?? 1) + 300)], 120));
    now += 1000;
    await list.loadMore();
    expect(findModsMock).toHaveBeenCalledWith(expect.objectContaining({ start: 2 }));
  });
});

describe("切换排序 / 方向", () => {
  it("切排序整体重建：不保留旧列表、请求从 start=1 重新开始", async () => {
    findModsMock.mockImplementation(async (args) => result([mod((args.start ?? 1) * 10)], 50));
    const { list, sort, order } = makeList("lastUpdate", "DESC");
    await list.reload();
    expect(ids(list.items.value)).toEqual([10]);

    findModsMock.mockClear();
    sort.value = "popular";
    now += 3000;
    await list.reload();
    expect(findModsMock).toHaveBeenCalledWith(expect.objectContaining({ start: 1, sort: "popular", order: "DESC" }));
    expect(ids(list.items.value)).toEqual([10]);

    findModsMock.mockClear();
    order.value = "ASC";
    now += 3000;
    await list.reload();
    // ASC 先探测 total，再反向取窗口
    expect(findModsMock).toHaveBeenNthCalledWith(1, expect.objectContaining({ count: 1, order: "DESC" }));
    expect(findModsMock).toHaveBeenNthCalledWith(2, expect.objectContaining({ start: 3, order: "DESC" }));
  });
});

describe("顶栏手动刷新", () => {
  it("缓存新鲜且距上次请求不足 2 秒时，forceNetwork 仍强制请求官方首屏", async () => {
    readCachedPagesMock.mockResolvedValue([
      {
        key: "fresh",
        start: 1,
        totalCount: 120,
        items: Array.from({ length: 24 }, (_, i) => mod(100 + i)),
        savedAtMs: now,
      },
    ] as never);
    findModsMock.mockImplementation(async () => result([mod(999)], 120));

    const { list } = makeList("lastUpdate", "DESC");
    await list.reload();
    // 缓存先显示，同时后台刷新首屏；不是“永远不发请求”
    expect(findModsMock).toHaveBeenCalledTimes(1);

    // 不推进时间：正常 reload 会再排一次后台刷新，手动刷新必须立即发请求
    await list.reload(true);
    expect(findModsMock).toHaveBeenCalledTimes(2);
    expect(findModsMock).toHaveBeenLastCalledWith(expect.objectContaining({ start: 1, order: "DESC" }));
    expect(ids(list.items.value)).toEqual([999]);
    expect(setStatusMock).toHaveBeenCalledWith("statusbar.freshAt", expect.anything());
  });
});

describe("排序切换必须刷新", () => {  it("切换到新鲜缓存的排序：先显示缓存，仍必须发官方首屏请求", async () => {
    readCachedPagesMock.mockResolvedValue([
      {
        key: "cached",
        start: 1,
        totalCount: 120,
        items: Array.from({ length: 24 }, (_, i) => mod(100 + i)),
        savedAtMs: now,
      },
    ] as never);
    findModsMock.mockImplementation(async () => result([mod(999)], 120));
    const { list, sort } = makeList("lastUpdate", "DESC");
    await list.reload();
    // 首次缓存先显示，后台刷新同排序首屏
    expect(findModsMock).toHaveBeenCalledTimes(1);

    findModsMock.mockClear();
    setStatusMock.mockClear();
    sort.value = "popular";
    await list.reload();
    // 缓存先上屏，后台刷新同一排序首屏
    expect(ids(list.items.value)).toEqual(Array.from({ length: 24 }, (_, i) => 100 + i));
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    expect(ids(list.items.value)).toEqual([999]);
    expect(setStatusMock).toHaveBeenCalledWith("statusbar.cacheLoaded");
    expect(setStatusMock).toHaveBeenCalledWith("statusbar.refreshing");
    expect(setStatusMock).toHaveBeenCalledWith("statusbar.freshAt", expect.anything());
  });

  it("ASC 用本次官方 total，不被缓存头部旧 total 污染", async () => {
    findModsMock.mockImplementation(async () => result([mod(999)], 48));
    readCachedPagesMock.mockImplementation(async (args) => {
      if (args.start === 2) {
        return [
          { key: "new-deep", start: 2, totalCount: 48, items: [mod(3), mod(4)], savedAtMs: now },
        ] as never;
      }
      if (args.start === 1) {
        return [
          { key: "old-head", start: 1, totalCount: 120, items: [mod(1), mod(2)], savedAtMs: now },
        ] as never;
      }
      if (args.start === 5) {
        return [
          { key: "old-deep", start: 5, totalCount: 120, items: [mod(97)], savedAtMs: now },
        ] as never;
      }
      return [] as never;
    });
    const { list } = makeList("lastUpdate", "ASC");
    await list.reload();
    expect(findModsMock).toHaveBeenCalledWith(expect.objectContaining({ count: 1, order: "DESC" }));
    expect(findModsMock).not.toHaveBeenCalledWith(expect.objectContaining({ start: 5 }));
    expect(readCachedPagesMock.mock.calls.map(([args]) => args.start)).toEqual([2, 1]);
    expect(ids(list.items.value)).toEqual([4, 3, 2, 1]);
    expect(list.totalCount.value).toBe(48);
  });
});

describe("空响应与状态", () => {
  it("非零 serverCode + 24 条有效数据仍正常展示，不以 isLoggedOn=false 拦截公开列表", async () => {
    findModsMock.mockResolvedValue({
      ...result(Array.from({ length: 24 }, (_, i) => mod(i + 1)), 41451),
      isLoggedOn: false,
      isLoggedOnKnown: true,
      serverCode: -1,
      dataAcceptedDespiteCode: true,
    });
    const { list } = makeList("recentpopular", "DESC");
    await list.reload();
    expect(list.items.value).toHaveLength(24);
    expect(setStatusMock).not.toHaveBeenCalledWith("statusbar.refreshFailed");
    expect(setStatusMock).toHaveBeenCalledWith("statusbar.freshAt", expect.anything());
  });

  it("认证离线但网络可用：公开列表仍发 /Find，不被登录态阻断", async () => {
    setSessionPhase("offline");
    findModsMock.mockImplementation(async (args) => {
      const start = args.start ?? 1;
      return result(Array.from({ length: 24 }, (_, i) => mod((start - 1) * 24 + i + 1)), 120);
    });
    const { list } = makeList("recentpopular", "DESC");

    await list.reload();
    expect(findModsMock).toHaveBeenCalledWith(
      expect.objectContaining({ start: 1, sort: "recentpopular", order: "DESC" }),
    );
    expect(list.items.value).toHaveLength(24);
    expect(setStatusMock).not.toHaveBeenCalledWith("statusbar.offlineHint");

    now += 1000;
    await list.loadMore();
    expect(list.items.value).toHaveLength(48);
  });

  it("异常空响应不清空已有列表、不标记刷新成功", async () => {
    let call = 0;
    findModsMock.mockImplementation(async () => {
      call += 1;
      if (call === 1) return result(Array.from({ length: 24 }, (_, i) => mod(i + 1)), 120);
      return result([], 120);
    });
    const { list } = makeList();
    await list.reload();
    expect(list.items.value).toHaveLength(24);

    setStatusMock.mockClear();
    now += 3000;
    await list.reload(true);
    expect(list.items.value).toHaveLength(24);
    expect(setStatusMock).not.toHaveBeenCalledWith("statusbar.freshAt", expect.anything());
    expect(setStatusMock).toHaveBeenCalledWith("statusbar.refreshFailed");
  });

  it("合法空列表显示空结果，不报刷新失败", async () => {
    findModsMock.mockResolvedValue(result([], 0));
    const { list } = makeList();
    await list.reload();
    expect(list.items.value).toEqual([]);
    expect(setStatusMock).toHaveBeenCalledWith("statusbar.emptyResult");
    expect(setStatusMock).not.toHaveBeenCalledWith("statusbar.refreshFailed");
  });

  it("切换排序且无缓存时请求失败：不保留上一种排序的卡片", async () => {
    let call = 0;
    findModsMock.mockImplementation(async () => {
      call += 1;
      if (call === 1) return result(Array.from({ length: 24 }, (_, i) => mod(i + 1)), 120);
      throw { kind: "parse", message: "aoe2mm:err:online.findInconsistentPage", status: null };
    });
    const { list, sort } = makeList();
    await list.reload();
    expect(list.items.value).toHaveLength(24);

    setStatusMock.mockClear();
    sort.value = "popular";
    await list.reload();
    expect(list.items.value).toEqual([]);
    expect(setStatusMock).toHaveBeenCalledWith("statusbar.refreshFailed");
  });

  it("异常空页缓存（items=[] 且 total=null）不被命中，改走官方请求", async () => {
    readCachedPagesMock.mockResolvedValue([
      { key: "bad-empty", start: 1, totalCount: null, items: [], savedAtMs: now },
    ] as never);
    findModsMock.mockImplementation(async () => result(Array.from({ length: 24 }, (_, i) => mod(i + 1)), 120));

    const { list } = makeList();
    await list.reload();
    expect(findModsMock).toHaveBeenCalledTimes(1);
    expect(list.items.value).toHaveLength(24);
    expect(setStatusMock).not.toHaveBeenCalledWith("statusbar.cacheLoaded");
    expect(setStatusMock).toHaveBeenCalledWith("statusbar.freshAt", expect.anything());
  });

  it("缓存中的合法空列表（total=0）显示空结果，而不是普通缓存提示", async () => {
    readCachedPagesMock.mockResolvedValue([
      { key: "legit-empty", start: 1, totalCount: 0, items: [], savedAtMs: now },
    ] as never);
    const { list } = makeList();
    await list.reload();
    expect(list.items.value).toEqual([]);
    // 空缓存先按合法空结果显示；后台仍会刷新首屏确认
    expect(findModsMock).toHaveBeenCalledTimes(1);
    expect(setStatusMock).toHaveBeenCalledWith("statusbar.emptyResult");
    expect(setStatusMock).not.toHaveBeenCalledWith("statusbar.cacheLoaded");
  });

  it("start=4 被官方业务拒绝：保留 72 条、页游标不推进，重试仍请求 start=4", async () => {
    findModsMock.mockImplementation(async (args) => {
      const start = args.start ?? 1;
      if (start === 4) {
        throw { kind: "server", message: "aoe2mm:err:online.findServiceRejectedNoMessage", status: 200 };
      }
      return result(Array.from({ length: 24 }, (_, i) => mod((start - 1) * 24 + i + 1)), 120);
    });
    const { list } = makeList();
    await list.reload();
    now += 1000;
    await list.loadMore();
    now += 1000;
    await list.loadMore();
    expect(list.items.value).toHaveLength(72);

    now += 1000;
    await list.loadMore();
    expect(list.items.value).toHaveLength(72);
    expect(list.moreError.value).toBeTruthy();
    expect(setStatusMock).toHaveBeenCalledWith("statusbar.refreshFailed");
    expect(list.hasMore.value).toBe(true);

    // 重试必须重新请求同一个 start，而不是跳过失败页
    now += 1000;
    await list.loadMore();
    const starts = findModsMock.mock.calls.map(([args]) => args.start);
    expect(starts.filter((start) => start === 4)).toHaveLength(2);
    expect(list.items.value).toHaveLength(72);
  });

  it("普通翻页命中缓存时先追加，再后台刷新同一页", async () => {
    findModsMock.mockResolvedValue(result(Array.from({ length: 24 }, (_, i) => mod(i + 1)), 120));
    const { list } = makeList();
    await list.reload();
    findModsMock.mockClear();

    readCachedPagesMock.mockResolvedValue([
      {
        key: "p2",
        start: 2,
        totalCount: 120,
        items: Array.from({ length: 24 }, (_, i) => mod(25 + i)),
        savedAtMs: now,
      },
    ] as never);
    now += 1000;
    await list.loadMore();
    // 缓存页立即追加；随后后台刷新同页
    expect(list.items.value).toHaveLength(48);
    await Promise.resolve();
    await Promise.resolve();
    expect(findModsMock).toHaveBeenCalledTimes(1);
    expect(findModsMock).toHaveBeenCalledWith(expect.objectContaining({ start: 2 }));
  });
});

describe("缓存页与服务器页稳定映射", () => {
  for (const serverFirstPageLength of [10, 12, 15]) {
    it(`缓存第1页 12 条 → 服务器第1页 ${serverFirstPageLength} 条，下一页仍请求服务器第2页`, async () => {
      readCachedPagesMock.mockImplementation(async (args) => {
        if (args.start === 1) {
          return [
            {
              key: "p1-12",
              start: 1,
              totalCount: 60,
              items: Array.from({ length: 12 }, (_, i) => mod(i + 1)),
              savedAtMs: now,
            },
          ] as never;
        }
        return [] as never;
      });
      findModsMock.mockImplementation(async (args) => {
        const start = args.start ?? 1;
        if (start === 1) {
          return result(Array.from({ length: serverFirstPageLength }, (_, i) => mod(i + 1)), 60);
        }
        if (start === 2) {
          return result(Array.from({ length: 24 }, (_, i) => mod(25 + i)), 60);
        }
        return result([], 60);
      });
      const { list } = makeList("lastUpdate", "DESC");
      await list.reload();
      // 等后台首屏替换完成
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
      expect(list.items.value).toHaveLength(serverFirstPageLength);

      findModsMock.mockClear();
      now += 1000;
      await list.loadMore();

      expect(findModsMock).toHaveBeenCalledTimes(1);
      expect(findModsMock).toHaveBeenCalledWith(expect.objectContaining({ start: 2, count: 24, order: "DESC" }));
      expect(list.items.value).toHaveLength(serverFirstPageLength + 24);
      // 不允许把服务器条数当 offset：13 / 16 / 25 都不是第 2 页
      expect(findModsMock).not.toHaveBeenCalledWith(expect.objectContaining({ start: 13 }));
      expect(findModsMock).not.toHaveBeenCalledWith(expect.objectContaining({ start: 16 }));
      expect(findModsMock).not.toHaveBeenCalledWith(expect.objectContaining({ start: 25 }));
    });
  }

  it("第2页缓存已存在时立即追加，网络刷新第1页后仍请求服务器第3页", async () => {
    readCachedPagesMock.mockImplementation(async (args) => {
      if (args.start === 1) {
        return [
          {
            key: "p1-12",
            start: 1,
            totalCount: 72,
            items: Array.from({ length: 12 }, (_, i) => mod(i + 1)),
            savedAtMs: now,
          },
          {
            key: "p2-12",
            start: 2,
            totalCount: 72,
            items: Array.from({ length: 12 }, (_, i) => mod(25 + i)),
            savedAtMs: now,
          },
        ] as never;
      }
      return [] as never;
    });
    findModsMock.mockImplementation(async (args) => {
      const start = args.start ?? 1;
      if (start === 1) {
        return result(Array.from({ length: 10 }, (_, i) => mod(i + 1)), 72);
      }
      if (start === 3) {
        return result(Array.from({ length: 24 }, (_, i) => mod(49 + i)), 72);
      }
      return result([], 72);
    });
    const { list } = makeList("lastUpdate", "DESC");
    await list.reload();
    expect(list.items.value).toHaveLength(24);
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    expect(list.items.value).toHaveLength(22);

    findModsMock.mockClear();
    now += 1000;
    await list.loadMore();
    expect(findModsMock).toHaveBeenCalledWith(expect.objectContaining({ start: 3, count: 24, order: "DESC" }));
    expect(findModsMock).not.toHaveBeenCalledWith(expect.objectContaining({ start: 25 }));
    expect(list.items.value).toHaveLength(46);
  });
});

describe("快速切换排序", () => {
  it("旧排序的迟到响应不会覆盖当前排序结果", async () => {
    let resolveSlow: ((value: ReturnType<typeof result>) => void) | null = null;
    findModsMock.mockImplementation(async (args) => {
      if (args.sort === "popular") {
        return new Promise((resolve) => {
          resolveSlow = resolve as never;
        });
      }
      return result([mod(200)], 50);
    });
    // createDate 现在来自本地索引：给它一条独立的本地结果
    listIndexByCreateDateMock.mockResolvedValue(localResult([mod(300)], 50));
    const { list, sort } = makeList("lastUpdate", "DESC");
    await list.reload();

    sort.value = "popular";
    const slow = list.reload();
    // 等慢请求真正发出
    await Promise.resolve();
    await Promise.resolve();
    expect(resolveSlow).not.toBeNull();

    sort.value = "createDate";
    // earliestLocalMode 由 watch 驱动，必须先让 watcher 跑完再 reload
    await nextTick();
    await list.reload();
    expect(ids(list.items.value)).toEqual([300]);

    resolveSlow!(result([mod(500)], 50));
    await slow;
    expect(ids(list.items.value)).toEqual([300]);
    expect(findModsMock).not.toHaveBeenCalledWith(expect.objectContaining({ sort: "createDate" }));
  });
});

describe("发布时间本地数据源（最新 / 最早）", () => {
  it("createDate ASC 只读本地索引，绝不请求 /Find", async () => {
    listIndexByCreateDateMock.mockResolvedValue(
      localResult(Array.from({ length: 24 }, (_, i) => mod(i + 1)), 48, 48),
    );
    const { list } = makeList("createDate", "ASC");
    await list.reload();
    expect(listIndexByCreateDateMock).toHaveBeenCalledWith(
      expect.objectContaining({ offset: 0, order: "ASC", limit: 24 }),
    );
    expect(findModsMock).not.toHaveBeenCalled();
    expect(list.items.value).toHaveLength(24);
    expect(list.totalCount.value).toBe(48);
    expect(list.hasMore.value).toBe(true);
    expect(list.createDateCoverage.value).toBe(48);
  });

  it("createDate DESC 命中本地索引：不发 /Find、不读 online_cache，order 原样透传", async () => {
    const localItems = Array.from({ length: 24 }, (_, i) => mod(500 - i));
    listIndexByCreateDateMock.mockResolvedValue(localResult(localItems, 41_485, 41_485));
    findModsMock.mockResolvedValue(result([mod(9)], 1));

    const { list } = makeList("createDate", "DESC");
    await list.reload();

    // 唯一数据源：本地索引，且方向就是 DESC（「最新发布」不再依赖服务器返回顺序）
    expect(listIndexByCreateDateMock).toHaveBeenCalledTimes(1);
    expect(listIndexByCreateDateMock).toHaveBeenCalledWith(
      expect.objectContaining({ offset: 0, limit: 24, order: "DESC", query: "" }),
    );
    expect(findModsMock).not.toHaveBeenCalled();
    expect(readCachedPagesMock).not.toHaveBeenCalled();
    expect(ids(list.items.value)).toEqual(ids(localItems));
    expect(list.totalCount.value).toBe(41_485);
    expect(list.hasMore.value).toBe(true);
    expect(setStatusMock).toHaveBeenCalledWith("statusbar.cacheLoaded");
  });

  it("最早发布翻页用本地 offset，且仍不请求 /Find", async () => {
    listIndexByCreateDateMock.mockImplementation(async (params) =>
      localResult(
        Array.from({ length: 24 }, (_, i) => mod((params.offset ?? 0) + i + 1)),
        48,
        48,
      ),
    );
    const { list } = makeList("createDate", "ASC");
    await list.reload();
    await list.loadMore();
    expect(listIndexByCreateDateMock).toHaveBeenCalledTimes(2);
    expect(listIndexByCreateDateMock.mock.calls[1][0].offset).toBe(24);
    expect(findModsMock).not.toHaveBeenCalled();
    expect(list.items.value).toHaveLength(48);
  });

  it("最早发布覆盖不足时暴露真实 coverage，不伪装成完整", async () => {
    listIndexByCreateDateMock.mockResolvedValue(localResult([mod(1)], 1, 0));
    const { list } = makeList("createDate", "ASC");
    await list.reload();
    expect(list.createDateCoverage.value).toBe(0);
    expect(list.items.value).toHaveLength(1);
  });

  it("最早发布 ASC→DESC 仍走本地索引，只把方向交给索引排序", async () => {
    listIndexByCreateDateMock.mockImplementation(async (params) =>
      localResult(
        Array.from({ length: 24 }, (_, i) => mod((params.offset ?? 0) + i + 1)),
        24,
        24,
      ),
    );
    const { list, order } = makeList("createDate", "ASC");
    await list.reload();
    expect(listIndexByCreateDateMock).toHaveBeenLastCalledWith(
      expect.objectContaining({ order: "ASC", offset: 0 }),
    );
    expect(findModsMock).not.toHaveBeenCalled();
    listIndexByCreateDateMock.mockClear();

    order.value = "DESC";
    await nextTick();
    await list.reload();
    // 不再退出本地模式：仍只读索引，order 原样透传
    expect(listIndexByCreateDateMock).toHaveBeenCalledWith(
      expect.objectContaining({ order: "DESC", offset: 0 }),
    );
    expect(readCachedPagesMock).not.toHaveBeenCalled();
    expect(findModsMock).not.toHaveBeenCalled();
    expect(list.items.value).toHaveLength(24);
  });

  it("createDate DESC 不再退出本地模式，历史本地结果被索引结果替换", async () => {
    listIndexByCreateDateMock.mockImplementation(async (params) =>
      params.order === "DESC" ? localResult([mod(1)], 1, 1) : localResult([mod(2)], 1, 1),
    );
    findModsMock.mockResolvedValue(result([mod(9)], 1));
    const { list, order } = makeList("createDate", "ASC");
    await list.reload();
    expect(ids(list.items.value)).toEqual([2]);
    listIndexByCreateDateMock.mockClear();

    order.value = "DESC";
    await nextTick();
    await list.reload();
    expect(listIndexByCreateDateMock).toHaveBeenCalledWith(
      expect.objectContaining({ order: "DESC" }),
    );
    expect(findModsMock).not.toHaveBeenCalled();
    expect(ids(list.items.value)).toEqual([1]);
  });

  it("createDate ASC 下 restoreServerRecent 只切到 DESC，数据仍来自本地索引", async () => {
    listIndexByCreateDateMock.mockImplementation(async (params) =>
      localResult([mod(params.order === "DESC" ? 2 : 1)], 1, 1),
    );
    const { list, order } = makeList("createDate", "ASC");
    await list.reload();
    expect(listIndexByCreateDateMock).toHaveBeenCalledTimes(1);
    expect(findModsMock).not.toHaveBeenCalled();

    list.restoreServerRecent();
    expect(order.value).toBe("DESC");
    await nextTick();
    // 生产环境由 OnlineBrowser 的 watch([sort, order]) 触发 reload；这里直接调用模拟该跳。
    await list.reload();
    expect(listIndexByCreateDateMock).toHaveBeenCalledTimes(2);
    expect(listIndexByCreateDateMock).toHaveBeenLastCalledWith(
      expect.objectContaining({ order: "DESC" }),
    );
    expect(findModsMock).not.toHaveBeenCalled();
    expect(ids(list.items.value)).toEqual([2]);
  });

  it("翻页在途时 reload：旧响应不覆盖列表、不残留 loadingMore，新一代仍可翻页", async () => {
    const head1Items = Array.from({ length: 24 }, (_, i) => mod(i + 1));
    const head2Items = Array.from({ length: 24 }, (_, i) => mod(1001 + i));
    const head1 = localResult(head1Items, 48, 48);
    const head2 = localResult(head2Items, 48, 48);
    let resolveA: ((value: never) => void) | null = null;
    let resolveB: ((value: never) => void) | null = null;
    const promiseA = new Promise<never>((resolve) => { resolveA = resolve; });
    const promiseB = new Promise<never>((resolve) => { resolveB = resolve; });

    // 首屏（第一代）
    listIndexByCreateDateMock.mockResolvedValue(head1);
    const { list } = makeList("createDate", "ASC");
    await list.reload();
    expect(list.items.value).toHaveLength(24);

    // 第一代翻页请求 A 发出，暂不 resolve
    listIndexByCreateDateMock.mockImplementation(async (params) =>
      params.offset === 0 ? head1 : promiseA,
    );
    const moreA = list.loadMore();
    await Promise.resolve();
    await Promise.resolve();
    expect(list.loadingMore.value).toBe(true);

    // 新一轮列表生成（reload）：旧 A 变为过期
    listIndexByCreateDateMock.mockImplementation(async (params) =>
      params.offset === 0 ? head2 : promiseA,
    );
    await list.reload();
    expect(ids(list.items.value)).toEqual(ids(head2Items));
    // 重置后旧一代遗留的加载指示必须清掉；此时 A 尚未返回
    expect(list.loadingMore.value).toBe(false);

    // 新一代翻页 B 开始，加载指示点亮
    listIndexByCreateDateMock.mockImplementation(async (params) =>
      params.offset === 0 ? head2 : promiseB,
    );
    const moreB = list.loadMore();
    await Promise.resolve();
    await Promise.resolve();
    expect(list.loadingMore.value).toBe(true);

    // 过期的 A 才返回：不得追加旧卡片，也不得关掉 B 的 loadingMore
    resolveA!(localResult(Array.from({ length: 24 }, (_, i) => mod(501 + i)), 48, 48));
    await moreA;
    expect(ids(list.items.value)).toEqual(ids(head2Items));
    expect(list.loadingMore.value).toBe(true);

    // 新一代 B 正常落页并复位
    resolveB!(localResult(Array.from({ length: 24 }, (_, i) => mod(2001 + i)), 48, 48));
    await moreB;
    expect(list.items.value).toHaveLength(48);
    expect(list.loadingMore.value).toBe(false);
    expect(list.hasMore.value).toBe(false);
  });

  it("本地分页到达末页：hasMore/loadingMore 复位，不再发多余请求", async () => {
    listIndexByCreateDateMock.mockImplementation(async (params) => {
      const offset = params.offset ?? 0;
      return localResult(
        offset === 0
          ? Array.from({ length: 24 }, (_, i) => mod(i + 1))
          : Array.from({ length: 26 }, (_, i) => mod(25 + i)),
        50,
        50,
      );
    });
    const { list } = makeList("createDate", "ASC");
    await list.reload();
    await list.loadMore();

    expect(listIndexByCreateDateMock).toHaveBeenCalledTimes(2);
    expect(list.items.value).toHaveLength(50);
    expect(ids(list.items.value)).toEqual(Array.from({ length: 50 }, (_, i) => i + 1));
    expect(list.hasMore.value).toBe(false);
    expect(list.loadingMore.value).toBe(false);

    // 末页之后再触底不应再请求
    await list.loadMore();
    expect(listIndexByCreateDateMock).toHaveBeenCalledTimes(2);
  });
});

describe("429 Retry-After", () => {
  it("按服务端秒数冷却，冷却期内不再发请求，并提示剩余秒数", async () => {
    findModsMock.mockRejectedValue({ kind: "http", message: "too many", status: 429, retryAfterSecs: 5 });
    const { list } = makeList();
    await list.reload();
    expect(setStatusMock).toHaveBeenCalledWith("statusbar.rateLimited", { seconds: 5 });

    findModsMock.mockClear();
    now += 2100;
    await list.reload(true);
    expect(findModsMock).not.toHaveBeenCalled();
    expect(setStatusMock).toHaveBeenCalledWith("statusbar.rateLimited", { seconds: 3 });
  });

  it("没有 Retry-After 头时按 60 秒兜底", async () => {
    findModsMock.mockRejectedValue({ kind: "http", message: "too many", status: 429 });
    const { list } = makeList();
    await list.reload();
    expect(setStatusMock).toHaveBeenCalledWith("statusbar.rateLimited", { seconds: 60 });
  });
});
