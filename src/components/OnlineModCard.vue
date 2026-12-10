<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import type { OnlineMod } from "../online/types";
import { customNameOf, displayTitle, isFavorite } from "../userData";
import { translatedTitleOf } from "../online/translation";
import { galleryImageCount } from "../online/modSource";
import BaseModCard from "./base/BaseModCard.vue";

const props = defineProps<{
  mod: OnlineMod;
  active: boolean;
  thumb?: string | null;
  /**
   * 封面候选（按优先级）：由页面装配层按来源算好。
   * 本地来源的候选里不会有官网 URL，因此“候选全部失败”只会显示占位，不会偷偷请求服务器。
   */
  candidates?: string[] | null;
  /**
   * 本机磁盘事实：来自统一安装索引 installed.localIndex[modId]。
   * 与服务端订阅标记 userInstalled 区分；页面装配层负责取值，卡片不另建判断。
   */
  installed?: boolean;
}>();
const emit = defineEmits<{
  (event: "select", mod: OnlineMod): void;
  /** 右键 / 键盘菜单键：把卡片与原始事件交给页面装配层打开上下文菜单（不改选中态） */
  (event: "context-menu", mod: OnlineMod, menuEvent: MouseEvent | KeyboardEvent): void;
}>();

const { t } = useI18n();

/** 封面候选游标：0=第一候选；候选全部失败才落到占位 */
const triedIndex = ref(0);
const failed = ref(false);

watch(
  () => [props.mod.modId, props.thumb, props.candidates?.join("|") ?? ""] as const,
  () => {
    triedIndex.value = 0;
    failed.value = false;
  },
);

/** 候选顺序由页面层决定（缓存 → 本地文件 → 官网 URL，或本地来源只有前两者） */
const coverCandidates = computed<string[]>(() => {
  const list = (props.candidates ?? []).filter((url) => !!url);
  if (list.length) return list;
  return props.thumb ? [props.thumb] : [];
});

const src = computed<string | null>(() => {
  if (failed.value) return null;
  return coverCandidates.value[triedIndex.value] ?? null;
});

function onImageError() {
  if (triedIndex.value + 1 < coverCandidates.value.length) {
    triedIndex.value += 1;
    return;
  }
  failed.value = true;
}

// v0.5：备注名优先做主标题（原名不再作为副标题叠加）
// v0.2.4：没备注名时，手动翻译过的模组优先显示中文标题（未翻译就原样显示，绝不自动请求）
const custom = computed(() => customNameOf(props.mod.modId));
const translated = computed(() => translatedTitleOf(props.mod.modId));
/** 标题优先级：备注名 > 中文译文 > 官方原标题 */
const title = computed(() => displayTitle(props.mod.modId, translated.value ?? props.mod.title));
/** 有备注名时把官方原名挂在标题 tooltip 上（卡片正文只显示一个名称） */
const titleHint = computed(() => (custom.value ? props.mod.title : null));
const favorited = computed(() => isFavorite(props.mod.modId));
/** API 图集数量：批量索引回填值优先，回退 raw 计数；无元数据为 0 */
const galleryCount = computed(() => props.mod.galleryCount ?? galleryImageCount(props.mod.raw, props.mod.modId));

function formatCount(n: number | null): string {
  if (n === null) return t("labels.unknown");
  if (n < 1000) return String(n);
  return `${(n / 1000).toFixed(n < 10000 ? 1 : 0)}k`;
}

// ---------------- 右键上下文菜单（目标快照由页面层持有，卡片不改变选中态） ----------------

function onContextMenu(menuEvent: MouseEvent): void {
  menuEvent.preventDefault();
  emit("context-menu", props.mod, menuEvent);
}

function onMenuKeydown(menuEvent: KeyboardEvent): void {
  if (menuEvent.key === "ContextMenu" || (menuEvent.shiftKey && menuEvent.key === "F10")) {
    menuEvent.preventDefault();
    emit("context-menu", props.mod, menuEvent);
  }
}
</script>

<template>
  <BaseModCard
    :title="title"
    :title-hint="titleHint"
    :cover-url="src"
    :fallback-text="mod.title.slice(0, 2)"
    :favorited="favorited"
    :workshop-id="mod.modId"
    :author="mod.creator"
    :installed="installed === true"
    :active="active"
    :gallery-count="galleryCount"
    @click="emit('select', mod)"
    @img-error="onImageError"
    @contextmenu="onContextMenu"
    @keydown="onMenuKeydown"
  >
    <!-- 封面右上角：本机已安装角标（磁盘事实，低视觉权重，不占卡片正文行高） -->
    <template #badges>
      <span v-if="installed === true" class="badge installed installed-badge">{{ t("online.cardInstalled") }}</span>
    </template>
    <!-- 第一行 meta：在线状态徽章 + 安装数 -->
    <template #meta-top>
      <span v-if="mod.updateAvailable" class="badge warn">{{ t("online.cardUpdate") }}</span>
      <span v-else-if="mod.userInstalled" class="badge sub">{{ t("online.cardSubscribed") }}</span>
      <span>
        {{ t("online.cardInstalls", { n: formatCount(mod.installs) + (mod.installsTruncated ? "+" : "") }) }}
      </span>
    </template>
  </BaseModCard>
</template>

<style scoped>
/* 在线卡片的状态徽章样式 */
.badge {
  display: inline-flex;
  align-items: center;
  padding: 1px 8px;
  font-size: calc(var(--card-font-size) * 0.75);
  border-radius: 999px;
  border: 1px solid var(--line);
  background: var(--panel-hi);
  color: var(--muted);
  white-space: nowrap;
}
.badge.warn {
  border-color: var(--danger-border);
  color: var(--danger-text);
  background: var(--danger-surface-top);
}
.badge.sub {
  border-color: rgba(var(--info-rgb), 0.45);
  color: var(--info-text);
  background: var(--panel-hi);
}
.badge.installed {
  border-color: var(--ok-border);
  color: var(--ok-text);
  background: var(--ok-surface-top);
}
.installed-badge {
  position: absolute;
  top: 5px;
  right: 5px;
  letter-spacing: calc(0.5px * var(--ui-tracking));
  white-space: nowrap;
  pointer-events: none;
}
</style>
