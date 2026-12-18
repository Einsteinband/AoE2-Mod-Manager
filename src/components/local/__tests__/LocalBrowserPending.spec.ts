/**
 * 本地页「待安装 / 待完成登记」入口回归（R281）。
 *
 * 覆盖：
 * 1. 有待安装任务时本地页顶部出现待处理栏，且提供「安装」入口；
 * 2. 点击安装只调用 pendingStore 的 runStagedInstall（用户手动触发，不自动安装）；
 * 3. status_pending 走「完成登记」，不与安装命令混用；
 * 4. 没有待处理任务时不渲染该区域；
 * 5. 安装失败时任务仍在列表与待处理栏中可见，且不刷新扫描；
 * 6. 选中对应 Mod 时详情面板能拿到该条待处理任务（本地列表可直达安装）。
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { computed, ref } from "vue";
import { mount } from "@vue/test-utils";
import type { ModEntry, StatusFilter } from "../../../types";
import type { PendingRegistration } from "../../../online/types";
import { setHiddenMod } from "../../../hiddenMods";

vi.mock("vue-i18n", async (importOriginal) => {
  const actual = await importOriginal<typeof import("vue-i18n")>();
  return {
    ...actual,
    useI18n: () => ({ t: (key: string) => key, locale: { value: "zh" } }),
  };
});

const state = vi.hoisted(() => ({
  scanRefresh: vi.fn(() => Promise.resolve()),
  runStagedInstall: vi.fn(),
  runCompleteRegistration: vi.fn(),
  refreshPending: vi.fn(() => Promise.resolve()),
  pendingErrorOf: vi.fn((key: string | null | undefined) =>
    key ? (errorText[key] ?? null) : null,
  ),
  showToast: vi.fn(),
  selectMod: vi.fn(),
}));

const errorText: Record<string, string> = {};

const mods = ref<ModEntry[]>([]);
const selectedId = ref<string | null>(null);
const status = ref<StatusFilter>("all");
const pendingEntries = ref<PendingRegistration[]>([]);
const pendingRevision = ref(0);
const pendingBusy = ref<Record<string, boolean>>({});

vi.mock("../../../composables/local/useLocalScan", () => ({
  useLocalScan: () => ({
    report: ref(null),
    mods,
    warnings: ref([]),
    loading: ref(false),
    error: ref(null),
    candidates: ref([]),
    choosingRoot: ref(false),
    showWizard: ref(false),
    selectedId,
    selected: computed(() => mods.value.find((m) => m.id === selectedId.value) ?? null),
    lastScanText: ref(""),
    chooseRoot: vi.fn(),
    refresh: state.scanRefresh,
    patchModEnabled: vi.fn(),
    patchModCover: vi.fn(),
    normalizeError: vi.fn((e: unknown) => String(e)),
    loadCandidates: vi.fn(),
    handleWizardDone: vi.fn(),
  }),
}));

vi.mock("../../../composables/local/useLocalFilters", () => ({
  useLocalFilters: () => ({
    search: ref(""),
    source: ref("all"),
    status,
    updatesOnly: ref(false),
    updatesAvailableCount: ref(0),
    activeTag: ref(null),
    sourceCounts: computed(() => ({ all: 1, local: 0, subscribed: 1, imported: 0 })),
    statusCounts: computed(() => ({ enabled: 1, disabled: 0, unknown: 0, hidden: 0 })),
    sorted: computed(() => mods.value),
    officialTagList: computed(() => []),
    inferredTagList: computed(() => []),
    heading: computed(() => "heading"),
    pickSource: vi.fn(),
    pickStatus: vi.fn(),
    pickTag: vi.fn(),
    pickUpdatesOnly: vi.fn(),
    clearFilters: vi.fn(),
    sortKey: ref("name"),
    order: ref("DESC"),
    snapshot: vi.fn(),
    restore: vi.fn(),
  }),
}));

vi.mock("../../../composables/local/useSortMode", () => ({
  useSortMode: () => ({
    sortMode: ref(false),
    sortSaving: ref(false),
    dragList: ref([]),
    showDiscardConfirm: ref(false),
    sortDirty: ref(false),
    excludedSortCount: ref(0),
    blocksRescan: ref(false),
    enterSortMode: vi.fn(),
    exitSortMode: vi.fn(),
    discardSortChanges: vi.fn(),
    saveSortOrder: vi.fn(),
    onSortHotkey: vi.fn(),
    gridEl: ref(null),
    isClickSuppressed: vi.fn(() => false),
  }),
}));

vi.mock("../../../composables/local/useLocalModActions", () => ({
  useLocalModActions: () => ({
    stats: ref(null),
    statsLoading: ref(false),
    statsError: ref(null),
    selectMod: state.selectMod,
    handleToggle: vi.fn(),
    handleCardToggled: vi.fn(),
    handleCardToggleError: vi.fn(),
    handleRemoved: vi.fn(),
  }),
}));

vi.mock("../../../composables/local/useDataModMutex", () => ({
  useDataModMutex: () => ({
    dataModConflict: ref(null),
    dataModBusy: ref(false),
    dataModError: ref(null),
    requestEnableDataMod: vi.fn(),
    confirmDataModSwitch: vi.fn(),
    cancelDataModSwitch: vi.fn(),
    batchAsk: ref(null),
    batchBusy: ref(false),
    batchError: ref(null),
    askBatchEnable: vi.fn(),
    askBatchDisable: vi.fn(),
    runBatchToggleGuarded: vi.fn(),
    cancelBatchGuarded: vi.fn(),
    batchConfirmMessage: computed(() => ""),
  }),
}));

vi.mock("../../../composables/local/usePresets", () => ({
  usePresets: () => ({
    showPresets: ref(false),
    lastAppliedPresetId: ref(null),
    handlePresetApplied: vi.fn(),
  }),
}));

vi.mock("../../../composables/local/useLocalUpdate", () => ({
  useLocalUpdate: () => ({
    updateNotice: ref(null),
    updateConclusion: ref(null),
    updatingEntryId: ref(null),
    handleUpdateMod: vi.fn(),
    runStartupUpdateCheck: vi.fn(),
    openUpdatePage: vi.fn(),
    dismissUpdateNotice: vi.fn(),
    appUpdateView: ref(null),
    canStartAppUpdate: ref(false),
    startAutoUpdate: vi.fn(),
    cancelAutoUpdate: vi.fn(),
  }),
}));

vi.mock("../../../composables/local/useLocalBatchUpdate", () => ({
  useLocalBatchUpdate: () => ({
    isBatching: ref(false),
    total: ref(0),
    completed: ref(0),
    currentTitle: ref(null),
    progressPercent: ref(0),
    startBatchUpdate: vi.fn(),
  }),
}));

vi.mock("../../../composables/useToast", () => ({
  useToast: () => ({ toast: ref(null), showToast: state.showToast }),
}));

vi.mock("../../../composables/useScrollRestore", () => ({
  useScrollRestore: () => ({ el: ref(null) }),
}));

vi.mock("../../../composables/useContextMenu", () => ({
  useContextMenu: () => ({
    open: ref(false),
    x: ref(0),
    y: ref(0),
    target: ref(null),
    openAt: vi.fn(),
    close: vi.fn(),
  }),
}));

vi.mock("../../../composables/local/localNav", () => ({
  consumeLocalNavIntent: vi.fn(() => null),
  publishLocalNav: vi.fn(),
}));

vi.mock("../../../api", () => ({
  deleteModFiles: vi.fn(),
  openExternalUrl: vi.fn(),
  pickModZip: vi.fn(),
  revealModFolder: vi.fn(),
  toggleModEnabled: vi.fn(),
}));

vi.mock("../../../modUpdates", () => ({
  itemsById: new Map(),
  updateIds: new Set<string>(),
  report: ref(null),
  checkProgress: false,
}));

vi.mock("../../../modConflict", () => ({
  buildConflictIndex: () => ({ bySubscribedId: new Map(), byLocalId: new Map() }),
}));

vi.mock("../../../online/translation", () => ({
  hasTranslatableText: vi.fn(() => false),
  isDescriptionLoaded: vi.fn(() => true),
  currentTargetLanguageName: vi.fn(() => "Chinese"),
  ensureTranslation: vi.fn(),
  hydrateTranslations: vi.fn(),
  isQueued: vi.fn(() => false),
  isShowingOriginal: vi.fn(() => false),
  isTranslating: vi.fn(() => false),
  toggleOriginal: vi.fn(),
  translationErrorKind: vi.fn(() => "generic"),
  translationOf: vi.fn(() => null),
  translatedTitleOf: vi.fn(() => null),
  translationLangEpoch: ref(0),
}));

vi.mock("../../../online/service", () => ({ openModWebpage: vi.fn() }));

vi.mock("../../../userData", () => ({
  customNameOf: vi.fn(() => null),
  ensureUserData: vi.fn(),
  isFavorite: vi.fn(() => false),
  setCustomName: vi.fn(),
  setFavorite: vi.fn(),
}));

vi.mock("../../../format", () => ({
  normalizeBackendError: vi.fn((e: unknown) => String(e)),
  normalizeError: vi.fn((e: unknown) => String(e)),
  translateBackendMessage: vi.fn((m: string) => m),
}));

vi.mock("../../../online/pendingStore", () => ({
  // 用 getter 延迟取值：mock 工厂在模块初始化前执行，直接引用会撞上 TDZ
  get pendingEntries() {
    return pendingEntries;
  },
  get pendingRevision() {
    return pendingRevision;
  },
  refreshPending: state.refreshPending,
  isPendingBusy: (key: string) => pendingBusy.value[key] === true,
  pendingErrorOf: state.pendingErrorOf,
  stagedOf: (workshopId: number | null | undefined) =>
    pendingEntries.value.find(
      (item) => item.phase === "staged_install" && item.workshopId === workshopId,
    ) ?? null,
  statusPendingOf: (workshopId: number | null | undefined) =>
    pendingEntries.value.find(
      (item) => item.phase === "status_pending" && item.workshopId === workshopId,
    ) ?? null,
  runStagedInstall: state.runStagedInstall,
  runCompleteRegistration: state.runCompleteRegistration,
}));

import LocalBrowser from "../LocalBrowser.vue";

function makeMod(id: string, name: string, overrides: Partial<ModEntry> = {}): ModEntry {
  return {
    id,
    folderName: name,
    path: `/mods/${name}`,
    kind: "subscribed",
    workshopId: null,
    nameFromFolder: name,
    displayName: name,
    displayNameSource: "folder",
    author: null,
    description: null,
    thumbnail: null,
    enabled: true,
    priority: null,
    lastUpdateMs: null,
    installedAtMs: null,
    checksum: null,
    contentTags: [],
    categories: [],
    categorySource: "heuristic",
    officialTags: [],
    source: "official",
    metadataRecorded: false,
    issues: [],
    infoJsonPresent: false,
    isDataMod: false,
    sizeBytes: null,
    sizeComplete: false,
    ...overrides,
  };
}

function makePending(overrides: Partial<PendingRegistration> = {}): PendingRegistration {
  return {
    key: "615519",
    phase: "staged_install",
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

const modA = makeMod("local/a", "Mod A");
const otherMod = makeMod("subscribed/615519_Staged", "Staged Mod", { workshopId: 615519 });

const stubs = {
  PageShell: {
    template: '<div><slot name="sidebar" /><slot name="content" /><slot name="detail" /></div>',
  },
  ModGrid: { template: '<div class="grid"><slot /><slot name="cards" /></div>' },
  // 待处理任务改为紧凑列表（R281-UI3），不再复用 ModCard：桩件回到最小形态
  ModCard: {
    props: ["mod", "active"],
    emits: ["select"],
    template: '<div class="card" @click="$emit(\'select\', mod)">{{ mod.displayName }}</div>',
  },
  ModDetail: {
    props: [
      "mod",
      "stagedPending",
      "statusPending",
      "stagedBusy",
      "completeBusy",
      "pendingError",
    ],
    template:
      '<div class="detail"><span class="m-name">{{ mod?.displayName }}</span><span class="m-pending">{{ stagedPending?.key || statusPending?.key || "" }}</span></div>',
  },
  LocalSidebar: { template: "<aside />" },
  ImportDialog: { template: "<div />" },
  PresetManager: { template: "<div />" },
  FirstRunWizard: { template: "<div />" },
  ConfirmDialog: { template: "<div />" },
  RenameDialog: { template: "<div />" },
  ContextMenu: { template: "<div />" },
};

function mountBrowser() {
  return mount(LocalBrowser, { props: { cardSize: 200 }, global: { stubs } });
}

function pendingButton(wrapper: ReturnType<typeof mountBrowser>, text: string) {
  return wrapper.findAll(".pending-list .pending-action").find((btn) => btn.text() === text);
}

beforeEach(() => {
  vi.clearAllMocks();
  window.localStorage.clear();
  setHiddenMod(modA.id, false);
  setHiddenMod(otherMod.id, false);
  mods.value = [modA, otherMod];
  selectedId.value = null;
  status.value = "all";
  pendingEntries.value = [];
  pendingRevision.value = 0;
  pendingBusy.value = {};
  for (const key of Object.keys(errorText)) delete errorText[key];
  state.runStagedInstall.mockResolvedValue({});
  state.runCompleteRegistration.mockResolvedValue({});
});

describe("本地页：待安装 / 待完成登记入口", () => {
  it("有待安装任务时用紧凑列表展示，名称/徽标/说明/按钮齐全，且不自动执行安装", async () => {
    pendingEntries.value = [makePending()];
    const wrapper = mountBrowser();
    await wrapper.vm.$nextTick();

    expect(wrapper.find(".pending-section").exists()).toBe(true);
    expect(wrapper.text()).toContain("content.pendingTitle");
    // 紧凑列表：一行一个任务，不再渲染完整 Mod 卡片
    const row = wrapper.find(".pending-list .pending-item");
    expect(row.exists()).toBe(true);
    expect(row.find(".pending-name").text()).toBe("Staged Mod");
    expect(row.find(".pending-badge").text()).toBe("online.stagedInstallBadge");
    expect(row.find(".pending-badge").classes()).toContain("staged");
    expect(row.find(".pending-note").text()).toBe("content.pendingStagedNote");
    expect(wrapper.text()).not.toContain("content.pendingHint");
    expect(wrapper.find(".pending-list .card").exists()).toBe(false);
    expect(pendingButton(wrapper, "online.stagedInstallAction")).toBeTruthy();
    // 只登记入口，不替用户安装
    expect(state.runStagedInstall).not.toHaveBeenCalled();
  });

  it("列表项封面用任务自带封面，缺封面时用名称首字母兜底", async () => {
    pendingEntries.value = [
      makePending({ thumbnailUrl: "http://asset.localhost/cover.png", author: "Tester" }),
    ];
    const wrapper = mountBrowser();
    await wrapper.vm.$nextTick();

    const row = wrapper.find(".pending-list .pending-item");
    expect(row.find(".pending-thumb img").attributes("src")).toBe(
      "http://asset.localhost/cover.png",
    );

    pendingEntries.value = [makePending({ thumbnailUrl: null })];
    await wrapper.vm.$nextTick();
    const plain = wrapper.find(".pending-list .pending-item");
    expect(plain.find(".pending-thumb img").exists()).toBe(false);
    expect(plain.find(".pending-thumb-fallback").text()).toBe("S");
  });

  it("点击「安装」调用指定 key 的暂存安装，并在成功后刷新本地列表", async () => {
    pendingEntries.value = [makePending()];
    const wrapper = mountBrowser();
    await wrapper.vm.$nextTick();

    await pendingButton(wrapper, "online.stagedInstallAction")!.trigger("click");
    await Promise.resolve();
    await wrapper.vm.$nextTick();

    expect(state.runStagedInstall).toHaveBeenCalledTimes(1);
    expect(state.runStagedInstall).toHaveBeenCalledWith("615519");
    expect(state.scanRefresh).toHaveBeenCalled();
    expect(state.showToast).toHaveBeenCalled();
  });

  it("status_pending 走「完成登记」，不复用安装命令", async () => {
    pendingEntries.value = [
      makePending({ key: "572364", phase: "status_pending", workshopId: 572364, path: "local//Legacy" }),
    ];
    const wrapper = mountBrowser();
    await wrapper.vm.$nextTick();

    const row = wrapper.find(".pending-list .pending-item");
    expect(row.find(".pending-badge").text()).toBe("online.statusPendingBadge");
    expect(row.find(".pending-badge").classes()).toContain("status");
    expect(row.find(".pending-note").text()).toBe("content.pendingStatusNote");
    expect(wrapper.text()).not.toContain("content.pendingStagedNote");
    await pendingButton(wrapper, "online.completeRegistrationAction")!.trigger("click");
    await Promise.resolve();
    await wrapper.vm.$nextTick();

    expect(state.runCompleteRegistration).toHaveBeenCalledWith("572364");
    expect(state.runStagedInstall).not.toHaveBeenCalled();
  });

  it("没有待处理任务时不渲染该区域", async () => {
    const wrapper = mountBrowser();
    await wrapper.vm.$nextTick();
    expect(wrapper.find(".pending-section").exists()).toBe(false);
    expect(wrapper.find(".pending-list").exists()).toBe(false);
  });

  it("安装失败：任务行仍在，错误只出现在该行下方，且不刷新扫描", async () => {
    pendingEntries.value = [makePending()];
    state.runStagedInstall.mockRejectedValueOnce(new Error("aoe2mm:err:preset.gameRunning"));
    errorText["615519"] = "游戏正在运行，请先关闭游戏。";

    const wrapper = mountBrowser();
    await wrapper.vm.$nextTick();

    await pendingButton(wrapper, "online.stagedInstallAction")!.trigger("click");
    await Promise.resolve();
    await wrapper.vm.$nextTick();

    expect(wrapper.findAll(".pending-list .pending-item")).toHaveLength(1);
    const row = wrapper.find(".pending-list .pending-item");
    expect(row.classes()).toContain("has-error");
    expect(row.find(".pending-error").text()).toBe("游戏正在运行，请先关闭游戏。");
    expect(row.find(".pending-note").text()).toBe("content.pendingStagedNote");
    // 普通 Mod 卡片不受影响（不存在全局错误区）
    expect(wrapper.findAll(".pending-error")).toHaveLength(1);
    expect(state.scanRefresh).not.toHaveBeenCalled();
  });

  it("安装中禁用按钮，避免重复点击", async () => {
    pendingEntries.value = [makePending()];
    pendingBusy.value = { "615519": true };
    const wrapper = mountBrowser();
    await wrapper.vm.$nextTick();

    const btn = pendingButton(wrapper, "online.stagedInstalling");
    expect(btn).toBeTruthy();
    expect(btn!.attributes("disabled")).toBeDefined();
  });

  it("点击列表项主体沿用普通卡片行为：命中本地条目就选中它，不在本地列表时不伪造详情", async () => {
    pendingEntries.value = [makePending()];
    // mods 里的 otherMod 与任务同 workshopId：应被选中打开详情
    const wrapper = mountBrowser();
    await wrapper.vm.$nextTick();

    await wrapper.find(".pending-list .pending-hit").trigger("click");
    expect(state.selectMod).toHaveBeenCalledWith(otherMod);
    // 打开详情不代表安装：不会调用任何安装/登记命令
    expect(state.runStagedInstall).not.toHaveBeenCalled();
    expect(state.runCompleteRegistration).not.toHaveBeenCalled();
  });

  it("选中对应 Mod 时，详情面板拿到该条待安装任务（可直接安装）", async () => {
    pendingEntries.value = [makePending()];
    selectedId.value = otherMod.id;

    const wrapper = mountBrowser();
    await wrapper.vm.$nextTick();

    expect(wrapper.find(".detail .m-name").text()).toBe("Staged Mod");
    expect(wrapper.find(".detail .m-pending").text()).toBe("615519");
  });
});
