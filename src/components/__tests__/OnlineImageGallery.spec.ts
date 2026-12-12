import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { mount } from "@vue/test-utils";
import OnlineImageGallery from "../online/OnlineImageGallery.vue";

vi.mock("vue-i18n", () => ({
  useI18n: () => ({ t: (key: string) => key }),
}));

const A = "https://cdn.example/a.jpeg";
const B = "https://cdn.example/b.jpeg";
const C = "https://cdn.example/c.jpeg";

function mountGallery(images: string[]) {
  return mount(OnlineImageGallery, {
    props: { images, alt: "alt" },
    slots: {
      placeholder: '<div class="no-cover-box">missing</div>',
    },
  });
}

describe("OnlineImageGallery: 媒体区域结构", () => {
  it("0 图：占位图渲染，缩略图栏容器保留但无缩略图按钮", () => {
    const wrapper = mountGallery([]);
    expect(wrapper.find(".no-cover-box").exists()).toBe(true);
    expect(wrapper.find(".gallery-thumbs").exists()).toBe(true);
    expect(wrapper.findAll(".gallery-thumb")).toHaveLength(0);
    expect(wrapper.find(".gallery-arrow").exists()).toBe(false);
  });

  it("1 图：主图渲染，栏位保留并显示一张正常亮度、靠左排列的当前图缩略图；不显示箭头 / 圆点 / 计数", () => {
    const wrapper = mountGallery([A]);
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(A);
    const strip = wrapper.find(".gallery-thumbs");
    expect(strip.exists()).toBe(true);
    expect(strip.classes()).toContain("is-single");

    const thumbs = wrapper.findAll(".gallery-thumb");
    expect(thumbs).toHaveLength(1);
    expect(thumbs[0].classes()).toContain("is-single");
    expect(wrapper.find(".gallery-arrow").exists()).toBe(false);
    expect(wrapper.find(".gallery-dots").exists()).toBe(false);
    expect(wrapper.find(".gallery-count").exists()).toBe(false);
  });

  it("单图与多图共用同一缩略图栏容器与栏高，单图从左侧起始、不单独居中布局", () => {
    const single = mountGallery([A]);
    const multi = mountGallery([A, B, C]);
    const singleStrip = single.find(".gallery-thumbs");
    const multiStrip = multi.find(".gallery-thumbs");
    expect(singleStrip.exists()).toBe(true);
    expect(multiStrip.exists()).toBe(true);
    // 单图保留 is-single 弱交互标记；栏起点与多图一致（flex-start），不挂居中内联样式
    expect((singleStrip.element as HTMLElement).style.justifyContent).toBeFalsy();
    expect((multiStrip.element as HTMLElement).style.justifyContent).toBeFalsy();
  });

  it("多图缩略图栏为左对齐横向滚动容器，不带单图居中态", () => {
    const multi = mountGallery([A, B, C]);
    expect(multi.find(".gallery-thumbs").classes()).not.toContain("is-single");
    expect(multi.find(".gallery-thumbs").exists()).toBe(true);
  });

  it("2 / 5 图：缩略图栏常驻渲染，数量与去重后有效图片一致；主图只渲染当前一张", () => {
    const two = mountGallery([A, B]);
    expect(two.findAll(".gallery-thumb")).toHaveLength(2);
    expect(two.findAll("img.detail-cover")).toHaveLength(1);

    const five = mountGallery([A, B, C, A, B]);
    // 去重后 3 张
    expect(five.findAll(".gallery-thumb")).toHaveLength(3);
    expect(five.findAll("img.detail-cover")).toHaveLength(1);
  });

  it("单图与多图都使用同一缩略图栏容器，不存在多图时才创建的导航区", () => {
    const single = mountGallery([A]);
    const multi = mountGallery([A, B, C]);
    expect(single.find(".gallery-thumbs").exists()).toBe(true);
    expect(multi.find(".gallery-thumbs").exists()).toBe(true);
    // 旧轮播遗留的圆点 / 数字计数不再存在
    expect(multi.find(".gallery-dots").exists()).toBe(false);
    expect(multi.find(".gallery-count").exists()).toBe(false);
  });
});

describe("OnlineImageGallery: 缩略图与箭头导航", () => {
  it("当前缩略图带 active 态；点击缩略图切换主图并发出 update:current", async () => {
    const wrapper = mountGallery([A, B, C]);
    const thumbs = wrapper.findAll(".gallery-thumb");
    expect(thumbs[0].classes()).toContain("active");

    await thumbs[1].trigger("click");
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(B);
    expect(wrapper.findAll(".gallery-thumb")[1].classes()).toContain("active");
    const currentEvents = wrapper.emitted("update:current");
    expect(currentEvents?.[currentEvents.length - 1]).toEqual([B]);
  });

  it("点击缩略图 1→2→3→1 循环切换，主图与选中态始终同步", async () => {
    const wrapper = mountGallery([A, B, C]);
    const thumbs = wrapper.findAll(".gallery-thumb");

    await thumbs[1].trigger("click");
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(B);
    expect(thumbs[1].classes()).toContain("active");

    await thumbs[2].trigger("click");
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(C);
    expect(wrapper.findAll(".gallery-thumb")[2].classes()).toContain("active");

    await thumbs[0].trigger("click");
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(A);
    expect(wrapper.findAll(".gallery-thumb")[0].classes()).toContain("active");
  });

  it("右箭头切换后主图与当前缩略图选中态同步", async () => {
    const wrapper = mountGallery([A, B, C]);
    await wrapper.find(".gallery-main").trigger("mouseenter");
    await wrapper.find(".gallery-arrow-right").trigger("click");

    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(B);
    const thumbs = wrapper.findAll(".gallery-thumb");
    expect(thumbs[0].classes()).not.toContain("active");
    expect(thumbs[1].classes()).toContain("active");
  });

  it("左箭头循环切回上一张，选中缩略图同步", async () => {
    const wrapper = mountGallery([A, B, C]);
    await wrapper.find(".gallery-main").trigger("mouseenter");
    await wrapper.find(".gallery-arrow-left").trigger("click");

    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(C);
    const thumbs = wrapper.findAll(".gallery-thumb");
    expect(thumbs[2].classes()).toContain("active");
  });

  it("箭头点击不冒泡到主图预览；点击主图仍触发 preview", async () => {
    const wrapper = mountGallery([A, B]);
    await wrapper.find("img.detail-cover").trigger("click");
    expect(wrapper.emitted("preview")).toHaveLength(1);

    await wrapper.find(".gallery-main").trigger("mouseenter");
    await wrapper.find(".gallery-arrow-left").trigger("click");
    expect(wrapper.emitted("preview")).toHaveLength(1);
  });

  it("当前图加载失败自动跳到下一张；可用只剩 1 张时回到单图缩略图（靠左），全失败落占位", async () => {
    const wrapper = mountGallery([A, B]);
    const img = () => wrapper.find("img.detail-cover");

    await img().trigger("error");
    expect(img().attributes("src")).toBe(B);
    const thumbs = wrapper.findAll(".gallery-thumb");
    expect(thumbs).toHaveLength(1);
    expect(thumbs[0].classes()).toContain("is-single");

    await img().trigger("error");
    expect(img().exists()).toBe(false);
    expect(wrapper.find(".no-cover-box").exists()).toBe(true);
    expect(wrapper.emitted("all-failed")).toBeTruthy();
  });
});

describe("OnlineImageGallery: 图集重建时的选择稳定性", () => {
  it("父级把同一批 URL 重算成新数组（内容未变）：保留当前选中，不跳回第一张", async () => {
    const wrapper = mountGallery([A, B, C]);
    await wrapper.findAll(".gallery-thumb")[2].trigger("click");
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(C);

    // 详情刷新 / 列表 patch 会让父级返回一个内容相同的新数组
    await wrapper.setProps({ images: [A, B, C] });

    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(C);
    expect(wrapper.findAll(".gallery-thumb")[2].classes()).toContain("active");
  });

  it("图集顺序重建：按 URL 身份找回当前图，不因下标含义变化切到别的图", async () => {
    const wrapper = mountGallery([A, B, C]);
    await wrapper.findAll(".gallery-thumb")[2].trigger("click");

    await wrapper.setProps({ images: [C, A, B] });

    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(C);
    expect(wrapper.findAll(".gallery-thumb")[0].classes()).toContain("active");
  });

  it("图集真的换成另一批图（当前图已不存在）：回到第一张，不留死选中", async () => {
    const wrapper = mountGallery([A, B, C]);
    await wrapper.findAll(".gallery-thumb")[2].trigger("click");

    const X = "https://cdn.example/x.jpeg";
    const Y = "https://cdn.example/y.jpeg";
    await wrapper.setProps({ images: [X, Y] });

    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(X);
    expect(wrapper.findAll(".gallery-thumb")[0].classes()).toContain("active");
  });

  it("缓存回填（远程 → 本地 asset）不改当前选中图，换模组重建才归零", async () => {
    const wrapper = mount(OnlineImageGallery, {
      props: { images: [A, B, C], alt: "alt", sourceMap: {}, checkedUrls: [] },
      slots: { placeholder: '<div class="no-cover-box">missing</div>' },
    });
    await wrapper.findAll(".gallery-thumb")[1].trigger("click");

    await wrapper.setProps({
      sourceMap: { [A]: "asset://a", [B]: "asset://b", [C]: "asset://c" },
      checkedUrls: [A, B, C],
    });
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe("asset://b");
    expect(wrapper.findAll(".gallery-thumb")[1].classes()).toContain("active");

    const Z = "https://cdn.example/z.jpeg";
    await wrapper.setProps({ images: [Z], checkedUrls: [A, B, C, Z] });
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(Z);
  });
});

describe("OnlineImageGallery: 预览覆盖层解耦", () => {
  it("覆盖层元素随预览区存在，但默认隐藏；仅预览区 hover 才显现", async () => {
    const wrapper = mountGallery([A, B]);
    const overlay = wrapper.find(".cover-hover");
    expect(overlay.exists()).toBe(true);
    expect(overlay.classes()).not.toContain("visible");

    await wrapper.find(".preview-zone").trigger("mouseenter");
    expect(overlay.classes()).toContain("visible");

    await wrapper.find(".preview-zone").trigger("mouseleave");
    expect(overlay.classes()).not.toContain("visible");
  });

  it("点击缩略图切换后不残留持久预览提示状态", async () => {
    const wrapper = mountGallery([A, B, C]);
    await wrapper.findAll(".gallery-thumb")[2].trigger("click");
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(C);
    expect(wrapper.find(".cover-hover").classes()).not.toContain("visible");
  });
});

describe("OnlineImageGallery: 预览区与左右箭头 hover 解耦", () => {
  it("hover 箭头不连带触发大图预览覆盖层", async () => {
    const wrapper = mountGallery([A, B, C]);
    await wrapper.find(".gallery-main").trigger("mouseenter");
    const left = wrapper.find(".gallery-arrow-left");
    const right = wrapper.find(".gallery-arrow-right");
    expect(left.exists()).toBe(true);
    expect(right.exists()).toBe(true);

    await left.trigger("mouseenter");
    expect(wrapper.find(".cover-hover").classes()).not.toContain("visible");
  });

  it("离开主图区域同时收起预览覆盖层，不残留 hover 态", async () => {
    const wrapper = mountGallery([A, B]);
    await wrapper.find(".preview-zone").trigger("mouseenter");
    expect(wrapper.find(".cover-hover").classes()).toContain("visible");

    await wrapper.find(".gallery-main").trigger("mouseleave");
    expect(wrapper.find(".cover-hover").classes()).not.toContain("visible");
  });
});

describe("OnlineImageGallery: 缩略图栏滚轮横滚（统一平滑跟随）", () => {
  let rafQueue: FrameRequestCallback[] = [];
  let rafId = 0;
  let realRaf: typeof requestAnimationFrame;
  let realCancel: typeof cancelAnimationFrame;

  beforeEach(() => {
    rafQueue = [];
    rafId = 0;
    realRaf = window.requestAnimationFrame;
    realCancel = window.cancelAnimationFrame;
    window.requestAnimationFrame = (cb) => {
      rafId += 1;
      rafQueue.push(cb);
      return rafId;
    };
    window.cancelAnimationFrame = () => {
      rafQueue = [];
    };
  });

  afterEach(() => {
    window.requestAnimationFrame = realRaf;
    window.cancelAnimationFrame = realCancel;
  });

  function stubOverflow(wrapper: ReturnType<typeof mountGallery>, overflow: boolean): HTMLElement {
    const el = wrapper.find(".gallery-thumbs").element as HTMLElement;
    Object.defineProperty(el, "scrollWidth", { configurable: true, value: overflow ? 500 : 300 });
    Object.defineProperty(el, "clientWidth", { configurable: true, value: 300 });
    return el;
  }

  function dispatch(el: HTMLElement, type: string, props: Record<string, unknown> = {}): Event {
    const ev: any = new Event(type, { bubbles: true, cancelable: true });
    for (const [key, value] of Object.entries(props)) {
      Object.defineProperty(ev, key, { value, configurable: true, writable: true });
    }
    el.dispatchEvent(ev);
    return ev;
  }

  /** 手动推进 n 帧动画，便于断言帧推进过程而不只是最终位置 */
  function stepFrames(n: number): void {
    for (let i = 0; i < n; i++) {
      const cb = rafQueue.shift();
      if (!cb) return;
      cb(0);
    }
  }

  it("无横向溢出时不拦截，scrollLeft 保持 0，交给页面纵向滚动", () => {
    const wrapper = mountGallery([A, B]);
    const el = stubOverflow(wrapper, false);
    const ev = dispatch(el, "wheel", { deltaMode: 0, deltaX: 0, deltaY: 120 });
    expect(el.scrollLeft).toBe(0);
    expect(ev.defaultPrevented).toBe(false);
    expect(rafQueue).toHaveLength(0);
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(A);
  });

  it("deltaMode=0 大幅输入：未跑帧前不落位，首帧只推进一部分，最终平滑到达目标", () => {
    const wrapper = mountGallery([A, B, C]);
    const el = stubOverflow(wrapper, true);

    const ev = dispatch(el, "wheel", { deltaMode: 0, deltaX: 0, deltaY: 120 });
    expect(ev.defaultPrevented).toBe(true);
    // 直写路径已取消：没有动画帧时 scrollLeft 仍为 0，不会直接跳到 120
    expect(el.scrollLeft).toBe(0);

    stepFrames(1);
    const afterFirst = el.scrollLeft;
    expect(afterFirst).toBeGreaterThan(0);
    expect(afterFirst).toBeLessThan(120); // 首帧未一次性到达目标

    stepFrames(40);
    expect(el.scrollLeft).toBeCloseTo(120, 1);
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(A);
    expect(wrapper.findAll(".gallery-thumb")[0].classes()).toContain("active");
  });

  it("deltaMode=0 连续小幅输入：目标连续累加，不合并成固定步长，动画持续跟进", () => {
    const wrapper = mountGallery([A, B, C]);
    const el = stubOverflow(wrapper, true);

    for (let i = 0; i < 3; i++) {
      dispatch(el, "wheel", { deltaMode: 0, deltaX: 0, deltaY: 10 });
    }
    expect(el.scrollLeft).toBe(0);

    stepFrames(1);
    const afterFirst = el.scrollLeft;
    expect(afterFirst).toBeGreaterThan(0);
    expect(afterFirst).toBeLessThan(30);

    stepFrames(40);
    expect(el.scrollLeft).toBeCloseTo(30, 1);
  });

  it("deltaMode=1 行模式：仍进入同一 rAF 平滑循环，折算像素后平滑到达", () => {
    const wrapper = mountGallery([A, B, C]);
    const el = stubOverflow(wrapper, true);

    const ev = dispatch(el, "wheel", { deltaMode: 1, deltaX: 0, deltaY: 1 });
    expect(ev.defaultPrevented).toBe(true);
    expect(el.scrollLeft).toBe(0);

    stepFrames(1);
    const afterFirst = el.scrollLeft;
    expect(afterFirst).toBeGreaterThan(0);
    expect(afterFirst).toBeLessThan(32);

    stepFrames(40);
    expect(el.scrollLeft).toBeCloseTo(32, 1);
  });

  it("deltaMode=2 页模式：按容器可视宽度换算像素距离并平滑滚动，两端被钳制", () => {
    const wrapper = mountGallery([A, B, C]);
    const el = stubOverflow(wrapper, true);
    // 可视宽 300，一页 = 300px；最大可滚 = 500 - 300 = 200，应被钳到 200
    const ev = dispatch(el, "wheel", { deltaMode: 2, deltaX: 0, deltaY: 1 });
    expect(ev.defaultPrevented).toBe(true);
    expect(el.scrollLeft).toBe(0);

    stepFrames(1);
    expect(el.scrollLeft).toBeGreaterThan(0);

    stepFrames(40);
    expect(el.scrollLeft).toBeCloseTo(200, 1);
  });

  it("快速连续正向输入：目标正确累加，不逐张切换、主图与选中项不变", () => {
    const wrapper = mountGallery([A, B, C]);
    const el = stubOverflow(wrapper, true);

    dispatch(el, "wheel", { deltaMode: 0, deltaX: 0, deltaY: 60 });
    dispatch(el, "wheel", { deltaMode: 0, deltaX: 0, deltaY: 60 });

    stepFrames(40);
    expect(el.scrollLeft).toBeCloseTo(120, 1);
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(A);
    expect(wrapper.findAll(".gallery-thumb")[0].classes()).toContain("active");
  });

  it("正向输入后立即反向：目标平滑反向更新，不发生跳跃或抖动", () => {
    const wrapper = mountGallery([A, B, C]);
    const el = stubOverflow(wrapper, true);

    dispatch(el, "wheel", { deltaMode: 0, deltaX: 0, deltaY: 120 });
    dispatch(el, "wheel", { deltaMode: 0, deltaX: 0, deltaY: -60 });

    stepFrames(1);
    // 目标已是 60，首帧朝 60 推进，不会先冲到 120
    expect(el.scrollLeft).toBeLessThan(60);

    stepFrames(40);
    expect(el.scrollLeft).toBeCloseTo(60, 1);
  });

  it("到达两端：正向超界钳制到最大可滚，负向超界钳制到 0", () => {
    const wrapper = mountGallery([A, B, C]);
    const el = stubOverflow(wrapper, true);

    dispatch(el, "wheel", { deltaMode: 0, deltaX: 0, deltaY: 1000 });
    stepFrames(40);
    expect(el.scrollLeft).toBeCloseTo(200, 1);

    dispatch(el, "wheel", { deltaMode: 0, deltaX: 0, deltaY: -1000 });
    stepFrames(40);
    expect(el.scrollLeft).toBeCloseTo(0, 1);
  });

  it("拖拽按下时取消待执行的滚轮动画帧；组件卸载时清理 rAF 与目标状态", () => {
    const wrapper = mountGallery([A, B, C]);
    const el = stubOverflow(wrapper, true);

    dispatch(el, "wheel", { deltaMode: 0, deltaX: 0, deltaY: 120 });
    expect(rafQueue).toHaveLength(1);

    dispatch(el, "pointerdown", { pointerId: 1, button: 0, clientX: 100 });
    // 拖拽接管前取消滚轮动画，不再遗留待执行帧
    expect(rafQueue).toHaveLength(0);

    dispatch(el, "wheel", { deltaMode: 0, deltaX: 0, deltaY: 60 });
    expect(rafQueue).toHaveLength(1);
    wrapper.unmount();
    expect(rafQueue).toHaveLength(0);
  });
});

describe("OnlineImageGallery: Pointer Events 拖拽横滚", () => {
  function dispatch(el: HTMLElement, type: string, props: Record<string, unknown> = {}): Event {
    const ev: any = new Event(type, { bubbles: true, cancelable: true });
    for (const [key, value] of Object.entries(props)) {
      Object.defineProperty(ev, key, { value, configurable: true, writable: true });
    }
    el.dispatchEvent(ev);
    return ev;
  }

  it("按下时不建立指针捕获；拖起后才捕获，pointerup 释放捕获", () => {
    const wrapper = mountGallery([A, B, C]);
    const el = wrapper.find(".gallery-thumbs").element as HTMLElement;
    const captured: number[] = [];
    const released: number[] = [];
    (el as any).setPointerCapture = (id: number) => captured.push(id);
    (el as any).releasePointerCapture = (id: number) => released.push(id);

    dispatch(el, "pointerdown", { pointerId: 1, button: 0, clientX: 100 });
    // 普通按下不捕获，保证内部缩略图按钮能收到后续 click
    expect(captured).toEqual([]);

    dispatch(el, "pointermove", { pointerId: 1, clientX: 60 });
    expect(captured).toEqual([1]);
    expect(el.scrollLeft).toBeGreaterThan(0);

    dispatch(el, "pointerup", { pointerId: 1 });
    expect(released).toEqual([1]);
  });

  it("pointercancel 同样结束拖拽并释放已建立的捕获", () => {
    const wrapper = mountGallery([A, B, C]);
    const el = wrapper.find(".gallery-thumbs").element as HTMLElement;
    const released: number[] = [];
    (el as any).setPointerCapture = () => {};
    (el as any).releasePointerCapture = (id: number) => released.push(id);

    dispatch(el, "pointerdown", { pointerId: 3, button: 0, clientX: 100 });
    dispatch(el, "pointermove", { pointerId: 3, clientX: 50 });
    dispatch(el, "pointercancel", { pointerId: 3 });
    expect(released).toEqual([3]);
  });

  it("拖拽结束后的 click 被拦截，不误触发缩略图选中", async () => {
    const wrapper = mountGallery([A, B, C]);
    const el = wrapper.find(".gallery-thumbs").element as HTMLElement;
    (el as any).setPointerCapture = () => {};
    (el as any).releasePointerCapture = () => {};

    dispatch(el, "pointerdown", { pointerId: 2, button: 0, clientX: 100 });
    dispatch(el, "pointermove", { pointerId: 2, clientX: 50 });
    await wrapper.findAll(".gallery-thumb")[1].trigger("click");

    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(A);
  });
});

describe("OnlineImageGallery: sourceMap 来源解析（本地 asset / 远程兜底 / 占位）", () => {
  const ASSET = "asset://localhost/image_cache/1_abcdef.jpg";

  function mountWithSources(
    images: string[],
    sourceMap: Record<string, string | null> | null,
    checkedUrls: string[] | null,
    fallbackSrc?: string | null,
  ) {
    return mount(OnlineImageGallery, {
      props: { images, alt: "alt", sourceMap, checkedUrls, fallbackSrc: fallbackSrc ?? null },
      slots: { placeholder: '<div class="no-cover-box">missing</div>' },
    });
  }

  it("Case 1：本地缓存命中 → 主图与缩略图都绑定本地 asset URL", () => {
    const wrapper = mountWithSources([A], { [A]: ASSET }, [A]);
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(ASSET);
    const thumb = wrapper.find(".gallery-thumb img");
    expect(thumb.exists()).toBe(true);
    expect(thumb.attributes("src")).toBe(ASSET);
  });

  it("Case 2：本地未命中但已查完 → 回退远程 URL 显示", () => {
    const wrapper = mountWithSources([A], { [A]: A }, [A]);
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(A);
    const thumb = wrapper.find(".gallery-thumb img");
    expect(thumb.exists()).toBe(true);
    expect(thumb.attributes("src")).toBe(A);
  });

  it("Case 2b：sourceMap 暂未回填条目但本地查询已完成 → 仍回退远程 URL，不落占位", () => {
    const wrapper = mountWithSources([A], {}, [A]);
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(A);
  });

  it("Case 3a：本地缓存查询尚未完成（未入册）→ 先不绑远程，落占位", () => {
    const wrapper = mountWithSources([A], {}, []);
    expect(wrapper.find("img.detail-cover").exists()).toBe(false);
    expect(wrapper.find(".no-cover-box").exists()).toBe(true);
  });

  it("Case 3b：既无本地来源也无远程来源 → 占位行为", () => {
    const wrapper = mountWithSources([], {}, []);
    expect(wrapper.find("img.detail-cover").exists()).toBe(false);
    expect(wrapper.find(".no-cover-box").exists()).toBe(true);
  });

  const COVER = "asset://localhost/image_cache/18715.jpg";

  it("Case 4a：Gallery 解析未回填首图时，用列表阶段已显示的封面垫底，不落空白占位", () => {
    const wrapper = mountWithSources([A], {}, [], COVER);
    const img = wrapper.find("img.detail-cover");
    expect(img.exists()).toBe(true);
    expect(img.attributes("src")).toBe(COVER);
    expect(wrapper.find(".no-cover-box").exists()).toBe(false);
  });

  it("Case 4b：完整 Gallery source 回填后，正式结果优先替换垫底封面，不回退占位", async () => {
    const wrapper = mountWithSources([A], {}, [], COVER);
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(COVER);

    await wrapper.setProps({ sourceMap: { [A]: ASSET }, checkedUrls: [A] });
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe(ASSET);
    expect(wrapper.find(".no-cover-box").exists()).toBe(false);
  });

  it("Case 4c：垫底封面自身加载失败只撤掉垫底，不污染正式候选失败列表、不发 all-failed", async () => {
    const wrapper = mountWithSources([A], {}, [], COVER);
    await wrapper.find("img.detail-cover").trigger("error");
    expect(wrapper.find("img.detail-cover").exists()).toBe(false);
    expect(wrapper.find(".no-cover-box").exists()).toBe(true);
    expect(wrapper.emitted("all-failed")).toBeUndefined();
    // 正式候选仍在缩略图栏保留，未被记入失败
    expect(wrapper.findAll(".gallery-thumb")).toHaveLength(1);
  });

  it("Case 4d：无垫底封面时维持既有未查询完占位行为，不凭空造图", () => {
    const wrapper = mountWithSources([A], {}, []);
    expect(wrapper.find("img.detail-cover").exists()).toBe(false);
    expect(wrapper.find(".no-cover-box").exists()).toBe(true);
  });

  it("Case 5：用户点击选中第 2 张后，缓存 source 异步回填不重置回首图", async () => {
    const wrapper = mountWithSources([A, B, C], {}, []);
    await wrapper.findAll(".gallery-thumb")[1].trigger("click");
    // 选中态先落到第 2 张；source 回填前主图仍处于待查占位
    expect(wrapper.findAll(".gallery-thumb")[1].classes()).toContain("active");

    await wrapper.setProps({
      sourceMap: { [A]: "asset://a", [B]: "asset://b", [C]: "asset://c" },
      checkedUrls: [A, B, C],
    });
    expect(wrapper.find("img.detail-cover").attributes("src")).toBe("asset://b");
    expect(wrapper.findAll(".gallery-thumb")[1].classes()).toContain("active");
  });
});
