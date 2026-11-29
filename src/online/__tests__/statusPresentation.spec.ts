import { describe, expect, it } from "vitest";
import { resolveAccountStatus, connectionStateOf } from "../statusPresentation";

describe("statusbar 账号 / 连接文案映射", () => {
  it("未登录 + 连接正常：分开显示，不写网络不通", () => {
    const s = resolveAccountStatus({
      auth: "anonymous",
      phase: "offline",
      flow: "idle",
      hasDiagnosis: true,
      verdict: "healthy",
      primaryError: "other",
    });
    expect(s).toEqual({
      key: "statusbar.accountConnection",
      accountKey: "statusbar.accountNotLoggedIn",
      connectionKey: "statusbar.connectionNormal",
    });
  });

  it("401 只是登录失效，连接仍为正常", () => {
    expect(connectionStateOf("unauthenticated", "other")).toBe("normal");
    const s = resolveAccountStatus({
      auth: "expired",
      phase: "offline",
      flow: "idle",
      hasDiagnosis: true,
      verdict: "unauthenticated",
      primaryError: "other",
    });
    expect(s.connectionKey).toBe("statusbar.connectionNormal");
    expect(s.key).not.toContain("network");
  });

  it("未登录 + 超时：明确连接超时", () => {
    const s = resolveAccountStatus({
      auth: "anonymous",
      phase: "offline",
      flow: "idle",
      hasDiagnosis: true,
      verdict: "apiUnreachable",
      primaryError: "timeout",
    });
    expect(s.connectionKey).toBe("statusbar.connectionTimeout");
  });

  it("未登录 + 官网/API 不可达：连接检测失败，不推断整机断网", () => {
    expect(connectionStateOf("websiteUnreachable", "other")).toBe("failed");
    expect(connectionStateOf("officialServerError", "other")).toBe("server");
  });

  it("认证确认中：明确显示认证确认，不提前说未登录", () => {
    const s = resolveAccountStatus({
      auth: "expired",
      phase: "checking",
      flow: "checking",
      hasDiagnosis: true,
      verdict: "healthy",
      primaryError: "other",
    });
    expect(s).toEqual({ key: "statusbar.accountChecking" });
  });

  it("等待 Microsoft 登录：账号状态与连接状态分开，不显示操作指令", () => {
    const s = resolveAccountStatus({
      auth: "anonymous",
      phase: "checking",
      flow: "waitingBrowser",
      hasDiagnosis: true,
      verdict: "healthy",
      primaryError: "other",
    });
    expect(s).toEqual({
      key: "statusbar.accountConnection",
      accountKey: "statusbar.accountWaitingLogin",
      connectionKey: "statusbar.connectionNormal",
    });
    expect(s.accountKey).not.toBe("statusbar.loginWaitingBrowser");
  });

  it("等待登录但暂无诊断：只显示账号等待态，不伪造连接结论", () => {
    const s = resolveAccountStatus({
      auth: "anonymous",
      phase: "checking",
      flow: "waitingBrowser",
      hasDiagnosis: false,
      verdict: "unknown",
      primaryError: "other",
    });
    expect(s).toEqual({ key: "statusbar.accountWaitingLogin" });
  });

  it("等待登录且连接超时：保留真实连接状态", () => {
    const s = resolveAccountStatus({
      auth: "anonymous",
      phase: "checking",
      flow: "waitingBrowser",
      hasDiagnosis: true,
      verdict: "apiUnreachable",
      primaryError: "timeout",
    });
    expect(s.connectionKey).toBe("statusbar.connectionTimeout");
  });

  it("已登录 + 连接正常：显示已登录状态", () => {
    const s = resolveAccountStatus({
      auth: "authenticated",
      phase: "online",
      flow: "idle",
      hasDiagnosis: true,
      verdict: "systemProxyDetected",
      primaryError: "other",
    });
    expect(s.accountKey).toBe("statusbar.accountOnline");
    expect(s.connectionKey).toBe("statusbar.connectionNormal");
  });
});
