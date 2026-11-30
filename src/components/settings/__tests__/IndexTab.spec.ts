import { beforeEach, describe, expect, it, vi } from "vitest";
import { flushPromises, mount } from "@vue/test-utils";
import { reactive } from "vue";
import { i18n } from "../../../i18n";

/**
 * 设置 → 索引（仪表盘）与底栏入口弹层共用同一个组件。
 *
 * 验证范围（A/B 级，不替代实机 C 级）：
 * - 整体状态：总条目 / 有效在线 / 已下架（推算）与推算说明；
 * - 右上角角标：同步中 / 部分完成 / 暂停 / 错误 / 已是最新，且任何状态下都不透出后端中文；
 * - 两个补齐任务：开始 / 暂停按钮与进度条宽度。
 *
 * 界面语言取自真实 `i18n.global`（与 `format.ts` 同源），所以这里通过 `i18n.global.locale` 切换，
 * 而不是 mock 一个假的 `useI18n().locale`。
 */
vi.mock("vue-i18n", async (importOriginal) => {
  const actual = await importOriginal<typeof import("vue-i18n")>();
  return {
    ...actual,
    useI18n: () => ({
      t: (key: string, params?: Record<string, unknown>) =>
        params ? `${key}(${Object.values(params).join(",")})` : key,
      locale: { value: "zh" },
    }),
  };
});

vi.mock("../../../format", () => ({
  translateBackendMessage: (message: string) => message,
}));

vi.mock("../../../online/service", () => ({
  indexDetailBackfillStart: vi.fn(async () => true),
  indexDetailBackfillPause: vi.fn(async () => null),
}));

vi.mock("../../../online/indexStatusStore", async () => ({
  indexBar: reactive({
    status: null,
    failure: "",
    needLogin: false,
    retrying: false,
    lastSync: null,
  }),
  applyIndexStatus: vi.fn(),
  refreshIndexStatus: vi.fn(async () => null),
  retryIndexSync: vi.fn(async () => true),
}));

import IndexTab from "../IndexTab.vue";
import { indexBar, retryIndexSync } from "../../../online/indexStatusStore";
import { indexDetailBackfillPause, indexDetailBackfillStart } from "../../../online/service";

function status(overrides: Record<string, unknown> = {}) {
  return {
    indexed: 120,
    totalCount: 100,
    scanned: 100,
    done: true,
    syncing: false,
    indexingEnabled: true,
    phase: "done",
    message: "",
    updatedAtMs: 1,
    fullSyncedAtMs: 1,
    cooldownUntilMs: 0,
    path: "",
    maxItems: 100000,
    paused: false,
    lastError: "",
    resumable: false,
    lastSyncAdded: 0,
    lastSyncUpdated: 0,
    lastSyncFailed: 0,
    lastSyncAtMs: 0,
    lastSyncReason: "",
    lastSyncComplete: false,
    lastSyncOk: false,
    detailCached: 0,
    detailRunning: false,
    detailPending: 0,
    ...overrides,
  };
}

function buttonByText(wrapper: ReturnType<typeof mount>, text: string) {
  const hit = wrapper.findAll("button").find((b) => b.text().includes(text));
  if (!hit) throw new Error(`button not found: ${text}`);
  return hit;
}

beforeEach(() => {
  vi.mocked(retryIndexSync).mockClear();
  vi.mocked(retryIndexSync).mockResolvedValue(true);
  vi.mocked(indexDetailBackfillStart).mockClear();
  vi.mocked(indexDetailBackfillPause).mockClear();
  indexBar.status = null;
  indexBar.retrying = false;
  i18n.global.locale.value = "zh";
});

describe("IndexTab 仪表盘", () => {
  it("整体状态：总条目 / 有效在线 / 已下架（索引总量 − 官网在架量）", async () => {
    indexBar.status = status({ indexed: 120, totalCount: 100 }) as never;
    const wrapper = mount(IndexTab);
    await flushPromises();

    const text = wrapper.text();
    expect(text).toContain("index.totalMods");
    expect(text).toContain("120");
    expect(text).toContain("index.activeMods");
    expect(text).toContain("100");
    expect(text).toContain("index.invalidMods");
    expect(text).toContain("20");
    // 已完整同步 + 拿到官网总量 → 不再显示「推算」说明
    expect(text).not.toContain("index.invalidNote");
  });

  it("未完整同步时把失效条目明确标注为推算值", async () => {
    indexBar.status = status({ done: false, totalCount: 0 }) as never;
    const wrapper = mount(IndexTab);
    await flushPromises();
    expect(wrapper.text()).toContain("index.invalidNote");
  });

  it("完整同步且无错误时，右上角「已是最新」走前端 i18n，不透出后端中文 message", async () => {
    indexBar.status = status({
      done: true,
      lastError: "",
      message: "索引已是最新（120 条）",
    }) as never;
    const wrapper = mount(IndexTab);
    await flushPromises();

    expect(wrapper.find(".index-phase").text()).toBe("index.allUpToDate(120)");
    expect(wrapper.text()).not.toContain("索引已是最新");

    // 有 lastError 时不得冒充「已是最新」
    indexBar.status = status({ done: true, lastError: "network down", message: "" }) as never;
    await flushPromises();
    expect(wrapper.find(".index-phase").text()).not.toContain("index.allUpToDate");
  });

  it("同步中只显示前端同步进度，不渲染后端中文 message", async () => {
    i18n.global.locale.value = "en";
    indexBar.status = status({
      syncing: true,
      phase: "syncing",
      done: false,
      scanned: 120,
      totalCount: 200,
      message: "已收录 120 条，后台会继续补充",
    }) as never;
    const wrapper = mount(IndexTab);
    await flushPromises();

    const badge = wrapper.find(".index-phase");
    expect(badge.text()).toBe("index.syncingProgress(120,200)");
    expect(wrapper.text()).not.toContain("已收录");
    expect(badge.attributes("title") ?? "").not.toContain("已收录");
  });

  it("部分完成（未 done、未同步、无错误）显示 i18n 覆盖率，不显示中文进度句", async () => {
    i18n.global.locale.value = "en";
    indexBar.status = status({
      done: false,
      phase: "paused",
      paused: false,
      indexed: 60,
      scanned: 60,
      totalCount: 200,
      message: "索引已追平（本地 60 / API 200 条，本轮新增 3 条）",
    }) as never;
    const wrapper = mount(IndexTab);
    await flushPromises();

    expect(wrapper.find(".index-phase").text()).toBe("index.partial(60,200)");
    expect(wrapper.text()).not.toContain("已追平");
  });

  it("用户暂停时显示「已暂停」，错误时整块显示「同步失败」且中文细节只被丢弃", async () => {
    i18n.global.locale.value = "en";
    indexBar.status = status({
      done: false,
      paused: true,
      phase: "paused",
      message: "索引已暂停，点「继续索引」从断点接着爬。",
    }) as never;
    const wrapper = mount(IndexTab);
    await flushPromises();
    expect(wrapper.find(".index-phase").text()).toBe("index.paused");
    expect(wrapper.text()).not.toContain("继续索引");

    // 真错误：角标统一「同步失败」，后端中文句子即便是 lastError 也不上屏
    indexBar.status = status({
      done: false,
      phase: "error",
      lastError: "索引任务失败：网络请求被中断",
      message: "",
    }) as never;
    await flushPromises();
    const badge = wrapper.find(".index-phase");
    expect(badge.text()).toBe("index.error");
    expect(wrapper.text()).not.toContain("索引任务失败");

    // 需要登录：明确引导，不显示后端中文
    indexBar.status = status({
      done: false,
      phase: "needLogin",
      lastError: "索引同步失败：请先登录。",
      message: "",
    }) as never;
    await flushPromises();
    expect(wrapper.find(".index-phase").text()).toBe("index.needLogin");
  });

  it("点击「立即更新」走 retryIndexSync；同步中按钮禁用且不重复触发", async () => {
    indexBar.status = status() as never;
    const wrapper = mount(IndexTab);
    await flushPromises();

    await buttonByText(wrapper, "index.updateNow").trigger("click");
    await flushPromises();
    expect(retryIndexSync).toHaveBeenCalledTimes(1);

    indexBar.status = status({ syncing: true }) as never;
    await flushPromises();
    const busy = buttonByText(wrapper, "index.updateNow");
    expect((busy.element as HTMLButtonElement).disabled).toBe(true);
    await busy.trigger("click");
    expect(retryIndexSync).toHaveBeenCalledTimes(1);
  });

  it("数据同步与详情缓存：进度条按 detailCached / indexed 计算，注释走 i18n", async () => {
    indexBar.status = status({ indexed: 120, detailCached: 30, detailRunning: false }) as never;
    const wrapper = mount(IndexTab);
    await flushPromises();

    expect(wrapper.text()).toContain("index.dataSyncTitle");
    expect(wrapper.text()).toContain("index.dataSyncNote");
    expect(wrapper.text()).toContain("index.listNote");
    expect(wrapper.text()).not.toContain("index.backfillCreateDate");
    expect(wrapper.text()).not.toContain("index.backfillDetail");
    expect(wrapper.text()).toContain("index.progress(30,120)");
    const fills = wrapper.findAll(".index-bar-fill");
    // 最后一张卡（数据同步与详情缓存）的填充条
    const width = (fills[fills.length - 1].element as HTMLElement).style.width;
    expect(width).toBe("25%");

    const cards = wrapper.findAll(".index-card");
    const dataSyncCard = cards[cards.length - 1];
    const start = dataSyncCard.findAll("button").find((b) => b.text().includes("index.start"));
    if (!start) throw new Error("data sync start button not found");
    await start.trigger("click");
    await flushPromises();
    expect(indexDetailBackfillStart).toHaveBeenCalled();
  });

  it("数据同步角标三态：空闲待补 0 → 已全部完成；空闲有待补 → 空闲；补齐中 → 同步中", async () => {
    // 空闲 + 待补 0 → 已全部完成
    indexBar.status = status({ indexed: 120, detailCached: 120, detailPending: 0 }) as never;
    let wrapper = mount(IndexTab);
    await flushPromises();
    let cards = wrapper.findAll(".index-card");
    let card = cards[cards.length - 1];
    expect(card.find(".index-phase").text()).toBe("index.allDone");

    // 空闲 + 待补 > 0 → 空闲
    indexBar.status = status({ indexed: 120, detailCached: 30, detailPending: 90 }) as never;
    wrapper = mount(IndexTab);
    await flushPromises();
    cards = wrapper.findAll(".index-card");
    card = cards[cards.length - 1];
    expect(card.find(".index-phase").text()).toBe("index.idle");

    // 补齐中 → 同步中
    indexBar.status = status({ detailRunning: true, detailPending: 90 }) as never;
    wrapper = mount(IndexTab);
    await flushPromises();
    cards = wrapper.findAll(".index-card");
    card = cards[cards.length - 1];
    expect(card.find(".index-phase").text()).toBe("index.syncing");
  });

  it("统计提示：新增 Mod 显示在列表索引卡，跳过的失效条目显示在数据同步卡（0 时不显示）", async () => {
    indexBar.status = status({ newModsCount: 7, detailSkipped: 3, detailCached: 40 }) as never;
    const wrapper = mount(IndexTab);
    await flushPromises();

    const alerts = wrapper.findAll(".index-alert");
    expect(alerts).toHaveLength(2);
    expect(alerts[0].text()).toBe("index.newModsAlert(7)");
    expect(alerts[1].text()).toBe("index.skippedWarn(3)");
    expect(alerts[1].classes()).toContain("warn");

    // 0 / 缺省都不渲染，避免「新增了 0 个」这种噪音
    indexBar.status = status({ newModsCount: 0, detailSkipped: 0 }) as never;
    await flushPromises();
    expect(wrapper.findAll(".index-alert")).toHaveLength(0);

    indexBar.status = status({}) as never;
    await flushPromises();
    expect(wrapper.findAll(".index-alert")).toHaveLength(0);
  });

  it("自动索引关闭时给出提示并禁用动作按钮", async () => {
    indexBar.status = status({ indexingEnabled: false }) as never;
    const wrapper = mount(IndexTab);
    await flushPromises();

    expect(wrapper.text()).toContain("index.disabled");
    const update = buttonByText(wrapper, "index.updateNow");
    expect((update.element as HTMLButtonElement).disabled).toBe(true);
  });
});

