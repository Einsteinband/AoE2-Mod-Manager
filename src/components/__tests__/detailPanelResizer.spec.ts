/**
 * 详情面板拖动分隔线：结构契约 + 拖动 / 键盘 / 持久化 / 卸载清理的行为回归。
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
import { detailPanelWidth, setDetailPanelWidth, DETAIL_PANEL_MAX_WIDTH, DETAIL_PANEL_MIN_WIDTH } from "../../composables/detailPanelWidth";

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

function mountShell() {
  return mount(PageShell, {
    slots: {
      sidebar: "<div class=\"fake-sidebar\" />",
      content: "<div class=\"fake-content\" />",
      detail: "<div class=\"fake-detail\" />",
    },
  });
}

describe("详情面板分隔线：结构契约", () => {
  it("分隔线是绝对定位浮层，不新增网格列，三栏定义保持原样", () => {
    expect(pageShellSource).toContain("grid-template-columns:");
    expect(pageShellSource).toContain("var(--layout-sidebar-width, 216px)");
    expect(pageShellSource).toContain("minmax(var(--layout-content-min-width, 320px), 1fr)");
    expect(pageShellSource).toContain("var(--layout-detail-width, 372px)");
    expect(pageShellSource).toContain(".detail-resizer {");
    expect(pageShellSource).toContain("right: calc(var(--layout-detail-width, 372px) - 10px);");
    expect(pageShellSource).toContain(".panel-resizer {");
    expect(pageShellSource).toContain("position: absolute;");
    expect(pageShellSource).toContain("cursor: col-resize;");
  });

  it("提供无障碍语义与键盘等价入口", () => {
    expect(pageShellSource).toContain('role="separator"');
    expect(pageShellSource).toContain('aria-orientation="vertical"');
    expect(pageShellSource).toContain(':aria-label="t(\'detailPanel.resizeHandle\')"');
    expect(pageShellSource).toContain(":aria-valuenow=");
    expect(pageShellSource).toContain(":aria-valuemin=");
    expect(pageShellSource).toContain(":aria-valuemax=");
    expect(pageShellSource).toContain("tabindex=\"0\"");
    expect(pageShellSource).toContain("@keydown=");
  });

  it("拖动状态在 pointerup / pointercancel / 失焦 / 卸载时都会清理", () => {
    for (const event of ["pointerup", "pointercancel", "blur"]) {
      expect(pageShellSource).toContain(`window.addEventListener("${event}", endDrag);`);
      expect(pageShellSource).toContain(`window.removeEventListener("${event}", endDrag);`);
    }
    expect(pageShellSource).toContain("onBeforeUnmount(");
    expect(pageShellSource).toContain("detachDragListeners();");
    expect(pageShellSource).toContain("setDragCursor(false);");
  });

  it("窗口尺寸变化时重新测量可用宽度（ResizeObserver + resize 兜底）", () => {
    expect(pageShellSource).toContain("new ResizeObserver(");
    expect(pageShellSource).toContain('window.addEventListener("resize", measureLayout);');
    expect(pageShellSource).toContain("fitDetailPanelWidth");
  });
});

describe("详情面板分隔线：行为", () => {
  beforeEach(() => {
    window.localStorage.clear();
    setDetailPanelWidth(372);
  });

  it("渲染分隔线并暴露当前宽度", async () => {
    const wrapper = mountShell();
    const handle = wrapper.find(".detail-resizer");
    expect(handle.exists()).toBe(true);
    expect(handle.attributes("aria-orientation")).toBe("vertical");
    expect(handle.attributes("tabindex")).toBe("0");
    expect(handle.attributes("aria-valuenow")).toBe("372");
    wrapper.unmount();
  });

  it("向左拖动加宽、向右拖动收窄，松手后写入 localStorage", async () => {
    const wrapper = mountShell();
    const handle = wrapper.find(".detail-resizer");
    dispatchPointer("pointerdown", 500, handle.element);
    await nextTick();

    dispatchPointer("pointermove", 460);
    await nextTick();
    expect(detailPanelWidth.value).toBe(412);
    expect(handle.attributes("aria-valuenow")).toBe("412");

    dispatchPointer("pointermove", 540);
    await nextTick();
    expect(detailPanelWidth.value).toBe(332);

    dispatchPointer("pointerup", 540);
    await nextTick();
    expect(window.localStorage.getItem("aoe2mm.detailPanelWidth")).toBe("332");
    expect(wrapper.find(".detail-resizer").classes()).not.toContain("is-dragging");
    wrapper.unmount();
  });

  it("拖动不会突破最小 / 最大宽度", async () => {
    const wrapper = mountShell();
    const handle = wrapper.find(".detail-resizer");
    dispatchPointer("pointerdown", 500, handle.element);
    await nextTick();

    dispatchPointer("pointermove", 2000);
    await nextTick();
    expect(detailPanelWidth.value).toBe(DETAIL_PANEL_MIN_WIDTH);

    dispatchPointer("pointermove", -2000);
    await nextTick();
    expect(detailPanelWidth.value).toBe(DETAIL_PANEL_MAX_WIDTH);

    dispatchPointer("pointercancel", 0);
    wrapper.unmount();
  });

  it("键盘左右方向键等价调整，并即时持久化", async () => {
    const wrapper = mountShell();
    const handle = wrapper.find(".detail-resizer");

    await handle.trigger("keydown", { key: "ArrowLeft" });
    expect(detailPanelWidth.value).toBe(388);
    expect(window.localStorage.getItem("aoe2mm.detailPanelWidth")).toBe("388");

    await handle.trigger("keydown", { key: "ArrowRight" });
    expect(detailPanelWidth.value).toBe(372);

    await handle.trigger("keydown", { key: "Enter" });
    expect(detailPanelWidth.value).toBe(372);
    wrapper.unmount();
  });

  it("首次拖动（此前没有任何偏好）从当前实际宽度起步，并在拖动后才覆盖 CSS 变量", async () => {
    setDetailPanelWidth(null);
    const wrapper = mountShell();
    expect(wrapper.find(".body-grid").attributes("style") ?? "").not.toContain("--layout-detail-width");

    const handle = wrapper.find(".detail-resizer");
    dispatchPointer("pointerdown", 500, handle.element);
    await nextTick();
    dispatchPointer("pointermove", 460);
    await nextTick();

    expect(detailPanelWidth.value).toBe(412);
    expect(wrapper.find(".body-grid").attributes("style")).toContain("--layout-detail-width: 412px");
    dispatchPointer("pointerup", 460);
    wrapper.unmount();
  });

  it("组件卸载后拖动监听全部解除，不残留拖动状态", async () => {
    const wrapper = mountShell();
    const handle = wrapper.find(".detail-resizer");
    dispatchPointer("pointerdown", 500, handle.element);
    await nextTick();
    const mountedWidth = detailPanelWidth.value;

    wrapper.unmount();
    dispatchPointer("pointermove", 400);
    await nextTick();

    expect(detailPanelWidth.value).toBe(mountedWidth);
    expect(document.body.style.cursor).toBe("");
    expect(document.body.style.userSelect).toBe("");
  });
});
