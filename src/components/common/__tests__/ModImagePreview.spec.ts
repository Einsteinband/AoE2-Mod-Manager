import { describe, expect, it, vi } from "vitest";
import { mount } from "@vue/test-utils";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import ModImagePreview from "../ModImagePreview.vue";

vi.mock("vue-i18n", () => ({
  useI18n: () => ({ t: (key: string) => key }),
}));

function mountPreview(overrides: Record<string, unknown> = {}) {
  return mount(ModImagePreview, {
    props: { url: "asset://localhost/cover.png", ...overrides },
  });
}

function pointerEvent(type: string, clientX = 0, clientY = 0, button = 0) {
  const event = new MouseEvent(type, { bubbles: true, cancelable: true });
  Object.defineProperty(event, "clientX", { value: clientX });
  Object.defineProperty(event, "clientY", { value: clientY });
  Object.defineProperty(event, "button", { value: button });
  return event;
}

function parseTransform(wrapper: ReturnType<typeof mountPreview>) {
  const style = wrapper.find("img").attributes("style") ?? "";
  const scale = Number(style.match(/scale\(([^)]+)\)/)?.[1] ?? 1);
  const translate = style.match(/translate3d\(([-\d.]+)px, ([-\d.]+)px, (?:0|0px)\)/);
  return {
    scale,
    x: Number(translate?.[1] ?? 0),
    y: Number(translate?.[2] ?? 0),
  };
}

describe("ModImagePreview: 打开时的图片身份锁定", () => {
  const A = "asset://localhost/a.png";
  const B = "asset://localhost/b.png";
  const C = "asset://localhost/c.png";

  it("预览期间图集顺序变化：当前大图不跟着下标跳，只跟随同一张图的新位置", async () => {
    const wrapper = mountPreview({ url: B, images: [A, B, C], startIndex: 1 });
    expect(wrapper.find("img").attributes("src")).toBe(B);

    await wrapper.setProps({ images: [C, A, B] });

    expect(wrapper.find("img").attributes("src")).toBe(B);
    // 锚点跟随到新位置（下标 2），下一张回到列表开头的 C
    await wrapper.find(".preview-arrow-right").trigger("click");
    expect(wrapper.find("img").attributes("src")).toBe(C);
  });

  it("当前图的地址被后台映射成新地址（同一张图回填缓存）：不替换正在看的大图", async () => {
    const wrapper = mountPreview({ url: B, images: [A, B, C], startIndex: 1 });

    await wrapper.setProps({ images: [A, "asset://localhost/b-cached.png", C] });

    expect(wrapper.find("img").attributes("src")).toBe(B);
    // 导航游标仍停在原来的位置（下标 1），右箭头走到下标 2
    await wrapper.find(".preview-arrow-right").trigger("click");
    expect(wrapper.find("img").attributes("src")).toBe(C);
  });

  it("预览期间图集被整批替换：仍显示打开时选定的那张，后台更新不换图", async () => {
    const wrapper = mountPreview({ url: B, images: [A, B, C], startIndex: 1 });

    const X = "asset://localhost/x.png";
    const Y = "asset://localhost/y.png";
    await wrapper.setProps({ images: [X, Y] });

    expect(wrapper.find("img").attributes("src")).toBe(B);
  });

  it("用户切换后，后续图集变化仍以新选中的身份为锚点", async () => {
    const wrapper = mountPreview({ url: A, images: [A, B, C] });

    await wrapper.find(".preview-arrow-right").trigger("click");
    expect(wrapper.find("img").attributes("src")).toBe(B);

    await wrapper.setProps({ images: [B, A, C] });
    expect(wrapper.find("img").attributes("src")).toBe(B);

    // 顺序变了仍按身份推进：B 后面是 A
    await wrapper.find(".preview-arrow-right").trigger("click");
    expect(wrapper.find("img").attributes("src")).toBe(A);
  });
});

describe("ModImagePreview", () => {
  it("renders the current cached URL, close control and interaction hint", () => {
    const wrapper = mountPreview();

    const img = wrapper.find("img");
    expect(img.exists()).toBe(true);
    expect(img.attributes("src")).toBe("asset://localhost/cover.png");
    expect(wrapper.find('[aria-label="detail.imagePreviewClose"]').exists()).toBe(true);
    expect(wrapper.find(".image-preview-hint").text()).toBe("detail.imagePreviewHint");
  });

  it("closes with Escape", async () => {
    const wrapper = mountPreview();
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));

    expect(wrapper.emitted("close")).toHaveLength(1);
  });

  it("closes from the backdrop and close button, but not from clicking the image", async () => {
    const wrapper = mountPreview();

    await wrapper.find("img").trigger("click");
    expect(wrapper.emitted("close")).toBeFalsy();

    await wrapper.find(".image-preview-close").trigger("click");
    expect(wrapper.emitted("close")).toHaveLength(1);

    await wrapper.unmount();
    const backdropWrapper = mountPreview();
    await backdropWrapper.find(".image-preview").trigger("click");
    expect(backdropWrapper.emitted("close")).toHaveLength(1);
  });

  it("zooms around clamped limits without exceeding 0.5x or 5x", async () => {
    const wrapper = mountPreview();

    for (let i = 0; i < 30; i += 1) {
      await wrapper.find("img").trigger("wheel", { deltaY: -120 });
    }
    let position = parseTransform(wrapper);
    expect(position.scale).toBeCloseTo(5, 10);
    expect(position.x).toBeCloseTo(0, 10);
    expect(position.y).toBeCloseTo(0, 10);

    for (let i = 0; i < 30; i += 1) {
      await wrapper.find("img").trigger("wheel", { deltaY: 120 });
    }
    position = parseTransform(wrapper);
    expect(position.scale).toBeCloseTo(0.5, 10);
    expect(position.x).toBeCloseTo(0, 10);
    expect(position.y).toBeCloseTo(0, 10);
  });

  it("keeps the preview center fixed when zooming after a drag", async () => {
    const wrapper = mountPreview();
    const img = wrapper.find("img");

    img.element.dispatchEvent(pointerEvent("pointerdown", 10, 10, 0));
    window.dispatchEvent(pointerEvent("pointermove", 28, 25));
    window.dispatchEvent(pointerEvent("pointerup"));
    await wrapper.vm.$nextTick();

    await img.trigger("wheel", { deltaY: -120 });

    const position = parseTransform(wrapper);
    expect(position.scale).toBeCloseTo(1.16, 10);
    expect(position.x).toBeCloseTo(18 * 1.16, 10);
    expect(position.y).toBeCloseTo(15 * 1.16, 10);
  });

  it("drags the image with the left button and stops after pointer release", async () => {
    const wrapper = mountPreview();
    const img = wrapper.find("img");

    img.element.dispatchEvent(pointerEvent("pointerdown", 10, 10, 0));
    window.dispatchEvent(pointerEvent("pointermove", 32, 25));
    await wrapper.vm.$nextTick();

    let position = parseTransform(wrapper);
    expect(position.x).toBe(22);
    expect(position.y).toBe(15);

    window.dispatchEvent(pointerEvent("pointerup"));
    window.dispatchEvent(pointerEvent("pointermove", 60, 80));
    await wrapper.vm.$nextTick();

    position = parseTransform(wrapper);
    expect(position.x).toBe(22);
    expect(position.y).toBe(15);
  });

  it("starts from the default fit scale and position when reopened", async () => {
    const first = mountPreview();
    const firstImage = first.find("img");
    await firstImage.trigger("wheel", { deltaY: -120 });
    firstImage.element.dispatchEvent(pointerEvent("pointerdown", 0, 0, 0));
    window.dispatchEvent(pointerEvent("pointermove", 18, 9));
    window.dispatchEvent(pointerEvent("pointerup"));
    first.unmount();

    const reopened = mountPreview();
    const position = parseTransform(reopened);
    expect(position.scale).toBeCloseTo(1, 10);
    expect(position.x).toBe(0);
    expect(position.y).toBe(0);
  });

  it("hides navigation arrows and counter in single-image mode", () => {
    const wrapper = mountPreview();

    expect(wrapper.find(".preview-arrow").exists()).toBe(false);
    expect(wrapper.find(".preview-count").exists()).toBe(false);
  });

  it("shows arrows and counter when multiple images are provided", () => {
    const wrapper = mountPreview({
      images: ["asset://localhost/a.png", "asset://localhost/b.png", "asset://localhost/c.png"],
    });

    const arrows = wrapper.findAll(".preview-arrow");
    expect(arrows).toHaveLength(2);
    expect(wrapper.find(".preview-count").exists()).toBe(true);
    expect(wrapper.find("img").attributes("src")).toBe("asset://localhost/a.png");
  });

  it("advances to the next image on the right arrow without closing the preview", async () => {
    const wrapper = mountPreview({
      images: ["asset://localhost/a.png", "asset://localhost/b.png", "asset://localhost/c.png"],
    });

    await wrapper.find(".preview-arrow-right").trigger("click");
    expect(wrapper.find("img").attributes("src")).toBe("asset://localhost/b.png");
    expect(wrapper.emitted("close")).toBeFalsy();
  });

  it("wraps from the first image back to the last on the left arrow", async () => {
    const wrapper = mountPreview({
      images: ["asset://localhost/a.png", "asset://localhost/b.png", "asset://localhost/c.png"],
    });

    await wrapper.find(".preview-arrow-left").trigger("click");
    expect(wrapper.find("img").attributes("src")).toBe("asset://localhost/c.png");
  });

  it("wraps from the last image back to the first on the right arrow", async () => {
    const wrapper = mountPreview({
      url: "asset://localhost/c.png",
      images: ["asset://localhost/a.png", "asset://localhost/b.png", "asset://localhost/c.png"],
      startIndex: 2,
    });

    expect(wrapper.find("img").attributes("src")).toBe("asset://localhost/c.png");
    await wrapper.find(".preview-arrow-right").trigger("click");
    expect(wrapper.find("img").attributes("src")).toBe("asset://localhost/a.png");
  });

  it("navigates with ArrowRight / ArrowLeft keys and keeps Escape closing", async () => {
    const wrapper = mountPreview({
      images: ["asset://localhost/a.png", "asset://localhost/b.png", "asset://localhost/c.png"],
    });

    window.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight" }));
    await wrapper.vm.$nextTick();
    expect(wrapper.find("img").attributes("src")).toBe("asset://localhost/b.png");

    window.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft" }));
    await wrapper.vm.$nextTick();
    expect(wrapper.find("img").attributes("src")).toBe("asset://localhost/a.png");

    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    expect(wrapper.emitted("close")).toHaveLength(1);
  });

  it("does not duplicate the global keydown listener after unmount", () => {
    const wrapper = mountPreview({
      images: ["asset://localhost/a.png", "asset://localhost/b.png"],
    });
    wrapper.unmount();

    // 卸载后再发方向键 / Escape 不应再触发组件事件（监听已清理）
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight" }));
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    expect(wrapper.emitted("close")).toBeFalsy();
  });

  it("keeps navigation hit areas free of inline transform so they do not shift on press", () => {
    const wrapper = mountPreview({
      images: ["asset://localhost/a.png", "asset://localhost/b.png", "asset://localhost/c.png"],
    });

    for (const arrow of wrapper.findAll(".preview-arrow")) {
      expect((arrow.element as HTMLElement).style.transform).toBe("");
    }
  });

  it("does not close when the pointer started on a navigation arrow and releases over the backdrop", async () => {
    const wrapper = mountPreview({
      images: ["asset://localhost/a.png", "asset://localhost/b.png", "asset://localhost/c.png"],
    });

    await wrapper.find(".preview-arrow-right").trigger("pointerdown");
    await wrapper.find(".image-preview").trigger("click");

    expect(wrapper.emitted("close")).toBeFalsy();
    expect(wrapper.find("img").exists()).toBe(true);
  });

  it("fades the navigation after idle and reappears immediately on mousemove", async () => {
    vi.useFakeTimers();
    try {
      const wrapper = mountPreview({
        images: ["asset://localhost/a.png", "asset://localhost/b.png", "asset://localhost/c.png"],
      });
      const left = wrapper.find(".preview-arrow-left");

      expect(left.classes()).not.toContain("is-hidden");

      vi.advanceTimersByTime(1600);
      await wrapper.vm.$nextTick();
      expect(left.classes()).toContain("is-hidden");

      await wrapper.find(".image-preview").trigger("mousemove");
      expect(left.classes()).not.toContain("is-hidden");
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps the navigation visible while hovering an arrow through the idle delay", async () => {
    vi.useFakeTimers();
    try {
      const wrapper = mountPreview({
        images: ["asset://localhost/a.png", "asset://localhost/b.png", "asset://localhost/c.png"],
      });

      await wrapper.find(".preview-arrow-left").trigger("mouseenter");
      vi.advanceTimersByTime(1600);
      await wrapper.vm.$nextTick();

      expect(wrapper.find(".preview-arrow-left").classes()).not.toContain("is-hidden");
    } finally {
      vi.useRealTimers();
    }
  });

  it("cleans up the fade timer on unmount", () => {
    const wrapper = mountPreview({
      images: ["asset://localhost/a.png", "asset://localhost/b.png"],
    });
    wrapper.unmount();

    // 卸载后推进剩余定时器，不应再触发组件状态更新或关闭事件
    vi.useFakeTimers();
    try {
      vi.advanceTimersByTime(3200);
    } finally {
      vi.useRealTimers();
    }
    expect(wrapper.emitted("close")).toBeFalsy();
  });

  // Issue #3：X 曾落在右侧「下一页」80px 命中区内（箭头 z-index 更高），被遮住点不到。
  // 不测实际像素，只在源码层守住「多图模式下 X 的水平内缩 > 箭头命中区宽度」这条不变量。
  it("keeps the close button outside the right arrow hit area", () => {
    // 与 cardToggleSettings.spec 一致：以仓库根为基准读源码（vitest 的工作目录即项目根）
    const source = readFileSync(join("src", "components", "common", "ModImagePreview.vue"), "utf8");

    const arrowWidth = Number(
      source.match(/\.preview-arrow,[\s\S]*?width:\s*(\d+)px/)?.[1] ?? NaN,
    );
    const closeRule =
      source.match(/\.image-preview-close\.with-arrows\s*\{([\s\S]*?)\}/)?.[1] ?? "";
    const closeRight = closeRule.match(/right:\s*calc\(\s*(\d+)px\s*\+\s*(\d+)px\s*\)/);

    expect(arrowWidth).toBe(80);
    expect(closeRight).not.toBeNull();
    const offset = Number(closeRight![1]) + Number(closeRight![2]);
    // 内缩量严格大于箭头命中区宽度：任何窗口尺寸下两者都不重叠
    expect(offset).toBeGreaterThan(arrowWidth);
  });

  it("moves the close button only in multi-image mode", async () => {
    const single = mountPreview();
    expect(single.find(".image-preview-close").classes()).not.toContain("with-arrows");

    const multi = mountPreview({
      images: ["asset://localhost/a.png", "asset://localhost/b.png"],
    });
    expect(multi.find(".image-preview-close").classes()).toContain("with-arrows");
  });
});
