import { describe, expect, it } from "vitest";
import {
  deriveUpdateState,
  isInstallBusy,
  isInstallingStage,
  type DeriveUpdateStateInput,
} from "../updateState";
import type { UpdateStage } from "../updateFlow";

/**
 * R212：更新状态层的统一判定（纯函数）。
 *
 * 这里锁定的是「谁能决定有没有更新」以及三种失败不能互相冒充：
 * GitHub 失败 ≠ 最新、清单失败 ≠ 最新、清单无法解析 ≠ 最新，也绝不降级。
 */
function input(overrides: Partial<DeriveUpdateStateInput> = {}): DeriveUpdateStateInput {
  return {
    authority: "github",
    github: { status: "done", hasUpdate: false, version: "0.6.4", currentVersion: "0.6.3" },
    manifest: { status: "done", version: "0.6.4", currentVersion: "0.6.3", available: true },
    install: { kind: "installed", autoUpdate: true, stage: "idle", started: false },
    dismissedVersion: null,
    ...overrides,
  };
}

describe("正式构建：GitHub 决定有没有更新，清单决定能不能装", () => {
  it("GitHub 有更新且清单版本一致 → available 且允许安装", () => {
    const state = deriveUpdateState(
      input({ github: { status: "done", hasUpdate: true, version: "0.6.4", currentVersion: "0.6.3" } }),
    );
    expect(state.status).toBe("available");
    expect(state.source).toBe("github");
    expect(state.version).toBe("0.6.4");
    expect(state.canInstall).toBe(true);
    expect(state.noticeVisible).toBe(true);
  });

  it("GitHub 无更新、清单有更高版本 → 不展示、不可安装（清单不得越权）", () => {
    const state = deriveUpdateState(
      input({
        github: { status: "done", hasUpdate: false, version: "0.6.3", currentVersion: "0.6.3" },
        manifest: { status: "done", version: "0.6.5", currentVersion: "0.6.3", available: true },
      }),
    );
    expect(state.status).toBe("upToDate");
    expect(state.version).toBeNull();
    expect(state.canInstall).toBe(false);
    expect(state.noticeVisible).toBe(false);
  });

  it("GitHub 有更新但清单版本不一致 → 展示 GitHub 结论，绝不放行安装", () => {
    const state = deriveUpdateState(
      input({
        github: { status: "done", hasUpdate: true, version: "0.6.4", currentVersion: "0.6.3" },
        manifest: { status: "done", version: "0.6.5", currentVersion: "0.6.3", available: true },
      }),
    );
    expect(state.status).toBe("available");
    expect(state.version).toBe("0.6.4");
    expect(state.canInstall).toBe(false);
    expect(state.reason).toBe("manifest-mismatch");
  });

  it("清单探测失败：保留 GitHub 结论，只关掉安装入口（错误隔离）", () => {
    const state = deriveUpdateState(
      input({
        github: { status: "done", hasUpdate: true, version: "0.6.4", currentVersion: "0.6.3" },
        manifest: { status: "failed", version: null, currentVersion: null, available: false },
      }),
    );
    expect(state.status).toBe("available");
    expect(state.version).toBe("0.6.4");
    expect(state.canInstall).toBe(false);
    expect(state.reason).toBe("manifest-failed");
  });

  it("GitHub 检查失败是 failed，不是 upToDate", () => {
    const state = deriveUpdateState(
      input({ github: { status: "failed", hasUpdate: false, version: null, currentVersion: null } }),
    );
    expect(state.status).toBe("failed");
    expect(state.reason).toBe("github-failed");
    expect(state.noticeVisible).toBe(false);
  });

  it("GitHub 声称有更新却给不出可解析版本 → failed，不当作最新", () => {
    const state = deriveUpdateState(
      input({ github: { status: "done", hasUpdate: true, version: "", currentVersion: "0.6.3" } }),
    );
    expect(state.status).toBe("failed");
    expect(state.canInstall).toBe(false);
  });

  it("Portable / unknown 仍然不放行安装，但结论照常展示", () => {
    for (const kind of ["portable", "unknown"] as const) {
      const state = deriveUpdateState(
        input({
          github: { status: "done", hasUpdate: true, version: "0.6.4", currentVersion: "0.6.3" },
          install: { kind, autoUpdate: false, stage: "idle", started: false },
        }),
      );
      expect(state.status).toBe("available");
      expect(state.canInstall).toBe(false);
      expect(state.reason).toBe("not-installed");
    }
  });
});

describe("测试构建：清单是版本权威", () => {
  const authority = "manifest" as const;

  it("清单版本高于当前 → available 且允许安装（GitHub 无更新不影响）", () => {
    const state = deriveUpdateState(
      input({
        authority,
        github: { status: "idle", hasUpdate: false, version: null, currentVersion: null },
        manifest: { status: "done", version: "0.6.5", currentVersion: "0.6.3", available: true },
      }),
    );
    expect(state.status).toBe("available");
    expect(state.source).toBe("manifest");
    expect(state.version).toBe("0.6.5");
    expect(state.canInstall).toBe(true);
  });

  it("清单版本等于当前 → upToDate，没有入口", () => {
    const state = deriveUpdateState(
      input({
        authority,
        manifest: { status: "done", version: "0.6.3", currentVersion: "0.6.3", available: true },
      }),
    );
    expect(state.status).toBe("upToDate");
    expect(state.canInstall).toBe(false);
  });

  it("清单版本低于当前 → failed，不降级、不展示、不当作最新", () => {
    const state = deriveUpdateState(
      input({
        authority,
        manifest: { status: "done", version: "0.6.2", currentVersion: "0.6.3", available: true },
      }),
    );
    expect(state.status).toBe("failed");
    expect(state.reason).toBe("manifest-downgrade");
    expect(state.version).toBeNull();
    expect(state.canInstall).toBe(false);
  });

  it("清单版本非法 → failed，绝不当成最新", () => {
    const state = deriveUpdateState(
      input({
        authority,
        manifest: { status: "done", version: "0.6.x", currentVersion: "0.6.3", available: true },
      }),
    );
    expect(state.status).toBe("failed");
    expect(state.reason).toBe("manifest-unparseable");
  });

  it("清单探测失败 → failed，绝不伪造 upToDate", () => {
    const state = deriveUpdateState(
      input({
        authority,
        manifest: { status: "failed", version: null, currentVersion: null, available: false },
      }),
    );
    expect(state.status).toBe("failed");
    expect(state.reason).toBe("manifest-failed");
  });

  it("清单没有可安装版本 → upToDate（后端明确的无更新语义）", () => {
    const state = deriveUpdateState(
      input({
        authority,
        manifest: { status: "done", version: null, currentVersion: "0.6.3", available: false },
      }),
    );
    expect(state.status).toBe("upToDate");
  });

  it("GitHub 失败不影响清单结论（权威来源隔离）", () => {
    const state = deriveUpdateState(
      input({
        authority,
        github: { status: "failed", hasUpdate: false, version: null, currentVersion: null },
        manifest: { status: "done", version: "0.6.5", currentVersion: "0.6.3", available: true },
      }),
    );
    expect(state.status).toBe("available");
    expect(state.canInstall).toBe(true);
  });
});

describe("安装状态与检查状态互不覆盖", () => {
  const stageCases: UpdateStage[] = ["downloading", "verifying", "installing"];

  it("下载 / 验签 / 安装中：状态是 installing，不能再启动", () => {
    for (const stage of stageCases) {
      const state = deriveUpdateState(
        input({
          github: { status: "failed", hasUpdate: false, version: null, currentVersion: null },
          install: { kind: "installed", autoUpdate: true, stage, started: true },
        }),
      );
      expect(state.status).toBe("installing");
      expect(state.canInstall).toBe(false);
    }
  });

  it("安装中即使检查重新开始也不丢进度状态", () => {
    const state = deriveUpdateState(
      input({
        github: { status: "checking", hasUpdate: false, version: null, currentVersion: null },
        install: { kind: "installed", autoUpdate: true, stage: "downloading", started: true },
      }),
    );
    expect(state.status).toBe("installing");
  });

  it("安装失败是独立状态，保留结论以便重试", () => {
    const state = deriveUpdateState(
      input({
        github: { status: "done", hasUpdate: true, version: "0.6.4", currentVersion: "0.6.3" },
        install: { kind: "installed", autoUpdate: true, stage: "failed", started: true },
      }),
    );
    expect(state.status).toBe("installFailed");
    expect(state.version).toBe("0.6.4");
    expect(state.canInstall).toBe(true);
  });

  it("从未启动过安装时，failed 阶段不算安装失败", () => {
    const state = deriveUpdateState(
      input({
        github: { status: "done", hasUpdate: true, version: "0.6.4", currentVersion: "0.6.3" },
        install: { kind: "installed", autoUpdate: true, stage: "failed", started: false },
      }),
    );
    expect(state.status).toBe("available");
  });
});

describe("通知关闭只影响展示", () => {
  it("关闭某个版本：通知不展示，但真实更新与安装资格保留", () => {
    const state = deriveUpdateState(
      input({
        github: { status: "done", hasUpdate: true, version: "0.6.4", currentVersion: "0.6.3" },
        dismissedVersion: "0.6.4",
      }),
    );
    expect(state.noticeVisible).toBe(false);
    expect(state.status).toBe("available");
    expect(state.version).toBe("0.6.4");
    expect(state.canInstall).toBe(true);
    expect(state.reason).toBe("dismissed");
  });

  it("关闭旧版本后，更高版本仍然可以提示", () => {
    const state = deriveUpdateState(
      input({
        github: { status: "done", hasUpdate: true, version: "0.6.5", currentVersion: "0.6.3" },
        manifest: { status: "done", version: "0.6.5", currentVersion: "0.6.3", available: true },
        dismissedVersion: "0.6.4",
      }),
    );
    expect(state.noticeVisible).toBe(true);
  });
});

describe("辅助判定", () => {
  it("安装阶段分类", () => {
    expect(isInstallingStage("downloading")).toBe(true);
    expect(isInstallingStage("verifying")).toBe(true);
    expect(isInstallingStage("installing")).toBe(true);
    expect(isInstallingStage("available")).toBe(false);
    expect(isInstallBusy("readyToInstall")).toBe(true);
    expect(isInstallBusy("completed")).toBe(true);
    expect(isInstallBusy("idle")).toBe(false);
    expect(isInstallBusy("failed")).toBe(false);
  });

  it("没有任何检查时是 idle", () => {
    const state = deriveUpdateState(
      input({ github: { status: "idle", hasUpdate: false, version: null, currentVersion: null } }),
    );
    expect(state.status).toBe("idle");
    expect(state.noticeVisible).toBe(false);
  });

  it("检查中且没有结论时是 checking", () => {
    const state = deriveUpdateState(
      input({ github: { status: "checking", hasUpdate: false, version: null, currentVersion: null } }),
    );
    expect(state.status).toBe("checking");
  });
});

/**
 * R223：本地已有验签通过的待安装包时，展示优先级高于在线检查。
 *
 * 这些用例锁定「一次失败的 GitHub / 清单探测，或一次说没有更新的清单，
 * 都不能让本地待安装包从界面上消失」；同时不允许用它降级或重复安装。
 */
describe("本地待安装包优先（R223）", () => {
  const pending = { version: "0.6.5", fileName: "pending-setup.exe", sizeBytes: 3_695_212, downloadedAt: 1 };

  it("没有任何检查结论时，只要有待安装包就展示（当前版本来自本地快照）", () => {
    const state = deriveUpdateState(
      input({
        github: { status: "idle", hasUpdate: false, version: null, currentVersion: null },
        manifest: { status: "idle", version: null, currentVersion: null, available: false },
        install: {
          kind: "installed",
          autoUpdate: true,
          stage: "readyToInstall",
          started: true,
          currentVersion: "0.6.4",
          pending,
        },
      }),
    );
    expect(state.status).toBe("readyToInstall");
    expect(state.version).toBe("0.6.5");
    expect(state.canInstall).toBe(true);
    expect(state.noticeVisible).toBe(true);
    expect(state.reason).toBe("ready");
  });

  it("GitHub 明确说没有更新：待安装包仍然展示", () => {
    const state = deriveUpdateState(
      input({
        github: { status: "done", hasUpdate: false, version: "0.6.3", currentVersion: "0.6.4" },
        install: {
          kind: "installed",
          autoUpdate: true,
          stage: "available",
          started: true,
          currentVersion: "0.6.4",
          pending,
        },
      }),
    );
    expect(state.status).toBe("readyToInstall");
    expect(state.version).toBe("0.6.5");
  });

  it("GitHub 与清单都失败（断网）：待安装包仍然展示", () => {
    for (const authority of ["github", "manifest"] as const) {
      const state = deriveUpdateState(
        input({
          authority,
          github: { status: "failed", hasUpdate: false, version: null, currentVersion: null },
          manifest: { status: "failed", version: null, currentVersion: null, available: false },
          install: {
            kind: "installed",
            autoUpdate: true,
            stage: "idle",
            started: true,
            currentVersion: "0.6.4",
            pending,
          },
        }),
      );
      expect(state.status).toBe("readyToInstall");
      expect(state.canInstall).toBe(true);
    }
  });

  it("清单给出更高版本时，本地待安装包仍然优先（不因版本不一致被隐藏）", () => {
    const state = deriveUpdateState(
      input({
        authority: "manifest",
        manifest: { status: "done", version: "0.6.6", currentVersion: "0.6.4", available: true },
        install: {
          kind: "installed",
          autoUpdate: true,
          stage: "available",
          started: true,
          currentVersion: "0.6.4",
          pending,
        },
      }),
    );
    expect(state.status).toBe("readyToInstall");
    expect(state.version).toBe("0.6.5");
    expect(state.canInstall).toBe(true);
  });

  it("待安装版本不高于当前版本：不构成可安装，也不进 readyToInstall", () => {
    for (const version of ["0.6.4", "0.6.3"]) {
      const state = deriveUpdateState(
        input({
          install: {
            kind: "installed",
            autoUpdate: true,
            stage: "readyToInstall",
            started: true,
            currentVersion: "0.6.4",
            pending: { ...pending, version },
          },
        }),
      );
      expect(state.status).not.toBe("readyToInstall");
      expect(state.canInstall).toBe(false);
    }
  });

  it("完全拿不到当前版本时不展示待安装包（不猜）", () => {
    const state = deriveUpdateState(
      input({
        github: { status: "idle", hasUpdate: false, version: null, currentVersion: null },
        manifest: { status: "idle", version: null, currentVersion: null, available: false },
        install: {
          kind: "installed",
          autoUpdate: true,
          stage: "readyToInstall",
          started: true,
          pending,
        },
      }),
    );
    expect(state.status).toBe("idle");
  });

  it("待安装包不被安装类型放行时仍展示结论，但不可安装", () => {
    const state = deriveUpdateState(
      input({
        install: {
          kind: "portable",
          autoUpdate: false,
          stage: "readyToInstall",
          started: true,
          currentVersion: "0.6.4",
          pending,
        },
      }),
    );
    expect(state.status).toBe("readyToInstall");
    expect(state.canInstall).toBe(false);
  });
});
