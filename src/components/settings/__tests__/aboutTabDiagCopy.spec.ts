import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { flushPromises, mount } from "@vue/test-utils";
import { diagnosticsInfo, diagnosticsSanitizeText } from "../../../api";
import AboutTab from "../AboutTab.vue";

/**
 * R260：「复制诊断信息给 AI」默认脱敏（B 级前端行为测试）
 *
 * 只验证 UI 契约：默认走脱敏、扫描不通过时不写剪贴板、warning 需确认且确认后写的仍是脱敏文本。
 * 真实脱敏与扫描规则由 Rust 侧 `diag_export` 单元测试覆盖。
 */
vi.mock("vue-i18n", async (importOriginal) => {
  const actual = await importOriginal<typeof import("vue-i18n")>();
  return {
    ...actual,
    useI18n: () => ({
      t: (key: string, params?: Record<string, unknown>) =>
        params ? `${key}|${JSON.stringify(params)}` : key,
      locale: { value: "zh" },
    }),
  };
});

vi.mock("@tauri-apps/plugin-dialog", () => ({
  save: vi.fn(async () => null),
}));

// msgText 走全局 i18n 实例，各语言文案不同；这里只断言「显示了哪条提示」，直接回 key。
vi.mock("../../../format", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../format")>();
  return {
    ...actual,
    msgText: (msg: { key?: string } | null | undefined) => msg?.key ?? "",
  };
});

vi.mock("../../../api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../api")>();
  return {
    ...actual,
    appVersion: vi.fn(async () => "0.6.5"),
    diagnosticsInfo: vi.fn(),
    diagnosticsSanitizeText: vi.fn(),
    openExternalUrl: vi.fn(async () => undefined),
    openLogsDir: vi.fn(async () => "C:/logs"),
    diagExportPreview: vi.fn(),
    diagExportSave: vi.fn(),
  };
});

const RAW_LINE = "GET https://alice:s3cr3t@api.example.com/x?token=abc123";
const CLEAN_TEXT = "版本: 0.6.5\n日志文件: <LOG_DIR>\\aoe2mm.log\n=== 已脱敏 ===\n";

const writeText = vi.fn(async () => undefined);

function copyButton(wrapper: ReturnType<typeof mount>) {
  const button = wrapper
    .findAll("button")
    .find((b) => b.text().includes("settings.diagCopy"));
  if (!button) throw new Error("copy button not found");
  return button;
}

describe("关于页：复制诊断信息默认脱敏", () => {
  beforeEach(() => {
    vi.mocked(diagnosticsInfo).mockReset();
    vi.mocked(diagnosticsSanitizeText).mockReset();
    writeText.mockReset();
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    vi.mocked(diagnosticsInfo).mockResolvedValue({
      version: "0.6.5",
      os: "windows x86_64",
      logDir: "C:\\logs",
      logFile: "C:\\logs\\aoe2mm.log",
      logLines: [RAW_LINE],
    });
  });

  afterEach(() => {
    document.body.innerHTML = "";
  });

  it("点击复制默认先脱敏，剪贴板只写入脱敏后的文本", async () => {
    vi.mocked(diagnosticsSanitizeText).mockResolvedValue({
      text: CLEAN_TEXT,
      status: "safe",
      findings: [],
      totalRedactions: 3,
      stats: {
        userName: 0,
        home: 0,
        localAppData: 1,
        roamingAppData: 0,
        appConfigDir: 0,
        appDataDir: 0,
        dataRoot: 0,
        logDir: 0,
        credentials: 1,
        cookies: 0,
        bearer: 0,
        urlUserinfo: 1,
        urlSensitiveQuery: 0,
        urlSuspiciousQuery: 0,
        unknownUrl: 0,
        urls: 1,
      },
    });

    const wrapper = mount(AboutTab);
    await flushPromises();
    await copyButton(wrapper).trigger("click");
    await flushPromises();

    // 送后端的是完整草稿（含日志正文），不是只送日志片段
    expect(diagnosticsSanitizeText).toHaveBeenCalledTimes(1);
    const draft = (vi.mocked(diagnosticsSanitizeText).mock.calls as unknown as string[][])[0][0];
    expect(draft).toContain("0.6.5");
    expect(draft).toContain("aoe2mm.log");
    expect(draft).toContain(RAW_LINE);

    // 剪贴板只拿到脱敏文本，原始敏感串一次都没写进去
    expect(writeText).toHaveBeenCalledTimes(1);
    expect(writeText).toHaveBeenCalledWith(CLEAN_TEXT);
    const written = String((writeText.mock.calls as unknown as string[][])[0][0]);
    expect(written).not.toContain("alice");
    expect(written).not.toContain("abc123");
    // 原有成功提示保留
    expect(wrapper.text()).toContain("settings.diagCopiedTitle");
  });

  it("warning 不直接复制，确认后才写入脱敏文本", async () => {
    vi.mocked(diagnosticsSanitizeText).mockResolvedValue({
      text: CLEAN_TEXT,
      status: "warning",
      findings: [{ kind: "userPath", count: 2 }],
      totalRedactions: 1,
      stats: {} as never,
    });

    const wrapper = mount(AboutTab);
    await flushPromises();
    await copyButton(wrapper).trigger("click");
    await flushPromises();

    expect(writeText).not.toHaveBeenCalled();
    const modal = wrapper.find(".diag-copy-modal");
    expect(modal.exists()).toBe(true);
    expect(modal.text()).toContain("settings.diagCopyWarnBody");

    const confirm = modal
      .findAll("button")
      .find((b) => b.text().includes("settings.diagCopyWarnConfirm"));
    await confirm!.trigger("click");
    await flushPromises();

    expect(writeText).toHaveBeenCalledTimes(1);
    expect(writeText).toHaveBeenCalledWith(CLEAN_TEXT);
    expect(wrapper.find(".diag-copy-modal").exists()).toBe(false);
  });

  it("warning 取消后不写剪贴板", async () => {
    vi.mocked(diagnosticsSanitizeText).mockResolvedValue({
      text: CLEAN_TEXT,
      status: "warning",
      findings: [{ kind: "userPath", count: 1 }],
      totalRedactions: 0,
      stats: {} as never,
    });

    const wrapper = mount(AboutTab);
    await flushPromises();
    await copyButton(wrapper).trigger("click");
    await flushPromises();

    const cancel = wrapper
      .find(".diag-copy-modal")
      .findAll("button")
      .find((b) => b.text().includes("settings.diagExportCancel"));
    await cancel!.trigger("click");
    await flushPromises();

    expect(writeText).not.toHaveBeenCalled();
    expect(wrapper.find(".diag-copy-modal").exists()).toBe(false);
  });

  it("blocked 禁止复制且不提供绕过", async () => {
    vi.mocked(diagnosticsSanitizeText).mockResolvedValue({
      text: "client_secret=abc123",
      status: "blocked",
      findings: [{ kind: "credential", count: 1 }],
      totalRedactions: 0,
      stats: {} as never,
    });

    const wrapper = mount(AboutTab);
    await flushPromises();
    await copyButton(wrapper).trigger("click");
    await flushPromises();

    expect(writeText).not.toHaveBeenCalled();
    expect(wrapper.text()).toContain("settings.diagCopyBlocked");
    expect(wrapper.find(".diag-copy-modal").exists()).toBe(false);
    expect(wrapper.find(".diag-export-modal").exists()).toBe(false);
  });

  it("脱敏失败时不复制，也不回退原文", async () => {
    vi.mocked(diagnosticsSanitizeText).mockRejectedValue(new Error("sanitize exploded"));

    const wrapper = mount(AboutTab);
    await flushPromises();
    await copyButton(wrapper).trigger("click");
    await flushPromises();

    expect(writeText).not.toHaveBeenCalled();
    expect(wrapper.text()).toContain("settings.diagCopyFailed");
    // 原始日志内容不得出现在界面提示里
    expect(wrapper.text()).not.toContain("abc123");
  });

  it("脱敏后为空时取消复制", async () => {
    vi.mocked(diagnosticsSanitizeText).mockResolvedValue({
      text: "   \n",
      status: "safe",
      findings: [],
      totalRedactions: 0,
      stats: {} as never,
    });

    const wrapper = mount(AboutTab);
    await flushPromises();
    await copyButton(wrapper).trigger("click");
    await flushPromises();

    expect(writeText).not.toHaveBeenCalled();
    expect(wrapper.text()).toContain("settings.diagCopyEmpty");
  });

  it("剪贴板写入失败时提示失败且不显示已复制", async () => {
    vi.mocked(diagnosticsSanitizeText).mockResolvedValue({
      text: CLEAN_TEXT,
      status: "safe",
      findings: [],
      totalRedactions: 0,
      stats: {} as never,
    });
    writeText.mockRejectedValueOnce(new Error("clipboard rejected"));
    // jsdom 下 execCommand 兜底也应失败
    Object.defineProperty(document, "execCommand", {
      value: vi.fn(() => false),
      configurable: true,
    });

    const wrapper = mount(AboutTab);
    await flushPromises();
    await copyButton(wrapper).trigger("click");
    await flushPromises();

    expect(wrapper.text()).toContain("settings.diagCopyFailed");
    expect(wrapper.text()).not.toContain("settings.diagCopiedTitle");
  });
});