/**
 * 左侧筛选栏拖动分隔线：结构契约 + 拖动 / 键盘 / 持久化 / 左右竞争约束 / 清理行为。
 */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { mount } from "@vue/test-utils";
import { nextTick } from "vue";

vi.mock("vue-i18n", () => ({
  useI18n: () => ({ t: (key: string) => key }),
}));

import PageShell from "../layout/PageShell.vue";
import {
  SIDEBAR_MAX_WIDTH,
  SIDEBAR_MIN_WIDTH,
  setSidebarWidth,
  sidebarWidth,
} from "../../composables/sidebarWidth";
import { detailPanelWidth, setDetailPanelWidth } from "../../composables/detailPanelWidth";

const pageShellSource = readFileSync(join("src", "components", "layout", "PageShell.vue"), "utf8");

/** jsdom 没有 PointerEvent 构造器：用普通 Event 补上处理函数真正读取的字段 */
function dispatchPointer(type: string, clientX: number, target: EventTarget = window) {
  const event = new Event(type, { bubbles: true }) as Event & {
    clientX: number;
    button: number;
    pointerId: number;
  };
  event.clientX = clientX;
  event.button = 0;
  event.pointerId = 1;
  target.dispatchEvent(event);
  return event;
}

/** jsdom 不做真实布局：手工给出容器宽度后再触发一次重测 */
async function setGridWidth(wrapper: ReturnType<typeof mountShell>, width: number) {
  Object.defineProperty(wrapper.find(".body-grid").element, "clientWidth", {
    configurable: true,
    value: width,
  });
  window.dispatchEvent(new Event("resize"));
  await nextTick();
}

function mountShell() {
  return mount(PageShell, {
    slots: {
      sidebar: '<div class="fake-sidebar" />',
      content: '<div class="fake-content" />',
      detail: '<div class="fake-detail" />',
    },
  });
}

describe("左侧栏分隔线：结构契约", () => {
  it("贴着筛选栏右边缘，热区落在主内容内边距里，不新增网格列", () => {
    expect(pageShellSource).toContain(".sidebar-resizer {");
    expect(pageShellSource).toContain("left: calc(var(--layout-sidebar-width, 216px));");
    expect(pageShellSource).toContain(".panel-resizer {");
    expect(pageShellSource).toContain("position: absolute;");
    expect(pageShellSource).toContain("width: 10px;");
  });

  it("与详情面板分隔线共用同一套握把视觉与拖动反馈", () => {
    expect(pageShellSource).toContain(".panel-resizer-grip {");
    expect(pageShellSource).toContain(".panel-resizer.is-dragging .panel-resizer-grip {");
    expect(pageShellSource).toContain("background: var(--gold-bright);");
  });

  it("提供无障碍语义、键盘入口与独立可访问名称", () => {
    expect(pageShellSource).toContain("role=\"separator\"");
    expect(pageShellSource).toContain("aria-orientation=\"vertical\"");
    expect(pageShellSource).toContain("t('sidebar.resizeHandle')");
    expect(pageShellSource).toContain("t('detailPanel.resizeHandle')");
    expect(pageShellSource).toContain(":aria-valuenow=");
    expect(pageShellSource).toContain(":aria-valuemin=");
    expect(pageShellSource).toContain(":aria-valuemax=");
    expect(pageShellSource).toContain("tabindex=\"0\"");
  });

  it("pointerup / pointercancel / 失焦 / 卸载都会解除监听并复位光标", () => {
    for (const event of ["pointerup", "pointercancel", "blur"]) {
      expect(pageShellSource).toContain(`window.addEventListener("${event}", endDrag);`);
      expect(pageShellSource).toContain(`window.removeEventListener("${event}", endDrag);`);
    }
    expect(pageShellSource).toContain("detachDragListeners();");
    expect(pageShellSource).toContain("setDragCursor(false);");
  });
});

describe("左侧栏分隔线：行为", () => {
  beforeEach(() => {
    window.localStorage.clear();
    setSidebarWidth(null);
    setDetailPanelWidth(null);
    document.body.style.cursor = "";
    document.body.style.userSelect = "";
  });

  it("默认状态下保持断点布局，不写 inline 宽度", () => {
    const wrapper = mountShell();
    const handle = wrapper.find(".sidebar-resizer");
    const gridStyle = wrapper.find(".body-grid").attributes("style") ?? "";

    expect(handle.attributes("aria-valuenow")).toBe("216");
    expect(gridStyle).not.toContain("--layout-sidebar-width");
    wrapper.unmount();
  });

  it("首次拖动从实际显示宽度开始，拖动后写入 inline 变量并落盘", async () => {
    const wrapper = mountShell();
    const handle = wrapper.find(".sidebar-resizer");

    dispatchPointer("pointerdown", 500, handle.element);
    await nextTick();

    dispatchPointer("pointermove", 460);
    await nextTick();
    expect(sidebarWidth.value).toBe(256);
    expect(handle.attributes("aria-valuenow")).toBe("256");
    expect(wrapper.find(".body-grid").attributes("style")).toContain("--layout-sidebar-width: 256px");

    dispatchPointer("pointerup", 460);
    await nextTick();
    expect(window.localStorage.getItem("aoe2mm.sidebarWidth")).toBe("256");
    wrapper.unmount();
  });

  it("拖动不会突破最小 / 最大宽度", async () => {
    const wrapper = mountShell();
    const handle = wrapper.find(".sidebar-resizer");

    dispatchPointer("pointerdown", 500, handle.element);
    await nextTick();

    dispatchPointer("pointermove", 2000);
    await nextTick();
    expect(sidebarWidth.value).toBe(SIDEBAR_MIN_WIDTH);

    dispatchPointer("pointermove", -2000);
    await nextTick();
    expect(sidebarWidth.value).toBe(SIDEBAR_MAX_WIDTH);

    dispatchPointer("pointercancel", 0);
    await nextTick();
    expect(window.localStorage.getItem("aoe2mm.sidebarWidth")).toBe(String(SIDEBAR_MAX_WIDTH));
    wrapper.unmount();
  });

  it("键盘左右方向键等价调整并即时持久化", async () => {
    const wrapper = mountShell();
    const handle = wrapper.find(".sidebar-resizer");

    await handle.trigger("keydown", { key: "ArrowLeft" });
    expect(sidebarWidth.value).toBe(232);
    expect(window.localStorage.getItem("aoe2mm.sidebarWidth")).toBe("232");

    await handle.trigger("keydown", { key: "ArrowRight" });
    expect(sidebarWidth.value).toBe(216);

    await handle.trigger("keydown", { key: "Enter" });
    expect(sidebarWidth.value).toBe(216);
    wrapper.unmount();
  });

  it("调整左侧栏不会改写详情面板宽度与它的存储键", async () => {
    setDetailPanelWidth(520);
    const wrapper = mountShell();
    const handle = wrapper.find(".sidebar-resizer");

    await handle.trigger("keydown", { key: "ArrowLeft" });
    await handle.trigger("keydown", { key: "ArrowLeft" });

    expect(sidebarWidth.value).toBe(248);
    expect(detailPanelWidth.value).toBe(520);
    expect(window.localStorage.getItem("aoe2mm.detailPanelWidth")).toBeNull();
    expect(wrapper.find(".detail-resizer").attributes("aria-valuenow")).toBe("520");
    wrapper.unmount();
  });

  it("窗口变窄时两侧同时收紧、不溢出；变宽后恢复用户偏好", async () => {
    setSidebarWidth(320);
    setDetailPanelWidth(600);
    const wrapper = mountShell();

    await setGridWidth(wrapper, 1300);
    expect(wrapper.find(".sidebar-resizer").attributes("aria-valuenow")).toBe("320");
    expect(wrapper.find(".detail-resizer").attributes("aria-valuenow")).toBe("600");

    await setGridWidth(wrapper, 900);
    const narrowSidebar = Number(wrapper.find(".sidebar-resizer").attributes("aria-valuenow"));
    const narrowDetail = Number(wrapper.find(".detail-resizer").attributes("aria-valuenow"));
    expect(narrowDetail).toBeLessThanOrEqual(600);
    expect(narrowSidebar + narrowDetail).toBeLessThanOrEqual(900 - 320);

    await setGridWidth(wrapper, 1300);
    expect(wrapper.find(".sidebar-resizer").attributes("aria-valuenow")).toBe("320");
    expect(wrapper.find(".detail-resizer").attributes("aria-valuenow")).toBe("600");
    wrapper.unmount();
  });

  it("只有左侧栏被拖宽时，详情栏让位但不越过内容最小宽", async () => {
    setSidebarWidth(320);
    const wrapper = mountShell();
    await setGridWidth(wrapper, 900);

    const detailNow = Number(wrapper.find(".detail-resizer").attributes("aria-valuenow"));
    const sidebarNow = Number(wrapper.find(".sidebar-resizer").attributes("aria-valuenow"));
    const gridStyle = wrapper.find(".body-grid").attributes("style") ?? "";

    expect(sidebarNow).toBe(320);
    expect(detailNow).toBeLessThan(372);
    expect(sidebarNow + detailNow).toBeLessThanOrEqual(900 - 320);
    // 详情栏被挤窄时必须真正写回变量，否则网格仍按断点宽度溢出
    expect(gridStyle).toContain("--layout-detail-width");
    wrapper.unmount();
  });

  it("pointercancel / 窗口失焦结束拖动，之后移动指针不再改宽度", async () => {
    const wrapper = mountShell();
    const handle = wrapper.find(".sidebar-resizer");

    dispatchPointer("pointerdown", 500, handle.element);
    await nextTick();
    expect(wrapper.find(".sidebar-resizer").classes()).toContain("is-dragging");
    expect(document.body.style.cursor).toBe("col-resize");

    dispatchPointer("pointercancel", 460);
    await nextTick();
    expect(wrapper.find(".sidebar-resizer").classes()).not.toContain("is-dragging");
    expect(document.body.style.cursor).toBe("");
    const afterCancel = sidebarWidth.value;

    dispatchPointer("pointermove", 300);
    await nextTick();
    expect(sidebarWidth.value).toBe(afterCancel);

    dispatchPointer("pointerdown", 500, handle.element);
    await nextTick();
    window.dispatchEvent(new Event("blur"));
    await nextTick();
    expect(wrapper.find(".sidebar-resizer").classes()).not.toContain("is-dragging");
    expect(document.body.style.cursor).toBe("");
    expect(document.body.style.userSelect).toBe("");
    wrapper.unmount();
  });

  it("组件卸载后不留监听与拖动状态", async () => {
    const wrapper = mountShell();
    const handle = wrapper.find(".sidebar-resizer");
    dispatchPointer("pointerdown", 500, handle.element);
    await nextTick();
    const mountedWidth = sidebarWidth.value;

    wrapper.unmount();
    dispatchPointer("pointermove", 400);
    await nextTick();

    expect(sidebarWidth.value).toBe(mountedWidth);
    expect(document.body.style.cursor).toBe("");
    expect(document.body.style.userSelect).toBe("");
  });
});
