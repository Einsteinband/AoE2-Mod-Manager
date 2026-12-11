import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { mount, flushPromises } from "@vue/test-utils";
import UpdateNoticePanel from "../UpdateNoticePanel.vue";

const mocks = vi.hoisted(() => ({
  renderReleaseMarkdown: vi.fn((text: string) => `<mark>${text}</mark>`),
  locale: { value: "zh" as string },
}));

/**
 * `vue-i18n` 只替换 `useI18n`，其余（`createI18n` 等）保留真实实现：
 * R190 起面板会经由 `format.ts` 复用后端的错误码翻译，而 `src/i18n/index.ts`
 * 在模块初始化时就要 `createI18n`，整体 mock 会让它拿到 undefined 直接崩。
 * `t` 仍然回显 key，既有断言方式不变。
 */
vi.mock("vue-i18n", async (importOriginal) => {
  const actual = await importOriginal<typeof import("vue-i18n")>();
  return {
    ...actual,
    useI18n: () => ({ t: (key: string) => key, locale: mocks.locale }),
  };
});

vi.mock("../../api", () => ({
  renderReleaseMarkdown: mocks.renderReleaseMarkdown,
}));

const BILINGUAL = `## v0.6.2 - What's New

- **Background Data Sync:** The index sync task runs continuously.
- **UI Status Fix:** Resolved the idle status issue.

## v0.6.2 - 更新内容

- **后台数据同步：** 索引同步任务自动连续运行。
- **状态显示修复：** 修复了空闲误显示问题。
`;

const ZH_ONLY = `## v0.6.2 - 更新内容

- **后台数据同步：** 索引同步任务自动连续运行。
`;

const EN_ONLY = `## v0.6.2 - What's New

- **Background Data Sync:** The index sync task runs continuously.
`;

function mountPanel(props: Record<string, unknown>) {
  return mount(UpdateNoticePanel, {
    props: {
      version: "0.6.3",
      currentVersion: "0.6.2",
      releaseUrl: "https://github.com/Einsteinband/AoE2-Mod-Manager/releases/tag/v0.6.3",
      notes: BILINGUAL,
      releaseName: null,
      ...props,
    },
  });
}

/** 面板通过 Teleport 挂到 body，按 DOM 节点取值；组件事件仍由 wrapper.emitted() 记录 */
function panelEl(): HTMLElement {
  const el = document.body.querySelector<HTMLElement>(".version-update-panel");
  if (!el) throw new Error("update panel not teleported to body");
  return el;
}

async function clickEl(el: Element | null | undefined) {
  if (!el) throw new Error("element not found");
  (el as HTMLElement).dispatchEvent(new MouseEvent("click", { bubbles: true }));
  await flushPromises();
}

describe("UpdateNoticePanel 真实通知", () => {
  beforeEach(() => {
    mocks.renderReleaseMarkdown.mockClear();
    mocks.locale.value = "zh";
  });

  afterEach(() => {
    document.body.innerHTML = "";
  });

  it("默认跟随界面语言（zh），正文显示中文段落", () => {
    mountPanel({});
    const body = panelEl().querySelector(".vup-body")!;
    expect(body.textContent).toContain("后台数据同步");
    expect(body.textContent).not.toContain("Background Data Sync");
    const buttons = panelEl().querySelectorAll(".vup-lang-btn");
    expect(buttons[0].classList.contains("active")).toBe(true);
    expect(buttons[1].classList.contains("active")).toBe(false);
  });

  it("界面语言为 en 时默认显示 English 段落", () => {
    mocks.locale.value = "en";
    mountPanel({});
    const body = panelEl().querySelector(".vup-body")!;
    expect(body.textContent).toContain("Background Data Sync");
    expect(body.textContent).not.toContain("后台数据同步");
    const buttons = panelEl().querySelectorAll(".vup-lang-btn");
    expect(buttons[1].classList.contains("active")).toBe(true);
  });

  it("点击 English 只切换面板内部语言，不触发重新请求", async () => {
    const wrapper = mountPanel({});
    const enBtn = panelEl().querySelectorAll(".vup-lang-btn")[1];
    await clickEl(enBtn);
    const body = panelEl().querySelector(".vup-body")!;
    expect(body.textContent).toContain("Background Data Sync");
    expect(body.textContent).not.toContain("后台数据同步");
    expect(enBtn.classList.contains("active")).toBe(true);
    expect(wrapper.emitted()).not.toHaveProperty("reload");
    expect(wrapper.emitted()).not.toHaveProperty("fetch");
  });

  it("首选语言缺失时回退到另一语言，并显示回退提示", () => {
    mocks.locale.value = "en";
    const zhWrapper = mountPanel({ notes: ZH_ONLY });
    expect(panelEl().querySelector(".vup-fallback")).not.toBeNull();
    expect(panelEl().querySelector(".vup-body")!.textContent).toContain("后台数据同步");
    zhWrapper.unmount();

    mocks.locale.value = "zh";
    const enWrapper = mountPanel({ notes: EN_ONLY });
    expect(panelEl().querySelector(".vup-fallback")).not.toBeNull();
    expect(panelEl().querySelector(".vup-body")!.textContent).toContain("Background Data Sync");
    enWrapper.unmount();
  });

  it("空正文 / 纯空白走本地兜底文案，不渲染 Markdown 区域", () => {
    mountPanel({ notes: null });
    expect(panelEl().querySelector(".vup-unavailable")).not.toBeNull();
    expect(panelEl().querySelector(".vup-unavailable-title")!.textContent).toContain(
      "update.notesUnavailable",
    );
    expect(panelEl().querySelector(".release-notes")).toBeNull();
    expect(mocks.renderReleaseMarkdown).not.toHaveBeenCalled();

    mountPanel({ notes: "   \n  \t " });
    expect(panelEl().querySelector(".vup-unavailable")).not.toBeNull();
    expect(panelEl().querySelector(".release-notes")).toBeNull();
  });

  it("真实通知保留 稍后提醒 / 立即更新 / Release / 蓝奏云 入口，链接位于顶部标题行并分别抛对应事件", async () => {
    const wrapper = mountPanel({});

    const actions = panelEl().querySelectorAll(".vup-actions .vup-secondary");
    expect(actions).toHaveLength(1);
    await clickEl(actions[0]);
    expect(wrapper.emitted("later")).toHaveLength(1);

    await clickEl(panelEl().querySelector(".primary"));
    expect(wrapper.emitted("updateNow")).toHaveLength(1);

    const headLinks = panelEl().querySelector(".vup-head-links");
    expect(headLinks).not.toBeNull();
    expect(panelEl().querySelector(".vup-links")).toBeNull();
    const links = headLinks!.querySelectorAll(".vup-link");
    expect(links).toHaveLength(2);
    expect(links[0].tagName).toBe("BUTTON");
    expect(links[1].tagName).toBe("BUTTON");
    links.forEach((btn) => expect((btn as HTMLButtonElement).disabled).toBe(false));
    expect(links[1].textContent).toContain("update.lanzou");
    expect(panelEl().querySelector(".vup-head")!.lastElementChild).toBe(
      panelEl().querySelector(".vup-x"),
    );
    await clickEl(links[0]);
    expect(wrapper.emitted("openRelease")).toHaveLength(1);
    expect(wrapper.emitted("later")).toHaveLength(1);
    expect(wrapper.emitted("close")).toBeUndefined();
    await clickEl(links[1]);
    expect(wrapper.emitted("openLanzou")).toHaveLength(1);
  });

  it("展示最新版本号与当前版本号", () => {
    mountPanel({});
    expect(panelEl().textContent).toContain("v0.6.3");
    expect(panelEl().textContent).toContain("currentVersion");
  });

  it("版本号变化时语言选择回到界面语言，不带入上一个 Release 的选择", async () => {
    const wrapper = mountPanel({});
    await clickEl(panelEl().querySelectorAll(".vup-lang-btn")[1]);
    expect(panelEl().querySelectorAll(".vup-lang-btn")[1].classList.contains("active")).toBe(true);

    await wrapper.setProps({ version: "0.6.4" });
    expect(panelEl().querySelectorAll(".vup-lang-btn")[0].classList.contains("active")).toBe(true);
  });
});

describe("UpdateNoticePanel 设置页验收入口（inspect）", () => {
  beforeEach(() => {
    mocks.renderReleaseMarkdown.mockClear();
    mocks.locale.value = "zh";
  });

  afterEach(() => {
    document.body.innerHTML = "";
  });

  it("不渲染底部更新操作区，两个入口保持可用并抛真实跳转事件", async () => {
    const wrapper = mountPanel({ inspect: true });
    const el = panelEl();

    expect(el.querySelector(".vup-foot")).toBeNull();
    expect(el.querySelector(".primary")).toBeNull();
    expect(el.querySelector(".vup-secondary")).toBeNull();

    const headLinks = el.querySelector(".vup-head-links");
    expect(headLinks).not.toBeNull();
    const links = headLinks!.querySelectorAll(".vup-link");
    expect(links).toHaveLength(2);
    links.forEach((btn) => expect((btn as HTMLButtonElement).disabled).toBe(false));
    expect(links[1].textContent).toContain("update.lanzou");

    await clickEl(links[0]);
    expect(wrapper.emitted("openRelease")).toHaveLength(1);
    await clickEl(links[1]);
    expect(wrapper.emitted("openLanzou")).toHaveLength(1);
    // 验收入口不触发下载 / 稍后提醒
    expect(wrapper.emitted("updateNow")).toBeUndefined();
    expect(wrapper.emitted("later")).toBeUndefined();
  });

  it("显示验收状态说明，× 关闭只抛 close，不触发更新或跳转", async () => {
    const wrapper = mountPanel({ inspect: true });
    const el = panelEl();
    expect(el.querySelector(".vup-inspect-note")!.textContent).toContain(
      "update.inspectNotice",
    );

    await clickEl(el.querySelector(".vup-x"));
    expect(wrapper.emitted("close")).toHaveLength(1);
    expect(wrapper.emitted("updateNow")).toBeUndefined();
    expect(wrapper.emitted("later")).toBeUndefined();
    expect(wrapper.emitted("openRelease")).toBeUndefined();
    expect(wrapper.emitted("openLanzou")).toBeUndefined();
  });

  it("验收入口仍可在面板内切换中英，且不发请求", async () => {
    const wrapper = mountPanel({ inspect: true });
    await clickEl(panelEl().querySelectorAll(".vup-lang-btn")[1]);
    expect(panelEl().querySelector(".vup-body")!.textContent).toContain("Background Data Sync");
    expect(wrapper.emitted()).not.toHaveProperty("reload");
    expect(wrapper.emitted()).not.toHaveProperty("fetch");
  });
});

describe("UpdateNoticePanel 获取失败兜底", () => {
  afterEach(() => {
    document.body.innerHTML = "";
  });

  it("loadError 时显示 GitHub Release 获取失败块，不使用示例日志", () => {
    mountPanel({ loadError: true, notes: null });
    const title = panelEl().querySelector(".vup-unavailable-title")!;
    expect(title.textContent).toContain("update.inspectLoadError");
    expect(panelEl().querySelector(".release-notes")).toBeNull();
  });
});

/**
 * R190：安装版的应用内更新。
 * 面板只负责显示阶段 / 进度 / 错误并抛事件；Portable 与 unknown 上层不传 appUpdate，
 * 必须完全看不到应用内更新入口（只保留原来的手动下载）。
 */
describe("UpdateNoticePanel 应用内更新（R190）", () => {
  beforeEach(() => {
    mocks.renderReleaseMarkdown.mockClear();
    mocks.locale.value = "zh";
  });

  afterEach(() => {
    document.body.innerHTML = "";
  });

  function snapshot(overrides: Record<string, unknown> = {}) {
    return {
      stage: "available",
      receivedBytes: 0,
      totalBytes: null,
      version: "0.6.3",
      message: null,
      ...overrides,
    };
  }

  it("没有 appUpdate（Portable / unknown）时不渲染应用内更新区，主按钮仍是手动更新", async () => {
    const wrapper = mountPanel({});
    expect(panelEl().querySelector(".vup-app")).toBeNull();
    const primaries = panelEl().querySelectorAll(".vup-actions .primary");
    expect(primaries).toHaveLength(1);
    expect(primaries[0].textContent).toContain("update.updateNow");

    await clickEl(primaries[0]);
    expect(wrapper.emitted("updateNow")).toHaveLength(1);
    expect(wrapper.emitted("appUpdate")).toBeUndefined();
  });

  it("installed 且有可安装版本：出现应用内更新按钮，手动入口降为次要并改名", async () => {
    const wrapper = mountPanel({ appUpdate: snapshot(), appUpdateReady: true });
    const el = panelEl();
    const actions = el.querySelectorAll(".vup-actions button");
    expect(actions).toHaveLength(3);

    // 第一个是稍后提醒，第二个是应用内更新，第三个是手动下载
    expect(actions[0].textContent).toContain("update.later");
    expect(actions[1].textContent).toContain("update.autoStart");
    expect(actions[2].textContent).toContain("update.autoManual");
    expect(el.querySelector(".vup-app-hint")).not.toBeNull();

    await clickEl(actions[1]);
    expect(wrapper.emitted("appUpdate")).toHaveLength(1);
    await clickEl(actions[2]);
    expect(wrapper.emitted("updateNow")).toHaveLength(1);
  });

  it("appUpdateReady=false 时按钮禁用（后端仍在忙 / 未确认可安装）", () => {
    mountPanel({ appUpdate: snapshot(), appUpdateReady: false });
    const btn = panelEl().querySelectorAll(".vup-actions .primary")[0] as HTMLButtonElement;
    expect(btn.disabled).toBe(true);
  });

  it("下载中显示真实百分比与进度条", () => {
    mountPanel({
      appUpdate: snapshot({ stage: "downloading", receivedBytes: 524288, totalBytes: 2097152 }),
      appUpdateReady: false,
    });
    const el = panelEl();
    expect(el.querySelector(".vup-app-stage")!.textContent).toContain("update.autoDownloading");
    const bar = el.querySelector(".vup-bar") as HTMLElement;
    expect(bar.getAttribute("aria-valuenow")).toBe("25");
    expect(el.querySelector(".vup-app-bytes")!.textContent).toContain("update.autoProgress");
  });

  it("总大小未知时不显示百分比与进度条，只报已下载量", () => {
    mountPanel({
      appUpdate: snapshot({ stage: "downloading", receivedBytes: 1024, totalBytes: null }),
      appUpdateReady: false,
    });
    const el = panelEl();
    expect(el.querySelector(".vup-bar")).toBeNull();
    expect(el.querySelector(".vup-app-bytes")!.textContent).toContain(
      "update.autoProgressUnknown",
    );
  });

  it("验签失败展示可读错误并保留重试入口，不出现原始错误码前缀", () => {
    mountPanel({
      appUpdate: snapshot({
        stage: "failed",
        message: 'aoe2mm:err:update.signatureInvalid:{"error":"signature mismatch"}',
      }),
      appUpdateReady: true,
    });
    const el = panelEl();
    const err = el.querySelector(".vup-app-error")!;
    expect(err.textContent!.length).toBeGreaterThan(0);
    expect(err.textContent).not.toContain("aoe2mm:err:");
    expect(el.querySelector(".vup-app-stage")!.textContent).toContain("update.autoFailed");
    expect(el.querySelectorAll(".vup-actions .primary")[0].textContent).toContain(
      "update.autoRetry",
    );
  });

  it("下载 / 验签阶段提供取消按钮并抛 appCancel（文案是取消安装而不是停止下载）", async () => {
    const wrapper = mountPanel({
      appUpdate: snapshot({ stage: "downloading", receivedBytes: 10, totalBytes: 100 }),
      appUpdateReady: false,
    });
    const cancelBtn = panelEl().querySelector(".vup-app-actions button")!;
    expect(cancelBtn.textContent).toContain("update.autoCancel");
    await clickEl(cancelBtn);
    expect(wrapper.emitted("appCancel")).toHaveLength(1);
  });

  it("安装阶段没有可点的更新按钮，也不提供取消", () => {
    mountPanel({ appUpdate: snapshot({ stage: "installing" }), appUpdateReady: true });
    const el = panelEl();
    expect(el.querySelector(".vup-app-stage")!.textContent).toContain("update.autoInstalling");
    expect(el.querySelector(".vup-app-actions")).toBeNull();
    // 只剩手动下载这一个 primary，且已被禁用（安装器正在启动，避免误导）
    const primaries = el.querySelectorAll(".vup-actions .primary");
    expect(primaries).toHaveLength(1);
    expect((primaries[0] as HTMLButtonElement).disabled).toBe(true);
  });

  /**
   * R220 / R225：下载完成 + 验签通过后展示安装包位置，由用户决定「立即安装」或自行运行。
   * 面板与设置页共用同一快照：同一 pending 必须给出同一组按钮。
   */
  describe("下载完成（R220 / R225）", () => {
    const pending = {
      version: "0.6.4",
      fileName: "aoe2mm-update-0.6.4-setup.exe",
      path: "C:\\Users\\x\\AppData\\Roaming\\com.aoe2.modmanager\\update_pending\\aoe2mm-update-0.6.4-setup.exe",
      sizeBytes: 3_695_212,
      downloadedAt: 1_700_000_000_000,
    };

    it("显示下载完成、签名通过、文件名与真实路径，按钮是立即安装 / 打开文件夹", () => {
      mountPanel({
        appUpdate: snapshot({ stage: "readyToInstall", version: "0.6.4", pending }),
        appUpdateReady: true,
      });
      const el = panelEl();
      expect(el.querySelector(".vup-app-stage")!.textContent).toContain("update.downloadedTitle");
      const text = el.textContent ?? "";
      expect(text).toContain("update.downloadedVerified");
      expect(text).toContain("update.autoReadyDetail");
      expect(text).toContain("update.packageFile");
      expect(text).toContain("update.packagePath");
      // 路径单独一行渲染，样式允许长路径换行（面板的 t 桩不展开具名参数）
      expect(el.querySelector(".vup-app-path")!.textContent).toContain("update.packagePath");

      const buttons = Array.from(el.querySelectorAll(".vup-app-actions button"));
      const labels = buttons.map((b) => b.textContent ?? "");
      expect(labels.some((l) => l.includes("update.autoInstallNow"))).toBe(true);
      expect(labels.some((l) => l.includes("update.openFolder"))).toBe(true);
      // R225：「稍后安装」不再存在
      expect(text).not.toContain("update.autoInstallLater");
      // 下载完成不再显示底部下载按钮组，避免重复下载
      expect(el.querySelector(".vup-actions")).toBeNull();
    });

    it("立即安装抛 appInstall，打开目录抛 appReveal，都不触发下载", async () => {
      const wrapper = mountPanel({
        appUpdate: snapshot({ stage: "readyToInstall", version: "0.6.4", pending }),
        appUpdateReady: true,
      });
      const buttons = Array.from(
        panelEl().querySelectorAll(".vup-app-actions button"),
      ) as HTMLButtonElement[];
      const installNow = buttons.find((b) => b.textContent!.includes("update.autoInstallNow"))!;
      const openFolder = buttons.find((b) => b.textContent!.includes("update.openFolder"))!;

      await clickEl(installNow);
      expect(wrapper.emitted("appInstall")).toHaveLength(1);
      expect(wrapper.emitted("appUpdate")).toBeUndefined();

      await clickEl(openFolder);
      expect(wrapper.emitted("appReveal")).toHaveLength(1);
      expect(wrapper.emitted("appInstall")).toHaveLength(1);
    });
  });
});

/**
 * R210：测试构建里通知的版本 / 日志来自 updater 清单（0.6.3 → 0.6.5）。
 * 面板本身不判断数据源，这里确认它如实显示清单版本，并且主按钮把点击交回控制器。
 */
describe("UpdateNoticePanel 清单来源的更新（R210）", () => {
  beforeEach(() => {
    mocks.renderReleaseMarkdown.mockClear();
    mocks.locale.value = "zh";
  });

  afterEach(() => {
    document.body.innerHTML = "";
  });

  it("标题显示清单版本 0.6.5，已安装版本仍是 0.6.3", () => {
    mountPanel({
      version: "0.6.5",
      currentVersion: "0.6.3",
      releaseName: "v0.6.5",
      notes: "## v0.6.5 - 本地测试通道\n\n- 验证更新链路。\n",
      releaseUrl: "https://github.com/Einsteinband/AoE2-Mod-Manager/releases",
    });
    const el = panelEl();
    expect(el.querySelector(".vup-version")!.textContent).toContain("0.6.5");
    expect(el.textContent).toContain("update.currentVersion");
    // 清单日志原样交给渲染层，不被 GitHub 通知覆盖
    expect(mocks.renderReleaseMarkdown).toHaveBeenCalledWith(
      expect.stringContaining("验证更新链路"),
    );
  });

  it("清单版本可安装时，点击应用内更新抛 appUpdate 交由控制器去下载", async () => {
    const wrapper = mountPanel({
      version: "0.6.5",
      currentVersion: "0.6.3",
      appUpdate: {
        stage: "available",
        receivedBytes: 0,
        totalBytes: null,
        version: "0.6.5",
        message: null,
      },
      appUpdateReady: true,
    });
    const actions = panelEl().querySelectorAll(".vup-actions button");
    expect(actions).toHaveLength(3);
    expect((actions[1] as HTMLButtonElement).disabled).toBe(false);
    await clickEl(actions[1]);
    expect(wrapper.emitted("appUpdate")).toHaveLength(1);
  });
});
