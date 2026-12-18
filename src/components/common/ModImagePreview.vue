<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";

const props = defineProps<{
  url: string;
  /**
   * 可切换的大图地址列表（与详情 Gallery 最终顺序一致）；不传或为空时退化为单图模式，不显示箭头。
   * 列表条目由父级按 Gallery 同一套缓存解析口径给出，预览层不再另建图片数组。
   */
  images?: string[] | null;
  /** 打开时对齐的起始下标（与 `url` 对应的当前图）；缺省按 `url` 在列表中的位置推断 */
  startIndex?: number;
}>();

const emit = defineEmits<{
  (event: "close"): void;
}>();

const { t } = useI18n();

const MIN_ZOOM = 0.5;
const MAX_ZOOM = 5;
const ZOOM_STEP = 0.16;

/** 可浏览大图列表：过滤空值；无列表时退回单图 `url` */
const list = computed<string[]>(() => {
  const srcs = (props.images ?? []).filter((u): u is string => !!u && !!u.trim());
  return srcs.length > 0 ? srcs : [props.url];
});

const hasMany = computed(() => list.value.length > 1);

const initialIndex = (): number => {
  const start = props.startIndex ?? list.value.indexOf(props.url);
  return Number.isFinite(start) && start >= 0 && start < list.value.length ? start : 0;
};

const current = ref(initialIndex());
/**
 * 当前展示的图片地址（打开时锁定的图片身份）。
 * 不以「数组下标」作为展示依据：父级图集在预览期间可能因为详情刷新、缓存回填、
 * 列表 patch 而重建数组，下标不变但含义变了 —— 那样预览会自己跳到另一张图。
 */
const currentUrl = ref<string>(list.value[current.value] ?? props.url);

/**
 * 列表变化时只跟随同一张图的新位置；身份已经不在列表里（图集被重建 / 条目被替换）时
 * 保持当前图片不变，仅把导航游标钳到合法范围，绝不因后台更新替换正在看的大图。
 */
watch(list, () => {
  const moved = list.value.indexOf(currentUrl.value);
  if (moved >= 0) {
    current.value = moved;
    return;
  }
  current.value = Math.max(0, Math.min(current.value, list.value.length - 1));
});

/** 导航显隐：鼠标移动时显示，闲置约 1.6s 渐隐；只改透明度，不改命中区尺寸 / 位置 */
const navVisible = ref(true);
/** 指针悬停在导航区：悬停期间不参与渐隐，避免操作中途闪烁 */
const navHover = ref(false);
/** 指针按下始于导航区：阻止松开落到背景时被误判为背景点击而关闭 */
const navArmed = ref(false);
let navTimer: number | null = null;
const NAV_FADE_MS = 1600;

function clearNavTimer(): void {
  if (navTimer !== null) {
    window.clearTimeout(navTimer);
    navTimer = null;
  }
}

function scheduleNavFade(): void {
  clearNavTimer();
  navTimer = window.setTimeout(() => {
    if (navHover.value || navArmed.value) {
      scheduleNavFade();
      return;
    }
    navVisible.value = false;
  }, NAV_FADE_MS);
}

function showNav(): void {
  navVisible.value = true;
  scheduleNavFade();
}

function onNavEnter(): void {
  navHover.value = true;
  navVisible.value = true;
  clearNavTimer();
}

function onNavLeave(): void {
  navHover.value = false;
  scheduleNavFade();
}

function onNavPointerDown(): void {
  navArmed.value = true;
  navVisible.value = true;
  clearNavTimer();
}

function onNavPointerUp(): void {
  navArmed.value = false;
  scheduleNavFade();
}

/** 背景点击关闭：若本次按下始于导航区，消化这次点击并不关闭 */
function onBackdropClick(): void {
  if (navArmed.value) {
    navArmed.value = false;
    return;
  }
  closePreview();
}

const zoom = ref(1);
const panX = ref(0);
const panY = ref(0);
const dragging = ref(false);

let dragStart: { pointerX: number; pointerY: number; panX: number; panY: number } | null = null;

const imageStyle = computed(() => ({
  transform: `translate3d(${panX.value}px, ${panY.value}px, 0) scale(${zoom.value})`,
}));

function closePreview(): void {
  emit("close");
}

/** 切换图片时复位缩放与拖动偏移，避免上一张的平移 / 缩放带到下一张 */
function resetView(): void {
  zoom.value = 1;
  panX.value = 0;
  panY.value = 0;
  dragging.value = false;
  dragStart = null;
}

/** 循环前后切换：以当前图片身份为锚点定位，切换后重新锁定新的身份；单图模式不响应 */
function step(delta: number): void {
  if (!hasMany.value) return;
  const total = list.value.length;
  const anchor = list.value.indexOf(currentUrl.value);
  const base = anchor >= 0 ? anchor : current.value;
  const next = (base + delta + total) % total;
  current.value = next;
  currentUrl.value = list.value[next] ?? currentUrl.value;
  resetView();
}

function onKeydown(event: KeyboardEvent): void {
  if (event.key === "Escape") {
    event.preventDefault();
    closePreview();
    return;
  }
  if (event.key === "ArrowLeft") {
    event.preventDefault();
    step(-1);
    return;
  }
  if (event.key === "ArrowRight") {
    event.preventDefault();
    step(1);
  }
}

function clampZoom(value: number): number {
  return Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, value));
}

function zoomAtCenter(event: WheelEvent): void {
  const currentZoom = zoom.value;
  const nextZoom = clampZoom(
    currentZoom * (event.deltaY < 0 ? 1 + ZOOM_STEP : 1 / (1 + ZOOM_STEP)),
  );
  if (nextZoom === currentZoom) return;

  const centerRatio = nextZoom / currentZoom;
  panX.value *= centerRatio;
  panY.value *= centerRatio;
  zoom.value = nextZoom;
}

function startDrag(event: PointerEvent): void {
  if (event.button !== 0) return;
  dragging.value = true;
  dragStart = {
    pointerX: event.clientX,
    pointerY: event.clientY,
    panX: panX.value,
    panY: panY.value,
  };
  event.preventDefault();
}

function moveDrag(event: PointerEvent): void {
  if (!dragging.value || !dragStart) return;
  panX.value = dragStart.panX + (event.clientX - dragStart.pointerX);
  panY.value = dragStart.panY + (event.clientY - dragStart.pointerY);
}

function endDrag(): void {
  dragging.value = false;
  dragStart = null;
}

onMounted(() => {
  window.addEventListener("keydown", onKeydown);
  window.addEventListener("pointermove", moveDrag);
  window.addEventListener("pointerup", endDrag);
  window.addEventListener("pointercancel", endDrag);
  scheduleNavFade();
});

onBeforeUnmount(() => {
  window.removeEventListener("keydown", onKeydown);
  window.removeEventListener("pointermove", moveDrag);
  window.removeEventListener("pointerup", endDrag);
  window.removeEventListener("pointercancel", endDrag);
  clearNavTimer();
});
</script>

<template>
  <div
    class="modal-backdrop image-preview"
    role="dialog"
    aria-modal="true"
    :aria-label="t('detail.imagePreviewOpen')"
    @wheel.prevent="zoomAtCenter"
    @mousemove="showNav"
    @click.self="onBackdropClick"
  >
    <button
      type="button"
      class="modal-x image-preview-close"
      :class="{ 'with-arrows': hasMany }"
      :aria-label="t('detail.imagePreviewClose')"
      @click.stop="closePreview"
    >
      ✕
    </button>

    <img
      class="image-preview-image"
      :class="{ 'is-dragging': dragging }"
      :src="currentUrl"
      :aria-label="t('detail.imagePreviewOpen')"
      :style="imageStyle"
      draggable="false"
      @pointerdown="startDrag"
      @dragstart.prevent
      @click.stop
    />

    <!-- 多图左右切换：整条竖向命中区，垂直居中；点击不触发背景关闭 -->
    <button
      v-if="hasMany"
      type="button"
      class="preview-arrow preview-arrow-left"
      :class="{ 'is-hidden': !navVisible }"
      :aria-label="t('index.galleryPrev')"
      :title="t('index.galleryPrev')"
      @mouseenter="onNavEnter"
      @mouseleave="onNavLeave"
      @pointerdown.stop="onNavPointerDown"
      @pointerup.stop="onNavPointerUp"
      @pointercancel.stop="onNavPointerUp"
      @click.stop="step(-1)"
    >
      <svg viewBox="0 0 24 24" aria-hidden="true">
        <path d="m14.5 6-6 6 6 6" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" />
      </svg>
    </button>
    <button
      v-if="hasMany"
      type="button"
      class="preview-arrow preview-arrow-right"
      :class="{ 'is-hidden': !navVisible }"
      :aria-label="t('index.galleryNext')"
      :title="t('index.galleryNext')"
      @mouseenter="onNavEnter"
      @mouseleave="onNavLeave"
      @pointerdown.stop="onNavPointerDown"
      @pointerup.stop="onNavPointerUp"
      @pointercancel.stop="onNavPointerUp"
      @click.stop="step(1)"
    >
      <svg viewBox="0 0 24 24" aria-hidden="true">
        <path d="m9.5 6 6 6-6 6" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" />
      </svg>
    </button>

    <p v-if="hasMany" class="preview-count">{{ t("index.galleryCount", { current: current + 1, total: list.length }) }}</p>

    <p class="image-preview-hint">{{ t("detail.imagePreviewHint") }}</p>
  </div>
</template>

<style scoped>
.image-preview {
  z-index: 60;
  padding: 24px;
}

/* 关闭按钮：多图模式要避开右侧「下一页」的整条命中区（贴右 80px 宽、上下贯通、z-index 更高），
   否则 X 会落在箭头命中区内被遮住、点不到。12px 为两者之间的视觉间隙。
   内缩量是固定值，与窗口宽高无关，任何尺寸下都不会重叠；单图模式没有箭头，仍贴 16px 角位。 */
.image-preview-close {
  position: absolute;
  top: 16px;
  right: 16px;
  z-index: 1;
}

.image-preview-close.with-arrows {
  right: calc(80px + 12px);
}

.image-preview-image {
  max-width: calc(100vw - 48px);
  max-height: calc(100vh - 96px);
  object-fit: contain;
  box-sizing: border-box;
  border: 1px solid var(--border-strong);
  border-radius: 4px;
  transform-origin: center center;
  cursor: grab;
  user-select: none;
  transition: transform 0.12s ease-out;
}

.image-preview-image.is-dragging {
  cursor: grabbing;
  transition: none;
}

.image-preview-hint {
  position: absolute;
  bottom: 16px;
  left: 50%;
  transform: translateX(-50%);
  margin: 0;
  pointer-events: none;
  color: var(--muted);
  font-size: calc(11px * var(--global-scale));
  letter-spacing: calc(0.3px * var(--ui-tracking));
  white-space: nowrap;
}

/* 大图左右箭头：整条竖向命中区（贴边 80px 宽、上下贯通），图标 grid 居中。
   命中区尺寸 / 位置固定：不使用 transform、不随 hover / active 改变宽高或 padding；
   按压位移由全局 button:active 规则带来，这里在本组件内显式压平。 */
.preview-arrow,
.preview-arrow:hover,
.preview-arrow:active,
.preview-arrow:focus-visible {
  position: absolute;
  top: 0;
  bottom: 0;
  width: 80px;
  z-index: 2;
  display: grid;
  place-items: center;
  padding: 0;
  border: none;
  border-radius: 0;
  background: transparent;
  box-shadow: none;
  transform: none;
  cursor: pointer;
  opacity: 1;
  transition: opacity 0.25s ease-out;
}

.preview-arrow-left {
  left: 0;
}

.preview-arrow-right {
  right: 0;
}

.preview-arrow:hover,
.preview-arrow:focus-visible {
  background: rgba(var(--scrim-rgb), 0.35);
}

/* 渐隐只改透明度，命中区仍保留，不因隐藏产生布局 / 位置变化 */
.preview-arrow.is-hidden {
  opacity: 0;
}

.preview-arrow svg {
  width: 30px;
  height: 30px;
  padding: 6px;
  fill: none;
  stroke: currentColor;
  stroke-width: 2.4;
  stroke-linecap: round;
  stroke-linejoin: round;
  /* 箭头图标固定白色；hover / focus 不改变箭头颜色，仅命中区遮罩变化 */
  color: #ffffff;
}

.preview-count {
  position: absolute;
  top: 16px;
  left: 50%;
  transform: translateX(-50%);
  margin: 0;
  padding: 2px 10px;
  border-radius: 3px;
  background: rgba(var(--scrim-rgb), 0.55);
  color: var(--text-inverse);
  font-size: calc(11px * var(--global-scale));
  letter-spacing: calc(0.3px * var(--ui-tracking));
  white-space: nowrap;
  pointer-events: none;
}
</style>
