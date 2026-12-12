import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { flushPromises, mount } from "@vue/test-utils";

/**
 * 设置 → 关于 的更新入口定向测试（B 级 / R207）
 *
 * 覆盖 R206 的第二个缺陷：
 * - 检查到更新不得自动拉起浏览器；
 * - 安装版显示应用内更新入口，Portable / unknown 只保留手动入口；
 * - 只有用户主动点「打开 Release 页面」才调用外链；
 * - inspect 模式面板里的手动按钮必须真的能打开 Release（不得点了没反应）。
 *
 * 控制器（useLocalUpdate / useAppUpdate）按用例注入不同安装类型，避免模块级单例跨用例串状态。
 */
const apiMocks = vi.hoisted(() => ({
  checkUpdate: vi.fn(),
  openExternalUrl: vi.fn(async () => undefined),
  appVersion: vi.fn(async () => "0.6.3"),
  diagnosticsInfo: vi.fn(async () => ({
    version: "0.6.3",
    os: "Windows",
    logDir: "C:/logs",
    logFile: "C:/logs/a.log",
    logLines: [],
  })),
  openLogsDir: vi.fn(async () => "C:/logs"),
  fetchGithubReleases: vi.fn(async () => []),
  renderReleaseMarkdown: vi.fn((text: string) => `<mark>${text}</mark>`),
}));

vi.mock("vue-i18n", async (importOriginal) => {
  const actual = await importOriginal<typeof import("vue-i18n")>();
  return {
    ...actual,
    useI18n: () => ({
      // 带上具名参数，才能断言"页面显示的是哪个版本号"
      t: (key: string, named?: Record<string, unknown>) =>
        named ? `${key} ${JSON.stringify(named)}` : key,
      locale: { value: "zh" },
    }),
  };
});

vi.mock("../../../api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../api")>();
  return { ...actual, ...apiMocks };
});

const RELEASE = {
  currentVersion: "0.6.3",
  latestVersion: "0.6.4",
  hasUpdate: true,
  releaseUrl: "https://github.com/Einsteinband/AoE2-Mod-Manager/releases/tag/v0.6.4",
  releaseName: "v0.6.4",
  publishedAt: "2026-12-11T00:00:00Z",
  notes: "## v0.6.4 - 更新内容\n\n- **测试：** 本地夹具。\n",
};

type AppState = {
  kind: "installed" | "portable" | "unknown";
  /** Updater 清单确认的可安装版本 */
  installable: string | null;
  /** 控制器当前暴露的快照（默认按 installable 造一个 available） */
  view?: unknown;
  canStart?: boolean;
  /** R209：本次构建是否为「本地清单版本权威」的测试构建 */
  manifestAuthority?: boolean;
  /** R216：控制器里已经存在的 GitHub 事实（模拟"本次会话已检查过"） */
  github?: Record<string, unknown> | null;
};

async function mountAbout(state: AppState) {
  vi.resetModules();
  const start = vi.fn(async () => undefined);
  const install = vi.fn(async () => undefined);
  const reveal = vi.fn(async () => undefined);
  const dismiss = vi.fn();
  const refresh = vi.fn(async () => undefined);

  vi.doMock("../../../composables/local/useLocalUpdate", async () => {
    const { ref, computed } = await import("vue");
    const installStatus = ref({
      kind: state.kind,
      reason: "fixture",
      autoUpdate: state.kind === "installed",
    });
    const installableVersion = ref(state.installable);
    const appUpdateView = ref(
      state.view !== undefined
        ? state.view
        : state.installable
          ? {
              stage: "available",
              receivedBytes: 0,
              totalBytes: null,
              version: state.installable,
              message: null,
              pending: null,
            }
          : null,
    );
    const authority = state.manifestAuthority === true;
    /** 与真实控制器一致：GitHub 事实由 checkUpdateNow 写入，结论由状态层派生 */
    const githubInfo = ref<null | Record<string, unknown>>(state.github ?? null);
    /** R225：安装包只看 pending，不再看 stage */
    const pendingOf = () =>
      (appUpdateView.value as { pending?: unknown } | null)?.pending ?? null;
    const updateState = computed(() => {
      const githubHasUpdate = githubInfo.value?.hasUpdate === true;
      const manifestHas = authority && installableVersion.value !== null;
      const available = githubHasUpdate || manifestHas;
      const versionMatch =
        !!installableVersion.value &&
        String(githubInfo.value?.latestVersion ?? "").replace(/^v/, "") ===
          String(installableVersion.value).replace(/^v/, "");
      return {
        status: available ? "available" : githubInfo.value ? "upToDate" : "idle",
        canInstall:
          available && state.kind === "installed" && (authority ? manifestHas : versionMatch),
      };
    });
    const updateConclusion = computed(() => {
      if (authority && installableVersion.value) {
        return {
          version: installableVersion.value,
          currentVersion: "0.6.3",
          releaseUrl: "https://github.com/Einsteinband/AoE2-Mod-Manager/releases",
          notes: null,
          releaseName: `v${installableVersion.value}`,
          publishedAt: null,
        };
      }
      const info = githubInfo.value as
        | { hasUpdate?: boolean; latestVersion?: string; releaseUrl?: string; publishedAt?: string | null }
        | null;
      if (info?.hasUpdate && info.latestVersion) {
        return {
          version: info.latestVersion,
          currentVersion: "0.6.3",
          releaseUrl: info.releaseUrl ?? "",
          notes: null,
          releaseName: `v${info.latestVersion}`,
          publishedAt: info.publishedAt ?? null,
        };
      }
      return null;
    });
    const checkUpdateNow = async () => {
      const info = await apiMocks.checkUpdate();
      githubInfo.value = info as unknown as Record<string, unknown>;
      return info;
    };
    return {
      useAppUpdate: () => ({
        installStatus,
        installableVersion,
        manifestAuthority: authority,
        appUpdateView,
        canStartAppUpdate: computed(() => state.canStart !== false),
        canInstallPending: computed(() => pendingOf() !== null),
        matchesInstallable: (v: string | null | undefined) =>
          !!v && v.replace(/^v/, "") === state.installable,
        refreshInstallable: refresh,
        startAutoUpdate: start,
        installPendingUpdate: install,
        revealPendingPackage: reveal,
        updateState,
        updateConclusion,
        githubInfo,
        checkUpdateNow,
        dismissUpdateNotice: dismiss,
      }),
      useLocalUpdate: () => {
        throw new Error("AboutTab 不应调用 useLocalUpdate");
      },
    };
  });

  const AboutTab = (await import("../AboutTab.vue")).default;
  const wrapper = mount(AboutTab, { attachTo: document.body });
  await flushPromises();
  return { wrapper, start, install, reveal, dismiss, refresh };
}

function findByText(wrapper: ReturnType<typeof mount>, text: string) {
  return wrapper.findAll("button").find((b) => b.text().includes(text)) ?? null;
}

beforeEach(() => {
  vi.clearAllMocks();
  apiMocks.checkUpdate.mockResolvedValue({ ...RELEASE });
});

afterEach(() => {
  document.body.innerHTML = "";
});

describe("设置页检查更新（R207）", () => {
  it("检查到更新不自动打开浏览器，并刷新清单结论", async () => {
    const { wrapper, refresh } = await mountAbout({ kind: "installed", installable: "0.6.4" });
    const check = findByText(wrapper, "settings.checkUpdate");
    expect(check).not.toBeNull();
    await check!.trigger("click");
    await flushPromises();

    expect(apiMocks.checkUpdate).toHaveBeenCalledTimes(1);
    expect(apiMocks.openExternalUrl).not.toHaveBeenCalled();
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(wrapper.text()).toContain("settings.found");
  });

  it("安装版显示应用内更新按钮，点击把本次检查到的版本交给控制器", async () => {
    const { wrapper, start } = await mountAbout({ kind: "installed", installable: "0.6.4" });
    await findByText(wrapper, "settings.checkUpdate")!.trigger("click");
    await flushPromises();

    const inApp = findByText(wrapper, "update.autoStart");
    expect(inApp).not.toBeNull();
    await inApp!.trigger("click");
    expect(start).toHaveBeenCalledWith("0.6.4");
  });

  it("Portable 不显示应用内更新按钮，只保留手动入口", async () => {
    const { wrapper } = await mountAbout({ kind: "portable", installable: null });
    await findByText(wrapper, "settings.checkUpdate")!.trigger("click");
    await flushPromises();

    expect(findByText(wrapper, "update.autoStart")).toBeNull();
    expect(findByText(wrapper, "settings.openRelease")).not.toBeNull();
  });

  it("unknown 不显示应用内更新按钮", async () => {
    const { wrapper } = await mountAbout({ kind: "unknown", installable: null });
    await findByText(wrapper, "settings.checkUpdate")!.trigger("click");
    await flushPromises();

    expect(findByText(wrapper, "update.autoStart")).toBeNull();
  });

  it("清单版本与检查结果不一致时不显示应用内更新按钮", async () => {
    const { wrapper } = await mountAbout({ kind: "installed", installable: "0.6.3" });
    await findByText(wrapper, "settings.checkUpdate")!.trigger("click");
    await flushPromises();

    expect(findByText(wrapper, "update.autoStart")).toBeNull();
  });

  it("只有主动点「打开 Release 页面」才调用外链", async () => {
    const { wrapper } = await mountAbout({ kind: "installed", installable: "0.6.4" });
    await findByText(wrapper, "settings.checkUpdate")!.trigger("click");
    await flushPromises();
    expect(apiMocks.openExternalUrl).not.toHaveBeenCalled();

    await findByText(wrapper, "settings.openRelease")!.trigger("click");
    await flushPromises();
    expect(apiMocks.openExternalUrl).toHaveBeenCalledWith(RELEASE.releaseUrl);
  });

  it("inspect 模式不渲染操作栏：不存在「点了没反应」的手动按钮，关闭按钮可关闭面板", async () => {
    const { wrapper } = await mountAbout({ kind: "portable", installable: null });
    await findByText(wrapper, "settings.previewUpdate")!.trigger("click");
    await flushPromises();

    const panel = document.body.querySelector(".version-update-panel");
    expect(panel).not.toBeNull();
    // 面板在 inspect 模式下整体隐藏 footer，因此不会出现任何无响应的更新按钮
    expect(panel!.querySelector(".vup-foot")).toBeNull();
    expect(
      Array.from(panel!.querySelectorAll("button")).some((b) =>
        b.textContent?.includes("update.updateNow"),
      ),
    ).toBe(false);

    (panel!.querySelector(".vup-x") as HTMLElement).dispatchEvent(
      new MouseEvent("click", { bubbles: true }),
    );
    await flushPromises();
    expect(document.body.querySelector(".version-update-panel")).toBeNull();
    void wrapper;
  });
});

/**
 * R209：测试构建（本地清单版本权威）与正式构建的行为边界。
 *
 * 同一个页面、同一份"GitHub 报无更新 + 清单给出 0.6.5"的输入，
 * 两种构建必须给出相反结论：测试构建显示应用内更新入口，正式构建什么都不显示。
 */
describe("测试构建：设置页清单权威入口（R209）", () => {
  const NO_GITHUB_UPDATE = {
    ...RELEASE,
    hasUpdate: false,
    latestVersion: "0.6.3",
    releaseName: "v0.6.3",
  };

  it("测试构建：GitHub 无更新但清单确认 0.6.5 时显示应用内更新按钮", async () => {
    apiMocks.checkUpdate.mockResolvedValue({ ...NO_GITHUB_UPDATE });
    const { wrapper, refresh, start } = await mountAbout({
      kind: "installed",
      installable: "0.6.5",
      manifestAuthority: true,
    });
    await findByText(wrapper, "settings.checkUpdate")!.trigger("click");
    await flushPromises();

    // 没有 GitHub 更新也要刷新清单：清单是权威数据源
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(apiMocks.openExternalUrl).not.toHaveBeenCalled();

    const inApp = findByText(wrapper, "update.autoStart");
    expect(inApp).not.toBeNull();
    expect(wrapper.text()).toContain("settings.found");
    // 版本号来自清单（0.6.5），而不是 GitHub 的 0.6.3。
    // R225 删掉了 foundBody 长句，目标版本改由检查状态行展示。
    expect(wrapper.text()).toContain("0.6.5");
    const note = wrapper.find(".settings-update-note");
    expect(note.exists()).toBe(true);
    expect(note.text()).not.toContain("0.6.3");

    await inApp!.trigger("click");
    expect(start).toHaveBeenCalledWith("0.6.5");
  });

  it("正式构建：同样的无更新 + 清单 0.6.5 不显示任何应用内入口", async () => {
    apiMocks.checkUpdate.mockResolvedValue({ ...NO_GITHUB_UPDATE });
    const { wrapper } = await mountAbout({
      kind: "installed",
      installable: "0.6.5",
      manifestAuthority: false,
    });
    await findByText(wrapper, "settings.checkUpdate")!.trigger("click");
    await flushPromises();

    expect(findByText(wrapper, "update.autoStart")).toBeNull();
    expect(wrapper.find(".settings-update-note").exists()).toBe(false);
  });

  it("测试构建：Portable 仍然不显示应用内更新按钮", async () => {
    apiMocks.checkUpdate.mockResolvedValue({ ...NO_GITHUB_UPDATE });
    const { wrapper } = await mountAbout({
      kind: "portable",
      installable: "0.6.5",
      manifestAuthority: true,
    });
    await findByText(wrapper, "settings.checkUpdate")!.trigger("click");
    await flushPromises();

    expect(findByText(wrapper, "update.autoStart")).toBeNull();
  });
});

/**
 * R216：验收入口必须与统一检查流程同源
 *
 * 旧实现直接调原始 `checkUpdate()`，既不受 `githubSeq` 保护，也不写 `githubFacts`，
 * 可能出现"预览里的版本和统一结论不是一个版本"的第二套结论。
 */
describe("验收入口检查路径（R216）", () => {
  it("已有 GitHub 事实时复用，不再发起检查", async () => {
    const { wrapper } = await mountAbout({
      kind: "installed",
      installable: "0.6.4",
      github: { ...RELEASE },
    });
    await findByText(wrapper, "settings.previewUpdate")!.trigger("click");
    await flushPromises();

    expect(apiMocks.checkUpdate).not.toHaveBeenCalled();
    const panel = document.body.querySelector(".version-update-panel");
    expect(panel?.textContent ?? "").toContain("0.6.4");
  });

  it("没有事实时走统一检查（checkUpdateNow），预览版本与检查结果一致", async () => {
    const { wrapper } = await mountAbout({ kind: "installed", installable: "0.6.4" });
    await findByText(wrapper, "settings.previewUpdate")!.trigger("click");
    await flushPromises();

    expect(apiMocks.checkUpdate).toHaveBeenCalledTimes(1);
    const panel = document.body.querySelector(".version-update-panel");
    expect(panel?.textContent ?? "").toContain("0.6.4");
    expect(panel!.querySelector(".vup-unavailable")).toBeNull();
  });

  it("检查失败时预览显示失败块，不生成成功结论", async () => {
    apiMocks.checkUpdate.mockRejectedValueOnce(new Error("403 rate limited"));
    const { wrapper } = await mountAbout({ kind: "installed", installable: "0.6.4" });
    await findByText(wrapper, "settings.previewUpdate")!.trigger("click");
    await flushPromises();

    expect(apiMocks.checkUpdate).toHaveBeenCalledTimes(1);
    const panel = document.body.querySelector(".version-update-panel");
    expect(panel).not.toBeNull();
    expect(panel!.textContent ?? "").toContain("update.inspectLoadError");
    // 失败不写成功结论：设置页不会因此出现"发现新版本"区块
    expect(wrapper.find(".settings-update-note").exists()).toBe(false);
  });
});

/**
 * R221：设置页与应用内下载流程统一
 *
 * 用户实际观察到「点更新就关应用并弹 NSIS」，根因是运行的安装包仍是 R216 代码
 * （已安装 exe 里只有 `update_install`，没有 `update_download` / `update_install_pending`）。
 * 本组用例锁定前端侧的三件事：检查不开浏览器、下载按钮只走下载、安装只由「立即安装」触发。
 */
describe("设置页应用内下载（R221）", () => {
  const PENDING = {
    version: "0.6.4",
    fileName: "aoe2mm-update-0.6.4-setup.exe",
    path: "C:\\Users\\x\\AppData\\Roaming\\com.aoe2.modmanager\\update_pending\\aoe2mm-update-0.6.4-setup.exe",
    sizeBytes: 3_695_212,
    downloadedAt: 1_700_000_000_000,
  };

  it("检查更新全程留在应用内：不打开外链，也不出现「已为你打开浏览器」文案", async () => {
    const { wrapper } = await mountAbout({ kind: "installed", installable: "0.6.4" });
    await findByText(wrapper, "settings.checkUpdate")!.trigger("click");
    await flushPromises();

    expect(apiMocks.openExternalUrl).not.toHaveBeenCalled();
    const text = wrapper.text();
    expect(text).toContain("settings.found");
    // 旧文案写的是「已为你打开 GitHub Release 页面」，属于实际的误导信息
    expect(text).not.toContain("settings.foundBody 已为你");
  });

  it("发现新版本后按钮是「下载更新」，只调用下载入口，不调用安装命令", async () => {
    const { wrapper, start, install } = await mountAbout({
      kind: "installed",
      installable: "0.6.4",
    });
    await findByText(wrapper, "settings.checkUpdate")!.trigger("click");
    await flushPromises();

    const download = findByText(wrapper, "update.autoStart");
    expect(download).not.toBeNull();
    await download!.trigger("click");

    expect(start).toHaveBeenCalledWith("0.6.4");
    expect(install).not.toHaveBeenCalled();
  });

  it("下载中显示真实进度条与字节数（有 Content-Length）", async () => {
    const { wrapper } = await mountAbout({
      kind: "installed",
      installable: "0.6.4",
      canStart: false,
      manifestAuthority: true,
      view: {
        stage: "downloading",
        receivedBytes: 1024,
        totalBytes: 4096,
        version: "0.6.4",
        message: null,
        pending: null,
      },
    });

    const bar = wrapper.find(".about-app-bar");
    expect(bar.exists()).toBe(true);
    expect(bar.attributes("aria-valuenow")).toBe("25");
    expect(wrapper.text()).toContain("update.autoProgress");
  });

  it("没有 Content-Length 时不显示假百分比，只报已下载字节", async () => {
    const { wrapper } = await mountAbout({
      kind: "installed",
      installable: "0.6.4",
      canStart: false,
      manifestAuthority: true,
      view: {
        stage: "downloading",
        receivedBytes: 2048,
        totalBytes: null,
        version: "0.6.4",
        message: null,
        pending: null,
      },
    });

    expect(wrapper.find(".about-app-bar").exists()).toBe(false);
    expect(wrapper.text()).toContain("update.autoProgressUnknown");
  });

  it("下载完成展示签名结论、文件名与真实路径，不再有「稍后安装」", async () => {
    const { wrapper, install, reveal, dismiss } = await mountAbout({
      kind: "installed",
      installable: "0.6.4",
      canStart: false,
      manifestAuthority: true,
      view: {
        stage: "readyToInstall",
        receivedBytes: PENDING.sizeBytes,
        totalBytes: PENDING.sizeBytes,
        version: "0.6.4",
        message: null,
        pending: PENDING,
      },
    });

    // 仅渲染状态，不应自动触发安装
    expect(install).not.toHaveBeenCalled();
    expect(dismiss).not.toHaveBeenCalled();
    expect(wrapper.text()).toContain("update.downloadedTitle");
    expect(wrapper.text()).toContain("update.downloadedVerified");
    expect(wrapper.text()).toContain("update.packageFile");
    expect(wrapper.text()).toContain("update.packagePath");
    // 路径参数来自快照的真实 path（t 桩把具名参数序列化成 JSON，所以匹配转义后的形式）
    expect(wrapper.text()).toContain(PENDING.path.replace(/\\/g, "\\\\"));
    // R225：面向用户的「稍后安装」入口彻底消失
    expect(findByText(wrapper, "update.autoInstallLater")).toBeNull();

    const installNow = findByText(wrapper, "update.autoInstallNow");
    const openFolder = findByText(wrapper, "update.openFolder");
    expect(installNow).not.toBeNull();
    expect(openFolder).not.toBeNull();

    await openFolder!.trigger("click");
    expect(reveal).toHaveBeenCalledTimes(1);
    expect(install).not.toHaveBeenCalled();

    await installNow!.trigger("click");
    expect(install).toHaveBeenCalledTimes(1);
  });
});

/**
 * R223：在「下载更新」按钮旁说明下载源。
 *
 * 要求只有一条：说清「这个按钮从哪儿取包」，且不能暗示会打开浏览器；
 * 测试构建（本地清单权威）必须如实显示本地测试服务，不能冒充 GitHub。
 */
describe("下载源说明（R223 / R225）", () => {
  const PENDING_FIXTURE = {
    version: "0.6.4",
    fileName: "aoe2mm-update-0.6.4-setup.exe",
    path: "C:\\Users\\x\\AppData\\Roaming\\com.aoe2.modmanager\\update_pending\\aoe2mm-update-0.6.4-setup.exe",
    sizeBytes: 3_695_212,
    downloadedAt: 1_700_000_000_000,
  };

  it("下载阶段在按钮旁显示「下载源：GitHub」", async () => {
    const { wrapper } = await mountAbout({ kind: "installed", installable: "0.6.4" });
    await findByText(wrapper, "settings.checkUpdate")!.trigger("click");
    await flushPromises();

    expect(findByText(wrapper, "update.autoStart")).not.toBeNull();
    const source = wrapper.find(".about-app-source");
    expect(source.exists()).toBe(true);
    expect(source.text()).toBe("update.downloadSourceGithub");
  });

  it("测试构建显示本地测试服务，不冒充 GitHub", async () => {
    const { wrapper } = await mountAbout({
      kind: "installed",
      installable: "0.6.5",
      manifestAuthority: true,
    });

    const source = wrapper.find(".about-app-source");
    expect(source.exists()).toBe(true);
    expect(source.text()).toBe("update.downloadSourceLocal");
    expect(wrapper.text()).not.toContain("update.downloadSourceGithub");
  });

  it("下载完成态不再显示下载源（按钮已是「立即安装」/「打开文件所在目录」）", async () => {
    const { wrapper } = await mountAbout({
      kind: "installed",
      installable: "0.6.4",
      canStart: false,
      manifestAuthority: true,
      view: {
        stage: "readyToInstall",
        receivedBytes: PENDING_FIXTURE.sizeBytes,
        totalBytes: PENDING_FIXTURE.sizeBytes,
        version: "0.6.4",
        message: null,
        pending: PENDING_FIXTURE,
      },
    });

    expect(findByText(wrapper, "update.autoInstallNow")).not.toBeNull();
    expect(findByText(wrapper, "update.openFolder")).not.toBeNull();
    expect(wrapper.find(".about-app-source").exists()).toBe(false);
  });
});

/**
 * R226：下载完成后再次检查（upToDate / 失败 / 检查中）不得让安装入口消失。
 *
 * 旧实现把整块更新区挂在 `updateAvailable`（检查结论）上，
 * 一旦结论变成 upToDate 就连「立即安装」一起消失。这里断言的是**用户可见的按钮**。
 */
describe("已下载安装包与检查结论独立（R226）", () => {
  const PENDING = {
    version: "0.6.5",
    fileName: "aoe2mm-update-0.6.5-setup.exe",
    path: "C:\\Users\\x\\AppData\\Roaming\\com.aoe2.modmanager\\update_pending\\aoe2mm-update-0.6.5-setup.exe",
    sizeBytes: 3_695_212,
    downloadedAt: 1_700_000_000_000,
  };

  const UP_TO_DATE_GITHUB = {
    status: "done",
    hasUpdate: false,
    latestVersion: "0.6.5",
    currentVersion: "0.6.5",
    releaseUrl: "",
    releaseName: "v0.6.5",
    publishedAt: null,
    notes: null,
  };

  it("检查结果是 upToDate，但已下载安装包仍显示「立即安装 / 打开文件所在目录」", async () => {
    const { wrapper } = await mountAbout({
      kind: "installed",
      installable: null,
      github: UP_TO_DATE_GITHUB,
      view: {
        stage: "readyToInstall",
        receivedBytes: PENDING.sizeBytes,
        totalBytes: PENDING.sizeBytes,
        version: "0.6.5",
        message: null,
        pending: PENDING,
      },
    });

    const installNow = findByText(wrapper, "update.autoInstallNow");
    const openFolder = findByText(wrapper, "update.openFolder");
    expect(installNow).not.toBeNull();
    expect(openFolder).not.toBeNull();
    expect(installNow!.attributes("disabled")).toBeUndefined();
    expect(wrapper.text()).toContain("update.packagePath");
    // 已完成下载时不再出现「下载更新」，也不显示下载源
    expect(findByText(wrapper, "update.autoStart")).toBeNull();
    expect(wrapper.find(".about-app-source").exists()).toBe(false);
  });

  it("检查进行中（stage=checking）时安装入口仍在，标题仍是「下载完成」", async () => {
    const { wrapper } = await mountAbout({
      kind: "installed",
      installable: null,
      github: { ...UP_TO_DATE_GITHUB, status: "checking" },
      view: {
        stage: "checking",
        receivedBytes: PENDING.sizeBytes,
        totalBytes: PENDING.sizeBytes,
        version: "0.6.5",
        message: null,
        pending: PENDING,
      },
    });

    expect(findByText(wrapper, "update.autoInstallNow")).not.toBeNull();
    expect(findByText(wrapper, "update.openFolder")).not.toBeNull();
    expect(wrapper.text()).toContain("update.downloadedTitle");
  });

  it("没有下载包时：upToDate 不出现任何安装入口", async () => {
    const { wrapper } = await mountAbout({
      kind: "installed",
      installable: null,
      github: UP_TO_DATE_GITHUB,
      view: null,
    });

    expect(findByText(wrapper, "update.autoInstallNow")).toBeNull();
    expect(findByText(wrapper, "update.openFolder")).toBeNull();
    expect(wrapper.find(".about-app-actions").exists()).toBe(false);
  });

  it("没有下载包且检查失败：不出现虚假的安装入口", async () => {
    const { wrapper } = await mountAbout({
      kind: "installed",
      installable: null,
      github: { ...UP_TO_DATE_GITHUB, status: "failed" },
      view: null,
    });

    expect(findByText(wrapper, "update.autoInstallNow")).toBeNull();
    expect(findByText(wrapper, "update.openFolder")).toBeNull();
  });
});
