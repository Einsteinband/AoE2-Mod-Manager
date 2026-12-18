<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import type { ModEntry, ModStats, ModUpdateItem } from "../types";
import type { PendingRegistration } from "../online/types";
import { deleteModFiles, fileUrl, refreshLocalCover, revealModFolder, toggleModEnabled } from "../api";
import { fetchImages, onImagesReady, assetUrl, onGalleryImagesReady, onGalleryImagesFailed } from "../online/images";
import { useGalleryImageSources } from "../composables/online/useGalleryImageSources";
import { isRemoteThumbnail, modEntryOrigin, normalizeGalleryImages } from "../online/modSource";
import { favoriteMetaOf, rememberOfficialMeta } from "../favoriteMeta";
import { activeTaskOfMod, latestTaskOfMod } from "../online/downloadQueue";
import {
  formatBytes,
  formatDateTime,
  kindLabel,
  sourceLabel,
  statusLabel,
} from "../format";
import ConfirmDialog from "./ConfirmDialog.vue";
import ModImagePreview from "./common/ModImagePreview.vue";
import ModInfoFields from "./common/ModInfoFields.vue";
import { modDetail, openModWebsite, indexDetail } from "../online/service";
import { readDetailCache } from "../online/cache";
import { snapshotFromDetail } from "../favorites/model";
import OnlineImageGallery from "./online/OnlineImageGallery.vue";
import { localizedTagName } from "../online/types";
import {
  activeTranslation,
  hasTranslatableText,
  isDescriptionLoaded,
  currentTargetLanguageName,
  ensureTranslation,
  isQueued,
  isShowingOriginal,
  isTranslating,
  loadCachedTranslation,
  toggleOriginal,
  translationErrorKind,
  translationLangEpoch,
  translationOf,
} from "../online/translation";
import { translateBackendMessage } from "../format";
import {
  customNameOf,
  isFavorite,
  setCustomName,
  setFavorite,
} from "../userData";
import RenameDialog from "./RenameDialog.vue";

const props = defineProps<{
  mod: ModEntry;
  stats: ModStats | null;
  statsLoading: boolean;
  statsError: string | null;
  /** v0.4：批量更新检测结果（null = 未检测 / 服务端没这个模组） */
  updateInfo?: ModUpdateItem | null;
  /** 正在覆盖安装 */
  updating?: boolean;
  /** 本地/订阅重复的一句话提示（null = 无冲突） */
  conflictHint?: string | null;
  /**
   * 待处理任务：两种阶段严格区分，不得互相冒充。
   * - stagedPending：下载解压已完成，文件仍在游戏盘暂存目录，**尚未安装**；
   * - statusPending：文件已在正式目录，只差 mod-status.json / 分类元数据登记。
   * 收藏页与本地页共用同一份 `pendingStore` 数据；在线页用 OnlineDetailPanel。
   */
  stagedPending?: PendingRegistration | null;
  statusPending?: PendingRegistration | null;
  /** 「安装」进行中 */
  stagedBusy?: boolean;
  /** 「完成登记」进行中 */
  completeBusy?: boolean;
  /** 待处理操作失败信息（已按当前语言翻译，只属于当前这条任务） */
  pendingError?: string | null;
}>();

const emit = defineEmits<{
  (e: "toggled", payload: { enabled: boolean }): void;
  (e: "removed", payload: { id: string }): void;
  (e: "update"): void;
  /** 「未安装」收藏条目：操作区的「下载安装」按钮上抛，由页面统一入队 */
  (e: "download"): void;
  /** 数据模组的启用请求：互斥裁决在父组件，详情页自己不动磁盘 */
  (e: "request-enable", payload: { id: string }): void;
  /** 本地封面已由 Rust 写入 Mod 文件夹：父组件局部更新 thumbnail 路径 */
  (e: "cover-updated", payload: { id: string; path: string }): void;
  /** 手动安装已暂存的任务（第二阶段正式安装） */
  (e: "install-staged"): void;
  /** 手动完成遗留记录的登记 */
  (e: "complete-registration"): void;
}>();

const { t } = useI18n();

const imgFailed = ref(false);
const previewOpen = ref(false);
/** 封面恢复阶段：请求官方 Detail / 下载图片 / 写入目录 / 完成 / 失败 */
type CoverStage = "idle" | "reloading" | "done" | "failed";
const coverStage = ref<CoverStage>("idle");
/** 封面恢复中：防止短时间重复点击触发并发下载 */
const coverReloading = computed(() => coverStage.value === "reloading");
/** 成功写入后强制 <img> 重建，读取新的本地 thumbnail 文件 */
const coverReloadKey = ref(0);
const revealing = ref(false);
const revealError = ref<string | null>(null);
const toggling = ref(false);
const toggleError = ref<string | null>(null);
const confirmOpen = ref(false);
const deleting = ref(false);
const deleteError = ref<string | null>(null);
const openingWeb = ref(false);
const webError = ref<string | null>(null);
/** 描述拉取 / 翻译失败的错误（API 404 等）：描述为空时优先显示真实错误，而不是吞掉变成「未提供描述」 */
const descError = ref<string | null>(null);

// v0.5：收藏 / 备注名（只和 WorkshopID 绑定，改完立即落盘 + 局部 Patch，不重扫）
const canFavorite = computed(() => (props.mod.workshopId ?? 0) > 0);
/**
 * v0.6：收藏里的「已卸载 / 未安装」占位条目。
 * 它没有本地目录与 mod-status.json 记录，所以目录类 / 开关类操作全部隐藏，
 * 只在操作区保留一个「下载安装」按钮（收藏、备注名、官网跳转照常可用）。
 */
const uninstalled = computed(() => props.mod.uninstalled === true);
/**
 * 真实来源（复用 `modSource.modEntryOrigin`，与在线页收藏同一口径）：
 * 在线来源 = 收藏聚合里的未安装 / 已卸载条目，只能用官方数据与在线封面缓存。
 */
const onlineFavorite = computed(() => modEntryOrigin(props.mod) === "online");
/** 在线收藏项是否有可用的官方缩略图地址（没有就不给「重新获取封面」按钮） */
const officialThumbUrl = computed(() => {
  const modId = props.mod.workshopId ?? 0;
  if (modId <= 0) return "";
  const url = (favoriteMetaOf(modId)?.thumbnailUrl ?? "").trim();
  return isRemoteThumbnail(url) ? url : "";
});
/** 是否显示封面刷新按钮：本地来源恒可（走本地恢复），在线来源只在有官方 URL 时可重取 */
const canRefreshCover = computed(() => (onlineFavorite.value ? !!officialThumbUrl.value : true));
/** 正在下载 / 已在下载队列（同名模组不重复入队） */
const activeDownloadTask = computed(() => {
  const id = props.mod.workshopId ?? 0;
  return id > 0 ? activeTaskOfMod(id) : null;
});
/** 最近一次下载任务的错误（失败时在详情面板红框显示，与在线页口径一致） */
const downloadError = computed(() => {
  const id = props.mod.workshopId ?? 0;
  if (id <= 0) return null;
  const task = latestTaskOfMod(id);
  if (!task || task.status !== "failed") return null;
  return task.error;
});
const favorited = computed(() => isFavorite(props.mod.workshopId));
const customName = computed(() => customNameOf(props.mod.workshopId));
const favBusy = ref(false);
const favError = ref<string | null>(null);
const renameOpen = ref(false);
const renameBusy = ref(false);
const renameError = ref<string | null>(null);

/**
 * 官方元数据刷新（「刷新 Mod 信息」）：
 * 复用既有 `online_detail`（命中即写入官方详情缓存），成功后把官方字段
 * **覆盖式**写进 favoriteMeta（localStorage），因此重启后不会退回「作者未知」。
 * 信息优先级：官方刷新缓存 → 已有官方快照（mod.onlineInfo）→ 本地扫描信息 → 未提供。
 */
const infoRefreshing = ref(false);
const infoError = ref<string | null>(null);
const officialMeta = computed(() => favoriteMetaOf(props.mod.workshopId));
const canRefreshInfo = computed(() => (props.mod.workshopId ?? 0) > 0);

function dateText(ms: number | null | undefined): string | null {
  return ms && ms > 0 ? formatDateTime(ms) : null;
}

const infoAuthor = computed(() => officialMeta.value?.creator ?? props.mod.author);
const infoCreated = computed(() =>
  dateText(officialMeta.value?.publishedMs ?? props.mod.onlineInfo?.publishedMs),
);
const infoUpdated = computed(() =>
  dateText(officialMeta.value?.updatedMs ?? props.mod.onlineInfo?.updatedMs ?? props.mod.lastUpdateMs),
);
const infoVersion = computed(() => officialMeta.value?.version ?? props.mod.onlineInfo?.version ?? null);
const infoInstalls = computed(() => officialMeta.value?.installs ?? props.mod.onlineInfo?.installs ?? null);
/** 评分：只有收藏条目带官方 onlineInfo 时才显示这一行；本地条目保持原样 */
const infoRatingText = computed(() => {
  const info = props.mod.onlineInfo;
  if (!info) return undefined;
  return info.rating !== null && info.rating !== undefined
    ? String(info.rating)
    : t("labels.notProvided");
});
const infoRatingMissing = computed(() => {
  const info = props.mod.onlineInfo;
  return !!info && (info.rating === null || info.rating === undefined);
});

/**
 * 图集 / 官方信息的请求代次。
 * 索引 → 详情缓存 → 网络是三级异步链路，用户可能在它们返回前就切到别的模组；
 * 只有「最新一次请求」且「仍停留在同一个模组」时才允许写回，否则旧模组的结果会污染新模组
 * 的图集（表现为详情图片在切换后突然变成另一个模组的图）。
 */
let galleryGeneration = 0;

function beginGalleryLoad(): number {
  galleryGeneration += 1;
  return galleryGeneration;
}

function isStaleGalleryLoad(generation: number, modId: number): boolean {
  return generation !== galleryGeneration || (props.mod.workshopId ?? 0) !== modId;
}

async function refreshModInfo(): Promise<void> {
  if (infoRefreshing.value) return;
  const modId = props.mod.workshopId ?? 0;
  if (modId <= 0) return;
  const generation = beginGalleryLoad();
  infoRefreshing.value = true;
  infoError.value = null;
  try {
    const raw = await modDetail(modId);
    if (isStaleGalleryLoad(generation, modId)) return;
    const snapshot = snapshotFromDetail(modId, raw);
    if (!snapshot.title && !snapshot.creator && !snapshot.description) {
      throw new Error("aoe2mm:err:online.emptyDetail");
    }
    rememberOfficialMeta({
      modId,
      title: snapshot.title,
      creator: snapshot.creator,
      description: snapshot.description,
      tagIds: snapshot.tagIds,
      tagNames: snapshot.tagNames,
      thumbnail: snapshot.thumbnailUrl,
      publishedMs: snapshot.publishedMs,
      updatedMs: snapshot.updatedMs,
      version: snapshot.version,
      installs: snapshot.installs,
    });
    // 复用本次成功返回的原始报文同步图集，避免重复请求
    galleryImages.value = normalizeGalleryImages(raw, modId, coverUrl.value);
    showToast(t("detail.infoRefreshed"), "ok");
  } catch (e) {
    // 失败只提示，不清空已有信息
    infoError.value = translateBackendMessage(errorText(e, "detail.infoRefreshFailed"));
    showToast(infoError.value, "error");
  } finally {
    infoRefreshing.value = false;
  }
}

/**
 * 收藏 / 备注的即时反馈。
 * 关键：只改 userData 的全局单例（响应式），卡片与详情页的 ⭐ 会自己重算，
 * 不调 scanMods、不重扫目录，所以列表不会闪、滚动条不跳。
 */
const toast = ref<{ text: string; kind: "ok" | "error" } | null>(null);
let toastTimer: number | null = null;
function showToast(text: string, kind: "ok" | "error" = "ok") {
  toast.value = { text, kind };
  if (toastTimer !== null) window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => {
    toast.value = null;
    toastTimer = null;
  }, 3200);
}

onBeforeUnmount(() => {
  if (toastTimer !== null) window.clearTimeout(toastTimer);
  unlistenGalleryReady?.();
  unlistenGalleryFailed?.();
  unlistenImagesReady?.();
});

async function toggleFavorite() {
  if (!canFavorite.value || favBusy.value) return;
  favBusy.value = true;
  favError.value = null;
  try {
    const next = await setFavorite(props.mod.workshopId, !favorited.value);
    showToast(next ? t("favorites.addedToast") : t("favorites.removedToast"));
  } catch (e) {
    favError.value = errorText(e, "favorites.failSave");
  } finally {
    favBusy.value = false;
  }
}

function openRename() {
  if (!canFavorite.value) return;
  renameError.value = null;
  renameOpen.value = true;
}

async function applyRename(name: string) {
  if (renameBusy.value) return;
  renameBusy.value = true;
  renameError.value = null;
  try {
    await setCustomName(props.mod.workshopId, name);
    renameOpen.value = false;
    showToast(t("favorites.savedToast"));
  } catch (e) {
    renameError.value = errorText(e, "favorites.failSave");
  } finally {
    renameBusy.value = false;
  }
}

// ---------------- v0.2.4：一键翻译（复用在线页的 translation_cache.json） ----------------
/**
 * 翻译入口只看 WorkshopID：
 * 手动拷进 local 目录的模组既不能在官方查重，也无法稳定绑定缓存，
 * 所以直接隐藏按钮（与收藏/备注名的判定保持一致）。
 */
const translateId = computed(() => {
  const id = props.mod.workshopId ?? 0;
  return id > 0 ? id : 0;
});
const selectedTranslation = computed(() => activeTranslation(translateId.value));
const hasTranslation = computed(() => translationOf(translateId.value) !== null);
const translateBusy = computed(() => isTranslating(translateId.value));
const translateQueued = computed(() => isQueued(translateId.value));
const showingOriginalText = computed(() => isShowingOriginal(translateId.value));

/** 详情标题优先级：备注名 > 中文译文 > info.json / 文件夹原名 */
const headerTitle = computed(() => {
  const custom = customName.value;
  if (custom) return custom;
  const zh = selectedTranslation.value?.title?.trim();
  return zh ? zh : props.mod.displayName;
});

/** 标题下小字：**只**用于备注名回显；译文不再叠英文原名 */
const titleSub = computed(() =>
  customName.value ? `${t("favorites.originalTitle")}: ${props.mod.displayName}` : null,
);

/** 描述：中文译文优先，否则用本地 info.json / mod-status 里的原文 */
const descText = computed(() => {
  const zh = selectedTranslation.value?.desc?.trim();
  return zh ? zh : props.mod.description ?? "";
});

/**
 * 翻译入口是否可用：标题与描述**各自独立**判断 —— 标题非空就能翻标题，
 * 描述为空 / 过短（如 "🙂"）只会跳过描述，不会让整个入口失效。
 */
const canTranslate = computed(() =>
  hasTranslatableText(props.mod.displayName, props.mod.description),
);

/** 长描述折叠：超过约 8 行（或换行很多）才出现「展开全文」 */
const DESC_COLLAPSE_AT = 260;
const descExpanded = ref(false);
const descLong = computed(() => {
  const text = descText.value;
  if (!text) return false;
  return text.length > DESC_COLLAPSE_AT || text.split("\n").length > 8;
});
/** 未展开且确实过长时才截断 */
const descClamped = computed(() => descLong.value && !descExpanded.value);

const translateLabel = computed(() => {
  if (translateBusy.value) return t("translate.busy");
  if (translateQueued.value) return t("translate.queued");
  if (!hasTranslation.value) {
    return t("translate.trigger", { lang: currentTargetLanguageName() });
  }
  return showingOriginalText.value
    ? t("translate.showTranslated", { lang: currentTargetLanguageName() })
    : t("translate.showOriginal");
});

/** 只读探测本地译文缓存（无网络）：在线页翻过 / 上次会话翻过 → 打开即中文 */
async function probeTranslationCache(): Promise<void> {
  const id = translateId.value;
  if (id <= 0) return;
  await loadCachedTranslation(
    { modId: id, title: props.mod.displayName },
    props.mod.description ?? "",
  );
}

async function onTranslateClick(): Promise<void> {
  const id = translateId.value;
  if (id <= 0) return;
  // ① 当前**目标语言**下已有译文：按钮是「显示原文 / 显示译文」的开关，不发任何请求。
  //    （translationOf 会过滤掉旧语言槽位，所以换语言后这里一定是 null）
  if (translationOf(id)) {
    toggleOriginal(id);
    return;
  }
  if (translateBusy.value || translateQueued.value) return;
  // ② 没翻过 / 只翻过旧语言 → 走当前目标语言的请求；
  //    ensureTranslation 会先丢掉旧语言条目，所以点一次就会去翻新语言而不是切原文。
  if (!canTranslate.value) {
    // 区分「确实没取到描述」与「取到了但没有可翻译内容」，不再统一说成「还没加载」
    showToast(
      isDescriptionLoaded(props.mod.description) ? t("translate.noContent") : t("translate.notReady"),
      "error",
    );
    return;
  }
  try {
    const tr = await ensureTranslation(
      { modId: id, title: props.mod.displayName },
      props.mod.description ?? "",
    );
    if (tr.truncated) {
      showToast(t("translate.truncated", { chars: tr.charCount }));
    } else {
      showToast(tr.cached ? t("translate.fromCacheToast") : t("translate.okToast"));
    }
  } catch (e) {
    showToast(translationErrorText(e), "error");
    // 描述为空时，把 API 错误（如 HTTP 404）暴露到描述区，而不是吞掉变成「未提供描述」
    descError.value = rawMessageOf(e);
  }
}

function translationErrorText(error: unknown): string {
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
      return t("translate.failGeneric", { msg: rawMessageOf(error) });
  }
}

function rawMessageOf(error: unknown): string {
  if (typeof error === "string") return translateBackendMessage(error);
  const message = (error as Error)?.message;
  return translateBackendMessage(message ?? String(error ?? ""));
}

const hasUpdate = computed(() => props.updateInfo?.hasUpdate === true);

/** 服务端 vs 本地的时间对比文案（接口没给时间时只说“检测到新版本”） */
const updateTimeNote = computed(() => {
  const info = props.updateInfo;
  if (!info) return "";
  if (!info.serverLastUpdateMs || !info.localLastUpdateMs) return t("detail.updateNoTime");
  return t("detail.updateTimes", {
    server: formatDateTime(info.serverLastUpdateMs),
    local: formatDateTime(info.localLastUpdateMs),
  });
});

/** 确认弹窗文案：三态分别说清楚删完会发生什么 */
const confirmBody = computed(() => {
  if (props.mod.source === "tool") return t("detail.confirmTool");
  if (props.mod.source === "official") return t("detail.confirmOfficial");
  return t("detail.confirmUnknown");
});

/** 三种来源都要补同一句：本工具不再代替你退订 */
const confirmMessage = computed(
  () => `${confirmBody.value}\n\n${t("detail.confirmLocalOnly")}`,
);

/** 有 WorkshopID 才能定位官网页面；无 ID 的本地模组不算失败，只是没得浏览 */
const canOpenWebsite = computed(() => (props.mod.workshopId ?? 0) > 0);

/** 基本信息区：文件体积（安装后目录统计，非压缩包大小）
 *  收藏页没有本地 stats：退回官方 onlineInfo.fileSize（与在线详情同一来源），避免显示「—」 */
const sizeText = computed(() => {
  if (props.statsLoading) return t("detail.counting");
  if (props.stats) return formatBytes(props.stats.sizeBytes);
  if (props.statsError) return translateBackendMessage(props.statsError);
  if (props.mod.onlineInfo) {
    const onlineSize = props.mod.onlineInfo.fileSize;
    return onlineSize !== null && onlineSize !== undefined
      ? formatBytes(onlineSize)
      : t("labels.notProvided");
  }
  return "—";
});

/**
 * 复制 Workshop ID 到系统剪贴板：优先 Clipboard API，失败退回 textarea + execCommand。
 * 无 ID 时按钮不可点，不会触发。
 */
async function copyWorkshopId(): Promise<void> {
  const id = props.mod.workshopId;
  if (!id || id <= 0) return;
  const text = String(id);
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
  showToast(ok ? t("detail.copied") : t("detail.copyFailed"), ok ? "ok" : "error");
}

/** 返回 raw 错误串，渲染时由 translateBackendMessage 翻译，切语言即时跟随。 */
function errorText(e: unknown, fallbackKey: string): string {
  if (typeof e === "string") return e;
  const message = (e as Error)?.message;
  return message ?? `aoe2mm:err:${fallbackKey}`;
}

async function openWebsite() {
  const id = props.mod.workshopId;
  if (!id || id <= 0 || openingWeb.value) return;
  openingWeb.value = true;
  webError.value = null;
  try {
    await openModWebsite(id);
  } catch (e) {
    webError.value = errorText(e, "detail.errOpenWebsite");
  } finally {
    openingWeb.value = false;
  }
}

/** 目标状态：已启用 → 停用；已停用 / 未知 → 启用 */
function nextEnabled(): boolean {
  return props.mod.enabled !== true;
}

async function toggleEnabled() {
  if (toggling.value) return;
  const target = nextEnabled();
  // 数据模组：游戏同一时间只能加载一个，启用前必须交给父组件做互斥裁决
  if (target && props.mod.isDataMod) {
    emit("request-enable", { id: props.mod.id });
    return;
  }
  toggling.value = true;
  toggleError.value = null;
  try {
    const result = await toggleModEnabled(
      props.mod.workshopId,
      props.mod.kind,
      props.mod.folderName,
      target,
    );
    // 只通知父组件做局部 patch，详细状态以写入结果为准
    emit("toggled", { enabled: result.enabled });
  } catch (e) {
    toggleError.value = errorText(e, "detail.errToggle");
  } finally {
    toggling.value = false;
  }
}

function askDelete() {
  deleteError.value = null;
  confirmOpen.value = true;
}

/** 删除：后端先确认游戏未运行，再只删这一个目录；成功后由父组件局部移除，不重扫 */
async function confirmDelete() {
  if (deleting.value) return;
  deleting.value = true;
  deleteError.value = null;
  try {
    await deleteModFiles(props.mod.kind, props.mod.folderName, props.mod.workshopId);
    confirmOpen.value = false;
    emit("removed", { id: props.mod.id });
  } catch (e) {
    deleteError.value = errorText(e, "detail.errDelete");
  } finally {
    deleting.value = false;
  }
}

async function revealFolder() {
  if (revealing.value) return;
  revealing.value = true;
  revealError.value = null;
  try {
    await revealModFolder(props.mod.path);
  } catch (e) {
    revealError.value = errorText(e, "detail.errReveal");
  } finally {
    revealing.value = false;
  }
}

const coverUrl = computed(() => {
  if (imgFailed.value) return null;
  // v0.6：未安装占位条目只有图片缓存的 asset URL，没有磁盘路径
  if (props.mod.coverUrl) return props.mod.coverUrl;
  return props.mod.thumbnail ? fileUrl(props.mod.thumbnail) : null;
});

/** 统一图集数组（归一化后）：单图 / 多图判定只依据此数组长度 */
const galleryImages = ref<string[]>(coverUrl.value ? [coverUrl.value] : []);
/** 图集图片本地缓存解析层（与在线详情同一套机制：本地 asset 优先，未命中保留远程并后台补缓存） */
const gallerySources = useGalleryImageSources();
/** 图集 url → 解析地址映射，供 Gallery 按 url 反查 */
const gallerySourceMap = computed<Record<string, string | null>>(() => gallerySources.sourceMap());
/** 已完成本地缓存查询的 url */
const galleryChecked = computed<string[]>(() => gallerySources.checkedUrls());
/** 图集当前可展示地址（供大图预览 / 悬停层使用） */
const galleryCurrent = ref<string | null>(null);

/** 大图预览地址：优先图集当前图，退回现有封面 */
const previewUrl = computed(() => galleryCurrent.value ?? coverUrl.value);

/** 与图集组件同一口径的缓存解析：本地 asset 直出；远程查 sourceMap，未回填时保留原 URL */
function resolveGalleryPreviewSrc(url: string): string {
  if (!isRemoteThumbnail(url)) return url;
  return gallerySourceMap.value[url] ?? url;
}

/** 大图可切换列表：沿用 Gallery 最终顺序，条目按同一解析口径回填 */
const previewImages = computed<string[]>(() =>
  galleryImages.value.map((u) => resolveGalleryPreviewSrc(u)).filter((u): u is string => !!u && !!u.trim()),
);

/** 大图打开时对齐当前图集所在下标 */
const previewStartIndex = computed(() =>
  Math.max(0, previewImages.value.indexOf(previewUrl.value ?? "")),
);

/** 单图兜底：现有本地封面 / 官方缩略图；不凭 thumbnail 假造第二张图 */
function singleCoverFallback(): string[] {
  return previewUrl.value ? [previewUrl.value] : [];
}

/**
 * 打开详情时按需取官方 Detail 图集：索引缓存 → 详情缓存（零网络）→ 现有 `online_detail`。
 * 仅在有可靠 WorkshopID（>0）时发起；列表加载阶段不批量拉取。请求失败不阻塞页面，回退单图。
 */
async function loadGalleryImages(): Promise<void> {
  const modId = props.mod.workshopId ?? 0;
  if (modId <= 0) {
    galleryImages.value = singleCoverFallback();
    return;
  }
  const generation = beginGalleryLoad();
  let raw: Record<string, unknown> | null = null;
  try {
    raw = (await indexDetail(modId)) ?? null;
  } catch {
    raw = null;
  }
  if (isStaleGalleryLoad(generation, modId)) return;
  if (!raw) {
    try {
      const hit = await readDetailCache(modId);
      raw = hit?.value ?? null;
    } catch {
      raw = null;
    }
    if (isStaleGalleryLoad(generation, modId)) return;
  }
  if (raw) {
    galleryImages.value = normalizeGalleryImages(raw, modId, coverUrl.value);
    return;
  }
  try {
    const fresh = await modDetail(modId);
    if (isStaleGalleryLoad(generation, modId)) return;
    galleryImages.value = normalizeGalleryImages(fresh, modId, coverUrl.value);
  } catch {
    if (isStaleGalleryLoad(generation, modId)) return;
    galleryImages.value = singleCoverFallback();
  }
}

/** 图集当前图回执：同步给面板供预览 / 悬停层使用 */
function onGalleryCurrent(src: string | null): void {
  galleryCurrent.value = src;
  if (src) coverStage.value = "done";
}

/** 图集全部候选失败：结束封面阶段并落占位图 */
function onGalleryAllFailed(): void {
  imgFailed.value = true;
  coverStage.value = "failed";
  showToast(t("detail.coverLoadFailed"), "error");
}

function openCoverPreview(): void {
  if (!previewUrl.value) return;
  previewOpen.value = true;
}

/** 本地详情：按官方 Mod ID 请求 Detail、下载有效图片并写入当前 Mod 文件夹 */
async function refreshCover(): Promise<void> {
  if (coverReloading.value) return;
  // 在线来源（收藏里的未安装条目）：没有本地目录，只能重取官方封面到应用图片缓存
  if (onlineFavorite.value) {
    const modId = props.mod.workshopId ?? 0;
    const url = officialThumbUrl.value;
    if (modId <= 0 || !url) {
      coverStage.value = "failed";
      showToast(t("online.noThumbnail"), "error");
      return;
    }
    coverStage.value = "reloading";
    try {
      await fetchImages([{ modId, url, force: true }]);
      // 下载完成后由全局 images-ready 监听回填封面；这里先复位阶段，避免长时间停在「正在重新获取」
      imgFailed.value = false;
      coverStage.value = "idle";
    } catch (e) {
      coverStage.value = "failed";
      showToast(translateBackendMessage(errorText(e, "cover.downloadFailed")), "error");
    }
    return;
  }
  if (uninstalled.value) {
    coverStage.value = "failed";
    showToast(t("detail.coverNoOfficialId"), "error");
    return;
  }

  const modId = props.mod.workshopId;
  if (!modId || modId <= 0) {
    coverStage.value = "failed";
    showToast(t("detail.coverNoOfficialId"), "error");
    return;
  }

  coverStage.value = "reloading";
  try {
    const result = await refreshLocalCover(modId, props.mod.kind, props.mod.folderName);
    if (!result.installPath) {
      throw new Error("aoe2mm:err:cover.syncFailed");
    }
    emit("cover-updated", { id: props.mod.id, path: result.installPath });
    imgFailed.value = false;
    coverReloadKey.value += 1;
    coverStage.value = "done";
    showToast(t("detail.coverUpdated"), "ok");
  } catch (e) {
    coverStage.value = "failed";
    showToast(translateBackendMessage(errorText(e, "cover.syncFailed")), "error");
  } finally {
    coverStage.value = coverStage.value === "reloading" ? "idle" : coverStage.value;
  }
}

  watch(
    () => [props.mod.id, props.mod.workshopId, translationLangEpoch()] as const,
    () => {
      imgFailed.value = false;
      coverStage.value = "idle";
      galleryCurrent.value = null;
      galleryImages.value = singleCoverFallback();
      // 换模组后按需重取官方 Detail 图集（WorkshopID=0 直接回退单图，不发请求）
      void loadGalleryImages();
      // 换模组时描述折叠状态归零，避免上一个模组的「展开」状态被带过来
      descExpanded.value = false;
      toggleError.value = null;
      infoError.value = null;
      confirmOpen.value = false;
      deleteError.value = null;
      favError.value = null;
      previewOpen.value = false;
      renameOpen.value = false;
      descError.value = null;
      // 只读查一次缓存（无网络）：命中就瞬间显示中文，未命中也只是让按钮可点
      void probeTranslationCache();
    },
    { immediate: true },
  );

  /** 图集 URL / 模组变化 → 批量解析本地缓存：命中回填 asset，未命中保留远程并后台补缓存 */
  watch(
    () => [props.mod.workshopId ?? 0, galleryImages.value] as const,
    ([modId, images]) => {
      // 单图场景的封面 asset 随 coverUrl 提供；多图场景 Cover 不进 Gallery。
      void gallerySources.sync(modId, images, {
        asset: props.mod.coverUrl ?? null,
      });
    },
  );

  let unlistenGalleryReady: (() => void) | null = null;
  let unlistenGalleryFailed: (() => void) | null = null;
  let unlistenImagesReady: (() => void) | null = null;

  onMounted(async () => {
    unlistenGalleryReady = await onGalleryImagesReady((hits) => gallerySources.applyReady(hits));
    unlistenGalleryFailed = await onGalleryImagesFailed((failed) => gallerySources.markFailed(failed));
    // 封面后台落地后，单图 Gallery 直接回填同一份封面 asset；按 modId 过滤，
    // 别的模组的封面落地绝不改写当前详情的单图条目
    unlistenImagesReady = await onImagesReady((images) => {
      for (const item of images) gallerySources.applyCoverReady(item.modId, assetUrl(item.path));
    });
  });
</script>

<template>
  <div class="detail-header">
    <h2>{{ t("detail.title") }}</h2>
  </div>

  <div class="detail-body">
    <!-- ① 识别区：封面 + 模组名 + 来源/分类标签 -->
    <section class="dv-zone dv-ident">
      <div class="cover-frame">
        <OnlineImageGallery
          :images="galleryImages"
          :source-map="gallerySourceMap"
          :checked-urls="galleryChecked"
          :fallback-src="coverUrl"
          :alt="t('detail.imagePreviewOpen')"
          @update:current="onGalleryCurrent"
          @preview="openCoverPreview"
          @all-failed="onGalleryAllFailed"
        >
          <template #placeholder>
            <div class="no-cover-box">
              {{ t("detail.coverMissing") }}
              <template v-if="!onlineFavorite"><br />{{ t("detail.coverMissingDetail") }}</template>
            </div>
          </template>
        </OnlineImageGallery>
        <button
          v-if="(!coverUrl || imgFailed) && canRefreshCover"
          type="button"
          class="cover-reload-btn"
          :disabled="coverReloading"
          :aria-label="t('detail.refreshCover')"
          :aria-busy="coverReloading"
          :title="t('detail.refreshCoverHint')"
          @click="refreshCover"
        >
          <svg
            :class="{ 'is-spinning': coverReloading }"
            viewBox="0 0 24 24"
            aria-hidden="true"
          >
            <path
              d="M20 12a8 8 0 1 1-2.34-5.66"
              fill="none"
              stroke="currentColor"
              stroke-width="2"
              stroke-linecap="round"
            />
            <path
              d="M20 3v4h-4"
              fill="none"
              stroke="currentColor"
              stroke-width="2"
              stroke-linecap="round"
              stroke-linejoin="round"
            />
          </svg>
        </button>
      </div>
      <p v-if="coverStage === 'reloading'" class="cover-status">{{ t("detail.coverReloading") }}</p>

      <h3 class="detail-title">{{ headerTitle }}</h3>
      <div v-if="titleSub" class="detail-title-orig">{{ titleSub }}</div>

      <div class="detail-badges">
        <!-- 来源 / 类型是本地磁盘条目的词汇：在线收藏项没有本地目录，不显示（避免来源混淆） -->
        <template v-if="!onlineFavorite">
          <span class="badge" :class="'source-' + mod.source">{{ sourceLabel(mod.source) }}</span>
          <span class="badge" :class="mod.kind === 'local' ? 'local' : 'sub'">{{ kindLabel(mod.kind) }}</span>
        </template>
        <span v-if="conflictHint" class="conflict-badge">{{ conflictHint }}</span>
        <span v-for="tag in mod.contentTags" :key="tag" class="badge">{{ localizedTagName(tag) }}</span>
      </div>

      <!-- 基本信息：Workshop ID（可复制）+ 文件体积，紧凑横排 -->
      <div class="basic-row">
        <button
          type="button"
          class="basic-chip basic-chip-copy"
          :disabled="!mod.workshopId"
          :title="mod.workshopId ? t('detail.copyIdTitle') : t('detail.workshopIdMissing')"
          :aria-label="mod.workshopId ? `${t('detail.workshopId')}: ${mod.workshopId}` : t('detail.workshopIdMissing')"
          @click="copyWorkshopId"
        >
          <span class="chip-label">{{ t("detail.workshopId") }}</span>
          <span class="chip-value">{{ mod.workshopId ?? t("detail.workshopIdMissing") }}</span>
        </button>
        <span class="basic-chip">
          <span class="chip-label">{{ t("detail.fileSize") }}</span>
          <span class="chip-value">{{ sizeText }}</span>
        </span>
      </div>
    </section>

    <!-- ② 操作区（v2.0 前置）：所有可点按钮集中在这里，紧跟识别区，先能做再读描述
         （顺序：主操作 → 常用辅助 → 次要操作 → 危险） -->
    <section class="dv-zone dv-zone-actions">
      <h4 class="dv-zone-title">{{ t("detailPanel.actions") }}</h4>

      <!-- 待处理任务（收藏页 / 本地页共用）：两种阶段互不冒充，只能由用户点击推进 -->
      <div v-if="stagedPending || statusPending" class="dv-pending">
        <template v-if="stagedPending">
          <div class="dv-pending-head">
            <span class="dv-pending-badge staged">{{ t("online.stagedInstallBadge") }}</span>
            <span class="dv-pending-note">{{ t("online.stagedInstallNote") }}</span>
          </div>
          <div v-if="stagedPending.folderName" class="dv-pending-path">
            {{ t("online.stagedInstallTarget", { folder: stagedPending.folderName }) }}
          </div>
          <button
            type="button"
            class="primary dv-pending-btn"
            :disabled="stagedBusy"
            @click="emit('install-staged')"
          >
            {{ stagedBusy ? t("online.stagedInstalling") : t("online.stagedInstallAction") }}
          </button>
        </template>
        <template v-else-if="statusPending">
          <div class="dv-pending-head">
            <span class="dv-pending-badge status">{{ t("online.statusPendingBadge") }}</span>
            <span class="dv-pending-note">{{ t("online.statusPendingNote") }}</span>
          </div>
          <div v-if="statusPending.path" class="dv-pending-path">{{ statusPending.path }}</div>
          <button
            type="button"
            class="primary dv-pending-btn"
            :disabled="completeBusy"
            @click="emit('complete-registration')"
          >
            {{ completeBusy ? t("online.completingRegistration") : t("online.completeRegistrationAction") }}
          </button>
        </template>
        <!-- 失败原因只属于当前这条任务；没有失败就不显示任何游戏状态提示 -->
        <div v-if="pendingError" class="dv-pending-error">{{ pendingError }}</div>
      </div>

      <!-- 主操作：启用 / 停用（金色高亮的开关控件）—— 未安装条目没有 mod-status.json 记录，不显示 -->
      <div v-if="!uninstalled" class="dv-action-row">
        <button
          type="button"
          class="toggle dv-toggle"
          :class="{ on: mod.enabled === true, unknown: mod.enabled === null }"
          :disabled="toggling"
          :aria-pressed="mod.enabled === true"
          :title="toggling ? t('detail.toggleTitleWriting') : t('detail.toggleTitleIdle')"
          @click="toggleEnabled"
        >
          <span class="toggle-track"><span class="toggle-knob"></span></span>
          <span class="toggle-text">
            {{ toggling ? t("detail.writing") : statusLabel(mod.enabled) }}
          </span>
        </button>
      </div>

      <!-- 未安装的收藏：唯一的写盘类操作就是把它装回来。
           已暂存（staged_install）时不显示下载入口，避免重复下载一遍已校验好的载荷。 -->
      <div v-if="uninstalled && !stagedPending" class="dv-action-row">
        <button
          type="button"
          class="primary install-btn"
          :disabled="!!activeDownloadTask || !canFavorite"
          :title="activeDownloadTask ? t('detail.downloadQueued') : t('detail.downloadTitle')"
          @click="emit('download')"
        >
          {{ activeDownloadTask ? t("detail.downloadQueued") : t("detail.downloadInstall") }}
        </button>
      </div>
      <div v-if="downloadError" class="path-actions">
        <span class="path-error">{{ downloadError }}</span>
      </div>

      <!-- 更新提示（有更新时显示） -->
      <div v-if="hasUpdate" class="update-panel">
        <div class="update-panel-text">
          <strong>{{ t("detail.updateTitle") }}</strong>
          <span class="note" style="margin: 0">{{ updateTimeNote }}</span>
        </div>
        <button
          type="button"
          class="primary update-btn"
          :disabled="updating || deleting || toggling"
          :title="t('detail.updateTitle')"
          @click="emit('update')"
        >
          {{ updating ? t("detail.updating") : t("detail.updateNow") }}
        </button>
      </div>

      <!-- 数据模组提示 -->
      <div v-if="mod.isDataMod" class="dv-datamod-warn">
        <span class="dv-warn-icon">⚙️</span>
        <span>{{ t("detail.dataModWarning") }}</span>
      </div>

      <!-- 辅助操作单行：收藏、翻译、打开文件夹、网站浏览、备注名 -->
      <div class="dv-action-row dv-action-secondary">
        <button
          type="button"
          class="fav-btn"
          :class="{ active: favorited }"
          :disabled="!canFavorite || favBusy"
          :title="canFavorite ? t('favorites.favoriteTitle') : t('favorites.noId')"
          :aria-label="favorited ? t('favorites.favorited') : t('favorites.favorite')"
          @click="toggleFavorite"
        >
          <span class="fav-star">{{ favorited ? "⭐" : "☆" }}</span>
          <span class="sr-only">{{ favorited ? t("favorites.favorited") : t("favorites.favorite") }}</span>
        </button>
        <button
          v-if="translateId > 0"
          type="button"
          class="fav-btn"
          :class="{ active: hasTranslation && !showingOriginalText }"
          :disabled="translateBusy || translateQueued || (!hasTranslation && !canTranslate)"
          :title="t('translate.triggerTitle')"
          :aria-label="translateLabel"
          @click="onTranslateClick"
        >
          <span class="fav-star">🌐</span>
          <span class="sr-only">{{ translateLabel }}</span>
        </button>
        <button
          v-if="!uninstalled"
          type="button"
          class="dv-btn-ghost icon-btn"
          :disabled="revealing"
          :title="t('detail.openFolder')"
          :aria-label="t('detail.openFolder')"
          @click="revealFolder"
        >
          <span aria-hidden="true">📁</span>
          <span class="sr-only">{{ revealing ? t("detail.opening") : t("detail.openFolder") }}</span>
        </button>
        <button
          type="button"
          class="dv-btn-ghost icon-btn"
          :disabled="!canOpenWebsite || openingWeb"
          :title="canOpenWebsite ? t('detail.browseSiteTitle') : t('detail.browseSiteDisabled')"
          :aria-label="t('detail.browseSite')"
          @click="openWebsite"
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
          <span class="sr-only">{{ openingWeb ? t("detail.opening") : t("detail.browseSite") }}</span>
        </button>
        <button
          type="button"
          class="dv-btn-ghost icon-btn"
          :disabled="!canFavorite || renameBusy"
          :title="canFavorite ? t('favorites.renameTitle') : t('favorites.noId')"
          :aria-label="t('favorites.rename')"
          @click="openRename"
        >
          <span aria-hidden="true">📝</span>
          <span class="sr-only">{{ t("favorites.rename") }}</span>
        </button>
      </div>
      <!-- 刷新官方元数据：与「刷新封面」是两个独立操作（这里只动信息，不动图片） -->
      <div v-if="canRefreshInfo" class="dv-action-row dv-action-secondary">
        <button
          type="button"
          class="dv-btn-ghost info-refresh-btn"
          :disabled="infoRefreshing"
          :title="t('detail.refreshInfoTitle')"
          :aria-label="infoRefreshing ? t('detail.refreshingInfo') : t('detail.refreshInfo')"
          @click="refreshModInfo"
        >
          <span class="info-refresh-glyph" aria-hidden="true">⟳</span>
          <span>{{ infoRefreshing ? t("detail.refreshingInfo") : t("detail.refreshInfo") }}</span>
        </button>
      </div>
      <div v-if="infoError" class="path-actions">
        <span class="path-error">{{ infoError }}</span>
      </div>
      <div v-if="favError" class="path-actions">
        <span class="path-error">{{ translateBackendMessage(favError) }}</span>
      </div>
      <p v-if="!canOpenWebsite" class="dv-action-note">{{ t("detail.noWorkshopNote") }}</p>
      <div v-if="revealError" class="path-actions">
        <span class="path-error">{{ translateBackendMessage(revealError) }}</span>
      </div>
      <div v-if="webError" class="path-actions">
        <span class="path-error">{{ translateBackendMessage(webError) }}</span>
      </div>

      <!-- 危险操作：卸载本机文件（红色 + 二次确认）—— 未安装条目无文件可删 -->
      <div v-if="!uninstalled" class="dv-action-row dv-action-danger">
        <button
          type="button"
          class="danger delete-btn"
          :disabled="deleting || toggling"
          :title="t('detail.deleteTitle')"
          @click="askDelete"
        >
          {{ t("detail.deleteMod") }}
        </button>
      </div>
    </section>

    <!-- ③ 描述区：夹在操作区与状态之间，长文本折叠 -->
    <section class="dv-zone dv-zone-desc">
      <h4 class="dv-zone-title">{{ t("detail.description") }}</h4>
      <div v-if="descText" class="dv-desc" :class="{ clamped: descClamped }">{{ descText }}</div>
      <div v-else-if="descError" class="note">{{ descError }}</div>
      <div v-else class="note">{{ t("detail.descriptionMissing") }}</div>
      <button v-if="descLong" type="button" class="dv-desc-toggle" @click="descExpanded = !descExpanded">
        {{ descExpanded ? t("detailPanel.collapse") : t("detailPanel.expand") }}
      </button>
    </section>

    <!-- ⑤ 状态区：启用/停用、加载优先级、数据提示（仅已安装条目） -->
    <section v-if="!uninstalled" class="dv-zone dv-zone-status">
      <h4 class="dv-zone-title">{{ t("detailPanel.status") }}</h4>
      <div class="detail-badges dv-status-badges">
        <span class="badge" :class="mod.enabled === null ? 'warn' : ''">{{ statusLabel(mod.enabled) }}</span>
      </div>
      <div v-if="toggleError" class="path-actions">
        <span class="path-error">{{ translateBackendMessage(toggleError) }}</span>
      </div>
      <div v-else-if="mod.enabled === null" class="path-actions">
        <span class="path-error">{{ t("detail.statusNoRecord") }}</span>
      </div>
      <!-- 加载优先级（只读）：数值来自 mod-status.json 的 Priority（scan → ModEntry.priority）。
           调整加载顺序走工具栏「排序」模式，详情内不提供修改控件。 -->
      <div class="field">
        <span class="k">{{ t("detail.priority") }}</span>
        <span class="v" :class="{ missing: mod.priority === null }">
          {{ mod.priority ?? t("labels.unknown") }}
        </span>
      </div>
      <div v-if="mod.issues.length" class="dv-issues">
        <h5 class="dv-sub-title">{{ t("detail.dataIssues") }}</h5>
        <ul class="issue-list">
          <li v-for="issue in mod.issues" :key="issue">{{ translateBackendMessage(issue) }}</li>
        </ul>
      </div>
    </section>

    <!-- ⑥ 更多信息：与在线详情共用 ModInfoFields（同一字段顺序 / 标签 / 缺失态）。
         数据优先级：官方刷新缓存（favoriteMeta）→ 官方快照（onlineInfo）→ 本地扫描信息。
         本地模组没有可靠的首次发布时间来源：installedAtMs 是本机安装时间、
         lastUpdateMs 是最近更新时间，都不能冒充发布时间，官方没给就显示「未提供」。 -->
    <section class="dv-zone dv-zone-meta">
      <h4 class="dv-zone-title">{{ t("detailPanel.more") }}</h4>
      <ModInfoFields
        :author="infoAuthor"
        :created-text="infoCreated"
        :updated-text="infoUpdated"
        :version-text="infoVersion"
        :installs="infoInstalls"
        :rating-text="infoRatingText"
        :rating-missing="infoRatingMissing"
      />
    </section>
  </div>

  <!-- v0.5：备注名弹窗 -->
  <RenameDialog
    v-if="renameOpen"
    :original="mod.displayName"
    :initial="customName"
    :busy="renameBusy"
    :error="translateBackendMessage(renameError)"
    @save="applyRename"
    @cancel="renameOpen = false"
  />

  <!-- 二次确认：按来源给出不同后果的提示（羊皮纸浮层，不阻塞主线程） -->
  <ConfirmDialog
    v-if="confirmOpen"
    :title="t('detail.confirmTitle')"
    :message="confirmMessage"
    :detail="mod.path"
    :confirm-label="t('detail.deleteConfirmLabel')"
    :busy="deleting"
    :error="translateBackendMessage(deleteError)"
    @confirm="confirmDelete"
    @cancel="confirmOpen = false"
  />

  <ModImagePreview
    v-if="previewOpen && previewUrl"
    :url="previewUrl"
    :images="previewImages"
    :start-index="previewStartIndex"
    @close="previewOpen = false"
  />

  <!-- 收藏 / 备注成功后的轻提示（固定右下角，不参与三栏布局） -->
  <div v-if="toast" class="app-toast" :class="toast.kind">{{ toast.text }}</div>
</template>

<style scoped>
/* 重试按钮定位在主图区域右下角，不压到缩略图栏（外框内边距 8 + 栏高 64 + 间距 8 + 边距 8） */
.cover-reload-btn {
  bottom: calc(64px + 8px + 8px + 8px);
}

/* 待处理任务区（待安装 / 待完成登记）：金边卡片，与详情面板既有语言一致 */
.dv-pending {
  display: flex;
  flex-direction: column;
  gap: 6px;
  margin: 8px 0 10px;
  padding: 9px 11px;
  border: 1px solid rgba(var(--accent-rgb), 0.5);
  border-radius: 4px;
  background: rgba(var(--badge-tool-rgb), 0.5);
}
.dv-pending-head {
  display: flex;
  align-items: baseline;
  gap: 8px;
  flex-wrap: wrap;
}
.dv-pending-badge {
  flex: 0 0 auto;
  padding: 1px 7px;
  border-radius: 3px;
  border: 1px solid rgba(var(--accent-rgb), 0.65);
  color: var(--accent-bright);
  font-size: calc(11px * var(--global-scale));
  letter-spacing: calc(0.4px * var(--ui-tracking));
}
.dv-pending-badge.status {
  border-color: rgba(var(--danger-rgb), 0.6);
  color: var(--danger-text);
}
.dv-pending-note {
  flex: 1 1 160px;
  min-width: 0;
  color: var(--text-dim);
  font-size: calc(11.5px * var(--global-scale));
  line-height: 1.5;
}
.dv-pending-path {
  color: var(--text-dim);
  font-size: calc(11px * var(--global-scale));
  word-break: break-all;
}
.dv-pending-btn {
  align-self: flex-start;
}
.dv-pending-error {
  color: var(--danger-text);
  font-size: calc(11.5px * var(--global-scale));
  line-height: 1.5;
}

/* 数据模组提示条：红金边框 + 羊皮纸底，与「可更新」面板同族但语气更克制（不是错误） */
.dv-datamod-warn {
  display: flex;
  align-items: flex-start;
  gap: 8px;
  margin: 8px 0 4px;
  padding: 9px 11px;
  border: 1px solid rgba(var(--accent-rgb), 0.6);
  border-radius: 4px;
  background: rgba(var(--badge-tool-rgb), 0.55);
  color: var(--parch);
  font-size: calc(12px * var(--global-scale));
  line-height: 1.55;
  letter-spacing: calc(0.3px * var(--ui-tracking));
}
.dv-datamod-warn .dv-warn-icon {
  flex: 0 0 auto;
  font-size: calc(13px * var(--global-scale));
  line-height: 1.4;
}

/* v0.6：未安装收藏条目的「下载安装」主按钮（与更新按钮同一金色主按钮风格） */
.install-btn {
  padding: 6px 14px;
  letter-spacing: calc(0.6px * var(--ui-tracking));
  white-space: nowrap;
}

/* 辅助操作行统一间距 */
.dv-action-secondary {
  gap: 8px;
  flex-wrap: wrap;
}
</style>
