<script setup lang="ts">
import { computed, nextTick, onActivated, onDeactivated, onMounted, onUnmounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";

import OnlineModCard from "./OnlineModCard.vue";
import PageShell from "./layout/PageShell.vue";
import ModGrid from "./common/ModGrid.vue";
import ConfirmDialog from "./ConfirmDialog.vue";
import RenameDialog from "./RenameDialog.vue";
import ContextMenu from "./common/ContextMenu.vue";
import type { ContextMenuItem } from "./common/contextMenuTypes";
import OnlineSidebar from "./online/OnlineSidebar.vue";
import OnlineDetailPanel from "./online/OnlineDetailPanel.vue";
import { onIndexProgress } from "../online/service";
import { pendingRevision } from "../online/pendingStore";
import { openModWebsite, indexGalleryCounts } from "../online/service";
import { activeTaskOfMod, enqueueDownload, onTaskSettled, type DownloadTask } from "../online/downloadQueue";
import { fetchImages, onImagesReady, onImagesFailed, syncCoverToInstall, assetUrl, onGalleryImagesReady, onGalleryImagesFailed, type FailedImage } from "../online/images";import {
  hasTranslatableText,
  isDescriptionLoaded,
  currentTargetLanguageName,
  ensureTranslation,
  hydrateTranslations,
  isQueued,
  isShowingOriginal,
  isTranslating,
  translationLangEpoch,
  translationErrorKind,
  translationOf,
  toggleOriginal,
} from "../online/translation";
import { tagLabel, type OnlineMod } from "../online/types";
import type { InstalledIndexEntry } from "../types";
import { messageOf } from "../online/errors";
import { plainText } from "../composables/online/useOnlineDetail";
import { readDetailCache, usableDetailCache } from "../online/cache";
import { normalizeBackendError } from "../format";
import {
  ensureSession,
  localSearchEnabled,
  manualRefreshNonce,
  requestOpenSettings,
  sessionEpoch,
  sessionPhase,
  setStatusMessageKey,
} from "../sessionState";
import { customNameOf, ensureUserData, isFavorite, setCustomName, setFavorite } from "../userData";
import { rememberOnlineMeta } from "../favoriteMeta";
import { useToast } from "../composables/useToast";
import { useContextMenu } from "../composables/useContextMenu";
import { useOnlineThumbs } from "../composables/online/useOnlineThumbs";
import { useGalleryImageSources } from "../composables/online/useGalleryImageSources";
import { useOnlineSelection } from "../composables/online/useOnlineSelection";
import { useInstalledIndex } from "../composables/online/useInstalledIndex";
import { PAGE_SIZE, useOnlineList } from "../composables/online/useOnlineList";
import { useOnlineDetail } from "../composables/online/useOnlineDetail";
import { useOnlineFavorite } from "../composables/online/useOnlineFavorite";
import { useFavorites } from "../favorites/useFavorites";
import { useOnlineInstall } from "../composables/online/useOnlineInstall";
import { buildOnlineMenuItems, resolveMenuDescription } from "../composables/online/useOnlineModMenu";
import { useOnlineSession } from "../composables/online/useOnlineSession";
import { useIndexSync } from "../composables/online/useIndexSync";
import { useLocalSearch } from "../composables/online/useLocalSearch";
import { ONLINE_SIZE_SORT, sortOnlineModsBySize } from "../composables/online/sortOnlineMods";
import { hydrateOnlineModSizes } from "../composables/online/onlineSizeSortSetting";
import { getSettings, openExternalUrl, refreshLocalCover, revealModFolder } from "../api";
import { buildCoverPlan, localCoverPaths, detailCoverCandidates, detailTopCoverUrl, normalizeGalleryImages } from "../online/modSource";

/**
 * 在线页入口：只做**组件协调 + 状态连接 + 生命周期**。
 *
 * 业务分层（依赖单向向下，无循环引用）：
 *   封面缓存 / 本机安装索引 / 当前选中项
 *     → 列表数据（缓存优先 + 翻页）→ 详情（含译文投影）→ 收藏 / 安装
 *       → 登录态 → 本地索引 → 本地搜索
 * 官方接口、数据结构、下载流程、缓存策略全部保持原样，只换了存放位置。
 */

/**
 * 视图偏好由 App.vue 顶层持有（全局唯一真源），本组件只用不写：
 * 在本地页调过的滑块 / 视图，切到在线页后依然生效；
 * 网格 / 列表切换放在侧栏顶部，不在本页面里重复渲染。
 */
const viewMode = defineModel<"grid" | "list">("viewMode", { default: "grid" });

withDefaults(defineProps<{ cardSize?: number }>(), { cardSize: 200 });

// ---------- 筛选状态由顶栏（App.vue）持有，这里通过 v-model 双向绑定 ----------
const query = defineModel<string>("query", { required: true });
const sort = defineModel<string>("sort", { required: true });
const order = defineModel<"DESC" | "ASC">("order", { required: true });

const { t } = useI18n();

const { toast, showToast } = useToast({ errorMs: 3200 });

// ---------------- 组合各业务层 ----------------

const thumbs = useOnlineThumbs();
/** Gallery 图集图片本地缓存解析层（在线 / 本地 / 收藏共用同一机制） */
const gallerySources = useGalleryImageSources();
const selection = useOnlineSelection();
const installed = useInstalledIndex();

/** 网格的真实滚动容器（列表归零 / 翻页判定 / KeepAlive 还原都要用） */
const scrollEl = ref<HTMLElement | null>(null);

const list = useOnlineList({
  selection,
  query,
  sort,
  order,
  scrollEl,
  hydrateList,
  syncImages: thumbs.syncImages,
  // 401：交给登录层统一处理（清会话 + 尝试静默重登）
  onUnauthorized: (error, message) => sessionCtl.reportUnauthorized(error, message),
  // 网络被搓断（代理节点抖动 / TLS 被中断）：弹一条轻提示，别让用户只看到转圈
  onNetworkInterrupted: () => showToast(t("online.networkInterrupted"), "error"),
  // 本地搜索与官方列表互斥：切官方分类 / 来源 / 收藏时清空本地搜索框
  clearLocalSearch: () => localSearch.clearLocalSearch(),
});

const favorites = useFavorites();
const detail = useOnlineDetail({
  selection,
  showToast,
  onDetailRefreshed: handleDetailRefreshed,
  onDetailResolved: syncDetailCover,
});
const favorite = useOnlineFavorite({ selection, showToast });
const install = useOnlineInstall({
  selection,
  detail,
  installed,
  patchMod: list.patchMod,
  showToast,
});

const sessionCtl = useOnlineSession({
  reloadAfterLogout: () => list.reload(false),
  onLoginStart: () => {
    install.clearMessages();
  },
});

const indexSync = useIndexSync({ afterIndexChange: () => rerunLocalSearch() });
const localSearch = useLocalSearch({
  indexStatus: indexSync.indexStatus,
  refreshIndexStatus: indexSync.refreshIndexStatus,
  resetScrollToTop: list.resetScrollToTop,
});

/** 索引内容变化（进度事件 / 补建完成 / 暂停继续）后，正在看的本地结果要重算 */
function rerunLocalSearch(): void {
  if (localSearch.localMode.value && localSearch.localTerm.value) {
    void localSearch.runLocalSearch(localSearch.localTerm.value);
  }
}

// ---------------- 模板用的扁平引用 ----------------

const {
  items,
  totalCount,
  loading,
  loadingMore,
  error,
  moreError,
  hasMore,
  onlySubscribed,
  noCacheOffline,
  localEarliest,
  restoreServerRecent,
  createDateCoverage,
  activeTag,
  sentinel,
  reload,
  loadMore,
  pickTag,
  pickSubscribed,
  rememberScroll,
  restoreScrollTop,
} = list;

const {
  detail: detailRaw,
  detailLoading,
  detailError,
  detailUncached,
  infoRefreshing,
  detailTags,
  headerTitle,
  titleSub,
  sizeText,
  diskText,
  ratingText,
  versionText,
  createdText,
  updatedText,
  descText,
  canTranslate,
  waitingDetail,
  noDescriptionText,
  /** 详情面板已加载的描述（右键菜单复用它，避免两处判断不一致） */
  descriptionText: selectedDetailText,
  selectedTranslated,
  showingOriginalText,
  translateBusy,
  translateQueued,
  translateLabel,
  translateProvider,
  onTranslateClick,
} = detail;

const {
  progress,
  installing,
  paused,
  installError,
  installNote,
  stagedTask,
  statusPendingTask,
  stagedBusy,
  completeBusy,
  pendingActionError,
  installStaged,
  completeRegistration,
  needForce,
  forceOverwrite,
  actionMessage,
  openingWeb,
  confirmDeleteOpen,
  deleteBusy,
  deleteError,
  localEntry,
  primaryAction,
  subscribeLabel,
  subscribeBusy,
  downloadAndInstall,
  stopInstall,
  askDeleteLocal,
  confirmDeleteLocal,
  cancelDeleteLocal,
  openWebpage,
  revealingFolder,
  openLocalFolder,
  // 队列状态（进度 / 排队 / 安装中只认当前选中模组）
  queued,
  queuePos,
  cancelRequested,
} = install;

const {
  favorited,
  canFavorite,
  favBusy,
  favError,
  renameBusy,
  renameError,
  renameOpen,
  customName,
  toggleFavorite,
  openRename,
  closeRename,
  applyRename,
} = favorite;

// ---------------- 卡片右键上下文菜单（目标快照，不改选中态） ----------------
const cardMenu = useContextMenu<OnlineMod>();
const menuOpen = cardMenu.open;
const menuX = cardMenu.x;
const menuY = cardMenu.y;

/** 页面层托管的备注弹窗（作用于快照；详情面板原弹窗保留不动） */
const renameTarget = ref<OnlineMod | null>(null);
const renameTargetBusy = ref(false);
const renameTargetError = ref<string | null>(null);

/** 目录 / 官网瞬时忙碌标记（按 modId） */
const revealingId = ref<number | null>(null);
const webOpeningId = ref<number | null>(null);

function onCardContextMenu(mod: OnlineMod, event: MouseEvent | KeyboardEvent): void {
  clearMenuCachedDetail();
  cardMenu.openAt(event, mod);
  // 详情缓存里有这个模组的描述 → 补进菜单可用性判断（异步，回来后菜单会自己刷新）
  void primeMenuDetailDescription(mod);
}

/** 从列表原始字段提取描述（与详情面板同一组键），无可用描述时返回空串 */
function modDescriptionText(mod: OnlineMod): string {
  const raw = mod.raw ?? {};
  const value = raw.description ?? raw.modDescription;
  return typeof value === "string" ? plainText(value) : "";
}

/**
 * 右键菜单专属的「详情缓存描述」：按 modId 校验，打开菜单时异步补一次。
 * 只读本地详情缓存（`online_cache_detail`），不发网络请求、不触发翻译。
 */
const menuCachedDetail = ref<{ modId: number; text: string } | null>(null);

function clearMenuCachedDetail(): void {
  menuCachedDetail.value = null;
}

async function primeMenuDetailDescription(mod: OnlineMod): Promise<void> {
  const id = mod.modId;
  if (id <= 0) return;
  try {
    const hit = await readDetailCache(id);
    // 菜单可能已经关掉 / 换成别的模组：只接受仍然指向同一个 modId 的结果
    if (cardMenu.target.value?.modId !== id) return;
    if (!usableDetailCache(hit)) return;
    const raw = hit.value.description ?? hit.value.modDescription;
    if (typeof raw !== "string") return;
    menuCachedDetail.value = { modId: id, text: plainText(raw) };
  } catch {
    /* 缓存读不到不影响菜单：仍会退回到列表描述 / 详情面板描述 */
  }
}

/** 右键点击这个模组时，翻译到底能不能用（与详情面板同一判据、同一份文本来源） */
function menuDescriptionText(mod: OnlineMod): string {
  return resolveMenuDescription({
    targetId: mod.modId,
    listText: modDescriptionText(mod),
    cached: menuCachedDetail.value,
    selectedId: selection.selectedId.value,
    selectedText: selectedDetailText.value ?? null,
  });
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
      return t("translate.failGeneric", { msg: messageOf(error) });
  }
}

/**
 * 在线卡片「已安装」标签统一读本机安装索引（磁盘事实）。
 * 在线列表与收藏视图复用同一判断，不从页面 / 分类 / 服务端 userInstalled 推断。
 */
function installedEntryOf(modId: number): InstalledIndexEntry | null {
  return installed.localIndex.value[modId] ?? null;
}

const onlineMenuItems = computed<ContextMenuItem[]>(() => {
  const mod = cardMenu.target.value;
  if (!mod) return [];
  const id = mod.modId;
  const entry = installed.localIndex.value[id] ?? null;
  const task = activeTaskOfMod(id);
  const busy = task !== null && (task.status === "installing" || task.status === "downloading");
  const queued = task?.status === "queued";
  const fav = id > 0 && isFavorite(id);
  const offline = sessionPhase.value !== "online";
  const cached = id > 0 && translationOf(id) !== null;
  const showing = id > 0 && isShowingOriginal(id);
  const translating = id > 0 && isTranslating(id);
  const translatingQueued = id > 0 && isQueued(id);
  const desc = menuDescriptionText(mod);
  // 标题与描述各自独立：标题存在就能翻译，描述为空 / 过短不参与这个判断
  const canText = id > 0 && hasTranslatableText(mod.title, desc);

  return buildOnlineMenuItems(
    id,
    {
      entry,
      taskStatus: busy ? (task?.status === "installing" ? "installing" : "downloading") : queued ? "queued" : null,
      favorited: fav,
      offline,
      cachedTranslation: cached,
      showingOriginal: showing,
      translating,
      queued: translatingQueued,
      canText,
    },
    {
      installLocal: t("online.installLocal"),
      reinstallLocal: t("online.reinstallLocal"),
      installing: t("online.installing"),
      downloading: t("online.downloading"),
      enqueued: t("downloader.enqueued"),
      favorite: t("favorites.favorite"),
      favorited: t("favorites.favorited"),
      rename: t("favorites.rename"),
      translateBusy: t("translate.busy"),
      translateQueued: t("translate.queued"),
      translateTrigger: t("translate.trigger", { lang: currentTargetLanguageName() }),
      translateShowTranslated: t("translate.showTranslated", { lang: currentTargetLanguageName() }),
      translateShowOriginal: t("translate.showOriginal"),
      // 只有描述**确实没取到**时才说「等待加载」；已取到但没有可翻译内容要说「没有内容」
      waitingHint: isDescriptionLoaded(desc) ? t("translate.noContent") : t("translate.waitingContent"),
      openFolder: t("detail.openFolder"),
      browseSite: t("detail.browseSite"),
      offlineHint: t("online.offlineBlocked"),
    },
  );
});

async function onMenuSelect(itemId: string): Promise<void> {
  const mod = cardMenu.target.value;
  if (!mod) return;
  const id = mod.modId;

  switch (itemId) {
    case "install": {
      cardMenu.close();
      if (sessionPhase.value !== "online") {
        showToast(
          sessionPhase.value === "checking"
            ? t("statusbar.accountChecking")
            : t("online.offlineBlocked"),
          "error",
        );
        return;
      }
      const entry = installed.localIndex.value[id] ?? null;
      const result = enqueueDownload({
        modId: id,
        title: mod.title,
        kind: entry ? "reinstall" : "install",
        tagIds: mod.tagIds,
        tagNames: mod.tagNames,
        creator: mod.creator,
        description: null,
        thumbnail: mod.thumbnail,
        wasSubscribed: mod.userInstalled === true,
        force: false,
      });
      if (!result.accepted) {
        showToast(t("downloader.alreadyQueued"), "error");
        return;
      }
      showToast(t("downloader.addedToast", { title: mod.title }));
      return;
    }
    case "favorite": {
      if (id <= 0) return;
      cardMenu.close();
      await ensureUserData();
      try {
        const next = await setFavorite(id, !isFavorite(id));
        if (next) rememberOnlineMeta(mod);
        showToast(next ? t("favorites.addedToast") : t("favorites.removedToast"));
      } catch (e) {
        showToast(normalizeBackendError(e), "error");
      }
      return;
    }
    case "rename": {
      if (id <= 0) return;
      cardMenu.close();
      renameTargetError.value = null;
      renameTarget.value = mod;
      return;
    }
    case "translate": {
      if (id <= 0) return;
      cardMenu.close();
      // 已有译文：只切原文 / 译文，不发请求
      if (translationOf(id)) {
        toggleOriginal(id);
        return;
      }
      if (isTranslating(id) || isQueued(id)) return;
      const desc = menuDescriptionText(mod);
      if (!hasTranslatableText(mod.title, desc)) {
        showToast(
          isDescriptionLoaded(desc) ? t("translate.noContent") : t("translate.notReady"),
          "error",
        );
        return;
      }
      try {
        const tr = await ensureTranslation({ modId: id, title: mod.title ?? "" }, desc);
        showToast(
          tr.truncated
            ? t("translate.truncated", { chars: tr.charCount })
            : tr.cached
              ? t("translate.fromCacheToast")
              : t("translate.okToast"),
        );
      } catch (e) {
        showToast(translationErrorMessage(e), "error");
      }
      return;
    }
    case "folder": {
      cardMenu.close();
      await revealMenuFolder(mod);
      return;
    }
    case "website": {
      cardMenu.close();
      await openMenuWebpage(mod);
      return;
    }
  }
}

async function revealMenuFolder(mod: OnlineMod): Promise<void> {
  const entry = installed.localIndex.value[mod.modId];
  if (!entry || revealingId.value !== null) return;
  revealingId.value = mod.modId;
  try {
    const settings = await getSettings();
    const root = (settings.modRoot ?? "").trim();
    if (!root) {
      showToast(t("detail.errReveal"), "error");
      return;
    }
    const sep = root.includes("\\") ? "\\" : "/";
    const base = root.endsWith(sep) ? root : root + sep;
    await revealModFolder(`${base}${entry.kind}${sep}${entry.folderName}`);
  } catch (e) {
    showToast(`${t("detail.errReveal")}: ${normalizeBackendError(e)}`, "error");
  } finally {
    revealingId.value = null;
  }
}

async function openMenuWebpage(mod: OnlineMod): Promise<void> {
  if (mod.modId <= 0 || webOpeningId.value !== null) return;
  webOpeningId.value = mod.modId;
  try {
    const result = await openModWebsite(mod.modId);
    const toastKey = result.mode === "browser" ? "online.openedBrowser" : "online.openedInApp";
    showToast(t(toastKey, { url: result.url }));
  } catch (e) {
    showToast(t("online.openFailed", { msg: normalizeBackendError(e) }), "error");
  } finally {
    webOpeningId.value = null;
  }
}

async function applyMenuRename(name: string): Promise<void> {
  const mod = renameTarget.value;
  if (!mod || renameTargetBusy.value) return;
  renameTargetBusy.value = true;
  renameTargetError.value = null;
  try {
    await setCustomName(mod.modId, name);
    renameTarget.value = null;
    showToast(t("favorites.savedToast"));
  } catch (e) {
    renameTargetError.value = normalizeBackendError(e);
  } finally {
    renameTargetBusy.value = false;
  }
}

function closeMenuRename(): void {
  renameTarget.value = null;
}


const {
  session,
  loggedIn,
  sessionError,
  waitingLogin,
  loginFlowState,
  probing,
  probeResult,
  netClearing,
  netError,
  netMessage,
  tags,
  tagsError,
  silentAuth,
  silentAuthNote,
  refreshSession,
  runProbe,
  startLogin,
  stopWaiting,
  closeLoginWindow,
  loadTags,
  dispose: disposeSession,
} = sessionCtl;

/**
 * 帝国时代官网账号中心（v3.3）：微软 / Xbox 账号在这里登录，也是 Steam 版用户
 * 绑定 Steam 账号的唯一入口。域名已加入 Rust `open_external` 白名单。
 */
const ACCOUNT_CENTER_URL = "https://auth.ageofempires.com/";

async function openAccountCenter(): Promise<void> {
  try {
    await openExternalUrl(ACCOUNT_CENTER_URL);
  } catch (e) {
    showToast(normalizeBackendError(e), "error");
  }
}

const {
  indexStatus,
  indexSyncBusy,
  createDateBackfillVerified,
  indexReady,
  indexBuilding,
  refreshIndexStatus,
  triggerIndexSync,
  applyProgress,
  resetSyncGuard,
  stopIndexPoll,
} = indexSync;

const {
  localQuery,
  localTerm,
  localItems,
  localSearching,
  localTotal,
  localIndexed,
  localMode,
  runLocalSearch,
} = localSearch;

const selected = selection.selected;

/** 最早发布本地结果的覆盖提示：只展示真实覆盖，不把部分数据说成完整 */
const earliestCoverageText = computed(() => {
  const indexed = indexStatus.value?.indexed ?? 0;
  const covered = createDateCoverage.value;
  if (!indexed) return "";
  return t("online.earliestCoverage", { n: covered, total: indexed });
});

const earliestIncomplete = computed(
  () => createDateCoverage.value < (indexStatus.value?.indexed ?? 0) || !createDateBackfillVerified.value,
);

/** 本机安装索引的读取错误（详情面板「本地状态」行下方显示） */
const localIndexError = installed.localIndexError;

/** 手动登录已成功并保留窗口：身份态不变，只提供关闭入口 */
const loginSucceeded = computed(() => waitingLogin.value && loginFlowState.value === "success");
/** 登录阶段文案（与 Controller 的 flowState 同源，不另起状态系统） */
const loginStageText = computed(() => {
  switch (loginFlowState.value) {
    case "openingWindow":
      return t("statusbar.loginOpening");
    case "waitingBrowser":
      return t("statusbar.loginWaitingShort");
    case "checking":
      return t("statusbar.loginVerifying");
    case "success":
      return t("statusbar.loginSuccess");
    default:
      return "";
  }
});

// ---------------- 派生视图 ----------------

/**
 * 发布时间排序（最新 / 最早）的卡片状态补全。
 *
 * 纯索引条目只有列表骨架，服务端字段 `userInstalled` / `updateAvailable` 一律是默认值，
 * 直接渲染会让状态区整片空白。这里只用**本机安装索引**（磁盘事实）补「已安装 / 已订阅」，
 * 不猜测未下载的订阅态，也不伪造 `updateAvailable`（离线没有版本对比的可靠依据）。
 */
function withLocalState(mods: OnlineMod[]): OnlineMod[] {
  if (!mods.length) return mods;
  let changed = false;
  const next = mods.map((mod) => {
    const installedHere = installedEntryOf(mod.modId) !== null;
    if (mod.userInstalled === installedHere) return mod;
    changed = true;
    return { ...mod, userInstalled: installedHere };
  });
  return changed ? next : mods;
}

/**
 * 网格实际渲染的列表。
 * 本地搜索态 → 本地索引结果；发布时间（最新 / 最早）→ 本地索引列表（已在 useOnlineList 里分流）；
 * 收藏 → 按 modId 过滤已加载条目（绝不重新请求）；否则官方列表。
 * 单一出口：模板里所有「有没有内容」的判断都读它，避免两套搜索互相串台。
 */
const visibleItems = computed<OnlineMod[]>(() => {
  // createDate 的两个方向都只读 online_index：这里的数据源只能是索引列表，
  // 不能再掺入 online_cache / 服务器页，否则又会出现三来源混拼的乱序。
  let base: OnlineMod[];
  if (localMode.value) base = localItems.value;
  else if (localEarliest.value) base = withLocalState(list.visibleOfficialItems.value);
  else base = list.visibleOfficialItems.value;

  if (sort.value !== ONLINE_SIZE_SORT) return base;
  const sizedBase = localMode.value
    ? base
    : hydrateOnlineModSizes(base, list.cachedSizeByModId.value).items;
  return sortOnlineModsBySize(sizedBase, order.value);
});

/** 批量索引回填的图集数量（modId → 有效图集数）；未命中 / 无元数据缺省按 0，不猜成多图 */
const galleryCountByModId = ref<Map<number, number>>(new Map());

function galleryCountOf(modId: number): number {
  return galleryCountByModId.value.get(modId) ?? 0;
}

async function hydrateGalleryCounts(items: OnlineMod[]): Promise<void> {
  const ids = [...new Set(items.map((m) => m.modId).filter((id) => id > 0))];
  const missing = ids.filter((id) => !galleryCountByModId.value.has(id));
  if (!missing.length) return;
  try {
    const counts = await indexGalleryCounts(missing);
    const next = new Map(galleryCountByModId.value);
    for (const id of missing) {
      const rawCount = Number(counts[id]);
      next.set(id, Number.isFinite(rawCount) && rawCount >= 0 ? rawCount : 0);
    }
    galleryCountByModId.value = next;
  } catch {
    // 索引暂未覆盖：不显标志，不打断列表加载
  }
}

watch(
  visibleItems,
  (items) => {
    void hydrateGalleryCounts(items);
  },
  { immediate: true },
);

const heading = computed(() => {
  if (localMode.value) return t("online.localSearchHeading", { q: localTerm.value });
  if (onlySubscribed.value) return t("online.headingSubscribed");
  return query.value.trim() ? t("online.headingSearch") : t("online.headingAll");
});

const activeTagName = computed(() => {
  if (list.effectiveTag.value === null) return t("sidebar.allContent");
  const hit = tags.value.find((item) => item.modTypeId === list.effectiveTag.value);
  return hit ? tagLabel(hit) : t("online.tagFallback", { id: list.effectiveTag.value });
});

/** 详情面板：翻译按钮的可用态 / 提示（组合自 useOnlineDetail 的投影） */
const translateDisabled = computed(
  () => translateBusy.value || translateQueued.value || (!selectedTranslated.value && !canTranslate.value),
);
const translateActive = computed(() => selectedTranslated.value && !showingOriginalText.value);
const translateNote = computed(() => {
  if (selectedTranslated.value) return null;
  // 只有详情仍在请求 / 缓存未命中才是「等待加载」
  if (waitingDetail.value) return t("translate.waitingContent");
  // 描述已取到但官方没给内容：不是加载问题
  if (noDescriptionText.value) return t("translate.noContent");
  return null;
});

/** 详情面板：封面（按来源分流后的首候选：本地来源只给本机文件） */
const selectedThumb = computed(() => thumbFor(selected.value));

/** 详情面板：全部封面候选（既有缓存/官网 URL 在前，Detail 备用字段在后，去重保序） */
const selectedCoverCandidates = computed<string[]>(() => {
  const mod = selected.value;
  if (!mod) return [];
  const merged = [...candidatesFor(mod), ...detailCoverCandidates(detailRaw.value, mod.modId)];
  return [...new Set(merged)];
});

/** 详情面板：图集全量图片（归一化层按 API 数量分流：单图用 Cover，多图只留 API 图集） */
const selectedGalleryImages = computed<string[]>(() => {
  const mod = selected.value;
  if (!mod) return [];
  return normalizeGalleryImages(detailRaw.value, mod.modId, selectedThumb.value);
});

/** 图集图片 url → 解析地址（本地 asset 优先，未命中保留远程）；供 Gallery 按 url 反查 */
const selectedGallerySourceMap = computed<Record<string, string | null>>(() =>
  gallerySources.sourceMap(),
);

/** 已完成本地缓存查询的 url（未查完先不绑远程，避免已缓存图片仍先打 CDN） */
const selectedGalleryChecked = computed<string[]>(() => gallerySources.checkedUrls());

const selectedCoverMode = computed<"online" | "local">(() => {
  const mod = selected.value;
  if (!mod) return "online";
  return mod.origin === "local" && installedEntryOf(mod.modId) ? "local" : "online";
});

/**
 * 封面来源分流（收藏视图里本地副本与在线条目并存，必须逐项按来源决定）：
 * - `origin === "local"`：候选只有「应用图片缓存 → 模组目录里的封面文件」，永不回落官网 URL；
 * - 其余（在线）：沿用原逻辑「应用图片缓存 → 官网缩略图」。
 * 模组根目录在挂载时读一次设置，读不到就退化为「缓存 → 官网」（不猜路径）。
 */
const modRoot = ref("");

async function ensureModRoot(): Promise<void> {
  if (modRoot.value) return;
  try {
    const settings = await getSettings();
    modRoot.value = (settings.modRoot ?? "").trim();
  } catch {
    modRoot.value = "";
  }
}

function coverPlanOf(mod: OnlineMod | null) {
  if (!mod) return { urls: [] as string[], allowRemote: false };
  const entry = installed.localIndex.value[mod.modId] ?? null;
  // 只有「收藏标记为本地来源」且安装目录仍在时才按本地分流；
  // 普通搜索列表（未标记）与刚卸载后的条目继续沿用在线封面，避免扩大影响面。
  const useLocal = mod.origin === "local" && !!entry;
  // 当前选中模组已有详情回包时，把详情封面备用候选接进封面链：首选索引封面 404 后依次回退。
  const detailFallbacks =
    mod.modId === selected.value?.modId ? detailCoverCandidates(detailRaw.value, mod.modId) : [];
  return buildCoverPlan({
    origin: useLocal ? "local" : "online",
    localPaths: useLocal && entry ? localCoverPaths(modRoot.value, entry.kind, entry.folderName) : [],
    cachedUrl: thumbs.localThumbs[mod.modId] ?? null,
    // 本地缓存查询完成前，绝不把官网 URL 交给 <img>：否则已缓存封面会先发起网络加载。
    remoteUrl: thumbs.isChecked(mod.modId) ? mod.thumbnail : null,
    remoteUrls: detailFallbacks,
    toAssetUrl: assetUrl,
  });
}

/** 卡片 / 详情首候选 */
function thumbFor(mod: OnlineMod | null): string | null {
  return coverPlanOf(mod).urls[0] ?? null;
}

/** 卡片候选列表（本地来源不含官网 URL，失败只落到占位） */
function candidatesFor(mod: OnlineMod): string[] {
  return coverPlanOf(mod).urls;
}

/** 当前手动「重新加载封面」的 Mod（用于把后台下载失败回执对应到本次重试） */
const retryCoverModId = ref<number | null>(null);
/** 后台封面下载失败回执计数：递增通知详情面板结束下载中阶段，避免转圈卡死 */
const coverFailTick = ref(0);

/**
 * 详情封面重试：移除本地缓存映射以回退官网缩略图 URL，再走现有后台下载链路强制重下。
 * force=true 仅用于手动刷新：Rust 先删除既有（可能损坏的）本地 jpg 再下载；
 * 普通批量缩略图下载不传 force，缓存命中即跳过。不新建下载系统。
 */
function refreshSelectedCover(): void {
  const mod = selected.value;
  if (!mod) return;
  const entry = installedEntryOf(mod.modId);
  // 本地来源（收藏里标记过的本机副本）：只走本地封面恢复（写回模组目录），绝不排队官网缩略图下载
  if (entry && mod.origin === "local") {
    void refreshLocalCover(mod.modId, entry.kind, entry.folderName)
      .then((outcome) => {
        const path = outcome.installPath ?? null;
        if (path) thumbs.localThumbs[mod.modId] = assetUrl(path);
        showToast(t("detail.coverUpdated"), "ok");
      })
      .catch((e) => showToast(`${t("detail.coverFetchFailed")}: ${normalizeBackendError(e)}`, "error"));
    return;
  }
  retryCoverModId.value = mod.modId;
  delete thumbs.localThumbs[mod.modId];
  if (mod.thumbnail) {
    // 诊断日志（非用户可见）：记录本次重试实际使用的官网 URL 与排队情况
    console.debug("[封面重试] modId", mod.modId, "fallback/请求 URL", mod.thumbnail);
    void fetchImages([{ modId: mod.modId, url: mod.thumbnail, force: true }]).catch((e) => {
      console.warn("[封面重试] 排队失败", mod.modId, e);
      retryCoverModId.value = null;
    });
  } else {
    retryCoverModId.value = null;
  }
  // 已安装到本地的模组：把有效封面同步到模组目录 thumbnail.jpg（缓存复用复制 / 缺失下载写两处）
  if (entry) {
    void syncCoverToInstall(mod.modId, entry.kind, entry.folderName, mod.thumbnail)
      .then((outcome) =>
        console.debug("[封面同步] modId", mod.modId, "status", outcome.status, "install", outcome.installPath),
      )
      .catch((e) => showToast(normalizeBackendError(e), "error"));
  }
}

/** 后台封面下载失败回执：仅把本次手动重试对应的失败提示为「下载失败」 */
function handleImagesFailed(images: FailedImage[]): void {
  thumbs.markFailed(images);
  for (const item of images) {
    if (retryCoverModId.value === item.modId) {
      retryCoverModId.value = null;
      coverFailTick.value += 1;
      showToast(t("detail.coverDownloadFailed"), "error");
    }
  }
}

// ---------------- 交互 ----------------

/** 列表一变就把已缓存的译文接回来（**只读缓存，零网络**） */
function hydrateList(list: OnlineMod[]): void {
  hydrateTranslations(
    list
      .filter((mod) => mod.modId > 0)
      .map((mod) => ({ modId: mod.modId, title: mod.title ?? "", description: "" })),
  );
}

/** ModGrid 就绪：拿回真实滚动容器（IntersectionObserver / keepFilling 继续读这个 ref） */
function onGridReady(payload: { scrollEl: HTMLElement | null }) {
  scrollEl.value = payload.scrollEl;
}

/** 选中卡片 → 加载详情（缓存优先 + 单飞 + 冷却都在 useOnlineDetail 里） */
function selectMod(mod: OnlineMod): void {
  const same = selected.value?.modId === mod.modId;
  // 重复点同一张卡：什么都不做（不重复请求，也不清空已看到的内容）
  if (same && (detailRaw.value !== null || detailLoading.value || detail.isPending(mod.modId))) return;
  selection.select(mod);
  if (!same) {
    detail.resetForSwitch();
    install.resetForSwitch();
    favorite.resetForSwitch();
  }
  void detail.loadDetail(mod);
}

/**
 * 详情（索引 / 缓存 / 网络任一来源）成功解析后：从可信详情提取顶层封面候选，
 * 登记为封面缓存复用的可信来源，同步回在线列表与收藏；封面缺失或 URL 无效时
 * 不覆盖已有有效封面。缓存 URL 失配时走既有封面下载流程，下载落地后由 images-ready 回填。
 */
function syncDetailCover(modId: number, value: Record<string, unknown>): void {
  const top = detailTopCoverUrl(value, modId);
  const fallback = detailCoverCandidates(value, modId)[0] ?? null;
  const detailUrl = top ?? fallback;
  thumbs.setDetailCover(modId, detailUrl);
  if (detailUrl) {
    list.patchMod(modId, { thumbnail: detailUrl });
  }
  if (isFavorite(modId)) {
    favorites.applyDetail(modId, value);
  }
  const updated = items.value.find((m) => m.modId === modId) ?? selected.value;
  if (!updated) return;
  thumbs.forgetRequested(modId);
  void thumbs.syncImages([updated]);
}

/** 手动刷新详情成功回调：与普通详情加载走同一套封面同步链路 */
function handleDetailRefreshed(modId: number, value: Record<string, unknown>): void {
  syncDetailCover(modId, value);
}

/** 详情面板「刷新 Mod 信息」：强制重取当前选中模组的官方详情（不动封面与列表） */
function onRefreshInfo(): void {
  void detail.refreshDetail();
}

/** 收藏视图的空态 / 搜索清空等：切回官方列表的通用动作 */
function clearLocalQuery(): void {
  localSearch.localQuery.value = "";
}

/** 顶栏“刷新”按钮只能走组件内部逻辑：仅暴露这一个方法 */
async function manualRefresh(): Promise<void> {
  await refreshSession();
  // 用户点了刷新：明确意图，走手工通道（仍受单飞 + 2s 闸门保护）
  await reload(true);
}
defineExpose({ refresh: manualRefresh, loading });

// ---------------- 滚动：无限加载 + KeepAlive 位置还原 ----------------

let unlisten: (() => void) | null = null;
let unlistenImages: (() => void) | null = null;
let unlistenImagesFailed: (() => void) | null = null;
let unlistenGalleryImages: (() => void) | null = null;
let unlistenGalleryImagesFailed: (() => void) | null = null;
let unlistenIndex: (() => void) | null = null;
let observer: IntersectionObserver | null = null;
let scrollHandler: (() => void) | null = null;
/** 滚动停止检测：滚动过程中不请求，停稳 200ms 后才判断是否到底 */
let scrollIdleTimer: number | null = null;
/** 滚动停下多久才判定「真的到底了」 */
const SCROLL_IDLE_MS = 200;
/** 被 KeepAlive 切走时是否还有没还原的滚动位置 */
let restorePending = false;

function detachObserver(): void {
  if (scrollIdleTimer !== null) {
    window.clearTimeout(scrollIdleTimer);
    scrollIdleTimer = null;
  }
  if (observer) {
    observer.disconnect();
    observer = null;
  }
  if (scrollHandler && scrollEl.value) {
    scrollEl.value.removeEventListener("scroll", scrollHandler);
  }
  scrollHandler = null;
}

function attachObserver(): void {
  detachObserver();
  const el = scrollEl.value;
  const marker = sentinel.value;
  if (!el || !marker) return;
  observer = new IntersectionObserver(
    (entries) => {
      if (entries.some((entry) => entry.isIntersecting)) void loadMore();
    },
    { root: el, rootMargin: "600px 0px", threshold: 0 },
  );
  observer.observe(marker);
  scrollHandler = () => {
    rememberScroll();
    // 连续滚轮期间不发请求：等停稳后再判断，避免一次长滚动触发多次 loadMore
    if (scrollIdleTimer !== null) window.clearTimeout(scrollIdleTimer);
    scrollIdleTimer = window.setTimeout(() => {
      scrollIdleTimer = null;
      const node = scrollEl.value;
      if (!node) return;
      if (node.scrollHeight - node.scrollTop - node.clientHeight < 600) void loadMore();
    }, SCROLL_IDLE_MS);
  };
  el.addEventListener("scroll", scrollHandler, { passive: true });
}

watch([scrollEl, sentinel], attachObserver, { flush: "post" });

/**
 * 先把 scrollTop 还原、再挂观察器：顺序反过来会让哨兵先被判相交，误触发一次 loadMore，
 * 新批量一追加页面就会跳。
 */
function restoreScroll(): void {
  if (!scrollEl.value || !restorePending) {
    attachObserver();
    return;
  }
  restorePending = false;
  restoreScrollTop();
  attachObserver();
}

// ---------------- 登录态 / 启动 ----------------

/** 首次挂载只跑一次；被 KeepAlive 缓存后不会再触发 */
let booted = false;

/**
 * 登录态确认有效的统一刷新入口。
 * boot 与 watch(sessionEpoch) 都走它，用 epoch 去重，保证同一个信号只刷一次。
 */
let handledEpoch = 0;
async function handleSessionEpoch(): Promise<void> {
  const current = sessionEpoch.value;
  if (current === handledEpoch) return;
  handledEpoch = current;
  if (sessionPhase.value !== "online") return;
  await loadTags();
  // v1.0：登录成功 → 自动补建索引（之前未登录时索引只能是空的）。
  // v1.2：每次新登录都重置闸门 —— 上一轮可能就是因为 Cookie 失效（401）中止的。
  resetSyncGuard();
  void triggerIndexSync();
  // 自动触发：缓存命中时不会再打网络
  await reload(false);
}

watch(sessionEpoch, () => {
  void handleSessionEpoch();
});

// 底栏「立即重新校验」成功后推一次手工刷新信号（这属于用户明确意图）
watch(manualRefreshNonce, (value) => {
  if (!value) return;
  void reload(true);
});

// 排序 / 升降序：立即重新查询（顶栏下拉已直接写入 model）
watch([sort, order], () => {
  void reload();
});

/**
 * 官方搜索：App.vue 只在「回车 / 点搜索」时才写 query（输入过程中不写），
 * 所以这里直接重载，无需防抖。官方搜索一旦生效就清空本地搜索框（两套搜索互斥）。
 */
watch(query, () => {
  if (query.value.trim()) localSearch.clearLocalSearch();
  void reload();
});

/** 目标语言一变（设置页切换 / 跟随界面语言联动）→ 重新预热，卡片立刻换成新语言 */
watch(translationLangEpoch, () => {
  hydrateList(visibleItems.value);
  // 本地索引的标题占位是按旧语言灌进来的（切语言时已清空）：重新检索一次，别退化成英文
  if (localMode.value && localTerm.value) void localSearch.runLocalSearch(localTerm.value);
});

/** 选中模组 / 图集 URL 变化 → 批量解析本地缓存：命中回填 asset，未命中保留远程并后台补缓存 */
watch(
  () => [selected.value?.modId ?? null, selectedGalleryImages.value] as const,
  ([modId, images]) => {
    if (modId == null) return;
    const mod = selected.value;
    // 单图场景的封面 asset 随封面解析层提供；多图场景 Cover 不进 Gallery。
    void gallerySources.sync(modId, images, {
      asset: mod ? (thumbs.localThumbs[mod.modId] ?? null) : null,
    });
  },
);

/**
 * 队列任务落地（成功 / 失败 / 取消）：同步在线列表的本机状态 + 刷新本地索引 + 轻提示。
 * 下载本身在 `online/downloadQueue.ts` 里执行，本组件只负责展示层的后续刷新。
 */
async function handleTaskSettled(task: DownloadTask): Promise<void> {
  // 暂存任务（staged）只完成下载解压，磁盘上还没有安装结果：
  // 不能据此清掉 updateAvailable，否则「有更新」会凭空消失。
  if (task.status === "done" && !task.staged) {
    // 本地模组：服务器订阅状态不参与判断
    list.patchMod(task.modId, { userInstalled: false, updateAvailable: false });
  }
  // 这里只刷新「磁盘事实」和「待处理清单」，**绝不触发任何安装或登记**：
  // 暂存任务必须由用户点击「安装」，遗留登记必须由用户点击「完成登记」。
  await installed.refreshLocalIndex();
  if (task.message) {
    showToast(t(task.message.key, task.message.params ?? {}), task.status === "failed" ? "error" : "ok");
  }
}

async function boot(): Promise<void> {
  if (booted) return;
  booted = true;
  // 下载任务由 App 层的队列单例执行；这里只订阅「任务落地」事件刷列表 / 本地索引 + 轻提示
  unlisten = onTaskSettled(handleTaskSettled);
  // v0.5：收藏 / 备注只读一次磁盘（失败不阻塞在线页）
  void ensureUserData().catch(() => undefined);

  // v1.0：先读索引状态（中文搜索的空态 / 提示依赖它）
  void refreshIndexStatus();

  // v1.2：索引进度事件（每入库一批推一次）：实时刷进度行，并在本地搜索态下重算命中
  unlistenIndex = await onIndexProgress(applyProgress);

  // ① 先渲染缓存（内部就是一次 invoke，命中就立刻出卡片，绝不转圈；缓存命中不联网）
  await reload(false);

  // ①b 订阅「封面已落地」事件：后台下完一批就把本地 asset URL 补进映射；
  // 本次手动重试成功落地后清掉重试标记。
  unlistenImages = await onImagesReady((images) => {
    thumbs.applyImages(images);
    // 封面后台落地后，单图 Gallery 回填同一份封面 asset；按 modId 过滤，
    // 别的模组的封面落地绝不改写当前选中详情的单图条目
    for (const item of images) {
      gallerySources.applyCoverReady(item.modId, assetUrl(item.path));
      if (retryCoverModId.value === item.modId) retryCoverModId.value = null;
    }
  });
  unlistenImagesFailed = await onImagesFailed(handleImagesFailed);

  // Gallery 图集图片后台落地 / 失败回执：回填本地 asset URL，失败释放去重标记允许重试
  unlistenGalleryImages = await onGalleryImagesReady((hits) => gallerySources.applyReady(hits));
  unlistenGalleryImagesFailed = await onGalleryImagesFailed((failed) => gallerySources.markFailed(failed));

  // ② 静默校验登录态：App.vue 启动时已发起，这里复用同一个 Promise（并发去重）
  const online = await ensureSession();
  if (online) {
    await handleSessionEpoch();
    return;
  }

  // ④ 未登录也必须加载公开列表：/Find 与 /Tags 是公开接口，登录态只限制下载 /
  //    订阅 / 收藏等受保护操作。先展示本地缓存，没有缓存再由列表层请求 /Find。
  await loadTags();
  setStatusMessageKey("statusbar.offlineHint");
  await reload(false);
}

/**
 * 待处理任务被手动处理成功（队列面板或详情面板任一侧）后，重新读一次磁盘事实：
 * 让「已安装」状态、主按钮文案与待处理徽标保持同步。
 */
watch(pendingRevision, () => {
  void installed.refreshLocalIndex();
});

onMounted(() => {
  // 启动 / 切回在线页：只读磁盘事实与待处理清单（不自动安装、不自动登记）
  void installed.refreshLocalIndex();
  void ensureModRoot();
  void boot();
});

/** 被 KeepAlive 再次显示：只恢复滚动位置与观察器，不发任何网络请求 */
onActivated(() => {
  // 本地页可能删过模组、队列里可能刚暂存了任务，重新读一次（只读目录名与清单，不发网络请求）
  void installed.refreshLocalIndex();
  void nextTick(restoreScroll);
});

/** 切走时先记位置再销毁观察器（deactivated 在移出文档之后触发，不能在这里读 scrollTop） */
onDeactivated(() => {
  rememberScroll();
  restorePending = true;
  detachObserver();
});

onUnmounted(() => {
  detachObserver();
  disposeSession();
  stopIndexPoll();
  if (unlisten) unlisten();
  if (unlistenImages) unlistenImages();
  if (unlistenImagesFailed) unlistenImagesFailed();
  if (unlistenGalleryImages) unlistenGalleryImages();
  if (unlistenGalleryImagesFailed) unlistenGalleryImagesFailed();
  if (unlistenIndex) unlistenIndex();
});
</script>

<template>
  <!-- 三栏骨架与本地页完全一致：统一走 <PageShell>（同一个组件、同一套列宽与滚动规则） -->
  <PageShell>
    <!-- 左侧：分类筛选（复用本地 .side-group / .side-item） -->
    <template #sidebar>
      <OnlineSidebar
        v-model:view-mode="viewMode"
        :only-subscribed="onlySubscribed"
        :active-tag="activeTag"
        :tags="tags"
        :tags-error="tagsError"
        :session="session"
        :net-clearing="netClearing"
        :net-error="netError"
        :net-message="netMessage"
        @pick-subscribed="pickSubscribed"
        @pick-tag="pickTag"
        @refresh-session="refreshSession"
      />
    </template>

    <!-- 中间：与本地一致的 .content + .grid-scroll + .card-grid（由 ModGrid 提供） -->
    <template #content>
      <div class="content-head">
        <h2>{{ heading }}</h2>
        <span class="hint">
          <template v-if="localMode">
            {{ t("online.localSearchFound", { n: localTotal }) }}
            <template v-if="localIndexed > 0">
              · {{ t("online.localSearchIndexed", { n: localIndexed }) }}
            </template>
            <template v-if="localSearching">{{ t("online.loadingSuffix") }}</template>
          </template>
          <template v-else>
            <!-- 只有「最早发布」需要说明数据来自本地索引并给出切回入口；
                 最新发布（DESC）同样是本地索引，但顺序与总数和普通列表一致，走下面的常规提示。 -->
            <template v-if="localEarliest && order === 'ASC'">
              {{ t("online.earliestLocal") }} · {{ earliestCoverageText }}
              <template v-if="earliestIncomplete"> · {{ t("online.earliestPartial") }}</template>
              <button type="button" class="lt-link" @click="restoreServerRecent">
                {{ t("online.earliestBackToRecent") }}
              </button>
            </template>
            <template v-else>
              {{ activeTagName }} ·
              {{ items.length
              }}<template v-if="totalCount !== null">{{ t("online.totalSuffix", { n: totalCount }) }}</template>
              <template v-if="loading">{{ t("online.loadingSuffix") }}</template>
              <template v-if="sort === ONLINE_SIZE_SORT"> · {{ t("online.sizeSortPartial") }}</template>
            </template>
          </template>
        </span>
      </div>

      <!-- v1.1：本地搜索框（与顶栏官方搜索彻底解耦：只查本地索引，输入过程零网络）
           v1.2：设置 → 通用里可关闭此入口（默认关闭） -->
      <div v-if="localSearchEnabled" class="local-search">
        <span class="glyph">⌕</span>
        <input
          v-model="localQuery"
          type="search"
          :placeholder="t('online.localSearchPlaceholder')"
          spellcheck="false"
        />
        <span v-if="localSearching" class="spinner"></span>
        <button
          v-if="localQuery"
          class="clear"
          type="button"
          :title="t('search.clear')"
          :aria-label="t('search.clear')"
          @click="clearLocalQuery"
        >
          ✕
        </button>
      </div>

      <!-- v2.0：索引进度 / 失败重试已统一收进底部状态栏（StatusBar.vue）。
           在线页不再保留常驻的手动更新按钮，避免与底栏形成两个任务入口。 -->

      <!-- 搜索 / 排序 / 刷新已统一到 App.vue 的顶栏，这里只保留标题条与列表 -->
      <!-- 列表：与本地页共用 ModGrid（滚动容器 + 网格骨架 + 视图模式 + 卡片大小）
           内部只留状态面板与页脚，卡片本体进 #cards 插槽 -->
      <ModGrid :view-mode="viewMode" :card-size="cardSize" @ready="onGridReady">
        <!-- v0.6：已删除全屏「正在检查登录状态」蒙层。有缓存就直接出列表；
             既没缓存又没登录才显示登录面板，校验进行中只在面板里加一行 🟡 提示。 -->
        <!-- v1.1：本地搜索态下不管登录/官方列表，直接走下面的本地分支 -->
        <!-- v0.6.1：登录面板只用于「已订阅」这种确实需要账号的空态。
             公开列表即使未登录，也必须优先显示 loading / error / offline / empty，
             不能被登录面板挡住；否则一次 /Find 超时就会被误判成“必须登录才能浏览”。 -->
        <div
          v-if="
            !localMode &&
            onlySubscribed &&
            !items.length &&
            !loggedIn &&
            !loading &&
            !error &&
            sessionPhase !== 'checking'
          "
          class="state-panel"
        >
          <h2>{{ t("online.sessionConnectTitle") }}</h2>
          <p>{{ t("online.sessionConnectBody") }}</p>
          <p v-if="loginStageText" class="online-silent">
            <span v-if="!loginSucceeded" class="spinner"></span>{{ loginStageText }}
          </p>
          <p v-else-if="silentAuth" class="online-silent">
            <span class="spinner"></span>{{ silentAuthNote }}
          </p>
          <p v-else-if="silentAuthNote" class="online-silent note">{{ silentAuthNote }}</p>
          <p v-if="loginSucceeded" class="online-silent note">{{ t("statusbar.loginSuccessHint") }}</p>
          <!-- v3.3：登录途径只剩微软 / Xbox 一条（Steam 与 PSN 入口已移除）。 -->
          <div class="login-target-single">
            <span class="lt-label">{{ t("online.loginMicrosoftLabel") }}</span>
            <span class="lt-hint">{{ t("online.loginMicrosoftHint") }}</span>
          </div>
          <p class="login-bind-note">
            {{ t("online.loginSteamBindNote") }}
            <button type="button" class="lt-link" @click="openAccountCenter">{{ t("online.loginAccountCenter") }}</button>
          </p>
          <div class="login-actions">
            <button v-if="loginSucceeded" type="button" class="primary" @click="closeLoginWindow">
              {{ t("statusbar.loginCloseWindow") }}
            </button>
            <template v-else>
              <button type="button" :disabled="waitingLogin" @click="startLogin()">
                {{ waitingLogin ? t("online.waitingLogin") : t("online.openLogin") }}
              </button>
              <button v-if="waitingLogin" type="button" @click="stopWaiting">{{ t("online.cancel") }}</button>
            </template>
            <button type="button" :disabled="probing || waitingLogin" @click="runProbe">
              {{ probing ? t("online.probing") : t("online.probe") }}
            </button>
            <button type="button" @click="refreshSession">{{ t("online.recheck") }}</button>
          </div>
          <p v-if="sessionError" class="online-error">{{ sessionError }}</p>
          <pre v-if="probeResult" class="online-note-box">{{ probeResult }}</pre>
        </div>

        <template v-else>
          <!-- 本地搜索空态：与官方接口完全无关，只说本地索引的情况。 -->
          <div v-if="localMode && !visibleItems.length && !localSearching" class="state-panel">
            <h2>{{ t("online.localSearchEmptyTitle") }}</h2>
            <!-- 边爬边搜：索引还没建完时不能说「没有结果」，要说清后台还在继续 -->
            <p v-if="indexBuilding" class="note">{{ t("online.localSearchPartial") }}</p>
            <p v-else-if="indexStatus && !indexStatus.indexingEnabled" class="note">
              {{ t("online.localSearchDisabledHint") }}
            </p>
            <p v-else>{{ t("online.localSearchEmptyBody") }}</p>
            <p v-if="!loggedIn" class="note">{{ t("online.localSearchNeedLogin") }}</p>
            <p v-else-if="indexSyncBusy" class="note">{{ t("online.localSearchBuildingShort") }}</p>
            <p v-else-if="!indexReady" class="note">{{ t("online.localSearchNotReady") }}</p>
            <p v-else-if="indexBuilding" class="note">
              {{ t("online.localSearchBuilding", { n: indexStatus?.indexed ?? 0, total: indexStatus?.totalCount ?? 0 }) }}
            </p>
            <!-- v2.0：正常状态不再提供「立即建立索引」——自动任务与失败重试统一在底部状态栏 -->
            <div class="login-actions">
              <button v-if="!loggedIn" type="button" @click="startLogin()">
                {{ t("online.openLogin") }}
              </button>
              <button
                v-else-if="indexStatus && !indexStatus.indexingEnabled"
                type="button"
                @click="requestOpenSettings()"
              >
                {{ t("online.indexStatusGoSettings") }}
              </button>
              <button v-else type="button" @click="runLocalSearch(localTerm)">
                {{ t("online.reload") }}
              </button>
            </div>
          </div>

          <div v-else-if="noCacheOffline && !localMode" class="state-panel">
            <h2>{{ onlySubscribed ? t("online.headingSubscribed") : t("online.offlineNoCacheTitle") }}</h2>
            <p>{{ t("online.offlineNoCacheBody") }}</p>
            <div class="login-actions">
              <button type="button" @click="reload(true)">{{ t("online.retry") }}</button>
            </div>
          </div>

          <div v-else-if="error && !localMode" class="state-panel">
            <h2>{{ t("online.requestFailedTitle") }}</h2>
            <p>{{ error }}</p>
            <div class="login-actions">
              <button type="button" @click="reload(true)">{{ t("online.retry") }}</button>
              <button type="button" @click="startLogin()">{{ t("online.signInAgain") }}</button>
            </div>
          </div>

          <div v-else-if="!visibleItems.length && (localMode ? localSearching : loading)" class="state-panel">
            <h2><span class="spinner"></span>{{ t("online.listLoadingTitle") }}</h2>
            <p class="note">{{ t("online.listLoadingBody", { n: PAGE_SIZE }) }}</p>
          </div>

          <div v-else-if="localEarliest && !visibleItems.length && !loading" class="state-panel">
            <h2>{{ t("online.earliestEmptyTitle") }}</h2>
            <p>{{ t("online.earliestEmptyBody") }}</p>
            <p v-if="earliestIncomplete" class="note">{{ t("online.earliestNeedBackfill") }}</p>
            <p v-if="earliestIncomplete" class="note">{{ t("online.earliestSyncHint") }}</p>
          </div>

          <div v-else-if="!visibleItems.length" class="state-panel">
            <h2>{{ t("online.listEmptyTitle") }}</h2>
            <p>{{ t("online.listEmptyBody") }}</p>
            <div class="login-actions">
              <button type="button" @click="reload(true)">{{ t("online.reload") }}</button>
            </div>
          </div>

          <div v-else-if="sessionPhase === 'checking' && !localMode" class="offline-strip">
            🟡 {{ loginStageText || t("statusbar.accountChecking") }}
          </div>
          <!-- 离线 + 有缓存：列表照常展示，只在上方加一条不可下载的提示（本地搜索视图不插这条） -->
          <div v-else-if="!loggedIn && !localMode" class="offline-strip">
            ⚪ {{ t("online.offlineCacheNotice") }}
          </div>
        </template>

        <!-- 卡片本体：本地与在线共用同一套网格骨架（.card-grid + --card-size + list-mode）
             单一数据源：visibleItems（本地搜索 / 发布时间索引流 / 官方列表） -->
        <template #cards>
          <OnlineModCard
            v-for="mod in visibleItems"
            :key="mod.modId"
            :mod="mod"
            :thumb="thumbFor(mod)"
            :candidates="candidatesFor(mod)"
            :active="selected?.modId === mod.modId"
            :installed="installedEntryOf(mod.modId) !== null"
            :gallery-count="galleryCountOf(mod.modId)"
            @select="selectMod"
            @context-menu="onCardContextMenu"
          />
        </template>

        <!-- 页脚：本地搜索不挂哨兵，官方列表挂哨兵继续翻页 -->
        <template #foot>
          <template v-if="visibleItems.length">
            <!-- 本地搜索：哨兵不挂（v-if 移除后 watch([scrollEl, sentinel]) 自动解绑），一次给完 60 条不翻页 -->
            <div v-if="localMode" class="scroll-foot">
              {{ t("online.localSearchFooter", { n: visibleItems.length }) }}
            </div>
            <div v-else ref="sentinel" class="scroll-foot">
              <template v-if="moreError">
                <span class="err">{{ moreError }}</span>
                <button type="button" @click="loadMore()">{{ t("online.retry") }}</button>
              </template>
              <template v-else-if="loadingMore">
                <span class="spinner"></span>{{ t("online.loadingMore") }}
              </template>
              <template v-else-if="hasMore">{{ t("online.scrollMore") }}</template>
              <template v-else>{{ t("online.endOfList", { n: visibleItems.length }) }}</template>
            </div>
          </template>
        </template>
      </ModGrid>
    </template>

    <!-- 右侧：与本地相同的详情栏宽度与滚动规则 -->
    <template #detail>
      <OnlineDetailPanel
        :mod="selected"
        :thumb="selectedThumb"
        :candidates="selectedCoverCandidates"
        :images="selectedGalleryImages"
        :source-map="selectedGallerySourceMap"
        :checked-urls="selectedGalleryChecked"
        :cover-fail-tick="coverFailTick"
        :cover-mode="selectedCoverMode"
        :title="headerTitle"
        :subtitle="titleSub"
        :tags="detailTags"
        :translate-label="translateLabel"
        :translate-provider="translateProvider"
        :translate-note="translateNote"
        :translate-disabled="translateDisabled"
        :translate-active="translateActive"
        :favorited="favorited"
        :can-favorite="canFavorite"
        :fav-busy="favBusy"
        :fav-error="favError"
        :rename-busy="renameBusy"
        :rating-text="ratingText"
        :size-text="sizeText"
        :disk-text="diskText"
        :version-text="versionText"
        :created-text="createdText"
        :updated-text="updatedText"
        :local-entry="localEntry"
        :staged-pending="stagedTask"
        :status-pending="statusPendingTask"
        :staged-busy="stagedBusy"
        :complete-busy="completeBusy"
        :pending-action-error="pendingActionError"
        :local-index-error="localIndexError"
        :queued="queued"
        :queue-pos="queuePos"
        :cancel-requested="cancelRequested"
        :primary-action="primaryAction"
        :subscribe-label="subscribeLabel"
        :subscribe-busy="subscribeBusy"
        :installing="installing"
        :paused="paused"
        :progress="progress"
        :action-message="actionMessage"
        :install-error="installError"
        :install-note="installNote"
        :opening-web="openingWeb"
        :revealing-folder="revealingFolder"
        :desc-text="descText"
        :detail-loading="detailLoading"
        :detail-error="detailError"
        :detail-uncached="detailUncached"
        :info-refreshing="infoRefreshing"
        v-model:need-force="needForce"
        v-model:force-overwrite="forceOverwrite"
        @refresh-cover="refreshSelectedCover"
        @refresh-info="onRefreshInfo"
        @translate="onTranslateClick"
        @toggle-favorite="toggleFavorite"
        @rename="openRename"
        @install="downloadAndInstall"
        @install-staged="installStaged"
        @complete-registration="completeRegistration"
        @leave-queue="stopInstall"
        @uninstall="askDeleteLocal"
        @stop-install="stopInstall"
        @open-webpage="openWebpage"
        @reveal-folder="openLocalFolder"
      />
    </template>

    <!-- 浮层：Toast / 备注名弹窗 / 删除确认，全部 position: fixed，不参与三栏排版 -->
    <template #overlay>
    <!-- 右下角轻提示：局部状态变更的即时反馈，不触发列表重载 -->
    <div v-if="toast" class="online-toast" :class="toast.kind">{{ toast.text }}</div>

    <!-- v0.5：备注名弹窗 -->
    <RenameDialog
      v-if="renameOpen && selected"
      :original="selected.title"
      :initial="customName"
      :busy="renameBusy"
      :error="renameError"
      @save="applyRename"
      @cancel="closeRename"
    />

    <!-- 删除本地文件前的二次确认 -->
    <ConfirmDialog
      v-if="confirmDeleteOpen"
      :title="t('online.uninstallTitle')"
      :message="t('online.uninstallMessage')"
      :detail="localEntry ? localEntry.kind + '/' + localEntry.folderName : null"
      :confirm-label="t('confirm.defaultConfirm')"
      :busy="deleteBusy"
      :error="deleteError"
      @confirm="confirmDeleteLocal"
      @cancel="cancelDeleteLocal"
    />

    <!-- 卡片右键：备注名弹窗（作用于快照 Mod，与详情面板弹窗互不影响） -->
    <RenameDialog
      v-if="renameTarget"
      :original="renameTarget.title"
      :initial="customNameOf(renameTarget.modId)"
      :busy="renameTargetBusy"
      :error="renameTargetError"
      @save="applyMenuRename"
      @cancel="closeMenuRename"
    />

    <!-- 卡片右键上下文菜单（fixed 浮层；关闭逻辑由共享组件统一处理） -->
    <ContextMenu
      v-if="menuOpen"
      :x="menuX"
      :y="menuY"
      :items="onlineMenuItems"
      @select="onMenuSelect"
      @close="cardMenu.close"
    />

    </template>
  </PageShell>
</template>

<style scoped>
/* 只补充本地界面没有的元素；布局全部复用 style.css 的本地类 */
/* 搜索/排序控件已统一到 App.vue 顶栏（.search-box / .toolbar），此处不再保留 */
.offline-strip {
  margin: 10px 0 0;
  padding: 7px 10px;
  border: 1px solid var(--line);
  border-left: 2px solid var(--gold-dim);
  border-radius: 3px;
  background: rgba(var(--accent-rgb), 0.06);
  color: var(--gold);
  font-size: 11.5px;
  line-height: 1.6;
}
.scroll-foot {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 8px;
  padding: 18px 0 8px;
  font-size: 11.5px;
  color: var(--muted);
  letter-spacing: calc(0.4px * var(--ui-tracking));
}
.scroll-foot .err {
  color: var(--danger-text);
  max-width: 60%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.scroll-foot button {
  padding: 3px 10px;
  font-size: 11px;
}
.login-target-single {
  display: flex;
  flex-direction: column;
  gap: 4px;
  align-items: flex-start;
  margin: 12px 0 4px;
  padding: 9px 11px;
  line-height: 1.5;
  border: 1px solid rgba(var(--accent-rgb), 0.35);
  border-radius: 4px;
  background: linear-gradient(180deg, var(--item-active-top), var(--bg-hover));
}
.lt-label {
  font-size: 12.5px;
  color: var(--gold-bright);
}
.lt-hint {
  font-size: 10.5px;
  color: var(--muted);
}
/* v3.3：Steam 版用户绑定微软账号的提示（金色描边、可点击跳官网账号中心） */
.login-bind-note {
  margin: 4px 0 0;
  font-size: 11px;
  line-height: 1.6;
  color: var(--muted);
}
.lt-link {
  padding: 0;
  border: 0;
  background: none;
  color: var(--gold-bright);
  font-size: 11px;
  text-decoration: underline;
  cursor: pointer;
}
.lt-link:hover {
  color: var(--gold);
}
.login-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  margin-top: 12px;
}
.online-silent {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-top: 10px;
  padding: 7px 10px;
  border: 1px solid var(--line);
  border-left: 2px solid var(--gold-dim);
  border-radius: 3px;
  background: rgba(var(--accent-rgb), 0.06);
  color: var(--gold);
  font-size: 11.5px;
  line-height: 1.7;
}
/* 与详情子组件同名同值（scoped 样式不穿透子组件），保证两处观感一致 */
.online-error {
  margin-top: 10px;
  padding: 8px 10px;
  border: 1px solid rgba(var(--danger-rgb), 0.45);
  border-radius: 3px;
  background: rgba(var(--danger-rgb), 0.08);
  color: var(--danger-text);
  font-size: 11.5px;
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
  font-size: 11px;
  line-height: 1.7;
  white-space: pre-wrap;
  font-family: var(--font-mono);
}

/* 右下角轻提示（固定定位，不参与三栏布局） */
.online-toast {
  position: fixed;
  right: 24px;
  /* v0.4.2：抬到右下角下载悬浮按钮之上，避免互相遮挡 */
  bottom: 88px;
  z-index: 60;
  max-width: 420px;
  padding: 9px 14px;
  border-radius: 4px;
  border: 1px solid var(--gold-dim);
  background: linear-gradient(180deg, var(--toast-top), var(--toast-bottom));
  color: var(--parch);
  font-size: 12px;
  letter-spacing: calc(0.6px * var(--ui-tracking));
  line-height: 1.6;
  box-shadow: 0 10px 24px rgba(var(--shadow-rgb), 0.55);
  animation: toast-in 0.18s ease-out;
  pointer-events: none;
}
.online-toast.error {
  border-color: var(--danger);
  color: var(--danger-text-strong);
  background: linear-gradient(180deg, var(--toast-error-top), var(--toast-error-bottom));
}
@keyframes toast-in {
  from {
    opacity: 0;
    transform: translateY(6px);
  }
  to {
    opacity: 1;
    transform: translateY(0);
  }
}
</style>
