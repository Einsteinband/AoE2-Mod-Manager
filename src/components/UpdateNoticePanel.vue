<script setup lang="ts">
/**
 * 版本更新通知面板（右下角常驻浮层）。
 *
 * 职责：
 * - 展示检测到的新版本号、当前版本号与双语更新日志；
 * - 面板内切换简体中文 / English，只改本面板显示语言，不改软件整体语言；
 * - 切换语言不重新请求 GitHub；日志与当前 Release 版本绑定。
 *
 * 边界：
 * - 更新日志复用现有 `check_update` 返回的 `notes`，不另建第二套版本检测；
 * - Markdown 走既有安全渲染（`renderReleaseMarkdown`，先转义再拼标签），不使用 v-html 裸串；
 * - 「立即更新 / 稍后提醒 / 打开 Release / 蓝奏云」全部抛事件给上层，沿用既有行为，
 *   本组件不直接执行下载、安装或重启。
 *
 * R190 追加：安装版可在本面板内发起**应用内更新**（Rust 负责检查 / 下载 / 验签 / 安装），
 * 面板只显示阶段、进度与错误，并抛 `appUpdate` / `appCancel` 事件；Portable 与 unknown
 * 上层不会传 `appUpdate`，因此它们看到的仍是原来的手动下载入口。
 */
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { renderReleaseMarkdown } from "../api";
import { formatBytes, translateBackendMessage } from "../format";
import { progressPercent, type UpdateSnapshot } from "../update/updateFlow";
import {
  parseReleaseNotes,
  pickReleaseSection,
  type ReleaseLang,
} from "../updateNotes";

const props = defineProps<{
  /** 服务器最新版本（已去 v 前缀） */
  version: string;
  /** 当前运行版本 */
  currentVersion: string;
  /** Release 页面地址 */
  releaseUrl: string;
  /** Release 正文 Markdown（可能为 null） */
  notes: string | null;
  releaseName?: string | null;
  /** 设置页验收入口：隐藏底部更新操作区，显示验收状态说明；顶部入口按钮真实可用 */
  inspect?: boolean;
  /** GitHub Release 信息获取失败：展示失败兜底，不使用任何示例更新日志 */
  loadError?: boolean;
  /**
   * 应用内更新状态快照（R190）。
   * null / 未传 = 当前不提供应用内更新（Portable / unknown / 尚未确认可安装版本）。
   */
  appUpdate?: UpdateSnapshot | null;
  /** 是否允许点击「应用内更新」（已确认 installed、有可安装版本、当前没有任务在跑） */
  appUpdateReady?: boolean;
}>();

const emit = defineEmits<{
  (e: "updateNow"): void;
  (e: "later"): void;
  (e: "openRelease"): void;
  (e: "openLanzou"): void;
  (e: "close"): void;
  (e: "appUpdate"): void;
  (e: "appInstall"): void;
  (e: "appReveal"): void;
  (e: "appCancel"): void;
}>();

const { t, locale } = useI18n();

/** 首选语言跟随软件当前界面语言：仅 zh / en 两档 */
const preferred = computed<ReleaseLang>(() => (locale.value === "zh" ? "zh" : "en"));

const parsed = computed(() => parseReleaseNotes(props.notes));

/** 正文为空 / 纯空白 / 解析不出任何可见内容：走本地兜底文案，不渲染 Markdown */
const empty = computed(() => parsed.value.empty);

/** 面板内当前选择的语言；初始化跟随界面语言 */
const selected = ref<ReleaseLang>(preferred.value);

/** 重新检测到新版本（版本号变化）：回到界面语言，不带入上一个 Release 的语言选择 */
watch(
  () => props.version,
  () => {
    selected.value = preferred.value;
  },
);
watch(preferred, (next) => {
  selected.value = next;
});

const chosen = computed(() => pickReleaseSection(parsed.value, selected.value));

const html = computed(() =>
  chosen.value.text ? renderReleaseMarkdown(chosen.value.text) : "",
);

const bodyEl = ref<HTMLElement | null>(null);

function selectLang(next: ReleaseLang) {
  if (selected.value === next) return;
  selected.value = next;
  // 切换后回到日志顶部；滚动位置保留在两语言间难以稳定维持
  if (bodyEl.value) bodyEl.value.scrollTop = 0;
}

const chosenLangLabel = computed(() =>
  chosen.value.lang === "zh" ? t("update.langZh") : t("update.langEn"),
);

// ---------------- R190：应用内更新（安装版） ----------------

/** 当前应用内更新阶段；没有快照时按 idle 处理（不显示任何进度） */
const appStage = computed(() => props.appUpdate?.stage ?? "idle");

/** 是否展示应用内更新区域（Portable / unknown 上层不传 appUpdate，这里自然不渲染） */
const appVisible = computed(() => props.appUpdate !== null && props.appUpdate !== undefined);

/** 是否还能发起 / 重试下载：任务不在跑（R225 起「已下载」也不再挡住重新下载） */
const appUpdateActionable = computed(() => {
  const stage = appStage.value;
  return (
    appVisible.value &&
    stage !== "checking" &&
    stage !== "downloading" &&
    stage !== "verifying" &&
    stage !== "installing"
  );
});

/** R225：下载完成 = 本次运行有一个验签通过的包（不看阶段名，检查不会把它冲掉） */
const appReady = computed(() => appVisible.value && props.appUpdate?.pending != null);

/** 本次下载的安装包真实路径（由后端提供，前端只展示） */
const appPackagePath = computed(() => props.appUpdate?.pending?.path ?? "");

/** 是否可以取消（只在下载 / 验签阶段有意义：下载本身不可中断，取消仅拦下这次安装） */
const appCancellable = computed(
  () => appStage.value === "downloading" || appStage.value === "verifying",
);

/** 按钮文案：失败 / 取消后是「重试」，其它情况是「应用内更新」 */
const appActionLabel = computed(() =>
  appStage.value === "failed" || appStage.value === "cancelled"
    ? t("update.autoRetry")
    : t("update.autoStart"),
);

/** 阶段文案；idle / available 不显示阶段行（改为显示一行说明） */
const appStageText = computed<string | null>(() => {
  // R226：检查 / 下载任务会把 stage 推成 checking 等中间态，但「已经下载完成」不能因此被盖住
  if (appReady.value && appStage.value !== "installing" && appStage.value !== "completed") {
    return t("update.downloadedTitle");
  }
  switch (appStage.value) {
    case "checking":
      return t("update.autoChecking");
    case "downloading":
      return t("update.autoDownloading");
    case "verifying":
      return t("update.autoVerifying");
    case "readyToInstall":
      return t("update.downloadedTitle");
    case "installing":
      return t("update.autoInstalling");
    case "cancelled":
      return t("update.autoCancelled");
    case "completed":
      return t("update.autoCompleted");
    case "failed":
      return t("update.autoFailed");
    default:
      return null;
  }
});

/** 待安装包说明：版本 + 实际字节数（验签已在 Rust 侧通过才可能进入该状态） */
const appReadyDetail = computed<string | null>(() => {
  const pending = props.appUpdate?.pending;
  if (!appReady.value || !pending) return null;
  return t("update.autoReadyDetail", {
    version: pending.version,
    size: formatBytes(pending.sizeBytes),
  });
});

/** R225：签名结论单独一行 */
const appVerifiedText = computed<string | null>(() =>
  appReady.value ? t("update.downloadedVerified") : null,
);

/** R225：安装包文件名（路径另起一行，避免长路径把这一行挤爆） */
const appPackageFileText = computed<string | null>(() => {
  const pending = props.appUpdate?.pending;
  return pending ? t("update.packageFile", { name: pending.fileName }) : null;
});

const appPackagePathText = computed<string | null>(() =>
  appPackagePath.value ? t("update.packagePath", { path: appPackagePath.value }) : null,
);

/** 百分比：总大小未知时为 null（**绝不**显示成 0%） */
const appPercent = computed<number | null>(() =>
  props.appUpdate ? progressPercent(props.appUpdate) : null,
);

/**
 * 进度文字。
 * 有总大小 → 「已下载 X / Y（N%）」；未知总大小 → 只报已下载量，不给百分比。
 */
const appProgressText = computed<string | null>(() => {
  const snapshot = props.appUpdate;
  if (!snapshot) return null;
  if (snapshot.stage !== "downloading" && snapshot.stage !== "verifying") return null;
  if (snapshot.receivedBytes <= 0) return null;
  const received = formatBytes(snapshot.receivedBytes);
  const percent = appPercent.value;
  if (percent !== null && snapshot.totalBytes) {
    return t("update.autoProgress", {
      received,
      total: formatBytes(snapshot.totalBytes),
      percent,
    });
  }
  return t("update.autoProgressUnknown", { received });
});

/** 失败原因：`aoe2mm:err:` 结构化串走统一翻译，其它原文照旧展示 */
const appErrorText = computed<string | null>(() => {
  const message = props.appUpdate?.message;
  return message ? translateBackendMessage(message) : null;
});
</script>

<template>
  <Teleport to="body">
    <div
      class="version-update-panel"
      role="dialog"
      :aria-label="t('update.panelTitle')"
    >
    <header class="vup-head">
      <span class="vup-icon" aria-hidden="true">
        <svg viewBox="0 0 24 24" width="18" height="18" fill="none"
          stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
          <path d="M12 3l1.9 4.6L18.5 9.5l-4.6 1.9L12 16l-1.9-4.6L5.5 9.5l4.6-1.9z" />
          <path d="M19 15l.8 2.2L22 18l-2.2.8L19 21l-.8-2.2L16 18l2.2-.8z" />
        </svg>
      </span>
      <div class="vup-title-block">
        <strong class="vup-title">{{ t("update.panelTitle") }}</strong>
        <span class="vup-version">v{{ props.version }}</span>
      </div>
      <!-- Release / 蓝奏云入口紧跟版本号；两种入口都真实可用，由上层决定跳转行为 -->
      <div class="vup-head-links">
        <button
          type="button"
          class="vup-link"
          @click="emit('openRelease')"
        >
          {{ t("update.openRelease") }}
        </button>
        <button
          type="button"
          class="vup-link"
          @click="emit('openLanzou')"
        >
          {{ t("update.lanzou") }}
        </button>
        <span class="vup-hint">{{ t("update.lanzouHint") }}</span>
      </div>
      <button
        type="button"
        class="vup-x"
        :title="t('update.dismiss')"
        :aria-label="t('update.dismiss')"
        @click="inspect ? emit('close') : emit('later')"
      >
        ✕
      </button>
    </header>

    <p class="vup-sub">
      {{ t("update.currentVersion", { version: props.currentVersion }) }}
    </p>
    <p v-if="inspect" class="vup-inspect-note">
      {{ t("update.inspectNotice") }}
    </p>

    <div class="vup-changelog-head">
      <span class="vup-changelog-label">{{ t("update.changelog") }}</span>
      <div class="vup-lang-switch" role="group" :aria-label="t('update.changelog')">
        <button
          type="button"
          class="vup-lang-btn"
          :class="{ active: selected === 'zh' }"
          :aria-pressed="selected === 'zh'"
          @click="selectLang('zh')"
        >
          {{ t("update.langZh") }}
        </button>
        <button
          type="button"
          class="vup-lang-btn"
          :class="{ active: selected === 'en' }"
          :aria-pressed="selected === 'en'"
          @click="selectLang('en')"
        >
          {{ t("update.langEn") }}
        </button>
      </div>
    </div>

    <div ref="bodyEl" class="vup-body">
      <div v-if="loadError" class="vup-unavailable">
        <p class="vup-unavailable-title">{{ t("update.inspectLoadError") }}</p>
        <p class="vup-unavailable-detail">{{ t("update.inspectLoadErrorDetail") }}</p>
      </div>
      <div v-else-if="empty" class="vup-unavailable">
        <p class="vup-unavailable-title">{{ t("update.notesUnavailable") }}</p>
        <p class="vup-unavailable-detail">{{ t("update.notesUnavailableDetail") }}</p>
      </div>
      <template v-else>
        <div v-if="chosen.text" class="release-notes" v-html="html"></div>
        <p v-if="chosen.fallback" class="vup-fallback">
          {{ t("update.fallbackOther", { lang: chosenLangLabel }) }}
        </p>
      </template>
    </div>

    <!-- 真实通知：稍后提醒 / 立即更新；Release / 蓝奏云入口已移至顶部标题行；验收入口不渲染底部更新操作 -->
    <footer v-if="!inspect" class="vup-foot">
      <!-- R190：安装版的应用内更新（检查 / 下载 / 验签 / 安装全在 Rust 侧执行） -->
      <div v-if="appVisible" class="vup-app">
        <p v-if="appStageText" class="vup-app-stage">{{ appStageText }}</p>
        <p v-else class="vup-app-hint">{{ t("update.autoHint") }}</p>
        <!-- R225：下载完成 → 签名结论、版本大小、文件名、真实保存路径 -->
        <p v-if="appVerifiedText" class="vup-app-bytes">{{ appVerifiedText }}</p>
        <p v-if="appReadyDetail" class="vup-app-bytes">{{ appReadyDetail }}</p>
        <p v-if="appPackageFileText" class="vup-app-bytes">{{ appPackageFileText }}</p>
        <p v-if="appPackagePathText" class="vup-app-bytes vup-app-path">
          {{ appPackagePathText }}
        </p>
        <div
          v-if="appPercent !== null"
          class="vup-bar"
          role="progressbar"
          aria-valuemin="0"
          aria-valuemax="100"
          :aria-valuenow="appPercent"
          :aria-label="t('update.autoDownloading')"
        >
          <span class="vup-bar-fill" :style="{ width: `${appPercent}%` }"></span>
        </div>
        <p v-if="appProgressText" class="vup-app-bytes">{{ appProgressText }}</p>
        <p v-if="appErrorText" class="vup-app-error">{{ appErrorText }}</p>
        <div v-if="appCancellable" class="vup-app-actions">
          <button type="button" class="vup-secondary" @click="emit('appCancel')">
            {{ t("update.autoCancel") }}
          </button>
        </div>
        <!-- R225：下载完成后由用户选「立即安装」或用资源管理器定位安装包；不再有「稍后安装」 -->
        <div v-if="appReady" class="vup-app-actions">
          <button
            type="button"
            class="primary"
            :disabled="!appUpdateReady"
            @click="emit('appInstall')"
          >
            {{ t("update.autoInstallNow") }}
          </button>
          <button type="button" class="vup-secondary" @click="emit('appReveal')">
            {{ t("update.openFolder") }}
          </button>
        </div>
      </div>
      <div v-if="!appReady" class="vup-actions">
        <button type="button" class="vup-secondary" @click="emit('later')">
          {{ t("update.later") }}
        </button>
        <button
          v-if="appUpdateActionable"
          type="button"
          class="primary"
          :disabled="!appUpdateReady"
          @click="emit('appUpdate')"
        >
          {{ appActionLabel }}
        </button>
        <!-- 手动下载入口对三种安装类型都保留；有应用内更新时降为次要按钮并改名为「手动下载」 -->
        <button
          type="button"
          :class="appUpdateActionable ? 'vup-secondary' : 'primary'"
          :disabled="appStage === 'installing'"
          @click="emit('updateNow')"
        >
          {{ appUpdateActionable ? t("update.autoManual") : t("update.updateNow") }}
        </button>
      </div>
    </footer>
    </div>
  </Teleport>
</template>

<style scoped>
.version-update-panel {
  position: fixed;
  right: 18px;
  /* 抬到下载管理悬浮按钮（46px 圆形 + 间距）之上，避免 FAB 压住底部操作链接 */
  bottom: 88px;
  z-index: 60;
  display: flex;
  flex-direction: column;
  width: min(420px, calc(100vw - 36px));
  max-height: min(70vh, 560px);
  padding: 14px 16px 12px;
  border: 1px solid rgba(var(--accent-rgb), 0.55);
  border-radius: 6px;
  background: linear-gradient(180deg, var(--bg-grad-top), var(--bg-grad-bottom));
  color: var(--parch);
  box-shadow: 0 10px 26px rgba(var(--shadow-rgb), 0.55),
    inset 0 0 0 1px rgba(var(--accent-rgb), 0.12);
  animation: app-toast-in 0.18s ease-out;
}

.vup-head {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px 10px;
  min-width: 0;
}

.vup-icon {
  flex: 0 0 auto;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  color: var(--gold-text);
}

.vup-title-block {
  flex: 0 1 auto;
  display: flex;
  align-items: baseline;
  gap: 8px;
  min-width: 0;
}

.vup-head-links {
  flex: 0 1 auto;
  display: inline-flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 4px 10px;
  min-width: 0;
}

.vup-title {
  font-size: calc(13px * var(--global-scale));
  letter-spacing: calc(0.4px * var(--ui-tracking));
  color: var(--text-bright);
}

.vup-version {
  font-size: calc(12px * var(--global-scale));
  color: var(--gold-text);
  white-space: nowrap;
}

.vup-x {
  /* 独立右对齐：不依赖链接组是否在场，预览 / 真实模式下都稳定在右上角 */
  margin-left: auto;
  flex: 0 0 auto;
  padding: 2px 6px;
  border: none;
  background: transparent;
  color: var(--text-soft);
  font-size: calc(13px * var(--global-scale));
  line-height: 1;
  cursor: pointer;
}

.vup-x:hover {
  color: var(--gold);
}

.vup-inspect-note {
  margin: 4px 0 0;
  font-size: calc(11px * var(--global-scale));
  line-height: 1.45;
  color: var(--muted);
}

.vup-sub {
  margin: 6px 0 0;
  font-size: calc(11px * var(--global-scale));
  line-height: 1.45;
  color: var(--muted);
}

.vup-changelog-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  margin-top: 10px;
}

.vup-changelog-label {
  font-size: calc(11px * var(--global-scale));
  color: var(--text-soft);
  letter-spacing: calc(0.3px * var(--ui-tracking));
}

.vup-lang-switch {
  display: inline-flex;
  border: 1px solid var(--line-soft);
  border-radius: 4px;
  overflow: hidden;
}

.vup-lang-btn {
  padding: 4px 10px;
  border: none;
  border-left: 1px solid var(--line-soft);
  background: transparent;
  color: var(--text-soft);
  font-size: calc(11px * var(--global-scale));
  line-height: 1.2;
  cursor: pointer;
}

.vup-lang-btn:first-child {
  border-left: none;
}

.vup-lang-btn.active {
  color: var(--gold-text);
  background: rgba(var(--accent-rgb), 0.12);
}

.vup-body {
  flex: 1 1 auto;
  min-height: 0;
  margin-top: 8px;
  padding: 4px 2px;
  overflow-y: auto;
}

.vup-fallback {
  margin: 4px 0;
  font-size: calc(11px * var(--global-scale));
  line-height: 1.5;
  color: var(--muted);
}

.vup-unavailable {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.vup-unavailable-title {
  margin: 0;
  font-size: calc(12px * var(--global-scale));
  font-weight: var(--ui-font-weight);
  color: var(--text-bright);
}

.vup-unavailable-detail {
  margin: 0;
  font-size: calc(11px * var(--global-scale));
  line-height: 1.5;
  color: var(--muted);
}

.vup-foot {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin-top: 10px;
  padding-top: 10px;
  border-top: 1px solid var(--line-soft);
}

.vup-actions {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: 8px;
}

.vup-secondary {
  padding: 6px 12px;
  border: 1px solid var(--line-soft);
  border-radius: 4px;
  background: var(--bg-hover);
  color: var(--text-soft);
  font-size: calc(12px * var(--global-scale));
  cursor: pointer;
}

.vup-secondary:hover {
  border-color: var(--gold-dim);
  color: var(--text-bright);
}

.vup-link {
  padding: 5px 10px;
  border-radius: 4px;
  font-size: calc(11px * var(--global-scale));
  white-space: nowrap;
}

.vup-hint {
  font-size: calc(10px * var(--global-scale));
  color: var(--muted);
}

/* ---------------- R190：应用内更新区域 ---------------- */

.vup-app {
  display: flex;
  flex-direction: column;
  gap: 6px;
  padding: 8px 10px;
  border: 1px solid rgba(var(--accent-rgb), 0.28);
  border-radius: 6px;
  background: rgba(var(--accent-rgb), 0.06);
}

.vup-app-stage {
  margin: 0;
  font-size: calc(11px * var(--global-scale));
  line-height: 1.45;
  color: var(--text-bright);
}

.vup-app-hint {
  margin: 0;
  font-size: calc(11px * var(--global-scale));
  line-height: 1.45;
  color: var(--muted);
}

.vup-bar {
  position: relative;
  height: 4px;
  border-radius: 2px;
  overflow: hidden;
  background: var(--line-soft);
}

.vup-bar-fill {
  display: block;
  height: 100%;
  border-radius: 2px;
  background: var(--gold);
  transition: width 0.2s ease-out;
}

.vup-app-bytes {
  margin: 0;
  font-size: calc(10px * var(--global-scale));
  line-height: 1.4;
  color: var(--text-soft);
}

/* R225：安装包完整路径要能看全，长路径必须换行而不是被横向裁掉 */
.vup-app-path {
  overflow-wrap: anywhere;
  word-break: break-all;
}

.vup-app-error {
  margin: 0;
  font-size: calc(11px * var(--global-scale));
  line-height: 1.45;
  color: var(--warn-text, var(--gold-text));
  word-break: break-word;
}

.vup-app-actions {
  display: flex;
  justify-content: flex-end;
}

.vup-actions .primary:disabled {
  opacity: 0.55;
  cursor: not-allowed;
}
</style>
