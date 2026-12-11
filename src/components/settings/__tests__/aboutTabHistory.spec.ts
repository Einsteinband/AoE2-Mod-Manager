import { beforeEach, describe, expect, it, vi } from "vitest";
import { flushPromises, mount } from "@vue/test-utils";
import { checkUpdate, fetchGithubReleases, openExternalUrl } from "../../../api";
import { releaseHistory } from "../../../releaseHistory";
import { releaseHistoryLang } from "../../../releaseHistoryLang";
import AboutTab from "../AboutTab.vue";

/**
 * 关于页「更新历史」改为内置数据后的行为测试（B 级）
 *
 * 这里刻意用真实的 RELEASE_NOTES.md（经 Vite ?raw 进入模块），只把网络类 API 换成桩：
 * 断言的是「展开后看到的是本地归档」+「全程没有调用 GitHub 接口」，
 * 不是用 mock 出来的 Release 列表伪造成功。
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
    appVersion: vi.fn(async () => "0.5.2"),
    checkUpdate: vi.fn(),
    diagnosticsInfo: vi.fn(),
    openExternalUrl: vi.fn(async () => undefined),
    openLogsDir: vi.fn(async () => "C:/logs"),
    fetchGithubReleases: vi.fn(),
  };
});

function historyToggle(wrapper: ReturnType<typeof mount>) {
  const button = wrapper.findAll("button").find((b) => b.text().includes("settings.changelogShow"));
  if (!button) throw new Error("history toggle not found");
  return button;
}

async function mountWithHistoryOpen() {
  const wrapper = mount(AboutTab);
  await flushPromises();
  await historyToggle(wrapper).trigger("click");
  await flushPromises();
  return wrapper;
}

describe("关于页更新历史（内置数据）", () => {
  beforeEach(() => {
    vi.mocked(fetchGithubReleases).mockClear();
    vi.mocked(openExternalUrl).mockClear();
    // R205：语言偏好是模块级共享状态，用例之间必须还原，否则会串味
    releaseHistoryLang.value = null;
    window.localStorage.clear();
  });

  it("展开即显示随包构建的归档，不请求 GitHub", async () => {
    const wrapper = await mountWithHistoryOpen();

    expect(fetchGithubReleases).not.toHaveBeenCalled();

    const items = wrapper.findAll(".release-history-item");
    expect(items.length).toBe(releaseHistory.length);
    expect(items[0].text()).toContain(releaseHistory[0].tagName);
    expect(items[0].text()).toContain(releaseHistory[0].publishedAt);
    // 正文按原 Markdown 渲染成 HTML，而不是纯文本堆在一起
    expect(items[0].find(".release-notes").html()).toContain("<ul>");
    expect(items[0].find(".release-notes").html()).toContain("<strong>");
  });

  it("多个版本按从新到旧排列，版本号/日期/正文都在", async () => {
    const wrapper = await mountWithHistoryOpen();
    const items = wrapper.findAll(".release-history-item");

    const shownVersions = items.map((item) => item.find(".release-history-version").text());
    expect(shownVersions).toEqual(releaseHistory.map((entry) => `v${entry.version}`));

    items.forEach((item, index) => {
      expect(item.find(".release-history-date").text()).toBe(releaseHistory[index].publishedAt);
      expect(item.find(".release-notes").exists()).toBe(true);
    });

    // 最早的版本也在，历史没有被截断成最近几条
    expect(shownVersions).toContain("v0.1.0");
    expect(shownVersions.length).toBeGreaterThanOrEqual(20);
  });

  it("语言可切换：同一时间只显示一种语言，两个方向的正文都来自同一份归档", async () => {
    const wrapper = await mountWithHistoryOpen();
    expect(wrapper.find(".release-history").attributes("data-lang")).toBe("zh");
    const zhHtml = wrapper.findAll(".release-history-item")[0].find(".release-notes").html();

    const enButton = wrapper
      .findAll(".release-history-lang-btn")
      .find((b) => b.text().includes("update.langEn"));
    if (!enButton) throw new Error("english button not found");
    await enButton.trigger("click");
    await flushPromises();

    expect(wrapper.find(".release-history").attributes("data-lang")).toBe("en");
    const enHtml = wrapper.findAll(".release-history-item")[0].find(".release-notes").html();
    // 语言切换换的是同一段内容的不同语言版本，不是换版本
    expect(enHtml).not.toBe(zhHtml);
    expect(enHtml.length).toBeGreaterThan(0);
    expect(wrapper.findAll(".release-history-item").length).toBe(releaseHistory.length);
  });

  it("断网状态下仍然完整显示（展开不依赖网络）", async () => {
    Object.defineProperty(window.navigator, "onLine", { configurable: true, get: () => false });
    try {
      const wrapper = await mountWithHistoryOpen();
      expect(fetchGithubReleases).not.toHaveBeenCalled();
      expect(wrapper.findAll(".release-history-item").length).toBeGreaterThanOrEqual(20);
    } finally {
      Object.defineProperty(window.navigator, "onLine", { configurable: true, get: () => true });
    }
  });

  it("再次点击可以收起", async () => {
    const wrapper = await mountWithHistoryOpen();
    const toggle = wrapper
      .findAll("button")
      .find((b) => b.text().includes("settings.changelogHide"));
    if (!toggle) throw new Error("collapse button not found");
    await toggle.trigger("click");
    await flushPromises();
    expect(wrapper.find(".about-history").exists()).toBe(false);
    expect(wrapper.findAll(".release-history-item")).toHaveLength(0);
  });

  it("仓库与 Issues 等外部链接仍然走 openExternalUrl", async () => {
    const wrapper = mount(AboutTab);
    await flushPromises();

    const links = wrapper.findAll(".about-link").filter((b) => b.text().includes("github.com"));
    expect(links.length).toBeGreaterThan(0);
    await links[0].trigger("click");
    await flushPromises();
    expect(openExternalUrl).toHaveBeenCalledWith("https://github.com/Einsteinband/AoE2-Mod-Manager");
  });

  // R207：检查更新只做检查，不再自动拉起浏览器（旧断言编码的正是 R206 记录的缺陷）
  it("在线检查更新仍然可用，有更新时只展示结果、不自动跳 Release 页面", async () => {
    vi.mocked(checkUpdate).mockResolvedValue({
      currentVersion: "0.5.2",
      latestVersion: "0.6.0",
      hasUpdate: true,
      releaseUrl: "https://github.com/Einsteinband/AoE2-Mod-Manager/releases/tag/v0.6.0",
      releaseName: "v0.6.0",
      publishedAt: "2026-12-01T00:00:00Z",
      notes: null,
    });

    const wrapper = mount(AboutTab);
    await flushPromises();

    const checkButton = wrapper.findAll("button").find((b) => b.text().includes("settings.checkUpdate"));
    if (!checkButton) throw new Error("check button not found");
    await checkButton.trigger("click");
    await flushPromises();

    expect(checkUpdate).toHaveBeenCalledTimes(1);
    expect(openExternalUrl).not.toHaveBeenCalled();
    expect(wrapper.text()).toContain("settings.found");
    // 手动入口仍然保留：只有用户主动点它才打开外链
    expect(wrapper.findAll("button").some((b) => b.text().includes("settings.openRelease"))).toBe(true);
    // 更新历史与这条路互不影响：本地归档仍在
    expect(releaseHistory.length).toBeGreaterThan(0);
  });
});
