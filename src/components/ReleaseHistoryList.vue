<script setup lang="ts">
/**
 * 完整更新历史列表（R205）
 *
 * 一份数据源、一套解析、一份语言偏好，同时服务两个入口：
 * - 安装新版本并重新启动后自动弹出的更新日志窗口（`scrollable` + `focusVersion`，自动定位到刚安装的版本）
 * - 设置 → 关于 → 更新历史（不滚动、不定位，跟随页面滚动浏览）
 *
 * 正文来自 `src/releaseHistory.ts` 解析的整份 `RELEASE_NOTES.md`：
 * 不触网、不读 GitHub Release 正文、不读 `latest.json.notes`，因此不会被「只含当前版本」
 * 的发布正文截断，历史一个都不会少。每个版本只渲染当前选定语言的一段。
 */
import { computed, nextTick, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { renderReleaseMarkdown } from "../api";
import {
  releaseBodyFor,
  resolveReleaseHistoryFocus,
  type ReleaseHistoryEntry,
} from "../releaseHistory";
import {
  resolveReleaseHistoryLang,
  setReleaseHistoryLang,
} from "../releaseHistoryLang";
import type { ReleaseLang } from "../updateNotes";

const props = withDefaults(
  defineProps<{
    entries: ReleaseHistoryEntry[];
    /** 需要自动定位的版本（安装后的「本次刚安装版本」）；找不到时定位最新一条 */
    focusVersion?: string | null;
    /** 组件自身滚动（弹窗内使用）；设置页交给外层滚动 */
    scrollable?: boolean;
    /** 定位失败时是否显示说明（给弹窗用；设置页不显示） */
    showFocusFallback?: boolean;
  }>(),
  { focusVersion: null, scrollable: false, showFocusFallback: false },
);

const { t, locale } = useI18n();

/** 语言选择是独立偏好：用户选过就用上次的，否则按界面语言初始化 */
const lang = computed<ReleaseLang>(() => resolveReleaseHistoryLang(locale.value));

function chooseLang(next: ReleaseLang): void {
  if (next === lang.value) return;
  setReleaseHistoryLang(next);
}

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

const focusInfo = computed(() => resolveReleaseHistoryFocus(props.entries, props.focusVersion));

const rows = computed(() =>
  props.entries.map((entry, index) => {
    const body = releaseBodyFor(entry, lang.value);
    return {
      tagName: entry.tagName,
      version: entry.version,
      name: entry.name && entry.name !== entry.tagName ? entry.name : "",
      publishedAt: formatReleaseDate(entry.publishedAt),
      html: body.text ? renderReleaseMarkdown(body.text) : "",
      fallbackLang: body.fallback ? body.lang : null,
      focused: index === focusInfo.value.index && !focusInfo.value.fallback && focusInfo.value.index >= 0,
    };
  }),
);

const focusFallback = computed(() => props.showFocusFallback && focusInfo.value.fallback);

const langLabel = (value: ReleaseLang) =>
  value === "zh" ? t("update.langZh") : t("update.langEn");

// ---------------- 自动定位 ----------------
const rootEl = ref<HTMLElement | null>(null);

/**
 * 把目标版本滚到可视区顶部。
 * 只在自身滚动模式下执行（设置页由外层页面滚动，不做强制位移）。
 * 定位失败（版本不在历史里）时停在最新一条，不让弹窗空白或卡死。
 */
function scrollToFocus(): void {
  if (!props.scrollable) return;
  const root = rootEl.value;
  if (!root) return;
  const item = root.querySelectorAll<HTMLElement>(".release-history-item")[focusInfo.value.index];
  if (!item) {
    root.scrollTop = 0;
    return;
  }
  root.scrollTop = Math.max(0, item.offsetTop - root.offsetTop - 4);
}

onMounted(() => {
  // 定位失败只影响「跳到哪一条」，绝不影响弹窗可用性；留一条诊断便于排查
  if (props.showFocusFallback && focusInfo.value.fallback) {
    console.warn(
      `[release-history] v${props.focusVersion ?? ""} 不在内置更新日志中，已回退到最新版本 v${focusInfo.value.version}`,
    );
  }
  void nextTick(scrollToFocus);
});

// 版本变化 / 切换语言后仍然停在同一版本（语言切换会重排正文高度，需要重新对齐一次）
watch([focusInfo, lang], () => {
  void nextTick(scrollToFocus);
});
</script>

<template>
  <section
    ref="rootEl"
    class="release-history"
    :class="{ 'release-history--scroll': scrollable }"
    :data-lang="lang"
    :data-focus-fallback="focusFallback ? 'true' : 'false'"
  >
    <header class="release-history-bar">
      <div class="release-history-lang" role="group" :aria-label="t('settings.changelogTitle')">
        <button
          type="button"
          class="release-history-lang-btn"
          :class="{ active: lang === 'zh' }"
          :aria-pressed="lang === 'zh'"
          @click="chooseLang('zh')"
        >
          {{ t("update.langZh") }}
        </button>
        <button
          type="button"
          class="release-history-lang-btn"
          :class="{ active: lang === 'en' }"
          :aria-pressed="lang === 'en'"
          @click="chooseLang('en')"
        >
          {{ t("update.langEn") }}
        </button>
      </div>
      <span class="release-history-total">{{ t("releaseHistory.count", { count: entries.length }) }}</span>
    </header>

    <p v-if="focusFallback" class="release-history-note">
      {{ t("releaseHistory.missingVersion", { version: focusVersion ?? "" }) }}
    </p>

    <ol v-if="rows.length" class="release-history-list">
      <li
        v-for="row in rows"
        :key="row.tagName"
        class="release-history-item"
        :class="{ 'is-focused': row.focused }"
        :data-release-version="row.version"
      >
        <header class="release-history-head">
          <span class="release-history-version">v{{ row.version }}</span>
          <span v-if="row.focused" class="release-history-badge">
            {{ t("releaseHistory.current") }}
          </span>
          <span v-if="row.name" class="release-history-name">{{ row.name }}</span>
          <span class="release-history-date">{{ row.publishedAt }}</span>
        </header>
        <div v-if="row.html" class="release-notes" v-html="row.html"></div>
        <p v-else class="release-history-empty">{{ t("settings.changelogEmptyBody") }}</p>
        <p v-if="row.fallbackLang" class="release-history-fallback">
          {{ t("update.fallbackOther", { lang: langLabel(row.fallbackLang) }) }}
        </p>
      </li>
    </ol>
    <p v-else class="release-history-empty">{{ t("settings.changelogEmpty") }}</p>
  </section>
</template>

<style scoped>
.release-history {
  position: relative;
  display: flex;
  flex-direction: column;
  gap: 10px;
  min-height: 0;
}

.release-history--scroll {
  overflow-y: auto;
  overscroll-behavior: contain;
}

.release-history-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex: 0 0 auto;
}

.release-history-lang {
  display: inline-flex;
  border: 1px solid var(--line);
  border-radius: 4px;
  overflow: hidden;
  background: var(--bg-panel-deep);
}

.release-history-lang-btn {
  padding: 3px 12px;
  border: none;
  background: transparent;
  font-size: calc(11.5px * var(--global-scale));
  color: var(--muted);
  cursor: pointer;
}

.release-history-lang-btn + .release-history-lang-btn {
  border-left: 1px solid var(--line);
}

.release-history-lang-btn.active {
  background: linear-gradient(180deg, rgba(var(--accent-rgb), 0.28), rgba(var(--accent-rgb), 0.12));
  color: var(--gold-text);
}

.release-history-lang-btn:hover {
  color: var(--parch);
}

.release-history-total {
  font-size: calc(11px * var(--global-scale));
  color: var(--parch-dim);
}

.release-history-note {
  margin: 0;
  padding: 6px 10px;
  border: 1px dashed var(--line-soft);
  border-radius: 4px;
  font-size: calc(11.5px * var(--global-scale));
  line-height: 1.7;
  color: var(--parch-dim);
}

.release-history-list {
  display: flex;
  flex-direction: column;
  gap: 14px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.release-history-item {
  padding: 10px 12px 12px;
  border: 1px solid var(--line-soft);
  border-radius: 5px;
  background: rgba(var(--sheen-rgb), 0.02);
}

.release-history-item.is-focused {
  border-color: var(--gold-dim);
  background: linear-gradient(180deg, rgba(var(--accent-rgb), 0.1), transparent);
  box-shadow: inset 0 0 0 1px rgba(var(--accent-rgb), 0.14);
}

.release-history-head {
  display: flex;
  align-items: baseline;
  flex-wrap: wrap;
  gap: 8px;
  margin-bottom: 6px;
  padding-bottom: 6px;
  border-bottom: 1px dashed var(--line-soft);
}

.release-history-version {
  font-size: calc(13px * var(--global-scale));
  font-weight: 700;
  letter-spacing: calc(0.6px * var(--ui-tracking));
  color: var(--gold-text);
}

.release-history-badge {
  padding: 1px 7px;
  border: 1px solid var(--gold-dim);
  border-radius: 999px;
  font-size: calc(10px * var(--global-scale));
  color: var(--gold-text);
}

.release-history-name {
  font-size: calc(11.5px * var(--global-scale));
  color: var(--parch-dim);
}

.release-history-date {
  margin-left: auto;
  font-size: calc(11px * var(--global-scale));
  color: var(--muted);
}

.release-history-empty {
  margin: 0;
  font-size: calc(11.5px * var(--global-scale));
  line-height: 1.8;
  color: var(--parch-dim);
}

.release-history-fallback {
  margin: 6px 0 0;
  font-size: calc(10.5px * var(--global-scale));
  color: var(--muted);
}
</style>
