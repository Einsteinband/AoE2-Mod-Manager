<script setup lang="ts">
/**
 * 设置 → 存储：数据与缓存总目录管理（路径显示 / 打开目录 / 迁移）。
 *
 * 从 SettingsModal 迁移，自包含状态和业务逻辑。
 * 心智模型：图片/在线数据/索引/译文/收藏/预设/队列/登录凭证共用一个根目录。
 * 前端只负责展示与触发；路径裁决、目标体检、迁移与回滚全在 Rust（data_dir.rs）。
 */
import { computed, onMounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { open as openFolderDialog } from "@tauri-apps/plugin-dialog";
import { useI18n } from "vue-i18n";
import ConfirmDialog from "../ConfirmDialog.vue";
import { msgText, normalizeBackendError, type Msg } from "../../format";
import type { DataDirPrecheck, DataDirView } from "../../types";

const { t } = useI18n();


function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB"];
  let value = bytes;
  let index = 0;
  while (value >= 1024 && index < units.length - 1) {
    value /= 1024;
    index += 1;
  }
  return `${value.toFixed(index === 0 ? 0 : 1)} ${units[index]}`;
}

// ---------------- 数据目录状态 ----------------

const dataDirView = ref<DataDirView | null>(null);
const dataDirBusy = ref(false);
const dataDirMessage = ref<Msg | null>(null);
const dataDirError = ref<Msg | null>(null);
/** 已选好、等待二次确认的目标目录（null = 没有待确认的迁移） */
const migrateTarget = ref<string | null>(null);
/** 目标目录的只读预检结果（null = 还没预检，不弹确认框） */
const precheck = ref<DataDirPrecheck | null>(null);
const migrateError = ref<string | null>(null);

/**
 * 目标已有条目的展示顺序：用户数据最前面（最可能被覆盖、最需要用户先备份），
 * 缓存与配置放后面。分类本身只来自 Rust 的预检结果，这里不维护任何「名字 → 分类」映射。
 */
const TARGET_ONLY_GROUPS = [
  {
    kind: "userData",
    titleKey: "settings.dataDirKeepTitleUserData",
    noteKey: "settings.dataDirKeepNoteUserData",
  },
  {
    kind: "backup",
    titleKey: "settings.dataDirKeepTitleBackup",
    noteKey: "settings.dataDirKeepNoteBackup",
  },
  {
    kind: "cache",
    titleKey: "settings.dataDirKeepTitleCache",
    noteKey: "settings.dataDirKeepNoteCache",
  },
  {
    kind: "runState",
    titleKey: "settings.dataDirKeepTitleRunState",
    noteKey: "settings.dataDirKeepNoteRunState",
  },
  {
    kind: "config",
    titleKey: "settings.dataDirKeepTitleConfig",
    noteKey: "settings.dataDirKeepNoteConfig",
  },
] as const;

/** 预检里的目标已有条目按分类分组（空组不渲染） */
const targetOnlyGroups = computed(() => {
  const items = precheck.value?.targetOnlyItems ?? [];
  return TARGET_ONLY_GROUPS.map((group) => ({
    kind: group.kind,
    titleKey: group.titleKey,
    noteKey: group.noteKey,
    names: items.filter((item) => item.kind === group.kind).map((item) => item.name),
  })).filter((group) => group.names.length > 0);
});

// ---------------- 数据与缓存总目录 ----------------

const dataDirSizeText = computed(() => {
  const view = dataDirView.value;
  if (!view) return t("cache.reading");
  const total = t("settings.dataDirSize", { size: formatBytes(view.totalBytes) });
  return view.imagesBytes > 0
    ? total + " · " + t("settings.dataDirImageSize", { size: formatBytes(view.imagesBytes) })
    : total;
});

async function loadDataDir() {
  try {
    dataDirView.value = await invoke<DataDirView>("data_dir_view");
  } catch {
    dataDirView.value = null;
  }
}

/** 打开目录：Rust 用 explorer.exe 拉起，目录不存在会先建出来 */
async function openDataDir() {
  if (dataDirBusy.value) return;
  dataDirError.value = null;
  dataDirMessage.value = null;
  try {
    await invoke<string>("open_data_dir");
  } catch (e) {
    dataDirError.value = { key: "settings.dataDirFailed", params: { msg: normalizeBackendError(e) } };
  }
}

/**
 * 迁移第一步：只选目录 + 只读预检，**不立刻搬**。
 * 迁移含 session.bin（登录凭证）等敏感文件，必须先经过二次确认弹窗；
 * 预检会在弹窗里列出「会搬哪些条目」「目标已有哪些同名条目」，
 * 冲突时直接不给确认按钮，避免用户点完才发现搬不了。
 * 预检本身失败（不是「没有冲突」）时按错误提示处理，不进弹窗。
 */
async function migrateDataDir() {
  if (dataDirBusy.value || migrateTarget.value) return;
  dataDirError.value = null;
  dataDirMessage.value = null;
  migrateError.value = null;
  try {
    const picked = await openFolderDialog({
      directory: true,
      multiple: false,
      title: t("settings.dataDirPickTitle"),
      defaultPath: dataDirView.value?.path || undefined,
    });
    if (typeof picked !== "string" || !picked) return; // 用户取消
    precheck.value = await invoke<DataDirPrecheck>("data_dir_precheck", { newPath: picked });
    migrateTarget.value = picked;
  } catch (e) {
    precheck.value = null;
    dataDirError.value = { key: "settings.dataDirFailed", params: { msg: normalizeBackendError(e) } };
  }
}

function cancelMigrate() {
  if (dataDirBusy.value) return;
  migrateTarget.value = null;
  precheck.value = null;
  migrateError.value = null;
}

/** 迁移第二步：用户确认后才真正执行；Rust 侧任何失败都会自动回滚并回传原因 */
async function runMigrate() {
  const target = migrateTarget.value;
  if (!target || dataDirBusy.value) return;
  dataDirBusy.value = true;
  dataDirError.value = null;
  dataDirMessage.value = null;
  migrateError.value = null;
  try {
    const view = await invoke<DataDirView>("migrate_data_dir", { newPath: target });
    dataDirView.value = view;
    dataDirMessage.value = { key: "settings.dataDirMigrated", params: { path: view.path } };
    migrateTarget.value = null;
    precheck.value = null;
    // 卡片上的封面 URL 是按旧目录拼的，重载一次让它们全部指向新目录
    // （确认弹窗本来就承诺「迁移后会重新加载」）
    window.setTimeout(() => window.location.reload(), 600);
  } catch (e) {
    // Rust 已给出中文原因（含「已回滚」与回滚失败清单），留在弹窗里展示
    migrateError.value = normalizeBackendError(e);
    void loadDataDir();
  } finally {
    dataDirBusy.value = false;
  }
}

onMounted(() => {
  void loadDataDir();
});
</script>

<template>
  <section class="settings-card">
    <div class="cache-dir-row">
      <div class="row-label">
        <span class="row-title">
          {{ t("settings.dataDirTitle") }}
          <span class="cache-dir-badge">
            {{
              dataDirView?.isCustom
                ? t("settings.dataDirCustomBadge")
                : t("settings.dataDirDefaultBadge")
            }}
          </span>
        </span>
        <span class="row-note mono cache-dir-path" :title="dataDirView?.path || ''">
          {{ dataDirView?.path || "—" }}
        </span>
        <span class="row-note data-dir-size">{{ dataDirSizeText }}</span>
        <span v-if="dataDirView && !dataDirView.exists" class="cache-dir-warn">
          {{ t("settings.dataDirMissing") }}
        </span>
      </div>
      <div class="cache-dir-actions">
        <button
          type="button"
          class="settings-check"
          :disabled="dataDirBusy"
          @click="openDataDir"
        >
          {{ t("settings.dataDirOpen") }}
        </button>
        <button
          type="button"
          class="settings-check"
          :disabled="dataDirBusy"
          @click="migrateDataDir"
        >
          <span v-if="dataDirBusy" class="spinner"></span>
          {{ dataDirBusy ? t("settings.dataDirMigrating") : t("settings.dataDirMigrate") }}
        </button>
      </div>
    </div>

    <p class="settings-hint">{{ t("settings.dataDirNote") }}</p>

    <div v-if="dataDirView?.legacy" class="settings-msg">
      {{ t("settings.dataDirLegacy") }}
    </div>
    <div v-if="dataDirError" class="settings-msg error">{{ msgText(dataDirError) }}</div>
    <div v-else-if="dataDirMessage" class="settings-msg">{{ msgText(dataDirMessage) }}</div>

    <div class="settings-sep"></div>

    <!-- 数据目录迁移的二次确认（含登录凭证，绝不能直接执行） -->
    <ConfirmDialog
      v-if="migrateTarget && precheck"
      :title="
        precheck.ready
          ? t('settings.dataDirConfirmTitle')
          : t('settings.dataDirConflictTitle')
      "
      :message="
        precheck.ready
          ? t('settings.dataDirConfirmBody')
          : precheck.problem
            ? normalizeBackendError(precheck.problem)
            : t('settings.dataDirConflictHint')
      "
      :detail="migrateTarget"
      :confirm-label="t('settings.dataDirConfirmOk')"
      :cancel-label="
        precheck.ready ? t('settings.dataDirConfirmCancel') : t('common.close')
      "
      :confirm-hidden="!precheck.ready"
      :busy="dataDirBusy"
      :error="migrateError"
      @confirm="runMigrate"
      @cancel="cancelMigrate"
    >
      <template #extra>
        <div v-if="precheck.conflicts.length" class="dd-block">
          <p class="dd-block-title dd-block-title--bad">
            {{ t("settings.dataDirConflictListTitle") }}
          </p>
          <ul class="dd-chips">
            <li v-for="name in precheck.conflicts" :key="name" class="dd-chip">
              {{ name }}
            </li>
          </ul>
        </div>
        <div v-if="precheck.ready && precheck.movable.length" class="dd-block">
          <p class="dd-block-title">
            {{ t("settings.dataDirPlanTitle", { count: precheck.movable.length }) }}
          </p>
          <ul class="dd-chips">
            <li v-for="name in precheck.movable" :key="name" class="dd-chip">
              {{ name }}
            </li>
          </ul>
        </div>
        <div v-if="precheck.ready && precheck.targetOnly.length" class="dd-block">
          <p class="dd-block-title">{{ t("settings.dataDirTargetOnlyTitle") }}</p>
          <p class="dd-block-hint">{{ t("settings.dataDirTargetOnlyHint") }}</p>
          <div v-for="group in targetOnlyGroups" :key="group.kind" class="dd-group">
            <p class="dd-group-title">{{ t(group.titleKey) }}</p>
            <ul class="dd-chips">
              <li v-for="name in group.names" :key="name" class="dd-chip">{{ name }}</li>
            </ul>
            <p class="dd-group-note">{{ t(group.noteKey) }}</p>
          </div>
        </div>
        <!-- 图片缓存接管：只由 adoptImages 决定（源无 image_cache、目标有），
             与上面「缓存数据」的分类说明是两件事，保留独立标题与独立语义 -->
        <div v-if="precheck.ready && precheck.adoptImages" class="dd-block">
          <p class="dd-block-title dd-block-title--warn">
            {{ t("settings.dataDirAdoptTitle") }}
          </p>
          <p class="dd-warn">{{ t("settings.dataDirAdoptImages") }}</p>
        </div>
      </template>
    </ConfirmDialog>
  </section>
</template>

<style scoped>
/* 数据目录行：单列布局（标签在上、按钮在下），与 settings-common.css 的 .settings-row 两列布局区分 */
.cache-dir-row {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  align-items: start;
  gap: 10px;
  padding: 10px 0;
}
.cache-dir-row + .cache-dir-row {
  border-top: 1px solid var(--line);
}
/* 长路径单行省略：覆盖 settings-common.css 里 .row-note.mono 的 break-all，避免长路径顶出按钮 */
.row-note.mono.cache-dir-path {
  display: block;
  max-width: 100%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  word-break: normal;
  color: var(--parch-dim);
}
.cache-dir-actions {
  display: flex;
  align-items: center;
  justify-content: flex-start;
  gap: 6px;
  flex-wrap: wrap;
}
.cache-dir-badge {
  margin-left: 6px;
  padding: 1px 6px;
  border: 1px solid rgba(var(--accent-rgb), 0.5);
  border-radius: 3px;
  font-size: calc(10px * var(--global-scale));
  letter-spacing: calc(0.5px * var(--ui-tracking));
  color: var(--gold-text);
}
.cache-dir-warn {
  font-size: calc(10.5px * var(--global-scale));
  color: var(--danger-text);
}
.data-dir-size {
  color: var(--parch-dim);
}
/* 成功消息绿色 + 行距：保持原 SettingsModal scoped 视觉（全局 .settings-msg 默认无颜色） */
.settings-msg {
  line-height: 1.7;
  color: var(--ok-text);
}
/* 提示行：与原 SettingsModal scoped 一致（var(--muted) 而非全局的 opacity 0.7） */
.settings-hint {
  line-height: 1.7;
  color: var(--muted);
}

/* 迁移预检清单：条目名用等宽 + 细边框，长名字自动换行不撑破弹窗 */
.dd-block {
  display: grid;
  gap: 4px;
}
.dd-block-title {
  margin: 0;
  font-size: calc(11px * var(--global-scale));
  letter-spacing: calc(0.3px * var(--ui-tracking));
  color: var(--parch-dim);
}
.dd-block-title--bad {
  color: var(--danger-text);
}
.dd-block-title--warn {
  color: var(--gold-text);
}
/* 分类块：标题 + 条目 + 一句话说明（不展开实现细节） */
.dd-block-hint {
  margin: 0;
  font-size: calc(10.5px * var(--global-scale));
  line-height: 1.7;
  color: var(--muted);
}
.dd-group {
  display: grid;
  gap: 3px;
  margin-top: 2px;
}
.dd-group-title {
  margin: 0;
  font-size: calc(10.5px * var(--global-scale));
  letter-spacing: calc(0.3px * var(--ui-tracking));
  color: var(--gold-text);
}
.dd-group-note {
  margin: 0;
  font-size: calc(10px * var(--global-scale));
  line-height: 1.7;
  color: var(--parch-dim);
}
.dd-chips {
  display: flex;
  flex-wrap: wrap;
  gap: 4px 6px;
  margin: 0;
  padding: 0;
  list-style: none;
}
.dd-chip {
  padding: 1px 6px;
  border: 1px solid var(--line-soft);
  border-radius: 3px;
  background: var(--bg-canvas);
  font-family: var(--font-mono);
  font-size: calc(10.5px * var(--global-scale));
  color: var(--muted);
  word-break: break-all;
}
.dd-warn {
  margin: 0;
  padding: 7px 9px;
  border: 1px solid rgba(var(--accent-rgb), 0.45);
  border-radius: 3px;
  font-size: calc(11px * var(--global-scale));
  line-height: 1.75;
  color: var(--gold-text);
}
</style>
