/**
 * 收藏页待处理入口（R281）。
 *
 * 覆盖：
 * 1. 收藏项命中待安装任务时，详情面板拿到该条任务（与在线页共用同一份 pendingStore 数据）；
 * 2. 详情里点「安装」→ 只对当前选中 workshopId 对应的 key 调 runStagedInstall，成功后刷新收藏；
 * 3. 待完成登记走 completeRegistration，不混用安装命令；
 * 4. 任务按 workshopId 匹配：没有命中任何任务的收藏项不会被塞进别人的任务。
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { ref } from "vue";
import { mount } from "@vue/test-utils";
import type { ModEntry } from "../../types";
import type { PendingRegistration } from "../../online/types";

vi.mock("vue-i18n", () => ({
  useI18n: () => ({ t: (key: string) => key, locale: { value: "zh" } }),
  createI18n: () => ({
    global: { t: (key: string) => key, locale: { value: "zh" }, availableLocales: ["zh"] },
    install: () => undefined,
  }),
}));

const state = vi.hoisted(() => ({
  showToast: vi.fn(),
  runStagedInstall: vi.fn(),
  runCompleteRegistration: vi.fn(),
  refreshPending: vi.fn(() => Promise.resolve()),
  pendingErrorOf: vi.fn(() => null),
}));

vi.mock("../../composables/useToast", () => ({
  useToast: () => ({ showToast: state.showToast }),
}));

vi.mock("../../userData", () => ({
  displayTitle: (_id: number, title: string) => title,
  customNameOf: () => null,
}));

const refresh = vi.fn();
const entries = ref<ModEntry[]>([]);
const scope = ref<"all" | "installed" | "uninstalled">("all");
const installedCount = ref(0);
const uninstalledCount = ref(0);

vi.mock("../../favorites/useFavorites", () => ({
  useFavorites: () => ({
    loading: ref(false),
    error: ref(null),
    entries,
    scope,
    installedCount,
    uninstalledCount,
    refresh,
    install: vi.fn(),
  }),
}));

const pendingEntries = ref<PendingRegistration[]>([]);
const pendingRevision = ref(0);
const pendingBusy = ref<Record<string, boolean>>({});

vi.mock("../../online/pendingStore", () => ({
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

import FavoritesBrowser from "../favorites/FavoritesBrowser.vue";

function entry(id: number, name: string, uninstalled = false): ModEntry {
  return {
    id: `favorite:${id}`,
    folderName: name,
    path: "",
    kind: "subscribed",
    workshopId: id,
    nameFromFolder: name,
    displayName: name,
    displayNameSource: "folder",
    author: "PoisonousSnakes",
    description: null,
    thumbnail: null,
    enabled: null,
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
    uninstalled,
    origin: "online",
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

const stubs = {
  PageShell: {
    template: '<div><slot name="sidebar" /><slot name="content" /><slot name="detail" /></div>',
  },
  ModGrid: { template: '<div><slot /><slot name="cards" /></div>' },
  ModCard: {
    props: ["mod"],
    emits: ["select"],
    template: '<i class="card" @click="$emit(\'select\', mod)">{{ mod.displayName }}</i>',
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
    emits: ["install-staged", "complete-registration"],
    template: `<div class="detail">
      <span class="m-name">{{ mod?.displayName }}</span>
      <span class="m-key">{{ stagedPending?.key || statusPending?.key || "" }}</span>
      <span class="m-error">{{ pendingError || "" }}</span>
      <button class="stub-install" @click="$emit('install-staged')">install</button>
      <button class="stub-complete" @click="$emit('complete-registration')">complete</button>
    </div>`,
  },
};

function mountBrowser() {
  return mount(FavoritesBrowser, { global: { stubs } });
}

beforeEach(() => {
  vi.clearAllMocks();
  entries.value = [entry(615519, "StagedMod", true), entry(700001, "OtherMod", true)];
  scope.value = "all";
  installedCount.value = 0;
  uninstalledCount.value = 2;
  pendingEntries.value = [];
  pendingRevision.value = 0;
  pendingBusy.value = {};
  state.runStagedInstall.mockResolvedValue({});
  state.runCompleteRegistration.mockResolvedValue({});
});

describe("收藏页：待处理入口", () => {
  it("命中待安装任务时，详情拿到该任务；未命中的收藏项保持为空", async () => {
    pendingEntries.value = [makePending()];
    const wrapper = mountBrowser();
    await wrapper.vm.$nextTick();

    expect(wrapper.find(".detail .m-name").text()).toBe("StagedMod");
    expect(wrapper.find(".detail .m-key").text()).toBe("615519");

    // 切到另一条收藏：不应继承上一条的任务
    const other = wrapper.findAll(".card").find((card) => card.text() === "OtherMod");
    expect(other).toBeTruthy();
    await other!.trigger("click");
    await wrapper.vm.$nextTick();
    expect(wrapper.find(".detail .m-name").text()).toBe("OtherMod");
    expect(wrapper.find(".detail .m-key").text()).toBe("");
  });

  it("点安装只对当前条目调 runStagedInstall，成功后刷新收藏", async () => {
    pendingEntries.value = [makePending()];
    const wrapper = mountBrowser();
    await wrapper.vm.$nextTick();

    await wrapper.find(".stub-install").trigger("click");
    await Promise.resolve();
    await wrapper.vm.$nextTick();

    expect(state.runStagedInstall).toHaveBeenCalledWith("615519");
    expect(state.showToast).toHaveBeenCalledWith("online.stagedInstallDone");
    expect(refresh).toHaveBeenCalled();
  });

  it("待完成登记走 runCompleteRegistration，不调用安装命令", async () => {
    pendingEntries.value = [
      makePending({ key: "572364", phase: "status_pending", workshopId: 615519 }),
    ];
    const wrapper = mountBrowser();
    await wrapper.vm.$nextTick();

    await wrapper.find(".stub-complete").trigger("click");
    await Promise.resolve();
    await wrapper.vm.$nextTick();

    expect(state.runCompleteRegistration).toHaveBeenCalledWith("572364");
    expect(state.runStagedInstall).not.toHaveBeenCalled();
  });

  it("安装失败：不刷新收藏，也不弹出成功提示（失败原因由详情按 key 显示）", async () => {
    pendingEntries.value = [makePending()];
    state.runStagedInstall.mockRejectedValueOnce(new Error("aoe2mm:err:preset.gameRunning"));
    const wrapper = mountBrowser();
    await wrapper.vm.$nextTick();
    // 挂载本身会拉一次收藏，这里只关心点击后的行为
    refresh.mockClear();

    await wrapper.find(".stub-install").trigger("click");
    await Promise.resolve();
    await wrapper.vm.$nextTick();

    expect(refresh).not.toHaveBeenCalled();
    expect(state.showToast).not.toHaveBeenCalledWith("online.stagedInstallDone");
    expect(wrapper.find(".detail .m-name").text()).toBe("StagedMod");
  });
});
