<script setup lang="ts">
/**
 * 关于 Tab：版本信息 + 更新检查 + 更新历史 + 诊断工具
 *
 * 自包含：自己加载版本、检查更新、读取内置历史、复制诊断信息。
 * 冷却时间 lastCheckMs 保持模块作用域，切 Tab 不绕过。
 *
 * 「更新历史」与「检查更新」是两条互不相干的路径：
 * - 历史：随包构建的本地记录（src/releaseHistory.ts），展开即渲染，不发网络请求；
 * - 检查更新：仍走后端 checkUpdate（GitHub Releases API），失败只影响那一行状态。
 */
import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import {
  appVersion,
  checkUpdate,
  diagnosticsInfo,
  openExternalUrl,
  openLogsDir,
  renderReleaseMarkdown,
} from "../../api";
import { msgText, normalizeBackendError, type Msg } from "../../format";
import { releaseHistory, type ReleaseHistoryEntry } from "../../releaseHistory";
import type { UpdateInfo } from "../../types";
import UpdateNoticePanel from "../UpdateNoticePanel.vue";

const { t } = useI18n();

const REPO_URL = "https://github.com/Einsteinband/AoE2-Mod-Manager";
const ISSUES_URL = "https://github.com/Einsteinband/AoE2-Mod-Manager/issues";
const LANZOU_URL = "https://wwblm.lanzouv.com/b01i5yfj5e";
/** 蓝奏云下载密码；与面板密码提示、R183 面板链路保持一致 */
const LANZOU_PASSWORD = "h7dt";

/**
 * 验收入口面板开关与数据。
 * 与真实更新通知完全独立：不写入 useLocalUpdate 的通知状态，不触发下载 / 安装 / 重启。
 */
const inspectOpen = ref(false);
const inspectBusy = ref(false);
const inspectError = ref(false);
const inspectData = ref<UpdateInfo | null>(null);

/** 点击验收入口：拉取真实 GitHub Release 信息（复用既有 checkUpdate 只读命令），再用同一通知面板展示 */
async function openInspectPanel(): Promise<void> {
  inspectBusy.value = true;
  inspectError.value = false;
  inspectData.value = null;
  try {
    const info = latest.value ?? (await checkUpdate());
    inspectData.value = info;
  } catch {
    inspectError.value = true;
    inspectData.value = null;
  } finally {
    inspectBusy.value = false;
    inspectOpen.value = true;
  }
}

/** 验收入口：打开本次实际获取到的 Release 页面 */
async function openInspectRelease(): Promise<void> {
  const url = inspectData.value?.releaseUrl ?? `${REPO_URL}/releases/latest`;
  try {
    await openExternalUrl(url);
  } catch (e) {
    checkError.value = normalizeBackendError(e);
  }
}

/** 验收入口：先复制蓝奏云密码，再打开蓝奏云页面；复制失败不阻断跳转，给出明确反馈 */
async function openInspectLanzou(): Promise<void> {
  const copied = await copyTextToClipboard(LANZOU_PASSWORD);
  if (!copied) {
    checkError.value = t("settings.clipboardFailed");
  }
  try {
    await openExternalUrl(LANZOU_URL);
  } catch (e) {
    checkError.value = normalizeBackendError(e);
  }
}

/** 冷却时长：15 秒内不允许再次请求 GitHub（同时防止 403 限流） */
const COOLDOWN_MS = 15_000;
/** 模块作用域：弹窗关闭再打开、切 Tab 重建组件，仍然记住上次检查时间 */
let lastCheckMs = 0;

// ---------------- 版本 + 检查更新 ----------------
const version = ref("—");
const currentVersionText = computed(() => t("settings.currentVersion", { version: version.value }));

const checking = ref(false);
const checkError = ref<string | null>(null);
const latest = ref<UpdateInfo | null>(null);
const cooldownLeft = ref(0);
let cooldownTimer: number | null = null;

const canCheck = computed(() => !checking.value && cooldownLeft.value === 0);
const hasUpdate = computed(() => latest.value?.hasUpdate === true);

/** 冷却倒计时：250ms 一跳，归零后自动清掉定时器 */
function startCooldownTimer() {
  const tick = () => {
    const left = COOLDOWN_MS - (Date.now() - lastCheckMs);
    if (left <= 0) {
      cooldownLeft.value = 0;
      if (cooldownTimer !== null) {
        window.clearInterval(cooldownTimer);
        cooldownTimer = null;
      }
      return;
    }
    cooldownLeft.value = Math.ceil(left / 1000);
  };
  if (cooldownTimer !== null) window.clearInterval(cooldownTimer);
  tick();
  if (cooldownLeft.value > 0) cooldownTimer = window.setInterval(tick, 250);
}

/** 成功或失败都进冷却：GitHub 匿名接口被刷会直接 403 */
function enterCooldown() {
  lastCheckMs = Date.now();
  startCooldownTimer();
}

/** 状态机文案：idle → loading → cooldown（✓已是最新）/ error */
const checkStatusText = computed(() => {
  if (checking.value) return t("settings.checking");
  if (checkError.value) return checkError.value;
  if (latest.value?.hasUpdate) return t("settings.found", { version: latest.value.latestVersion });
  if (cooldownLeft.value > 0) return t("settings.cooldown", { s: cooldownLeft.value });
  if (latest.value) return t("settings.upToDate");
  return t("settings.checkIdle");
});

async function runCheck(): Promise<void> {
  if (!canCheck.value) return;
  checking.value = true;
  checkError.value = null;
  latest.value = null;
  try {
    const info = await checkUpdate();
    latest.value = info;
    version.value = info.currentVersion || version.value;
    enterCooldown();
    if (info.hasUpdate) {
      try {
        await openExternalUrl(info.releaseUrl);
      } catch (e) {
        checkError.value = normalizeBackendError(e);
      }
    }
  } catch (e) {
    checkError.value = normalizeBackendError(e);
    enterCooldown();
  } finally {
    checking.value = false;
  }
}

async function openRelease(): Promise<void> {
  const url = latest.value?.releaseUrl ?? `${REPO_URL}/releases/latest`;
  try {
    await openExternalUrl(url);
  } catch (e) {
    checkError.value = normalizeBackendError(e);
  }
}

async function openRepo(): Promise<void> {
  try {
    await openExternalUrl(REPO_URL);
  } catch (e) {
    checkError.value = normalizeBackendError(e);
  }
}

async function openIssues(): Promise<void> {
  try {
    await openExternalUrl(ISSUES_URL);
  } catch (e) {
    checkError.value = normalizeBackendError(e);
  }
}

async function openCloud(): Promise<void> {
  try {
    await openExternalUrl(LANZOU_URL);
  } catch (e) {
    checkError.value = normalizeBackendError(e);
  }
}

// ---------------- 更新历史（内置数据，展开即渲染） ----------------
const historyOpen = ref(false);
/** 随包构建的本地记录；不排序、不请求网络，顺序由 RELEASE_NOTES.md 决定 */
const history: ReleaseHistoryEntry[] = releaseHistory;

function toggleHistory(): void {
  historyOpen.value = !historyOpen.value;
}

/** 内置记录里的日期已经是 YYYY-MM-DD；只有旧数据是 ISO 时间时才换算成本地日期 */
function formatReleaseDate(value: string): string {
  const raw = String(value ?? "").trim();
  if (!raw) return "";
  if (/^\d{4}-\d{2}-\d{2}$/.test(raw)) return raw;
  const ts = Date.parse(raw);
  if (Number.isNaN(ts)) return raw.slice(0, 10);
  const d = new Date(ts);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

// ---------------- 诊断与日志 ----------------
const diagProblem = ref("");
const diagBusy = ref(false);
const diagError = ref<Msg | null>(null);
const diagMessage = ref<Msg | null>(null);
const diagCopied = ref(false);

/**
 * 写系统剪贴板。
 * 优先用 WebView2 的 Clipboard API；失败再退回 textarea + execCommand。
 */
async function copyTextToClipboard(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // 忽略，走下面的兜底
  }
  try {
    const area = document.createElement("textarea");
    area.value = text;
    area.setAttribute("readonly", "");
    area.style.position = "fixed";
    area.style.top = "-1000px";
    area.style.opacity = "0";
    document.body.appendChild(area);
    area.select();
    const ok = document.execCommand("copy");
    document.body.removeChild(area);
    return ok;
  } catch {
    return false;
  }
}

async function openLogsFolder(): Promise<void> {
  diagError.value = null;
  diagMessage.value = null;
  try {
    const path = await openLogsDir();
    diagMessage.value = { key: "settings.diagOpenLogsDone", params: { path } };
  } catch (e) {
    diagError.value = normalizeBackendError(e);
  }
}

async function copyDiagnostics(): Promise<void> {
  diagBusy.value = true;
  diagError.value = null;
  diagMessage.value = null;
  try {
    const info = await diagnosticsInfo();
    const problem = diagProblem.value.trim() || t("settings.diagProblemFallback");
    const logs = info.logLines.length
      ? info.logLines.join("\n")
      : t("settings.diagNoLog");
    const text = t("settings.diagPrompt", {
      version: info.version,
      problem,
      os: info.os,
      logFile: info.logFile || info.logDir,
      logs,
    });
    const ok = await copyTextToClipboard(text);
    if (!ok) {
      diagError.value = { key: "settings.diagCopyFailed", params: { error: "clipboard rejected" } };
      return;
    }
    diagCopied.value = true;
  } catch (e) {
    diagError.value = { key: "settings.diagCopyFailed", params: { error: normalizeBackendError(e) } };
  } finally {
    diagBusy.value = false;
  }
}

onMounted(async () => {
  try {
    version.value = await appVersion();
  } catch {
    /* 版本号拿不到就保持占位符 */
  }
  // 上次检查还在冷却期内：接着倒计时，按钮保持禁用
  if (lastCheckMs > 0 && Date.now() - lastCheckMs < COOLDOWN_MS) startCooldownTimer();
});

onBeforeUnmount(() => {
  if (cooldownTimer !== null) {
    window.clearInterval(cooldownTimer);
    cooldownTimer = null;
  }
});
</script>

<template>
  <section class="settings-card about-card">
    <div class="settings-row">
      <div class="row-label">
        <span class="row-title">{{ t("settings.update") }}</span>
        <span class="row-note">{{ currentVersionText }}</span>
      </div>
      <div class="about-actions">
        <button
          type="button"
          class="settings-check"
          :disabled="!canCheck"
          :title="t('settings.checkUpdate')"
          @click="runCheck"
        >
          <span v-if="checking" class="spinner"></span>
          {{ checking ? t("settings.checking") : t("settings.checkUpdate") }}
        </button>
        <button
          type="button"
          class="settings-check"
          :title="t('settings.previewUpdate')"
          :disabled="inspectBusy"
          @click="openInspectPanel"
        >
          {{ t("settings.previewUpdate") }}
        </button>
      </div>
    </div>

    <p class="settings-status" :class="{ ok: cooldownLeft > 0 && !hasUpdate, bad: !!checkError }">
      {{ checkStatusText }}
    </p>

    <div v-if="hasUpdate" class="settings-update-note">
      <p>{{ t("settings.foundBody", { version: latest?.latestVersion ?? "" }) }}</p>
      <p v-if="latest?.publishedAt" class="note">
        {{ t("settings.publishedAt", { time: latest.publishedAt }) }}
      </p>
      <button type="button" class="settings-release" @click="openRelease">
        {{ t("settings.openRelease") }}
      </button>
    </div>

    <div class="settings-sep"></div>

    <div class="about-line">
      <span class="row-title">{{ t("settings.version") }}</span>
      <span class="about-value">v{{ version }}</span>
    </div>
    <div class="about-line">
      <span class="row-title">{{ t("settings.github") }}</span>
      <button type="button" class="about-link" @click="openRepo">{{ REPO_URL }}</button>
    </div>
    <div class="about-line">
      <span class="row-title">{{ t("settings.feedback") }}</span>
      <button type="button" class="about-link" @click="openIssues">
        {{ t("settings.feedbackButton") }}
      </button>
    </div>

    <div class="about-line about-cloud">
      <span class="row-title">{{ t("settings.cloudTitle") }}</span>
      <div class="about-cloud-actions">
        <button type="button" class="about-link" @click="openCloud">
          {{ t("settings.cloudButton") }}
        </button>
        <span class="about-cloud-password">{{ t("settings.cloudPassword") }}</span>
      </div>
    </div>

    <div class="settings-sep"></div>

    <!-- 本地日志 -->
    <div class="diag-block">
      <div class="diag-head">
        <span class="row-title">{{ t("settings.diagTitle") }}</span>
        <span class="row-note">{{ t("settings.diagNote") }}</span>
      </div>
      <input
        v-model="diagProblem"
        type="text"
        class="diag-input"
        maxlength="200"
        :placeholder="t('settings.diagProblemPlaceholder')"
      />
      <div class="diag-actions">
        <button type="button" class="settings-check" :disabled="diagBusy" @click="openLogsFolder">
          {{ t("settings.diagOpenLogs") }}
        </button>
        <button
          type="button"
          class="settings-check diag-copy"
          :disabled="diagBusy"
          :title="t('settings.diagCopyHint')"
          @click="copyDiagnostics"
        >
          <span v-if="diagBusy" class="spinner"></span>
          {{ diagBusy ? t("settings.diagCopying") : t("settings.diagCopy") }}
        </button>
      </div>
      <p v-if="diagError" class="settings-status bad">{{ msgText(diagError) }}</p>
      <p v-else-if="diagMessage" class="settings-status ok">{{ msgText(diagMessage) }}</p>
    </div>

    <div class="settings-sep"></div>

    <!-- 更新历史 -->
    <div class="about-history-head">
      <span class="row-title">{{ t("settings.changelogTitle") }}</span>
      <button type="button" class="about-link" @click="toggleHistory">
        {{ historyOpen ? t("settings.changelogHide") : t("settings.changelogShow") }}
      </button>
    </div>

    <div v-if="historyOpen" class="about-history">
      <template v-if="history.length">
        <article v-for="release in history" :key="release.tagName" class="about-history-item">
          <header class="about-history-item-head">
            <span class="about-history-version">v{{ release.version || release.tagName }}</span>
            <span class="about-history-name">{{ release.name }}</span>
            <span class="about-history-date">{{ formatReleaseDate(release.publishedAt) }}</span>
          </header>
          <div
            v-if="release.body"
            class="release-notes"
            v-html="renderReleaseMarkdown(release.body)"
          ></div>
          <p v-else class="about-history-note">{{ t("settings.changelogEmptyBody") }}</p>
        </article>
      </template>
      <p v-else class="about-history-note">{{ t("settings.changelogEmpty") }}</p>
    </div>

    <!-- 验收入口：与正式通知共用同一 UpdateNoticePanel；展示真实 GitHub Release 信息，不触发下载 / 安装 / 重启 -->
    <UpdateNoticePanel
      v-if="inspectOpen"
      inspect
      :version="inspectData?.latestVersion ?? '—'"
      :current-version="version"
      :release-url="inspectData?.releaseUrl ?? `${REPO_URL}/releases/latest`"
      :notes="inspectData?.notes ?? null"
      :release-name="inspectData?.releaseName ?? null"
      :load-error="inspectError"
      @close="inspectOpen = false"
      @open-release="openInspectRelease"
      @open-lanzou="openInspectLanzou"
    />

    <!-- 「已复制」提示弹窗 -->
    <div v-if="diagCopied" class="modal-backdrop" @click.self="diagCopied = false">
      <div class="modal confirm-modal" role="dialog" aria-modal="true">
        <div class="modal-head">
          <h2>{{ t("settings.diagCopiedTitle") }}</h2>
          <span class="modal-sub">{{ t("settings.diagCopiedSubtitle") }}</span>
          <button type="button" class="modal-x" @click="diagCopied = false">✕</button>
        </div>
        <div class="modal-body">
          <p class="confirm-text">{{ t("settings.diagCopiedMessage") }}</p>
          <div class="confirm-actions">
            <button type="button" class="primary" @click="diagCopied = false">
              {{ t("settings.diagCopiedOk") }}
            </button>
          </div>
        </div>
      </div>
    </div>
  </section>
</template>

<style scoped>
.about-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
  justify-content: flex-end;
}

.about-line {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 6px 0;
}
.about-value {
  font-size: calc(12px * var(--global-scale));
  color: var(--gold-text);
}
.about-link {
  padding: 4px 10px;
  background: transparent;
  border: 1px solid var(--line);
  border-radius: 4px;
  cursor: pointer;
  font-size: calc(11.5px * var(--global-scale));
  color: var(--parch-dim);
}
.about-link:hover {
  color: var(--parch);
  border-color: var(--gold-dim);
}
.about-cloud {
  flex-direction: column;
  align-items: flex-start;
  gap: 6px;
}
.about-cloud-actions {
  display: flex;
  align-items: center;
  gap: 10px;
}
.about-cloud-password {
  font-size: calc(11px * var(--global-scale));
  color: var(--muted);
}
.diag-block {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 10px;
  border: 1px solid var(--line-soft);
  border-radius: 4px;
}
.diag-head {
  display: flex;
  flex-direction: column;
  gap: 3px;
}
.diag-input {
  padding: 6px 10px;
  border-radius: 4px;
  font-size: calc(12px * var(--global-scale));
}
.diag-actions {
  display: flex;
  gap: 8px;
}
.diag-copy {
  margin-left: auto;
}
.about-history-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
}
.about-history {
  display: flex;
  flex-direction: column;
  gap: 10px;
  max-height: 300px;
  overflow-y: auto;
}
.about-history-note {
  margin: 0;
  font-size: calc(11.5px * var(--global-scale));
  color: var(--muted);
}
.about-history-item {
  padding: 10px;
  border: 1px solid var(--line-soft);
  border-radius: 4px;
}
.about-history-item-head {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-bottom: 6px;
}
.about-history-version {
  font-weight: var(--ui-font-weight-strong);
  color: var(--gold-text);
}
.about-history-name {
  flex: 1;
  font-size: calc(12px * var(--global-scale));
}
.about-history-date {
  font-size: calc(11px * var(--global-scale));
  color: var(--muted);
}
.release-notes {
  font-size: calc(11.5px * var(--global-scale));
  line-height: 1.6;
  color: var(--parch-dim);
}
.spinner {
  display: inline-block;
  width: 12px;
  height: 12px;
  border: 2px solid rgba(0, 0, 0, 0.2);
  border-top-color: currentColor;
  border-radius: 50%;
  animation: spin 0.8s linear infinite;
  vertical-align: middle;
  margin-right: 4px;
}
@keyframes spin {
  to { transform: rotate(360deg); }
}
</style>
