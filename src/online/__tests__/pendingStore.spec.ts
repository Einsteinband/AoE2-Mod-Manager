import { beforeEach, describe, expect, it, vi } from "vitest";

import {
  completePendingRegistration,
  installStagedMod,
  listPendingRegistrations,
} from "../service";
import {
  isPendingBusy,
  pendingBusy,
  pendingEntries,
  pendingErrorOf,
  pendingErrors,
  pendingRevision,
  refreshPending,
  runCompleteRegistration,
  runStagedInstall,
  stagedOf,
  statusPendingOf,
} from "../pendingStore";
import type { InstallOutcome, PendingRegistration } from "../types";

vi.mock("../service", () => ({
  completePendingRegistration: vi.fn(),
  installStagedMod: vi.fn(),
  listPendingRegistrations: vi.fn(),
}));

vi.mock("../../format", () => ({
  translateBackendMessage: (raw: string) => `translated:${raw}`,
}));

const mockedList = vi.mocked(listPendingRegistrations);
const mockedInstall = vi.mocked(installStagedMod);
const mockedComplete = vi.mocked(completePendingRegistration);

function entry(overrides: Partial<PendingRegistration> = {}): PendingRegistration {
  return {
    key: "s_1",
    phase: "staged_install",
    workshopId: 1,
    title: "Mod",
    folderName: "1_Mod",
    kind: "subscribed",
    path: "",
    enabled: true,
    createdAtMs: 1,
    attempts: 0,
    lastError: null,
    stagingDir: "F:/Games/AoE2DE/.aoe2mm-staging/pending-install/s_1",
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

const outcome: InstallOutcome = {
  install: { targetDir: "local/1_Mod", updated: false, fileCount: 1, bytes: 1, backupDir: null },
  downloadedBytes: 0,
  assets: { infoJsonWritten: false, infoJsonPath: null, thumbnailName: null, message: "" },
  localized: true,
  finalDir: "local/1_Mod",
  finalPath: "local//1_Mod",
  statusNote: "",
  statusBackupPath: null,
  pendingRegistration: false,
  note: "",
};

describe("pendingStore：两种阶段严格区分", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    pendingEntries.value = [];
    pendingBusy.value = {};
    pendingRevision.value = 0;
  });

  it("按 phase 分流：stagedOf 只返回 staged_install，statusPendingOf 只返回 status_pending", async () => {
    mockedList.mockResolvedValueOnce([
      entry({ key: "s_1", phase: "staged_install", workshopId: 1 }),
      entry({ key: "p_2", phase: "status_pending", workshopId: 2, path: "local/2_Mod" }),
    ]);

    await refreshPending();

    expect(stagedOf(1)?.key).toBe("s_1");
    expect(statusPendingOf(1)).toBeNull();
    expect(statusPendingOf(2)?.key).toBe("p_2");
    expect(stagedOf(2)).toBeNull();
  });

  it("列表读取失败时清空但不抛错（不阻塞主界面）", async () => {
    mockedList.mockRejectedValueOnce(new Error("boom"));
    await expect(refreshPending()).resolves.toBeUndefined();
    expect(pendingEntries.value).toEqual([]);
  });
});

describe("pendingStore：手动安装", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    pendingEntries.value = [];
    pendingBusy.value = {};
    pendingErrors.value = {};
    pendingRevision.value = 0;
  });

  it("调用 install_staged_mod 并带上指定 key，成功后刷新列表与版本号", async () => {
    mockedInstall.mockResolvedValueOnce(outcome);
    mockedList.mockResolvedValueOnce([]);

    const result = await runStagedInstall("s_1");

    expect(mockedInstall).toHaveBeenCalledWith("s_1");
    expect(result).toEqual(outcome);
    expect(mockedList).toHaveBeenCalledTimes(1);
    expect(pendingRevision.value).toBe(1);
    expect(isPendingBusy("s_1")).toBe(false);
  });

  it("安装失败时保留任务、复位忙碌标记并把错误抛给调用方", async () => {
    pendingEntries.value = [entry({ key: "s_1" })];
    mockedInstall.mockRejectedValueOnce(new Error("aoe2mm:err:preset.gameRunning"));

    await expect(runStagedInstall("s_1")).rejects.toThrow();
    expect(pendingEntries.value.map((item) => item.key)).toEqual(["s_1"]);
    expect(isPendingBusy("s_1")).toBe(false);
    // 失败不刷新列表也自增版本号
    expect(mockedList).not.toHaveBeenCalled();
    expect(pendingRevision.value).toBe(0);
  });

  it("同一任务并发点击只执行一次", async () => {
    let resolveInstall: (value: InstallOutcome) => void = () => undefined;
    mockedInstall.mockReturnValueOnce(
      new Promise<InstallOutcome>((resolve) => {
        resolveInstall = resolve;
      }),
    );
    mockedList.mockResolvedValueOnce([]);

    const first = runStagedInstall("s_1");
    // 第二次点击在第一次未结束前发起：必须被拒绝
    await expect(runStagedInstall("s_1")).rejects.toThrow();
    expect(mockedInstall).toHaveBeenCalledTimes(1);

    resolveInstall(outcome);
    await expect(first).resolves.toEqual(outcome);
  });
});

describe("旧命令已彻底移除", () => {
  it("service 不再导出 reconcilePendingRegistrations", async () => {
    const service = await import("../service");
    expect("reconcilePendingRegistrations" in service).toBe(false);
  });

  it("前端源码中不再出现旧的批量补登记命令", () => {
    // 用 Vite 的 glob 读源码原文：任何 .vue/.ts 里残留旧命令名都会命中
    const files = import.meta.glob("/src/**/*.{ts,vue}", {
      query: "?raw",
      import: "default",
      eager: true,
    }) as Record<string, string>;
    const hits = Object.entries(files)
      .filter(([path]) => !path.includes(".spec."))
      .filter(
        ([, text]) =>
          text.includes("reconcile_pending_registrations") ||
          text.includes("reconcilePendingRegistrations"),
      )
      .map(([path]) => path);
    expect(hits).toEqual([]);
  });
});

describe("pendingStore：手动完成登记", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    pendingEntries.value = [];
    pendingBusy.value = {};
    pendingRevision.value = 0;
  });

  it("只处理传入的那一条记录，不复用安装命令", async () => {
    mockedComplete.mockResolvedValueOnce({
      registered: ["p_2"],
      skippedGameRunning: [],
      failed: [],
      droppedOrphan: [],
      pending: [],
      gameRunning: false,
    });
    mockedList.mockResolvedValueOnce([]);

    await runCompleteRegistration("p_2");

    expect(mockedComplete).toHaveBeenCalledWith("p_2");
    expect(mockedInstall).not.toHaveBeenCalled();
    expect(pendingRevision.value).toBe(1);
  });

  it("登记失败时保留记录并清空忙碌标记", async () => {
    pendingEntries.value = [entry({ key: "p_2", phase: "status_pending", workshopId: 2 })];
    mockedComplete.mockRejectedValueOnce(new Error("aoe2mm:err:preset.gameRunning"));

    await expect(runCompleteRegistration("p_2")).rejects.toThrow();
    expect(pendingEntries.value.map((item) => item.key)).toEqual(["p_2"]);
    expect(isPendingBusy("p_2")).toBe(false);
  });
});

describe("pendingStore：失败原因按任务隔离", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    pendingEntries.value = [];
    pendingBusy.value = {};
    pendingErrors.value = {};
    pendingRevision.value = 0;
  });

  it("失败原因只挂在出错的任务上，其他任务读到 null", async () => {
    mockedInstall.mockRejectedValueOnce(new Error("aoe2mm:err:preset.gameRunning"));

    await expect(runStagedInstall("s_1")).rejects.toThrow();

    // 记录的是后端原始串，读取时按当前语言翻译
    expect(pendingErrors.value["s_1"]).toContain("preset.gameRunning");
    expect(pendingErrorOf("s_1")).toBe("translated:aoe2mm:err:preset.gameRunning");
    expect(pendingErrorOf("s_9")).toBeNull();
    expect(pendingErrorOf(null)).toBeNull();
    expect(pendingErrorOf(undefined)).toBeNull();
  });

  it("重新尝试会先清掉上一次的失败原因", async () => {
    mockedInstall.mockRejectedValueOnce(new Error("aoe2mm:err:preset.gameRunning"));
    await expect(runStagedInstall("s_1")).rejects.toThrow();
    expect(pendingErrorOf("s_1")).not.toBeNull();

    mockedInstall.mockResolvedValueOnce(outcome);
    mockedList.mockResolvedValueOnce([]);
    await runStagedInstall("s_1");

    expect(pendingErrorOf("s_1")).toBeNull();
  });

  it("完成登记失败同样只影响该条记录", async () => {
    mockedComplete.mockRejectedValueOnce(new Error("aoe2mm:err:install.sourceNotExist"));

    await expect(runCompleteRegistration("p_2")).rejects.toThrow();

    expect(pendingErrorOf("p_2")).toBe("translated:aoe2mm:err:install.sourceNotExist");
    expect(pendingErrorOf("s_1")).toBeNull();
  });
});
