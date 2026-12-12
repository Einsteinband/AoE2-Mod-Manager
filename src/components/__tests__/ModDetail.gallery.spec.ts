import { describe, it, expect, vi, beforeEach } from "vitest";
import { mount, flushPromises } from "@vue/test-utils";
import ModDetail from "../ModDetail.vue";
import OnlineImageGallery from "../online/OnlineImageGallery.vue";
import type { ModEntry } from "../../types";

const mocks = vi.hoisted(() => ({
  modDetail: vi.fn(),
  indexDetail: vi.fn(),
  readDetailCache: vi.fn(),
  /** 捕获订阅回调：用于模拟后台批量事件（封面落地 / 图集落地） */
  readyHandlers: [] as Array<(images: Array<{ modId: number; path: string; url?: string | null }>) => void>,
  galleryReadyHandlers: [] as Array<(hits: Array<{ modId: number; url: string; path: string }>) => void>,
}));

vi.mock("vue-i18n", () => ({
  useI18n: () => ({ t: (key: string) => key }),
}));

vi.mock("../../api", () => ({
  toggleModEnabled: vi.fn(),
  deleteModFiles: vi.fn(),
  revealModFolder: vi.fn(),
  refreshLocalCover: vi.fn(),
  fileUrl: vi.fn((p: string) => p),
}));

vi.mock("../../online/downloadQueue", () => ({
  activeTaskOfMod: vi.fn(() => null),
  latestTaskOfMod: vi.fn(() => null),
}));

vi.mock("../../online/translation", () => ({
  activeTranslation: vi.fn(() => null),
  canTranslateText: vi.fn(() => true),
  isDescriptionLoaded: vi.fn(() => true),
  canTranslateDescription: vi.fn(() => true),
  hasTranslatableText: vi.fn(() => true),
  currentTargetLanguageName: vi.fn(() => "中文"),
  ensureTranslation: vi.fn(),
  isQueued: vi.fn(() => false),
  isShowingOriginal: vi.fn(() => false),
  isTranslating: vi.fn(() => false),
  loadCachedTranslation: vi.fn(() => Promise.resolve()),
  toggleOriginal: vi.fn(),
  translationErrorKind: vi.fn(() => "generic"),
  translationLangEpoch: vi.fn(() => 0),
  translationOf: vi.fn(() => null),
}));

vi.mock("../../userData", () => ({
  customNameOf: vi.fn(() => null),
  isFavorite: vi.fn(() => false),
  setCustomName: vi.fn(() => Promise.resolve()),
  setFavorite: vi.fn(() => Promise.resolve(false)),
}));

vi.mock("../../online/service", () => ({
  openModWebpage: vi.fn(() => Promise.resolve()),
  openModWebviewWindow: vi.fn(() => Promise.resolve()),
  modDetail: mocks.modDetail,
  indexDetail: mocks.indexDetail,
}));

vi.mock("../../online/cache", () => ({
  readDetailCache: mocks.readDetailCache,
}));

vi.mock("../../online/images", () => ({
  fetchImages: vi.fn(),
  localGalleryImages: vi.fn(async () => ({})),
  fetchGalleryImages: vi.fn(async () => 0),
  assetUrl: vi.fn((p: string) => `asset://${p}`),
  onImagesReady: vi.fn(async (handler: (images: unknown[]) => void) => {
    mocks.readyHandlers.push(handler as (images: Array<{ modId: number; path: string; url?: string | null }>) => void);
    return () => {};
  }),
  onGalleryImagesReady: vi.fn(async (handler: (hits: unknown[]) => void) => {
    mocks.galleryReadyHandlers.push(handler as (hits: Array<{ modId: number; url: string; path: string }>) => void);
    return () => {};
  }),
  onGalleryImagesFailed: vi.fn(async () => () => {}),
}));

vi.mock("../../online/networkError", () => ({
  isNetworkError: { value: false },
}));

vi.mock("../../favoriteMeta", () => ({
  favoriteMetaOf: vi.fn(() => null),
  rememberOfficialMeta: vi.fn(),
  rememberOnlineMeta: vi.fn(),
  hydrateFavoriteMeta: vi.fn(() => Promise.resolve()),
  enrichFavoriteMetaFromDetail: vi.fn(() => Promise.resolve()),
  favoriteMetaMap: { value: {} },
}));

vi.mock("../../format", () => ({
  formatBytes: vi.fn((n: number | null) => (n === null ? "NP" : `B:${n}`)),
  formatDateTime: vi.fn((ms: number | null) => (ms && ms > 0 ? `DATE:${ms}` : "NP")),
  kindLabel: vi.fn(() => "local"),
  sourceLabel: vi.fn(() => "tool"),
  statusLabel: vi.fn(() => "Enabled"),
  translateBackendMessage: vi.fn((m: string) => m),
}));

vi.mock("../../online/types", () => ({
  localizedTagName: vi.fn((t: string) => t),
}));

const A = "https://cdn.example/a.jpeg";
const B = "https://cdn.example/b.jpeg";

function makeMod(overrides: Partial<ModEntry> = {}): ModEntry {
  return {
    id: "local/test_mod_12345",
    folderName: "test_mod_12345",
    path: "C:/AoE2DE/mods/local/test_mod_12345",
    kind: "local",
    workshopId: 12345,
    nameFromFolder: "test_mod_12345",
    displayName: "Test Mod",
    displayNameSource: "info.json",
    author: "AoE Official",
    description: "desc",
    thumbnail: null,
    coverUrl: null,
    enabled: true,
    priority: 100,
    lastUpdateMs: 1650000000000,
    installedAtMs: 1700000000000,
    checksum: null,
    contentTags: [],
    categories: ["ui"],
    categorySource: "heuristic",
    officialTags: [],
    source: "tool",
    metadataRecorded: true,
    issues: [],
    infoJsonPresent: true,
    isDataMod: false,
    sizeBytes: null,
    sizeComplete: false,
    uninstalled: false,
    ...overrides,
  };
}

function mountDetail(mod: ModEntry) {
  return mount(ModDetail, {
    props: { mod, stats: null, statsLoading: false, statsError: null },
  });
}

function galleryImages(wrapper: ReturnType<typeof mountDetail>): string[] {
  const gallery = wrapper.findComponent(OnlineImageGallery);
  expect(gallery.exists()).toBe(true);
  return (gallery.props("images") as string[]) ?? [];
}

beforeEach(() => {
  mocks.modDetail.mockReset();
  mocks.indexDetail.mockReset();
  mocks.readDetailCache.mockReset();
  mocks.indexDetail.mockResolvedValue(null);
  mocks.readDetailCache.mockResolvedValue(null);
  mocks.readyHandlers.length = 0;
  mocks.galleryReadyHandlers.length = 0;
});

describe("ModDetail 图集：Local / Favorites 按需取官方 Detail", () => {
  it("有可靠 WorkshopID：索引缓存命中即取多图，不再发 online_detail 请求", async () => {
    mocks.indexDetail.mockResolvedValue({
      imageUrls: [{ imageName: A }, { imageName: B }],
    });

    const wrapper = mountDetail(makeMod());
    await flushPromises();

    expect(galleryImages(wrapper)).toEqual([A, B]);
    expect(mocks.readDetailCache).not.toHaveBeenCalled();
    expect(mocks.modDetail).not.toHaveBeenCalled();
  });

  it("索引缓存未命中：再读详情缓存；详情缓存命中即取多图", async () => {
    mocks.readDetailCache.mockResolvedValue({ value: { images: [A, B] } });

    const wrapper = mountDetail(makeMod());
    await flushPromises();

    expect(galleryImages(wrapper)).toEqual([A, B]);
    expect(mocks.modDetail).not.toHaveBeenCalled();
  });

  it("两级缓存都未命中：走现有 online_detail 取图集；单图强制用 Cover，无 Cover 兜底时不伪造多图", async () => {
    mocks.modDetail.mockResolvedValue({ images: [A] });

    const wrapper = mountDetail(makeMod());
    await flushPromises();

    // 单张 API 图被分流规则丢弃；本条目无本地 / 官方封面兜底，落空
    expect(galleryImages(wrapper)).toEqual([]);
    expect(mocks.modDetail).toHaveBeenCalledWith(12345);
  });

  it("单张 API 图且条目已有封面：强制使用 Cover，不保留 API 这一张", async () => {
    mocks.modDetail.mockResolvedValue({ images: [A] });

    const wrapper = mountDetail(makeMod({ coverUrl: B }));
    await flushPromises();

    expect(galleryImages(wrapper)).toEqual([B]);
  });

  it("WorkshopID=0：不请求官方 Detail，直接回退本地封面，不伪造多图", async () => {
    const wrapper = mountDetail(makeMod({ workshopId: null }));
    await flushPromises();

    expect(mocks.indexDetail).not.toHaveBeenCalled();
    expect(mocks.readDetailCache).not.toHaveBeenCalled();
    expect(mocks.modDetail).not.toHaveBeenCalled();
    expect(galleryImages(wrapper)).toEqual([]);
  });

  it("Detail 请求失败：不阻塞详情页，回退单张现有封面", async () => {
    mocks.modDetail.mockRejectedValue(new Error("aoe2mm:err:online.sessionExpired"));

    const wrapper = mountDetail(makeMod({ coverUrl: A }));
    await flushPromises();

    expect(mocks.modDetail).toHaveBeenCalledWith(12345);
    expect(galleryImages(wrapper)).toEqual([A]);
  });

  it("收藏条目带官方缩略图：Detail 失败时回退该单张缩略图", async () => {
    mocks.modDetail.mockRejectedValue(new Error("network"));

    const wrapper = mountDetail(
      makeMod({
        kind: "subscribed",
        coverUrl: B,
        onlineInfo: {
          publishedMs: null,
          updatedMs: null,
          version: null,
          installs: null,
          fileSize: null,
          fileCount: null,
          rating: null,
          thumbnailUrl: B,
        },
      }),
    );
    await flushPromises();

    expect(galleryImages(wrapper)).toEqual([B]);
  });
});

describe("ModDetail 图集：异步隔离与图片身份稳定", () => {
  const C = "https://cdn.example/c.jpeg";

  it("切换模组后，上一个模组迟到的图集响应不覆盖新模组", async () => {
    const pending: { resolve?: (value: unknown) => void } = {};
    mocks.indexDetail.mockImplementation((id: number) => {
      if (id === 111) return new Promise((resolve) => { pending.resolve = resolve; });
      return Promise.resolve(null);
    });
    mocks.modDetail.mockResolvedValue({ imageUrls: [{ imageName: B }, { imageName: C }] });

    const wrapper = mountDetail(makeMod({ id: "local/old", workshopId: 111 }));
    await flushPromises();
    expect(galleryImages(wrapper)).toEqual([]);

    // 用户切到另一个模组：新模组自己的图集先回填
    await wrapper.setProps({ mod: makeMod({ id: "local/new", workshopId: 222 }) });
    await flushPromises();
    expect(galleryImages(wrapper)).toEqual([B, C]);

    // 旧模组的索引结果此刻才返回：必须被丢弃
    pending.resolve?.({ imageUrls: [{ imageName: A }, { imageName: A }] });
    await flushPromises();
    expect(galleryImages(wrapper)).toEqual([B, C]);
  });

  it("别的模组的封面落地不替换当前详情的单图图片", async () => {
    const own = "asset://localhost/image_cache/12345.jpg";
    mocks.modDetail.mockRejectedValue(new Error("network"));
    const wrapper = mountDetail(makeMod({ coverUrl: own }));
    await flushPromises();
    expect(galleryImages(wrapper)).toEqual([own]);
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(own);

    // 列表批量预取时，别的模组的封面随全局事件一起推过来
    for (const handler of mocks.readyHandlers) {
      handler([{ modId: 999, path: "C:/other/cover.jpg", url: "https://cdn.example/other.jpg" }]);
    }
    await flushPromises();

    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(own);
  });
});
