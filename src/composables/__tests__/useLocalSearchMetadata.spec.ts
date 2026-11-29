/**
 * 本地索引搜索结果 → 卡片/详情用 OnlineMod 的字段映射（第八十四轮）。
 *
 * 目标：索引里已存的作者 / 更新时间 / 体积必须原样带到前端对象上，
 * 详情页无需再为这三项发一次 `online_detail` 请求。
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { ref } from "vue";

vi.mock("vue-i18n", async (importOriginal) => {
  const actual = await importOriginal<typeof import("vue-i18n")>();
  return { ...actual, useI18n: () => ({ t: (key: string) => key }) };
});

vi.mock("../../online/service", () => ({ searchLocalMods: vi.fn() }));

vi.mock("../../online/translation", () => ({ applyExternalTitles: vi.fn() }));

vi.mock("../../sessionState", async () => {
  const { ref } = await vi.importActual<typeof import("vue")>("vue");
  return { localSearchEnabled: ref(true) };
});

import { searchLocalMods } from "../../online/service";
import { useLocalSearch } from "../online/useLocalSearch";

function setup() {
  const indexStatus = ref(null);
  const localSearch = useLocalSearch({
    indexStatus,
    refreshIndexStatus: vi.fn(async () => {}),
    resetScrollToTop: vi.fn(),
  });
  return { localSearch };
}

beforeEach(() => {
  vi.clearAllMocks();
});

describe("useLocalSearch: 索引固定元数据透传", () => {
  it("作者 / 更新时间 / 体积 / 分类从索引结果原样带到 OnlineMod", async () => {
    vi.mocked(searchLocalMods).mockResolvedValue({
      query: "mangrove",
      total: 1,
      offset: 0,
      limit: 60,
      indexed: 41457,
      totalCount: 41450,
      indexDone: true,
      indexPending: false,
      cached: 0,
      hasCjk: false,
      lang: "zh",
      items: [
        {
          modId: 1001,
          title: "38k_B-Mangrove",
          creator: "Myk38k",
          lastUpdate: "2019-11-16T16:15:11.673",
          thumbnail: null,
          installs: 2782,
          installsTruncated: false,
          rating: null,
          modStatus: null,
          userInstalled: false,
          userDownloaded: false,
          updateAvailable: false,
          gameTitleId: 2,
          tagIds: [15],
          tagNames: ["Random Maps"],
          fileSize: 2048,
          raw: {},
          zhTitle: null,
          matchedBy: "creator",
        },
      ],
    });

    const { localSearch } = setup();
    await localSearch.runLocalSearch("mangrove");

    const item = localSearch.localItems.value[0];
    expect(item.modId).toBe(1001);
    expect(item.creator).toBe("Myk38k");
    expect(item.lastUpdate).toBe("2019-11-16T16:15:11.673");
    expect(item.fileSize).toBe(2048);
    expect(item.tagNames).toEqual(["Random Maps"]);
  });

  it("索引缺作者 / 时间 / 体积时保持 null，不伪造默认值", async () => {
    vi.mocked(searchLocalMods).mockResolvedValue({
      query: "bare",
      total: 1,
      offset: 0,
      limit: 60,
      indexed: 1,
      totalCount: 1,
      indexDone: true,
      indexPending: false,
      cached: 0,
      hasCjk: false,
      lang: "zh",
      items: [
        {
          modId: 2002,
          title: "Bare Mod",
          creator: null,
          lastUpdate: null,
          thumbnail: null,
          installs: null,
          installsTruncated: false,
          rating: null,
          modStatus: null,
          userInstalled: false,
          userDownloaded: false,
          updateAvailable: false,
          gameTitleId: null,
          tagIds: [],
          tagNames: [],
          fileSize: null,
          raw: {},
          zhTitle: null,
          matchedBy: "title",
        },
      ],
    });

    const { localSearch } = setup();
    await localSearch.runLocalSearch("bare");

    const item = localSearch.localItems.value[0];
    expect(item.creator).toBeNull();
    expect(item.lastUpdate).toBeNull();
    expect(item.fileSize).toBeNull();
  });
});
