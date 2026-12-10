/**
 * 安装类型的纯前端判定层（R189）。
 *
 * 为什么单独放一个模块：
 * 1. `install_status` 的返回值来自注册表，是不可控输入（未来也可能因为契约变更多出未知枚举值），
 *    必须有一处**只做收敛、不做猜测**的地方，把脏数据压成三种安全结论；
 * 2. `autoUpdate` 只由 `kind` 推导，**不采信后端下发的布尔值**——
 *    这样即便后端字段写错，也不可能把 Portable 放行成自动更新；
 * 3. 纯函数便于单元测试，不需要 mount 组件或 mock `invoke`。
 */
import type { InstallKind, InstallStatus } from "../types";

/** 安全兜底值：任何异常都按「无法判定」处理，等价于 Portable 的手动更新策略 */
export const UNKNOWN_INSTALL_STATUS: InstallStatus = {
  kind: "unknown",
  reason: "unavailable",
  autoUpdate: false,
};

const KNOWN_KINDS: readonly InstallKind[] = ["installed", "portable", "unknown"];

function isInstallKind(value: unknown): value is InstallKind {
  return typeof value === "string" && (KNOWN_KINDS as readonly string[]).includes(value);
}

/**
 * 把后端返回值收敛成 `InstallStatus`：
 * - 非对象 / 缺 kind / kind 不在枚举内 → `unknown`；
 * - `reason` 非字符串 → 空串（仅诊断用）；
 * - `autoUpdate` 一律由 kind 重新推导，忽略后端下发的值。
 */
export function normalizeInstallStatus(raw: unknown): InstallStatus {
  if (!raw || typeof raw !== "object") return { ...UNKNOWN_INSTALL_STATUS };
  const source = raw as Record<string, unknown>;
  if (!isInstallKind(source.kind)) return { ...UNKNOWN_INSTALL_STATUS };
  const reason = typeof source.reason === "string" ? source.reason : "";
  return {
    kind: source.kind,
    reason,
    autoUpdate: source.kind === "installed",
  };
}

/** 是否允许应用内自动更新（Portable / unknown 一律 false） */
export function canAutoUpdate(status: InstallStatus): boolean {
  return status.kind === "installed" && status.autoUpdate === true;
}

/** 安装类型是否明确（unknown 视作「与 Portable 同等保守」） */
export function isInstallKindKnown(status: InstallStatus): boolean {
  return status.kind === "installed" || status.kind === "portable";
}
