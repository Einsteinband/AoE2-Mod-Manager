import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { translate } from "../i18n";
import { noteRequestFailure, noteRequestSuccess } from "./networkError";
import type {
  CreateDateBatchResult,
  DownloadProgress,
  FindResult,
  IndexClearReport,
  IndexSearchResult,
  IndexStatus,
  IndexSyncReport,
  InstallCommandResponse,
  InstallOutcome,
  TitleJobStatus,
  ModTag,
  NetworkDiagnosisOutcome,
  NetworkSettingsView,
  PendingRegistration,
  PendingReconcileReport,
  SessionStatus,
  TranslateSettingsView,
  Translation,
  TranslationCacheStat,
  TranslationClearReport,
  UninstallReport,
} from "./types";

export function sessionStatus(freshOnly = false): Promise<SessionStatus> {
  return invoke<SessionStatus>("online_session_status", { freshOnly });
}

/**
 * 启动期会话检查：持久登录开关关闭时，Rust 侧探测不到有效会话会自己用隐藏窗口
 * 跑一次静默 SSO（自带 25s 上限），成功/失败都只返回状态，不抛错。
 */
export function startupSession(): Promise<SessionStatus> {
  return invoke<SessionStatus>("online_startup_session");
}

/** 记住登录 7 天开关：只写配置，Cookie 门控在 Rust 侧 */
export function setRememberLogin(enabled: boolean): Promise<boolean> {
  return invoke<boolean>("set_remember_login", { enabled });
}

/** 诊断：显式创建隐藏会话窗口并回读 Cookie 数量（返回文本，不含任何令牌） */
export function probeAccountWindow(): Promise<string> {
  return invoke<string>("online_probe_account_window");
}

/** 把前端关键判断写进同一份终端日志（Rust 侧 target="ui"） */
export function uiLog(level: "info" | "warn" | "error", message: string): Promise<void> {
  return invoke<void>("ui_log", { level, message });
}

/** 打开登录窗口（v3.3 起只保留微软 / Xbox 一条入口）
 *  窗口标题由前端按当前界面语言传入：原生窗口标题不在 Vue 模板里，只能这样接入 i18n。
 *  `purge`：开窗前是否清理旧 AoE Cookie。已登录态只是重显窗口时传 false，不得清掉有效凭证。 */
export function openLogin(purge = true): Promise<void> {
  return invoke<void>("online_open_login", {
    title: translate("online.loginWindowTitle"),
    purge,
  });
}

/** 后台静默登录：隐藏窗口走一遍 SSO，用于启动时自动恢复会话（不清缓存） */
export function openLoginSilent(): Promise<void> {
  return invoke<void>("online_open_login_silent");
}

/** 高级网络设置：自动跟随系统 / 手动代理 / 记住登录 */
export function getNetworkSettings(): Promise<NetworkSettingsView> {
  return invoke<NetworkSettingsView>("get_network_settings");
}

export function setNetworkSettings(params: {
  auto: boolean;
  proxyUrl: string | null;
  rememberLogin: boolean;
}): Promise<NetworkSettingsView> {
  return invoke<NetworkSettingsView>("set_network_settings", {
    auto: params.auto,
    proxyUrl: params.proxyUrl,
    rememberLogin: params.rememberLogin,
  });
}

/** 网络 / 代理诊断：只读探测官网与 API 两条链路，结果与登录态正交 */
export function networkDiagnosis(): Promise<NetworkDiagnosisOutcome> {
  return invoke<NetworkDiagnosisOutcome>("online_network_diagnosis");
}

/** 退出登录：只在用户点击时清空 WebView2 数据目录与加密会话缓存 */
export function clearLoginCache(): Promise<string> {
  return invoke<string>("online_clear_login_cache");
}

export function closeLoginWindow(): Promise<void> {
  return invoke<void>("online_close_login_window");
}

export function resetLoginView(): Promise<void> {
  return invoke<void>("online_reset_login_view");
}

/**
 * 所有「真网络」请求的统一出口：
 * - 成功 → 自动清除全局断网标志（网络恢复）
 * - 失败 → 若是 DNS / 传输层 / 超时，点亮全局断网标志（底栏变 🔴）
 */
function tracked<T>(promise: Promise<T>): Promise<T> {
  return promise.then(
    (value) => {
      noteRequestSuccess();
      return value;
    },
    (error) => {
      noteRequestFailure(error);
      throw error;
    },
  );
}

export interface FindParams {
  query: string;
  start: number;
  count: number;
  sort: string;
  order: string;
  tags?: number[];
}

export function findMods(params: FindParams): Promise<FindResult> {
  return tracked(
    invoke<FindResult>("online_find", {
      query: params.query,
      start: params.start,
      count: params.count,
      sort: params.sort,
      order: params.order,
      tags: params.tags ?? [],
    }),
  );
}

export function installedMods(start: number, count: number, freshOnly = false): Promise<FindResult> {
  return tracked(invoke<FindResult>("online_installed", { start, count, freshOnly }));
}

export function modDetail(modId: number): Promise<Record<string, unknown>> {
  return tracked(invoke<Record<string, unknown>>("online_detail", { modId }));
}

/** 官方分类字典（Rust 侧 GET /api/v4/mods/Tags，已按 gameTitleId=2 过滤） */
export function modTags(): Promise<ModTag[]> {
  return tracked(invoke<ModTag[]>("online_tags"));
}

export function installMod(
  modId: number,
  title: string,
  force: boolean,
  taskId: string,
  resume: boolean,
  tagIds: number[] = [],
  tagNames: string[] = [],
  author: string | null = null,
  description: string | null = null,
  thumbnailUrl: string | null = null,
): Promise<InstallCommandResponse> {
  return invoke<InstallCommandResponse>("online_install", {
    taskId,
    resume,
    modId,
    title,
    force,
    tagIds,
    tagNames,
    author,
    description,
    thumbnailUrl,
  });
}

export function pauseInstall(taskId: string): Promise<void> {
  return invoke<void>("online_pause_install", { taskId });
}

export function clearResume(taskId: string): Promise<void> {
  return invoke<void>("online_clear_resume", { taskId });
}

export function cancelInstall(): Promise<void> {
  return invoke<void>("online_cancel_install");
}

// ---------------- v0.4.3：下载队列持久化（download_queue.json） ----------------

/** 队列快照：tasks 由前端定义结构，Rust 只负责原样存取 */
export interface DownloadQueueSnapshot {
  version: number;
  tasks: Record<string, unknown>[];
  savedAt: number;
}

/** 读上次退出时的队列快照（文件缺失 / 损坏都返回空表，不报错） */
export function loadDownloadQueue(): Promise<DownloadQueueSnapshot> {
  return invoke<DownloadQueueSnapshot>("load_download_queue");
}

/** 覆盖式保存整份队列快照，返回最终文件路径 */
export function saveDownloadQueue(snapshot: DownloadQueueSnapshot): Promise<string> {
  return invoke<string>("save_download_queue", { data: snapshot });
}

/**
 * 卸载本地模组（不向官方发任何请求）。
 * 后端先确认游戏未运行，再校验目标只能是 `<root>/<kind>/<modId>_*` 的真实目录，
 * 然后只删那一个目录、清 mod-status.json 记录与分类元数据。
 * 服务器订阅状态不会被修改：取消订阅请到官网操作。
 */
export function uninstallMod(
  modId: number,
  folderName: string | null = null,
): Promise<UninstallReport> {
  return invoke<UninstallReport>("online_uninstall", { modId, folderName });
}

/**
 * 读取尚未完成的任务：`staged_install`（下载已暂存、等用户安装）
 * 与 `status_pending`（文件已在正式目录、等用户完成登记）。
 * 只读，不触发任何安装或登记。
 */
export function listPendingRegistrations(): Promise<PendingRegistration[]> {
  return invoke<PendingRegistration[]>("list_pending_registrations");
}

/**
 * 游戏退出后，用户手动安装一条暂存任务。
 * 后端再次校验游戏进程、目标目录冲突与暂存路径，全部成功才清除该任务。
 */
export function installStagedMod(key: string): Promise<InstallOutcome> {
  return invoke<InstallOutcome>("install_staged_mod", { key });
}

/**
 * 用户手动完成一条遗留「待登记」任务（R278 遗留或元数据阶段失败）。
 * 只处理该 key；游戏运行中直接拒绝；失败保留记录。
 */
export function completePendingRegistration(key: string): Promise<PendingReconcileReport> {
  return invoke<PendingReconcileReport>("complete_pending_registration", { key });
}

/** 用系统默认浏览器打开 https://www.ageofempires.com/mods/details/{modId}/ */
export function openModWebpage(modId: number): Promise<string> {
  return invoke<string>("open_mod_webpage", { modId });
}

/**
 * 在管理器内置 WebView 窗口打开 https://www.ageofempires.com/mods/details/{modId}/ 。
 * 与登录窗口相互独立：不读取 / 不同步登录 Cookie，不参与会话判定。
 */
export function openModWebviewWindow(modId: number): Promise<string> {
  return invoke<string>("open_mod_webview_window", { modId });
}

/** 统一官网详情打开结果：mode 标明本次实际走内置 WebView 还是系统浏览器 */
export interface OpenWebsiteResult {
  url: string;
  mode: "webview" | "browser";
}

/**
 * 统一官网详情打开入口：后端按当前设置选择内置 WebView 查看器或系统默认浏览器。
 * 所有详情 / 列表 / 收藏入口都应复用本函数，不得各自写死打开方式。
 * 前端只传数字 Mod ID，URL 由后端按官网源站拼装，不存在注入面。
 */
export function openModWebsite(modId: number, title?: string): Promise<OpenWebsiteResult> {
  return invoke<OpenWebsiteResult>("open_mod_website", { modId, title: title ?? null });
}

/** 保存官网详情页打开方式，立即生效并落盘 settings.json */
export function setWebpageOpenMode(mode: string): Promise<void> {
  return invoke<void>("set_webpage_open_mode", { mode });
}

/**
 * 一键翻译（模组标题 + 描述 → 目标语言）。
 *
 * - `targetLang` 由前端状态层统一传入（小写：zh-cn / ja …），Rust 会给设置兼底；
 * - `description` 请传**已纯文本化**的描述（前端 `plainText()` 的结果），
 *   Rust 侧用它算 originalHash，作者改名/改描述后会自动重译；
 * - 失败返回 ApiFailure（kind: network / quota / blocked / busy / not_ready / parse …）。
 */
export function translateModText(
  modId: number,
  title: string,
  description: string,
  targetLang: string,
): Promise<Translation> {
  return tracked(
    invoke<Translation>("translate_mod_text", { modId, title, description, targetLang }),
  );
}

/**
 * **只读**译文缓存（绝不发网络，也不写盘）。
 *
 * 本地模组详情页打开时用它判断能不能直接显示译文：
 * 命中则秒开（在线页/上次会话翻过），返回 null 才需要用户自己点「翻译」。
 * 因此这个函数刻意**不走 tracked()** —— 它根本不算一次网络请求。
 */
export function cachedTranslation(
  modId: number,
  title: string,
  description: string,
  targetLang: string,
): Promise<Translation | null> {
  return invoke<Translation | null>("translation_cached", {
    modId,
    title,
    description,
    targetLang,
  });
}

export interface TranslationProbe {
  modId: number;
  title: string;
  description: string;
  /** 不传则回到设置/界面语言 */
  targetLang?: string;
}

/**
 * **批量**只读译文缓存（同样零网络）。
 *
 * 列表渲染后一次调用把整页的译文标题接回来 —— 重启软件不会变回原文，
 * 也不用为每张卡片发一次 invoke。
 */
export function cachedTranslations(items: TranslationProbe[]): Promise<Translation[]> {
  return invoke<Translation[]>("translations_cached", { items });
}

// ---------------- 设置页「翻译」页签 ----------------

export function getTranslateSettings(): Promise<TranslateSettingsView> {
  return invoke<TranslateSettingsView>("get_translate_settings");
}

/**
 * 保存翻译设置。`targetLanguage` 传空串 = 跟随界面语言；
 * `customKey` 传空串表示“不修改已保存的 key”。
 */
export function setTranslateSettings(params: {
  targetLanguage: string;
  provider: string;
  customUrl: string | null;
  customKey?: string | null;
}): Promise<TranslateSettingsView> {
  return invoke<TranslateSettingsView>("set_translate_settings", {
    targetLanguage: params.targetLanguage,
    provider: params.provider,
    customUrl: params.customUrl,
    customKey: params.customKey ?? null,
  });
}

export function translationCacheStat(): Promise<TranslationCacheStat> {
  return invoke<TranslationCacheStat>("translation_cache_stat");
}

export function translationCacheClear(): Promise<TranslationClearReport> {
  return invoke<TranslationClearReport>("translation_cache_clear");
}

export function onDownloadProgress(
  handler: (payload: DownloadProgress) => void,
): Promise<UnlistenFn> {
  return listen<DownloadProgress>("online://download-progress", (event) => handler(event.payload));
}

// ---------------- v1.0：在线全量索引（中文搜索） ----------------

/** 索引状态：已收录条数 / 服务端总量 / 是否同步中 */
export function indexStatus(): Promise<IndexStatus> {
  return invoke<IndexStatus>("online_index_status");
}

/**
 * 手动补全索引。
 * 未登录会立刻抛 `unauthenticated`（官方 /Find 匿名 401），调用方静默处理即可；
 * 同一时刻只允许一个同步，重复调用抛 `busy`。
 */
export function indexSync(reason: "manual" | "login" = "manual"): Promise<IndexSyncReport> {
  return invoke<IndexSyncReport>("online_index_sync", { reason });
}

/**
 * 暂停 / 继续本地索引。
 *
 * - `paused = true`：只置暂停标记，同步线程在「当前这一页」完成后收手并保留分区游标；
 * - `paused = false`：清标记 + 后台线程从已落盘的游标续爬（不等它跑完，立即返回）。
 *
 * 两者都立即返回最新状态，前端直接拿返回值覆盖 `indexStatus` 即可。
 */
export function indexPause(paused: boolean): Promise<IndexStatus> {
  return invoke<IndexStatus>("online_index_pause", { paused });
}

export interface IndexSearchParams {
  query: string;
  offset?: number;
  limit?: number;
  /** 不传 = 跟随设置 / 界面语言（Rust 侧解析） */
  targetLang?: string;
}

/** 纯本地检索：索引文本 + 本地译文标题，**不发任何网络请求** */
export function indexSearch(params: IndexSearchParams): Promise<IndexSearchResult> {
  return invoke<IndexSearchResult>("online_index_search", {
    query: params.query,
    offset: params.offset ?? 0,
    limit: params.limit ?? 24,
    targetLang: params.targetLang ?? null,
  });
}

/**
 * 本地搜索（v1.1 双搜索框架）：只查本地索引 + 本地译文标题，**零网络**。
 *
 * 与官方搜索（`findMods`）彻底分开，前端两个输入框各走一条链路，
 * 结果不再互相混合。Rust 侧命令 `search_local_mods` 内部复用同一个 `search_for_app`。
 */
export function searchLocalMods(params: IndexSearchParams): Promise<IndexSearchResult> {
  return invoke<IndexSearchResult>("search_local_mods", {
    keyword: params.query,
    offset: params.offset ?? 0,
    limit: params.limit ?? 60,
    targetLang: params.targetLang ?? null,
  });
}

/** 清空索引（下次登录后会自动重建） */
export function indexClear(): Promise<IndexClearReport> {
  return invoke<IndexClearReport>("online_index_clear");
}

/** 最早发布本地列表：只读索引，零网络。 */
export function listIndexByCreateDate(params: {
  query?: string;
  offset?: number;
  limit?: number;
  order?: "ASC" | "DESC";
  tag?: number | null;
  targetLang?: string;
}): Promise<IndexSearchResult> {
  return invoke<IndexSearchResult>("online_index_list", {
    query: params.query ?? "",
    offset: params.offset ?? 0,
    limit: params.limit ?? 24,
    order: params.order ?? "ASC",
    tag: params.tag ?? null,
    targetLang: params.targetLang ?? null,
  });
}

/** 明确点击「补齐发布时间」后才启动；不会自动跑。 */
export function indexCreateDateBackfillStart(): Promise<IndexStatus> {
  return invoke<IndexStatus>("online_index_create_date_backfill_start");
}

/** 用户点击历史卡片后只拉一页；返回本次条目，不循环。 */
export function indexCreateDateBackfillBatch(): Promise<CreateDateBatchResult> {
  return invoke<CreateDateBatchResult>("online_index_create_date_backfill_batch");
}

/** 请求暂停补齐；当前页完成后保存断点。 */
export function indexCreateDateBackfillPause(): Promise<IndexStatus> {
  return invoke<IndexStatus>("online_index_create_date_backfill_pause");
}

/**
 * 读本地索引里已补齐的详情（后台静默补齐写入）：命中即秒开，**零网络**。
 * 返回 null = 索引里还没有这条详情，调用方再走缓存 / 网络。
 */
export function indexDetail(modId: number): Promise<Record<string, unknown> | null> {
  return invoke<Record<string, unknown> | null>("online_index_detail", { modId });
}

/**
 * 批量读取本地索引已补齐详情的图集数量（只读内存，零网络）。
 * 未命中 / 计数为 0 的条目不出现在返回表；前端缺省按「无元数据」处理，不猜成多图。
 * 仅用于封面多图标志回填，不发起详情请求、不下载图片。
 */
export function indexGalleryCounts(modIds: number[]): Promise<Record<number, number>> {
  return invoke<Record<number, number>>("online_index_gallery_counts", { modIds });
}

/**
 * 启动后台详情静默补齐（Rust 启动时也会自动跑一轮）。
 * 复用既有的「本地中文搜索与自动索引」开关：开关关闭时后端直接拒绝，不新增 UI 开关。
 */
export function indexDetailBackfillStart(): Promise<boolean> {
  return invoke<boolean>("online_index_detail_backfill_start");
}

/** 请求暂停详情预缓存；当前这一条写完即收手，返回最新状态。 */
export function indexDetailBackfillPause(): Promise<IndexStatus> {
  return invoke<IndexStatus>("online_index_detail_backfill_pause");
}

/**
 * 显式重试问题 Mod：放行临时失败 / 历史未分类条目并复用既有补齐线程。
 * 空列表 = 重试所有可重试问题条目；永久跳过条目不允许普通重试。
 */
export function indexDetailRetry(modIds: number[]): Promise<boolean> {
  return invoke<boolean>("online_index_detail_retry", { modIds });
}

/**
 * 订阅索引进度事件（Rust 每成功写入一批数据 emit 一次，结束 / 失败也会 emit）。
 * 前端靠它实时刷新「🟡 索引同步中 (已收集 N / M 条)」，不再依赖轮询。
 */
export function onIndexProgress(handler: (status: IndexStatus) => void): Promise<UnlistenFn> {
  return listen<IndexStatus>("online://index-progress", (event) => {
    if (event.payload) handler(event.payload);
  });
}

// ---------------- v1.0：批量标题翻译（online_titles_zh.json） ----------------

/**
 * 开始批量翻译索引里的英文标题。
 * 后台单线程、**1 req/s**（与详情页翻译共用同一个全局 FIFO 限速器），可随时停止，
 * 断点续跑（已翻过的靠 titleHash 跳过）。已在跑时抛 `busy`。
 */
export function titleTranslateStart(targetLang?: string): Promise<TitleJobStatus> {
  return invoke<TitleJobStatus>("online_titles_translate_start", {
    targetLang: targetLang ?? null,
  });
}

/** 请求停止：当前这条请求跑完后退出 */
export function titleTranslateStop(): Promise<TitleJobStatus> {
  return invoke<TitleJobStatus>("online_titles_translate_stop");
}

/** 进度：已翻 / 待翻 / 总数 */
export function titleTranslateStatus(): Promise<TitleJobStatus> {
  return invoke<TitleJobStatus>("online_titles_translate_status");
}
