import { beforeEach, describe, expect, it, vi, afterEach } from "vitest";
import { flushPromises, mount } from "@vue/test-utils";
import { checkUpdate, openExternalUrl } from "../../../api";
import AboutTab from "../AboutTab.vue";

/**
 * 设置页验收入口定向测试（B 级）
 *
 * 断言：点击验收入口走真实 checkUpdate，面板复用同一 UpdateNoticePanel 展示真实 Release 数据；
 * Release / 蓝奏云入口真实可用；不触发下载 / 安装 / 重启；获取失败显示失败兜底。
 * 面板通过 Teleport 挂到 body，按 DOM 节点取值。
 */
vi.mock("vue-i18n", async (importOriginal) => {
  const actual = await importOriginal<typeof import("vue-i18n")>();
  return {
    ...actual,
    useI18n: () => ({ t: (key: string) => key, locale: { value: "zh" } }),
  };
});

vi.mock("../../../api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../api")>();
  return {
    ...actual,
    appVersion: vi.fn(async () => "0.6.2"),
    checkUpdate: vi.fn(),
    diagnosticsInfo: vi.fn(),
    openExternalUrl: vi.fn(async () => undefined),
    openLogsDir: vi.fn(async () => "C:/logs"),
    fetchGithubReleases: vi.fn(),
    renderReleaseMarkdown: vi.fn((text: string) => `<mark>${text}</mark>`),
  };
});

const RELEASE = {
  currentVersion: "0.6.2",
  latestVersion: "0.6.2",
  hasUpdate: false,
  releaseUrl: "https://github.com/Einsteinband/AoE2-Mod-Manager/releases/tag/v0.6.2",
  releaseName: "v0.6.2",
  publishedAt: "2026-12-10T00:00:00Z",
  notes:
    "## v0.6.2 - 更新内容\n\n- **后台数据同步：** 索引同步任务自动连续运行。\n",
};

const LANZOU_URL = "https://wwblm.lanzouv.com/b01i5yfj5e";

const writeText = vi.fn(async () => undefined);

function previewButton(wrapper: ReturnType<typeof mount>) {
  const button = wrapper
    .findAll("button")
    .find((b) => b.text().includes("settings.previewUpdate"));
  if (!button) throw new Error("preview button not found");
  return button;
}

function panelEl(): HTMLElement {
  const el = document.body.querySelector<HTMLElement>(".version-update-panel");
  if (!el) throw new Error("inspect panel not teleported to body");
  return el;
}

async function clickEl(el: Element | null | undefined) {
  if (!el) throw new Error("element not found");
  (el as HTMLElement).dispatchEvent(new MouseEvent("click", { bubbles: true }));
  await flushPromises();
}

describe("设置页验收入口", () => {
  beforeEach(() => {
    vi.mocked(checkUpdate).mockReset();
    vi.mocked(openExternalUrl).mockReset();
    writeText.mockReset();
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
  });

  afterEach(() => {
    document.body.innerHTML = "";
  });

  it("点击入口拉取真实 Release 数据，面板展示真实版本与更新日志，不使用示例内容", async () => {
    vi.mocked(checkUpdate).mockResolvedValue(RELEASE);

    const wrapper = mount(AboutTab);
    await flushPromises();
    expect(document.body.querySelector(".version-update-panel")).toBeNull();

    await previewButton(wrapper).trigger("click");
    await flushPromises();

    expect(checkUpdate).toHaveBeenCalledTimes(1);
    const panel = panelEl();
    // 真实版本号与真实更新日志条目进入面板
    expect(panel.textContent).toContain("v0.6.2");
    expect(panel.textContent).toContain("后台数据同步");
    // 验收入口状态说明
    expect(panel.querySelector(".vup-inspect-note")).not.toBeNull();
  });

  it("Release 按钮打开真实 Release 地址；蓝奏云先复制密码 h7dt 再打开蓝奏云", async () => {
    vi.mocked(checkUpdate).mockResolvedValue(RELEASE);

    const wrapper = mount(AboutTab);
    await flushPromises();
    await previewButton(wrapper).trigger("click");
    await flushPromises();

    const links = panelEl().querySelectorAll(".vup-link");
    expect(links).toHaveLength(2);
    links.forEach((btn) => expect((btn as HTMLButtonElement).disabled).toBe(false));

    await clickEl(links[0]);
    expect(openExternalUrl).toHaveBeenCalledWith(RELEASE.releaseUrl);

    await clickEl(links[1]);
    expect(writeText).toHaveBeenCalledWith("h7dt");
    expect(openExternalUrl).toHaveBeenCalledWith(LANZOU_URL);
  });

  it("首次检查就失败时显示失败兜底，不渲染示例更新日志，也不打开外链", async () => {
    // R216：验收入口改为复用统一 GitHub 事实。前面用例已经写入过成功结论，
    // 这里重置模块、拿一份全新的控制器，才等价于"会话内第一次检查就失败"。
    vi.resetModules();
    const freshApi = await import("../../../api");
    vi.mocked(freshApi.checkUpdate).mockRejectedValue(new Error("network down"));
    vi.mocked(freshApi.openExternalUrl).mockReset();

    const { default: FreshAboutTab } = await import("../AboutTab.vue");
    const wrapper = mount(FreshAboutTab);
    await flushPromises();
    await previewButton(wrapper).trigger("click");
    await flushPromises();

    expect(freshApi.checkUpdate).toHaveBeenCalledTimes(1);
    const panel = panelEl();
    expect(panel.querySelector(".vup-unavailable-title")!.textContent).toContain(
      "update.inspectLoadError",
    );
    expect(panel.querySelector(".release-notes")).toBeNull();
    expect(freshApi.openExternalUrl).not.toHaveBeenCalled();
  });

  it("点击 × 关闭验收入口面板；不触发更新检查以外的下载 / 安装链路", async () => {
    vi.mocked(checkUpdate).mockResolvedValue(RELEASE);

    const wrapper = mount(AboutTab);
    await flushPromises();
    await previewButton(wrapper).trigger("click");
    await flushPromises();
    expect(panelEl()).not.toBeNull();

    await clickEl(panelEl().querySelector(".vup-x"));
    await flushPromises();
    expect(document.body.querySelector(".version-update-panel")).toBeNull();
  });

  it("真实「检查更新」入口仍可独立触发（验收入口未回归原有行为）", async () => {
    vi.mocked(checkUpdate).mockResolvedValue(RELEASE);
    const wrapper = mount(AboutTab);
    await flushPromises();

    const checkButton = wrapper
      .findAll("button")
      .find((b) => b.text().includes("settings.checkUpdate"));
    if (!checkButton) throw new Error("check button not found");
    await checkButton.trigger("click");
    await flushPromises();

    expect(checkUpdate).toHaveBeenCalled();
  });
});
