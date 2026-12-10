/**
 * 本地页的「版本更新」相关职责：
 * 1. 启动时只跑一次的版本检查（右下角常驻提示）；
 * 2. R190：安装版的应用内更新（检查 → 下载 → 验签 → 安装），状态由 Rust 事件推送；
 * 3. 把某个本地模组覆盖安装到服务端最新版（复用在线下载管线）。
 *
 * 三者都刻意做成“一次性 / 用户触发”，绝不轮询：
 * 启动检查用 check_update（无防抖）+ 前端 10 分钟节流，失败静默，
 * 没网 / GitHub 限流不应该在界面上刷错误；
 * 应用内更新只在 confirmed `installed` 且用户点按钮后才动，Portable / unknown 永不放行。
 */
import { ref, computed, type ComputedRef, onUnmounted } from "vue";
import { useI18n } from "vue-i18n";
import type { UnlistenFn } from "@tauri-apps/api/event";
import {
  checkUpdate,
  installStatus as fetchInstallStatus,
  onUpdateState,
  openExternalUrl,
  updateCancel,
  updateCheck,
  updateInstall,
  updateState as fetchUpdateState,
} from "../../api";
import {
  enqueueLocalUpdate,
  onTaskSettled,
  downloadTasks,
} from "../../online/downloadQueue";
import { markUpdated } from "../../modUpdates";
import { translateBackendMessage } from "../../format";
import { sessionPhase } from "../../sessionState";
import { UNKNOWN_INSTALL_STATUS } from "../../update/installKind";
import {
  IDLE_UPDATE_SNAPSHOT,
  canStartUpdate,
  type UpdateSnapshot,
} from "../../update/updateFlow";
import type { InstallStatus, ModEntry } from "../../types";

/**
 * 启动检查到的版本更新提示（右下角常驻，可点击跳转、可手动关闭）。
 * 与当前检测到的 Release 绑定：版本号 / 地址 / 正文 / 标题 / 发布时间一起携带；
 * 切换语言不重新请求，重新检测时整份替换，不会串上一个 Release 的日志。
 */
export interface UpdateNotice {
  /** 服务器最新版本（已去 v 前缀） */
  version: string;
  /** 当前运行版本 */
  currentVersion: string;
  /** Release 页面地址（https://github.com/...） */
  releaseUrl: string;
  /** Release 正文 Markdown（后端已截断；可能为空） */
  notes: string | null;
  releaseName: string | null;
  publishedAt: string | null;
}

/** 启动检查的前端节流：10 分钟内真正联网查过就跳过（只挡频繁重启，不挡新版本） */
const STARTUP_CHECK_MIN_INTERVAL_MS = 10 * 60 * 1000;
/** 上次「真正联网并拿到结论」的时间戳；成功后写，失败不写（断网不留锁） */
const STARTUP_CHECK_KEY = "aoe2mm.updateCheckAt";

function readLastCheckAt(): number {
  try {
    return Number(window.localStorage.getItem(STARTUP_CHECK_KEY) ?? 0) || 0;
  } catch {
    return 0;
  }
}

function writeLastCheckAt(): void {
  try {
    window.localStorage.setItem(STARTUP_CHECK_KEY, String(Date.now()));
  } catch {
    /* 隐私模式写不进：退化为每次启动都查（等同 v0.3.4 行为） */
  }
}

/**
 * 安装类型一次性读取（R189）。
 *
 * - **模块级单飞**：多个组件挂载 / 多次调用也只读一次注册表，避免无意义的重复 IPC 与磁盘/注册表读取；
 * - **不缓存到磁盘**：注册表与安装目录可能在两次运行之间变化，跨会话缓存只会让判断过期；
 * - **永不 reject**：`api.installStatus()` 内部已把错误与脏数据收敛成 `unknown`，
 *   失败不阻断启动，只让自动更新继续不可用。
 */
let installStatusRequest: Promise<InstallStatus> | null = null;

function loadInstallStatusOnce(): Promise<InstallStatus> {
  if (!installStatusRequest) {
    installStatusRequest = fetchInstallStatus().catch(() => ({ ...UNKNOWN_INSTALL_STATUS }));
  }
  return installStatusRequest;
}

export function useLocalUpdate(deps: {
  /** 有未保存排序改动时为 true：此时不允许静默丢弃顺序 */
  blocksRescan: ComputedRef<boolean>;
  rescan: () => Promise<void>;
  normalizeError: (e: unknown) => string;
  showToast: (text: string, kind?: "ok" | "error") => void;
}) {
  const { t } = useI18n();

  /** 启动时检查到的版本更新提示（右下角常驻，可点击跳转、可手动关闭） */
  const updateNotice = ref<UpdateNotice | null>(null);

  /**
   * 当前安装类型（R189）。安全默认 `unknown`：
   * 在真正问到后端之前，任何自动更新入口都必须保持不可用。
   */
  const installStatus = ref<InstallStatus>({ ...UNKNOWN_INSTALL_STATUS });

  /**
   * 是否允许应用内自动更新（R190 起由下载/验签/安装流程消费）。
   *
   * 判定只看 `kind`：Portable 与 unknown 一律 false —— unknown 按 Portable 同等保守处理，
   * 绝不因为「可能是安装版」就放行。本轮不新增任何自动更新 UI，保留现有
   * 「打开 Release 页手动下载」的能力（对三种类型都可用）。
   */
  const canAutoUpdate = computed<boolean>(() => installStatus.value.kind === "installed");

  /** 只读一次安装类型；不 await、失败静默（不阻断启动、不刷错误） */
  function ensureInstallStatus(): void {
    void loadInstallStatusOnce().then((status) => {
      installStatus.value = status;
    });
  }

  // ---------------- R190：安装版的应用内更新 ----------------

  /** Rust 侧更新任务状态（事件推送 + 挂载时对齐一次） */
  const updateSnapshot = ref<UpdateSnapshot>({ ...IDLE_UPDATE_SNAPSHOT });

  /** 清单里确认可安装的版本；null = 还没有可信结论（不显示应用内更新入口） */
  const installableVersion = ref<string | null>(null);

  /** 用户已经启动过应用内更新：此后才展示下载 / 验签 / 安装进度 */
  const installStarted = ref(false);

  /** 命令已经发出但 Rust 还没推回第一个状态（挡连点，避免并行发起两次下载） */
  const appUpdateRequesting = ref(false);

  /** 应用内更新探测是否已发起（每次运行只探一次，不重复请求清单） */
  let probed = false;

  /** 是否显示「应用内更新」能力：只有 confirmed installed 才可能为 true */
  const inAppAvailable = computed<boolean>(
    () => canAutoUpdate.value && installableVersion.value !== null,
  );

  /**
   * 是否允许点击应用内更新按钮：
   * 已确认可安装 + 当前没有别的动作在跑（防重复点击、防并行下载）。
   */
  const canStartAppUpdate = computed<boolean>(
    () =>
      inAppAvailable.value &&
      !appUpdateRequesting.value &&
      updateSnapshot.value.stage !== "installing" &&
      canStartUpdate(updateSnapshot.value.stage),
  );

  /**
   * 面板要展示的进度快照。
   * 只有「用户真的启动过」或「Rust 正在下载/验签/安装」时才向上暴露，
   * 避免启动时那次静默探测失败（例如 latest.json 还没发布）在界面上刷一条错误。
   */
  const appUpdateView = computed<UpdateSnapshot | null>(() => {
    const snapshot = updateSnapshot.value;
    const running =
      snapshot.stage === "downloading" ||
      snapshot.stage === "verifying" ||
      snapshot.stage === "installing";
    if (running || installStarted.value) return snapshot;
    return null;
  });

  /** 状态事件订阅；组件卸载 / 面板销毁时解除，避免多份监听互相覆盖 */
  let detachUpdateState: UnlistenFn | null = null;
  let disposed = false;

  void onUpdateState((snapshot) => {
    updateSnapshot.value = snapshot;
    if (snapshot.stage === "available" && snapshot.version) {
      installableVersion.value = snapshot.version;
    }
    if (snapshot.stage === "downloading" || snapshot.stage === "installing") {
      // 后端已经在跑任务（例如窗口重载后接管状态）：恢复进度展示
      installStarted.value = true;
    }
  })
    .then((fn) => {
      if (disposed) {
        fn();
        return;
      }
      detachUpdateState = fn;
    })
    .catch(() => {
      /* 事件订阅失败只影响进度实时性：面板仍可通过 update_state 读取一次 */
    });

  // 挂载时对齐一次后端状态：避免重载后继续显示上一轮的残留进度
  void fetchUpdateState()
    .then((snapshot) => {
      if (disposed) return;
      updateSnapshot.value = snapshot;
      if (snapshot.stage === "available" && snapshot.version) {
        installableVersion.value = snapshot.version;
      }
    })
    .catch(() => {
      /* 读不到状态就保持 idle：不影响其它功能 */
    });

  /**
   * 探测一次「是否有可安装的新版本」（R190）。
   *
   * - 只在 confirmed `installed` 时发起：Portable / unknown 永远不请求 Updater 清单；
   * - 每次运行最多一次（`probed` 闸门），不因为组件重新挂载或语言切换重复请求；
   * - 失败静默：`latest.json` 尚未发布 / 网络不可用时退回「手动下载 Release」，
   *   不在界面上刷错误；
   * - 与 `check_update` 完全解耦：即便版本检查被 10 分钟节流跳过，这里也照常探测一次。
   */
  function probeInstallableUpdate(): void {
    if (probed) return;
    probed = true;
    if (window.navigator.onLine === false) return;
    void loadInstallStatusOnce().then((status) => {
      installStatus.value = status;
      if (!(status.kind === "installed" && status.autoUpdate)) return;
      void updateCheck()
        .then((outcome) => {
          if (disposed) return;
          if (outcome.available && outcome.version) {
            installableVersion.value = outcome.version;
          }
        })
        .catch(() => {
          /* 清单不可用：保持「无应用内更新」，手动下载仍然可用 */
        });
    });
  }

  /**
   * 启动应用内更新（检查 → 下载 → 验签 → 安装全部由 Rust 完成）。
   * Windows 上安装器启动后进程会直接退出，正常情况下这个 Promise 不会解析。
   */
  async function startAutoUpdate(): Promise<void> {
    if (!canStartAppUpdate.value) return;
    installStarted.value = true;
    appUpdateRequesting.value = true;
    try {
      const result = await updateInstall();
      if (result === "cancelled") deps.showToast(t("update.autoCancelled"));
    } catch (e) {
      deps.showToast(translateBackendMessage(deps.normalizeError(e)), "error");
    } finally {
      appUpdateRequesting.value = false;
    }
  }

  /**
   * 请求取消：插件的下载无法中断，取消只保证「不进入安装阶段」。
   * 因此文案是「已取消安装」，绝不写成「已停止下载」。
   */
  async function cancelAutoUpdate(): Promise<void> {
    try {
      const accepted = await updateCancel();
      if (accepted) deps.showToast(t("update.autoCancelRequested"));
    } catch (e) {
      deps.showToast(translateBackendMessage(deps.normalizeError(e)), "error");
    }
  }

  /**
   * 正在本地更新的 entryId（从统一队列派生）。
   * 找 kind=local_update 且状态为 downloading/installing 的任务，取其 entryId。
   */
  const updatingEntryId = computed<string | null>(() => {
    for (const task of downloadTasks.value) {
      if (
        task.kind === "local_update" &&
        (task.status === "downloading" || task.status === "installing") &&
        task.entryId
      ) {
        return task.entryId;
      }
    }
    return null;
  });

  /** rescan 防抖：批量连续完成时合并成一次 */
  let rescanTimer: number | null = null;
  function scheduleRescan() {
    if (rescanTimer !== null) window.clearTimeout(rescanTimer);
    rescanTimer = window.setTimeout(() => {
      rescanTimer = null;
      void deps.rescan();
    }, 400);
  }

  // 监听队列任务完成：local_update 类型的任务成功后清除角标 + rescan
  const offSettled = onTaskSettled((task) => {
    if (task.kind !== "local_update") return;
    if (task.status === "done") {
      if (task.entryId) markUpdated(task.entryId);
      deps.showToast(t("update.modDoneToast"));
      scheduleRescan();
    } else if (task.status === "failed" && task.error) {
      deps.showToast(task.error, "error");
    }
  });

  onUnmounted(() => {
    offSettled();
    disposed = true;
    if (detachUpdateState) {
      detachUpdateState();
      detachUpdateState = null;
    }
    if (rescanTimer !== null) window.clearTimeout(rescanTimer);
  });

  /**
   * 把本地模组覆盖安装到服务端最新版。
   * 走统一下载队列（enqueueLocalUpdate），与在线下载共享串行泵。
   * force=true 自动设置（覆盖已有本地目录，旧目录先备份）。
   */
  async function handleUpdateMod(mod: ModEntry): Promise<void> {
    const modId = mod.workshopId ?? 0;
    if (modId <= 0 || updatingEntryId.value) return;
    // v0.6：离线状态下必须拦截下载（本地收藏/备注仍然可用）
    if (sessionPhase.value !== "online") {
      deps.showToast(t("online.offlineBlocked"), "error");
      return;
    }
    if (deps.blocksRescan.value) {
      deps.showToast(t("sort.unsavedBlock"), "error");
      return;
    }
    const result = enqueueLocalUpdate(modId, mod.displayName, mod.id);
    if (!result.accepted && result.reason === "duplicate") {
      deps.showToast(t("downloader.alreadyQueued"), "error");
    }
  }

  /**
   * 启动时只跑一次版本检查（不轮询、不重试）。
   *
   * 【v0.4.7 修复：右下角更新提示长期不弹】
   * 旧实现调 check_update_auto，Rust 侧有 2 小时防抖，命中防抖时回放的是「上次的结论」；
   * 而那次结论通常就是 has_update=false ⇒ 新版本发布后，只要还在窗口期内，重启多少次都不弹。
   * 现在改调 check_update（与设置页「检查更新」同一条链路，无防抖），
   * 节流挪到前端：只有「10 分钟内真正联网查过」才跳过，失败不写时间戳，断网直接不发请求。
   */
  async function runStartupUpdateCheck(): Promise<void> {
    // 安装类型与版本检查解耦：断网 / 节流跳过版本检查时也照样只问一次（本地读注册表，不联网）
    ensureInstallStatus();
    // 应用内更新探测（R190）：只在 installed 时真正发请求，与下面的版本检查互不影响
    probeInstallableUpdate();
    // 断网时不发请求：Rust 侧三个镜像会各等一次超时，白拖住后台线程十几秒
    if (window.navigator.onLine === false) return;
    const last = readLastCheckAt();
    if (last > 0 && Date.now() - last < STARTUP_CHECK_MIN_INTERVAL_MS) return;
    try {
      const info = await checkUpdate();
      writeLastCheckAt();
      if (!info?.hasUpdate) return;
      updateNotice.value = {
        version: info.latestVersion,
        currentVersion: info.currentVersion,
        releaseUrl: info.releaseUrl,
        notes: info.notes,
        releaseName: info.releaseName,
        publishedAt: info.publishedAt,
      };
    } catch {
      /* 静默失败：没网 / 限流不该在界面上刷错误 */
    }
  }

  /** 点击右下角提示：拉系统浏览器到 Release 页面（不在 WebView 里跳转） */
  async function openUpdatePage(): Promise<void> {
    const url = updateNotice.value?.releaseUrl;
    if (!url) return;
    try {
      await openExternalUrl(url);
      updateNotice.value = null;
    } catch (e) {
      deps.showToast(translateBackendMessage(deps.normalizeError(e)), "error");
    }
  }

  /** 手动关闭提示（用户不想现在更新） */
  function dismissUpdateNotice(): void {
    updateNotice.value = null;
  }

  return {
    updateNotice,
    installStatus,
    canAutoUpdate,
    ensureInstallStatus,
    // R190：应用内更新（安装版）
    updateSnapshot,
    appUpdateView,
    inAppAvailable,
    canStartAppUpdate,
    startAutoUpdate,
    cancelAutoUpdate,
    updatingEntryId,
    handleUpdateMod,
    runStartupUpdateCheck,
    openUpdatePage,
    dismissUpdateNotice,
  };
}

export type LocalUpdate = ReturnType<typeof useLocalUpdate>;
