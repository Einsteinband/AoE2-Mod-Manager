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
  indexDetailRetry: vi.fn(async () => true),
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
import { indexDetailBackfillPause, indexDetailBackfillStart, indexDetailRetry } from "../../../online/service";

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
    detailSkipped: 0,
    detailPermanentSkipped: 0,
    detailTransient: 0,
    detailLegacy: 0,
    detailProblems: [],
    ...overrides,
  };
}

function problem(overrides: Record<string, unknown> = {}) {
  return {
    modId: 1,
    title: "Problem Mod",
    status: "transient_failure",
    reason: "http_429",
    checkedAt: 1,
    retryable: true,
    ...overrides,
  };
}

function buttonByText(wrapper: ReturnType<typeof mount>, text: string) {
  const hit = wrapper.findAll("button").find((b) => b.text().includes(text));
  if (!hit) throw new Error(`button not found: ${text}`);
  return hit;
}

function dataSyncCard(wrapper: ReturnType<typeof mount>) {
  const hit = wrapper.findAll(".index-card").find((c) => c.text().includes("index.dataSyncTitle"));
  if (!hit) throw new Error("data sync card not found");
  return hit;
}

beforeEach(() => {
  vi.mocked(retryIndexSync).mockClear();
  vi.mocked(retryIndexSync).mockResolvedValue(true);
  vi.mocked(indexDetailBackfillStart).mockClear();
  vi.mocked(indexDetailBackfillPause).mockClear();
  vi.mocked(indexDetailRetry).mockClear();
  indexBar.status = null;
  indexBar.retrying = false;
  i18n.global.locale.value = "zh";
});

describe("IndexTab 仪表盘", () => {
  it("整体状态：总条目 / 有效在线 / 本地多于 API（索引总量 − 官网在架量的数量差，不代表逐条确认下架）", async () => {
    indexBar.status = status({ indexed: 120, totalCount: 100 }) as never;
    const wrapper = mount(IndexTab);
    await flushPromises();

    const text = wrapper.text();
    expect(text).toContain("index.totalMods");
    expect(text).toContain("120");
    expect(text).toContain("index.activeMods");
    expect(text).toContain("100");
    expect(text).toContain("index.localExtraMods");
    expect(text).toContain("20");
    // 已完整同步 + 拿到官网总量 → 不再显示「差值参考」说明
    expect(text).not.toContain("index.invalidNote");
  });

  it("未完整同步时把数量差值明确标注为未逐条确认", async () => {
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

  it("数据同步与详情缓存：进度按「成功缓存 + 已确认跳过」计算，注释走 i18n", async () => {
    indexBar.status = status({
      indexed: 120,
      detailCached: 30,
      detailPermanentSkipped: 10,
      detailTransient: 0,
      detailLegacy: 0,
      detailRunning: false,
    }) as never;
    const wrapper = mount(IndexTab);
    await flushPromises();

    expect(wrapper.text()).toContain("index.dataSyncTitle");
    expect(wrapper.text()).toContain("index.dataSyncNote");
    expect(wrapper.text()).toContain("index.listNote");
    expect(wrapper.text()).not.toContain("index.backfillCreateDate");
    expect(wrapper.text()).not.toContain("index.backfillDetail");
    // 已处理 = 30 成功缓存 + 10 已确认跳过 = 40 / 120
    expect(wrapper.text()).toContain("index.progress(40,120)");
    // 四类统计明细均上屏
    expect(wrapper.text()).toContain("index.detailStatSuccess");
    expect(wrapper.text()).toContain("index.detailStatPermanent");
    expect(wrapper.text()).toContain("index.detailStatTransient");
    expect(wrapper.text()).toContain("index.detailStatLegacy");
    const fills = wrapper.findAll(".index-bar-fill");
    // 最后一张卡（数据同步与详情缓存）的填充条
    const width = (fills[fills.length - 1].element as HTMLElement).style.width;
    expect(width).toBe("33%");

    const syncCard = dataSyncCard(wrapper);
    const start = syncCard.findAll("button").find((b) => b.text().includes("index.start"));
    if (!start) throw new Error("data sync start button not found");
    await start.trigger("click");
    await flushPromises();
    expect(indexDetailBackfillStart).toHaveBeenCalled();
  });

  it("已处理口径：success + permanent_skip 计 100% 且显示已完成；问题清单仍然保留", async () => {
    indexBar.status = status({
      indexed: 120,
      detailCached: 105,
      detailPermanentSkipped: 15,
      detailPending: 0,
      detailProblems: [
        problem({ modId: 301, status: "permanent_skip", reason: "http_404", retryable: false }),
      ],
    }) as never;
    const wrapper = mount(IndexTab);
    await flushPromises();

    const card = dataSyncCard(wrapper);
    expect(card.find(".index-phase").text()).toBe("index.allDone");
    expect(wrapper.text()).toContain("index.progress(120,120)");
    // 永久跳过记录仍持久展示，不随进度完成而删除
    expect(wrapper.findAll(".problem-row")).toHaveLength(1);
  });

  it("存在临时失败 / 历史未分类 / 未尝试记录时不计完成，进度不到 100%", async () => {
    // 临时失败：pending 含 transient，不应判完成
    indexBar.status = status({
      indexed: 120,
      detailCached: 100,
      detailPermanentSkipped: 10,
      detailTransient: 10,
      detailPending: 10,
    }) as never;
    let wrapper = mount(IndexTab);
    await flushPromises();
    let card = dataSyncCard(wrapper);
    expect(card.find(".index-phase").text()).toBe("index.idle");
    expect(wrapper.text()).toContain("index.progress(110,120)");

    // 历史未分类：同样不计完成
    indexBar.status = status({
      indexed: 120,
      detailCached: 100,
      detailPermanentSkipped: 0,
      detailLegacy: 20,
      detailPending: 20,
    }) as never;
    wrapper = mount(IndexTab);
    await flushPromises();
    card = dataSyncCard(wrapper);
    expect(card.find(".index-phase").text()).toBe("index.idle");
    expect(wrapper.text()).toContain("index.progress(100,120)");

    // 尚未处理（从未尝试）：不计完成
    indexBar.status = status({
      indexed: 120,
      detailCached: 90,
      detailPermanentSkipped: 0,
      detailTransient: 0,
      detailLegacy: 0,
      detailPending: 30,
    }) as never;
    wrapper = mount(IndexTab);
    await flushPromises();
    card = dataSyncCard(wrapper);
    expect(card.find(".index-phase").text()).toBe("index.idle");
    expect(wrapper.text()).toContain("index.progress(90,120)");
  });

  it("数据同步角标三态：空闲待补 0 → 已全部完成；空闲有待补 → 空闲；补齐中 → 同步中", async () => {
    // 空闲 + 待补 0 → 已全部完成
    indexBar.status = status({ indexed: 120, detailCached: 120, detailPending: 0 }) as never;
    let wrapper = mount(IndexTab);
    await flushPromises();
    let card = dataSyncCard(wrapper);
    expect(card.find(".index-phase").text()).toBe("index.allDone");

    // 空闲 + 待补 > 0 → 空闲
    indexBar.status = status({ indexed: 120, detailCached: 30, detailPending: 90 }) as never;
    wrapper = mount(IndexTab);
    await flushPromises();
    card = dataSyncCard(wrapper);
    expect(card.find(".index-phase").text()).toBe("index.idle");

    // 补齐中 → 同步中
    indexBar.status = status({ detailRunning: true, detailPending: 90 }) as never;
    wrapper = mount(IndexTab);
    await flushPromises();
    card = dataSyncCard(wrapper);
    expect(card.find(".index-phase").text()).toBe("index.syncing");
  });

  it("统计提示：新增 Mod 显示在列表索引卡，本轮确认跳过条目显示在数据同步卡（0 时不显示）", async () => {
    indexBar.status = status({ newModsCount: 7, detailSkipped: 3, detailCached: 40 }) as never;
    const wrapper = mount(IndexTab);
    await flushPromises();

    const alerts = wrapper.findAll(".index-alert");
    expect(alerts).toHaveLength(2);
    expect(alerts[0].text()).toBe("index.newModsAlert(7)");
    expect(alerts[1].text()).toBe("index.skippedWarn(3)");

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

  it("问题清单：三类问题分别展示；永久跳过无重试按钮，临时失败/历史未分类可重试", async () => {
    indexBar.status = status({
      detailProblems: [
        problem({ modId: 101, title: "Delisted", status: "permanent_skip", reason: "http_404", retryable: false }),
        problem({ modId: 102, title: "Rate Limited", status: "transient_failure", reason: "http_429" }),
        problem({ modId: 103, title: "Old Unknown", status: "legacy_unclassified", reason: "legacy_unclassified" }),
      ],
    }) as never;
    const wrapper = mount(IndexTab);
    await flushPromises();

    const rows = wrapper.findAll(".problem-row");
    expect(rows).toHaveLength(3);
    expect(wrapper.text()).toContain("index.problemsSummary(1,1,1)");

    const permanentRow = rows[0];
    expect(permanentRow.text()).toContain("#101");
    expect(permanentRow.findAll("button")).toHaveLength(0);

    const transientRow = rows[1];
    const retryBtn = transientRow.findAll("button").find((b) => b.text().includes("index.retry"));
    expect(retryBtn).toBeTruthy();
    await retryBtn!.trigger("click");
    await flushPromises();
    expect(indexDetailRetry).toHaveBeenCalledWith([102]);
  });

  it("问题清单在 failed / idle 相位下仍保留，不随运行状态清除", async () => {
    const problems = [problem({ modId: 201, reason: "http_401" })];
    indexBar.status = status({ detail: { phase: "failed" }, detailProblems: problems }) as never;
    let wrapper = mount(IndexTab);
    await flushPromises();
    expect(wrapper.findAll(".problem-row")).toHaveLength(1);

    indexBar.status = status({ detail: { phase: "idle" }, detailProblems: problems }) as never;
    wrapper = mount(IndexTab);
    await flushPromises();
    expect(wrapper.findAll(".problem-row")).toHaveLength(1);
  });

  it("无问题时显示空状态，不渲染问题行", async () => {
    indexBar.status = status({ detailProblems: [] }) as never;
    const wrapper = mount(IndexTab);
    await flushPromises();
    expect(wrapper.text()).toContain("index.problemsEmpty");
    expect(wrapper.findAll(".problem-row")).toHaveLength(0);
  });

  it("问题原因按持久化 reason 映射到具体文案；未知原因走兜底，不留白", async () => {
    const reasons = [
      ["http_404", "index.detailReasonHttp404"],
      ["response_too_large", "index.detailReasonResponseTooLarge"],
      ["response_empty", "index.detailReasonResponseEmpty"],
      ["response_invalid", "index.detailReasonResponseInvalid"],
      ["http_401", "index.detailReasonHttp401"],
      ["http_429", "index.detailReasonHttp429"],
      ["http_5xx", "index.detailReasonHttp5xx"],
      ["network_error", "index.detailReasonNetwork"],
      ["parse_error", "index.detailReasonParse"],
      ["legacy_unclassified", "index.detailReasonLegacy"],
      ["some_unknown_reason", "index.detailReasonUnknown"],
    ] as const;
    indexBar.status = status({
      detailProblems: reasons.map(([reason], i) =>
        problem({ modId: 400 + i, reason, status: reason === "legacy_unclassified" ? "legacy_unclassified" : "transient_failure" }),
      ),
    }) as never;
    const wrapper = mount(IndexTab);
    await flushPromises();
    const rows = wrapper.findAll(".problem-row");
    expect(rows).toHaveLength(reasons.length);
    reasons.forEach(([, label], i) => {
      expect(rows[i].text()).toContain(label);
    });
  });

  it("本地/API 数量差（107）独立展示，不混入详情缓存进度", async () => {
    // indexed=120，totalCount=13 → 本地多于 API 107；详情 105 成功 + 15 跳过 = 120/120
    indexBar.status = status({
      indexed: 120,
      totalCount: 13,
      detailCached: 105,
      detailPermanentSkipped: 15,
      detailPending: 0,
    }) as never;
    const wrapper = mount(IndexTab);
    await flushPromises();

    // 第一张卡展示数量差 107
    expect(wrapper.text()).toContain("index.localExtraMods");
    expect(wrapper.text()).toContain("107");
    // 详情进度按详情口径 120 / 120，不把 107 当未完成
    expect(wrapper.text()).toContain("index.progress(120,120)");
    expect(dataSyncCard(wrapper).find(".index-phase").text()).toBe("index.allDone");
  });
});

