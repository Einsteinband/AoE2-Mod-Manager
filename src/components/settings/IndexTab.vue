<script setup lang="ts">
/**
 * 设置页「索引」仪表盘（也是底栏索引入口弹层的唯一内容）。
 *
 * 只做**数据展示 + 入口**：所有数字都来自 `indexBar.status`（Rust `IndexStatus` 的内存读），
 * 不新写抓取链路，也不在这里推导后端没有的事实。
 *
 * 三层信息：
 * 1. 整体状态：索引总条目 + 官网仍在架 / 已下架（推算）；
 * 2. 列表索引：上次同步时间 + 立即更新 + 同步进度；
 * 3. 数据同步与详情缓存：一次抓齐发布时间 / 简介 / 版本号（含 createDate），可暂停续传。
 */
import { computed, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { translateBackendMessage } from "../../format";
import { i18n } from "../../i18n";
import { indexDetailBackfillPause, indexDetailBackfillStart } from "../../online/service";
import { applyIndexStatus, indexBar, refreshIndexStatus, retryIndexSync } from "../../online/indexStatusStore";

const { t, locale } = useI18n();

/** 三个动作各自防连点，互不阻塞 */
const syncBusy = ref(false);
const detailBusy = ref(false);

const status = computed(() => indexBar.status);
/** 未读到状态时先当「可用」处理，避免面板刚打开就弹一条红字 */
const enabled = computed(() => status.value?.indexingEnabled !== false);

const indexed = computed(() => status.value?.indexed ?? 0);
const totalCount = computed(() => status.value?.totalCount ?? 0);
const syncing = computed(() => status.value?.syncing === true || indexBar.retrying);
const scanned = computed(() => status.value?.scanned ?? 0);

/**
 * 官网仍在架的条数：`/Find` 报的总量是唯一可信来源；
 * 还没拿到（0）时退化成索引条数，不让卡片显示 0。
 */
const activeMods = computed(() => (totalCount.value > 0 ? totalCount.value : indexed.value));

/**
 * 已下架 / 失效：索引**只增不删**，官网查不到的条目会留在索引里，
 * 因此「索引条数 − 官网总量」就是这批遗留条目的近似值（负数一律记 0）。
 */
const invalidMods = computed(() => Math.max(0, indexed.value - totalCount.value));
/** 推算值只在「完整同步过 + 拿到官网总量」时可信，其余情况要标注 */
const invalidEstimated = computed(() => status.value?.done !== true || totalCount.value <= 0);

const detailCached = computed(() => status.value?.detailCached ?? 0);
const detailRunning = computed(() => status.value?.detailRunning === true);
/** 待补齐详情的条目数（后端只读统计；0 = 已全部完成） */
const detailPending = computed(() => status.value?.detailPending ?? 0);
/** 本轮详情补齐跳过的失效条目数（0 = 不显示警告） */
const detailSkipped = computed(() => status.value?.detailSkipped ?? 0);
/** 上次主同步 / 自动入库真正新增的 Mod 数（持久化，0 = 不显示提示） */
const newModsCount = computed(() => status.value?.newModsCount ?? 0);

/**
 * 数据同步卡角标三态：
 * - 补齐中 → 同步中；
 * - 空闲且待补为 0 → 已全部完成；
 * - 空闲但仍有待补 → 空闲/已暂停。
 */
const detailBadgeText = computed(() => {
  if (detailRunning.value) return t("index.syncing");
  if (detailPending.value === 0) return t("index.allDone");
  return t("index.idle");
});

const syncProgressTotal = computed(() => (totalCount.value > 0 ? totalCount.value : indexed.value));
const syncProgressCurrent = computed(() =>
  syncProgressTotal.value > 0 ? Math.min(scanned.value, syncProgressTotal.value) : 0,
);

/** 上次同步时间（优先真实同步时间，退化为落盘时间） */
const lastSyncMs = computed(() => {
  const st = status.value;
  if (!st) return 0;
  return st.lastSyncAtMs || st.fullSyncedAtMs || st.updatedAtMs || 0;
});
const lastSyncText = computed(() => {
  const ms = lastSyncMs.value;
  if (!ms) return t("index.never");
  try {
    return new Date(ms).toLocaleString(locale.value);
  } catch {
    return new Date(ms).toLocaleString();
  }
});

/**
 * 后端文本收口：只放行「能被翻译器处理」或「本身就是当前界面语言」的文字。
 *
 * Rust `IndexStatus.message / lastError` 里既有 `aoe2mm:err` 协议串（可翻译），
 * 也有 `format!("已收录 {} 条")` 这类拼出来的中文句子。后者在 en/es/de/ru 界面
 * 会被 `translateBackendMessage` 原样透出，所以这里再做一道闸：非中文界面下
 * 译文里仍带中日韩字符，就整段丢弃，由调用方回落到 i18n 文案。
 *
 * 语言取自 `i18n.global`（与 `format.ts` 同源），不依赖 `useI18n()` 返回的 locale。
 */
function localizedBackendText(raw: string | null | undefined): string {
  const text = translateBackendMessage(raw ?? "").trim();
  if (!text) return "";
  if (i18n.global.locale.value !== "zh" && /[\u3400-\u4dbf\u4e00-\u9fff]/.test(text)) return "";
  return text;
}

/**
 * 右上角阶段角标：**只有前端 i18n 文案**，后端 message 一律不进角标。
 *
 * 状态只从 `IndexStatus` 的既有字段推导（phase / syncing / paused / done / lastError /
 * scanned / indexed / totalCount），所以不需要改 Rust 的 `format!` 拼装逻辑：
 * 同步中 → 同步进度；暂停 → 已暂停；未完成 → 部分完成；完整且无错 → 已是最新；
 * 真错误（lastError / phase=error）→ 统一的「同步失败」，细节只进 tooltip。
 */
const phaseText = computed(() => {
  const st = status.value;
  if (!st) return t("index.idle");
  if (st.phase === "needLogin") return t("index.needLogin");
  if (syncing.value) {
    const total = syncProgressTotal.value;
    return total > 0
      ? t("index.syncingProgress", {
          current: formatCount(syncProgressCurrent.value),
          total: formatCount(total),
        })
      : t("index.syncing");
  }
  if (st.paused) return t("index.paused");
  if (st.lastError || st.phase === "error") return t("index.error");
  if (st.done) return t("index.allUpToDate", { count: formatCount(indexed.value) });
  if (indexed.value > 0 || scanned.value > 0) {
    return t("index.partial", {
      current: formatCount(indexed.value),
      total: formatCount(syncProgressTotal.value || indexed.value),
    });
  }
  return t("index.idle");
});

/** 角标 tooltip：错误细节放这里（已经过 localizedBackendText 过滤，不会串中文） */
const phaseTitle = computed(() => {
  const st = status.value;
  if (!st) return "";
  const detail = localizedBackendText(st.lastError) || localizedBackendText(st.message);
  return detail && detail !== phaseText.value ? detail : "";
});

/** 0~100 的整数百分比；总量未知时为 0（不画假进度） */
function percent(current: number, total: number): number {
  if (!total || total <= 0) return 0;
  return Math.max(0, Math.min(100, Math.round((current / total) * 100)));
}

function formatCount(value: number): string {
  try {
    return value.toLocaleString(locale.value);
  } catch {
    return String(value);
  }
}

async function updateIndex(): Promise<void> {
  if (syncBusy.value || indexBar.retrying) return;
  syncBusy.value = true;
  try {
    await retryIndexSync();
  } finally {
    syncBusy.value = false;
  }
}

async function startDetail(): Promise<void> {
  if (detailBusy.value) return;
  detailBusy.value = true;
  try {
    await indexDetailBackfillStart();
  } catch {
    /* 未登录 / 已有任务在跑：同上，交给状态文案 */
  } finally {
    detailBusy.value = false;
    void refreshIndexStatus();
  }
}

async function pauseDetail(): Promise<void> {
  if (detailBusy.value) return;
  detailBusy.value = true;
  try {
    applyIndexStatus(await indexDetailBackfillPause());
  } catch {
    /* 失败静默：finally 里重新读一次状态纠偏 */
  } finally {
    detailBusy.value = false;
    void refreshIndexStatus();
  }
}

onMounted(() => {
  void refreshIndexStatus();
});
</script>

<template>
  <div class="index-tab">
    <p v-if="!enabled" class="index-warn">{{ t("index.disabled") }}</p>

    <!-- ① 整体状态 -->
    <section class="settings-card index-card">
      <header class="index-head">
        <span class="index-title">{{ t("index.title") }}</span>
        <span class="index-phase" :class="{ syncing }" :title="phaseTitle || undefined">{{ phaseText }}</span>
      </header>

      <div class="index-total">
        <span class="index-total-num">{{ formatCount(indexed) }}</span>
        <span class="index-total-label">{{ t("index.totalMods") }}</span>
      </div>

      <div class="index-stats">
        <div class="index-stat">
          <span class="index-stat-num">{{ formatCount(activeMods) }}</span>
          <span class="index-stat-label">{{ t("index.activeMods") }}</span>
        </div>
        <div class="index-stat warn">
          <span class="index-stat-num">{{ formatCount(invalidMods) }}</span>
          <span class="index-stat-label">{{ t("index.invalidMods") }}</span>
        </div>
      </div>

      <p v-if="invalidEstimated" class="index-note">{{ t("index.invalidNote") }}</p>
    </section>

    <!-- ② 列表索引 -->
    <section class="settings-card index-card">
      <header class="index-head">
        <span class="index-title">{{ t("index.listIndex") }}</span>
      </header>

      <div class="index-line">
        <span class="index-line-label">{{ t("index.lastSync") }}</span>
        <span class="index-line-value">{{ lastSyncText }}</span>
      </div>
      <p class="index-note">{{ t("index.listNote") }}</p>
      <p v-if="newModsCount > 0" class="index-alert">
        {{ t("index.newModsAlert", { count: formatCount(newModsCount) }) }}
      </p>

      <template v-if="syncing">
        <div class="index-bar">
          <span
            class="index-bar-fill"
            :style="{ width: `${percent(syncProgressCurrent, syncProgressTotal)}%` }"
          ></span>
        </div>
        <p class="index-progress">
          {{ t("index.progress", { current: formatCount(syncProgressCurrent), total: formatCount(syncProgressTotal) }) }}
        </p>
      </template>

      <div class="index-actions">
        <button
          type="button"
          class="index-btn"
          :disabled="!enabled || syncBusy || syncing"
          @click="updateIndex()"
        >
          <span v-if="syncBusy || indexBar.retrying" class="spinner"></span>
          {{ t("index.updateNow") }}
        </button>
      </div>
    </section>

    <!-- ③ 数据同步与详情缓存（一次抓齐 createDate / 简介 / 版本号） -->
    <section class="settings-card index-card">
      <header class="index-head">
        <span class="index-title">{{ t("index.dataSyncTitle") }}</span>
        <span class="index-phase" :class="{ syncing: detailRunning }">
          {{ detailBadgeText }}
        </span>
      </header>

      <div class="index-bar">
        <span
          class="index-bar-fill"
          :style="{ width: `${percent(detailCached, indexed)}%` }"
        ></span>
      </div>
      <p class="index-progress">
        {{ t("index.progress", { current: formatCount(detailCached), total: formatCount(indexed) }) }}
      </p>
      <p class="index-note">{{ t("index.dataSyncNote") }}</p>
      <p v-if="detailSkipped > 0" class="index-alert warn">
        {{ t("index.skippedWarn", { count: formatCount(detailSkipped) }) }}
      </p>

      <div class="index-actions">
        <button
          v-if="!detailRunning"
          type="button"
          class="index-btn"
          :disabled="!enabled || detailBusy"
          @click="startDetail()"
        >
          <span v-if="detailBusy" class="spinner"></span>
          {{ t("index.start") }}
        </button>
        <button
          v-else
          type="button"
          class="index-btn ghost"
          :disabled="detailBusy"
          @click="pauseDetail()"
        >
          {{ t("index.pause") }}
        </button>
      </div>
    </section>
  </div>
</template>

<style scoped>
.index-tab {
  display: flex;
  flex-direction: column;
  gap: 12px;
  min-width: 0;
}

.index-warn {
  margin: 0;
  padding: 8px 10px;
  border: 1px solid var(--line);
  border-left: 2px solid var(--danger-text);
  border-radius: 4px;
  background: var(--panel-lo);
  color: var(--danger-text);
  font-size: 12px;
  line-height: 1.5;
}

.index-card {
  gap: 10px;
  min-width: 0;
}

.index-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  min-width: 0;
}

.index-title {
  font-size: 12px;
  font-weight: var(--ui-font-weight-strong);
  letter-spacing: 0.08em;
  text-transform: uppercase;
  color: var(--gold-text);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.index-phase {
  flex: 0 0 auto;
  max-width: 55%;
  font-size: 11px;
  color: var(--muted);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.index-phase.syncing {
  color: var(--gold);
}

.index-total {
  display: flex;
  align-items: baseline;
  gap: 8px;
  min-width: 0;
}

.index-total-num {
  font-family: var(--font-mono);
  font-size: 28px;
  line-height: 1.1;
  color: var(--text-bright);
}

.index-total-label {
  font-size: 11px;
  color: var(--muted);
}

.index-stats {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(110px, 1fr));
  gap: 8px;
  min-width: 0;
}

.index-stat {
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: 8px 10px;
  border: 1px solid var(--line-soft);
  border-radius: 4px;
  background: var(--bg-panel-deep);
  min-width: 0;
}

.index-stat-num {
  font-family: var(--font-mono);
  font-size: 16px;
  color: var(--text-bright);
}

.index-stat.warn .index-stat-num {
  color: var(--danger-text);
}

.index-stat-label {
  font-size: 11px;
  color: var(--muted);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.index-line {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 10px;
  min-width: 0;
  font-size: 12px;
}

.index-line-label {
  color: var(--muted);
  flex: 0 0 auto;
}

.index-line-value {
  color: var(--text-soft);
  font-family: var(--font-mono);
  min-width: 0;
  text-align: right;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 原生进度条：6px 高，深底 + 金色填充 + 圆角 */
.index-bar {
  position: relative;
  width: 100%;
  height: 6px;
  border-radius: 3px;
  background: var(--bg-panel-deep);
  overflow: hidden;
}

.index-bar-fill {
  display: block;
  height: 100%;
  border-radius: 3px;
  background: var(--accent);
  transition: width 0.25s ease-out;
}

.index-progress {
  margin: 0;
  font-size: 11px;
  font-family: var(--font-mono);
  color: var(--text-soft);
  word-break: break-word;
}

.index-note {
  margin: 0;
  font-size: 11px;
  line-height: 1.5;
  color: var(--muted);
}

/* 统计提示：小字 + 左侧短竖条，只做信息提示，不抢卡片正文的视觉重心 */
.index-alert {
  margin: 0;
  padding-left: 7px;
  border-left: 2px solid var(--accent);
  font-size: 11px;
  line-height: 1.45;
  color: var(--text-soft);
  word-break: break-word;
}

/* 失效跳过用警告色；新增 Mod 用金色强调（不额外引入新变量） */
.index-alert.warn {
  border-left-color: var(--danger);
  color: var(--danger);
}

.index-actions {
  display: flex;
  gap: 8px;
  flex-wrap: wrap;
}

.index-btn {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 5px 12px;
  border: 1px solid var(--line);
  border-radius: 4px;
  background: var(--bg-hover);
  color: var(--text-soft);
  font-size: 12px;
  cursor: pointer;
  transition: border-color 0.12s ease-out, color 0.12s ease-out;
}

.index-btn:hover:not(:disabled) {
  border-color: var(--accent);
  color: var(--accent);
}

.index-btn:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}

.index-btn.ghost {
  background: transparent;
}

.index-btn .spinner {
  width: 10px;
  height: 10px;
}
</style>
