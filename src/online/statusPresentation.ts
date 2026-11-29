/**
 * 账号态 + 连接态的展示映射（纯函数，无副作用）。
 *
 * 背景：底栏曾把「未登录」和「网络不通」拼成一句话，用户无法区分是账号失效
 * 还是链路失败。这里把两个正交维度拆开：
 * - 账号态来自 SessionAuthState（服务端认证探针）；
 * - 连接态来自 NetworkDiagnosis（官网 / API 探针）。
 *
 * `unauthenticated` 是 401 认证结论，不是网络故障；不得映射成“网络不通”。
 */
import type { SessionAuthState, LoginFlowState } from "../session/types";
import type { DiagnosisVerdict } from "./networkDiagnosis";
import type { ProbeErrorKind } from "./types";

export type ConnectionState = "normal" | "timeout" | "failed" | "server";

export interface AccountStatusDescriptor {
  key: string;
  accountKey?: string;
  connectionKey?: string;
}

/** 诊断结论 → 连接态；unknown / 无诊断返回 null（不拿旧结果冒充事实）。 */
export function connectionStateOf(
  verdict: DiagnosisVerdict | "unknown",
  primaryError: ProbeErrorKind,
): ConnectionState | null {
  switch (verdict) {
    case "healthy":
    case "systemProxyDetected":
    case "unauthenticated":
      return "normal";
    case "officialServerError":
      return "server";
    case "websiteUnreachable":
    case "apiUnreachable":
    case "pathMismatch":
    case "networkUnavailable":
    case "proxySuspected":
    case "proxyFailed":
      return primaryError === "timeout" ? "timeout" : "failed";
    default:
      return null;
  }
}

/** 连接态 → i18n key（只描述探针结果，不推断整台电脑断网）。 */
export function connectionLabelKey(state: ConnectionState | null): string | null {
  switch (state) {
    case "normal":
      return "statusbar.connectionNormal";
    case "timeout":
      return "statusbar.connectionTimeout";
    case "failed":
      return "statusbar.connectionFailed";
    case "server":
      return "statusbar.connectionServerError";
    default:
      return null;
  }
}

/**
 * 底栏账号主文案：
 * - 流程在 checking → 明确“认证确认中”，不提前说未登录；
 * - 等待 Microsoft 登录 → 只描述账号等待态，并保留连接诊断；
 * - 已认证 + 连接正常 → “已登录 · 连接正常”；
 * - 未登录 + 连接正常 → “未登录 · 连接正常”；
 * - 连接失败 → “未登录 · 连接检测失败 / 连接超时”，绝不写“网络不通”；
 * - 401（unauthenticated）只说明登录失效，连接仍按 normal 展示。
 */
export function resolveAccountStatus(input: {
  auth: SessionAuthState;
  phase: "offline" | "checking" | "online";
  flow: LoginFlowState;
  hasDiagnosis: boolean;
  verdict: DiagnosisVerdict;
  primaryError: ProbeErrorKind;
}): AccountStatusDescriptor {
  const connection = input.hasDiagnosis
    ? connectionStateOf(input.verdict, input.primaryError)
    : null;
  const connectionKey = connectionLabelKey(connection);

  if (input.phase === "checking") {
    if (input.flow === "openingWindow") return { key: "statusbar.loginOpening" };
    if (input.flow === "waitingBrowser") {
      // 账号状态位只描述账号；等待登录是账号态，不再复用中间的操作指令。
      // 同时保留已有连接诊断，避免等待期间把“连接正常/超时”覆盖掉。
      return connectionKey
        ? {
            key: "statusbar.accountConnection",
            accountKey: "statusbar.accountWaitingLogin",
            connectionKey,
          }
        : { key: "statusbar.accountWaitingLogin" };
    }
    return { key: "statusbar.accountChecking" };
  }

  if (input.auth === "authenticated") {
    return connectionKey
      ? {
          key: "statusbar.accountConnection",
          accountKey: "statusbar.accountOnline",
          connectionKey,
        }
      : { key: "statusbar.accountOnline" };
  }

  // 没有诊断回包时，用身份态自身携带的粗分类兜底；仍不写“网络不通”。
  const fallbackConnectionKey =
    connectionKey ??
    (input.auth === "networkUnreachable"
      ? "statusbar.connectionFailed"
      : input.auth === "serverError"
        ? "statusbar.connectionServerError"
        : null);
  if (fallbackConnectionKey) {
    return {
      key: "statusbar.accountConnection",
      accountKey: "statusbar.accountNotLoggedIn",
      connectionKey: fallbackConnectionKey,
    };
  }
  return { key: "statusbar.offlineNotLoggedIn" };
}
