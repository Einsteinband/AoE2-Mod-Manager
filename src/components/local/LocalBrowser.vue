<script setup lang="ts">
import { computed, onActivated, onBeforeUnmount, onMounted, ref, watch, watchEffect } from "vue";
import { useI18n } from "vue-i18n";
import PageShell from "../layout/PageShell.vue";
import ModGrid from "../common/ModGrid.vue";
import ModCard from "../ModCard.vue";
import ModDetail from "../ModDetail.vue";
import LocalSidebar from "./LocalSidebar.vue";
import ImportDialog from "./ImportDialog.vue";
import PresetManager from "../PresetManager.vue";
import FirstRunWizard from "../FirstRunWizard.vue";
import ConfirmDialog from "../ConfirmDialog.vue";
import RenameDialog from "../RenameDialog.vue";
import ContextMenu from "../common/ContextMenu.vue";
import type { ContextMenuItem } from "../common/contextMenuTypes";
import { useLocalScan } from "../../composables/local/useLocalScan";import { useContextMenu } from "../../composables/useContextMenu";
import { useLocalFilters } from "../../composables/local/useLocalFilters";
import { consumeLocalNavIntent, publishLocalNav } from "../../composables/local/localNav";
import { useSortMode } from "../../composables/local/useSortMode";
import { useLocalModActions } from "../../composables/local/useLocalModActions";
import { buildLocalMenuItems } from "../../composables/local/useLocalModMenu";
import { useDataModMutex } from "../../composables/local/useDataModMutex";
import { usePresets } from "../../composables/local/usePresets";
import { useLocalUpdate } from "../../composables/local/useLocalUpdate";
import UpdateNoticePanel from "../UpdateNoticePanel.vue";
import { useLocalBatchUpdate } from "../../composables/local/useLocalBatchUpdate";
import { useToast } from "../../composables/useToast";
import { useScrollRestore } from "../../composables/useScrollRestore";
import { deleteModFiles, openExternalUrl, pickModZip, revealModFolder, toggleModEnabled } from "../../api";
import { itemsById, updateIds, report as modUpdateReport, checkProgress } from "../../modUpdates";
import { buildConflictIndex } from "../../modConflict";
import {
  hasTranslatableText,
  isDescriptionLoaded,
  currentTargetLanguageName,
  ensureTranslation,
  hydrateTranslations,
  isQueued,
  isShowingOriginal,
  isTranslating,
  toggleOriginal,
  translationErrorKind,
  translationLangEpoch,
  translationOf,
} from "../../online/translation";
import { openModWebsite, indexGalleryCounts } from "../../online/service";
import {
  customNameOf,
  ensureUserData,
  isFavorite,
  setCustomName,
  setFavorite,
} from "../../userData";
import { isHiddenMod, setHiddenMod } from "../../hiddenMods";
import { normalizeBackendError, normalizeError, translateBackendMessage } from "../../format";
import {
  isPendingBusy,
  pendingEntries,
  pendingErrorOf,
  pendingRevision,
  refreshPending,
  runCompleteRegistration,
  runStagedInstall,
  stagedOf,
  statusPendingOf,
} from "../../online/pendingStore";
import type { ModEntry, SortKey } from "../../types";
import type { PendingRegistration } from "../../online/types";

/**
 * 本地模组浏览器：本地页面唯一入口。
 *
 * 接管原 App.vue 内联的本地页面全部逻辑：
 * 扫描、筛选、排序、批量启停、数据模组互斥、预设、详情面板、状态面板。
 * （第三方 ZIP 导入功能已阶段性搁置：入口与弹窗挂载已关闭，后端实现保留，见
 * docs/ddd/THIRD_PARTY_MOD_IMPORT_HOLD.md）
 *
 * 顶栏工具栏（ModToolbar）和信息栏（rootbar）仍在 App.vue 的 AppShell 插槽中，
 * 通过 v-model props（search/sortModel）和 defineExpose 与本组件通信。
 */
const props = defineProps<{
  /** 游戏根目录（App.vue onMounted 读取 settings 后传入） */
  modRoot?: string | null;
  /** 搜索关键字（v-model，App.vue 顶栏 ModToolbar 持有） */
  search?: string;
  /** 排序字段（v-model，App.vue 顶栏 ModToolbar 持有） */
  sortModel?: string;
  /** 文件大小排序方向（v-model，App.vue 顶栏 ModToolbar 持有） */
  orderModel?: "DESC" | "ASC";
  /** 卡片大小 */
  cardSize: number;
}>();

const emit = defineEmits<{
  (e: "update:search", v: string): void;
  (e: "update:sortModel", v: string): void;
  (e: "update:orderModel", v: "DESC" | "ASC"): void;
}>();

const viewMode = defineModel<"grid" | "list">("viewMode", { default: "grid" });

const { t, locale } = useI18n();
const { toast, showToast } = useToast();

// ---------------- 顶栏 v-model 桥接（search / sortModel 由 App.vue 持有） ----------------
const searchModel = computed({
  get: () => props.search ?? "",
  set: (v: string) => emit("update:search", v),
});
const sortModelModel = computed({
  get: () => props.sortModel ?? "name",
  set: (v: string) => emit("update:sortModel", v),
});
const orderModelModel = computed({
  get: () => props.orderModel ?? "DESC",
  set: (v: "DESC" | "ASC") => emit("update:orderModel", v),
});

// ---------------- 扫描状态 ----------------
const scan = useLocalScan();

const {
  report,
  mods,
  warnings,
  loading,
  error,
  candidates,
  choosingRoot,
  showWizard,
  selectedId,
  selected,
  lastScanText,
  chooseRoot,
} = scan;

/** 本地条目按 workshopId 批量回填的图集数量；workshopId=0 的手动放入条目无在线元数据，不显标志 */
const galleryCountByWorkshopId = ref<Map<number, number>>(new Map());

function galleryCountOf(workshopId: number | null): number {
  if (!workshopId || workshopId <= 0) return 0;
  return galleryCountByWorkshopId.value.get(workshopId) ?? 0;
}

async function hydrateLocalGalleryCounts(entries: ModEntry[]): Promise<void> {
  const ids = [
    ...new Set(entries.map((m) => m.workshopId).filter((id): id is number => !!id && id > 0)),
  ];
  const missing = ids.filter((id) => !galleryCountByWorkshopId.value.has(id));
  if (!missing.length) return;
  try {
    const counts = await indexGalleryCounts(missing);
    const next = new Map(galleryCountByWorkshopId.value);
    for (const id of missing) {
      const rawCount = Number(counts[id]);
      next.set(id, Number.isFinite(rawCount) && rawCount >= 0 ? rawCount : 0);
    }
    galleryCountByWorkshopId.value = next;
  } catch {
    // 索引暂未覆盖：不显标志，不打断本地列表
  }
}

watch(
  mods,
  (entries) => {
    void hydrateLocalGalleryCounts(entries);
  },
  { immediate: true },
);

// ---------------- 详情选中 ----------------
const selectedEntryId = computed(() => selectedId.value);

// ---------------- 待处理任务（待安装 / 待完成登记） ----------------
// 数据来自 `pendingStore` 模块级单例，与在线页 / 收藏页共享同一份；
// 这里只读列表 + 响应用户点击，绝不自动安装、不做轮询。
void refreshPending();

/** 任一处手动操作成功后，本页重新扫描一次，正式列表才会出现/消失对应模组 */
watch(pendingRevision, () => {
  void scan.refresh();
  void refreshPending();
});

function pendingBusyOf(task: { key: string }): boolean {
  return isPendingBusy(task.key);
}

/** 本地待处理栏 / 详情面板的「安装」：第二阶段正式安装，失败保留任务 */
async function installPendingTask(task: { key: string; title: string }): Promise<void> {
  if (isPendingBusy(task.key)) return;
  try {
    await runStagedInstall(task.key);
    showToast(t("online.stagedInstallDone"));
    await scan.refresh();
  } catch {
    // 失败原因由 pendingStore 按 key 记录，界面直接读 pendingErrorOf
  }
}

/** 「完成登记」：只处理这一条遗留记录 */
async function completePendingTask(task: { key: string }): Promise<void> {
  if (isPendingBusy(task.key)) return;
  try {
    await runCompleteRegistration(task.key);
    showToast(t("online.completeRegistrationDone"));
    await scan.refresh();
  } catch {
    // 同上
  }
}

/** 选中条目对应的待处理任务（本地条目才有 WorkshopID，暂存条目不在本地列表里） */

/** 待处理列表的一行：只在页面层做文案/封面投影，不参与扫描、筛选与排序 */
interface PendingRow {
  task: PendingRegistration;
  title: string;
  initial: string;
  badge: string;
  note: string;
  actionLabel: string;
  busy: boolean;
  error: string | null;
}

/** 待处理任务列表：与正式 Mod 列表完全分离，只做一层展示投影 */
const pendingRows = computed<PendingRow[]>(() =>
  pendingEntries.value.map((task) => {
    const staged = task.phase === "staged_install";
    const title = task.title || task.folderName;
    const busy = pendingBusyOf(task);
    return {
      task,
      title,
      initial: title.trim().charAt(0).toUpperCase() || "?",
      badge: staged ? t("online.stagedInstallBadge") : t("online.statusPendingBadge"),
      note: staged ? t("content.pendingStagedNote") : t("content.pendingStatusNote"),
      actionLabel: staged
        ? busy
          ? t("online.stagedInstalling")
          : t("online.stagedInstallAction")
        : busy
          ? t("online.completingRegistration")
          : t("online.completeRegistrationAction"),
      busy,
      error: pendingErrorOf(task.key),
    };
  }),
);

/** 某条任务的主操作：按阶段分派到既有的两条手动命令 */
function runPendingAction(task: PendingRegistration): void {
  if (task.phase === "staged_install") void installPendingTask(task);
  else void completePendingTask(task);
}

/** 封面加载失败就只留首字母兜底，不显示破图图标 */
function hidePendingThumb(event: Event): void {
  const img = event.target as HTMLImageElement | null;
  if (img) img.style.display = "none";
}

/**
 * 点击卡片主体：与普通卡片一致打开详情。
 * 已在本地列表里的条目直接选中；仍在暂存目录的条目没有本地记录，不伪造详情。
 */
function openPendingDetail(task: PendingRegistration): void {
  const found =
    (task.workshopId > 0
      ? mods.value.find((mod) => mod.workshopId === task.workshopId)
      : undefined) ?? mods.value.find((mod) => mod.folderName === task.folderName);
  if (found) selectMod(found);
}

const currentLocale = computed(() => String(locale.value));
const collationLocale = computed(() =>
  currentLocale.value === "zh" ? "zh-Hans-CN" : currentLocale.value,
);

// ---------------- 筛选 ----------------
const filters = useLocalFilters({
  mods: scan.mods,
  collationLocale,
});

const {
  search: filtersSearch,
  source,
  status,
  updatesOnly,
  updatesAvailableCount,
  activeTag,
  sourceCounts,
  statusCounts,
  sorted,
  officialTagList,
  inferredTagList,
  heading,
  pickSource,
  pickStatus,
  pickTag,
  pickUpdatesOnly,
  clearFilters,
} = filters;

// 详情面板只认「当前状态下仍可查看」的条目：被隐藏的 Mod 在默认 / 其他筛选视图下
// 不得残留详情；「已隐藏」视图内仍可点开管理。条目重扫后不存在同样进入空态。
const detailMod = computed<ModEntry | null>(() => {
  if (!selectedId.value) return null;
  const mod = selected.value;
  if (!mod) return null;
  if (isHiddenMod(mod.id) && status.value !== "hidden") return null;
  return mod;
});

// 隐藏集合 / 筛选 / 扫描结果变化后，过期选中状态不得覆盖当前有效状态：失效即清空，不自动代选
watch(
  () => [selectedId.value, status.value, mods.value, selectedId.value ? isHiddenMod(selectedId.value) : false] as const,
  () => {
    const id = selectedId.value;
    if (!id) return;
    const mod = mods.value.find((m) => m.id === id);
    if (!mod || (isHiddenMod(id) && status.value !== "hidden")) selectedId.value = null;
  },
  { immediate: true },
);

// ---------------- 选中条目的待处理任务投影 ----------------
const detailStaged = computed(() => {
  const id = detailMod.value?.workshopId ?? 0;
  return id > 0 ? stagedOf(id) : null;
});
const detailStatusPending = computed(() => {
  const id = detailMod.value?.workshopId ?? 0;
  return id > 0 ? statusPendingOf(id) : null;
});
const detailPendingKey = computed(
  () => detailStaged.value?.key ?? detailStatusPending.value?.key ?? null,
);
const detailStagedBusy = computed(() => {
  const key = detailStaged.value?.key;
  return !!key && isPendingBusy(key);
});
const detailCompleteBusy = computed(() => {
  const key = detailStatusPending.value?.key;
  return !!key && isPendingBusy(key);
});
const detailPendingError = computed(() => pendingErrorOf(detailPendingKey.value));
// 侧栏是全局固定骨架：把本地页当前分类快照共享出去（收藏页只镜像展示，不重算口径），
// 收藏页点击普通分类后，由本页 activated 时消费导航意图并套用同一个筛选。
watchEffect(() => {
  publishLocalNav({
    source: source.value,
    status: status.value,
    updatesOnly: updatesOnly.value,
    updatesAvailableCount: updatesAvailableCount.value,
    activeTag: activeTag.value,
    officialTagList: officialTagList.value,
    inferredTagList: inferredTagList.value,
    sourceCounts: sourceCounts.value,
    statusCounts: statusCounts.value,
  });
});

function applyLocalNavIntent(): void {
  const intent = consumeLocalNavIntent();
  if (!intent) return;
  if (intent.source) pickSource(intent.source);
  if (intent.status) pickStatus(intent.status);
  if ("tag" in intent) pickTag(intent.tag ?? null);
  if (intent.updatesOnly && !updatesOnly.value) pickUpdatesOnly();
}

onActivated(applyLocalNavIntent);

// 桥接：外部 v-model ↔ filters 内部 ref
watch(searchModel, (v) => { if (filtersSearch.value !== v) filtersSearch.value = v; });
watch(filtersSearch, (v) => { if (searchModel.value !== v) emit("update:search", v); });
watch(sortModelModel, (v) => {
  if (filters.sortKey.value !== (v as SortKey)) filters.sortKey.value = v as SortKey;
});
watch(filters.sortKey, (v) => {
  if (sortModelModel.value !== v) emit("update:sortModel", v);
});
watch(orderModelModel, (v) => {
  if (filters.order.value !== v) filters.order.value = v;
});
watch(filters.order, (v) => {
  if (orderModelModel.value !== v) emit("update:orderModel", v);
});

// ---------------- 排序模式 ----------------
const sort = useSortMode({
  mods: scan.mods,
  loading: scan.loading,
  collationLocale,
  filters,
  hasReport: () => !!scan.report.value,
  showToast,
});

const {
  sortMode,
  sortSaving,
  dragList,
  showDiscardConfirm,
  sortDirty,
  excludedSortCount,
  blocksRescan,
  enterSortMode,
  exitSortMode,
  discardSortChanges,
  saveSortOrder,
  onSortHotkey,
} = sort;

/** 保存排序并自动退出排序模式 */
async function saveAndExitSortMode(): Promise<void> {
  if (sortSaving.value || !sortMode.value) return;
  await saveSortOrder();
  if (!sortDirty.value) exitSortMode();
}

// ---------------- 单条目操作 ----------------
const actions = useLocalModActions({
  report: scan.report,
  selectedId: scan.selectedId,
  patchModEnabled: scan.patchModEnabled,
  sort,
  normalizeError,
  showToast,
});

const {
  stats,
  statsLoading,
  statsError,
  selectMod,
  handleToggle,
  handleCardToggled,
  handleCardToggleError,
  handleRemoved,
} = actions;

// ---------------- 卡片右键上下文菜单（目标快照，不改选中态） ----------------
const cardMenu = useContextMenu<ModEntry>();
const menuOpen = cardMenu.open;
const menuX = cardMenu.x;
const menuY = cardMenu.y;

/** 页面层托管的备注弹窗（作用于快照；ModDetail 内原弹窗保留不动） */
const renameTarget = ref<ModEntry | null>(null);
const renameBusy = ref(false);
const renameError = ref<string | null>(null);

/** 页面层托管的卸载确认弹窗（作用于快照；复用现有 ConfirmDialog 二次确认） */
const deleteTarget = ref<ModEntry | null>(null);
const deleting = ref(false);
const deleteError = ref<string | null>(null);

/** 目录 / 官网瞬时忙碌标记（按条目 id，避免重复触发） */
const revealingId = ref<string | null>(null);
const webOpeningId = ref<string | null>(null);

function onCardContextMenu(mod: ModEntry, event: MouseEvent | KeyboardEvent): void {
  cardMenu.openAt(event, mod);
}

/** 卸载确认文案：与 ModDetail 三态口径一致（tool / official / unknown + 本地补句） */
const deleteConfirmMessage = computed(() => {
  const mod = deleteTarget.value;
  if (!mod) return "";
  const body =
    mod.source === "tool"
      ? t("detail.confirmTool")
      : mod.source === "official"
        ? t("detail.confirmOfficial")
        : t("detail.confirmUnknown");
  return `${body}\n\n${t("detail.confirmLocalOnly")}`;
});

const localMenuItems = computed<ContextMenuItem[]>(() => {
  const mod = cardMenu.target.value;
  if (!mod) return [];
  const id = mod.workshopId ?? 0;
  const favorited = id > 0 && isFavorite(id);
  const hasTranslation = id > 0 && translationOf(id) !== null;
  const canText = hasTranslatableText(mod.displayName, mod.description);
  const translating = id > 0 && isTranslating(id);
  const queued = id > 0 && isQueued(id);
  const showingOriginal = id > 0 && isShowingOriginal(id);
  const hidden = isHiddenMod(mod.id);

  return buildLocalMenuItems(
    mod,
    {
      favorited,
      hasTranslation,
      canText,
      translating,
      queued,
      showingOriginal,
      hidden,
    },
    {
      enable: t("menu.enable"),
      disable: t("menu.disable"),
      favorite: t("favorites.favorite"),
      favorited: t("favorites.favorited"),
      rename: t("favorites.rename"),
      translateBusy: t("translate.busy"),
      translateQueued: t("translate.queued"),
      translateTrigger: t("translate.trigger", { lang: currentTargetLanguageName() }),
      translateShowTranslated: t("translate.showTranslated", { lang: currentTargetLanguageName() }),
      translateShowOriginal: t("translate.showOriginal"),
      openFolder: t("detail.openFolder"),
      browseSite: t("detail.browseSite"),
      deleteMod: t("detail.deleteMod"),
      notRegisteredHint: t("card.notRegisteredHint"),
      hide: t("menu.hide"),
      unhide: t("menu.unhide"),
    },
  );
});

async function onMenuSelect(itemId: string): Promise<void> {
  const mod = cardMenu.target.value;
  if (!mod) return;
  const id = mod.workshopId ?? 0;

  switch (itemId) {
    case "toggle": {
      cardMenu.close();
      if (mod.enabled === null) {
        showToast(t("card.notRegisteredHint"), "error");
        return;
      }
      const target = mod.enabled !== true;
      // 数据模组启用：互斥裁决交给父组件（与卡片开关 / 详情面板同一入口）
      if (target && mod.isDataMod) {
        requestEnableDataMod({ id: mod.id });
        return;
      }
      try {
        const result = await toggleModEnabled(id, mod.kind, mod.folderName, target);
        scan.patchModEnabled(mod.id, result.enabled);
      } catch (e) {
        showToast(normalizeBackendError(e), "error");
      }
      return;
    }
    case "favorite": {
      if (id <= 0) return;
      cardMenu.close();
      await ensureUserData();
      try {
        const next = await setFavorite(id, !isFavorite(id));
        showToast(next ? t("favorites.addedToast") : t("favorites.removedToast"));
      } catch (e) {
        showToast(normalizeBackendError(e), "error");
      }
      return;
    }
    case "rename": {
      if (id <= 0) return;
      cardMenu.close();
      renameError.value = null;
      renameTarget.value = mod;
      return;
    }
    case "translate": {
      await translateFromMenu(mod);
      cardMenu.close();
      return;
    }
    case "folder": {
      cardMenu.close();
      await revealFromMenu(mod);
      return;
    }
    case "website": {
      cardMenu.close();
      await openWebsiteFromMenu(mod);
      return;
    }
    case "hide": {
      cardMenu.close();
      const next = !isHiddenMod(mod.id);
      setHiddenMod(mod.id, next);
      if (next && selectedId.value === mod.id) selectedId.value = null;
      showToast(next ? t("menu.hiddenToast") : t("menu.unhiddenToast"));
      return;
    }
    case "delete": {
      cardMenu.close();
      deleteError.value = null;
      deleteTarget.value = mod;
      return;
    }
  }
}

function rawBackendMessage(error: unknown): string {
  if (typeof error === "string") return translateBackendMessage(error);
  const message = (error as Error)?.message;
  return translateBackendMessage(message ?? String(error ?? ""));
}

function translationErrorMessage(error: unknown): string {
  switch (translationErrorKind(error)) {
    case "network":
      return t("translate.failNetwork");
    case "busy":
      return t("translate.failBusy");
    case "quota":
      return t("translate.failQuota");
    case "not_ready":
      // 后端 MIN_DESC_CHARS 拦截：描述存在但内容过短，不是「还没加载」
      return t("translate.tooShort");
    default:
      return t("translate.failGeneric", { msg: rawBackendMessage(error) });
  }
}

async function translateFromMenu(mod: ModEntry): Promise<void> {
  const id = mod.workshopId ?? 0;
  if (id <= 0) return;
  // 已有译文：只切原文 / 译文，不发请求
  if (translationOf(id)) {
    toggleOriginal(id);
    return;
  }
  if (isTranslating(id) || isQueued(id)) return;
  if (!hasTranslatableText(mod.displayName, mod.description)) {
    showToast(
      isDescriptionLoaded(mod.description)
        ? t("translate.noContent")
        : t("translate.notReady"),
      "error",
    );
    return;
  }
  try {
    const tr = await ensureTranslation({ modId: id, title: mod.displayName }, mod.description ?? "");
    if (tr.truncated) {
      showToast(t("translate.truncated", { chars: tr.charCount }));
    } else {
      showToast(tr.cached ? t("translate.fromCacheToast") : t("translate.okToast"));
    }
  } catch (e) {
    showToast(translationErrorMessage(e), "error");
  }
}

async function revealFromMenu(mod: ModEntry): Promise<void> {
  if (!mod.path || revealingId.value) return;
  revealingId.value = mod.id;
  try {
    await revealModFolder(mod.path);
  } catch (e) {
    showToast(normalizeBackendError(e), "error");
  } finally {
    revealingId.value = null;
  }
}

async function openWebsiteFromMenu(mod: ModEntry): Promise<void> {
  const id = mod.workshopId ?? 0;
  if (id <= 0 || webOpeningId.value) return;
  webOpeningId.value = mod.id;
  try {
    await openModWebsite(id);
  } catch (e) {
    showToast(normalizeBackendError(e), "error");
  } finally {
    webOpeningId.value = null;
  }
}

async function applyMenuRename(name: string): Promise<void> {
  const mod = renameTarget.value;
  if (!mod || renameBusy.value) return;
  const id = mod.workshopId ?? 0;
  if (id <= 0) {
    renameTarget.value = null;
    return;
  }
  renameBusy.value = true;
  renameError.value = null;
  try {
    await setCustomName(id, name);
    renameTarget.value = null;
    showToast(t("favorites.savedToast"));
  } catch (e) {
    renameError.value = scan.normalizeError(e);
  } finally {
    renameBusy.value = false;
  }
}

function closeMenuRename(): void {
  renameTarget.value = null;
}

async function confirmMenuDelete(): Promise<void> {
  const mod = deleteTarget.value;
  if (!mod || deleting.value) return;
  deleting.value = true;
  deleteError.value = null;
  try {
    await deleteModFiles(mod.kind, mod.folderName, mod.workshopId);
    deleteTarget.value = null;
    handleRemoved({ id: mod.id });
  } catch (e) {
    deleteError.value = scan.normalizeError(e);
  } finally {
    deleting.value = false;
  }
}

function cancelMenuDelete(): void {
  deleteTarget.value = null;
}


// ---------------- 数据模组互斥 + 批量操作 ----------------
function handleCoverUpdated(payload: { id: string; path: string }): void {
  scan.patchModCover(payload.id, payload.path);
}

// ---------------- 数据模组互斥 + 批量操作 ----------------
const dataModMutex = useDataModMutex({
  scan,
  sorted,
  t,
  showToast,
});

const {
  dataModConflict,
  dataModBusy,
  dataModError,
  requestEnableDataMod,
  confirmDataModSwitch,
  cancelDataModSwitch,
  batchAsk,
  batchBusy,
  batchError,
  askBatchEnable,
  askBatchDisable,
  runBatchToggleGuarded,
  cancelBatchGuarded,
  batchConfirmMessage,
} = dataModMutex;

// ---------------- 本地/订阅冲突索引 ----------------
const conflicts = computed(() => buildConflictIndex(scan.mods.value));

function conflictHintOf(entryId: string): string | null {
  if (conflicts.value.bySubscribedId.has(entryId)) return t("subscription.conflictBadge");
  if (conflicts.value.byLocalId.has(entryId)) return t("subscription.localNoted");
  return null;
}

// ---------------- 预设 ----------------
const presets = usePresets({
  mods: scan.mods,
  rescan: () => refresh(),
});
const { showPresets, lastAppliedPresetId, handlePresetApplied } = presets;

// ---------------- 本地模组更新（覆盖安装 + 版本检查） ----------------
const update = useLocalUpdate({
  blocksRescan: sort.blocksRescan,
  rescan: () => refresh(),
  normalizeError,
  showToast,
});
const { updateConclusion, updatingEntryId, handleUpdateMod, runStartupUpdateCheck, openUpdatePage, dismissUpdateNotice } = update;
// R190：应用内更新（仅安装版可用；Portable / unknown 的 appUpdateView 恒为 null）
const { appUpdateView, canStartAppUpdate, canInstallPending, startAutoUpdate, installPendingUpdate, revealPendingPackage, cancelAutoUpdate } = update;

/**
 * 面板展示数据（R226）：统一由控制器给出，本组件不再自行拼装。
 *
 * R214 时期这里写的是 `updateConclusion ?? updateNotice`，一旦检查得到 upToDate，
 * 两者同时为 null —— 已下载的安装包连同「立即安装」入口一起从面板上消失。
 * 现在控制器会在两者都为空时退回「本次运行已下载的安装包」，并单独给出可见性。
 */
const { updateNoticeView, updatePanelVisible } = update;

// ---------------- 可更新视图：批量选择 + 批量更新 ----------------
const batchUpdate = useLocalBatchUpdate({
  showToast,
  onComplete: () => refresh(),
});
const { isBatching, total: batchTotal, completed: batchCompleted, currentTitle, progressPercent, startBatchUpdate } = batchUpdate;

/** 可更新视图中用户勾选的 entryId 集合 */
const selectedForUpdate = ref<Set<string>>(new Set());

/** 当前可更新视图中实际显示的模组列表（用于全选） */
const updatableMods = computed(() => sorted.value.filter((m) => updateIds.value.has(m.id)));

const allSelected = computed(() => {
  const list = updatableMods.value;
  return list.length > 0 && list.every((m) => selectedForUpdate.value.has(m.id));
});

function toggleSelect(id: string): void {
  if (isBatching.value) return;
  const next = new Set(selectedForUpdate.value);
  if (next.has(id)) next.delete(id);
  else next.add(id);
  selectedForUpdate.value = next;
}

function toggleSelectAll(): void {
  if (isBatching.value) return;
  if (allSelected.value) {
    selectedForUpdate.value = new Set();
  } else {
    selectedForUpdate.value = new Set(updatableMods.value.map((m) => m.id));
  }
}

function runBatchUpdate(): void {
  const modsToUpdate = updatableMods.value.filter((m) => selectedForUpdate.value.has(m.id));
  if (modsToUpdate.length === 0) return;
  startBatchUpdate(modsToUpdate);
}

// 离开可更新视图时清空选中
watch(updatesOnly, (v) => {
  if (!v) selectedForUpdate.value = new Set();
});

// ---------------- 检测完成提示：有更新时显示跳转条 ----------------
const showUpdateBanner = ref(false);
watch(modUpdateReport, (r) => {
  if (r && r.updateCount > 0) {
    showUpdateBanner.value = true;
  }
});

function goToUpdates(): void {
  showUpdateBanner.value = false;
  if (!updatesOnly.value) pickUpdatesOnly();
}

/** 蓝奏云下载（与设置页·关于同链接）；密码与 i18n 提示一致，打开前先复制到剪贴板 */
const LANZOU_URL = "https://wwblm.lanzouv.com/b01i5yfj5e";
const LANZOU_PASSWORD = "h7dt";

/** 优先 WebView2 Clipboard API，失败退回 textarea + execCommand；与 AboutTab 既有实现一致 */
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

async function openLanzouPage() {
  try {
    // 先把下载密码复制到剪贴板；复制失败不阻断跳转
    await copyTextToClipboard(LANZOU_PASSWORD);
    await openExternalUrl(LANZOU_URL);
  } catch (e) {
    showToast(normalizeBackendError(e), "error");
  }
}

/** 面板内「Release 页面」链接：拉系统浏览器打开 Release 地址（不关闭面板） */
async function openReleasePage() {
  const url = updateNoticeView.value?.releaseUrl;
  if (!url) return;
  try {
    await openExternalUrl(url);
  } catch (e) {
    showToast(normalizeBackendError(e), "error");
  }
}

// ---------------- 滚动位置记忆 ----------------
const { el: localScrollEl } = useScrollRestore();

function onLocalGridReady(payload: { scrollEl: HTMLElement | null; gridEl: HTMLElement | null }) {
  localScrollEl.value = payload.scrollEl;
  sort.gridEl.value = payload.gridEl;
}

// ---------------- 警告面板开关 ----------------
const showWarnings = ref(false);
function toggleWarnings() { showWarnings.value = !showWarnings.value; }

// ---------------- 重扫包装（排序模式保护） ----------------
async function refresh(root?: string | null): Promise<void> {
  if (sort.blocksRescan.value) {
    showToast(t("sort.unsavedBlock"), "error");
    return;
  }
  sort.exitSortMode();
  await scan.refresh(root);
}

// ---------------- 第三方 ZIP 导入（实验性，仅 ZIP） ----------------
const importDialogOpen = ref(false);
const importZipPath = ref<string | null>(null);
const dragActive = ref(false);
let unlistenDragDrop: (() => void) | null = null;

async function handleImportClick() {
  const path = await pickModZip();
  if (!path) return;
  importZipPath.value = path;
  importDialogOpen.value = true;
}

function handleZipPath(p: string) {
  if (!p.toLowerCase().endsWith(".zip")) {
    showToast(t("import.dragNotZip"), "error");
    return;
  }
  importZipPath.value = p;
  importDialogOpen.value = true;
}

async function onImported() {
  const root = scan.report.value?.root;
  if (root) await refresh(root);
}

// ---------------- 本地译文预热（只读缓存，零网络） ----------------
function hydrateLocalTranslations(list: ModEntry[]): void {
  hydrateTranslations(
    list
      .filter((mod) => (mod.workshopId ?? 0) > 0)
      .map((mod) => ({
        modId: mod.workshopId as number,
        title: mod.displayName,
        description: "",
      })),
  );
}

watch(
  [mods, translationLangEpoch],
  ([list]) => { hydrateLocalTranslations(list as ModEntry[]); },
  { immediate: true },
);

// ---------------- 初始化：modRoot 到达后开始扫描 ----------------
let rootChecked = false;
watch(
  () => props.modRoot,
  async (root) => {
    // App.vue onMounted getSettings 前 modRoot 是 undefined，等它确定后再开始
    if (root === undefined) return;
    if (rootChecked) return;
    rootChecked = true;
    await scan.loadCandidates();
    if (root) {
      await refresh(root);
      if (!scan.report.value || !scan.report.value.rootExists) scan.showWizard.value = true;
    } else {
      scan.showWizard.value = true;
    }
  },
  { immediate: true },
);

// ---------------- Ctrl+S 快捷键 ----------------
onMounted(async () => {
  // Tauri 2 原生拖拽通道（非 Tauri 环境静默降级）
  try {
    const { getCurrentWebview } = await import("@tauri-apps/api/webview");
    unlistenDragDrop = await getCurrentWebview().onDragDropEvent((event) => {
      const { payload } = event;
      if (payload.type === "enter" || payload.type === "over") {
        dragActive.value = !sortMode.value;
      } else if (payload.type === "leave") {
        dragActive.value = false;
      } else if (payload.type === "drop") {
        dragActive.value = false;
        if (sortMode.value) return;
        if (!payload.paths.length) return;
        if (payload.paths.length > 1) {
          showToast(t("import.dragMultiple"), "error");
          return;
        }
        handleZipPath(payload.paths[0]);
      }
    });
  } catch {
    /* 非 Tauri 环境静默降级 */
  }
  // 排序模式 Ctrl+S 保存
  window.addEventListener("keydown", onSortHotkey);
  // 启动时检查新版本（只此一次）
  void runStartupUpdateCheck();
});

onBeforeUnmount(() => {
  window.removeEventListener("keydown", onSortHotkey);
  unlistenDragDrop?.();
});

// ---------------- 弹窗辅助 ----------------
function closeWizard() { scan.showWizard.value = false; }
function closePresets() { presets.showPresets.value = false; }
function cancelDiscardSort() { sort.showDiscardConfirm.value = false; }

// ---------------- Expose 给 App.vue（rootbar / ModToolbar 绑定） ----------------
defineExpose({
  sortMode,
  sortBlocksRescan: blocksRescan,
  exitSortMode,
  refresh: () => refresh(),
  rescan: () => refresh(),
  reportRoot: computed(() => report.value?.root ?? ""),
  sourceCounts,
  statusCounts,
  sortedCount: computed(() => sorted.value.length),
  modsCount: computed(() => mods.value.length),
  lastScanText,
  warnings,
  loading,
  hasReport: computed(() => !!report.value),
  toggleWarnings,
  /** 外部（设置 → 通用「更换根目录」）换根后，把后端返回的完整扫描结果直接接管 */
  applyReport: scan.handleWizardDone,
});
</script>

<template>
  <PageShell :sidebar-class="sortMode ? 'sort-locked' : ''">
    <!-- 左：来源 / 收藏 / 分类 / 状态筛选 -->
    <template #sidebar>
      <LocalSidebar
        v-model:view-mode="viewMode"
        :sort-mode="sortMode"
        :source="source"
        :status="status"
        :updates-only="updatesOnly"
        :updates-available-count="updatesAvailableCount"
        :active-tag="activeTag"
        :official-tag-list="officialTagList"
        :inferred-tag-list="inferredTagList"
        :source-counts="sourceCounts"
        :status-counts="statusCounts"
        @pick-source="pickSource"
        @pick-status="pickStatus"
        @pick-tag="pickTag"
        @pick-updates-only="pickUpdatesOnly"
      />
    </template>

    <!-- 中：内容区 -->
    <template #content>
      <!-- 拖拽 ZIP 覆盖层 -->
      <div v-if="dragActive" class="drag-overlay">
        <p>{{ t("import.dragPrompt") }}</p>
      </div>

      <!-- 警告面板 -->
      <div v-if="showWarnings && warnings.length" class="warn-panel">
        <strong>{{ t("state.warningsTitle") }}</strong>
        <ul class="warn-list">
          <li v-for="w in warnings" :key="w">{{ w }}</li>
        </ul>
      </div>

      <!-- 检测完成：有更新时显示跳转条 -->
      <div v-if="showUpdateBanner && modUpdateReport && modUpdateReport.updateCount > 0" class="update-banner">
        <button type="button" class="update-banner-btn" @click="goToUpdates">
          {{ t("updates.foundBanner", { n: modUpdateReport.updateCount }) }}
        </button>
        <button type="button" class="update-banner-x" @click="showUpdateBanner = false">✕</button>
      </div>

      <!-- 本地页顶部操作区 -->
      <div class="batch-bar">
        <div class="batch-bar-row">
          <h2>{{ heading }}</h2>
          <div class="batch-actions">
            <button type="button" class="batch-btn preset-entry" @click="showPresets = true">
              {{ t("toolbar.presets") }}
            </button>
            <button
              type="button"
              class="batch-btn batch-enable"
              :disabled="loading || !report || !sorted.length || batchBusy"
              :title="t('toolbar.enableAllTitle')"
              @click="askBatchEnable"
            >
              {{ batchBusy ? t("batch.working") : t("toolbar.enableAll") }}
            </button>
            <button
              type="button"
              class="batch-btn batch-disable"
              :disabled="loading || !report || !sorted.length || batchBusy"
              :title="t('toolbar.disableAllTitle')"
              @click="askBatchDisable"
            >
              {{ batchBusy ? t("batch.working") : t("toolbar.disableAll") }}
            </button>
            <button
              type="button"
              class="batch-btn sort-toggle"
              :class="{ active: sortMode }"
              :disabled="loading || !report || !mods.length || sortSaving"
              :title="sortMode ? t('sort.saveTitle') : t('sort.enterTitle')"
              @click="sortMode ? saveAndExitSortMode() : enterSortMode()"
            >
              {{ sortMode ? (sortSaving ? t("sort.saving") : t("sort.save")) : t("sort.enter") }}
            </button>
            <button
              v-if="source === 'imported'"
              type="button"
              class="batch-btn import-entry"
              :disabled="loading"
              :title="t('import.buttonTitle')"
              @click="handleImportClick"
            >
              <span>{{ t("import.button") }}</span>
              <span class="import-experimental">{{ t("import.experimentalBadge") }}</span>
            </button>
          </div>
        </div>
        <span
          v-if="source === 'local'"
          class="local-dir-note"
          :title="t('content.localDirNote')"
        >{{ t("content.localDirNote") }}</span>
      </div>

      <!-- 待更新视图：批量更新操作栏（仅在有确认可更新模组时显示） -->
      <div v-if="updatesOnly && !loading && updatableMods.length > 0" class="batch-update-bar">
        <label class="batch-update-select-all">
          <input
            type="checkbox"
            :checked="allSelected"
            :disabled="isBatching"
            @change="toggleSelectAll"
          />
          {{ t("updates.selectAll") }}
        </label>
        <span class="batch-update-count">
          {{ t("updates.selectedCount", { n: selectedForUpdate.size, total: updatableMods.length }) }}
        </span>
        <button
          type="button"
          class="batch-btn batch-update-btn"
          :disabled="selectedForUpdate.size === 0 || isBatching"
          @click="runBatchUpdate"
        >
          {{ isBatching ? t("updates.inProgress", { done: batchCompleted, total: batchTotal }) : t("updates.updateSelected") }}
        </button>
        <span v-if="isBatching && currentTitle" class="batch-update-current">
          {{ currentTitle }}
        </span>
        <div v-if="isBatching" class="batch-update-progress">
          <div class="batch-update-progress-fill" :style="{ width: progressPercent + '%' }"></div>
        </div>
      </div>

      <!-- 待更新视图空态 -->
      <div v-if="updatesOnly && !loading && updatableMods.length === 0 && !checkProgress" class="state-panel">
        <h2>{{ t("updates.emptyTitle") }}</h2>
        <p>{{ t("updates.emptyBody") }}</p>
        <div class="actions">
          <button type="button" @click="pickUpdatesOnly">{{ t("updates.exit") }}</button>
        </div>
      </div>

      <!-- 排序模式说明栏 -->
      <div v-if="sortMode && !loading && report && report.rootExists && mods.length" class="sort-wrap">
        <div class="sort-banner">
          <span class="glyph">⇅</span>
          <span>{{ t("sort.banner", { n: dragList.length }) }}</span>
          <span v-if="sortDirty" class="sort-state dirty">{{ t("sort.dirty") }}</span>
          <span v-else class="sort-state">{{ t("sort.clean") }}</span>
        </div>
        <p class="sort-hint">
          <span>{{ t("sort.enabledOnly") }}</span>
          <span v-if="excludedSortCount" class="sort-hint-count">
            {{ t("sort.hiddenCount", { n: excludedSortCount }) }}
          </span>
        </p>
      </div>

      <!-- 卡片网格 -->
      <ModGrid
        :view-mode="viewMode"
        :card-size="cardSize"
        :grid-class="sortMode ? 'sort-grid' : ''"
        @ready="onLocalGridReady"
      >
        <!-- 扫描中 -->
        <div v-if="loading" class="state-panel">
          <h2><span class="spinner"></span>{{ t("state.scanningTitle") }}</h2>
          <p>{{ t("state.scanningBody") }}</p>
        </div>

        <!-- 扫描失败 -->
        <div v-else-if="error" class="state-panel">
          <h2>{{ t("state.scanFailedTitle") }}</h2>
          <p>{{ error }}</p>
          <div class="actions">
            <button type="button" @click="chooseRoot">{{ t("state.chooseOther") }}</button>
            <button type="button" :disabled="!report" @click="refresh()">{{ t("state.retry") }}</button>
          </div>
        </div>

        <!-- 未选择根目录 -->
        <div v-else-if="!report" class="state-panel">
          <h2>{{ t("state.pickRootTitle") }}</h2>
          <p>{{ t("state.pickRootBody") }}</p>
          <button
            v-for="candidate in candidates"
            :key="candidate"
            type="button"
            class="candidate"
            @click="refresh(candidate)"
          >
            {{ t("state.useDetected", { path: candidate }) }}
          </button>
          <p v-if="!candidates.length" class="note">{{ t("state.noneDetected") }}</p>
          <div class="actions">
            <button type="button" :disabled="choosingRoot" @click="chooseRoot">
              {{ t("state.chooseManually") }}
            </button>
          </div>
        </div>

        <!-- 根目录不存在 -->
        <div v-else-if="!report.rootExists" class="state-panel">
          <h2>{{ t("state.rootMissingTitle") }}</h2>
          <p>{{ t("state.rootMissingBody", { path: report.root }) }}</p>
          <div class="actions">
            <button type="button" @click="chooseRoot">{{ t("state.chooseAgain") }}</button>
          </div>
        </div>

        <!-- 无模组 -->
        <div v-else-if="!mods.length" class="state-panel">
          <h2>{{ t("state.noModsTitle") }}</h2>
          <p>{{ t("state.noModsBody", { local: report.localDir, subscribed: report.subscribedDir }) }}</p>
          <ul class="warn-list">
            <li v-for="w in warnings" :key="w">{{ w }}</li>
          </ul>
          <div class="actions">
            <button type="button" @click="refresh()">{{ t("state.rescan") }}</button>
            <button type="button" @click="chooseRoot">{{ t("state.switchRoot") }}</button>
          </div>
        </div>

        <!-- 筛选后空态 -->
        <div v-else-if="!sorted.length" class="state-panel">
          <h2>{{ t("state.filteredTitle") }}</h2>
          <p>{{ t("state.filteredBody", { total: mods.length }) }}</p>
          <div class="actions">
            <button type="button" @click="clearFilters">
              {{ t("state.clearFilters") }}
            </button>
          </div>
        </div>

        <!-- 卡片 -->
        <template #cards>
          <!-- 待处理任务（待安装 / 待完成登记）：与在线页、收藏页共用同一份 pendingStore，
               数据与正式列表分离，只做紧凑横向列表；仍由用户手动点击推进，不自动安装、不轮询。 -->
          <section v-if="pendingRows.length && !sortMode" class="pending-section">
            <strong class="pending-section-title">
              {{ t("content.pendingTitle", { n: pendingRows.length }) }}
            </strong>
            <ul class="pending-list">
              <li
                v-for="row in pendingRows"
                :key="row.task.key"
                class="pending-item"
                :class="{ 'has-error': !!row.error }"
              >
                <div class="pending-row">
                  <button type="button" class="pending-hit" @click="openPendingDetail(row.task)">
                    <span class="pending-thumb">
                      <span class="pending-thumb-fallback" aria-hidden="true">{{ row.initial }}</span>
                      <img
                        v-if="row.task.thumbnailUrl"
                        :src="row.task.thumbnailUrl"
                        alt=""
                        loading="lazy"
                        @error="hidePendingThumb"
                      />
                    </span>
                    <span class="pending-main">
                      <span class="pending-head">
                        <span
                          class="pending-badge"
                          :class="row.task.phase === 'staged_install' ? 'staged' : 'status'"
                        >
                          {{ row.badge }}
                        </span>
                        <span class="pending-name" :title="row.title">{{ row.title }}</span>
                      </span>
                      <span class="pending-note">{{ row.note }}</span>
                    </span>
                  </button>
                  <button
                    type="button"
                    class="pending-action"
                    :disabled="row.busy"
                    @click="runPendingAction(row.task)"
                  >
                    {{ row.actionLabel }}
                  </button>
                </div>
                <p v-if="row.error" class="pending-error">{{ row.error }}</p>
              </li>
            </ul>
          </section>
          <ModCard
            v-for="(mod, index) in sortMode ? dragList : sorted"
            :key="mod.id"
            :mod="mod"
            :active="mod.id === selectedEntryId"
            :order="sortMode ? index + 1 : undefined"
            :has-update="updateIds.has(mod.id)"
            :conflict="conflicts.bySubscribedId.has(mod.id)"
            :sortable="sortMode"
            :selectable="updatesOnly"
            :selected="selectedForUpdate.has(mod.id)"
            :updating="updatingEntryId === mod.id"
            :gallery-count="galleryCountOf(mod.workshopId)"
            @select="selectMod"
            @toggled="handleCardToggled"
            @toggle-error="handleCardToggleError"
            @request-enable="requestEnableDataMod"
            @check="(payload) => toggleSelect(payload.id)"
            @update="handleUpdateMod"
            @context-menu="onCardContextMenu"
          />
        </template>
      </ModGrid>
    </template>

    <!-- 右：详情面板 -->
    <template #detail>
      <ModDetail
        v-if="detailMod"
        :mod="detailMod"
        :stats="stats"
        :stats-loading="statsLoading"
        :stats-error="statsError"
        :update-info="itemsById.get(detailMod.id) ?? null"
        :updating="updatingEntryId === detailMod.id"
        :conflict-hint="conflictHintOf(detailMod.id)"
        :staged-pending="detailStaged"
        :status-pending="detailStatusPending"
        :staged-busy="detailStagedBusy"
        :complete-busy="detailCompleteBusy"
        :pending-error="detailPendingError"
        @toggled="handleToggle"
        @removed="handleRemoved"
        @update="handleUpdateMod(detailMod)"
        @request-enable="requestEnableDataMod"
        @install-staged="detailStaged && installPendingTask(detailStaged)"
        @complete-registration="detailStatusPending && completePendingTask(detailStatusPending)"
        @cover-updated="handleCoverUpdated"
      />
      <div v-else class="detail-empty">
        {{ t("state.detailEmpty") }}<br />
        <span class="note">{{ t("state.detailEmptyNote") }}</span>
      </div>
    </template>
  </PageShell>

  <!-- ========== 本地相关浮层（fixed 定位，不参与三栏布局） ========== -->

  <!-- 首次启动向导 -->
  <FirstRunWizard
    v-if="showWizard"
    @done="scan.handleWizardDone"
    @close="closeWizard"
  />

  <!-- 预设管理器 -->
  <PresetManager
    v-if="showPresets"
    :mods="mods"
    :applied-id="lastAppliedPresetId"
    @close="closePresets"
    @applied="handlePresetApplied"
  />

  <!-- 第三方 ZIP 导入弹窗（实验性） -->
  <ImportDialog
    v-model="importDialogOpen"
    :zip-path="importZipPath"
    @installed="onImported"
  />

  <!-- 批量启用/禁用确认 -->
  <ConfirmDialog
    v-if="batchAsk !== null"
    :title="batchAsk ? t('batch.confirmTitleEnable') : t('batch.confirmTitleDisable')"
    :message="batchConfirmMessage"
    :confirm-label="batchAsk ? t('batch.confirmEnable') : t('batch.confirmDisable')"
    :danger="!batchAsk"
    :busy="batchBusy"
    :error="batchError"
    @confirm="runBatchToggleGuarded"
    @cancel="cancelBatchGuarded"
  />

  <!-- 数据模组互斥确认 -->
  <ConfirmDialog
    v-if="dataModConflict"
    :title="t('dataMod.conflictTitle')"
    :message="
      t('dataMod.conflictMessage', {
        old: dataModConflict.oldMod.displayName,
        new: dataModConflict.newMod.displayName,
      })
    "
    :confirm-label="t('dataMod.conflictConfirm')"
    :danger="false"
    :busy="dataModBusy"
    :error="dataModError"
    @confirm="confirmDataModSwitch"
    @cancel="cancelDataModSwitch"
  />

  <!-- 放弃未保存排序确认 -->
  <ConfirmDialog
    v-if="showDiscardConfirm"
    :title="t('sort.discardTitle')"
    :message="t('sort.discardMessage')"
    :confirm-label="t('sort.discardConfirm')"
    @confirm="discardSortChanges"
    @cancel="cancelDiscardSort"
  />

  <!-- 卡片右键：备注名弹窗（作用于快照 Mod，与详情面板弹窗互不影响） -->
  <RenameDialog
    v-if="renameTarget"
    :original="renameTarget.displayName"
    :initial="customNameOf(renameTarget.workshopId)"
    :busy="renameBusy"
    :error="renameError ? translateBackendMessage(renameError) : null"
    @save="applyMenuRename"
    @cancel="closeMenuRename"
  />

  <!-- 卡片右键：卸载二次确认（危险操作，确认后才删目录） -->
  <ConfirmDialog
    v-if="deleteTarget"
    :title="t('detail.confirmTitle')"
    :message="deleteConfirmMessage"
    :detail="deleteTarget.path"
    :confirm-label="t('detail.deleteConfirmLabel')"
    :busy="deleting"
    :error="deleteError ? translateBackendMessage(deleteError) : null"
    @confirm="confirmMenuDelete"
    @cancel="cancelMenuDelete"
  />

  <!-- 轻量提示 -->
  <div v-if="toast" class="app-toast" :class="toast.kind">{{ toast.text }}</div>

  <!-- 卡片右键上下文菜单（fixed 浮层；关闭逻辑由共享组件统一处理） -->
  <ContextMenu
    v-if="menuOpen"
    :x="menuX"
    :y="menuY"
    :items="localMenuItems"
    @select="onMenuSelect"
    @close="cardMenu.close"
  />

  <!-- 版本更新通知面板（右下角常驻，内含双语更新日志 + 安装版的应用内更新） -->
  <UpdateNoticePanel
    v-if="updatePanelVisible && updateNoticeView"
    :version="updateNoticeView.version"
    :current-version="updateNoticeView.currentVersion"
    :release-url="updateNoticeView.releaseUrl"
    :notes="updateNoticeView.notes"
    :release-name="updateNoticeView.releaseName"
    :app-update="appUpdateView"
    :app-update-ready="canStartAppUpdate || canInstallPending"
    @update-now="openUpdatePage"
    @later="dismissUpdateNotice"
    @open-release="openReleasePage"
    @open-lanzou="openLanzouPage"
    @app-update="startAutoUpdate(updateConclusion?.version)"
    @app-install="installPendingUpdate"
    @app-reveal="revealPendingPackage"
    @app-cancel="cancelAutoUpdate"
  />
</template>

<style scoped>
/* 待处理任务区（待安装 / 待完成登记）：卡片网格里的整行紧凑横向列表 */
.pending-section {
  /* 网格里的整行：不参与列排版，自身按纵向列表排布 */
  grid-column: 1 / -1;
  min-width: 0;
  margin-bottom: 10px;
}
.pending-section-title {
  display: block;
  margin: 0 0 6px;
  color: var(--accent-bright);
  font-size: calc(12px * var(--global-scale));
  letter-spacing: calc(0.4px * var(--ui-tracking));
}
.pending-list {
  margin: 0;
  padding: 0;
  list-style: none;
  display: flex;
  flex-direction: column;
  gap: 6px;
}
/* 单条任务：轻量底 + 圆角，行高紧凑；错误独立成行 */
.pending-item {
  border: 1px solid var(--panel-border);
  border-radius: 6px;
  background: linear-gradient(180deg, var(--bg-grad-top), var(--bg-hover));
}
.pending-row {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 6px 8px;
  min-width: 0;
}
/* 左侧封面 + 中间文字整体可点（打开详情），右侧按钮保持独立 */
.pending-hit {
  flex: 1 1 auto;
  min-width: 0;
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 0;
  border: 0;
  background: none;
  color: inherit;
  text-align: left;
  cursor: pointer;
}
.pending-thumb {
  flex: 0 0 auto;
  position: relative;
  width: 52px;
  height: 52px;
  border-radius: 4px;
  overflow: hidden;
  border: 1px solid var(--panel-border);
  background: var(--panel-hi);
}
.pending-thumb img {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  object-fit: cover;
  display: block;
}
.pending-thumb-fallback {
  position: absolute;
  inset: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  color: var(--muted);
  font-size: calc(18px * var(--global-scale));
  letter-spacing: calc(0.5px * var(--ui-tracking));
}
.pending-main {
  flex: 1 1 auto;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 3px;
}
.pending-head {
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
}
/* 状态徽标：药丸小标，融入卡片层级，不用大面积红底 */
.pending-badge {
  flex: 0 0 auto;
  display: inline-flex;
  align-items: center;
  padding: 0 6px;
  font-size: calc(11px * var(--global-scale));
  line-height: 1.6;
  border-radius: 999px;
  border: 1px solid rgba(var(--accent-rgb), 0.75);
  background: var(--panel-hi);
  color: var(--gold-bright);
  white-space: nowrap;
}
.pending-badge.status {
  border-color: rgba(var(--danger-rgb), 0.6);
  color: var(--danger-text);
}
.pending-name {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--text);
  font-size: calc(13px * var(--global-scale));
}
.pending-note {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--muted);
  font-size: calc(11.5px * var(--global-scale));
}
/* 操作按钮：始终靠右，不被长名称挤压 */
.pending-action {
  flex: 0 0 auto;
  padding: 3px 10px;
  font-size: calc(11.5px * var(--global-scale));
  line-height: 1.5;
  border-radius: 4px;
  border: 1px solid rgba(var(--accent-rgb), 0.75);
  background: linear-gradient(180deg, var(--bg-grad-top), var(--bg-hover));
  color: var(--gold-bright);
  cursor: pointer;
  white-space: nowrap;
}
.pending-action:hover:not(:disabled) {
  border-color: var(--gold-bright);
  color: var(--gold-text);
}
.pending-action:disabled {
  opacity: 0.6;
  cursor: progress;
}
/* 失败原因：只在对应条目下方显示一行 */
.pending-error {
  margin: 0;
  padding: 0 8px 6px 68px;
  color: var(--danger-text);
  font-size: calc(11.5px * var(--global-scale));
  line-height: 1.45;
  word-break: break-word;
}

/* 批量操作按钮（覆盖全局 .batch-actions 的视觉变体） */
.batch-actions .batch-btn {
  padding: 4px 9px;
  font-size: calc(11px * var(--global-scale));
  line-height: 1.45;
  white-space: nowrap;
  flex: 0 1 auto;
  min-width: 0;
}
.batch-actions .batch-btn.preset-entry {
  color: var(--gold-text);
  border-color: var(--gold-dim);
  background: linear-gradient(180deg, var(--bg-grad-top), var(--bg-hover));
  letter-spacing: calc(1px * var(--ui-tracking));
}
.batch-actions .batch-btn.batch-enable {
  color: var(--ok-text-strong);
  border-color: rgba(var(--ok-rgb), 0.5);
  background: linear-gradient(180deg, var(--ok-surface-top), var(--ok-surface-bottom));
  letter-spacing: calc(1px * var(--ui-tracking));
}
.batch-actions .batch-btn.batch-enable:hover:not(:disabled) {
  color: var(--ok-text-strong);
  border-color: rgba(var(--ok-rgb), 0.85);
  background: linear-gradient(180deg, var(--ok-surface-top), var(--ok-surface-bottom));
}
.batch-actions .batch-btn.batch-disable {
  color: var(--danger-text);
  border-color: rgba(var(--danger-rgb), 0.5);
  background: linear-gradient(180deg, var(--danger-surface-top), var(--danger-surface-bottom));
  letter-spacing: calc(1px * var(--ui-tracking));
}
.batch-actions .batch-btn.batch-disable:hover:not(:disabled) {
  color: var(--danger-text-strong);
  border-color: rgba(var(--danger-rgb), 0.85);
  background: linear-gradient(180deg, var(--danger-surface-top), var(--danger-surface-bottom));
}
.batch-actions .batch-btn.sort-toggle.active {
  color: var(--text-on-accent);
  background: linear-gradient(180deg, var(--gold-bright), var(--gold));
  border-color: var(--gold-dim);
}

/* v0.7：检测完成后有更新的跳转提示条 */
.update-banner {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-bottom: 10px;
  padding: 8px 12px;
  border-radius: 6px;
  border: 1px solid rgba(var(--danger-rgb), 0.5);
  background: linear-gradient(180deg, var(--danger-surface-top), var(--danger-surface-bottom));
}
.update-banner-btn {
  flex: 1;
  text-align: left;
  background: none;
  border: none;
  color: var(--danger-text-strong);
  font-size: calc(12px * var(--global-scale));
  font-weight: 600;
  cursor: pointer;
  padding: 0;
}
.update-banner-btn:hover {
  text-decoration: underline;
}
.update-banner-x {
  background: none;
  border: none;
  color: var(--muted);
  cursor: pointer;
  font-size: 14px;
  padding: 0 4px;
}

/* v0.7：可更新视图批量操作栏 */
.batch-update-bar {
  display: flex;
  align-items: center;
  gap: 12px;
  margin-bottom: 10px;
  padding: 8px 12px;
  border-radius: 6px;
  border: 1px solid var(--gold-dim);
  background: rgba(var(--accent-rgb), 0.08);
  flex-wrap: wrap;
}
.update-check-area {
  display: flex;
  align-items: center;
  gap: 10px;
  flex: 0 0 auto;
}
.update-check-btn {
  color: var(--gold-text);
  border-color: var(--gold-dim);
  background: linear-gradient(180deg, var(--bg-grad-top), var(--bg-hover));
  white-space: nowrap;
}
.update-check-progress {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-width: 150px;
}
.update-check-progress span {
  font-size: calc(11px * var(--global-scale));
  color: var(--muted);
}
.batch-update-select-all {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: calc(12px * var(--global-scale));
  color: var(--parch);
  cursor: pointer;
}
.batch-update-select-all input {
  accent-color: var(--gold-bright);
}
.batch-update-count {
  font-size: calc(11.5px * var(--global-scale));
  color: var(--muted);
}
.batch-update-btn {
  padding: 4px 12px;
  font-size: calc(11.5px * var(--global-scale));
  border-radius: 4px;
  color: var(--danger-text-strong);
  border-color: rgba(var(--danger-rgb), 0.5);
  background: linear-gradient(180deg, var(--danger-surface-top), var(--danger-surface-bottom));
  cursor: pointer;
  white-space: nowrap;
}
.batch-update-btn:disabled {
  opacity: 0.6;
  cursor: progress;
}
.batch-update-current {
  font-size: calc(11px * var(--global-scale));
  color: var(--gold-text);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  max-width: 200px;
}
.batch-update-progress {
  flex-basis: 100%;
  height: 4px;
  border-radius: 2px;
  background: rgba(var(--shadow-rgb), 0.3);
  overflow: hidden;
}
.batch-update-progress-fill {
  height: 100%;
  background: linear-gradient(90deg, var(--gold), var(--gold-bright));
  transition: width 0.3s ease;
}

/* 第三方 ZIP 导入按钮（实验性，信息蓝变体） */
.batch-actions .batch-btn.import-entry {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  color: var(--info-text);
  border-color: rgba(var(--info-rgb), 0.4);
  background: linear-gradient(180deg, var(--bg-grad-top), var(--bg-hover));
  letter-spacing: calc(1px * var(--ui-tracking));
}
.batch-actions .batch-btn.import-entry:hover:not(:disabled) {
  border-color: rgba(var(--info-rgb), 0.8);
  background: rgba(var(--info-rgb), 0.1);
}
.import-experimental {
  font-size: calc(10px * var(--global-scale));
  opacity: 0.8;
  border: 1px solid currentColor;
  border-radius: 3px;
  padding: 0 4px;
  line-height: 1.4;
}

/* Tauri 拖拽覆盖层：fixed 盖满窗口 */
.drag-overlay {
  position: fixed;
  inset: 0;
  background: rgba(var(--accent-rgb), 0.15);
  border: 2px dashed var(--accent-gold);
  border-radius: 12px;
  display: flex;
  align-items: center;
  justify-content: center;
  z-index: 9999;
  pointer-events: none;
}
.drag-overlay p {
  font-size: 18px;
  color: var(--accent-gold);
  font-weight: 600;
}
</style>
