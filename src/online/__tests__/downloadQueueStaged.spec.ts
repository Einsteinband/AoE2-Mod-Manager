import { beforeEach, describe, expect, it, vi } from "vitest";

import { installMod, loadDownloadQueue } from "../service";
import {
  downloadTasks,
  enqueueDownload,
  markStagedInstalled,
} from "../downloadQueue";
import type { InstallCommandResponse } from "../types";

vi.mock("../service", () => ({
  cancelInstall: vi.fn().mockResolvedValue(undefined),
  clearResume: vi.fn().mockResolvedValue(undefined),
  installMod: vi.fn(),
  loadDownloadQueue: vi.fn().mockResolvedValue({ tasks: [] }),
  onDownloadProgress: vi.fn().mockResolvedValue(() => undefined),
  pauseInstall: vi.fn().mockResolvedValue(undefined),
  saveDownloadQueue: vi.fn().mockResolvedValue(undefined),
}));

vi.mock("../../i18n", () => ({
  translate: (key: string) => key,
}));

const mockedInstallMod = vi.mocked(installMod);
const mockedLoadQueue = vi.mocked(loadDownloadQueue);

const flush = async () => {
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();
};

const stagedResponse: InstallCommandResponse = {
  phase: "staged",
  staged: {
    key: "s_910001",
    workshopId: 910001,
    title: "Staged Mod",
    stagingDir: "F:/Games/AoE2DE/.aoe2mm-staging/pending-install/s_910001",
    plannedFolder: "910001_Staged Mod",
    note: "",
  },
};

const completedOutcome = {
  install: { targetDir: "local/test", updated: false, fileCount: 1, bytes: 10, backupDir: null },
  downloadedBytes: 10,
  assets: { infoJsonWritten: false, infoJsonPath: null, thumbnailName: null, message: "" },
  localized: true,
  finalDir: "local/test",
  finalPath: "local//test",
  statusNote: "",
  statusBackupPath: null,
  pendingRegistration: false,
  note: "",
};

describe("downloadQueue 暂存（staged_install）回执", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    downloadTasks.value = [];
  });

  it("游戏运行期返回 staged：任务标记待安装，不套用安装完成文案", async () => {
    mockedInstallMod.mockResolvedValueOnce(stagedResponse);

    enqueueDownload({ modId: 910001, title: "Staged Mod", kind: "install" });
    await flush();

    const task = downloadTasks.value.find((item) => item.modId === 910001);
    expect(task?.status).toBe("done");
    expect(task?.staged).toEqual(stagedResponse.staged);
    // 暂存不等于安装完成：没有本地化结果、没有 pendingRegistration 旧口径
    expect(task?.outcome).toBeNull();
    expect(task?.pendingRegistration).toBe(false);
    expect(task?.localized).toBeNull();
    expect(task?.message).toEqual({ key: "online.stagedInstallQueued" });
  });

  it("直接安装（completed）不受影响：不产生 staged 标记", async () => {
    mockedInstallMod.mockResolvedValueOnce({ phase: "completed", outcome: completedOutcome });

    enqueueDownload({ modId: 910002, title: "Direct Install", kind: "install" });
    await flush();

    const task = downloadTasks.value.find((item) => item.modId === 910002);
    expect(task?.status).toBe("done");
    expect(task?.staged).toBeNull();
    expect(task?.outcome?.finalDir).toBe("local/test");
  });

  it("用户手动安装成功后清除队列里的待安装标记", async () => {
    mockedInstallMod.mockResolvedValueOnce({
      ...stagedResponse,
      staged: { ...stagedResponse.staged!, key: "s_910003", workshopId: 910003 },
    });

    enqueueDownload({ modId: 910003, title: "Staged Mod 3", kind: "install" });
    await flush();
    const task = downloadTasks.value.find((item) => item.modId === 910003);
    expect(task?.staged?.key).toBe("s_910003");

    markStagedInstalled("s_910003", { key: "online.stagedInstallDone" });
    expect(task?.staged).toBeNull();
    expect(task?.message).toEqual({ key: "online.stagedInstallDone" });
  });
});

describe("downloadQueue 重启后恢复待安装任务", () => {
  beforeEach(() => {
    vi.resetModules();
    vi.clearAllMocks();
  });

  it("落盘快照里的 staged 字段能恢复，且不会被当成普通完成", async () => {
    mockedLoadQueue.mockResolvedValueOnce({
      version: 1,
      savedAt: Date.now(),
      tasks: [
        {
          id: "920001-1",
          modId: 920001,
          title: "Persisted Staged",
          kind: "install",
          entryId: null,
          status: "done",
          error: null,
          pendingRegistration: false,
          staged: {
            key: "s_920001",
            workshopId: 920001,
            title: "Persisted Staged",
            stagingDir: "F:/Games/AoE2DE/.aoe2mm-staging/pending-install/s_920001",
            plannedFolder: "920001_Persisted Staged",
            note: "",
          },
          localized: null,
          wasSubscribed: null,
          needForce: false,
          message: { key: "online.stagedInstallQueued" },
          payload: { tagIds: [], tagNames: [], creator: null, description: null, thumbnail: null, force: false },
          createdAt: Date.now(),
          startedAt: Date.now(),
          finishedAt: Date.now(),
        },
      ],
    });

    // 重新导入，拿到一个「未初始化」的队列单例
    const queue = await import("../downloadQueue");
    await queue.initDownloadQueue();

    const task = queue.downloadTasks.value.find((item) => item.modId === 920001);
    expect(task?.status).toBe("done");
    expect(task?.staged?.key).toBe("s_920001");
    expect(task?.message).toEqual({ key: "online.stagedInstallQueued" });
  });

  it("缺少 key 的坏 staged 数据被丢弃，任务按普通完成恢复", async () => {
    mockedLoadQueue.mockResolvedValueOnce({
      version: 1,
      savedAt: Date.now(),
      tasks: [
        {
          id: "920002-1",
          modId: 920002,
          title: "Broken Staged",
          kind: "install",
          entryId: null,
          status: "done",
          error: null,
          pendingRegistration: false,
          staged: { workshopId: 920002 },
          localized: null,
          wasSubscribed: null,
          needForce: false,
          message: null,
          payload: { tagIds: [], tagNames: [], creator: null, description: null, thumbnail: null, force: false },
          createdAt: Date.now(),
          startedAt: Date.now(),
          finishedAt: Date.now(),
        },
      ],
    });

    const queue = await import("../downloadQueue");
    await queue.initDownloadQueue();

    const task = queue.downloadTasks.value.find((item) => item.modId === 920002);
    expect(task).toBeTruthy();
    expect(task?.staged).toBeNull();
  });
});
