import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { mount } from "@vue/test-utils";
import { nextTick } from "vue";
import ReleaseHistoryList from "../ReleaseHistoryList.vue";
import { parseReleaseHistory, resolveReleaseHistoryFocus } from "../../releaseHistory";
import { releaseHistoryLang, RELEASE_HISTORY_LANG_KEY } from "../../releaseHistoryLang";

const mocks = vi.hoisted(() => ({
  renderReleaseMarkdown: vi.fn((text: string) => `<p>${text}</p>`),
  locale: { value: "zh" as string },
}));

/** 只替换 useI18n：`t` 回显 key（带参数），`locale` 由用例控制 */
vi.mock("vue-i18n", async (importOriginal) => {
  const actual = await importOriginal<typeof import("vue-i18n")>();
  return {
    ...actual,
    useI18n: () => ({
      t: (key: string, params?: Record<string, unknown>) =>
        params ? `${key}|${JSON.stringify(params)}` : key,
      locale: mocks.locale,
    }),
  };
});

vi.mock("../../api", () => ({
  renderReleaseMarkdown: mocks.renderReleaseMarkdown,
}));

/** 三段历史：最新版本、带旧式自由二级标题的版本、只有单一语言的版本 */
const RAW = `# v0.6.4 — 2026-12-20

## v0.6.4 - What's New

- **Dual Lang EN 064:** English body of 0.6.4.

## v0.6.4 - 更新内容

- **双语文案 064：** 0.6.4 的中文正文。

---

# v0.6.3 — 2026-12-11 — v0.6.3 - Big Update

## v0.6.3 - What's New

- **Dual Lang EN 063:** English body of 0.6.3.

## v0.6.3 - 更新内容

- **双语文案 063：** 0.6.3 的中文正文。

---

# v0.3.4 — 2026-10-31

## v0.3.4 — UI & UX Revolution

- **Legacy EN block:** old style English heading.

## v0.3.4 — 视觉与体验大革命

- **旧中文段落：** 旧式自由标题的中文。

---

# v0.2.0 — 2026-10-29

## What's Changed in v0.2.0

- **EN only:** no Chinese section here.
`;

const entries = parseReleaseHistory(RAW);

function mountList(props: Record<string, unknown> = {}) {
  return mount(ReleaseHistoryList, {
    props: { entries, ...props },
    attachTo: document.body,
  });
}

function rootOf(wrapper: ReturnType<typeof mountList>): HTMLElement {
  return wrapper.element as HTMLElement;
}

function itemsOf(wrapper: ReturnType<typeof mountList>): HTMLElement[] {
  return Array.from(rootOf(wrapper).querySelectorAll<HTMLElement>(".release-history-item"));
}

function clickLang(wrapper: ReturnType<typeof mountList>, index: number) {
  const buttons = rootOf(wrapper).querySelectorAll<HTMLButtonElement>(".release-history-lang-btn");
  buttons[index].dispatchEvent(new MouseEvent("click", { bubbles: true }));
}

describe("R205 更新历史解析", () => {
  it("识别所有版本且按文件顺序从新到旧", () => {
    expect(entries.map((e) => e.version)).toEqual(["0.6.4", "0.6.3", "0.3.4", "0.2.0"]);
  });

  it("二级标题（What's New / 更新内容）不会被当成独立版本", () => {
    const onlyOne = parseReleaseHistory(`# v0.6.3 — 2026-12-11

## v0.6.3 - What's New

- en

## v0.6.3 - 更新内容

- zh
`);
    expect(onlyOne).toHaveLength(1);
    expect(onlyOne[0].version).toBe("0.6.3");
  });

  it("兼容一级标题里的可选 Release 标题与旧式自由二级标题", () => {
    const v063 = entries.find((e) => e.version === "0.6.3")!;
    expect(v063.name).toBe("v0.6.3 - Big Update");
    expect(v063.publishedAt).toBe("2026-12-11");
    const legacy = entries.find((e) => e.version === "0.3.4")!;
    expect(legacy.body).toContain("Legacy EN block");
    expect(legacy.body).toContain("旧中文段落");
  });

  it("同一版本的中英文不会被算成两个版本，也不会混进别的版本", () => {
    const v064 = entries.find((e) => e.version === "0.6.4")!;
    expect(v064.body).toContain("Dual Lang EN 064");
    expect(v064.body).toContain("双语文案 064");
    expect(v064.body).not.toContain("063");
  });

  it("定位当前版本：命中 / 未命中回退到最新", () => {
    expect(resolveReleaseHistoryFocus(entries, "v0.6.3")).toMatchObject({
      index: 1,
      version: "0.6.3",
      fallback: false,
    });
    expect(resolveReleaseHistoryFocus(entries, "9.9.9")).toMatchObject({
      index: 0,
      version: "0.6.4",
      fallback: true,
    });
    expect(resolveReleaseHistoryFocus([], "0.6.4")).toMatchObject({ index: -1, fallback: true });
  });

  it("异常格式不会抛错（只有标题没有正文）", () => {
    const broken = parseReleaseHistory("# v1.0.0 — 2026-01-01\n");
    expect(broken).toHaveLength(1);
    expect(broken[0].body).toBe("");
  });
});

describe("R205 更新历史列表：语言切换", () => {
  beforeEach(() => {
    mocks.locale.value = "zh";
    releaseHistoryLang.value = null;
    window.localStorage.clear();
    mocks.renderReleaseMarkdown.mockClear();
  });

  afterEach(() => {
    document.body.innerHTML = "";
  });

  it("默认跟随界面语言：中文界面只渲染中文段落", () => {
    const wrapper = mountList();
    const text = rootOf(wrapper).textContent ?? "";
    expect(text).toContain("双语文案 064");
    expect(text).not.toContain("Dual Lang EN 064");
    expect(rootOf(wrapper).getAttribute("data-lang")).toBe("zh");
  });

  it("英文界面默认英文段落", () => {
    mocks.locale.value = "en";
    const wrapper = mountList();
    const text = rootOf(wrapper).textContent ?? "";
    expect(text).toContain("Dual Lang EN 064");
    expect(text).not.toContain("双语文案 064");
    expect(rootOf(wrapper).getAttribute("data-lang")).toBe("en");
  });

  it("切换后同一时间只显示一种语言，并写入偏好", async () => {
    const wrapper = mountList();
    clickLang(wrapper, 1);
    await nextTick();

    const text = rootOf(wrapper).textContent ?? "";
    expect(text).toContain("Dual Lang EN 064");
    expect(text).not.toContain("双语文案 064");
    expect(window.localStorage.getItem(RELEASE_HISTORY_LANG_KEY)).toBe("en");
    // 切回中文
    clickLang(wrapper, 0);
    await nextTick();
    expect(rootOf(wrapper).textContent ?? "").toContain("双语文案 064");
    expect(window.localStorage.getItem(RELEASE_HISTORY_LANG_KEY)).toBe("zh");
  });

  it("重新打开（重新挂载）恢复上次选择，即使界面语言不同", async () => {
    const first = mountList();
    clickLang(first, 1);
    await nextTick();
    first.unmount();

    mocks.locale.value = "zh";
    const second = mountList();
    expect(rootOf(second).getAttribute("data-lang")).toBe("en");
    expect(rootOf(second).textContent ?? "").toContain("Dual Lang EN 064");
  });

  it("设置页与安装后弹窗共用同一份语言偏好（两个实例实时同步）", async () => {
    mocks.locale.value = "zh";
    const settings = mountList();
    const dialog = mountList({ focusVersion: "0.6.4", scrollable: true, showFocusFallback: true });

    clickLang(settings, 1);
    await nextTick();
    await nextTick();

    expect(rootOf(settings).getAttribute("data-lang")).toBe("en");
    expect(rootOf(dialog).getAttribute("data-lang")).toBe("en");
    expect(rootOf(dialog).textContent ?? "").toContain("Dual Lang EN 064");
  });

  it("某个版本缺所选语言时回退另一种语言并给出提示", async () => {
    const wrapper = mountList({ entries: entries.filter((e) => e.version === "0.2.0") });
    clickLang(wrapper, 0); // zh
    await nextTick();
    const text = rootOf(wrapper).textContent ?? "";
    expect(text).toContain("EN only");
    expect(text).toContain("update.fallbackOther");
  });
});

describe("R205 更新历史列表：定位与完整浏览", () => {
  beforeEach(() => {
    mocks.locale.value = "zh";
    releaseHistoryLang.value = null;
    window.localStorage.clear();
  });

  afterEach(() => {
    document.body.innerHTML = "";
  });

  it("渲染全部历史，不止当前版本", () => {
    const wrapper = mountList();
    const items = itemsOf(wrapper);
    expect(items).toHaveLength(entries.length);
    expect(items.map((el) => el.getAttribute("data-release-version"))).toEqual([
      "0.6.4",
      "0.6.3",
      "0.3.4",
      "0.2.0",
    ]);
  });

  it("安装 v0.6.3 后定位到 v0.6.3，并标记为本次安装", () => {
    const wrapper = mountList({ focusVersion: "0.6.3", scrollable: true, showFocusFallback: true });
    const items = itemsOf(wrapper);
    expect(items[1].classList.contains("is-focused")).toBe(true);
    expect(items[0].classList.contains("is-focused")).toBe(false);
    expect(items[1].textContent).toContain("releaseHistory.current");
    expect(rootOf(wrapper).getAttribute("data-focus-fallback")).toBe("false");
  });

  it("安装 v0.6.4 后定位到 v0.6.4", () => {
    const wrapper = mountList({ focusVersion: "0.6.4", scrollable: true, showFocusFallback: true });
    expect(itemsOf(wrapper)[0].classList.contains("is-focused")).toBe(true);
    expect(itemsOf(wrapper)[1].classList.contains("is-focused")).toBe(false);
  });

  it("当前版本不在历史里时回退到最新版本并给出说明", () => {
    const wrapper = mountList({ focusVersion: "9.9.9", scrollable: true, showFocusFallback: true });
    expect(rootOf(wrapper).getAttribute("data-focus-fallback")).toBe("true");
    expect(rootOf(wrapper).textContent ?? "").toContain("releaseHistory.missingVersion");
    // 不把任何一条误标成「本次安装」，界面上仍停在最新一条
    expect(itemsOf(wrapper).every((el) => !el.classList.contains("is-focused"))).toBe(true);
  });

  it("切换语言后仍停在同一个版本（定位标记不丢）", async () => {
    const wrapper = mountList({ focusVersion: "0.6.3", scrollable: true, showFocusFallback: true });
    clickLang(wrapper, 1);
    await nextTick();
    await nextTick();
    expect(rootOf(wrapper).getAttribute("data-lang")).toBe("en");
    expect(itemsOf(wrapper)[1].classList.contains("is-focused")).toBe(true);
    expect(itemsOf(wrapper)[1].textContent).toContain("Dual Lang EN 063");
  });

  it("设置页模式不做自动滚动（不抢外层页面的滚动位置）", async () => {
    const wrapper = mountList({ focusVersion: "0.6.3" });
    await nextTick();
    expect(rootOf(wrapper).scrollTop).toBe(0);
    expect(rootOf(wrapper).className).not.toContain("release-history--scroll");
  });
});
