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
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { save as saveFileDialog } from "@tauri-apps/plugin-dialog";
import {
  appVersion,
  diagExportPreview,
  diagExportSave,
  diagnosticsInfo,
  diagnosticsSanitizeText,
  openExternalUrl,
  openLogsDir,
  type DiagExportFinding,
  type DiagExportPreview,
  type DiagExportScope,
} from "../../api";
import { msgText, normalizeBackendError, formatBytes, translateBackendMessage, type Msg } from "../../format";
import { releaseHistory, type ReleaseHistoryEntry } from "../../releaseHistory";
import { progressPercent } from "../../update/updateFlow";
import { useAppUpdate } from "../../composables/local/useLocalUpdate";
import type { UpdateInfo } from "../../types";
import ReleaseHistoryList from "../ReleaseHistoryList.vue";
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

/**
 * 点击验收入口：展示真实 GitHub Release 信息，再用同一通知面板预览。
 *
 * R216：不再直接调用原始 `checkUpdate()`。预览数据必须与统一结论同源：
 * 已有 `githubInfo` 就复用，没有就走 `checkUpdateNow()`（同一个序号保护、同一份 facts），
 * 避免验收预览拿到一份既不受序号保护、也不写进统一状态的"第二套结论"。
 */
async function openInspectPanel(): Promise<void> {
  inspectBusy.value = true;
  inspectError.value = false;
  inspectData.value = null;
  try {
    const info = githubInfo.value ?? (await checkUpdateNow());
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

const checking = ref(false);
const checkError = ref<string | null>(null);
const cooldownLeft = ref(0);
let cooldownTimer: number | null = null;

const canCheck = computed(() => !checking.value && cooldownLeft.value === 0);

// ---------------- R207 / R212：应用内更新（统一状态层） ----------------

/**
 * 复用本地页的同一个更新控制器（模块级单例）。
 * 这里**不新建**实例：否则会重复订阅 update:state、重复探测清单，且两边状态互不相通。
 *
 * R212 起本页面不再自行比较版本或判断权威来源：
 * `updateState` 给出「有没有更新、目标版本、能不能装」，`updateConclusion` 给出可展示内容，
 * 与右下角通知面板读的是同一份结论。
 */
const appUpdate = useAppUpdate();
const {
  appUpdateView,
  canStartAppUpdate,
  canInstallPending,
  manifestAuthority,
  refreshInstallable,
  startAutoUpdate,
  installPendingUpdate,
  revealPendingPackage,
  updateState,
  updateConclusion,
  githubInfo,
  checkUpdateNow,
} = appUpdate;

/** 是否存在可展示的更新结论（与通知面板同源） */
const updateAvailable = computed<boolean>(() => updateConclusion.value !== null);

/** 目标版本：来自统一结论，不再区分 GitHub / 清单两套取值顺序 */
const displayVersion = computed<string>(() => updateConclusion.value?.version ?? "");

const hasUpdate = computed<boolean>(
  () => updateState.value.status === "available",
);

/** 是否显示「应用内更新」按钮：安装类型 + 版本一致性 + 当前没有别的动作在跑，全由状态层给出 */
const canOfferInApp = computed<boolean>(() => updateState.value.canInstall);

/**
 * R226：整个更新区域是否展示。
 *
 * 以前只看 `updateAvailable`（检查结论），检查得到 upToDate / 失败时整块消失，
 * 已下载安装包的「立即安装」入口也跟着消失。现在只要有检查结论**或**
 * 本次运行有下载状态（含已完成的安装包），区域就保留。
 */
const updateAreaVisible = computed<boolean>(
  () =>
    updateAvailable.value ||
    appReady.value ||
    appRunning.value ||
    // 下载失败 / 取消后要保留重试入口
    canOfferInApp.value,
);

/**
 * R226：应用内更新子区域是否展示。
 *
 * 下载完成（`pending` 存在）时不依赖 `canInstall`：检查结论变成 upToDate 也照常展示
 * 版本、文件名、真实路径与「立即安装 / 打开文件所在目录」。
 */
const appAreaVisible = computed<boolean>(
  () => appReady.value || appRunning.value || canOfferInApp.value,
);

const appStage = computed(() => appUpdateView.value?.stage ?? "idle");

/** R220：已下载 + 验签通过，按钮改为「立即安装」，绝不显示成「正在安装」 */
/**
 * R225：下载完成 = 本次运行有一个验签通过的包。
 *
 * 不再看阶段名：取消自动恢复后，后端仍用 `readyToInstall` 表示「下载完成」，
 * 但界面语义统一由 `pending` 决定，检查 / 断网都不会让它消失。
 */
const appReady = computed(() => appUpdateView.value?.pending != null);

const appRunning = computed(
  () =>
    appStage.value === "downloading" ||
    appStage.value === "verifying" ||
    appStage.value === "installing",
);

/** 按钮能否点击：下载完成看安装准入，其余看下载准入 */
const appActionDisabled = computed(() =>
  appReady.value
    ? !canInstallPending.value || appRunning.value
    : !canStartAppUpdate.value || appRunning.value,
);

/** 失败 / 取消后按钮变成「重试」，其余是「下载更新」 */
const appActionLabel = computed(() => {
  return appStage.value === "failed" || appStage.value === "cancelled"
    ? t("update.autoRetry")
    : t("update.autoStart");
});

const appStageText = computed<string | null>(() => {
  // R226：检查进行中也会推送 stage=checking，但「下载完成」这一事实不该被它盖住
  if (appReady.value && !appRunning.value && appStage.value !== "completed") {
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
      // R225：语义改为「下载完成」；签名结论单独一行展示
      return t("update.downloadedTitle");
    case "installing":
      return t("update.autoInstalling");
    case "completed":
      return t("update.autoCompleted");
    case "failed":
      return t("update.autoFailed");
    case "cancelled":
      return t("update.autoCancelled");
    default:
      return null;
  }
});

/** 进度文字：总大小未知时只报已下载量，绝不伪造百分比 */
const appProgressText = computed<string | null>(() => {
  const snapshot = appUpdateView.value;
  if (!snapshot) return null;
  if (snapshot.stage !== "downloading" && snapshot.stage !== "verifying") return null;
  if (snapshot.receivedBytes <= 0) return null;
  const received = formatBytes(snapshot.receivedBytes);
  const percent = progressPercent(snapshot);
  if (percent !== null && snapshot.totalBytes) {
    return t("update.autoProgress", {
      received,
      total: formatBytes(snapshot.totalBytes),
      percent,
    });
  }
  return t("update.autoProgressUnknown", { received });
});

/** R221：真实百分比（总大小未知时为 null，绝不显示假进度条） */
const appPercent = computed<number | null>(() => {
  const snapshot = appUpdateView.value;
  return snapshot ? progressPercent(snapshot) : null;
});

const appErrorText = computed<string | null>(() => {
  const message = appUpdateView.value?.message;
  return message ? translateBackendMessage(message) : null;
});

/** R220：待安装包的版本与大小（验签已通过才可能出现） */
const appReadyDetail = computed<string | null>(() => {
  const pending = appUpdateView.value?.pending;
  if (!pending) return null;
  return t("update.autoReadyDetail", {
    version: pending.version,
    size: formatBytes(pending.sizeBytes),
  });
});

/** R225：签名结论单独一行，避免和「下载完成」挤在同一句里被忽略 */
const appVerifiedText = computed<string | null>(() =>
  appReady.value ? t("update.downloadedVerified") : null,
);

/** R225：安装包文件名与真实保存路径（路径来自后端，前端只展示） */
const appPackageFileText = computed<string | null>(() => {
  const pending = appUpdateView.value?.pending;
  return pending ? t("update.packageFile", { name: pending.fileName }) : null;
});

const appPackagePathText = computed<string | null>(() => {
  const pending = appUpdateView.value?.pending;
  return pending?.path ? t("update.packagePath", { path: pending.path }) : null;
});

/**
 * R226：检查到比已下载包更高的版本时，提供「下载更新」重新下载。
 *
 * 旧包保持原状（文件名带版本号，不会互相覆盖）；下载开始后以后端新快照为准。
 */
const canRedownload = computed<boolean>(
  () =>
    appReady.value &&
    canOfferInApp.value &&
    !!displayVersion.value &&
    displayVersion.value !== (appUpdateView.value?.pending?.version ?? ""),
);

/**
 * R223：下载源说明（紧邻「下载更新」按钮）。
 *
 * 只说「这个按钮从哪儿取包」，**不暗示**会打开浏览器：正式构建取 GitHub Release，
 * 测试构建（本地清单权威）取本地 127.0.0.1:8787 测试通道，两者不能互相冒充。
 */
const downloadSourceText = computed<string>(() =>
  manifestAuthority
    ? t("update.downloadSourceLocal")
    : t("update.downloadSourceGithub"),
);

/** 用户点「下载更新」：目标版本来自统一结论，由控制器再做一次安全闸门后才真正启动 */
async function startInApp(): Promise<void> {
  await startAutoUpdate(updateConclusion.value?.version ?? null);
}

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

/** 状态机文案：idle → loading → cooldown（✓已是最新）/ error；结论全部来自统一状态层 */
const checkStatusText = computed(() => {
  if (checking.value) return t("settings.checking");
  if (checkError.value) return checkError.value;
  if (updateAvailable.value) return t("settings.found", { version: displayVersion.value });
  if (cooldownLeft.value > 0) return t("settings.cooldown", { s: cooldownLeft.value });
  if (updateState.value.status === "upToDate") return t("settings.upToDate");
  return t("settings.checkIdle");
});

async function runCheck(): Promise<void> {
  if (!canCheck.value) return;
  checking.value = true;
  checkError.value = null;
  try {
    // R212：请求与事实记录都走控制器，启动检查与这里共用同一份 GitHub 结论
    const info = await checkUpdateNow();
    version.value = info.currentVersion || version.value;
    enterCooldown();
    if (info.hasUpdate || manifestAuthority) {
      // R207：检查更新只做检查，绝不自动拉起浏览器。
      // 安装版顺手刷新 Updater 清单结论，把「应用内更新」按钮的前提凑齐；
      // 清单拿不到（Release 已删除 / 断网）会清空结论，只剩手动入口。
      // R209：测试构建即使 GitHub 报「无更新」也要刷新清单，清单才是权威数据源。
      await refreshInstallable();
    }
  } catch (e) {
    checkError.value = normalizeBackendError(e);
    enterCooldown();
  } finally {
    checking.value = false;
  }
}

async function openRelease(): Promise<void> {
  const url = updateConclusion.value?.releaseUrl ?? `${REPO_URL}/releases/latest`;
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

// ---------------- 诊断与日志 ----------------
const diagProblem = ref("");
const diagBusy = ref(false);
const diagError = ref<Msg | null>(null);
const diagMessage = ref<Msg | null>(null);
const diagCopied = ref(false);
/** R260：warning 状态下等待用户确认的脱敏文本 */
const copyConfirm = ref<{
  text: string;
  findings: DiagExportFinding[];
  totalRedactions: number;
} | null>(null);
/** 上一次复制的脱敏统计，用于成功提示里说明“已脱敏” */
const lastCopy = ref<{ totalRedactions: number } | null>(null);

/** 确认弹窗里展示的“无法完全确认安全”的类别数（只报数量，不报原值） */
const copyWarnSummary = computed(() => {
  const findings = copyConfirm.value?.findings ?? [];
  const kinds = findings.filter((f) => f.count > 0).length;
  return { kinds, count: findings.reduce((sum, f) => sum + f.count, 0) };
});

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
  copyConfirm.value = null;
  try {
    const info = await diagnosticsInfo();
    const problem = diagProblem.value.trim() || t("settings.diagProblemFallback");
    const logs = info.logLines.length
      ? info.logLines.join("\n")
      : t("settings.diagNoLog");
    const draft = t("settings.diagPrompt", {
      version: info.version,
      problem,
      os: info.os,
      logFile: info.logFile || info.logDir,
      logs,
    });
    // R260：原始草稿只在内存里存在，绝不再直接写剪贴板。
    // 版本 / 系统 / 日志路径 / 日志正文 / 用户描述一起送后端脱敏 + 二次扫描。
    const prepared = await diagnosticsSanitizeText(draft);
    if (!prepared.text.trim()) {
      diagError.value = { key: "settings.diagCopyEmpty" };
      return;
    }
    if (prepared.status === "blocked") {
      // 仍能扫到未脱敏凭据：禁止复制，也不提供复制原文的出口
      diagError.value = { key: "settings.diagCopyBlocked" };
      return;
    }
    if (prepared.status === "warning") {
      copyConfirm.value = {
        text: prepared.text,
        findings: prepared.findings,
        totalRedactions: prepared.totalRedactions,
      };
      return;
    }
    await finishCopy(prepared.text, prepared.totalRedactions);
  } catch (e) {
    diagError.value = { key: "settings.diagCopyFailed", params: { error: normalizeBackendError(e) } };
  } finally {
    diagBusy.value = false;
  }
}

/** 写入剪贴板并给出原有成功提示。只接受已经过扫描的脱敏文本。 */
async function finishCopy(text: string, totalRedactions: number): Promise<void> {
  const ok = await copyTextToClipboard(text);
  if (!ok) {
    diagError.value = { key: "settings.diagCopyFailed", params: { error: "clipboard rejected" } };
    return;
  }
  lastCopy.value = { totalRedactions };
  diagCopied.value = true;
}

/** warning 确认后才写剪贴板：写进去的仍是脱敏文本。 */
async function confirmCopyDiagnostics(): Promise<void> {
  const pending = copyConfirm.value;
  if (!pending) return;
  diagBusy.value = true;
  diagError.value = null;
  try {
    copyConfirm.value = null;
    await finishCopy(pending.text, pending.totalRedactions);
  } finally {
    diagBusy.value = false;
  }
}

function cancelCopyDiagnostics(): void {
  copyConfirm.value = null;
}

// ---- R257 / R259：导出脱敏诊断日志 ----
const exportOpen = ref(false);
const exportBusy = ref(false);
const exportError = ref<Msg | null>(null);
const exportPreview = ref<DiagExportPreview | null>(null);
/** 默认只导本次运行，避免普通用户无意把历史日志一起发出去 */
const exportScope = ref<DiagExportScope>("current");
/** 每次预览 / 范围切换递增；旧请求返回时据此丢弃，避免串场 */
let exportRequestSeq = 0;

watch(exportScope, () => {
  // 切换范围立即作废旧预览；不得继续显示上一个范围的统计
  exportRequestSeq += 1;
  exportOpen.value = false;
  exportPreview.value = null;
  exportError.value = null;
  // 旧预览请求已被作废，其 finally 不会再跑：这里必须复位 busy，否则会一直卡在“正在生成预览”
  exportBusy.value = false;
});

/** 弹窗里展示的范围名以预览数据为准，避免与选择状态不一致 */
const exportScopeText = computed(() =>
  exportPreview.value?.scope === "currentAndPrevious"
    ? t("settings.diagExportScopeTwo")
    : t("settings.diagExportScopeCurrent"),
);

const exportStatusText = computed(() => {
  switch (exportPreview.value?.status) {
    case "blocked":
      return t("settings.diagExportStatusBlocked");
    case "warning":
      return t("settings.diagExportStatusWarning");
    case "safe":
      return t("settings.diagExportStatusSafe");
    default:
      return "";
  }
});

/** 统计行：只列出实际发生过替换的类别，避免弹窗塞满 0。 */
const exportStatRows = computed(() => {
  const stats = exportPreview.value?.stats;
  if (!stats) return [];
  const pathTotal =
    stats.home +
    stats.localAppData +
    stats.roamingAppData +
    stats.appConfigDir +
    stats.appDataDir +
    stats.dataRoot +
    stats.logDir;
  const rows: { label: string; value: number }[] = [
    { label: t("settings.diagExportStatPaths"), value: pathTotal },
    { label: t("settings.diagExportStatUserName"), value: stats.userName },
    { label: t("settings.diagExportStatCredentials"), value: stats.credentials },
    { label: t("settings.diagExportStatCookies"), value: stats.cookies },
    { label: t("settings.diagExportStatBearer"), value: stats.bearer },
    { label: t("settings.diagExportStatUrlUserinfo"), value: stats.urlUserinfo },
    {
      label: t("settings.diagExportStatUrlQuery"),
      value: stats.urlSensitiveQuery + stats.urlSuspiciousQuery,
    },
    { label: t("settings.diagExportStatUnknownUrl"), value: stats.unknownUrl },
  ];
  return rows.filter((row) => row.value > 0);
});

const FINDING_LABEL_KEYS: Record<string, string> = {
  credential: "settings.diagExportFindingCredential",
  cookie: "settings.diagExportFindingCookie",
  bearer: "settings.diagExportFindingBearer",
  urlUserinfo: "settings.diagExportFindingUrlUserinfo",
  sensitiveQuery: "settings.diagExportFindingSensitiveQuery",
  userPath: "settings.diagExportFindingUserPath",
  userName: "settings.diagExportFindingUserName",
};

function findingLabel(kind: string, count: number): string {
  const key = FINDING_LABEL_KEYS[kind] ?? "settings.diagExportFindingOther";
  return t(key, { count });
}

async function openExportPreview(): Promise<void> {
  const seq = ++exportRequestSeq;
  const scope = exportScope.value;
  exportBusy.value = true;
  exportError.value = null;
  exportPreview.value = null;
  diagMessage.value = null;
  try {
    const preview = await diagExportPreview(scope);
    // 期间切换了范围或又发起了新预览：丢弃这次结果
    if (seq !== exportRequestSeq || exportScope.value !== scope) return;
    exportPreview.value = preview;
    exportOpen.value = true;
  } catch (e) {
    if (seq !== exportRequestSeq) return;
    diagError.value = normalizeBackendError(e);
  } finally {
    if (seq === exportRequestSeq) exportBusy.value = false;
  }
}

function closeExportPreview(): void {
  if (exportBusy.value) return;
  exportOpen.value = false;
  exportError.value = null;
}

async function confirmExport(): Promise<void> {
  const preview = exportPreview.value;
  if (!preview || preview.status === "blocked") return;
  exportError.value = null;
  try {
    const picked = await saveFileDialog({
      title: t("settings.diagExportSaveTitle"),
      defaultPath: preview.suggestedFileName,
      filters: [{ name: t("settings.diagExportFilter"), extensions: ["log"] }],
    });
    if (!picked) return; // 用户取消保存：什么都不做
    exportBusy.value = true;
    const saved = await diagExportSave(picked, preview.scope, preview.files);
    exportOpen.value = false;
    diagError.value = null;
    diagMessage.value = { key: "settings.diagExportDone", params: { path: saved.path } };
  } catch (e) {
    exportError.value = normalizeBackendError(e);
  } finally {
    exportBusy.value = false;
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

    <!-- R226：区域由「检查结论 或 本次运行的下载状态」决定，不再只看检查结论 -->
    <div v-if="updateAreaVisible" class="settings-update-note">
      <p v-if="updateAvailable && updateConclusion?.publishedAt" class="note">
        {{ t("settings.publishedAt", { time: updateConclusion?.publishedAt }) }}
      </p>

      <!-- R207：安装版的应用内更新入口；Portable / unknown 不渲染，只保留手动入口 -->
      <div v-if="appAreaVisible" class="about-app-update">
        <p v-if="appStageText" class="settings-status" :class="{ bad: appStage === 'failed' }">
          {{ appStageText }}
        </p>
        <!-- R225：下载完成的四件事——签名结论、版本大小、文件名、真实保存路径 -->
        <p v-if="appVerifiedText" class="settings-status ok">{{ appVerifiedText }}</p>
        <p v-if="appReadyDetail" class="settings-status note">{{ appReadyDetail }}</p>
        <p v-if="appPackageFileText" class="settings-status note">{{ appPackageFileText }}</p>
        <p v-if="appPackagePathText" class="settings-status note about-app-path">
          {{ appPackagePathText }}
        </p>
        <!-- R221：真实进度条；总大小未知时 appPercent 为 null，只显示已下载字节 -->
        <div
          v-if="appPercent !== null"
          class="about-app-bar"
          role="progressbar"
          aria-valuemin="0"
          aria-valuemax="100"
          :aria-valuenow="appPercent"
          :aria-label="t('update.autoDownloading')"
        >
          <span class="about-app-bar-fill" :style="{ width: `${appPercent}%` }"></span>
        </div>
        <p v-if="appProgressText" class="settings-status note">{{ appProgressText }}</p>
        <p v-if="appErrorText" class="settings-status bad">{{ appErrorText }}</p>
        <div class="about-app-actions">
          <!-- R225：下载完成 → 用户自己决定「立即安装」还是去文件夹里找包；不再有「稍后安装」 -->
          <template v-if="appReady">
            <button
              type="button"
              class="settings-check"
              :disabled="appActionDisabled"
              @click="installPendingUpdate"
            >
              {{ t("update.autoInstallNow") }}
            </button>
            <button type="button" class="settings-release" @click="revealPendingPackage">
              {{ t("update.openFolder") }}
            </button>
            <!-- R226：检查到更高版本时仍可重新下载；旧包在磁盘上原样保留 -->
            <button
              v-if="canRedownload"
              type="button"
              class="settings-release"
              :disabled="!canStartAppUpdate || appRunning"
              @click="startInApp"
            >
              {{ t("update.autoStart") }}
            </button>
          </template>
          <!-- 其余阶段：下载 / 重试。下载源说明与按钮始终同屏（R225 修正 R224 未显示的问题） -->
          <template v-else>
            <button
              type="button"
              class="settings-check"
              :disabled="appActionDisabled"
              @click="startInApp"
            >
              {{ appActionLabel }}
            </button>
            <span class="about-app-source">{{ downloadSourceText }}</span>
          </template>
        </div>
      </div>

      <!-- 手动入口：只有用户主动点这里才打开 GitHub；没有新版本时不出现 -->
      <button v-if="updateAvailable" type="button" class="settings-release" @click="openRelease">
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
      <div class="diag-scope" role="radiogroup" :aria-label="t('settings.diagExportScopeTitle')">
        <span class="diag-scope-label">{{ t("settings.diagExportScopeTitle") }}</span>
        <label class="diag-scope-option">
          <input v-model="exportScope" type="radio" value="current" />
          <span>{{ t("settings.diagExportScopeCurrent") }}</span>
        </label>
        <label class="diag-scope-option">
          <input v-model="exportScope" type="radio" value="currentAndPrevious" />
          <span>{{ t("settings.diagExportScopeTwo") }}</span>
        </label>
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
        <button
          type="button"
          class="settings-check"
          :disabled="diagBusy || exportBusy"
          :title="t('settings.diagExportHint')"
          @click="openExportPreview"
        >
          <span v-if="exportBusy" class="spinner"></span>
          {{ exportBusy ? t("settings.diagExportPreparing") : t("settings.diagExport") }}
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
      <!-- R205：与安装后弹窗共用同一份完整历史、同一套解析、同一份语言偏好 -->
      <ReleaseHistoryList :entries="history" />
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
      @update-now="openInspectRelease"
      @open-release="openInspectRelease"
      @open-lanzou="openInspectLanzou"
    />

    <!-- R260：warning 状态下复制前确认（复制内容仍是脱敏文本） -->
    <div v-if="copyConfirm" class="modal-backdrop" @click.self="cancelCopyDiagnostics">
      <div class="modal confirm-modal diag-copy-modal" role="dialog" aria-modal="true">
        <div class="modal-head">
          <h2>{{ t("settings.diagCopyWarnTitle") }}</h2>
          <span class="modal-sub">{{ t("settings.diagCopyWarnSubtitle") }}</span>
          <button type="button" class="modal-x" @click="cancelCopyDiagnostics">✕</button>
        </div>
        <div class="modal-body">
          <p class="confirm-text">
            {{ t("settings.diagCopyWarnBody", { count: copyWarnSummary.count }) }}
          </p>
          <p class="diag-export-summary">
            {{ t("settings.diagCopyWarnRedactions", { count: copyConfirm.totalRedactions }) }}
          </p>
          <p class="confirm-text">{{ t("settings.diagCopyWarnHint") }}</p>
          <div class="confirm-actions">
            <button type="button" class="settings-check" @click="cancelCopyDiagnostics">
              {{ t("settings.diagExportCancel") }}
            </button>
            <button type="button" class="primary" @click="confirmCopyDiagnostics">
              {{ t("settings.diagCopyWarnConfirm") }}
            </button>
          </div>
        </div>
      </div>
    </div>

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
          <p class="diag-export-summary">
            {{ t("settings.diagCopiedSanitized", { count: lastCopy?.totalRedactions ?? 0 }) }}
          </p>
          <div class="confirm-actions">
            <button type="button" class="primary" @click="diagCopied = false">
              {{ t("settings.diagCopiedOk") }}
            </button>
          </div>
        </div>
      </div>
    </div>

    <!-- R257：导出前预览与风险提示 -->
    <div v-if="exportOpen" class="modal-backdrop" @click.self="closeExportPreview">
      <div class="modal confirm-modal diag-export-modal" role="dialog" aria-modal="true">
        <div class="modal-head">
          <h2>{{ t("settings.diagExportTitle") }}</h2>
          <span class="modal-sub">{{ t("settings.diagExportSubtitle") }}</span>
          <button type="button" class="modal-x" :disabled="exportBusy" @click="closeExportPreview">
            ✕
          </button>
        </div>
        <div class="modal-body">
          <p class="confirm-text">{{ t("settings.diagExportIntro") }}</p>

          <p class="diag-export-summary">
            {{ t("settings.diagExportScopeLine", { scope: exportScopeText }) }}
          </p>
          <p class="diag-export-summary">
            {{ t("settings.diagExportRunCurrent", { files: exportPreview?.currentRun.fileCount ?? 0 }) }}
          </p>
          <p v-if="exportPreview?.previousRun" class="diag-export-summary">
            {{ t("settings.diagExportRunPrevious", { files: exportPreview.previousRun.fileCount }) }}
          </p>
          <p v-else-if="exportPreview?.previousMissing" class="diag-export-warn">
            {{ t("settings.diagExportNoPrevious") }}
          </p>

          <p class="diag-export-summary">
            {{ t("settings.diagExportSummary", {
              files: exportPreview?.fileCount ?? 0,
              redactions: exportPreview?.totalRedactions ?? 0,
            }) }}
          </p>

          <ul v-if="exportStatRows.length" class="diag-export-list">
            <li v-for="row in exportStatRows" :key="row.label">
              <span>{{ row.label }}</span>
              <strong>{{ row.value }}</strong>
            </li>
          </ul>

          <p
            class="diag-export-status"
            :class="`is-${exportPreview?.status ?? 'warning'}`"
          >
            {{ exportStatusText }}
          </p>

          <ul v-if="exportPreview?.findings.length" class="diag-export-list is-findings">
            <li v-for="finding in exportPreview.findings" :key="finding.kind">
              <span>{{ findingLabel(finding.kind, finding.count) }}</span>
            </li>
          </ul>

          <p class="diag-export-warn">{{ t("settings.diagExportManualCheck") }}</p>
          <p v-if="exportPreview?.status === 'blocked'" class="settings-status bad">
            {{ t("settings.diagExportBlockedHint") }}
          </p>

          <details v-if="exportPreview?.previewLines.length" class="diag-export-preview">
            <summary>{{ t("settings.diagExportPreviewToggle") }}</summary>
            <pre class="diag-export-pre">{{ exportPreview.previewLines.join("\n") }}</pre>
          </details>

          <p v-if="exportError" class="settings-status bad">{{ msgText(exportError) }}</p>

          <div class="confirm-actions">
            <button
              type="button"
              class="settings-check"
              :disabled="exportBusy"
              @click="closeExportPreview"
            >
              {{ t("settings.diagExportCancel") }}
            </button>
            <button
              type="button"
              class="primary"
              :disabled="exportBusy || exportPreview?.status === 'blocked'"
              @click="confirmExport"
            >
              <span v-if="exportBusy" class="spinner"></span>
              {{ exportBusy ? t("settings.diagExportSaving") : t("settings.diagExportSave") }}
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

/* R207：设置页内的应用内更新区（阶段 / 进度 / 错误 + 触发按钮） */
.about-app-update {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 6px;
  margin: 8px 0;
}

/* R221：应用内下载进度条（宽度数据来自 update:state 的 receivedBytes / totalBytes） */
.about-app-bar {
  width: 100%;
  max-width: 320px;
  height: 6px;
  border-radius: 3px;
  background: rgba(var(--shadow-rgb), 0.5);
  overflow: hidden;
}

.about-app-bar-fill {
  display: block;
  height: 100%;
  border-radius: 3px;
  background: linear-gradient(90deg, var(--gold), var(--gold-text));
  transition: width 0.15s linear;
}

.about-app-actions {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 8px;
}

/* R223：下载源说明与按钮同一行，弱化显示，不抢按钮的视觉焦点 */
.about-app-source {
  font-size: calc(11px * var(--global-scale));
  color: var(--muted);
  /* R225：说明可能较长（本地测试服务那一条），允许换行但不挤掉按钮 */
  min-width: 0;
  overflow-wrap: anywhere;
}

/* R225：安装包完整路径可能很长，必须允许换行，不能截断成看不出位置 */
.about-app-path {
  overflow-wrap: anywhere;
  word-break: break-all;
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
.diag-scope {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 12px;
  font-size: calc(12px * var(--global-scale));
}
.diag-scope-label {
  color: var(--muted);
}
.diag-scope-option {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  cursor: pointer;
}
.diag-scope-option input {
  margin: 0;
}
.diag-actions {
  display: flex;
  gap: 8px;
}
.diag-copy {
  margin-left: auto;
}

/* R260：warning 状态复制前确认弹窗 */
.diag-copy-modal {
  width: min(520px, 100%);
}

/* R257：脱敏导出预览弹窗 */
.diag-export-modal {
  width: min(620px, 100%);
}
.diag-export-summary {
  margin: 0;
  font-size: calc(12px * var(--global-scale));
  color: var(--muted);
}
.diag-export-list {
  display: flex;
  flex-direction: column;
  gap: 4px;
  margin: 0;
  padding: 8px 10px;
  list-style: none;
  border: 1px solid var(--line-soft);
  border-radius: 4px;
  font-size: calc(12px * var(--global-scale));
}
.diag-export-list li {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 10px;
}
.diag-export-list.is-findings li {
  justify-content: flex-start;
  color: var(--muted);
}
.diag-export-status {
  margin: 0;
  padding: 6px 10px;
  border-radius: 4px;
  border: 1px solid var(--line-soft);
  font-size: calc(12px * var(--global-scale));
}
.diag-export-status.is-safe {
  border-color: var(--gold-dim);
  color: var(--gold-text, var(--text));
}
.diag-export-status.is-warning {
  border-color: var(--warn, var(--gold-dim));
}
.diag-export-status.is-blocked {
  border-color: var(--danger);
  color: var(--danger-text-strong);
}
.diag-export-warn {
  margin: 0;
  font-size: calc(11px * var(--global-scale));
  color: var(--muted);
}
.diag-export-preview summary {
  cursor: pointer;
  font-size: calc(11px * var(--global-scale));
  color: var(--muted);
}
.diag-export-pre {
  max-height: 220px;
  overflow: auto;
  margin: 6px 0 0;
  padding: 8px;
  border: 1px solid var(--line-soft);
  border-radius: 4px;
  font-size: calc(11px * var(--global-scale));
  white-space: pre-wrap;
  word-break: break-all;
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
