/**
 * 应用内更新流程的前端纯函数层（R190）。
 *
 * 为什么单独放一个模块（与 `installKind.ts` 同思路）：
 * 1. `update:state` 事件的 payload 来自 Rust，属于不可控输入：阶段枚举可能因为版本错配
 *    多出未知值，字节数可能是负数或缺失。必须有一处**只做收敛、不做猜测**的地方；
 * 2. 「已下载 / 总大小未知」是最容易被写错的地方：把 `totalBytes = null` 当成 0
 *    会显示成 0% 或直接显示完成，这里用 `progressPercent()` 明确返回 `null`，
 *    由 UI 决定退化成「已下载 X」，绝不伪造百分比；
 * 3. 纯函数便于单测，不需要 mount 组件或 mock `invoke`。
 */

import { normalizeVersionLabel } from "./version";

/** 更新阶段：与 Rust `update_backend::UpdateStage` 的 camelCase 序列化值一一对应 */
export type UpdateStage =
  | "idle"
  | "checking"
  | "available"
  | "downloading"
  | "verifying"
  | "readyToInstall"
  | "installing"
  | "completed"
  | "cancelled"
  | "failed";

/** 已下载并验签通过、等待用户确认安装的更新包（R220，与 Rust `PendingUpdate` 对应） */
export interface PendingUpdate {
  /** 待安装版本（已去 v 前缀） */
  version: string;
  /** 安装包文件名（位于数据目录 update_pending 下） */
  fileName: string;
  /** 安装包字节数 */
  sizeBytes: number;
  /** 下载完成时间（unix 毫秒） */
  downloadedAt: number;
}

/** `update_state` 命令 / `update:state` 事件的载荷 */
export interface UpdateSnapshot {
  stage: UpdateStage;
  /**
   * 当前运行版本（R223）。
   *
   * 「当前装的是哪一版」是本地事实，Rust 每次读快照都会填。前端判断待安装包
   * 是否更高时必须优先用它，**不能**只依赖 GitHub / 清单探测结果——那两者都可能失败。
   * 旧后端不返回该字段时归一化为空串（此时退回检查事实里的 currentVersion）。
   */
  currentVersion?: string;
  /** 已下载字节数 */
  receivedBytes: number;
  /** 总字节数；服务端未给 Content-Length 时为 null（**不得**当成 0 或已完成） */
  totalBytes: number | null;
  /** 目标版本（已去 v 前缀） */
  version: string | null;
  /** 失败原因（`aoe2mm:err:` 结构化串，交给 translateBackendMessage） */
  message: string | null;
  /** 已下载并验签通过、等待用户确认的更新包；不存在为 null */
  pending: PendingUpdate | null;
}

/** 一次「是否有可安装的新版本」的结论，与 Rust `UpdateCheckOutcome` 对应 */
export interface UpdateCheckOutcome {
  available: boolean;
  version: string | null;
  currentVersion: string;
  notes: string | null;
  publishedAt: string | null;
}

/** 安全兜底：任何异常都按「空闲、无任务」处理，不显示残留进度 */
export const IDLE_UPDATE_SNAPSHOT: UpdateSnapshot = {
  stage: "idle",
  currentVersion: "",
  receivedBytes: 0,
  totalBytes: null,
  version: null,
  message: null,
  pending: null,
};

const KNOWN_STAGES: readonly UpdateStage[] = [
  "idle",
  "checking",
  "available",
  "downloading",
  "verifying",
  "readyToInstall",
  "installing",
  "completed",
  "cancelled",
  "failed",
];

function isUpdateStage(value: unknown): value is UpdateStage {
  return typeof value === "string" && (KNOWN_STAGES as readonly string[]).includes(value);
}

function nonNegative(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? Math.floor(value)
    : 0;
}

function pendingUpdateOf(value: unknown): PendingUpdate | null {
  if (!value || typeof value !== "object") return null;
  const source = value as Record<string, unknown>;
  const version = normalizeVersionLabel(
    typeof source.version === "string" ? source.version : "",
  );
  const fileName = typeof source.fileName === "string" ? source.fileName.trim() : "";
  const sizeBytes = nonNegative(source.sizeBytes);
  if (!version || !fileName || sizeBytes <= 0) return null;
  return {
    version,
    fileName,
    sizeBytes,
    downloadedAt: nonNegative(source.downloadedAt),
  };
}

/**
 * 把事件 / 命令返回的快照收敛成安全结构：
 * - 非对象或缺 stage、stage 不在枚举内 → `idle`（不显示任何进度）；
 * - `receivedBytes` 非法 → 0；`totalBytes` 非法 / ≤0 → `null`（表示「未知」，不是 0）；
 * - `version` / `message` 非字符串 → `null`；
 * - `pending` 字段不完整（缺版本 / 文件名 / 大小）→ `null`（不把残缺记录当成可安装）。
 */
export function normalizeUpdateSnapshot(raw: unknown): UpdateSnapshot {
  if (!raw || typeof raw !== "object") return { ...IDLE_UPDATE_SNAPSHOT };
  const source = raw as Record<string, unknown>;
  if (!isUpdateStage(source.stage)) return { ...IDLE_UPDATE_SNAPSHOT };
  const total =
    typeof source.totalBytes === "number" && Number.isFinite(source.totalBytes) && source.totalBytes > 0
      ? Math.floor(source.totalBytes)
      : null;
  const version = typeof source.version === "string" ? source.version.trim() : "";
  const message = typeof source.message === "string" ? source.message.trim() : "";
  return {
    stage: source.stage,
    currentVersion:
      typeof source.currentVersion === "string" ? source.currentVersion.trim() : "",
    receivedBytes: nonNegative(source.receivedBytes),
    totalBytes: total,
    version: version ? version : null,
    message: message ? message : null,
    pending: pendingUpdateOf(source.pending),
  };
}

/** 是否有动作正在进行（与 Rust `UpdateStage::is_busy` 保持一致） */
export function isBusyStage(stage: UpdateStage): boolean {
  return (
    stage === "checking" ||
    stage === "downloading" ||
    stage === "verifying" ||
    stage === "installing"
  );
}

/**
 * 下载进度百分比。
 *
 * 返回 `null` 表示**无法给出可信百分比**（总大小未知，或阶段还没到下载），
 * UI 必须据此显示「已下载 X」而不是 0% —— 把未知总量当成 0 会让用户以为卡死。
 */
export function progressPercent(snapshot: UpdateSnapshot): number | null {
  if (snapshot.stage !== "downloading" && snapshot.stage !== "verifying") return null;
  const total = snapshot.totalBytes;
  if (!total || total <= 0) return null;
  const ratio = (snapshot.receivedBytes / total) * 100;
  return Math.max(0, Math.min(100, Math.round(ratio)));
}

/** 是否处于「可以开始一次新的应用内更新」的状态 */
export function canStartUpdate(stage: UpdateStage): boolean {
  return !isBusyStage(stage) && stage !== "installing";
}

/**
 * 版本号归一化与比较已抽取到 `version.ts`（R211）。
 * 这里保留同名再导出，避免既有调用方（控制器、测试）改动导入路径。
 */
export { compareVersions, isNewerVersion, normalizeVersionLabel } from "./version";

/**
 * 两个数据源是否指向**同一个版本**。
 *
 * 任一为空一律返回 `false`（宁可只给手动下载入口）：
 * 版本不一致时启动安装属于「装错包」，代价远大于少一个按钮。
 */
export function sameReleaseVersion(
  a: string | null | undefined,
  b: string | null | undefined,
): boolean {
  const left = normalizeVersionLabel(a);
  return left !== "" && left === normalizeVersionLabel(b);
}
