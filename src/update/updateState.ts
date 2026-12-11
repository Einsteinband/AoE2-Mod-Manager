/**
 * 更新状态的统一判定层（R212）。
 *
 * 职责边界：
 * - 数据源（GitHub Release / updater 清单）只提供事实与「检查是否失败」；
 * - 本模块只做判断：谁是权威、版本关系如何、结论是否可信、是否允许安装、通知是否展示；
 * - UI（通知面板 / 设置 → 关于）只读结论，不再自己比较版本或判断权威来源。
 *
 * 三种失败必须分开，绝不互相冒充：
 * - GitHub 检查失败 ≠ 已是最新（前者是 `failed`）；
 * - 清单探测失败 ≠ 已是最新，也绝不能伪造 `upToDate`；
 * - 检查状态 ≠ 安装状态（安装进度由 Rust 事件驱动，独立于检查）。
 *
 * 版本关系一律复用 `version.ts` / `updateFlow.ts`：`null` 不等于 `0`，
 * 无法解析的版本既不算更新，也不算最新，更不允许降级。
 */
import type { InstallKind } from "../types";
import { sameReleaseVersion, type PendingUpdate, type UpdateStage } from "./updateFlow";
import { compareVersions } from "./version";

/** 统一状态：检查、结论与安装三类信息合并后的单一视图 */
export type UpdateStatus =
  | "idle"
  | "checking"
  | "available"
  | "upToDate"
  | "failed"
  | "installing"
  | "installFailed"
  | "readyToInstall";

/** 结论来源：正式构建来自 GitHub，测试构建来自 updater 清单 */
export type UpdateAuthority = "github" | "manifest";

/** 判定原因：给测试与诊断用，UI 不直接展示 */
export type UpdateReason =
  | "idle"
  | "checking"
  | "ok"
  | "no-update"
  | "manifest-missing"
  | "manifest-unparseable"
  | "manifest-downgrade"
  | "manifest-mismatch"
  | "github-failed"
  | "manifest-failed"
  | "not-installed"
  | "installing"
  | "install-failed"
  | "ready"
  | "dismissed";

/** GitHub 侧事实（`check_update` 的结论，缺失即 unknown） */
export interface GithubFacts {
  status: "idle" | "checking" | "done" | "failed";
  hasUpdate: boolean;
  /** 服务器最新版本（可能带 v 前缀，比较时归一化） */
  version: string | null;
  /** 当前运行版本 */
  currentVersion: string | null;
}

/** updater 清单侧事实（`update_check` 的结论，缺失即 unknown） */
export interface ManifestFacts {
  status: "idle" | "checking" | "done" | "failed";
  /** 清单声明可安装的版本 */
  version: string | null;
  /** Rust 侧报告的当前安装版本（运行时 PackageInfo） */
  currentVersion: string | null;
  /** 后端是否认为有更新（仅作参考，最终由版本比较决定） */
  available: boolean;
}

/** 安装侧事实：由 Rust 事件推送，与检查结论互不覆盖 */
export interface InstallFacts {
  kind: InstallKind;
  autoUpdate: boolean;
  stage: UpdateStage;
  /** 用户已经启动过本次安装（失败态只在此后展示） */
  started: boolean;
  /**
   * 当前运行版本（R223，来自 `update_state` 快照）。
   *
   * 「当前装的是哪一版」是本地事实：检查失败 / 没网 / 还没检查时也必须能拿到，
   * 否则本地已验签的待安装包会被判定为「不知道当前版本」而不展示。
   */
  currentVersion?: string | null;
  /** 已下载并验签通过、等待用户确认的更新包（R220）；没有 / 未提供都视为 null */
  pending?: PendingUpdate | null;
}

export interface DeriveUpdateStateInput {
  authority: UpdateAuthority;
  github: GithubFacts;
  manifest: ManifestFacts;
  install: InstallFacts;
  /** 用户本次会话内关闭过的通知版本：只影响展示，不影响真实更新状态 */
  dismissedVersion: string | null;
}

export interface DerivedUpdateState {
  status: UpdateStatus;
  /** 有效结论的来源；没有可信结论时为 null */
  source: UpdateAuthority | null;
  /** 有更新时的目标版本；没有可信结论时为 null */
  version: string | null;
  /** 当前版本（用于文案与版本比较） */
  currentVersion: string;
  /** 是否允许启动应用内安装（安装类型 + 版本一致 + 当前没有别的动作在跑） */
  canInstall: boolean;
  /** 通知面板是否展示（关闭通知只影响这里） */
  noticeVisible: boolean;
  reason: UpdateReason;
}

/** 安装是否正在跑：这三个阶段由 Rust 推送，UI 只展示 */
export function isInstallingStage(stage: UpdateStage): boolean {
  return stage === "downloading" || stage === "verifying" || stage === "installing";
}

/** 是否处于「不能开始新的安装」的阶段（含安装器已启动/完成） */
export function isInstallBusy(stage: UpdateStage): boolean {
  return isInstallingStage(stage) || stage === "readyToInstall" || stage === "completed";
}

function normalizeVersion(value: string | null | undefined): string {
  return (value ?? "").trim();
}

/**
 * 计算统一更新状态。
 *
 * 权威规则：
 * - `authority = "github"`（正式构建）：GitHub 负责「有没有新版本」，清单负责「能不能装」；
 *   两边版本必须通过 `sameReleaseVersion()` 一致，才允许展示安装入口。
 * - `authority = "manifest"`（显式测试构建标记）：清单是版本判断的唯一权威，
 *   GitHub 无更新不阻止展示；清单版本必须**严格高于**当前版本才算更新，
 *   等于 → `upToDate`，低于 → `failed`（清单不可信，绝不降级、绝不当作最新）。
 *
 * 错误隔离：
 * - 正式构建下清单失败只关掉「能不能装」，GitHub 已确认的结论与文案保留；
 * - 测试构建下 GitHub 失败完全不影响清单结论（清单才是权威）。
 */
export function deriveUpdateState(input: DeriveUpdateStateInput): DerivedUpdateState {
  const { github, manifest, install, dismissedVersion } = input;
  const installing = isInstallingStage(install.stage);
  const installFailed = install.started && install.stage === "failed";
  // R223：当前版本优先取本地快照（Rust 每次读状态都填，最直接也最不容易缺席）；
  // 旧后端不返回该字段时，才退回检查事实里的 currentVersion。
  const currentVersion =
    normalizeVersion(install.currentVersion) ||
    normalizeVersion(manifest.currentVersion) ||
    normalizeVersion(github.currentVersion) ||
    "";

  const base = {
    currentVersion,
    canInstall: false,
    noticeVisible: false,
  } as const;

  // 安装阶段优先：检查状态不得覆盖正在进行的安装，也不得因为检查而丢失进度
  if (installing) {
    const conclusion = resolveConclusion(input);
    return {
      ...base,
      status: "installing",
      source: conclusion.source,
      version: conclusion.version,
      canInstall: false,
      noticeVisible: conclusion.version !== null && conclusion.version !== dismissedVersion,
      reason: "installing",
    };
  }

  const conclusion = resolveConclusion(input);

  if (installFailed) {
    // 安装失败是独立状态：保留结论以便重试，但绝不再报告「正在安装」
    return {
      ...base,
      status: "installFailed",
      source: conclusion.source,
      version: conclusion.version,
      canInstall: conclusion.canInstall,
      noticeVisible: conclusion.version !== null && conclusion.version !== dismissedVersion,
      reason: "install-failed",
    };
  }

  // R220：已下载 + 验签通过 = 等待用户确认安装。
  // 这个分支必须**压过**检查结论：普通检查请求不得把 readyToInstall 覆盖成 available/upToDate，
  // 否则面板上的「立即安装」会在用户点「检查更新」后凭空消失。
  const pending = readyPending(input, currentVersion);
  if (pending) {
    const installed = install.kind === "installed" && install.autoUpdate === true;
    const dismissed = pending.version === dismissedVersion;
    return {
      ...base,
      status: "readyToInstall",
      source: conclusion.source,
      version: pending.version,
      canInstall: installed,
      // 关掉通知面板只影响展示：待安装包与结论都保留，「关于」页仍可安装
      noticeVisible: !dismissed,
      reason: dismissed ? "dismissed" : "ready",
    };
  }

  return {
    ...base,
    status: conclusion.status,
    source: conclusion.source,
    version: conclusion.version,
    canInstall: conclusion.canInstall,
    noticeVisible: conclusion.version !== null && conclusion.version !== dismissedVersion,
    reason: conclusion.version !== null && conclusion.version === dismissedVersion
      ? "dismissed"
      : conclusion.reason,
  };
}

/**
 * 待安装包是否构成「可以安装」的结论。
 *
 * R223：待安装包是**独立权威**，不再要求与在线检查结论的版本一致。
 * 理由（用户实际遇到的场景）：包已经在本地验签通过，而清单随后可能指向更新的版本、
 * 或干脆探测失败 / GitHub 说没有更新；用「检查结论版本必须相同」去否决本地包，
 * 会让用户既装不了已有的包、也下载不了新的（下载入口被待安装状态挡着），
 * 形成死局。这里只保留两条真正与安全相关的限制：
 * 1. 待安装版本必须**高于**当前版本（等于 = 已经装好了；低于 = 陈旧记录，绝不降级）；
 * 2. 只信任结构完整的 pending（缺字段已在 `normalizeUpdateSnapshot` 归零）。
 */
function readyPending(
  input: DeriveUpdateStateInput,
  currentVersion: string,
): PendingUpdate | null {
  const pending = input.install.pending;
  if (!pending || !pending.version) return null;
  if (!currentVersion) return null;
  const order = compareVersions(pending.version, currentVersion);
  return order !== null && order > 0 ? pending : null;
}

interface ResolvedConclusion {
  status: Exclude<UpdateStatus, "installing" | "installFailed">;
  source: UpdateAuthority | null;
  version: string | null;
  canInstall: boolean;
  reason: UpdateReason;
}

/** 依据权威来源得出「有没有更新」的结论（不含安装阶段） */
function resolveConclusion(input: DeriveUpdateStateInput): ResolvedConclusion {
  const { authority, github, manifest, install } = input;
  const installed = install.kind === "installed" && install.autoUpdate === true;

  if (authority === "manifest") return resolveManifestConclusion(manifest, installed);

  // 正式构建：GitHub 是「有没有更新」的唯一来源
  switch (github.status) {
    case "failed":
      return { status: "failed", source: null, version: null, canInstall: false, reason: "github-failed" };
    case "checking":
      return { status: "checking", source: null, version: null, canInstall: false, reason: "checking" };
    case "idle":
      return { status: "idle", source: null, version: null, canInstall: false, reason: "idle" };
    default:
      break;
  }

  if (!github.hasUpdate) {
    return { status: "upToDate", source: null, version: null, canInstall: false, reason: "no-update" };
  }

  const version = normalizeVersion(github.version);
  if (!version) {
    // 声称有更新却给不出可解析版本：不可信，按失败处理（绝不当成最新）
    return { status: "failed", source: null, version: null, canInstall: false, reason: "github-failed" };
  }

  // 清单失败只关掉「能不能装」，GitHub 结论照常展示（错误隔离）
  if (manifest.status === "failed") {
    return { status: "available", source: "github", version, canInstall: false, reason: "manifest-failed" };
  }
  if (manifest.status !== "done" || !manifest.version) {
    return { status: "available", source: "github", version, canInstall: false, reason: "manifest-missing" };
  }
  if (!sameReleaseVersion(version, manifest.version)) {
    // 双源版本不一致：展示 GitHub 结论，但绝不放行安装（装错包比不装严重）
    return { status: "available", source: "github", version, canInstall: false, reason: "manifest-mismatch" };
  }
  return {
    status: "available",
    source: "github",
    version,
    canInstall: installed,
    reason: installed ? "ok" : "not-installed",
  };
}

/** 测试构建：清单权威 */
function resolveManifestConclusion(
  manifest: ManifestFacts,
  installed: boolean,
): ResolvedConclusion {
  if (manifest.status === "failed") {
    // 探测失败绝不能伪造「已是最新」
    return { status: "failed", source: null, version: null, canInstall: false, reason: "manifest-failed" };
  }
  if (manifest.status === "checking") {
    return { status: "checking", source: null, version: null, canInstall: false, reason: "checking" };
  }
  if (manifest.status !== "done") {
    return { status: "idle", source: null, version: null, canInstall: false, reason: "idle" };
  }

  const version = normalizeVersion(manifest.version);
  if (!manifest.available) {
    // 后端明确说「没有可安装版本」：这是可信的「已是最新」，不是失败
    return { status: "upToDate", source: null, version: null, canInstall: false, reason: "no-update" };
  }
  if (!version) {
    // 声称有版本却给不出可解析版本：不可信（绝不当成最新，也不提供入口）
    return { status: "failed", source: null, version: null, canInstall: false, reason: "manifest-missing" };
  }

  const order = compareVersions(version, manifest.currentVersion ?? "");
  if (order === null) {
    return { status: "failed", source: null, version: null, canInstall: false, reason: "manifest-unparseable" };
  }
  if (order === 0) {
    return { status: "upToDate", source: null, version: null, canInstall: false, reason: "no-update" };
  }
  if (order < 0) {
    // 清单版本低于当前安装版本：不降级、不展示、也不当作最新（清单不可信）
    return { status: "failed", source: null, version: null, canInstall: false, reason: "manifest-downgrade" };
  }

  return {
    status: "available",
    source: "manifest",
    version,
    canInstall: installed,
    reason: installed ? "ok" : "not-installed",
  };
}
