<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import type { DownloadProgress, OnlineMod, PendingRegistration } from "../../online/types";
import type { InstalledIndexEntry } from "../../types";
import { sourceLabel, translateBackendMessage } from "../../format";
import { isRemoteThumbnail } from "../../online/modSource";
import ModImagePreview from "../common/ModImagePreview.vue";
import ModInfoFields from "../common/ModInfoFields.vue";
import OnlineImageGallery from "./OnlineImageGallery.vue";

/**
 * 在线页右侧详情面板（纯展示）。
 *
 * 所有取值都在 `useOnlineDetail` / `useOnlineInstall` / `useOnlineFavorite` 里算好，
 * 这里只负责排版与事件上抛：不持有状态、不发请求、不推断业务规则。
 *
 * 注意：本组件自带 scoped 样式（scoped 样式不会穿透到子组件），
 * 因此 `.online-error` / `.online-note-box` 两条与父页面共用的规则在这里重复了一份，
 * 保证从 OnlineBrowser 迁出后视觉效果完全一致。
 */
const props = defineProps<{
  mod: OnlineMod | null;
  thumb: string | null;
  /** 封面备用候选 URL（首选 404 后依次回退）；不传时退回单个 `thumb` */
  candidates?: string[] | null;
  /** 图集：官方 Detail 提取出的全部有效图片 URL（首图作主封面，其余轮播） */
  images?: string[] | null;
  /** url → 解析后地址（本地 asset / 远程 / null 待查），由父级缓存解析层注入 */
  sourceMap?: Record<string, string | null> | null;
  /** 已完成本地缓存查询的 url */
  checkedUrls?: string[] | null;
  /** 父组件后台封面下载失败回执计数：递增即结束进行中阶段，避免一直转圈 */
  coverFailTick?: number;
  /**
   * 封面来源（收藏是聚合视图，同一面板要同时服务两种来源）：
   * `local` = 本机已安装副本，封面只能来自本机文件，重试只走本地封面恢复；
   * `online` = 纯在线条目，沿用官网缩略图链路。默认 online 保持既有调用方行为。
   */
  coverMode?: "online" | "local";
  title: string;
  subtitle: string | null;
  tags: string[];
  // 翻译
  translateLabel: string;
  translateProvider: string | null;
  translateNote: string | null;
  translateDisabled: boolean;
  translateActive: boolean;
  // 收藏 / 备注
  favorited: boolean;
  canFavorite: boolean;
  favBusy: boolean;
  favError: string | null;
  renameBusy: boolean;
  // 字段
  ratingText: string;
  sizeText: string;
  diskText: string;
  versionText: string;
  createdText: string | null;
  updatedText: string | null;
  localEntry: InstalledIndexEntry | null;
  localIndexError: string | null;
  /**
   * 待处理任务，两种阶段严格区分：
   * - stagedPending：下载解压已完成，文件仍在游戏盘暂存目录，**尚未安装**，等待用户点击安装；
   * - statusPending：文件已在正式目录，只差状态/元数据登记，等待用户点击完成登记。
   */
  stagedPending?: PendingRegistration | null;
  statusPending?: PendingRegistration | null;
  /** 「安装」进行中 */
  stagedBusy?: boolean;
  /** 「完成登记」进行中 */
  completeBusy?: boolean;
  /** 待处理操作失败信息（已按当前语言翻译） */
  pendingActionError?: string | null;
  // 安装 / 下载队列
  primaryAction: "install" | "uninstall-local";
  subscribeLabel: string;
  subscribeBusy: boolean;
  installing: boolean;
  /** 下载已暂停，临时文件保留 */
  paused: boolean;
  /** 排队中（尚未开始） */
  queued: boolean;
  /** 队列位次（1 起） */
  queuePos: number | null;
  /** 已请求取消、等待后端收尾 */
  cancelRequested: boolean;
  progress: DownloadProgress | null;
  actionMessage: string | null;
  installError: string | null;
  installNote: string | null;
  openingWeb: boolean;
  /** 「打开所在文件夹」请求进行中 */
  revealingFolder: boolean;
  // 详情
  descText: string | null;
  detailLoading: boolean;
  detailError: string | null;
  /** 断网且本地无详情缓存：显示友好提示，不显示任何 DNS / 传输层报错 */
  detailUncached: boolean;
  /** 「刷新 Mod 信息」进行中：面板只呈现按钮状态，请求由父页面组合层发起 */
  infoRefreshing: boolean;
}>();

/** 覆盖确认勾选 / 需要覆盖时的提示开关（v-model 双向绑定，父组件持有真源） */
const needForce = defineModel<boolean>("needForce", { default: false });
const forceOverwrite = defineModel<boolean>("forceOverwrite", { default: false });

const emit = defineEmits<{
  (event: "refresh-cover"): void;
  /** 刷新官方元数据（标题 / 描述 / 版本 / 时间 / 评分等），与本地 / 收藏详情同一个入口语义 */
  (event: "refresh-info"): void;
  (event: "translate"): void;
  (event: "toggle-favorite"): void;
  (event: "rename"): void;
  (event: "install"): void;
  /** 手动安装已暂存的任务（第二阶段正式安装） */
  (event: "install-staged"): void;
  /** 手动完成遗留任务的状态/元数据登记 */
  (event: "complete-registration"): void;
  (event: "leave-queue"): void;
  (event: "uninstall"): void;
  (event: "stop-install"): void;
  (event: "open-webpage"): void;
  (event: "reveal-folder"): void;
}>();

const { t } = useI18n();

/** 「更多信息」与本地 / 收藏详情共用同一字段组：只把缺失态显式标注出来 */
const versionMissing = computed(
  () => !props.versionText || props.versionText === t("labels.notProvided"),
);
const ratingMissing = computed(
  () => !props.ratingText || props.ratingText === t("labels.notProvided"),
);

/** 在线封面重试阶段：获取地址 → 排队下载 → 完成 / 失败（无逐字节进度） */
type CoverStage = "idle" | "fetching" | "downloading" | "done" | "failed";
const coverStage = ref<CoverStage>("idle");
const previewOpen = ref(false);
/** 在线封面加载失败（失败态由图集组件 @error 耗尽后回执驱动，不发请求） */
const thumbFailed = ref(false);

/** 去重保序的封面候选；未传 candidates 时退回单个 thumb */
const coverCandidates = computed<string[]>(() => {
  const list = (props.candidates ?? []).filter((u): u is string => !!u && u.trim().length > 0);
  const merged = list.length > 0 ? list : props.thumb ? [props.thumb] : [];
  return [...new Set(merged)];
});

/** 图集列表：优先后端注入的全量图片；缺失时只回退首张封面（单图），不把重试候选拆成多张幻灯片 */
const galleryList = computed<string[]>(() => {
  const injected = (props.images ?? [])
    .filter((u): u is string => !!u && u.trim().length > 0)
    .map((u) => u.trim());
  if (injected.length > 0) return [...new Set(injected)];
  const fallback = coverCandidates.value[0] ?? null;
  return fallback ? [fallback] : [];
});

/** 与图集组件同一口径的缓存解析：本地 asset 直出；远程查 sourceMap，未回填时保留原 URL */
function resolvePreviewSrc(url: string): string {
  if (!isRemoteThumbnail(url)) return url;
  const map = props.sourceMap;
  if (!map) return url;
  const hit = map[url];
  return hit ?? url;
}

/** 大图可切换列表：沿用 Gallery 最终顺序，条目按同一解析口径回填 */
const previewImages = computed<string[]>(() =>
  galleryList.value.map((u) => resolvePreviewSrc(u)).filter((u): u is string => !!u && !!u.trim()),
);

/** 大图打开时对齐当前图集所在下标 */
const previewStartIndex = computed(() =>
  Math.max(0, previewImages.value.indexOf(currentSrc.value ?? "")),
);

/** 当前图集组件实际可显示的封面地址（null = 无可用图，走占位图） */
const currentSrc = ref<string | null>(props.thumb);

/** 封面成功 / 失败轻提示（与本地详情同一套 .app-toast 全局样式） */
const coverToast = ref<{ text: string; kind: "ok" | "error" } | null>(null);
let coverToastTimer: number | null = null;
function showCoverToast(text: string, kind: "ok" | "error" = "ok"): void {
  coverToast.value = { text, kind };
  if (coverToastTimer !== null) window.clearTimeout(coverToastTimer);
  coverToastTimer = window.setTimeout(() => {
    coverToast.value = null;
    coverToastTimer = null;
  }, 3200);
}

/** 进行中阶段的可见文案（完成 / 失败走 toast，不在此长期占位） */
const coverStatusText = computed(() => {
  if (coverStage.value === "fetching") return t("detail.coverFetching");
  if (coverStage.value === "downloading") return t("detail.coverDownloading");
  return null;
});

/** 图集当前可显示地址回执：同步给面板供预览层使用 */
function onGalleryCurrent(src: string | null): void {
  currentSrc.value = src;
  if (src) coverStage.value = "done";
}

/** 图集全部候选都 404：结束下载中阶段，落占位图并给出失败提示 */
function onGalleryAllFailed(): void {
  thumbFailed.value = true;
  coverStage.value = "failed";
  showCoverToast(t("detail.coverLoadFailed"), "error");
}

function openCoverPreview(): void {
  if (!currentSrc.value || thumbFailed.value) return;
  previewOpen.value = true;
}

/** 长描述折叠：与本地详情页保持同一套阈值 */
const DESC_COLLAPSE_AT = 260;
const descExpanded = ref(false);
const descLong = computed(() => {
  const text = props.descText;
  if (!text) return false;
  return text.length > DESC_COLLAPSE_AT || text.split("\n").length > 8;
});
const descClamped = computed(() => descLong.value && !descExpanded.value);

/** 复制 Workshop ID：优先 Clipboard API，失败退回 textarea + execCommand */
const copied = ref(false);
let copyTimer: number | null = null;
async function copyWorkshopId(): Promise<void> {
  if (!props.mod) return;
  const text = String(props.mod.modId);
  let ok = false;
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      ok = true;
    }
  } catch {
    ok = false;
  }
  if (!ok) {
    try {
      const area = document.createElement("textarea");
      area.value = text;
      area.setAttribute("readonly", "");
      area.style.position = "fixed";
      area.style.top = "-1000px";
      area.style.opacity = "0";
      document.body.appendChild(area);
      area.select();
      ok = document.execCommand("copy");
      document.body.removeChild(area);
    } catch {
      ok = false;
    }
  }
  copied.value = ok;
  if (copyTimer !== null) window.clearTimeout(copyTimer);
  copyTimer = window.setTimeout(() => {
    copied.value = false;
    copyTimer = null;
  }, 2400);
}

onBeforeUnmount(() => {
  if (copyTimer !== null) window.clearTimeout(copyTimer);
  if (coverToastTimer !== null) window.clearTimeout(coverToastTimer);
});

// 换模组：清掉上一条详情留下的封面地址 / 预览态，避免旧图片被当成新模组的当前图
watch(
  () => props.mod?.modId,
  () => {
    currentSrc.value = props.thumb ?? null;
    previewOpen.value = false;
  },
);

// 换模组 / 图集列表变化时重置折叠状态与封面失败态
watch(
  () => [props.mod?.modId, galleryList.value.join("|")],
  () => {
    descExpanded.value = false;
    thumbFailed.value = false;
    coverStage.value = "idle";
    previewOpen.value = false;
  },
);

// 后台封面下载失败回执：结束进行中阶段并落占位图（失败 toast 由父组件统一给出）
watch(
  () => props.coverFailTick,
  (tick, prev) => {
    if (tick === prev) return;
    if (coverStage.value === "fetching" || coverStage.value === "downloading") {
      thumbFailed.value = true;
      coverStage.value = "failed";
    }
  },
);
</script>

<template>
  <div class="detail-header">
    <h2>{{ t("online.detailTitle") }}</h2>
  </div>

  <div v-if="!mod" class="detail-empty">
    {{ t("online.detailEmpty") }}<br />
    <span class="note">{{ t("online.detailEmptyNote") }}</span>
  </div>

  <div v-else class="detail-body">
    <!-- ① 识别区：封面 + 名称 + 标签 -->
    <section class="dv-zone dv-ident">
      <div class="cover-frame">
        <OnlineImageGallery
          :images="galleryList"
          :source-map="sourceMap"
          :checked-urls="checkedUrls"
          :fallback-src="thumb"
          :alt="t('detail.imagePreviewOpen')"
          @update:current="onGalleryCurrent"
          @preview="openCoverPreview"
          @all-failed="onGalleryAllFailed"
        >
          <template #placeholder>
            <div class="no-cover-box">
              {{ coverMode === "local" ? t("detail.coverMissing") : t("online.noThumbnail") }}
            </div>
          </template>
        </OnlineImageGallery>
      </div>
      <p v-if="coverStatusText" class="cover-status">{{ coverStatusText }}</p>

      <h3 class="detail-title">{{ title }}</h3>
      <div v-if="subtitle" class="detail-title-orig">{{ subtitle }}</div>

      <div v-if="tags.length" class="detail-badges">
        <span v-for="name in tags" :key="name" class="badge">{{ name }}</span>
      </div>

      <!-- 基本信息：Workshop ID（可复制）+ 文件体积，紧凑横排 -->
      <div class="basic-row">
        <button
          type="button"
          class="basic-chip basic-chip-copy"
          :title="copied ? t('online.copied') : t('online.copyIdTitle')"
          :aria-label="`${t('detail.workshopId')}: ${mod.modId}`"
          @click="copyWorkshopId"
        >
          <span class="chip-label">{{ t("detail.workshopId") }}</span>
          <span class="chip-value">{{ mod.modId }}</span>
        </button>
        <span class="basic-chip">
          <span class="chip-label">{{ t("online.fileSize") }}</span>
          <span class="chip-value">{{ sizeText }}</span>
        </span>
      </div>
    </section>

    <!-- ② 操作区（v2.0 前置）：主操作 → 常用辅助 → 次要操作 -->
    <section class="dv-zone dv-zone-actions">
      <h4 class="dv-zone-title">{{ t("detailPanel.actions") }}</h4>

      <!-- 主操作：安装 / 卸载 / 移出队列。
           已暂存时主按钮隐藏：此时唯一正确的动作是待安装区块里的「安装」，
           避免同时出现两个行为不同却都叫「安装」的按钮。 -->
      <div v-if="!stagedPending" class="detail-actions">
        <!-- 排队中：按钮依然可点（点它 = 移出队列），用户可立即去操作别的模组 -->
        <button
          v-if="queued"
          type="button"
          class="primary queued"
          :title="t('downloader.leaveQueue')"
          @click="emit('leave-queue')"
        >
          {{ subscribeLabel }}
        </button>
        <button
          v-else-if="primaryAction === 'install'"
          type="button"
          class="primary"
          :disabled="subscribeBusy"
          @click="emit('install')"
        >
          {{ subscribeLabel }}
        </button>
        <button v-else type="button" class="danger" :disabled="subscribeBusy" @click="emit('uninstall')">
          {{ subscribeLabel }}
        </button>
      </div>

      <div v-if="actionMessage" class="online-message">{{ actionMessage }}</div>

      <!-- 待安装（staged_install）：下载/解压/校验已完成，但文件仍在游戏盘暂存目录，
           必须由用户点击「安装」才执行正式安装；此区块不得声称已安装 -->
      <div v-if="stagedPending" class="pending-block">
        <span class="badge sub">{{ t("online.stagedInstallBadge") }}</span>
        <div class="pending-note">{{ t("online.stagedInstallNote") }}</div>
        <div v-if="stagedPending.folderName" class="pending-path">
          {{ t("online.stagedInstallTarget", { folder: stagedPending.folderName }) }}
        </div>
        <button
          type="button"
          class="primary"
          :disabled="stagedBusy"
          @click="emit('install-staged')"
        >
          {{ stagedBusy ? t("online.stagedInstalling") : t("online.stagedInstallAction") }}
        </button>
      </div>

      <!-- 待完成登记（status_pending）：文件已在正式目录，只差 mod-status.json / 元数据 -->
      <div v-else-if="statusPending" class="pending-block">
        <span class="badge sub">{{ t("online.statusPendingBadge") }}</span>
        <div class="pending-note">{{ t("online.statusPendingNote") }}</div>
        <div v-if="statusPending.path" class="pending-path">{{ statusPending.path }}</div>
        <button
          type="button"
          class="primary"
          :disabled="completeBusy"
          @click="emit('complete-registration')"
        >
          {{ completeBusy ? t("online.completingRegistration") : t("online.completeRegistrationAction") }}
        </button>
      </div>

      <!-- 待处理操作失败：优先本轮错误，其次后端记录的上次失败原因 -->
      <div v-if="pendingActionError" class="online-error">{{ pendingActionError }}</div>
      <div v-else-if="!stagedPending && statusPending?.lastError" class="online-error">
        {{ translateBackendMessage(statusPending.lastError) }}
      </div>

      <div v-if="installing || progress" class="online-progress">
        <div class="bar">
          <div class="fill" :style="{ width: (progress?.percent ?? 0) + '%' }"></div>
        </div>
        <div class="note">
          {{ progress?.phase ?? t("online.preparing") }} ·
          {{ ((progress?.received ?? 0) / 1024 / 1024).toFixed(1) }} MB
          <template v-if="progress && progress.total > 0">
            / {{ (progress.total / 1024 / 1024).toFixed(1) }} MB
          </template>
        </div>
      </div>

      <label v-if="needForce" class="online-force">
        <input v-model="forceOverwrite" type="checkbox" />
        {{ t("online.overwriteConfirm") }}
      </label>

      <div v-if="installError" class="online-error">{{ installError }}</div>

      <!-- 辅助操作单行：收藏、翻译、打开文件夹、重装、停止、网站浏览、备注名 -->
      <div class="detail-actions">
        <button
          type="button"
          class="fav-btn"
          :class="{ active: favorited }"
          :disabled="!canFavorite || favBusy"
          :title="t('favorites.favoriteTitle')"
          :aria-label="favorited ? t('favorites.favorited') : t('favorites.favorite')"
          @click="emit('toggle-favorite')"
        >
          <span class="fav-star">{{ favorited ? "⭐" : "☆" }}</span>
          <span class="sr-only">{{ favorited ? t("favorites.favorited") : t("favorites.favorite") }}</span>
        </button>
        <button
          type="button"
          class="fav-btn"
          :class="{ active: translateActive }"
          :disabled="translateDisabled"
          :title="t('translate.triggerTitle')"
          :aria-label="translateLabel"
          @click="emit('translate')"
        >
          <span class="fav-star">🌐</span>
          <span class="sr-only">{{ translateLabel }}</span>
        </button>
        <button
          v-if="primaryAction === 'uninstall-local'"
          type="button"
          class="dv-btn-ghost icon-btn"
          :disabled="revealingFolder"
          :title="t('detail.openFolder')"
          :aria-label="t('detail.openFolder')"
          @click="emit('reveal-folder')"
        >
          <span aria-hidden="true">📁</span>
          <span class="sr-only">{{ revealingFolder ? t("detail.opening") : t("detail.openFolder") }}</span>
        </button>
        <button
          v-if="installing || paused"
          type="button"
          class="dv-btn-ghost icon-btn"
          :disabled="cancelRequested"
          :title="t('online.cancelDownload')"
          :aria-label="t('online.cancelDownload')"
          @click="emit('stop-install')"
        >
          <span aria-hidden="true">⏹</span>
          <span class="sr-only">{{ cancelRequested ? t("downloader.stopping") : t("online.cancelDownload") }}</span>
        </button>
        <button
          type="button"
          class="dv-btn-ghost icon-btn"
          :disabled="openingWeb"
          :title="t('online.browseSite')"
          :aria-label="t('online.browseSite')"
          @click="emit('open-webpage')"
        >
          <svg
            viewBox="0 0 24 24"
            width="16"
            height="16"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
          >
            <path d="M15 3h6v6" />
            <path d="M10 14 21 3" />
            <path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6" />
          </svg>
          <span class="sr-only">{{ t("online.browseSite") }}</span>
        </button>
        <button
          type="button"
          class="dv-btn-ghost icon-btn"
          :disabled="!canFavorite || renameBusy"
          :title="t('favorites.renameTitle')"
          :aria-label="t('favorites.rename')"
          @click="emit('rename')"
        >
          <span aria-hidden="true">📝</span>
          <span class="sr-only">{{ t("favorites.rename") }}</span>
        </button>
      </div>
      <!-- 刷新官方元数据：与本地 / 收藏详情同一个入口（只动信息，不动封面） -->
      <div class="dv-action-row">
        <button
          type="button"
          class="dv-btn-ghost info-refresh-btn"
          :disabled="infoRefreshing"
          :title="t('detail.refreshInfoTitle')"
          :aria-label="infoRefreshing ? t('detail.refreshingInfo') : t('detail.refreshInfo')"
          @click="emit('refresh-info')"
        >
          <span class="info-refresh-glyph" aria-hidden="true">⟳</span>
          <span>{{ infoRefreshing ? t("detail.refreshingInfo") : t("detail.refreshInfo") }}</span>
        </button>
      </div>
      <div v-if="favError" class="online-error">{{ favError }}</div>
    </section>

    <!-- ③ 描述区（v2.1）：夹在主操作与其他操作之间，长文本折叠 -->
    <section class="dv-zone dv-zone-desc">
      <h4 class="dv-zone-title">{{ t("online.description") }}</h4>
      <div v-if="descText" class="dv-desc" :class="{ clamped: descClamped }">{{ descText }}</div>
      <div v-else-if="detailLoading" class="note">{{ t("online.loading") }}</div>
      <div v-else-if="detailError" class="note">{{ detailError }}</div>
      <div v-else-if="detailUncached" class="note">{{ t("online.detailUncached") }}</div>
      <div v-else class="note">{{ t("online.noDetail") }}</div>
      <button v-if="descLong" type="button" class="dv-desc-toggle" @click="descExpanded = !descExpanded">
        {{ descExpanded ? t("detailPanel.collapse") : t("detailPanel.expand") }}
      </button>
    </section>

    <!-- ⑤ 状态区：本机安装状态 / 是否可更新 -->
    <section class="dv-zone dv-zone-status">
      <h4 class="dv-zone-title">{{ t("detailPanel.status") }}</h4>
      <div class="field">
        <span class="k">{{ t("online.localState") }}</span>
        <span class="v source-cell" :class="{ missing: !localEntry }">
          <template v-if="localEntry">
            <span v-if="statusPending" class="badge sub">
              {{ t("online.statusPendingBadge") }}
            </span>
            <span class="badge" :class="'source-' + localEntry.source">
              {{ sourceLabel(localEntry.source) }}
            </span>
            <span class="note" style="margin: 0">
              {{ localEntry.kind }} / {{ localEntry.folderName }}
            </span>
          </template>
          <!-- 已暂存但尚未安装：本地目录里确实没有它，必须说清楚原因 -->
          <template v-else-if="stagedPending">
            <span class="badge sub">{{ t("online.stagedInstallBadge") }}</span>
            <span class="note" style="margin: 0">{{ t("online.stagedInstallNotInstalled") }}</span>
          </template>
          <template v-else>{{ t("online.notInstalled") }}</template>
        </span>
      </div>
      <div v-if="stagedPending" class="note">
        {{ t("online.stagedInstallNote") }}
      </div>
      <div v-else-if="statusPending" class="note">
        {{ t("online.statusPendingNote") }}
      </div>
      <div v-if="localIndexError" class="online-error">
        {{ t("online.localIndexError", { err: localIndexError }) }}
      </div>
      <div class="field">
        <span class="k">{{ t("online.updateAvailable") }}</span>
        <span class="v">{{ mod.updateAvailable ? t("online.yes") : t("online.yesOrUnknown") }}</span>
      </div>
    </section>

    <!-- ⑥ 更多信息：与本地 / 收藏详情共用 ModInfoFields（同一字段顺序 / 标签 / 缺失态）。
         发布时间取服务端 createDate，更新时间取 lastUpdate，二者不混用；
         服务端磁盘占用、内部状态串与服务端订阅标记属内部信息，不在普通界面展示。 -->
    <section class="dv-zone dv-zone-meta">
      <h4 class="dv-zone-title">{{ t("detailPanel.more") }}</h4>
      <ModInfoFields
        :author="mod.creator"
        :created-text="createdText"
        :updated-text="updatedText"
        :version-text="versionText"
        :version-missing="versionMissing"
        :installs="mod.installs"
        :installs-truncated="mod.installsTruncated"
        :rating-text="ratingText"
        :rating-missing="ratingMissing"
      />
    </section>
  </div>

  <ModImagePreview
    v-if="previewOpen && currentSrc && !thumbFailed"
    :url="currentSrc"
    :images="previewImages"
    :start-index="previewStartIndex"
    @close="previewOpen = false"
  />

  <!-- 封面重试成功 / 失败轻提示（固定右下角，复用全局 .app-toast） -->
  <div v-if="coverToast" class="app-toast" :class="coverToast.kind">{{ coverToast.text }}</div>
</template>

<style scoped>
/* 解析自 OnlineBrowser：只保留面板自身的消息 / 进度 / 覆盖确认样式。
   分区与折叠样式已统一抽到 style.css 的 .dv-* （本地与在线详情页共用同一套）。 */
.detail-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  margin-top: 8px;
}
.online-message {
  margin-top: 10px;
  font-size: calc(11.5px * var(--global-scale));
  color: var(--gold);
}
.online-error {
  margin-top: 10px;
  padding: 8px 10px;
  border: 1px solid rgba(var(--danger-rgb), 0.45);
  border-radius: 3px;
  background: rgba(var(--danger-rgb), 0.08);
  color: var(--danger-text);
  font-size: calc(11.5px * var(--global-scale));
  line-height: 1.7;
  white-space: pre-wrap;
}
.online-note-box {
  margin-top: 10px;
  padding: 8px 10px;
  border: 1px solid var(--line);
  border-radius: 3px;
  background: var(--bg-panel-deep);
  color: var(--parch-dim);
  font-size: calc(11px * var(--global-scale));
  line-height: 1.7;
  white-space: pre-wrap;
  font-family: var(--font-mono);
}
/* 待处理任务区块（待安装 / 待完成登记）：金色描边卡片，与主操作区分但不抢视觉 */
.pending-block {
  margin-top: 10px;
  padding: 10px 12px;
  border: 1px solid var(--line-gold, var(--line));
  border-radius: 4px;
  background: var(--bg-panel-deep);
  display: flex;
  flex-direction: column;
  gap: 6px;
  align-items: flex-start;
}
.pending-note {
  font-size: calc(11.5px * var(--global-scale));
  line-height: 1.7;
  color: var(--parch-dim);
  white-space: pre-wrap;
}
.pending-path {
  font-family: var(--font-mono);
  font-size: calc(11px * var(--global-scale));
  color: var(--parch-dim);
  word-break: break-all;
}
.online-progress {
  margin-top: 10px;
}.online-progress .bar {
  height: 6px;
  border-radius: 3px;
  background: var(--surface-track);
  border: 1px solid var(--line);
  overflow: hidden;
}
.online-progress .fill {
  height: 100%;
  background: linear-gradient(90deg, var(--gold-dim), var(--gold));
  transition: width 0.2s ease;
}
.online-force {
  display: flex;
  gap: 8px;
  align-items: flex-start;
  margin-top: 12px;
  font-size: calc(11.5px * var(--global-scale));
  line-height: 1.6;
  color: var(--danger-text);
}

/* 辅助操作行统一间距 */
.dv-action-secondary {
  display: flex;
  gap: 8px;
  flex-wrap: wrap;
  margin-top: 8px;
}
</style>
