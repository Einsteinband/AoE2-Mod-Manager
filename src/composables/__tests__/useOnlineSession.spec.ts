import { beforeEach, describe, expect, it, vi } from "vitest";
import { ref } from "vue";
import { flushPromises } from "@vue/test-utils";

/**
 * 在线页会话适配层回归（A 级代码级验证）：
 * manual 登录流程活动期间，诊断探针 runProbe 必须避让——
 * 不得把正在进行 OAuth 的可见登录窗口当作隐藏探测窗复用。
 */

const manualActiveMock = vi.hoisted(() => ({ value: false }));
const authStateMock = vi.hoisted(() => ({ value: "anonymous" }));
const sessionInfoMock = vi.hoisted(() => ({
  value: null as null | {
    loggedIn: boolean;
    cookieCount: number;
    windowReady: boolean;
    storage: string;
    cookieSource: null;
    error: null;
  },
}));

vi.mock("vue-i18n", async (importOriginal) => {
  const actual = await importOriginal<typeof import("vue-i18n")>();
  return {
    ...actual,
    useI18n: () => ({ t: (key: string) => key }),
  };
});

vi.mock("../../online/errors", () => ({
  messageOf: (e: unknown) => (e instanceof Error ? e.message : String(e)),
}));

vi.mock("../../format", () => ({
  msgText: (msg: { key: string; params?: Record<string, unknown> } | string | null) =>
    typeof msg === "string" ? msg : msg ? msg.key : "",
}));

vi.mock("../../online/service", () => ({
  modTags: vi.fn(async () => []),
  probeAccountWindow: vi.fn(async () => "probe-ok"),
}));

vi.mock("../../sessionState", () => ({
  authState: authStateMock,
  ensureSession: vi.fn(async () => true),
  handleAuthFailure: vi.fn(),
  manualActive: manualActiveMock,
  sessionError: ref(null),
  sessionInfo: sessionInfoMock,
  sessionPhase: ref("offline"),
  silentActive: ref(false),
  silentNote: ref(null),
  flowState: ref("idle"),
  startLogin: vi.fn(),
  cancelLogin: vi.fn(),
  closeLoginAfterSuccess: vi.fn(async () => undefined),
}));

import { useOnlineSession } from "../online/useOnlineSession";
import { probeAccountWindow } from "../../online/service";

beforeEach(() => {
  vi.clearAllMocks();
  manualActiveMock.value = false;
  authStateMock.value = "anonymous";
  sessionInfoMock.value = null;
  vi.mocked(probeAccountWindow).mockResolvedValue("probe-ok");
});

describe("登录态镜像以 authState 为准", () => {
  it("服务端已背书 authenticated 时，即使快照 loggedIn=false，UI 也显示已登录", () => {
    authStateMock.value = "authenticated";
    sessionInfoMock.value = {
      loggedIn: false,
      cookieCount: 9,
      windowReady: true,
      storage: "",
      cookieSource: null,
      error: null,
    };
    const session = useOnlineSession({ reloadAfterLogout: async () => undefined });

    expect(session.loggedIn.value).toBe(true);
    expect(session.session.value?.loggedIn).toBe(true);
  });

  it("旧请求 401 不把已认证的本地 session 置空", () => {
    authStateMock.value = "authenticated";
    sessionInfoMock.value = {
      loggedIn: true,
      cookieCount: 9,
      windowReady: true,
      storage: "",
      cookieSource: null,
      error: null,
    };
    const session = useOnlineSession({ reloadAfterLogout: async () => undefined });

    session.reportUnauthorized({ status: 401 }, "401");
    expect(session.session.value).not.toBeNull();
    expect(session.loggedIn.value).toBe(true);
  });
});

describe("runProbe 避让 manual 流程", () => {
  it("manual 活动期间跳过隐藏窗口探测：不调用 probeAccountWindow，不进入 probing 态", async () => {
    manualActiveMock.value = true;
    const session = useOnlineSession({ reloadAfterLogout: async () => undefined });

    await session.runProbe();
    await flushPromises();

    expect(probeAccountWindow).not.toHaveBeenCalled();
    expect(session.probing.value).toBe(false);
    expect(session.probeResult.value).toBe("");
  });

  it("manual 非活动时正常发起隐藏窗口探测并回显结果", async () => {
    const session = useOnlineSession({ reloadAfterLogout: async () => undefined });

    await session.runProbe();
    await flushPromises();

    expect(probeAccountWindow).toHaveBeenCalledTimes(1);
    expect(session.probeResult.value).toBe("probe-ok");
    expect(session.probing.value).toBe(false);
  });
});


