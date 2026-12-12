<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { isRemoteThumbnail } from "../../online/modSource";

/**
 * Online / Local / Favorites 详情共用的图集组件：只消费已经归一化后的有效图片数组。
 *
 * 结构（Steam Workshop 式信息组织，沿用项目羊皮纸 / 金色体系）：
 * - 外层统一边框包住主预览区 + 缩略图栏，构成一个独立媒体区域；
 * - 主图负责展示，下方常驻缩略图栏负责选择；媒体容器总高度固定，单图 / 多图 / 0 图不撑高、不跳动；
 * - 多图缩略图常驻可见、当前图金色选中态；单图保留同一栏位，只显示一张正常亮度、靠左起始排列的当前图缩略图；
 * - 左右箭头仅为主图辅助快切；缩略图栏支持拖拽横滚；箭头 / 缩略图切换后选中态与滚动位置实时同步；
 * - 「点击预览」覆盖层只由图片预览区 hover 控制；预览区与左右箭头各自独立 hover，与选中项 / 缩略图点击解耦；
 * - 当前图 404 自动尝试下一张，全部失败后落父组件插槽占位；预览打开 / 封面重试等业务仍由父组件持有。
 */
const props = defineProps<{
  images: string[];
  alt?: string;
  /**
   * url → 解析后地址（本地 asset / 远程 URL / null 待查）。
   * 由父级通过缓存解析层注入；不传时退回直接使用 images 里的原始 URL（兼容既有调用）。
   */
  sourceMap?: Record<string, string | null> | null;
  /** 已完成本地缓存查询的 url；未查完的先不绑远程，避免已缓存图片仍先向 CDN 发请求 */
  checkedUrls?: string[] | null;
  /**
   * 列表阶段卡片当前已显示的封面 source（本地 asset / 已在浏览器缓存的远程地址）。
   * Gallery 本地解析尚未回填首图时临时垫底主图，避免进入详情先落空白占位；
   * 完整 Gallery source 回填后自然替换，不改变缩略图与多图判定。
   */
  fallbackSrc?: string | null;
}>();

const emit = defineEmits<{
  /** 点击当前图片：请求父组件打开大图预览 */
  (event: "preview"): void;
  /** 当前可显示的图片地址变化（null = 无可用图片） */
  (event: "update:current", src: string | null): void;
  /** 所有候选图片都加载失败 */
  (event: "all-failed"): void;
}>();

const { t } = useI18n();

/** 去重保序、过滤空值后的图集 */
const validImages = computed<string[]>(() => {
  const cleaned = (props.images ?? []).filter((u): u is string => !!u && u.trim().length > 0);
  return [...new Set(cleaned)];
});

const index = ref(0);
const failed = ref<number[]>([]);
/** 鼠标是否悬停在主图区域内（只控制辅助箭头显隐，缩略图栏不依赖 hover） */
const mainHover = ref(false);
/** 鼠标是否悬停在图片预览区内（只控制「点击预览」覆盖层，与箭头 hover 解耦） */
const previewHover = ref(false);

const failedSet = computed(() => new Set(failed.value));

/** 当前仍可展示的图片（剔除已 404 失败项）；多图判定只依据这个数量 */
const availableImages = computed(() =>
  validImages.value.filter((_, index) => !failedSet.value.has(index)),
);

/** 是否存在多张可展示图片（决定箭头与正常缩略图列表） */
const hasMultiple = computed(() => availableImages.value.length > 1);

/** 当前未失败的下标；当前下标已失败时向后（可循环）找下一张可用图 */
const activeIndex = computed(() => {
  const total = validImages.value.length;
  if (total === 0) return -1;
  if (!failedSet.value.has(index.value)) return Math.min(index.value, total - 1);
  for (let step = 1; step <= total; step += 1) {
    const candidate = (index.value + step) % total;
    if (!failedSet.value.has(candidate)) return candidate;
  }
  return -1;
});

/** 按 url 反查解析后的地址；未注入 sourceMap 时原样返回 URL */
function resolveSrc(url: string): string | null {
  // 本地 asset / file / data 等非远程地址直出，不经过缓存查询挂起
  if (!isRemoteThumbnail(url)) return url;
  const map = props.sourceMap;
  if (!map) return url;
  const hit = map[url];
  if (hit !== undefined) return hit;
  // 本地缓存尚未查完：先不绑远程，避免已缓存图片仍先向 CDN 发请求；查完未命中再回退远程
  return props.checkedUrls?.includes(url) ? url : null;
}

const activeSrc = computed<string | null>(() =>
  activeIndex.value >= 0 ? resolveSrc(validImages.value[activeIndex.value]) : null,
);

/** 垫底封面是否加载失败；仅影响 fallbackSrc 临时图，不污染正式候选失败列表 */
const fallbackFailed = ref(false);

const fallbackSrc = computed(() => props.fallbackSrc?.trim() || null);

/** 主图实际地址：优先正式解析结果；尚未回填时用列表阶段已显示的封面垫底 */
const displaySrc = computed<string | null>(
  () => activeSrc.value ?? (fallbackFailed.value ? null : fallbackSrc.value),
);

/**
 * 图集内容变化才重置选择：父级常常把同一批 URL 重新算成一个新数组（详情刷新、封面映射回填、
 * 列表局部 patch），数组引用变了但内容没变。这时若一律 index = 0，用户刚选中的第 N 张会被
 * 莫名切回第一张 —— 表现为「详情图片自己变」。
 *
 * 内容真的变了（换模组 / 图集增删）时，优先按 **URL 身份** 找回原来那张；找不到才回到第一张。
 */
watch(validImages, (next, prev) => {
  const nextKey = next.join("\n");
  const previous = prev ?? [];
  if (nextKey === previous.join("\n")) return;
  const previousUrl = index.value < previous.length ? previous[index.value] : null;
  const keep = previousUrl ? next.indexOf(previousUrl) : -1;
  index.value = keep >= 0 ? keep : 0;
  failed.value = [];
  fallbackFailed.value = false;
});

watch(activeSrc, (src) => {
  emit("update:current", src);
});

// ---- 缩略图栏：滚动跟随当前图 ----
const thumbsRef = ref<HTMLElement | null>(null);

/** 平滑跟进的目标位置；三种滚轮模式统一累加该目标，由同一 rAF 循环跟进 */
const wheelTarget = ref<number | null>(null);
let wheelRaf = 0;
/** 一行滚轮换算的像素距离（line 模式下把行数折算为横向位移） */
const WHEEL_LINE_PX = 32;
/** 平滑插值系数：每帧向目标靠拢的比例，兼顾跟随及时性与收尾柔和度 */
const WHEEL_EASE = 0.25;

function clampScrollLeft(container: HTMLElement, value: number): number {
  const max = Math.max(0, container.scrollWidth - container.clientWidth);
  return Math.min(Math.max(0, value), max);
}

function cancelWheelAnimation(): void {
  if (wheelRaf) {
    cancelAnimationFrame(wheelRaf);
    wheelRaf = 0;
  }
  wheelTarget.value = null;
}

/** 单一 rAF 循环把 scrollLeft 平滑跟进到 wheelTarget；新输入只更新目标，不另起动画 */
function startWheelEase(): void {
  if (wheelRaf) return;
  const step = () => {
    wheelRaf = 0;
    const el = thumbsRef.value;
    if (!el || wheelTarget.value == null) return;
    const target = clampScrollLeft(el, wheelTarget.value);
    const diff = target - el.scrollLeft;
    if (Math.abs(diff) < 0.5) {
      el.scrollLeft = target;
      wheelTarget.value = null;
      return;
    }
    el.scrollLeft = el.scrollLeft + diff * WHEEL_EASE;
    wheelRaf = requestAnimationFrame(step);
  };
  wheelRaf = requestAnimationFrame(step);
}

/** 让当前选中缩略图进入可视区域；已完整可见时不做无谓滚动 */
function scrollActiveThumbIntoView(): void {
  const container = thumbsRef.value;
  if (!container) return;
  const active = container.querySelector<HTMLElement>(".gallery-thumb.active");
  if (!active) return;
  const left = container.scrollLeft;
  const right = left + container.clientWidth;
  if (active.offsetLeft < left) {
    container.scrollLeft = active.offsetLeft;
  } else if (active.offsetLeft + active.offsetWidth > right) {
    container.scrollLeft = active.offsetLeft + active.offsetWidth - container.clientWidth;
  }
}

watch(activeIndex, () => {
  void nextTick(scrollActiveThumbIntoView);
});

// ---- 缩略图栏：Pointer Events 拖拽横滚（仅滚动列表，不排序、不改选中） ----
const press = ref<{ pointerId: number; x: number; scroll: number; moved: boolean; captured: boolean } | null>(null);
/** 本次按下后是否发生了拖拽；用于在 click 阶段抑制误触发选中 */
const dragged = ref(false);

function onThumbPointerDown(event: PointerEvent): void {
  if (event.button !== 0) return;
  const container = thumbsRef.value;
  if (!container) return;
  // 手动拖拽接管滚动前，先取消滚轮平滑跟进，避免两套位移互相打架
  cancelWheelAnimation();
  dragged.value = false;
  // 不在按下时立即建立指针捕获：否则本次手势的 click 会被重定向到容器，
  // 内部缩略图按钮收不到点击（表现为只有箭头能切换）。捕获延迟到真正拖起来再建立。
  press.value = { pointerId: event.pointerId, x: event.clientX, scroll: container.scrollLeft, moved: false, captured: false };
}

function onThumbPointerMove(event: PointerEvent): void {
  const state = press.value;
  const container = thumbsRef.value;
  if (!state || !container || event.pointerId !== state.pointerId) return;
  const dx = event.clientX - state.x;
  if (Math.abs(dx) > 4) {
    state.moved = true;
    dragged.value = true;
    if (!state.captured) {
      // 捕获只在拖拽开始后建立：拖出栏外仍能持续收到 move/up；普通点击全程不捕获
      try {
        container.setPointerCapture(event.pointerId);
        state.captured = true;
      } catch {
        /* 环境不支持时退化为普通悬停拖拽 */
      }
    }
  }
  container.scrollLeft = state.scroll - dx;
}

function endThumbDrag(event: PointerEvent): void {
  const state = press.value;
  if (!state || event.pointerId !== state.pointerId) return;
  const container = thumbsRef.value;
  if (state.captured && container) {
    try {
      container.releasePointerCapture(event.pointerId);
    } catch {
      /* 已释放或不支持时忽略 */
    }
  }
  press.value = null;
}

/** 拖拽结束后的点击若来自拖动过程，则拦截，避免误选中 */
function onThumbClickCapture(event: MouseEvent): void {
  if (dragged.value) {
    event.stopPropagation();
    event.preventDefault();
    dragged.value = false;
  }
}

onUnmounted(() => {
  cancelWheelAnimation();
});

// ---- 缩略图栏：滚轮横向滚动；无横向溢出时不拦截，交回页面纵向滚动 ----
function onThumbWheel(event: WheelEvent): void {
  const container = thumbsRef.value;
  if (!container) return;
  if (container.scrollWidth <= container.clientWidth) return;
  const dx = Math.abs(event.deltaX) >= Math.abs(event.deltaY) ? event.deltaX : event.deltaY;
  if (dx === 0) return;
  event.preventDefault();

  // 三种 deltaMode 统一折算为像素距离，全部进入同一 rAF 平滑循环；
  // 不再按 deltaMode 区分直接落位 / 平滑动画——普通鼠标即便被 Chromium 归一化为像素模式，
  // 也必须经过平滑跟进，避免直写 scrollLeft 造成离散跳动。
  let stepPx = dx;
  if (event.deltaMode === WheelEvent.DOM_DELTA_LINE) {
    stepPx = dx * WHEEL_LINE_PX;
  } else if (event.deltaMode === WheelEvent.DOM_DELTA_PAGE) {
    stepPx = dx * container.clientWidth;
  }

  const base = wheelTarget.value ?? container.scrollLeft;
  wheelTarget.value = clampScrollLeft(container, base + stepPx);
  startWheelEase();
}

function onMainEnter(): void {
  mainHover.value = true;
}

function onMainLeave(): void {
  mainHover.value = false;
  previewHover.value = false;
}

function onPreviewEnter(): void {
  previewHover.value = true;
}

function onPreviewLeave(): void {
  previewHover.value = false;
}

function markFailed(current: number): void {
  if (!failedSet.value.has(current)) failed.value = [...failed.value, current];
}

function onImgError(): void {
  // 正式候选失败：记入失败列表并尝试下一张；垫底封面失败：只撤掉垫底，不落正式失败态
  if (!activeSrc.value) {
    fallbackFailed.value = true;
    return;
  }
  if (activeIndex.value < 0) return;
  markFailed(activeIndex.value);
  if (activeIndex.value === -1) {
    emit("all-failed");
  }
}

/** 在未失败的图片之间循环切换；目标若已失败则跳过 */
function step(delta: number): void {
  const total = validImages.value.length;
  if (total < 2) return;
  for (let offset = 1; offset <= total; offset += 1) {
    const candidate = (index.value + delta * offset + total * offset) % total;
    if (!failedSet.value.has(candidate)) {
      index.value = candidate;
      return;
    }
  }
}

function onArrowClick(event: MouseEvent, delta: number): void {
  // 箭头命中区盖在图片上，阻止冒泡触发中间图片的大图预览
  event.stopPropagation();
  step(delta);
}

function goTo(target: number): void {
  if (target < 0 || target >= validImages.value.length) return;
  if (failedSet.value.has(target)) return;
  index.value = target;
}

function openPreview(): void {
  if (!activeSrc.value) return;
  emit("preview");
}
</script>

<template>
  <div class="mod-gallery">
    <div class="gallery-main" @mouseenter="onMainEnter" @mouseleave="onMainLeave">
      <div class="preview-zone" @mouseenter="onPreviewEnter" @mouseleave="onPreviewLeave">
        <img
          v-if="displaySrc"
          class="detail-cover"
          :src="displaySrc"
          :alt="alt ?? ''"
          role="button"
          tabindex="0"
          :aria-label="t('detail.imagePreviewOpen')"
          :title="t('detail.imagePreviewOpen')"
          draggable="false"
          @error="onImgError"
          @click="openPreview"
          @keydown.enter="openPreview"
          @keydown.space.prevent="openPreview"
        />
        <slot v-else name="placeholder" />

        <!-- 「点击预览」覆盖层：只由预览区 hover 控制，与箭头 / 选中项 / 缩略图点击解耦 -->
        <div v-if="activeSrc" class="cover-hover" :class="{ visible: previewHover }" aria-hidden="true">
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <circle cx="11" cy="11" r="6.5" />
            <path d="m16.2 16.2 3.8 3.8" />
          </svg>
          <span>{{ t("detail.imagePreviewHover") }}</span>
        </div>
      </div>

      <!-- 辅助箭头：仅多图、悬停主图时显现；左右箭头各自独立 hover，缩略图栏才是常驻导航 -->
      <template v-if="mainHover && activeSrc && hasMultiple">
        <button
          type="button"
          class="gallery-arrow gallery-arrow-left"
          :aria-label="t('index.galleryPrev')"
          :title="t('index.galleryPrev')"
          @click="onArrowClick($event, -1)"
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="m14.5 6-6 6 6 6" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" />
          </svg>
        </button>
        <button
          type="button"
          class="gallery-arrow gallery-arrow-right"
          :aria-label="t('index.galleryNext')"
          :title="t('index.galleryNext')"
          @click="onArrowClick($event, 1)"
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="m9.5 6 6 6-6 6" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" />
          </svg>
        </button>
      </template>
    </div>

    <!-- 常驻缩略图栏：容器高度固定；单图只显示一张当前图并从左侧起始，不收缩栏高 -->
    <div
      ref="thumbsRef"
      class="gallery-thumbs"
      :class="{ 'is-single': !hasMultiple }"
      :aria-label="t('index.galleryCount', { current: activeIndex + 1, total: validImages.length })"
      @pointerdown="onThumbPointerDown"
      @pointermove="onThumbPointerMove"
      @pointerup="endThumbDrag"
      @pointercancel="endThumbDrag"
      @wheel="onThumbWheel"
      @click.capture="onThumbClickCapture"
    >
      <template v-for="(url, i) in validImages" :key="`${url}-${i}`">
        <button
          v-if="!failedSet.has(i) && (hasMultiple || i === activeIndex)"
          type="button"
          class="gallery-thumb"
          :class="{ active: i === activeIndex, 'is-single': !hasMultiple }"
          :aria-label="t('index.galleryCount', { current: i + 1, total: validImages.length })"
          @click="goTo(i)"
        >
          <img v-if="resolveSrc(url)" :src="resolveSrc(url) ?? undefined" :alt="alt ?? ''" draggable="false" loading="lazy" />
        </button>
      </template>
    </div>
  </div>
</template>

<style scoped>
/* 独立媒体区域：统一外框包住主图 + 缩略图栏；内边距留出分隔空间，不割裂成两个框 */
.mod-gallery {
  display: flex;
  flex-direction: column;
  gap: 8px;
  width: 100%;
  padding: 8px;
  border: 1px solid var(--line);
  border-radius: 4px;
  background: var(--bg-panel);
}

.gallery-main {
  position: relative;
  width: 100%;
  aspect-ratio: 16 / 9;
  overflow: hidden;
  border-radius: 3px;
  background: var(--bg-panel-deep);
}

.detail-cover {
  width: 100%;
  height: 100%;
  object-fit: cover;
  display: block;
  cursor: pointer;
}

/* 图片预览区：与两侧箭头按钮平级，各自独立 hover；预览区 hover 只触发自身覆盖层 */
.preview-zone {
  position: absolute;
  inset: 0;
}

/* 「点击预览」覆盖层：默认隐藏，仅预览区 hover 时显现；半透明压暗主图，图标 / 文字用中性白，不用强调色 */
.cover-hover {
  position: absolute;
  inset: 0;
  z-index: 1;
  display: grid;
  place-items: center;
  gap: 6px;
  border-radius: 3px;
  background: rgba(var(--scrim-rgb), 0.52);
  color: var(--text-inverse);
  opacity: 0;
  pointer-events: none;
  transition: opacity 0.15s ease-out;
}

.cover-hover.visible {
  opacity: 1;
}

.cover-hover svg {
  width: 22px;
  height: 22px;
  fill: none;
  stroke: currentColor;
  stroke-width: 2;
  stroke-linecap: round;
}

.cover-hover span {
  font-size: calc(11px * var(--global-scale));
  letter-spacing: calc(0.3px * var(--ui-tracking));
}

/* 辅助箭头：整条 30% 宽命中区；左右箭头各自独立 hover，互不共用悬停区域。
   命中区本身默认透明，不继承全局 button 渐变 / 边框 / 位移；hover / 聚焦时只压暗自身这一条命中区 */
.gallery-arrow,
.gallery-arrow:focus,
.gallery-arrow:active {
  position: absolute;
  top: 0;
  height: 100%;
  width: 30%;
  z-index: 3;
  pointer-events: auto;
  display: grid;
  place-items: center;
  padding: 0;
  border: none;
  background: transparent;
  box-shadow: none;
  transform: none;
  cursor: pointer;
}

.gallery-arrow-left {
  left: 0;
}

.gallery-arrow-right {
  right: 0;
}

.gallery-arrow:hover,
.gallery-arrow:focus-visible {
  background: rgba(var(--scrim-rgb), 0.35);
}

.gallery-arrow svg {
  width: 28px;
  height: 28px;
  padding: 6px;
  fill: none;
  stroke: currentColor;
  stroke-width: 2.4;
  stroke-linecap: round;
  stroke-linejoin: round;
  /* 箭头图标固定白色；hover / focus 不改变箭头颜色，仅命中区遮罩变化 */
  color: #ffffff;
  transition: background 0.15s ease-out;
}

/* 缩略图栏：固定高度、单行、横向滚动；底部仅为滚动条预留很窄的垂直空间，不压缩略图 */
.gallery-thumbs {
  display: flex;
  flex-direction: row;
  align-items: stretch;
  gap: 8px;
  height: 64px;
  padding-bottom: 4px;
  overflow-x: auto;
  overflow-y: hidden;
  scrollbar-width: thin;
  scrollbar-color: var(--line) transparent;
}

.gallery-thumbs::-webkit-scrollbar {
  height: 4px;
}

.gallery-thumbs::-webkit-scrollbar-track {
  background: transparent;
}

.gallery-thumbs::-webkit-scrollbar-thumb {
  background: var(--line);
  border-radius: 3px;
}

/* 缩略图栏统一从左侧起始排列：单图与多图共用同一 flex 起点与栏高，不因数量不同产生布局跳动 */

.gallery-thumb {
  flex: 0 0 auto;
  box-sizing: border-box;
  width: 96px;
  height: 100%;
  padding: 0;
  border: 1px solid var(--line);
  border-radius: 3px;
  background: var(--bg-panel-deep);
  overflow: hidden;
  cursor: pointer;
  transition: border-color 0.15s ease-out, box-shadow 0.15s ease-out;
}

.gallery-thumb img {
  width: 100%;
  height: 100%;
  object-fit: cover;
  display: block;
}

/* 选中态：2px 金色描边 + 金色光环；不放大缩略图、不改变其他缩略图位置 */
.gallery-thumb.active {
  border: 2px solid var(--gold);
  box-shadow: 0 0 0 1px var(--gold), 0 0 8px rgba(var(--accent-rgb), 0.28);
}

.gallery-thumb:not(.active):hover,
.gallery-thumb:not(.active):focus-visible {
  border-color: var(--gold-dim);
}

/* 单图：保持与普通缩略图一致的正常亮度，不灰化、不加遮罩；仅标记弱交互（不可切换） */
.gallery-thumb.is-single {
  cursor: default;
}
</style>
