import { describe, it, expect, vi, beforeEach } from "vitest";
import { mount, flushPromises } from "@vue/test-utils";
import ModDetail from "../ModDetail.vue";
import type { ModEntry } from "../../types";

// ---- Hoisted mocks (vi.mock factories run before imports) ----
const mocks = vi.hoisted(() => ({
  mockIsTranslating: vi.fn(() => false),
  mockTranslationOf: vi.fn(() => null),
  mockEnsureTranslation: vi.fn(),
  mockLoadCachedTranslation: vi.fn(() => Promise.resolve()),
  mockRefreshLocalCover: vi.fn(),
}));

// ---- Mock external dependencies (paths resolved from __tests__/) ----

vi.mock("vue-i18n", () => ({
  useI18n: () => ({ t: (key: string) => key }),
}));

vi.mock("../../api", () => ({
  toggleModEnabled: vi.fn(),
  deleteModFiles: vi.fn(),
  revealModFolder: vi.fn(),
  refreshLocalCover: mocks.mockRefreshLocalCover,
  fileUrl: vi.fn((p: string) => p),
}));

vi.mock("../../online/downloadQueue", () => ({
  activeTaskOfMod: vi.fn(() => null),
  latestTaskOfMod: vi.fn(() => null),
}));

vi.mock("../../online/images", () => ({
  fetchImages: vi.fn(),
  localGalleryImages: vi.fn(async () => ({})),
  fetchGalleryImages: vi.fn(async () => 0),
  assetUrl: vi.fn((p: string) => p),
  onImagesReady: vi.fn(async () => () => {}),
  onGalleryImagesReady: vi.fn(async () => () => {}),
  onGalleryImagesFailed: vi.fn(async () => () => {}),
}));

vi.mock("../../online/networkError", () => ({
  isNetworkError: { value: false },
}));

vi.mock("../../online/translation", () => ({
  activeTranslation: vi.fn(() => null),
  canTranslateText: vi.fn(() => true),
  // 与真实实现同口径：加载态只看数据是否存在；标题与描述各自独立判断
  isDescriptionLoaded: vi.fn(
    (text: string | null | undefined) => text !== null && text !== undefined,
  ),
  canTranslateDescription: vi.fn(
    (text: string | null | undefined) => typeof text === "string" && text.trim().length > 0,
  ),
  hasTranslatableText: vi.fn(
    (title: string | null | undefined, description?: string | null) =>
      (title ?? "").trim().length > 0 ||
      (typeof description === "string" && description.trim().length > 0),
  ),
  currentTargetLanguageName: vi.fn(() => "中文"),
  ensureTranslation: mocks.mockEnsureTranslation,
  isQueued: vi.fn(() => false),
  isShowingOriginal: vi.fn(() => false),
  isTranslating: mocks.mockIsTranslating,
  loadCachedTranslation: mocks.mockLoadCachedTranslation,
  toggleOriginal: vi.fn(),
  translationErrorKind: vi.fn(() => "generic"),
  translationLangEpoch: vi.fn(() => 0),
  translationOf: mocks.mockTranslationOf,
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
  // 详情面板数据层新增「先读本地索引详情」：这里必须显式存在，默认未命中
  indexDetail: vi.fn(async () => null),
}));

vi.mock("../../format", () => ({
  formatBytes: vi.fn(() => "0 B"),
  formatDateTime: vi.fn(() => ""),
  kindLabel: vi.fn(() => "local"),
  sourceLabel: vi.fn(() => "tool"),
  statusLabel: vi.fn(() => "Enabled"),
  translateBackendMessage: vi.fn((m: string) => m),
}));

vi.mock("../../online/types", () => ({
  localizedTagName: vi.fn((t: string) => t),
}));

// ---- Import mocked fns for assertions ----
import { toggleModEnabled, deleteModFiles, refreshLocalCover } from "../../api";

// ---- Helper: build a valid mock mod ----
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
    author: "Tester",
    description: "A test mod description long enough to be translatable.",
    thumbnail: null,
    enabled: true,
    priority: 100,
    lastUpdateMs: 1700000000000,
    installedAtMs: 1700000000000,
    checksum: null,
    contentTags: ["ui"],
    categories: ["ui"],
    categorySource: "official",
    officialTags: ["ui"],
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

function mountDetail(mod?: ModEntry) {
  return mount(ModDetail, {
    props: {
      mod: mod ?? makeMod(),
      stats: null,
      statsLoading: false,
      statsError: null,
    },
  });
}

beforeEach(() => {
  vi.clearAllMocks();
  mocks.mockIsTranslating.mockReturnValue(false);
  mocks.mockTranslationOf.mockReturnValue(null);
  mocks.mockLoadCachedTranslation.mockResolvedValue(undefined);
});

// ============================================================
// Test 1: Enable/disable toggle
// ============================================================
describe("ModDetail: 启停按钮事件链", () => {
  it("点击启停按钮后发出 toggled 事件，payload.enabled 为 false", async () => {
    vi.mocked(toggleModEnabled).mockResolvedValue({ enabled: false } as any);

    const wrapper = mountDetail(makeMod({ enabled: true }));
    const toggleBtn = wrapper.find("button.toggle.dv-toggle");
    expect(toggleBtn.exists()).toBe(true);

    await toggleBtn.trigger("click");
    await flushPromises();

    expect(toggleModEnabled).toHaveBeenCalledWith(12345, "local", "test_mod_12345", false);
    const emitted = wrapper.emitted("toggled");
    expect(emitted).toBeTruthy();
    expect(emitted![0]).toEqual([{ enabled: false }]);
  });

  it("toggleModEnabled 失败时不发出 toggled 事件", async () => {
    vi.mocked(toggleModEnabled).mockRejectedValue(new Error("boom"));

    const wrapper = mountDetail(makeMod({ enabled: true }));
    await wrapper.find("button.toggle.dv-toggle").trigger("click");
    await flushPromises();

    expect(wrapper.emitted("toggled")).toBeFalsy();
  });
});

// ============================================================
// Test 2: Delete / uninstall confirmation
// ============================================================
describe("ModDetail: 卸载确认弹窗", () => {
  it("点击卸载→确认弹窗出现→确认→发出 removed 事件", async () => {
    vi.mocked(deleteModFiles).mockResolvedValue(undefined as any);

    const wrapper = mountDetail();
    const deleteBtn = wrapper.find("button.danger.delete-btn");
    expect(deleteBtn.exists()).toBe(true);

    // 点击卸载按钮
    await deleteBtn.trigger("click");
    await flushPromises();

    // ConfirmDialog 应出现
    expect(wrapper.find(".confirm-modal").exists()).toBe(true);

    // 点击确认按钮（红色 danger 按钮）
    const confirmBtn = wrapper.find(".confirm-actions button.danger, .confirm-actions button.primary");
    expect(confirmBtn.exists()).toBe(true);
    await confirmBtn.trigger("click");
    await flushPromises();

    expect(deleteModFiles).toHaveBeenCalledWith("local", "test_mod_12345", 12345);
    const emitted = wrapper.emitted("removed");
    expect(emitted).toBeTruthy();
    expect(emitted![0]).toEqual([{ id: "local/test_mod_12345" }]);
  });

  it("点击卸载→取消→不发出 removed 事件", async () => {
    const wrapper = mountDetail();
    await wrapper.find("button.danger.delete-btn").trigger("click");
    await flushPromises();

    expect(wrapper.find(".confirm-modal").exists()).toBe(true);

    // 点击取消按钮（第一个 button）
    const cancelBtn = wrapper.findAll(".confirm-actions button")[0];
    await cancelBtn.trigger("click");
    await flushPromises();

    expect(wrapper.emitted("removed")).toBeFalsy();
    expect(deleteModFiles).not.toHaveBeenCalled();
  });
});

// ============================================================
// Test 3: Translation button
// ============================================================
describe("ModDetail: 翻译按钮事件链", () => {
  it("点击翻译按钮触发 ensureTranslation，成功后按钮恢复可点击", async () => {
    mocks.mockEnsureTranslation.mockResolvedValue({ truncated: false, cached: false });

    const wrapper = mountDetail();
    // 翻译按钮是第二个 .fav-btn（第一个是收藏按钮）
    const favBtns = wrapper.findAll("button.fav-btn");
    expect(favBtns.length).toBeGreaterThanOrEqual(2);
    const translateBtn = favBtns[1];
    expect(translateBtn.exists()).toBe(true);

    await translateBtn.trigger("click");
    await flushPromises();

    expect(mocks.mockEnsureTranslation).toHaveBeenCalledWith(
      { modId: 12345, title: "Test Mod" },
      "A test mod description long enough to be translatable.",
    );
    // 按钮应恢复可点击
    expect((translateBtn.element as HTMLButtonElement).disabled).toBe(false);
  });

  it("翻译失败时 ensureTranslation reject，按钮仍可再次点击", async () => {
    mocks.mockEnsureTranslation.mockRejectedValue(new Error("network error"));

    const wrapper = mountDetail();
    const translateBtn = wrapper.findAll("button.fav-btn")[1];

    await translateBtn.trigger("click");
    await flushPromises();

    expect(mocks.mockEnsureTranslation).toHaveBeenCalled();
    // 失败后按钮不应永久 disabled
    expect((translateBtn.element as HTMLButtonElement).disabled).toBe(false);
  });

  it("翻译进行中（isTranslating=true）时按钮 disabled", async () => {
    mocks.mockIsTranslating.mockReturnValue(true);
    mocks.mockEnsureTranslation.mockReturnValue(new Promise(() => {})); // never resolves

    const wrapper = mountDetail();
    const translateBtn = wrapper.findAll("button.fav-btn")[1];

    await flushPromises();
    expect((translateBtn.element as HTMLButtonElement).disabled).toBe(true);
  });

  it("已有译文时点击按钮走 toggleOriginal 路径，不调用 ensureTranslation", async () => {
    mocks.mockTranslationOf.mockReturnValue({
      title: "测试模组",
      desc: "测试描述",
      provider: "google",
      cached: true,
    } as any);

    const wrapper = mountDetail();
    const translateBtn = wrapper.findAll("button.fav-btn")[1];

    await translateBtn.trigger("click");
    await flushPromises();

    expect(mocks.mockEnsureTranslation).not.toHaveBeenCalled();
  });
});

// ============================================================
// Test 4: Local cover refresh event chain
// ============================================================
describe("ModDetail: 本地封面重新获取链路", () => {
  it("成功后调用本地封面命令并上抛写入路径", async () => {
    mocks.mockRefreshLocalCover.mockResolvedValue({
      status: "refreshed",
      bytes: 123,
      installPath: "F:/Games/AoE2DE/mods/local/test_mod_12345/thumbnail.jpg",
      sourceUrl: "https://cdn.example/cover.webp",
    });

    const wrapper = mountDetail();
    const button = wrapper.find(".cover-reload-btn");
    expect(button.exists()).toBe(true);

    await button.trigger("click");
    await flushPromises();

    expect(refreshLocalCover).toHaveBeenCalledWith(12345, "local", "test_mod_12345");
    expect(wrapper.emitted("cover-updated")).toEqual([
      [{ id: "local/test_mod_12345", path: "F:/Games/AoE2DE/mods/local/test_mod_12345/thumbnail.jpg" }],
    ]);
  });

  it("下载或写入失败时不发出 cover-updated 事件", async () => {
    mocks.mockRefreshLocalCover.mockRejectedValue(new Error("aoe2mm:err:cover.imageInvalid"));

    const wrapper = mountDetail();
    await wrapper.find(".cover-reload-btn").trigger("click");
    await flushPromises();

    expect(refreshLocalCover).toHaveBeenCalledTimes(1);
    expect(wrapper.emitted("cover-updated")).toBeFalsy();
  });

  it("缺少可靠官方 ID 时不调用后端下载", async () => {
    const wrapper = mountDetail(makeMod({ workshopId: null }));
    await wrapper.find(".cover-reload-btn").trigger("click");
    await flushPromises();

    expect(refreshLocalCover).not.toHaveBeenCalled();
    expect(wrapper.emitted("cover-updated")).toBeFalsy();
  });

  it("请求进行中按钮禁用，重复点击不会触发第二次命令", async () => {
    mocks.mockRefreshLocalCover.mockReturnValue(new Promise(() => {}));

    const wrapper = mountDetail();
    const button = wrapper.find(".cover-reload-btn");
    await button.trigger("click");
    await flushPromises();

    expect((button.element as HTMLButtonElement).disabled).toBe(true);
    await button.trigger("click");
    expect(refreshLocalCover).toHaveBeenCalledTimes(1);
  });
});

// ============================================================
// 回归：加载优先级只读展示（v0.5.1 改版曾静默删除该行）
// t() 在本 spec 中被 mock 成「返回键名」，因此断言的是真实渲染出的 DOM 文本。
// ============================================================
function priorityField(wrapper: ReturnType<typeof mountDetail>) {
  return wrapper
    .findAll(".dv-zone-status .field")
    .find((field) => field.find(".k").text() === "detail.priority");
}

describe("ModDetail: 加载优先级只读展示", () => {
  it("有优先级时在状态区渲染出数字", () => {
    const wrapper = mountDetail(makeMod({ priority: 100 }));

    const field = priorityField(wrapper);
    expect(field).toBeTruthy();
    expect(field!.find(".v").text()).toBe("100");
    // 已知优先级不应命中「未知」样式
    expect(field!.find(".v").classes()).not.toContain("missing");
    // 只读：状态区内不提供任何修改优先级的输入或按钮
    expect(field!.find("input").exists()).toBe(false);
    expect(field!.find("button").exists()).toBe(false);
  });

  it("优先级为空时显示未知值并标记 missing", () => {
    const wrapper = mountDetail(makeMod({ priority: null }));

    const field = priorityField(wrapper);
    expect(field).toBeTruthy();
    expect(field!.find(".v").text()).toBe("labels.unknown");
    expect(field!.find(".v").classes()).toContain("missing");
  });

  it("未安装占位条目整个状态区不渲染，不会显示虚假优先级", () => {
    const wrapper = mountDetail(makeMod({ uninstalled: true, enabled: null, priority: null }));

    expect(wrapper.find(".dv-zone-status").exists()).toBe(false);
    expect(priorityField(wrapper)).toBeFalsy();
  });

  it("优先级行不影响已有的启停/卸载入口", () => {
    const wrapper = mountDetail(makeMod({ priority: 7 }));

    expect(wrapper.find("button.toggle.dv-toggle").exists()).toBe(true);
    expect(priorityField(wrapper)!.find(".v").text()).toBe("7");
  });
});

// ============================================================
// 描述只有符号时不再被判成「未加载」
// ============================================================
describe("ModDetail: 符号描述也能发起翻译", () => {
  function translateBtn(wrapper: ReturnType<typeof mountDetail>) {
    return wrapper
      .findAll("button.fav-btn")
      .find((b) => b.attributes("aria-label") === "translate.trigger");
  }

  it.each(["🙂", "👍", ":)", "?"])("描述为 %s 时翻译按钮可点击", (desc) => {
    const wrapper = mountDetail(makeMod({ description: desc }));

    const btn = translateBtn(wrapper);
    expect(btn).toBeTruthy();
    // 关键回归：内容短 / 只有 emoji 不再等于「未加载」
    expect(btn!.attributes("disabled")).toBeUndefined();
  });

  it("点击符号描述的翻译按钮会进入既有翻译链路（不弹「未加载」）", async () => {
    mocks.mockEnsureTranslation.mockResolvedValue({
      cached: false,
      truncated: false,
      charCount: 1,
    });

    const wrapper = mountDetail(makeMod({ description: "🙂" }));
    const btn = translateBtn(wrapper);
    await btn!.trigger("click");
    await flushPromises();

    expect(mocks.mockEnsureTranslation).toHaveBeenCalledWith(
      expect.objectContaining({ modId: 12345 }),
      "🙂",
    );
  });

  it("正常标题 + null / 空描述：标题仍可翻译，入口不置灰", () => {
    for (const desc of [null, "", "   "]) {
      const wrapper = mountDetail(makeMod({ description: desc }));
      const btn = translateBtn(wrapper);
      expect(btn).toBeTruthy();
      expect(btn!.attributes("disabled")).toBeUndefined();
    }
  });

  it("标题与描述都没有可翻译内容时才禁用", () => {
    const wrapper = mountDetail(makeMod({ displayName: "", description: null }));

    const btn = translateBtn(wrapper);
    expect(btn).toBeTruthy();
    expect(btn!.attributes("disabled")).toBeDefined();
  });
});

// ============================================================
// 封面大图预览
// ============================================================
describe("ModDetail: 封面大图预览", () => {
  it("点击已加载封面后，预览层复用当前缓存 URL", async () => {
    const wrapper = mountDetail(
      makeMod({ coverUrl: "asset://localhost/cover.png", thumbnail: null }),
    );

    const cover = wrapper.find("img.detail-cover");
    expect(cover.exists()).toBe(true);
    const hover = wrapper.find(".cover-hover");
    expect(hover.exists()).toBe(true);
    expect(hover.text()).toBe("detail.imagePreviewHover");
    await cover.trigger("click");

    const preview = wrapper.find(".image-preview");
    expect(preview.exists()).toBe(true);
    expect(preview.find("img").attributes("src")).toBe("asset://localhost/cover.png");
  });
});


// ============================================================
// 待处理任务：待安装（staged_install）/ 待完成登记（status_pending）
// ============================================================
function makePending(overrides: Partial<import("../../online/types").PendingRegistration> = {}) {
  return {
    key: "615519",
    phase: "staged_install" as const,
    workshopId: 615519,
    title: "Staged Mod",
    folderName: "615519_Staged",
    kind: "subscribed",
    path: "",
    enabled: true,
    createdAtMs: 1,
    attempts: 0,
    lastError: null,
    stagingDir: "F:/Games/AoE2DE/.aoe2mm-staging/pending-install/615519",
    force: false,
    tagIds: null,
    tagNames: null,
    author: null,
    description: null,
    thumbnailUrl: null,
    metadataPending: false,
    ...overrides,
  };
}

function mountWithPending(pending: Record<string, unknown>, mod = makeMod({ uninstalled: true })) {
  return mount(ModDetail, {
    props: {
      mod,
      stats: null,
      statsLoading: false,
      statsError: null,
      ...pending,
    },
  });
}

describe("ModDetail: 待处理任务", () => {
  it("待安装：显示徽标 / 说明 / 目标目录与安装按钮，并且不再显示「下载安装」", () => {
    const wrapper = mountWithPending({
      stagedPending: makePending(),
      stagedBusy: false,
      completeBusy: false,
      pendingError: null,
    });

    expect(wrapper.text()).toContain("online.stagedInstallBadge");
    expect(wrapper.text()).toContain("online.stagedInstallNote");
    expect(wrapper.text()).toContain("online.stagedInstallTarget");
    expect(wrapper.text()).toContain("online.stagedInstallAction");
    // 已暂存就不该再出现下载入口（否则会重复下载）
    expect(wrapper.text()).not.toContain("detail.downloadInstall");
  });

  it("点击安装只上抛 install-staged 事件，不在组件内调用接口", async () => {
    const wrapper = mountWithPending({ stagedPending: makePending() });
    const btn = wrapper.findAll("button").find((b) => b.text() === "online.stagedInstallAction");
    expect(btn).toBeTruthy();
    await btn!.trigger("click");
    expect(wrapper.emitted("install-staged")).toHaveLength(1);
  });

  it("安装中：按钮禁用并显示安装中文案", async () => {
    const wrapper = mountWithPending({ stagedPending: makePending(), stagedBusy: true });
    const btn = wrapper.findAll("button").find((b) => b.text() === "online.stagedInstalling");
    expect(btn).toBeTruthy();
    expect(btn!.attributes("disabled")).toBeDefined();
  });

  it("待完成登记：显示独立徽标与完成登记按钮，不显示待安装徽标", async () => {
    const wrapper = mountWithPending({
      statusPending: makePending({
        phase: "status_pending",
        path: "local//Blue Archive Menu",
        folderName: "Blue Archive Menu",
        workshopId: 572364,
      }),
    });

    expect(wrapper.text()).toContain("online.statusPendingBadge");
    expect(wrapper.text()).not.toContain("online.stagedInstallBadge");
    const btn = wrapper.findAll("button").find((b) => b.text() === "online.completeRegistrationAction");
    expect(btn).toBeTruthy();
    await btn!.trigger("click");
    expect(wrapper.emitted("complete-registration")).toHaveLength(1);
  });

  it("没有失败就不显示任何错误/游戏运行提示", () => {
    const wrapper = mountWithPending({ stagedPending: makePending(), pendingError: null });
    expect(wrapper.find(".dv-pending-error").exists()).toBe(false);
  });

  it("失败原因只显示传入的那一条（由页面按 key 取）", async () => {
    const wrapper = mountWithPending({
      stagedPending: makePending(),
      pendingError: "游戏正在运行，请先关闭游戏。",
    });
    expect(wrapper.find(".dv-pending-error").text()).toBe("游戏正在运行，请先关闭游戏。");
  });

  it("普通已安装条目：不渲染待处理区块", () => {
    const wrapper = mountDetail(makeMod());
    expect(wrapper.find(".dv-pending").exists()).toBe(false);
  });
});
