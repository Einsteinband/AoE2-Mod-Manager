import { beforeEach, describe, expect, it, vi } from "vitest";
import { flushPromises, mount } from "@vue/test-utils";
import { save as saveFileDialog } from "@tauri-apps/plugin-dialog";
import { diagExportPreview, diagExportSave, type DiagExportPreview } from "../../../api";
import AboutTab from "../AboutTab.vue";

/**
 * R257：诊断日志安全导出（B 级前端行为测试）
 *
 * 只验证 UI 契约：预览统计、扫描状态、blocked 阻断、取消不写盘。
 * 真实脱敏与扫描逻辑在 Rust 侧由 `diag_export` 单元测试覆盖，这里不重复造数据。
 */
vi.mock("vue-i18n", async (importOriginal) => {
  const actual = await importOriginal<typeof import("vue-i18n")>();
  return {
    ...actual,
    useI18n: () => ({
      t: (key: string, params?: Record<string, unknown>) =>
        params ? `${key}|${Object.values(params).join(",")}` : key,
      locale: { value: "zh" },
    }),
  };
});

vi.mock("@tauri-apps/plugin-dialog", () => ({
  save: vi.fn(async () => "D:/exports/diag.log"),
}));

vi.mock("../../../api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../api")>();
  return {
    ...actual,
    appVersion: vi.fn(async () => "0.6.5"),
    diagnosticsInfo: vi.fn(),
    openExternalUrl: vi.fn(async () => undefined),
    openLogsDir: vi.fn(async () => "C:/logs"),
    diagExportPreview: vi.fn(),
    diagExportSave: vi.fn(),
  };
});

function preview(overrides: Partial<DiagExportPreview> = {}): DiagExportPreview {
  return {
    scope: "current",
    fileCount: 2,
    files: ["aoe2mm-20261214-020000_2026-12-14_02-10-00.log", "aoe2mm-20261214-020000.log"],
    bytesRead: 1024,
    stats: {
      userName: 1,
      home: 2,
      localAppData: 1,
      roamingAppData: 0,
      appConfigDir: 0,
      appDataDir: 0,
      dataRoot: 0,
      logDir: 3,
      credentials: 2,
      cookies: 1,
      bearer: 0,
      urlUserinfo: 1,
      urlSensitiveQuery: 1,
      urlSuspiciousQuery: 0,
      unknownUrl: 0,
      urls: 3,
    },
    totalRedactions: 11,
    status: "warning",
    findings: [
      { kind: "userPath", count: 2 },
      { kind: "credential", count: 2 },
    ],
    previewLines: ["=== AoE2ModManager 诊断日志（已脱敏副本） ==="],
    suggestedFileName: "AoE2ModManager_Diagnostics_Redacted_20261214_120000.log",
    logDir: "C:/Users/x/AppData/Local/com.aoe2.modmanager/logs",
    currentRun: {
      id: "aoe2mm-20261214-020000",
      fileCount: 2,
      files: ["aoe2mm-20261214-020000_2026-12-14_02-10-00.log", "aoe2mm-20261214-020000.log"],
    },
    previousRun: null,
    previousMissing: false,
    ...overrides,
  };
}

function exportButton(wrapper: ReturnType<typeof mount>) {
  const button = wrapper
    .findAll("button")
    .find((b) => b.text().includes("settings.diagExport"));
  if (!button) throw new Error("export button not found");
  return button;
}

async function openPreview(wrapper: ReturnType<typeof mount>) {
  await exportButton(wrapper).trigger("click");
  await flushPromises();
}

describe("关于页：导出脱敏诊断日志", () => {
  beforeEach(() => {
    vi.mocked(diagExportPreview).mockReset();
    vi.mocked(diagExportSave).mockReset();
    vi.mocked(saveFileDialog).mockReset();
    vi.mocked(saveFileDialog).mockResolvedValue("D:/exports/diag.log");
  });

  it("显示文件数、脱敏统计与待检查发现项", async () => {
    vi.mocked(diagExportPreview).mockResolvedValue(preview());
    const wrapper = mount(AboutTab);
    await flushPromises();
    await openPreview(wrapper);

    expect(diagExportPreview).toHaveBeenCalledTimes(1);
    expect(diagExportPreview).toHaveBeenCalledWith("current");
    const modal = wrapper.find(".diag-export-modal");
    expect(modal.exists()).toBe(true);
    expect(modal.text()).toContain("settings.diagExportScopeLine");
    expect(modal.text()).toContain("settings.diagExportRunCurrent");
    expect(modal.text()).toContain("settings.diagExportSummary");
    expect(modal.text()).toContain("settings.diagExportStatPaths");
    expect(modal.text()).toContain("settings.diagExportStatCredentials");
    expect(modal.text()).toContain("settings.diagExportFindingUserPath");
    expect(modal.find(".diag-export-status").classes()).toContain("is-warning");
  });

  it("默认选中仅本次运行日志", async () => {
    const wrapper = mount(AboutTab);
    await flushPromises();
    const radios = wrapper.findAll<HTMLInputElement>('input[type="radio"]');
    expect(radios.length).toBe(2);
    expect(radios[0].element.checked).toBe(true);
    expect(radios[1].element.checked).toBe(false);
  });

  it("blocked 时禁用保存按钮", async () => {
    vi.mocked(diagExportPreview).mockResolvedValue(
      preview({
        status: "blocked",
        findings: [{ kind: "credential", count: 1 }],
      }),
    );
    const wrapper = mount(AboutTab);
    await flushPromises();
    await openPreview(wrapper);

    const saveButton = wrapper
      .findAll(".diag-export-modal button")
      .find((b) => b.text().includes("settings.diagExportSave"));
    expect(saveButton?.attributes("disabled")).toBeDefined();
    expect(wrapper.find(".diag-export-status").classes()).toContain("is-blocked");
  });

  it("取消保存时不调用后端写文件", async () => {
    vi.mocked(diagExportPreview).mockResolvedValue(preview({ status: "safe", findings: [] }));
    vi.mocked(saveFileDialog).mockResolvedValue(null);
    const wrapper = mount(AboutTab);
    await flushPromises();
    await openPreview(wrapper);

    const saveButton = wrapper
      .findAll(".diag-export-modal button")
      .find((b) => b.text().includes("settings.diagExportSave"));
    await saveButton!.trigger("click");
    await flushPromises();

    expect(diagExportSave).not.toHaveBeenCalled();
    expect(wrapper.find(".diag-export-modal").exists()).toBe(true);
  });

  it("确认保存后关闭弹窗并提示导出路径", async () => {
    vi.mocked(diagExportPreview).mockResolvedValue(preview({ status: "safe", findings: [] }));
    vi.mocked(diagExportSave).mockResolvedValue({
      path: "D:/exports/diag.log",
      status: "safe",
      findings: [],
      stats: preview().stats,
    });
    const wrapper = mount(AboutTab);
    await flushPromises();
    await openPreview(wrapper);

    const saveButton = wrapper
      .findAll(".diag-export-modal button")
      .find((b) => b.text().includes("settings.diagExportSave"));
    await saveButton!.trigger("click");
    await flushPromises();

    expect(diagExportSave).toHaveBeenCalledWith(
      "D:/exports/diag.log",
      "current",
      preview().files,
    );
    expect(wrapper.find(".diag-export-modal").exists()).toBe(false);
    expect(wrapper.find(".settings-status.ok").text()).toContain("D:/exports/diag.log");
  });

  it("切换到本次 + 上次后重新生成预览并显示两次运行统计", async () => {
    vi.mocked(diagExportPreview).mockResolvedValueOnce(preview());
    const wrapper = mount(AboutTab);
    await flushPromises();
    await openPreview(wrapper);
    expect(wrapper.find(".diag-export-modal").exists()).toBe(true);

    const radios = wrapper.findAll<HTMLInputElement>('input[type="radio"]');
    await radios[1].setValue();
    await flushPromises();
    // 切范围立即清掉旧预览，不得继续显示上一个范围的统计
    expect(wrapper.find(".diag-export-modal").exists()).toBe(false);
    expect(wrapper.text()).not.toContain("settings.diagExportStatPaths");

    vi.mocked(diagExportPreview).mockResolvedValueOnce(
      preview({
        scope: "currentAndPrevious",
        fileCount: 3,
        files: [
          "aoe2mm-20261213-210000.log",
          "aoe2mm-20261214-020000_2026-12-14_02-10-00.log",
          "aoe2mm-20261214-020000.log",
        ],
        currentRun: {
          id: "aoe2mm-20261214-020000",
          fileCount: 2,
          files: ["aoe2mm-20261214-020000_2026-12-14_02-10-00.log", "aoe2mm-20261214-020000.log"],
        },
        previousRun: {
          id: "aoe2mm-20261213-210000",
          fileCount: 1,
          files: ["aoe2mm-20261213-210000.log"],
        },
      }),
    );
    await exportButton(wrapper).trigger("click");
    await flushPromises();

    expect(diagExportPreview).toHaveBeenLastCalledWith("currentAndPrevious");
    const modal = wrapper.find(".diag-export-modal");
    expect(modal.text()).toContain("settings.diagExportScopeTwo");
    expect(modal.text()).toContain("settings.diagExportRunCurrent");
    expect(modal.text()).toContain("settings.diagExportRunPrevious");
  });

  it("没有上一次运行日志时明确提示", async () => {
    vi.mocked(diagExportPreview).mockResolvedValue(
      preview({
        scope: "currentAndPrevious",
        previousRun: null,
        previousMissing: true,
      }),
    );
    const wrapper = mount(AboutTab);
    await flushPromises();
    const radios = wrapper.findAll<HTMLInputElement>('input[type="radio"]');
    await radios[1].setValue();
    await flushPromises();
    await exportButton(wrapper).trigger("click");
    await flushPromises();

    const modal = wrapper.find(".diag-export-modal");
    expect(modal.text()).toContain("settings.diagExportNoPrevious");
    expect(modal.text()).not.toContain("settings.diagExportRunPrevious");
  });
});
