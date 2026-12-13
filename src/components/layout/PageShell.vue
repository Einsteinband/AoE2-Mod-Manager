<script setup lang="ts">
/**
 * 统一三栏页面骨架：左侧筛选栏 + 中间主内容 + 右侧详情面板。
 *
 * **全项目唯一的 .body-grid 三栏定义都在这一个文件里**（style.css 只保留各栏的视觉样式）：
 *   grid-template-columns: 侧栏宽 | minmax(内容最小宽, 1fr) | 详情宽
 * 尺寸全部来自 :root 的 --layout-* 变量；窗口变窄时由 style.css 的断点收窄两侧固定栏，
 * 中间列始终吃掉剩余宽度 —— 不再出现“某一列被挤成 0”或“固定宽 + flex 无限收缩”导致的重叠。
 *
 * 左右两侧的宽度都可以由用户拖动分隔线调整：
 *   左侧  → composables/sidebarWidth.ts（键 aoe2mm.sidebarWidth）
 *   右侧  → composables/detailPanelWidth.ts（键 aoe2mm.detailPanelWidth）
 * 两条分隔线都是绝对定位浮层，**不新增网格列**，因此不改变既有三栏结构与滚动划分；
 * 两个宽度偏好彼此独立，且都只受「容器宽 − 另一侧栏 − 内容列最小宽」约束。
 *
 * 滚动区域划分（页面外层永远不出滚动条，也不会出现双滚动条）：
 *   sidebar → 自身纵向滚动（scrollbar-gutter: stable，切换筛选时宽度不跳）
 *   content → overflow: hidden，滚动交给内部的 .grid-scroll
 *   detail  → overflow: hidden，滚动交给内部的 .detail-body
 *
 * 具名插槽：
 *   #sidebar  左侧栏内容
 *   #content  主内容区
 *   #detail   右侧详情面板
 *   #overlay  固定定位的浮层（Toast / 弹窗），脱离文档流，不参与三栏排版
 */
import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import {
  DETAIL_PANEL_DEFAULT_WIDTH,
  DETAIL_PANEL_MAX_WIDTH,
  DETAIL_PANEL_MIN_WIDTH,
  DETAIL_PANEL_STEP,
  clampDetailPanelWidth,
  detailPanelWidth,
  fitDetailPanelWidth,
  persistDetailPanelWidth,
  setDetailPanelWidth,
} from "../../composables/detailPanelWidth";
import {
  SIDEBAR_DEFAULT_WIDTH,
  SIDEBAR_MAX_WIDTH,
  SIDEBAR_MIN_WIDTH,
  SIDEBAR_STEP,
  clampSidebarWidth,
  fitSidebarWidth,
  persistSidebarWidth,
  setSidebarWidth,
  sidebarWidth,
} from "../../composables/sidebarWidth";

withDefaults(
  defineProps<{
    /** 追加到 .sidebar 的类名（例如排序模式的锁定态） */
    sidebarClass?: string;
    /** 追加到 .content 的类名 */
    contentClass?: string;
    /** 追加到 .detail 的类名 */
    detailClass?: string;
  }>(),
  { sidebarClass: "", contentClass: "", detailClass: "" },
);

const { t } = useI18n();

const gridEl = ref<HTMLElement | null>(null);
const draggingSidebar = ref(false);
const draggingDetail = ref(false);

/** 三栏容器宽 + 当前断点下的三栏基准尺寸（不含用户覆盖值） */
const metrics = ref({
  gridWidth: 0,
  cssSidebar: SIDEBAR_DEFAULT_WIDTH,
  cssDetail: DETAIL_PANEL_DEFAULT_WIDTH,
  contentMin: 320,
});

/** 只有用户真正拖过之后才覆盖 CSS 变量，旧用户仍按 0 / 1180 / 1024 / compact 断点 */
const sidebarBase = computed(() => clampSidebarWidth(sidebarWidth.value ?? metrics.value.cssSidebar));
const detailBase = computed(() => clampDetailPanelWidth(detailPanelWidth.value ?? metrics.value.cssDetail));

/** 详情栏最多能拿到多少：容器宽 − 左侧栏（至少最小宽）− 内容列最小宽 */
const detailAvailable = computed(() => {
  const m = metrics.value;
  if (m.gridWidth <= 0) return DETAIL_PANEL_MAX_WIDTH;
  return m.gridWidth - Math.max(SIDEBAR_MIN_WIDTH, sidebarBase.value) - m.contentMin;
});

/** 详情栏实际展示宽度：未保存偏好且未被挤压时等于断点宽度（不写 inline 变量） */
const displayedDetail = computed(() =>
  fitDetailPanelWidth(detailPanelWidth.value ?? detailBase.value, detailAvailable.value),
);

/** 左侧栏最多能拿到多少：容器宽 − 详情栏实际宽度 − 内容列最小宽 */
const sidebarAvailable = computed(() => {
  const m = metrics.value;
  if (m.gridWidth <= 0) return SIDEBAR_MAX_WIDTH;
  return m.gridWidth - displayedDetail.value - m.contentMin;
});

const displayedSidebar = computed(() =>
  fitSidebarWidth(sidebarWidth.value ?? sidebarBase.value, sidebarAvailable.value),
);

const gridStyle = computed<Record<string, string>>(() => {
  const style: Record<string, string> = {};
  if (sidebarWidth.value !== null) {
    style["--layout-sidebar-width"] = `${displayedSidebar.value}px`;
  }
  // 只有用户拖过详情栏，或详情栏被左侧栏挤窄时才接管断点宽度
  if (detailPanelWidth.value !== null || displayedDetail.value !== detailBase.value) {
    style["--layout-detail-width"] = `${displayedDetail.value}px`;
  }
  return style;
});

const sidebarResizeMax = computed(() => Math.max(SIDEBAR_MIN_WIDTH, Math.round(sidebarAvailable.value)));
const detailResizeMax = computed(() => Math.max(DETAIL_PANEL_MIN_WIDTH, Math.round(detailAvailable.value)));

function readLengthVar(styles: CSSStyleDeclaration, name: string, fallback: number): number {
  const px = parseFloat(styles.getPropertyValue(name));
  return Number.isFinite(px) && px > 0 ? px : fallback;
}

/**
 * 量一次布局：容器宽 + 断点基准尺寸。
 * 基准值从 .body-grid 的**父元素**读取：左右两侧的 inline 覆盖只作用于 .body-grid 自身，
 * 因此这里读到的永远是 style.css 断点 / 紧凑阶段给的原值，不会自己喂自己。
 */
function measureLayout(): void {
  const grid = gridEl.value;
  if (!grid) return;
  let styles: CSSStyleDeclaration | null = null;
  try {
    styles = getComputedStyle(grid.parentElement ?? grid);
  } catch {
    styles = null;
  }
  metrics.value = {
    gridWidth: grid.clientWidth,
    cssSidebar: styles ? readLengthVar(styles, "--layout-sidebar-width", SIDEBAR_DEFAULT_WIDTH) : SIDEBAR_DEFAULT_WIDTH,
    cssDetail: styles ? readLengthVar(styles, "--layout-detail-width", DETAIL_PANEL_DEFAULT_WIDTH) : DETAIL_PANEL_DEFAULT_WIDTH,
    contentMin: styles ? readLengthVar(styles, "--layout-content-min-width", 320) : 320,
  };
}

// ---------------- 拖动分隔线（左右两侧共用一套状态清理规则） ----------------
let dragOrigin: { pointerX: number; width: number; target: "sidebar" | "detail" } | null = null;
let observer: ResizeObserver | null = null;

function setDragCursor(active: boolean): void {
  const body = document.body;
  body.style.cursor = active ? "col-resize" : "";
  body.style.userSelect = active ? "none" : "";
}

function detachDragListeners(): void {
  window.removeEventListener("pointermove", onDragMove);
  window.removeEventListener("pointerup", endDrag);
  window.removeEventListener("pointercancel", endDrag);
  window.removeEventListener("blur", endDrag);
}

function onDragMove(event: PointerEvent): void {
  if (!dragOrigin) return;
  // 分隔线向左拖 → 该侧栏变宽（用按下时的宽度做基准，避免逐帧误差累积）
  const intended = dragOrigin.width + (dragOrigin.pointerX - event.clientX);
  if (dragOrigin.target === "sidebar") {
    const next = clampSidebarWidth(intended);
    if (next !== sidebarWidth.value) setSidebarWidth(next);
    return;
  }
  const next = clampDetailPanelWidth(intended);
  if (next !== detailPanelWidth.value) setDetailPanelWidth(next);
}

function endDrag(): void {
  const target = dragOrigin?.target ?? null;
  dragOrigin = null;
  draggingSidebar.value = false;
  draggingDetail.value = false;
  detachDragListeners();
  setDragCursor(false);
  measureLayout();
  if (target === "sidebar" && sidebarWidth.value !== null) persistSidebarWidth(sidebarWidth.value);
  if (target === "detail" && detailPanelWidth.value !== null) persistDetailPanelWidth(detailPanelWidth.value);
}

function startDrag(event: PointerEvent, target: "sidebar" | "detail"): void {
  if (event.button !== 0) return;
  dragOrigin = {
    pointerX: event.clientX,
    width: target === "sidebar" ? displayedSidebar.value : displayedDetail.value,
    target,
  };
  if (target === "sidebar") draggingSidebar.value = true;
  else draggingDetail.value = true;
  event.preventDefault();
  try {
    (event.currentTarget as HTMLElement | null)?.setPointerCapture?.(event.pointerId);
  } catch {
    /* 部分环境（含 jsdom）不支持指针捕获，window 级监听已经足够 */
  }
  window.addEventListener("pointermove", onDragMove);
  window.addEventListener("pointerup", endDrag);
  window.addEventListener("pointercancel", endDrag);
  window.addEventListener("blur", endDrag);
  setDragCursor(true);
}

/** 键盘调整：无障碍等价入口，左方向键加宽、右方向键收窄 */
function onResizeKeydown(event: KeyboardEvent, target: "sidebar" | "detail"): void {
  if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
  event.preventDefault();
  const step = target === "sidebar" ? SIDEBAR_STEP : DETAIL_PANEL_STEP;
  const delta = event.key === "ArrowLeft" ? step : -step;
  if (target === "sidebar") {
    const next = clampSidebarWidth(displayedSidebar.value + delta);
    setSidebarWidth(next);
    persistSidebarWidth(next);
    return;
  }
  const next = clampDetailPanelWidth(displayedDetail.value + delta);
  setDetailPanelWidth(next);
  persistDetailPanelWidth(next);
}

onMounted(() => {
  measureLayout();
  if (typeof ResizeObserver !== "undefined" && gridEl.value) {
    observer = new ResizeObserver(() => measureLayout());
    observer.observe(gridEl.value);
  }
  window.addEventListener("resize", measureLayout);
});

onBeforeUnmount(() => {
  detachDragListeners();
  dragOrigin = null;
  draggingSidebar.value = false;
  draggingDetail.value = false;
  setDragCursor(false);
  observer?.disconnect();
  observer = null;
  window.removeEventListener("resize", measureLayout);
});
</script>

<template>
  <div class="page-shell">
    <div ref="gridEl" class="body-grid" :style="gridStyle">
      <!-- 侧栏：分类 / 收藏 / 状态筛选（本地与在线同一套宽度与滚动规则） -->
      <aside class="sidebar" :class="sidebarClass">
        <slot name="sidebar" />
      </aside>

      <!-- 左侧栏宽度调节：热区整段落在主内容左侧内边距里，不压住筛选栏滚动条 -->
      <div
        class="panel-resizer sidebar-resizer"
        :class="{ 'is-dragging': draggingSidebar }"
        role="separator"
        aria-orientation="vertical"
        :aria-label="t('sidebar.resizeHandle')"
        :title="t('sidebar.resizeHandle')"
        :aria-valuenow="Math.round(displayedSidebar)"
        :aria-valuemin="SIDEBAR_MIN_WIDTH"
        :aria-valuemax="sidebarResizeMax"
        tabindex="0"
        @pointerdown="startDrag($event, 'sidebar')"
        @keydown="onResizeKeydown($event, 'sidebar')"
      >
        <span class="panel-resizer-grip" aria-hidden="true"></span>
      </div>

      <!-- 主内容：抬头 + 唯一滚动容器 .grid-scroll（由 ModGrid 提供） -->
      <section class="content" :class="contentClass">
        <slot name="content" />
      </section>

      <!-- 详情面板宽度调节：热区整段落在详情栏左侧内边距里，不压住列表滚动条 -->
      <div
        class="panel-resizer detail-resizer"
        :class="{ 'is-dragging': draggingDetail }"
        role="separator"
        aria-orientation="vertical"
        :aria-label="t('detailPanel.resizeHandle')"
        :title="t('detailPanel.resizeHandle')"
        :aria-valuenow="Math.round(displayedDetail)"
        :aria-valuemin="DETAIL_PANEL_MIN_WIDTH"
        :aria-valuemax="detailResizeMax"
        tabindex="0"
        @pointerdown="startDrag($event, 'detail')"
        @keydown="onResizeKeydown($event, 'detail')"
      >
        <span class="panel-resizer-grip" aria-hidden="true"></span>
      </div>

      <!-- 详情面板：抬头定高 + 内部 .detail-body 滚动 -->
      <aside class="detail" :class="detailClass">
        <slot name="detail" />
      </aside>
    </div>

    <!-- 浮层：position: fixed，不占据网格单元，也不改变三栏尺寸 -->
    <slot name="overlay" />
  </div>
</template>

<style scoped>
/* 页面外壳：吃满 AppShell 的主区域，自身永不滚动 */
.page-shell {
  display: flex;
  flex-direction: column;
  flex: 1 1 auto;
  min-width: 0;
  min-height: 0;
  overflow: hidden;
}

/* ---------- 三栏骨架（全项目唯一定义处，禁止在页面里重复写 grid-template-columns） ---------- */
.body-grid {
  display: grid;
  /* 左固定 | 中自适应（带最小宽度） | 右固定；宽度变量见 style.css 的 :root */
  grid-template-columns:
    var(--layout-sidebar-width, 216px)
    minmax(var(--layout-content-min-width, 320px), 1fr)
    var(--layout-detail-width, 372px);
  column-gap: var(--layout-column-gap, 0px);
  /* 吃满 PageShell 剩余高度：min-height: 0 是内部各栏能独立滚动的前提 */
  flex: 1 1 auto;
  min-height: 0;
  /* 页面外层不出滚动条：滚动只发生在 .sidebar / .grid-scroll / .detail-body 内 */
  overflow: hidden;
  /* 两条分隔线是绝对定位浮层，需要这里的定位基准 */
  position: relative;
}

/* 三栏共用的防溢出基线：grid 子项默认 min-width: auto，会被长文本撑破列宽 */
.sidebar,
.content,
.detail {
  min-width: 0;
  min-height: 0;
}

/* 左栏：唯一自身滚动的固定栏 */
.sidebar {
  overflow-x: hidden;
  overflow-y: auto;
  /* 始终为滚动条留位：切换筛选导致条目数变化时，内容栏宽度不会突变 */
  scrollbar-gutter: stable;
}

/* 中栏：纵向 flex（抬头 + 滚动区），自身不滚动。
   position: relative 是「回到列表顶部」悬浮按钮的定位基准：按钮绝对定位在 .content 内，
   因此天然水平居中于模组列表区域、随列表宽度变化同步，且不参与三栏排版。 */
.content {
  display: flex;
  flex-direction: column;
  overflow: hidden;
  position: relative;
}

/* 右栏：纵向 flex（抬头 + 详情正文），自身不滚动 */
.detail {
  display: flex;
  flex-direction: column;
  overflow: hidden;
}

/* ---------- 侧栏宽度分隔线（左右两条共用视觉与热区规则） ----------
   10px 热区整段落在相邻栏的内边距里，不占网格列宽、不遮挡滚动条与筛选项；
   常态只显示一根很淡的短握把，hover / 聚焦 / 拖动时加强，避免喧宾夺主。 */
.panel-resizer {
  position: absolute;
  top: 0;
  bottom: 0;
  width: 10px;
  z-index: 6;
  display: flex;
  align-items: center;
  justify-content: flex-start;
  cursor: col-resize;
  touch-action: none;
  -webkit-user-drag: none;
}

/* 左侧栏分隔线：贴着筛选栏右边缘，热区向主内容一侧展开 */
.sidebar-resizer {
  left: calc(var(--layout-sidebar-width, 216px));
}

/* 详情面板分隔线：贴着详情栏左边缘，热区向详情栏一侧展开 */
.detail-resizer {
  right: calc(var(--layout-detail-width, 372px) - 10px);
}

.panel-resizer-grip {
  width: 2px;
  height: 36px;
  border-radius: 2px;
  background: var(--line);
  opacity: 0.55;
  transition: background-color 0.15s ease, opacity 0.15s ease, height 0.15s ease;
}

.panel-resizer:hover .panel-resizer-grip,
.panel-resizer:focus-visible .panel-resizer-grip {
  background: var(--gold-dim);
  opacity: 1;
  height: 56px;
}

.panel-resizer.is-dragging .panel-resizer-grip {
  background: var(--gold-bright);
  opacity: 1;
  height: 56px;
  box-shadow: 0 0 6px rgba(var(--accent-rgb), 0.45);
}

.panel-resizer:focus-visible {
  outline: var(--gold-dim) solid 1px;
  outline-offset: -3px;
}

.panel-resizer.is-dragging {
  background: rgba(var(--accent-rgb), 0.08);
}
</style>
