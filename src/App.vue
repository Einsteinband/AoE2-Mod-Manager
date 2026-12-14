<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import AppShell from "./components/layout/AppShell.vue";
import ModToolbar from "./components/common/ModToolbar.vue";
import OnlineBrowser from "./components/OnlineBrowser.vue";
import FavoritesBrowser from "./components/favorites/FavoritesBrowser.vue";
import FavoritesNav from "./components/favorites/FavoritesNav.vue";
import SettingsModal from "./components/SettingsModal.vue";
import DownloadManager from "./components/DownloadManager.vue";
import ReleaseHistoryList from "./components/ReleaseHistoryList.vue";
import LocalBrowser from "./components/local/LocalBrowser.vue";
import {
  FONT_FAMILY_VARS,
  INSTALLED_CARD_DECOR_DEFAULTS,
  TYPOGRAPHY_DEFAULTS,
  appVersion,
  getSettings,
  normalizeInstalledCardDecor,
  normalizeTypography,
  openExternalUrl,
  saveInstalledCardDecorPrefs,
  saveTypographyPrefs,
  setAccent,
  setLocale as persistLocale,
  setTheme,
  type InstalledCardDecorPrefs,
  type TypographyPrefs,
  type UiAccent,
  type UiFontFamily,
} from "./api";
import { releaseHistory } from "./releaseHistory";
import {
  markReleaseHistorySeen,
  readReleaseHistorySeen,
  shouldShowReleaseHistory,
} from "./releaseHistoryTrigger";
import type { ScanReport } from "./types";
import {
  ACCENT_CSS_VARS,
  DEFAULT_ACCENT,
  getAccentPalette,
  isAccentId,
  normalizeAccentTheme,
} from "./config/accentThemes";
import { applyLocale, detectSystemLocale, normalizeLocale } from "./i18n";
import { getTranslateSettings } from "./online/service";
import { kickIndexSync } from "./online/indexSync";
import { startIndexStatusWatch } from "./online/indexStatusStore";
import { startDetailBackfillWatch } from "./online/detailBackfillStore";
import { initDownloadQueue, onTaskSettled } from "./online/downloadQueue";
import { subscribeDiagnosisNotify } from "./online/diagnosisNotify";
import { startNetworkMonitoring, stopNetworkMonitoring } from "./online/networkMonitor";
import { hydrateFavoriteMeta } from "./favoriteMeta";
import { normalizeBackendError } from "./format";
import { SORT_OPTIONS } from "./online/types";
import { supportsOnlineOrderToggle } from "./online/sortDirection";
import { useToast } from "./composables/useToast";
import { installNativeContextMenuGuard } from "./composables/contextMenuGuard";
import { useFavorites } from "./favorites/useFavorites";
import { useViewPrefs } from "./composables/useViewPrefs";
import {
  normalizeOnlineSortForSetting,
  onlineSizeSortEnabled,
  visibleOnlineSortOptions,
} from "./composables/online/onlineSizeSortSetting";
import {
  applyTranslateSettings,
  syncUiLocale,
} from "./online/translation";
import {
  ensureStartupSession,
  localSearchEnabled,
  openSettingsNonce,
  sessionEpoch,
  startLoginForcedPurgeTest,
} from "./sessionState";
import { ensureUserData } from "./userData";
import { useGameLaunch } from "./composables/useGameLaunch";

/**
 * 应用外壳：只负责应用级职责。
 *
 * - 页面模式切换（本地/在线）
 * - 全局布局（AppShell 四层）
 * - 主题、排版、语言
 * - 全局弹窗（SettingsModal、版本更新说明）
 * - 全局下载管理器
 * - 应用初始化（登录态、设置读取、数据预热）
 *
 * 本地页面的全部业务逻辑在 LocalBrowser.vue 中。
 */

// ---------------- 页面模式 ----------------
// favorites = 独立收藏工作区（官方在线信息 + 本机安装状态），由顶栏右侧收藏入口进入，
// 顶层「本地 / 在线」只决定浏览页，不参与、不过滤收藏内容。
const mode = ref<"local" | "online" | "favorites">("local");

/**
 * 顶部「本地模组 / 在线模组」的高亮上下文：
 * 进入收藏后 mode 变成 favorites，但顶部仍需保留“从哪个主板块进入收藏”的高亮，
 * 因此单独记住最后一次非收藏板块，避免收藏态把两个板块一起置为未选中。
 */
const lastMainSection = ref<"local" | "online">("local");
const mainSection = computed<"local" | "online">(() =>
  mode.value === "favorites" ? lastMainSection.value : mode.value,
);
watch(
  mode,
  (next) => {
    if (next !== "favorites") lastMainSection.value = next;
  },
  { immediate: true },
);

/** 共享收藏工作区：侧栏计数与二级分类都读这里，避免每个入口各建一套状态 */
const favoritesWorkspace = useFavorites();

/** 顶栏收藏入口：进入收藏工作区并切到对应分类 */
function openFavorites(scope: "all" | "installed" | "uninstalled"): void {
  favoritesWorkspace.scope.value = scope;
  mode.value = "favorites";
}

// ---------------- 收藏页搜索/排序（顶栏持有） ----------------
const favoritesSearch = ref("");
const favoritesSort = ref("updated");
const favoritesOrder = ref<"DESC" | "ASC">("DESC");
const favoritesRef = ref<InstanceType<typeof FavoritesBrowser> | null>(null);

/** 收藏排序项：最后更新 / 名称 / 订阅数（全部基于官方在线信息） */
const favoritesSortOptions = computed(() => [
  { value: "updated", label: t("toolbar.sortUpdated") },
  { value: "name", label: t("toolbar.sortName") },
  { value: "installs", label: t("favorites.sortInstalls") },
]);

// ---------------- 在线页搜索/排序（顶栏持有） ----------------
const onlineQuery = ref("");
const onlineQueryDraft = ref("");
const onlineSort = ref(SORT_OPTIONS[0].value);
const onlineOrder = ref<"DESC" | "ASC">("DESC");
const onlineRef = ref<InstanceType<typeof OnlineBrowser> | null>(null);

/** 官方搜索防抖：输入停顿后才把词写入已提交 query，避免连续输入刷请求 */
const ONLINE_SEARCH_DEBOUNCE_MS = 350;
let onlineSearchTimer: number | null = null;

function applyOnlineSearch(): void {
  const next = onlineQueryDraft.value.trim();
  // 与当前已提交词一致就不重复触发；清空也会走到这里，恢复默认官方列表
  if (next !== onlineQuery.value) onlineQuery.value = next;
}

watch(onlineQueryDraft, () => {
  if (onlineSearchTimer !== null) window.clearTimeout(onlineSearchTimer);
  onlineSearchTimer = window.setTimeout(applyOnlineSearch, ONLINE_SEARCH_DEBOUNCE_MS);
});

function resetOnlineSearch() {
  onlineQueryDraft.value = "";
  onlineQuery.value = "";
}

onBeforeUnmount(() => {
  if (onlineSearchTimer !== null) window.clearTimeout(onlineSearchTimer);
});

watch(sessionEpoch, (epoch) => {
  if (epoch > 0) void kickIndexSync(epoch);
});

// ---------------- i18n ----------------
const { t, locale } = useI18n();
const currentLocale = computed(() => String(locale.value));

// ---------------- Toast + 视图偏好 ----------------
const { toast, showToast } = useToast();
// 诊断通知桥：复用全局 Toast 浮动气泡，不另建通知系统
const offDiagnosisNotify = subscribeDiagnosisNotify((req) => {
  showToast(t(req.key, req.params ?? {}), req.kind);
});
const { viewMode, cardSize, applyFromSettings: applyViewPrefs } = useViewPrefs();

// ---------------- 本地页引用（LocalBrowser template ref） ----------------
const localRef = ref<InstanceType<typeof LocalBrowser> | null>(null);
const modRoot = ref<string | null | undefined>(undefined);
const localSearch = ref("");
const localSortModel = ref("name");
const localOrder = ref<"DESC" | "ASC">("DESC");

/** 本地排序项（i18n 文案） */
const localSortOptions = computed(() => [
  { value: "name", label: t("toolbar.sortName") },
  { value: "updated", label: t("toolbar.sortUpdated") },
  { value: "size", label: t("toolbar.sortFileSize") },
  { value: "download", label: t("toolbar.sortDownload") },
  { value: "priority", label: t("toolbar.sortPriority") },
  { value: "folder", label: t("toolbar.sortFolder") },
]);
const localOrderLabels = computed(() => ({
  desc: t("online.sortDesc"),
  asc: t("online.sortAsc"),
}));

const onlineSortOptions = computed(() =>
  visibleOnlineSortOptions.value.map((opt) => ({ value: opt.value, label: t(opt.labelKey) })),
);
const onlineOrderLabels = computed(() => ({
  desc: t("online.sortDesc"),
  asc: t("online.sortAsc"),
}));
const onlineShowOrderToggle = computed(() => supportsOnlineOrderToggle(onlineSort.value));

watch(onlineSizeSortEnabled, () => {
  onlineSort.value = normalizeOnlineSortForSetting(onlineSort.value);
});

// ---------------- 主题 ----------------
type Theme = "dark" | "light";
const THEME_CACHE_KEY = "aoe2mm.theme";

function normalizeTheme(raw: unknown): Theme {
  return String(raw ?? "").toLowerCase() === "light" ? "light" : "dark";
}
function readCachedTheme(): Theme {
  try {
    return normalizeTheme(window.localStorage.getItem(THEME_CACHE_KEY));
  } catch {
    return "dark";
  }
}
function applyTheme(next: Theme) {
  document.documentElement.setAttribute("data-theme", next);
  try {
    window.localStorage.setItem(THEME_CACHE_KEY, next);
  } catch { /* 忽略 */ }
}
const theme = ref<Theme>(readCachedTheme());
let themeReady = false;
applyTheme(theme.value);

watch(theme, (next) => {
  applyTheme(next);
  applyAccentPalette(accent.value, next);
  if (!themeReady) return;
  void setTheme(next).catch((e) => console.warn("[theme] failed to save", e));
});

// ---------------- 强调色（与明暗模式正交，驱动选中 / 主按钮 / 反馈 / Focus 等强调层） ----------------
const ACCENT_CACHE_KEY = "aoe2mm.accent";

function readCachedAccent(): UiAccent {
  try {
    return normalizeAccentTheme(window.localStorage.getItem(ACCENT_CACHE_KEY));
  } catch {
    return DEFAULT_ACCENT;
  }
}

/** 把当前强调色对应明暗档位的调色板写进根节点 CSS 变量（注册表为唯一色值来源） */
function applyAccentPalette(accentId: UiAccent, mode: Theme) {
  const palette = getAccentPalette(accentId, mode);
  const root = document.documentElement;
  for (const { field, cssVar } of ACCENT_CSS_VARS) {
    root.style.setProperty(cssVar, palette[field]);
  }
}

function applyAccent(next: UiAccent) {
  document.documentElement.setAttribute("data-accent", next);
  applyAccentPalette(next, theme.value);
  try {
    window.localStorage.setItem(ACCENT_CACHE_KEY, next);
  } catch { /* 忽略 */ }
}
const accent = ref<UiAccent>(readCachedAccent());
let accentReady = false;
applyAccent(accent.value);

watch(accent, (next) => {
  applyAccent(next);
  if (!accentReady) return;
  // 写入侧防护：注册表外的 ID 不落盘（防御外部字符串 / 坏值被当成有效主题色保存）
  if (!isAccentId(next)) return;
  void setAccent(next).catch((e) => console.warn("[accent] failed to save", e));
});

// ---------------- 详情页辅助按钮样式：图标（默认）/ 原始文字 ----------------
type DetailButtonMode = "icon" | "text";
const DETAIL_BTN_MODE_CACHE_KEY = "aoe2mm.detailButtonMode";

function normalizeDetailBtnMode(raw: unknown): DetailButtonMode {
  return String(raw ?? "").toLowerCase() === "text" ? "text" : "icon";
}
function readCachedDetailBtnMode(): DetailButtonMode {
  try {
    return normalizeDetailBtnMode(window.localStorage.getItem(DETAIL_BTN_MODE_CACHE_KEY));
  } catch {
    return "icon";
  }
}
function applyDetailBtnMode(next: DetailButtonMode) {
  document.documentElement.dataset.detailButtonMode = next;
  try {
    window.localStorage.setItem(DETAIL_BTN_MODE_CACHE_KEY, next);
  } catch { /* 忽略 */ }
}
const detailButtonMode = ref<DetailButtonMode>(readCachedDetailBtnMode());
applyDetailBtnMode(detailButtonMode.value);

watch(detailButtonMode, (next) => {
  applyDetailBtnMode(next);
});

// ---------------- 顶栏按钮文字：隐藏后「启动游戏」与「收藏」只保留图标（默认显示文字） ----------------
const HIDE_TOPBAR_TEXT_KEY = "aoe2mm.hideTopButtonText";

function readCachedHideTopbarText(): boolean {
  try {
    return window.localStorage.getItem(HIDE_TOPBAR_TEXT_KEY) === "1";
  } catch {
    return false;
  }
}
function persistHideTopbarText(next: boolean) {
  try {
    window.localStorage.setItem(HIDE_TOPBAR_TEXT_KEY, next ? "1" : "0");
  } catch { /* 忽略 */ }
}
/** 只影响这两个按钮；其它按钮的文字、点击行为、提示与 aria-label 一律不变 */
const hideTopButtonText = ref<boolean>(readCachedHideTopbarText());

watch(hideTopButtonText, (next) => {
  persistHideTopbarText(next);
});

// ---------------- 排版（三层 CSS 变量） ----------------
const TYPO_CACHE_KEY = "aoe2mm.typography.v2";

function readCachedTypography(): TypographyPrefs {
  try {
    const raw = window.localStorage.getItem(TYPO_CACHE_KEY);
    if (!raw) return { ...TYPOGRAPHY_DEFAULTS };
    return normalizeTypography(JSON.parse(raw));
  } catch {
    return { ...TYPOGRAPHY_DEFAULTS };
  }
}

function applyTypography(next: TypographyPrefs) {
  const root = document.documentElement;
  const prefs = normalizeTypography(next);
  const baseFamily = FONT_FAMILY_VARS[prefs.fontFamily];
  const useLatinStack = prefs.latinFont && currentLocale.value !== "zh";
  root.style.setProperty(
    "--app-font-family",
    useLatinStack ? `var(--font-latin), ${baseFamily}` : baseFamily,
  );
  root.style.setProperty("--ui-font-weight", String(prefs.uiFontWeight));
  root.style.setProperty("--ui-font-weight-strong", prefs.uiFontWeight >= 600 ? "700" : "600");
  root.style.setProperty("--global-scale", String(prefs.globalScale / 100));
  root.style.setProperty("--reader-font-size", `${prefs.readerFontSize}px`);
  root.style.setProperty("--reader-line-height", String(prefs.readerLineHeight));
  root.style.setProperty("--reader-font-weight", String(prefs.readerFontWeight));
  root.style.setProperty("--card-font-size", `${prefs.cardFontSize}px`);
  root.style.setProperty("--card-font-weight", String(prefs.cardFontWeight));
  try {
    window.localStorage.setItem(TYPO_CACHE_KEY, JSON.stringify(prefs));
  } catch { /* 忽略 */ }
}

const cachedTypography = readCachedTypography();
const uiFontFamily = ref<UiFontFamily>(cachedTypography.fontFamily);
const uiFontWeight = ref<number>(cachedTypography.uiFontWeight);
const globalFontScale = ref<number>(cachedTypography.globalScale);
const readerFontSize = ref<number>(cachedTypography.readerFontSize);
const readerLineHeight = ref<number>(cachedTypography.readerLineHeight);
const readerFontWeight = ref<number>(cachedTypography.readerFontWeight);
const cardFontSize = ref<number>(cachedTypography.cardFontSize);
const cardFontWeight = ref<number>(cachedTypography.cardFontWeight);
const latinFont = ref<boolean>(cachedTypography.latinFont);

function currentTypography(): TypographyPrefs {
  return normalizeTypography({
    fontFamily: uiFontFamily.value,
    uiFontWeight: uiFontWeight.value,
    globalScale: globalFontScale.value,
    readerFontSize: readerFontSize.value,
    readerLineHeight: readerLineHeight.value,
    readerFontWeight: readerFontWeight.value,
    cardFontSize: cardFontSize.value,
    cardFontWeight: cardFontWeight.value,
    latinFont: latinFont.value,
  });
}

let typographyReady = false;
let persistedTypography: TypographyPrefs = { ...cachedTypography };
let typographyTimer: ReturnType<typeof setTimeout> | null = null;

function sameTypography(a: TypographyPrefs, b: TypographyPrefs): boolean {
  return (
    a.fontFamily === b.fontFamily &&
    a.uiFontWeight === b.uiFontWeight &&
    a.globalScale === b.globalScale &&
    a.readerFontSize === b.readerFontSize &&
    a.readerLineHeight === b.readerLineHeight &&
    a.readerFontWeight === b.readerFontWeight &&
    a.cardFontSize === b.cardFontSize &&
    a.cardFontWeight === b.cardFontWeight &&
    a.latinFont === b.latinFont
  );
}

applyTypography(cachedTypography);

watch(currentLocale, () => applyTypography(currentTypography()));

watch(
  [uiFontFamily, uiFontWeight, globalFontScale, readerFontSize, readerLineHeight, readerFontWeight, cardFontSize, cardFontWeight, latinFont],
  () => {
    const next = currentTypography();
    applyTypography(next);
    if (!typographyReady) return;
    if (sameTypography(next, persistedTypography)) return;
    if (typographyTimer) clearTimeout(typographyTimer);
    typographyTimer = setTimeout(() => {
      if (sameTypography(next, persistedTypography)) return;
      persistedTypography = next;
      void saveTypographyPrefs(next).catch((e) => console.warn("[typography] failed", e));
    }, 300);
  },
);

onBeforeUnmount(() => {
  if (typographyTimer) clearTimeout(typographyTimer);
});

// ---------------- 已安装卡片装饰开关（背景 / 左侧条 / 右下角斜纹） ----------------
const DECOR_CACHE_KEY = "aoe2mm.installedCardDecor.v1";

function readCachedDecor(): InstalledCardDecorPrefs {
  try {
    const raw = window.localStorage.getItem(DECOR_CACHE_KEY);
    if (!raw) return { ...INSTALLED_CARD_DECOR_DEFAULTS };
    return normalizeInstalledCardDecor(JSON.parse(raw));
  } catch {
    return { ...INSTALLED_CARD_DECOR_DEFAULTS };
  }
}

function applyDecor(next: InstalledCardDecorPrefs) {
  const root = document.documentElement;
  const prefs = normalizeInstalledCardDecor(next);
  root.dataset.installedCardBg = prefs.cardBg ? "on" : "off";
  root.dataset.installedCardBar = prefs.sideBar ? "on" : "off";
  root.dataset.installedCardStripes = prefs.cornerStripes ? "on" : "off";
  try {
    window.localStorage.setItem(DECOR_CACHE_KEY, JSON.stringify(prefs));
  } catch { /* 忽略 */ }
}

const cachedDecor = readCachedDecor();
const installedCardBg = ref<boolean>(cachedDecor.cardBg);
const installedCardBar = ref<boolean>(cachedDecor.sideBar);
const installedCardStripes = ref<boolean>(cachedDecor.cornerStripes);

function currentDecor(): InstalledCardDecorPrefs {
  return normalizeInstalledCardDecor({
    cardBg: installedCardBg.value,
    sideBar: installedCardBar.value,
    cornerStripes: installedCardStripes.value,
  });
}

let decorReady = false;
let persistedDecor: InstalledCardDecorPrefs = { ...cachedDecor };
let decorTimer: ReturnType<typeof setTimeout> | null = null;

function sameDecor(a: InstalledCardDecorPrefs, b: InstalledCardDecorPrefs): boolean {
  return a.cardBg === b.cardBg && a.sideBar === b.sideBar && a.cornerStripes === b.cornerStripes;
}

applyDecor(cachedDecor);

// ---------------- 卡片侧边栏位置 + 「已启用状态侧边栏」（localStorage 持久化） ----------------
/**
 * 这两项与上面的「已安装卡片装饰」独立：
 * 上面的开关落 Rust settings.json（不改 Rust 协议），这里只走 localStorage，
 * 默认值与旧行为一致（身份条在左；新的已启用绿条开启、也在左）。
 */
type CardBarSide = "left" | "right";
interface CardBarPrefs {
  installedSide: CardBarSide;
  enabledOn: boolean;
  enabledSide: CardBarSide;
  /** 卡片内「标题区 ↔ 信息区」之间的淡虚线（纯装饰，默认显示） */
  dividerOn: boolean;
  /** 模组列表底部中央的「回到列表顶部」悬浮按钮（默认显示） */
  backToTopOn: boolean;
}
const CARD_BAR_KEY = "aoe2mm:cardBarPrefs";
const CARD_BAR_DEFAULTS: CardBarPrefs = {
  installedSide: "left",
  enabledOn: true,
  enabledSide: "left",
  dividerOn: true,
  backToTopOn: true,
};

function normalizeCardBarSide(value: unknown): CardBarSide {
  return value === "right" ? "right" : "left";
}

function readCachedCardBars(): CardBarPrefs {
  try {
    const raw = window.localStorage.getItem(CARD_BAR_KEY);
    if (!raw) return { ...CARD_BAR_DEFAULTS };
    const parsed = JSON.parse(raw) as Partial<Record<keyof CardBarPrefs, unknown>> | null;
    return {
      installedSide: normalizeCardBarSide(parsed?.installedSide),
      enabledOn: typeof parsed?.enabledOn === "boolean" ? parsed.enabledOn : true,
      enabledSide: normalizeCardBarSide(parsed?.enabledSide),
      dividerOn: typeof parsed?.dividerOn === "boolean" ? parsed.dividerOn : true,
      backToTopOn: typeof parsed?.backToTopOn === "boolean" ? parsed.backToTopOn : true,
    };
  } catch {
    return { ...CARD_BAR_DEFAULTS };
  }
}

function applyCardBars(next: CardBarPrefs) {
  const root = document.documentElement;
  root.dataset.installedCardBarSide = next.installedSide;
  root.dataset.enabledCardBar = next.enabledOn ? "on" : "off";
  root.dataset.enabledCardBarSide = next.enabledSide;
  root.dataset.cardDivider = next.dividerOn ? "on" : "off";
  root.dataset.backToTop = next.backToTopOn ? "on" : "off";
}

const cachedCardBars = readCachedCardBars();
const installedCardBarSide = ref<CardBarSide>(cachedCardBars.installedSide);
const enabledCardBar = ref<boolean>(cachedCardBars.enabledOn);
const enabledCardBarSide = ref<CardBarSide>(cachedCardBars.enabledSide);
const cardDivider = ref<boolean>(cachedCardBars.dividerOn);
const backToTopOn = ref<boolean>(cachedCardBars.backToTopOn);

applyCardBars(cachedCardBars);

watch(
  [installedCardBarSide, enabledCardBar, enabledCardBarSide, cardDivider, backToTopOn],
  () => {
    const next: CardBarPrefs = {
      installedSide: installedCardBarSide.value,
      enabledOn: enabledCardBar.value,
      enabledSide: enabledCardBarSide.value,
      dividerOn: cardDivider.value,
      backToTopOn: backToTopOn.value,
    };
    applyCardBars(next);
    try {
      window.localStorage.setItem(CARD_BAR_KEY, JSON.stringify(next));
    } catch { /* 忽略 */ }
  },
);

watch(
  [installedCardBg, installedCardBar, installedCardStripes],
  () => {
    const next = currentDecor();
    applyDecor(next);
    if (!decorReady) return;
    if (sameDecor(next, persistedDecor)) return;
    if (decorTimer) clearTimeout(decorTimer);
    decorTimer = setTimeout(() => {
      if (sameDecor(next, persistedDecor)) return;
      persistedDecor = next;
      void saveInstalledCardDecorPrefs(next).catch((e) => console.warn("[installed-card-decor] failed", e));
    }, 300);
  },
);

onBeforeUnmount(() => {
  if (decorTimer) clearTimeout(decorTimer);
});

// ---------------- 顶栏「启动游戏」 ----------------
const { launching: gameLaunching, launch: launchGameNow } = useGameLaunch({
  notify: showToast,
  normalizeError: normalizeBackendError,
  openGameRootSettings,
  texts: () => ({
    started: t("toolbar.launchGameStarted"),
    needRoot: t("toolbar.launchGameNoRoot"),
  }),
});

// ---------------- 设置弹窗 ----------------
const showSettings = ref(false);
const settingsInitialTab = ref<"general" | "appearance" | "network" | "local" | "online" | "storage" | "about">("general");
const settingsFocusGameRoot = ref(false);

watch(openSettingsNonce, () => { showSettings.value = true; });

function closeSettings() {
  showSettings.value = false;
  settingsFocusGameRoot.value = false;
  settingsInitialTab.value = "general";
}

function openGameRootSettings() {
  settingsInitialTab.value = "general";
  settingsFocusGameRoot.value = true;
  showSettings.value = true;
}

/**
 * 设置 → 通用「更换根目录」：后端已经按新根目录重扫完，这里只把结果交给本地页接管。
 * 旧实现把这个事件接到 openGameRootSettings（= 打开设置 + 闪烁游戏根目录），
 * 而按钮本身就在设置页里，所以点下去毫无反应。
 */
function onModRootChanged(report: ScanReport): void {
  localRef.value?.applyReport(report);
}

// ---------------- 作者主页 ----------------
const AUTHOR_URL = "https://github.com/Einsteinband";
async function openAuthorPage() {
  try { await openExternalUrl(AUTHOR_URL); } catch (e) { showToast(normalizeBackendError(e), "error"); }
}

// ---------------- 安装后更新日志弹窗（R205：完整历史 + 中英切换 + 定位本次安装版本） ----------------
/**
 * 弹窗打开时记录「本次刚安装的版本」；null = 不显示。
 * 内容来自随包构建的完整历史（src/releaseHistory.ts），不触网、不读 GitHub Release 正文。
 * 是否该弹、标记怎么读写由 releaseHistoryTrigger.ts 负责（纯函数，可单测）。
 */
const installedVersion = ref<string | null>(null);
let versionHistoryChecked = false;

/**
 * 只有「当前运行版本 ≠ 上次已展示过的版本」才弹：
 * 正常启动（版本没变）、检查更新、下载但未安装都不会触发。
 * 读不到版本时不写标记，下次启动重试，绝不静默漏掉。
 */
async function showVersionHistoryIfNeeded() {
  if (versionHistoryChecked) return;
  versionHistoryChecked = true;
  let current = "";
  try {
    current = await appVersion();
  } catch (e) {
    console.warn("[release-history] failed to read the current version", e);
    versionHistoryChecked = false;
    return;
  }
  if (!current) {
    // 版本号读成空串：不写标记，放行本次会话内的重试
    versionHistoryChecked = false;
    return;
  }
  if (!shouldShowReleaseHistory(readReleaseHistorySeen(), current)) return;
  installedVersion.value = current;
}

/** 关闭即视为已读：同一版本不会在下次普通启动时重复弹出 */
function dismissVersionHistory() {
  const v = installedVersion.value;
  if (v) markReleaseHistorySeen(v);
  installedVersion.value = null;
}

// ---------------- 下载队列完成 → 通知本地页重扫 ----------------
let offDownloadSettled: (() => void) | null = null;

// ---------------- 应用级右键守卫：普通区域不弹浏览器原生菜单 ----------------
// 卡片区域（`.mod-card`）保留原有自定义右键菜单，守卫只负责拦掉其余区域的默认行为。
let disposeContextMenuGuard: (() => void) | null = null;

// ---------------- 切页保护：排序模式有未保存改动时不允许切到在线 ----------------
// 收藏是独立工作区：进入收藏既不销毁本地网格（KeepAlive 保留），也不改本地排序状态，
// 所以这里必须先放行 favorites —— 历史上把收藏也套用「未保存排序就退回本地页」的守卫，
// 会让「在线 / 本地 → 点击我的收藏」被强行弹回 LocalBrowser。
watch(mode, (next) => {
  if (next === "local") return;
  if (next === "favorites") {
    // 收藏页每次进入都重新对齐「在线信息 + 本地状态」
    void favoritesRef.value?.refresh();
    return;
  }
  if (localRef.value?.sortBlocksRescan) {
    mode.value = "local";
    showToast(t("sort.unsavedBlock"), "error");
    return;
  }
  localRef.value?.exitSortMode();
});

// ---------------- 语言切换联动 ----------------
watch(locale, (next) => { syncUiLocale(String(next)); });

// ---------------- 启动初始化 ----------------
onMounted(async () => {
  void ensureStartupSession();
  // 普通区域屏蔽浏览器原生右键菜单；卡片区域交给卡片自身处理（见 contextMenuGuard）
  disposeContextMenuGuard = installNativeContextMenuGuard();
  // 开发专用：把强制 purge=true 的干净 SSO 重登入口挂到全局，供下一次 C 级验证从控制台触发。
  // release 构建 `import.meta.env.DEV` 为 false，此块不执行，也不产生任何可见 UI。
  if (import.meta.env.DEV) {
    window.__aoe2mmDev = { startLoginForcedPurgeTest };
  }
  void initDownloadQueue();
  startNetworkMonitoring();
  // 底部状态栏的索引进度：全局观察器（自动任务由 Rust 启动，前端只负责订阅与展示）
  void startIndexStatusWatch();
  // 详情缓存补齐进度：独立全局观察器，与索引状态并列展示
  void startDetailBackfillWatch();
  void ensureUserData().then(() => hydrateFavoriteMeta()).catch(() => undefined);
  // 收藏工作区只建一次：启动时预热计数，侧栏在任何页面都能显示收藏 / 本地模组 / 在线模组数量
  void favoritesWorkspace.refresh();

  // 下载完成 → 通知 LocalBrowser 重扫
  offDownloadSettled = onTaskSettled((task) => {
    if (task.status !== "done") return;
    localRef.value?.refresh();
    // 安装 / 卸载只改收藏的本地状态：刷新共享工作区，侧栏计数与收藏内部分类一起更新，
    // 信息区保持官方来源（收藏页没挂载时也要更新，否则本地 / 在线页的侧栏计数会过期）。
    void favoritesWorkspace.refresh();
  });

  try {
    const settings = await getSettings();
    localSearchEnabled.value = settings.enableLocalSearch === true;
    applyViewPrefs(settings);
    theme.value = normalizeTheme(settings.theme);
    applyTheme(theme.value);
    themeReady = true;
    accent.value = normalizeAccentTheme(settings.accent);
    applyAccent(accent.value);
    accentReady = true;

    const typoPrefs = normalizeTypography({
      fontFamily: settings.uiFontFamily,
      uiFontWeight: settings.uiFontWeight,
      globalScale: settings.globalFontScale,
      readerFontSize: settings.readerFontSize,
      readerLineHeight: settings.readerLineHeight,
      readerFontWeight: settings.readerFontWeight,
      cardFontSize: settings.cardFontSize,
      cardFontWeight: settings.cardFontWeight,
    });
    uiFontFamily.value = typoPrefs.fontFamily;
    uiFontWeight.value = typoPrefs.uiFontWeight;
    globalFontScale.value = typoPrefs.globalScale;
    readerFontSize.value = typoPrefs.readerFontSize;
    readerLineHeight.value = typoPrefs.readerLineHeight;
    readerFontWeight.value = typoPrefs.readerFontWeight;
    cardFontSize.value = typoPrefs.cardFontSize;
    cardFontWeight.value = typoPrefs.cardFontWeight;
    applyTypography(typoPrefs);
    persistedTypography = { ...typoPrefs };
    typographyReady = true;

    const decorPrefs = normalizeInstalledCardDecor({
      cardBg: settings.installedCardBgEnabled,
      sideBar: settings.installedCardBarEnabled,
      cornerStripes: settings.installedCardStripesEnabled,
    });
    installedCardBg.value = decorPrefs.cardBg;
    installedCardBar.value = decorPrefs.sideBar;
    installedCardStripes.value = decorPrefs.cornerStripes;
    applyDecor(decorPrefs);
    persistedDecor = { ...decorPrefs };
    decorReady = true;

    const savedLocale = normalizeLocale(settings.locale);
    applyLocale(savedLocale ?? detectSystemLocale());
    if (!savedLocale) void persistLocale(locale.value).catch(() => undefined);

    try {
      const translateView = await getTranslateSettings();
      applyTranslateSettings(translateView, String(locale.value));
    } catch { /* 忽略 */ }

    // 把 modRoot 传给 LocalBrowser，触发它的初始化扫描
    modRoot.value = settings.modRoot ?? null;
  } catch {
    modRoot.value = null;
  }

  // 安装后更新日志（首次启动向导优先，这里等一会儿再弹，避免两个浮层叠在一起）
  const checkVersionNotes = () => { void showVersionHistoryIfNeeded(); };
  // LocalBrowser 的 showWizard 状态由它自己管理，这里简单延迟弹出版本说明
  setTimeout(checkVersionNotes, 500);
});

onBeforeUnmount(() => {
  offDownloadSettled?.();
  offDiagnosisNotify();
  stopNetworkMonitoring();
  disposeContextMenuGuard?.();
  disposeContextMenuGuard = null;
});
</script>

<template>
  <AppShell
    v-model:mode="mode"
    :main-section="mainSection"
    :author-url="AUTHOR_URL"
    :warning-count="localRef?.warnings?.length ?? 0"
    @open-author="openAuthorPage"
    @open-settings="showSettings = true"
    @toggle-warnings="localRef?.toggleWarnings?.()"
  >
    <!-- 顶栏工具栏 -->
    <template #toolbar>
      <!-- 本地模式 -->
      <ModToolbar
        v-if="mode === 'local'"
        v-model:search="localSearch"
        v-model:sort="localSortModel"
        v-model:order="localOrder"
        v-model:view-mode="viewMode"
        :search-placeholder="localRef?.sortMode ? t('sort.searchDisabled') : t('search.placeholder')"
        :search-disabled="localRef?.sortMode ?? false"
        :sort-options="localSortOptions"
        :sort-disabled="localRef?.sortMode ?? false"
        :sort-title="localRef?.sortMode ? t('sort.sortDisabled') : t('toolbar.sortLabel')"
        :order-labels="localSortModel === 'size' ? localOrderLabels : null"
        :order-title="t('online.orderLabel')"
        :show-view-switch="false"
      >
        <template #extra>
          <button
            type="button"
            class="icon-btn refresh-btn"
            :disabled="(localRef?.loading ?? true) || !localRef?.hasReport"
            :title="t('toolbar.rescan')"
            :aria-label="t('toolbar.rescan')"
            @click="localRef?.rescan()"
          >
            <svg viewBox="0 0 24 24" aria-hidden="true">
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
        </template>
      </ModToolbar>

      <!-- 在线模式：输入即防抖自动触发（无独立搜索按钮） -->
      <ModToolbar
        v-else-if="mode === 'online'"
        v-model:search="onlineQueryDraft"
        v-model:sort="onlineSort"
        v-model:order="onlineOrder"
        v-model:view-mode="viewMode"
        :search-placeholder="t('online.officialSearchPlaceholder')"
        :search-title="t('online.officialSearchHint')"
        :clear-visible="Boolean(onlineQueryDraft || onlineQuery)"
        :sort-options="onlineSortOptions"
        :sort-title="t('toolbar.sortLabel')"
        :order-labels="onlineShowOrderToggle ? onlineOrderLabels : null"
        :order-title="t('online.orderLabel')"
        :show-view-switch="false"
        @clear="resetOnlineSearch"
      >
        <template #extra>
          <button
            type="button"
            class="icon-btn refresh-btn"
            :disabled="Boolean(onlineRef?.loading)"
            :title="t('online.refreshTitle')"
            :aria-label="t('online.refresh')"
            @click="onlineRef?.refresh()"
          >
            <svg viewBox="0 0 24 24" aria-hidden="true">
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
        </template>
      </ModToolbar>

      <!-- 收藏模式：搜索 / 排序全部作用于官方在线信息，刷新重新拉齐本地状态 -->
      <ModToolbar
        v-else
        v-model:search="favoritesSearch"
        v-model:sort="favoritesSort"
        v-model:order="favoritesOrder"
        v-model:view-mode="viewMode"
        :search-placeholder="t('favorites.searchPlaceholder')"
        :sort-options="favoritesSortOptions"
        :sort-title="t('toolbar.sortLabel')"
        :order-labels="null"
        :order-title="t('online.orderLabel')"
        :show-view-switch="false"
      >
        <template #extra>
          <button
            type="button"
            class="icon-btn refresh-btn"
            :disabled="Boolean(favoritesRef?.loading)"
            :title="t('favorites.refreshTitle')"
            :aria-label="t('favorites.refresh')"
            @click="favoritesRef?.refresh()"
          >
            <svg viewBox="0 0 24 24" aria-hidden="true">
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
        </template>
      </ModToolbar>

      <!-- 顶栏右端 -->
      <div class="topbar-actions">
        <button
          type="button"
          class="launch-game-btn"
          :class="{ 'is-icon-only': hideTopButtonText }"
          :disabled="gameLaunching"
          :title="t('toolbar.launchGameTitle')"
          :aria-label="gameLaunching ? t('toolbar.launchGameBusy') : t('toolbar.launchGame')"
          @click="launchGameNow"
        >
          <span class="glyph">🎮</span>
          <span v-if="!hideTopButtonText" class="btn-text">{{ gameLaunching ? t("toolbar.launchGameBusy") : t("toolbar.launchGame") }}</span>
        </button>
        <FavoritesNav
          :active="mode === 'favorites'"
          :hide-text="hideTopButtonText"
          @open-favorites="openFavorites($event)"
        />
      </div>
    </template>

    <!-- 主体：本地页 / 在线页 -->
    <KeepAlive>
      <LocalBrowser
        v-if="mode === 'local'"
        ref="localRef"
        v-model:search="localSearch"
        v-model:sort-model="localSortModel"
        v-model:order-model="localOrder"
        :mod-root="modRoot"
        v-model:view-mode="viewMode"
        :card-size="cardSize"
      />
    </KeepAlive>

    <KeepAlive>
      <OnlineBrowser
        v-if="mode === 'online'"
        ref="onlineRef"
        v-model:query="onlineQuery"
        v-model:sort="onlineSort"
        v-model:order="onlineOrder"
        v-model:view-mode="viewMode"
        :card-size="cardSize"
      />
    </KeepAlive>

    <!-- 收藏工作区（官方在线信息 + 本机安装状态） -->
    <KeepAlive>
      <FavoritesBrowser
        v-if="mode === 'favorites'"
        ref="favoritesRef"
        :search="favoritesSearch"
        :sort="favoritesSort"
        :order="favoritesOrder"
        v-model:view-mode="viewMode"
        :card-size="cardSize"
        @open-online="mode = 'online'"
        @reset-search="favoritesSearch = ''"
      />
    </KeepAlive>

    <!-- 全局浮层 -->
    <template #overlay>
      <SettingsModal
        v-if="showSettings"
        v-model:card-size="cardSize"
        v-model:theme="theme"
        v-model:accent="accent"
        v-model:ui-font-family="uiFontFamily"
        v-model:ui-font-weight="uiFontWeight"
        v-model:global-font-scale="globalFontScale"
        v-model:reader-font-size="readerFontSize"
        v-model:reader-line-height="readerLineHeight"
        v-model:reader-font-weight="readerFontWeight"
        v-model:card-font-size="cardFontSize"
        v-model:card-font-weight="cardFontWeight"
        v-model:latin-font="latinFont"
        v-model:installed-card-bg="installedCardBg"
        v-model:installed-card-bar="installedCardBar"
        v-model:installed-card-bar-side="installedCardBarSide"
        v-model:enabled-card-bar="enabledCardBar"
        v-model:enabled-card-bar-side="enabledCardBarSide"
        v-model:card-divider="cardDivider"
    v-model:back-to-top="backToTopOn"
        v-model:installed-card-stripes="installedCardStripes"
        v-model:detail-button-mode="detailButtonMode"
        v-model:hide-top-button-text="hideTopButtonText"
        :root-path="localRef?.reportRoot ?? ''"
        :initial-tab="settingsInitialTab"
        :focus-game-root="settingsFocusGameRoot"
        @close="closeSettings"
        @root-changed="onModRootChanged"
      />

      <!-- 安装后更新日志：完整历史，默认定位到本次安装的版本 -->
      <div v-if="installedVersion" class="version-notes-backdrop">
        <div
          class="version-notes version-notes--history"
          role="dialog"
          aria-modal="true"
          aria-labelledby="release-history-title"
        >
          <header class="version-notes-head">
            <h2 id="release-history-title">
              {{ t("versionNotes.title", { version: installedVersion }) }}
            </h2>
            <span class="version-notes-sub">{{ t("releaseHistory.subtitle") }}</span>
          </header>
          <div class="version-notes-body is-history">
            <ReleaseHistoryList
              :entries="releaseHistory"
              :focus-version="installedVersion"
              scrollable
              show-focus-fallback
            />
          </div>
          <footer class="version-notes-foot">
            <button type="button" class="primary" @click="dismissVersionHistory">
              {{ t("versionNotes.confirm") }}
            </button>
          </footer>
        </div>
      </div>

      <!-- 轻量提示 -->
      <div v-if="toast" class="app-toast" :class="toast.kind">{{ toast.text }}</div>

      <!-- 全局下载管理 -->
      <DownloadManager />
    </template>
  </AppShell>
</template>

<style scoped>
.app-toast {
  bottom: 96px;
}

/* 顶栏「启动游戏」按钮 */
.topbar-actions .launch-game-btn {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  height: 30px;
  padding: 0 12px;
  /* 操作按钮不可被 flex 压缩：内在宽度由内容决定，图标 / 文字切换只由 TopBar 布局阶段负责 */
  flex: 0 0 auto;
  flex-shrink: 0;
  width: auto;
  min-width: 0;
  overflow: visible;
  text-overflow: clip;
  white-space: nowrap;
  font-family: inherit;
  font-size: calc(11.5px * var(--global-scale));
  font-weight: var(--ui-font-weight-strong);
  letter-spacing: calc(0.6px * var(--ui-tracking));
  color: var(--text-on-accent);
  background: linear-gradient(180deg, var(--gold-bright), var(--gold));
  border: 1px solid var(--gold-dim);
  border-radius: 4px;
  box-shadow: 0 0 10px rgba(var(--accent-rgb), 0.22);
}
.topbar-actions .launch-game-btn:hover:not(:disabled) {
  color: var(--text-on-accent);
  border-color: var(--gold);
  background: linear-gradient(180deg, var(--gold-bright), var(--gold));
  filter: brightness(1.08);
}
.topbar-actions .launch-game-btn:disabled {
  opacity: 0.62;
  cursor: progress;
}
.topbar-actions .launch-game-btn .glyph {
  font-size: calc(12.5px * var(--global-scale));
  line-height: 1;
}

/* 隐藏顶部按钮文字：与紧凑阶段的图标态保持同一尺寸，悬停 / 禁用 / 点击区域不变 */
.topbar-actions .launch-game-btn.is-icon-only {
  width: 36px;
  padding: 0 8px;
  justify-content: center;
  gap: 0;
}

/* 顶栏刷新 / 本地重扫：纯图标，跟随当前主题强调色，不使用固定蓝色。 */
.refresh-btn {
  width: 36px;
  padding: 0;
  justify-content: center;
  gap: 0;
  color: var(--accent-text);
  border-color: rgba(var(--accent-rgb), 0.45);
  background: var(--bg-panel-deep);
}
.refresh-btn:hover:not(:disabled) {
  color: var(--accent-bright);
  border-color: var(--accent);
  background: var(--bg-panel);
}
.refresh-btn:disabled {
  opacity: 0.55;
  cursor: progress;
}
.refresh-btn svg {
  width: 18px;
  height: 18px;
}
</style>
