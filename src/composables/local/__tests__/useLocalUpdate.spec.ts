import { beforeEach, describe, expect, it, vi } from "vitest";
import { computed } from "vue";
import { flushPromises } from "@vue/test-utils";
import { createUpdateController } from "../useLocalUpdate";
import type { UpdateSnapshot } from "../../../update/updateFlow";
import type { UpdateInfo } from "../../../types";

/**
 * 应用内更新控制器定向测试（B 级）
 *
 * 覆盖 R206 定位的互锁缺陷与 R207 的双源版本闸门：
 * - installed + available 时，即使 `installStarted` 还没置位，也必须提供 appUpdateView；
 * - Portable / unknown 永远不暴露入口；
 * - 探测失败不得因为旧结论继续显示可安装；
 * - running（下载 / 验签 / 安装）时照常展示进度；
 * - 通知版本与清单版本不一致时不得启动安装。
 */
vi.mock("../../../api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../api")>();
  return {
    ...actual,
    checkUpdate: vi.fn(),
    installStatus: vi.fn(),
    onUpdateState: vi.fn(),
    openExternalUrl: vi.fn(async () => undefined),
    updateCancel: vi.fn(async () => false),
    updateCheck: vi.fn(),
    updateInstall: vi.fn(async () => "installed"),
    updateState: vi.fn(),
  };
});

vi.mock("../../../online/downloadQueue", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../online/downloadQueue")>();
  return {
    ...actual,
    downloadTasks: { value: [] },
    enqueueLocalUpdate: vi.fn(() => ({ accepted: true })),
    onTaskSettled: vi.fn(() => () => undefined),
  };
});

vi.mock("../../../modUpdates", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../modUpdates")>();
  return { ...actual, markUpdated: vi.fn() };
});

vi.mock("../../../sessionState", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../sessionState")>();
  return { ...actual, sessionPhase: { value: "online" } };
});

import {
  checkUpdate,
  installStatus,
  onUpdateState,
  updateCheck,
  updateInstall,
  updateState,
} from "../../../api";

const installStatusMock = vi.mocked(installStatus);
const updateCheckMock = vi.mocked(updateCheck);
const updateInstallMock = vi.mocked(updateInstall);
const updateStateMock = vi.mocked(updateState);
const onUpdateStateMock = vi.mocked(onUpdateState);
const checkUpdateMock = vi.mocked(checkUpdate);

/** 控制器内部接收的事件处理器：测试里手动推阶段 */
let pushState: ((snapshot: UpdateSnapshot) => void) | null = null;

function snapshot(stage: UpdateSnapshot["stage"], version: string | null = "0.6.4"): UpdateSnapshot {
  return { stage, receivedBytes: 0, totalBytes: null, version, message: null };
}

function makeController(localManifestAuthority?: boolean) {
  return createUpdateController({
    blocksRescan: computed(() => false),
    rescan: async () => undefined,
    normalizeError: (e) => String(e),
    showToast: () => undefined,
    translate: (key) => key,
    ...(localManifestAuthority === undefined ? {} : { localManifestAuthority }),
  });
}

function setNotice(controller: ReturnType<typeof makeController>, version: string) {
  controller.api.updateNotice.value = {
    version,
    currentVersion: "0.6.3",
    releaseUrl: `https://github.com/Einsteinband/AoE2-Mod-Manager/releases/tag/v${version}`,
    notes: null,
    releaseName: `v${version}`,
    publishedAt: null,
  };
}

async function bootInstalled(
  kind: "installed" | "portable" | "unknown" = "installed",
  options: { authority?: boolean; manifestVersion?: string } = {},
): Promise<ReturnType<typeof makeController>> {
  installStatusMock.mockResolvedValue({
    kind,
    reason: kind === "installed" ? "registryMatch" : "noRegistry",
    autoUpdate: kind === "installed",
  });
  updateStateMock.mockResolvedValue(snapshot("idle", null));
  updateCheckMock.mockResolvedValue({
    available: true,
    version: options.manifestVersion ?? "0.6.4",
    currentVersion: "0.6.3",
    notes: null,
    publishedAt: null,
  });
  const controller = makeController(options.authority);
  await flushPromises();
  return controller;
}

beforeEach(() => {
  pushState = null;
  vi.clearAllMocks();
  onUpdateStateMock.mockImplementation(async (handler) => {
    pushState = handler as (s: UpdateSnapshot) => void;
    return () => undefined;
  });
});

describe("应用内更新入口（R207 修复）", () => {
  it("installed + available：未启动也提供 appUpdateView，且允许点击", async () => {
    const controller = await bootInstalled("installed");
    setNotice(controller, "0.6.4");
    await controller.api.refreshInstallable();
    pushState?.(snapshot("available"));

    expect(controller.api.appUpdateView.value).not.toBeNull();
    expect(controller.api.appUpdateView.value?.stage).toBe("available");
    expect(controller.api.canStartAppUpdate.value).toBe(true);
    expect(controller.api.installStatus.value.kind).toBe("installed");
  });

  it("portable：不暴露应用内更新入口", async () => {
    const controller = await bootInstalled("portable");
    setNotice(controller, "0.6.4");
    await controller.api.refreshInstallable();
    pushState?.(snapshot("available"));

    expect(controller.api.inAppAvailable.value).toBe(false);
    expect(controller.api.appUpdateView.value).toBeNull();
    expect(controller.api.canStartAppUpdate.value).toBe(false);
  });

  it("unknown：不暴露应用内更新入口", async () => {
    const controller = await bootInstalled("unknown");
    setNotice(controller, "0.6.4");
    await controller.api.refreshInstallable();
    pushState?.(snapshot("available"));

    expect(controller.api.inAppAvailable.value).toBe(false);
    expect(controller.api.appUpdateView.value).toBeNull();
  });

  it("探测失败：清掉旧结论，不继续显示可安装", async () => {
    const controller = await bootInstalled("installed");
    setNotice(controller, "0.6.4");
    pushState?.(snapshot("available"));
    updateCheckMock.mockRejectedValueOnce(new Error("manifest 404"));
    await controller.api.refreshInstallable();
    pushState?.(snapshot("failed"));

    expect(controller.api.installableVersion.value).toBeNull();
    expect(controller.api.appUpdateView.value).toBeNull();
  });

  it("通知版本与清单版本不一致：不暴露入口、也不启动安装", async () => {
    const controller = await bootInstalled("installed");
    setNotice(controller, "0.6.5");
    await controller.api.refreshInstallable();
    pushState?.(snapshot("available"));

    expect(controller.api.appUpdateView.value).toBeNull();
    await controller.api.startAutoUpdate();
    expect(updateInstallMock).not.toHaveBeenCalled();
  });

  it("下载 / 验签运行态：即使未标记 installStarted 也展示进度", async () => {
    const controller = await bootInstalled("installed");
    pushState?.({ stage: "downloading", receivedBytes: 1024, totalBytes: 4096, version: "0.6.4", message: null });

    expect(controller.api.appUpdateView.value?.stage).toBe("downloading");
  });

  it("版本一致时启动安装；设置页显式传入目标版本同样生效", async () => {
    const controller = await bootInstalled("installed");
    await controller.api.refreshInstallable();
    pushState?.(snapshot("available"));
    await controller.api.startAutoUpdate("0.6.4");
    expect(updateInstallMock).toHaveBeenCalledTimes(1);
  });

  it("Portable 下 startAutoUpdate 直接拒绝（Rust 侧闸门之外的前端闸门）", async () => {
    const controller = await bootInstalled("portable");
    await controller.api.refreshInstallable();
    pushState?.(snapshot("available"));
    await controller.api.startAutoUpdate("0.6.4");
    expect(updateInstallMock).not.toHaveBeenCalled();
  });

  it("matchesInstallable 对 v 前缀与大小写不敏感", async () => {
    const controller = await bootInstalled("installed");
    await controller.api.refreshInstallable();
    expect(controller.api.matchesInstallable("v0.6.4")).toBe(true);
    expect(controller.api.matchesInstallable("0.6.5")).toBe(false);
    expect(controller.api.matchesInstallable(null)).toBe(false);
  });
});

describe("启动检查与通知", () => {  it("检查到新版本时写入通知，且不自动打开浏览器", async () => {
    const controller = await bootInstalled("installed");
    checkUpdateMock.mockResolvedValue({
      currentVersion: "0.6.3",
      latestVersion: "0.6.4",
      hasUpdate: true,
      releaseUrl: "https://github.com/Einsteinband/AoE2-Mod-Manager/releases/tag/v0.6.4",
      releaseName: "v0.6.4",
      publishedAt: "2026-12-11T00:00:00Z",
      notes: null,
    });
    await controller.api.runStartupUpdateCheck();

    expect(controller.api.updateNotice.value?.version).toBe("0.6.4");
    expect(updateInstallMock).not.toHaveBeenCalled();
  });
});

/**
 * R209：测试构建的「本地清单版本权威」模式。
 *
 * 与上面 R207 用例的区别只有一处：是否存在 GitHub 通知（`updateNotice`）。
 * 正式构建必须有通知且版本一致；测试构建只要清单给出结论就放行。
 * 安装类型闸门、失败清空结论等安全行为在两种模式下必须完全一致。
 */
describe("测试构建：本地清单权威模式（R209）", () => {
  it("测试构建：无 GitHub 通知时，清单确认的版本也会暴露应用内更新入口", async () => {
    const controller = await bootInstalled("installed", {
      authority: true,
      manifestVersion: "0.6.5",
    });
    await controller.api.refreshInstallable();
    pushState?.(snapshot("available", "0.6.5"));

    expect(controller.api.manifestAuthority).toBe(true);
    // R210：测试构建的通知由清单派生，版本号必须是清单里的 0.6.5
    expect(controller.api.updateNotice.value?.version).toBe("0.6.5");
    expect(controller.api.installableVersion.value).toBe("0.6.5");
    expect(controller.api.appUpdateView.value?.stage).toBe("available");
    expect(controller.api.canStartAppUpdate.value).toBe(true);
  });

  it("测试构建：无通知也能启动安装（目标版本来自清单）", async () => {
    const controller = await bootInstalled("installed", {
      authority: true,
      manifestVersion: "0.6.5",
    });
    await controller.api.refreshInstallable();
    pushState?.(snapshot("available", "0.6.5"));

    await controller.api.startAutoUpdate("0.6.5");
    expect(updateInstallMock).toHaveBeenCalledTimes(1);
  });

  it("测试构建：清单没有结论时不得暴露入口、也不得启动", async () => {
    const controller = await bootInstalled("installed", {
      authority: true,
      manifestVersion: "0.6.5",
    });
    pushState?.(snapshot("available", "0.6.5"));
    updateCheckMock.mockRejectedValueOnce(new Error("manifest 404"));
    await controller.api.refreshInstallable();
    pushState?.(snapshot("failed", "0.6.5"));

    expect(controller.api.installableVersion.value).toBeNull();
    expect(controller.api.appUpdateView.value).toBeNull();
    await controller.api.startAutoUpdate("0.6.5");
    expect(updateInstallMock).not.toHaveBeenCalled();
  });

  it("测试构建：Portable 依然不暴露入口（安装类型闸门不受标记影响）", async () => {
    const controller = await bootInstalled("portable", {
      authority: true,
      manifestVersion: "0.6.5",
    });
    await controller.api.refreshInstallable();
    pushState?.(snapshot("available", "0.6.5"));

    expect(controller.api.appUpdateView.value).toBeNull();
    expect(controller.api.canStartAppUpdate.value).toBe(false);
    await controller.api.startAutoUpdate("0.6.5");
    expect(updateInstallMock).not.toHaveBeenCalled();
  });

  it("正式构建：同样的「无通知 + 清单有版本」不会暴露入口（行为边界对照）", async () => {
    const controller = await bootInstalled("installed", {
      authority: false,
      manifestVersion: "0.6.5",
    });
    await controller.api.refreshInstallable();
    pushState?.(snapshot("available", "0.6.5"));

    expect(controller.api.manifestAuthority).toBe(false);
    // 没有 GitHub 通知，面板 / 设置页都拿不到 appUpdateView，入口不可达
    expect(controller.api.appUpdateView.value).toBeNull();
    expect(controller.api.noticeMatchesInstallable.value).toBe(false);
    // 正式构建的双源闸门仍然生效：目标版本与清单不一致一律拒绝
    await controller.api.startAutoUpdate("0.6.4");
    expect(updateInstallMock).not.toHaveBeenCalled();
  });
});

/**
 * R210：通知面板的「有更新」区块改为识别 updater 清单版本（仅测试构建）。
 *
 * 面板本身只是把 `updateNotice` 透传给 UpdateNoticePanel，
 * 所以这里的断言就是面板真实可见内容的前提：版本号、当前版本、日志、入口状态。
 */
describe("通知面板识别清单版本（R210）", () => {
  async function bootTestChannel(manifest: {
    available: boolean;
    version: string | null;
    currentVersion?: string;
    notes?: string | null;
    publishedAt?: string | null;
  }) {
    const controller = await bootInstalled("installed", { authority: true });
    updateCheckMock.mockResolvedValue({
      available: manifest.available,
      version: manifest.version,
      currentVersion: manifest.currentVersion ?? "0.6.3",
      notes: manifest.notes ?? null,
      publishedAt: manifest.publishedAt ?? null,
    });
    await controller.api.refreshInstallable();
    return controller;
  }

  it("清单版本高于当前版本：通知版本、当前版本、日志全部来自清单", async () => {
    const controller = await bootTestChannel({
      available: true,
      version: "0.6.5",
      notes: "## v0.6.5 - 本地测试通道\n\n- 验证更新链路。\n",
      publishedAt: "2026-12-11T12:34:03Z",
    });
    pushState?.(snapshot("available", "0.6.5"));

    const notice = controller.api.updateNotice.value;
    expect(notice).not.toBeNull();
    expect(notice?.version).toBe("0.6.5");
    expect(notice?.currentVersion).toBe("0.6.3");
    expect(notice?.notes).toContain("本地测试通道");
    expect(notice?.releaseName).toBe("v0.6.5");
    expect(notice?.publishedAt).toBe("2026-12-11T12:34:03Z");
    expect(notice?.releaseUrl).toMatch(/^https:\/\/github\.com\//);
    expect(controller.api.appUpdateView.value?.stage).toBe("available");
  });

  it("点击应用内更新时把清单版本传入控制器并可启动", async () => {
    const controller = await bootTestChannel({ available: true, version: "0.6.5" });
    pushState?.(snapshot("available", "0.6.5"));

    await controller.api.startAutoUpdate(controller.api.updateNotice.value?.version);
    expect(updateInstallMock).toHaveBeenCalledTimes(1);
  });

  it("清单说没有更新（available=false）时没有通知、没有入口", async () => {
    const controller = await bootTestChannel({ available: false, version: null });

    expect(controller.api.updateNotice.value).toBeNull();
    expect(controller.api.appUpdateView.value).toBeNull();
  });

  it("清单版本等于当前版本：即使 Rust 误报 available 也不展示", async () => {
    const controller = await bootTestChannel({
      available: true,
      version: "0.6.3",
      currentVersion: "0.6.3",
    });

    expect(controller.api.updateNotice.value).toBeNull();
    expect(controller.api.appUpdateView.value).toBeNull();
  });

  it("清单版本低于当前版本：同样不展示", async () => {
    const controller = await bootTestChannel({
      available: true,
      version: "0.6.2",
      currentVersion: "0.6.3",
    });

    expect(controller.api.updateNotice.value).toBeNull();
  });

  it("Portable 不请求清单，也不会产出通知", async () => {
    const controller = await bootInstalled("portable", { authority: true });
    updateCheckMock.mockClear();
    await controller.api.refreshInstallable();

    expect(updateCheckMock).not.toHaveBeenCalled();
    expect(controller.api.updateNotice.value).toBeNull();
    expect(controller.api.appUpdateView.value).toBeNull();
  });

  it("下载 / 验签 / 安装运行态照常展示进度", async () => {
    const controller = await bootTestChannel({ available: true, version: "0.6.5" });
    pushState?.(snapshot("available", "0.6.5"));
    pushState?.({
      stage: "downloading",
      receivedBytes: 2048,
      totalBytes: 4096,
      version: "0.6.5",
      message: null,
    });

    expect(controller.api.appUpdateView.value?.stage).toBe("downloading");
    expect(controller.api.canStartAppUpdate.value).toBe(false);
  });

  it("失败后保留失败态与重试入口（不清空可安装版本）", async () => {
    const controller = await bootTestChannel({ available: true, version: "0.6.5" });
    pushState?.(snapshot("available", "0.6.5"));
    await controller.api.startAutoUpdate("0.6.5");
    pushState?.({
      stage: "failed",
      receivedBytes: 0,
      totalBytes: null,
      version: "0.6.5",
      message: "aoe2mm:err:update.verifyFailed",
    });

    expect(controller.api.appUpdateView.value?.stage).toBe("failed");
    expect(controller.api.installableVersion.value).toBe("0.6.5");
    expect(controller.api.canStartAppUpdate.value).toBe(true);
  });

  it("用户关闭通知后，同一次会话内刷新清单不会把通知弹回来", async () => {
    const controller = await bootTestChannel({ available: true, version: "0.6.5" });
    expect(controller.api.updateNotice.value).not.toBeNull();

    controller.api.dismissUpdateNotice();
    expect(controller.api.updateNotice.value).toBeNull();

    await controller.api.refreshInstallable();
    expect(controller.api.updateNotice.value).toBeNull();
    // 关闭的只是通知卡片，可安装状态仍然保留（设置页入口不受影响）
    expect(controller.api.installableVersion.value).toBe("0.6.5");
  });

  it("正式构建：清单更高也不产出通知", async () => {
    const controller = await bootInstalled("installed", { authority: false });
    updateCheckMock.mockResolvedValueOnce({
      available: true,
      version: "0.6.5",
      currentVersion: "0.6.3",
      notes: null,
      publishedAt: null,
    });
    await controller.api.refreshInstallable();

    expect(controller.api.updateNotice.value).toBeNull();
  });
});

/**
 * R212：统一状态层（控制器层）
 *
 * 关注的是「两个来源的事实如何汇总成一个结论」，以及并发 / 重复请求 / 关闭通知
 * 这些容易出错的真实路径 —— 不是再测一遍纯函数。
 */
describe("统一更新状态（R212）", () => {
  const RELEASE = {
    currentVersion: "0.6.3",
    latestVersion: "0.6.4",
    hasUpdate: true,
    releaseUrl: "https://github.com/Einsteinband/AoE2-Mod-Manager/releases/tag/v0.6.4",
    releaseName: "v0.6.4",
    publishedAt: "2026-12-11T00:00:00Z",
    notes: null,
  };

  it("正式构建：GitHub 与清单一致 → available，通知与设置页结论同源同版本", async () => {
    const controller = await bootInstalled("installed");
    checkUpdateMock.mockResolvedValue({ ...RELEASE });
    await controller.api.checkUpdateNow();
    await controller.api.refreshInstallable();

    const state = controller.api.updateState.value;
    expect(state.status).toBe("available");
    expect(state.canInstall).toBe(true);
    expect(controller.api.updateNotice.value?.version).toBe("0.6.4");
    expect(controller.api.updateConclusion.value?.version).toBe("0.6.4");
    expect(controller.api.updateNotice.value?.version).toBe(
      controller.api.updateConclusion.value?.version,
    );
  });

  it("正式构建：GitHub 检查失败是 failed，不是「已是最新」", async () => {
    const controller = await bootInstalled("installed");
    checkUpdateMock.mockRejectedValue(new Error("403 rate limited"));
    await expect(controller.api.checkUpdateNow()).rejects.toThrow();

    expect(controller.api.updateState.value.status).toBe("failed");
    expect(controller.api.updateState.value.reason).toBe("github-failed");
    expect(controller.api.updateNotice.value).toBeNull();
  });

  it("正式构建：清单探测失败只关掉安装入口，GitHub 结论保留（错误隔离）", async () => {
    const controller = await bootInstalled("installed");
    checkUpdateMock.mockResolvedValue({ ...RELEASE });
    await controller.api.checkUpdateNow();
    updateCheckMock.mockRejectedValueOnce(new Error("manifest 404"));
    await controller.api.refreshInstallable();

    const state = controller.api.updateState.value;
    expect(state.status).toBe("available");
    expect(state.version).toBe("0.6.4");
    expect(state.canInstall).toBe(false);
    expect(state.reason).toBe("manifest-failed");
    // 结论仍可展示：面板不会因为清单挂了就消失
    expect(controller.api.updateNotice.value?.version).toBe("0.6.4");
  });

  it("测试构建：清单版本低于当前安装版本 → failed，不降级也不给入口", async () => {
    const controller = await bootInstalled("installed", { authority: true });
    updateCheckMock.mockResolvedValueOnce({
      available: true,
      version: "0.6.2",
      currentVersion: "0.6.3",
      notes: null,
      publishedAt: null,
    });
    await controller.api.refreshInstallable();

    const state = controller.api.updateState.value;
    expect(state.status).toBe("failed");
    expect(state.reason).toBe("manifest-downgrade");
    expect(state.canInstall).toBe(false);
    expect(controller.api.updateNotice.value).toBeNull();
  });

  it("并发调用 refreshInstallable 只打一次清单（单飞）", async () => {
    const controller = await bootInstalled("installed", { authority: true });
    updateCheckMock.mockClear();
    await Promise.all([controller.api.refreshInstallable(), controller.api.refreshInstallable()]);
    expect(updateCheckMock).toHaveBeenCalledTimes(1);
  });

  it("安装中触发检查：保留进度，不被 checking 覆盖", async () => {
    const controller = await bootInstalled("installed", { authority: true, manifestVersion: "0.6.5" });
    await controller.api.refreshInstallable();
    pushState?.({ stage: "downloading", receivedBytes: 10, totalBytes: 100, version: "0.6.5", message: null });

    await controller.api.refreshInstallable();

    expect(controller.api.updateState.value.status).toBe("installing");
    expect(controller.api.appUpdateView.value?.stage).toBe("downloading");
  });

  it("连续点击应用内更新只会启动一次安装", async () => {
    const controller = await bootInstalled("installed", { authority: true, manifestVersion: "0.6.5" });
    await controller.api.refreshInstallable();
    pushState?.(snapshot("available", "0.6.5"));

    let release: (v: "installed" | "cancelled") => void = () => undefined;
    updateInstallMock.mockImplementationOnce(
      () => new Promise<"installed" | "cancelled">((resolve) => {
        release = resolve;
      }),
    );
    const first = controller.api.startAutoUpdate("0.6.5");
    const second = controller.api.startAutoUpdate("0.6.5");
    expect(updateInstallMock).toHaveBeenCalledTimes(1);
    release("installed");
    await Promise.all([first, second]);
  });

  it("关闭通知：面板不再展示，但设置页入口与真实更新结论保留", async () => {
    const controller = await bootInstalled("installed", { authority: true, manifestVersion: "0.6.5" });
    await controller.api.refreshInstallable();
    expect(controller.api.updateNotice.value?.version).toBe("0.6.5");

    controller.api.dismissUpdateNotice();

    expect(controller.api.updateNotice.value).toBeNull();
    expect(controller.api.updateConclusion.value?.version).toBe("0.6.5");
    expect(controller.api.updateState.value.canInstall).toBe(true);
  });

  it("旧请求晚返回不覆盖新请求（GitHub 序号保护）", async () => {
    const controller = await bootInstalled("installed");
    let releaseFirst: (v: UpdateInfo) => void = () => undefined;
    checkUpdateMock.mockImplementationOnce(
      () => new Promise<UpdateInfo>((resolve) => {
        releaseFirst = resolve;
      }),
    );
    const slow = controller.api.checkUpdateNow();

    checkUpdateMock.mockResolvedValueOnce({ ...RELEASE, latestVersion: "0.6.5" });
    await controller.api.checkUpdateNow();

    releaseFirst({ ...RELEASE, latestVersion: "0.6.4" });
    await slow;

    expect(controller.api.githubInfo.value?.latestVersion).toBe("0.6.5");
    expect(controller.api.updateState.value.version).toBe("0.6.5");
  });
});

