<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { initials } from "../../format";

/**
 * 模组卡片底座组件：统一渲染封面、标题、ID、作者等共有结构。
 * 本地卡片和在线卡片通过 slot 传入各自专属的角标和状态按钮。
 *
 * 卡片骨架（各区域高度规则，禁止由可选内容撑高整卡）：
 *   .card-thumb  —— 16:9 封面（宽度由网格列决定，高度等比）
 *   .card-title  —— 固定两行高（2.88em），一行标题也占满两行，超两行省略号截断
 *   .card-divider —— 标题区与信息区之间的淡虚线（绝对定位，不参与布局、不改卡高）
 *   .card-meta.meta-top —— 底部操作行，`min-height: var(--card-action-row-height)`
 *   .card-meta.meta-info —— ID / 作者信息行（ID 带 `.card-id`，列表模式下只隐藏它）
 *   .card-body  —— `flex: 1 1 auto`，填充 Grid 行拉伸留下的剩余高度
 * 名称只占一行标题：有自定义备注名时直接用它替换原名，不再额外渲染原名副标题行。
 */
const props = withDefaults(
  defineProps<{
    /** 主标题（已由调用方算好优先级：备注名 > 译文 > 原名） */
    title: string;
    /** 标题悬停提示：有备注名时传原名，否则留空沿用标题本身 */
    titleHint?: string | null;
    /** 封面图 URL，null 时显示占位 */
    coverUrl?: string | null;
    /** 占位图上显示的首字母缩写（不传则自动从标题生成） */
    fallbackText?: string;
    /** 是否收藏（显示 ⭐ 角标） */
    favorited?: boolean;
    /** 模组 ID（显示为 #xxx），null/0 时显示"无数字ID" */
    workshopId?: string | number | null;
    /** 作者名 */
    author?: string | null;
    /** 本机已安装状态：由调用方按本地扫描或统一安装索引传入，卡片不反推 */
    installed?: boolean;
    /** 卡片 meta 行附加信息（如本地模组安装时间），null/空时不渲染 */
    extraMeta?: string | null;
    /** 是否激活态 */
    active?: boolean;
    /**
     * API 原始图集有效图片数量（≥ 2 显示多图标志）；无可靠元数据传 0，不猜成多图。
     * 计数口径与 `galleryImageCount` 一致：只数 `imageUrls[]` 有效条目，Cover 不计入。
     */
    galleryCount?: number;
  }>(),
  {
    titleHint: null,
    coverUrl: null,
    fallbackText: "",
    favorited: false,
    workshopId: null,
    author: null,
    installed: false,
    extraMeta: null,
    active: false,
    galleryCount: 0,
  },
);

const multiGallery = computed(() => Number(props.galleryCount) >= 2);

const emit = defineEmits<{
  (event: "img-error"): void;
}>();

const { t } = useI18n();

const imgFailed = computed(() => false); // 由父组件控制时传入，这里只做占位
const fallback = computed(() => props.fallbackText || initials(props.title));

const displayId = computed(() => {
  if (props.workshopId && props.workshopId !== 0) return `#${props.workshopId}`;
  return t("card.noNumericId");
});
</script>

<template>
  <button class="mod-card" :class="{ active }" type="button">
    <div class="card-thumb">
      <img
        v-if="coverUrl && !imgFailed"
        :src="coverUrl"
        alt=""
        draggable="false"
        @error="emit('img-error')"
      />
      <div v-else class="placeholder">{{ fallback }}</div>
      <span v-if="favorited" class="fav-badge" :title="t('favorites.badgeTitle')">⭐</span>
      <span v-if="!coverUrl" class="no-cover">{{ t("card.noCover") }}</span>
      <!-- 多图标志：封面内部右下角，深色圆角底座 + 后方两张白色线框矩形 + 最前方纯白实心矩形（无数量 chip）；
           非按钮，点击冒泡回卡片原有封面点击；悬停在标志上显示可见提示（含图集数量） -->
      <span
        v-if="multiGallery"
        class="multi-image-badge"
        role="img"
        :title="t('card.multiImageBadgeHint', { count: galleryCount })"
        :aria-label="t('card.multiImageBadgeHint', { count: galleryCount })"
      >
        <svg viewBox="0 0 24 24" aria-hidden="true">
          <rect x="10.5" y="3" width="11" height="12" rx="1.5" />
          <rect x="7.5" y="5.5" width="11" height="12" rx="1.5" />
          <rect x="3" y="8" width="13" height="13" rx="2" class="front-card" />
        </svg>
        <span class="multi-image-tip" role="tooltip">
          {{ t('card.multiImageBadgeHint', { count: galleryCount }) }}
        </span>
      </span>
      <!-- 额外角标 slot：来源角标、可更新红标等 -->
      <slot name="badges" />
    </div>
    <div class="card-body" :class="{ 'is-installed': installed }">
      <!-- 信息区边缘条 slot：本地身份条之外的附加竖条（已启用状态侧边栏等） -->
      <slot name="body-bar" />
      <div class="card-title" :title="titleHint || title">{{ title }}</div>
      <!-- 分隔线：标题区与信息区之间的一条淡虚线（纯装饰，绝对定位、不参与布局，
           因此不改变卡片高度；显隐由设置项 html[data-card-divider] 驱动） -->
      <span class="card-divider" aria-hidden="true"></span>
      <!-- 底部操作行：只要调用方提供了 meta-top 槽这一行就恒定存在（哪怕内容为空），
           行高由 style.css 的 --card-action-row-height 固定。本地卡片的启用控件、
           在线卡片的状态徽章都只是行内元素，不能反过来决定这一行的高度。 -->
      <div v-if="$slots['meta-top']" class="card-meta meta-top">
        <slot name="meta-top" />
      </div>
      <!-- ID / 作者信息行：具名 class `meta-info`，列表模式按语义隐藏 ID（`.card-id`），
           不再靠 `> span:first-child` 之类的 DOM 顺序判断，避免误伤 meta-top 里的
           启用控件 / ⚙️ / 状态徽章。 -->
      <div class="card-meta meta-info">
        <span class="card-id">{{ displayId }}</span>
        <span v-if="author" class="author">{{ author }}</span>
        <span v-else class="author missing">{{ t("card.authorMissing") }}</span>
        <span v-if="extraMeta" class="extra-meta">{{ extraMeta }}</span>
      </div>
    </div>
  </button>
</template>

<style scoped>
/* 卡片基础样式已在全局 style.css 的 .mod-card / .card-* 里定义，
   这里只补充 BaseModCard 特有的少量样式。 */

/* 角标 slot 容器：绝对定位在封面图右上角 */
.card-thumb :slotted([name="badges"]) {
  position: absolute;
  top: 0;
  right: 0;
}

/* 多图标志：封面内部右下角，深色圆角方形底座 + 固定白色三层矩形轮廓；前方矩形内部空白。
   标志本身保持指针事件（悬停提示需要接收鼠标），但不是按钮，点击仍冒泡回卡片封面点击。 */
.multi-image-badge {
  position: absolute;
  bottom: 6px;
  right: 6px;
  display: inline-flex;
  align-items: center;
  padding: 4px;
  border-radius: 7px;
  border: 1px solid rgba(var(--sheen-rgb), 0.22);
  background: rgba(var(--shadow-rgb), 0.92);
  color: #fff;
  z-index: 10;
}

.multi-image-badge svg {
  width: 16px;
  height: 16px;
  display: block;
  fill: none;
  stroke: currentColor;
  stroke-width: 2.2;
  stroke-linecap: round;
  stroke-linejoin: round;
}

/* 最前方相片：纯白实心填充，无线框描边，内部不绘制任何图案 */
.multi-image-badge .front-card {
  fill: currentColor;
  stroke: none;
}

/* 可见悬停提示：定位在标志上方，右对齐，不被封面容器裁切；pointer-events 关闭，不拦截封面点击 */
.multi-image-tip {
  position: absolute;
  bottom: calc(100% + 6px);
  right: 0;
  z-index: 20;
  white-space: nowrap;
  padding: 4px 8px;
  border-radius: 6px;
  border: 1px solid var(--line);
  background: rgba(var(--shadow-rgb), 0.95);
  color: #fff;
  font-size: 11px;
  line-height: 1.4;
  opacity: 0;
  visibility: hidden;
  transition: opacity 0.15s ease;
  pointer-events: none;
}

.multi-image-badge:hover .multi-image-tip,
.multi-image-badge:focus-visible .multi-image-tip {
  opacity: 1;
  visibility: visible;
}
</style>
