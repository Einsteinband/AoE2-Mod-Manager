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
 *
 * R207 结构调整：状态从「每次调用新建一份」改为**控制器 + 模块级单例**。
 * 原因：设置 → 关于（AboutTab）在切 Tab 时反复挂载 / 卸载，若各自新建实例，
 * 会重复订阅 update:state、重复探测清单，且两边看到的状态互不相通。
 * 现在 `useLocalUpdate`（本地页）与 `useAppUpdate`（设置页等只读消费方）
 * 拿到的是同一个控制器，整个应用只订阅一次、只探测一次。
 */
import { ref, computed, watch, type ComputedRef } from "vue";
import { useI18n } from "vue-i18n";
import {
  checkUpdate,
  installStatus as fetchInstallStatus,
  onUpdateState,
  openExternalUrl,
  updateCancel,
  updateCheck,
  updateInstall,
  updateInstallPending,
  updateRevealPending,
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
  isNewerVersion,
  sameReleaseVersion,
  type UpdateCheckOutcome,
  type UpdateSnapshot,
} from "../../update/updateFlow";
import {
  deriveUpdateState,
  type GithubFacts,
  type ManifestFacts,
} from "../../update/updateState";
import { isLocalManifestAuthorityEnabled } from "../../update/updateChannel";
import type { InstallStatus, ModEntry, UpdateInfo } from "../../types";

/**
 * 测试构建（R210）里，通知面板的「打开 Release」指向 GitHub 发布列表。
 * 本地清单没有对应的 Release 页面，这里只保证按钮不是死链；
 * 0.6.5 并未发布，点开看到的是线上既有版本，属预期。
 */
const MANIFEST_NOTICE_RELEASE_URL =
  "https://github.com/Einsteinband/AoE2-Mod-Manager/releases";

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

/** 文案函数：与 vue-i18n 的 t 兼容的最小子集，便于控制器脱离 setup 上下文单测 */
export type Translate = (key: string, named?: Record<string, unknown>) => string;

/** 控制器依赖：LocalBrowser 注入真实实现，设置页等只读消费方注入无副作用兜底实现 */
export interface LocalUpdateDeps {
  /** 有未保存排序改动时为 true：此时不允许静默丢弃顺序 */
  blocksRescan: ComputedRef<boolean>;
  rescan: () => Promise<void>;
  normalizeError: (e: unknown) => string;
  showToast: (text: string, kind?: "ok" | "error") => void;
  translate: Translate;
  /**
   * 本地清单版本权威模式（R209）。
   *
   * 不传 = 按构建标记判定（`import.meta.env.VITE_UPDATE_TEST_LOCAL_MANIFEST`）：
   * 只有显式设置该标记的测试构建才为 true，正式构建恒为 false。
   * 仅供单测显式注入，真实调用方（LocalBrowser）不要传这个字段。
   */
  localManifestAuthority?: boolean;
}

/**
 * 应用内更新控制器：一份状态 + 一份订阅。
 * 生产环境由模块级单例持有；测试直接构造，互不污染。
 */
export function createUpdateController(initialDeps: LocalUpdateDeps) {
  let deps = initialDeps;
  const tr = (key: string, named?: Record<string, unknown>): string =>
    deps.translate(key, named);

  /**
   * 本地清单版本权威模式（R209）：只由构建标记 / 单测注入决定，**与 endpoint 地址无关**。
   * 为 false 时保持 R207 行为：GitHub 版本与清单版本必须严格一致才放行。
   */
  const manifestAuthority: boolean =
    initialDeps.localManifestAuthority ?? isLocalManifestAuthorityEnabled();

  /** 启动时检查到的版本更新提示（右下角常驻，可点击跳转、可手动关闭） */
  const updateNotice = ref<UpdateNotice | null>(null);

  /**
   * 当前通知是否来自 updater 清单（R210，只在测试构建可能出现）。
   *
   * 用途：清单结论变化时要能把自己写进去的通知撤回，而不是误删 GitHub 通知。
   */
  let noticeFromManifest = false;

  /** 用户本次会话内关闭过的版本：同一版本不再弹回；更高版本仍然可以重新提示 */
  const dismissedVersion = ref<string | null>(null);

  /**
   * GitHub 检查的原始结论（R212）：启动检查与设置页「检查更新」共用同一份事实，
   * 不再各查一份、各算一套结论。
   */
  const githubInfo = ref<UpdateInfo | null>(null);
  const githubFacts = ref<GithubFacts>({
    status: "idle",
    hasUpdate: false,
    version: null,
    currentVersion: null,
  });

  /** updater 清单探测事实（R212）：只有一个来源，重复请求会被合并 */
  const manifestFacts = ref<ManifestFacts>({
    status: "idle",
    version: null,
    currentVersion: null,
    available: false,
  });

  /** 最近一次清单探测的原始结论（保留 notes / publishedAt，供统一结论使用） */
  const manifestOutcome = ref<UpdateCheckOutcome | null>(null);

  /** 请求序号：旧请求晚返回时直接丢弃，不能覆盖新结论 */
  let githubSeq = 0;
  let manifestSeq = 0;
  /** 清单探测单飞：并发调用共享同一次请求，避免重复打清单 */
  let manifestRequest: Promise<void> | null = null;

  /**
   * 当前安装类型（R189）。安全默认 `unknown`：
   * 在真正问到后端之前，任何自动更新入口都必须保持不可用。
   */
  const installStatus = ref<InstallStatus>({ ...UNKNOWN_INSTALL_STATUS });

  /**
   * 安装类型一次性读取（R189）。
   *
   * - **单飞**：同一控制器内多组件 / 多次调用只读一次注册表，避免无意义的重复 IPC 与磁盘/注册表读取；
   * - **不缓存到磁盘**：注册表与安装目录可能在两次运行之间变化，跨会话缓存只会让判断过期；
   * - **永不 reject**：`api.installStatus()` 内部已把错误与脏数据收敛成 `unknown`，
   *   失败不阻断启动，只让自动更新继续不可用。
   */
  let installStatusRequest: Promise<InstallStatus> | null = null;

  function loadInstallStatusOnce(): Promise<InstallStatus> {
    if (!installStatusRequest) {
      installStatusRequest = fetchInstallStatus().catch(() => ({
        ...UNKNOWN_INSTALL_STATUS,
      }));
    }
    return installStatusRequest;
  }

  /**
   * 是否允许应用内自动更新（R190 起由下载/验签/安装流程消费）。
   *
   * 判定只看 `kind`：Portable 与 unknown 一律 false —— unknown 按 Portable 同等保守处理，
   * 绝不因为「可能是安装版」就放行。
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

  /**
   * 清单里确认可安装的版本（R214：派生值，不再独立可写）。
   *
   * 唯一来源是 `manifestFacts`：探测失败 / 正在重新探测 / 清理时都自动变回 null，
   * Rust 的安装进度事件也不能再把它填回来，从根上消除「探测失败后旧版本复活」的漂移。
   */
  const installableVersion = computed<string | null>(() =>
    manifestFacts.value.status === "done" ? manifestFacts.value.version : null,
  );

  /** 用户已经启动过应用内更新：此后才展示下载 / 验签 / 安装进度 */
  const installStarted = ref(false);

  /**
   * R226：用户关掉了「下载完成」提示。
   *
   * 只影响通知面板是否展示，**不影响**安装包本身，也不影响设置页入口；
   * 换成另一个安装包（重新下载 / 换版本）时自动恢复为「未关闭」。
   */
  const pendingNoticeDismissed = ref(false);

  /** 命令已经发出但 Rust 还没推回第一个状态（挡连点，避免并行发起两次下载） */
  const appUpdateRequesting = ref(false);

  /** 应用内更新探测是否已发起（每次运行只探一次，不重复请求清单） */
  let probed = false;

  /**
   * 统一更新状态（R212）：汇总安装类型、GitHub 结论、清单结论与安装进度，
   * 只在这里判断「谁是权威 / 版本关系 / 是否允许安装 / 通知是否展示」。
   *
   * 通知面板（LocalBrowser）与设置页（AboutTab）都消费这一份状态，
   * 不允许任何 UI 再自行比较版本或猜权威来源。
   */
  const updateState = computed(() =>
    deriveUpdateState({
      authority: manifestAuthority ? "manifest" : "github",
      github: githubFacts.value,
      manifest: manifestFacts.value,
      install: {
        kind: installStatus.value.kind,
        autoUpdate: installStatus.value.autoUpdate,
        stage: updateSnapshot.value.stage,
        started: installStarted.value,
        // R225：待安装包只用于「下载完成」展示，不再参与版本比较或状态优先级
        pending: updateSnapshot.value.pending,
      },
      dismissedVersion: dismissedVersion.value,
    }),
  );

  /**
   * 统一结论的可展示内容（R212）：版本号 / 日志 / 链接由结论来源决定，
   * 通知面板与设置页都从这里取，不再各自拼装。
   */
  const updateConclusion = computed<UpdateNotice | null>(() => {
    const state = updateState.value;
    if (!state.version) return null;
    // R220：下载好的包一定来自 updater 清单；此时即便 GitHub 侧没给出结论（source=null），
    // 版本与日志仍应挂在清单上，否则「关于」页会拿不到已下载版本号。
    const source =
      state.source ?? (updateSnapshot.value.pending ? "manifest" : null);
    if (source === "manifest") {
      const outcome = manifestOutcome.value;
      return {
        version: state.version,
        currentVersion: state.currentVersion,
        releaseUrl: MANIFEST_NOTICE_RELEASE_URL,
        notes: outcome?.notes ?? null,
        releaseName: `v${state.version}`,
        publishedAt: outcome?.publishedAt ?? null,
      };
    }
    const info = githubInfo.value;
    return {
      version: state.version,
      currentVersion: state.currentVersion,
      releaseUrl: info?.releaseUrl ?? MANIFEST_NOTICE_RELEASE_URL,
      notes: info?.notes ?? null,
      releaseName: info?.releaseName ?? `v${state.version}`,
      publishedAt: info?.publishedAt ?? null,
    };
  });

  /** 是否显示「应用内更新」能力：只有 confirmed installed 才可能为 true */
  const inAppAvailable = computed<boolean>(
    () => canAutoUpdate.value && installableVersion.value !== null,
  );

  /**
   * R226：本次运行是否已经有一个「验签通过的安装包」。
   *
   * 这是**独立事实**，不参与「有没有更新」的判定：
   * 检查得到 upToDate / 检查失败 / 断网，都不会让它变 false；
   * 只有开始新的下载（后端 `forget_pending()`）或安装完成才会清空。
   */
  const hasPendingPackage = computed<boolean>(() => updateSnapshot.value.pending !== null);

  /**
   * R226：「下载完成」自己的展示内容。
   *
   * 版本取安装包自己的版本（`pending.version`），**绝不**换成检查结果里的更高版本，
   * 否则会出现「已下载 v0.6.5」被写成「v0.6.6」的错误标注。
   */
  const pendingNotice = computed<UpdateNotice | null>(() => {
    const pending = updateSnapshot.value.pending;
    if (!pending) return null;
    const conclusion = updateConclusion.value;
    return {
      version: pending.version,
      currentVersion: updateState.value.currentVersion,
      releaseUrl: conclusion?.releaseUrl ?? MANIFEST_NOTICE_RELEASE_URL,
      notes: conclusion?.notes ?? null,
      releaseName: `v${pending.version}`,
      publishedAt: conclusion?.publishedAt ?? null,
    };
  });

  /**
   * R226：通知面板展示内容（唯一来源）。
   *
   * 只要本次运行有验签通过的安装包，就以「这个包」为准（版本取 `pending.version`）；
   * 否则依次退回检查结论、GitHub 通知。这样面板标题不会出现「写着 v0.6.6、
   * 点安装装的是 v0.6.5」的错位。
   */
  const updateNoticeView = computed<UpdateNotice | null>(
    () => pendingNotice.value ?? updateConclusion.value ?? updateNotice.value,
  );

  /**
   * R226：通知面板是否展示。
   *
   * - 有安装包：由「用户是否关掉过这条提示」决定（关闭只收提示，不删包）；
   * - 没有安装包：沿用旧闸门（有 GitHub/清单通知且有可展示内容）。
   */
  const updatePanelVisible = computed<boolean>(() => {
    if (hasPendingPackage.value) return !pendingNoticeDismissed.value;
    return updateNotice.value !== null && updateNoticeView.value !== null;
  });

  // 换了另一个安装包（重新下载 / 换版本）：上一条「关闭」不再适用
  watch(
    () => updateSnapshot.value.pending?.path ?? null,
    (next, prev) => {
      if (next && next !== prev) pendingNoticeDismissed.value = false;
    },
  );

  /**
   * 通知里的版本（GitHub API 数据源）与 updater 清单里的可安装版本是否一致。
   * 正式构建：两个数据源必须指向同一版本才允许展示 / 启动应用内更新
   * （清单可能已被替换、Release 可能已被删除，版本不一致时装错包比"不装"严重得多）。
   * 测试构建（R209 显式标记）：清单是唯一权威，只要求清单给出结论；
   * 这是唯一的分支差异，签名验证与安装类型闸门都不受影响。
   *
   * R214：这只是「版本对不对」的最后一道比较，**不再是安装准入**。
   * 准入统一由 `updateState.canInstall` 决定，见 `canStartAppUpdate`。
   */
  const noticeMatchesInstallable = computed<boolean>(() => {
    if (manifestAuthority) return installableVersion.value !== null;
    return sameReleaseVersion(updateNotice.value?.version, installableVersion.value);
  });

  /**
   * 是否允许点击「下载更新」（R225：已下载过也可以再下载一次，不再被待安装包挡住）。
   *
   * 组成：`updateState.canInstall`（权威来源已确认更新 + 安装类型允许 + 版本一致）
   * + 当前没有别的动作在跑（防重复点击、防并行下载）。
   * 统一状态一旦进入 failed / upToDate，这里立即为 false —— 旧通知不再能放开入口。
   */
  const canStartAppUpdate = computed<boolean>(
    () =>
      updateState.value.canInstall &&
      !appUpdateRequesting.value &&
      updateSnapshot.value.stage !== "installing" &&
      canStartUpdate(updateSnapshot.value.stage),
  );

  /**
   * 是否允许点击「立即安装」（R225）：唯一依据是「本次运行已经下载并验签通过一个包」，
   * 与是否还能再下载一次无关（两者可以同时可用）。
   */
  const canInstallPending = computed<boolean>(
    () =>
      updateSnapshot.value.pending !== null &&
      canAutoUpdate.value &&
      !appUpdateRequesting.value &&
      // 检查任务持有后端的单任务闸门：检查期间点安装只会被 `update.busy` 拒绝，
      // 因此这里短暂禁用（入口仍在，不会消失）
      updateSnapshot.value.stage !== "checking" &&
      updateSnapshot.value.stage !== "installing",
  );

  /**
   * 面板要展示的进度快照。
   *
   * R207 修复（R206 根因）：旧实现只在 `running || installStarted` 时暴露快照，
   * 而 `installStarted` 只在 `startAutoUpdate()` 里置位、`startAutoUpdate()` 又只能由
   * 面板按钮触发 —— 面板按钮又以本快照非空为前提，形成死锁，首次永远看不到入口。
   * R214：可安装入口只在统一状态允许安装时暴露（`updateState.canInstall`）。
   * R216：区分「安装真的在跑」与「旧的安装标记」。
   * R225：**下载完成后的展示改为看 `pending`**。它不再是一种「更新状态优先级」，
   * 只是「本次运行已经拿到一个验签通过的包」这一事实；检查、断网、GitHub 无更新
   * 都不会让它消失，两处界面因此不会再分叉。
   */
  const appUpdateView = computed<UpdateSnapshot | null>(() => {
    const snapshot = updateSnapshot.value;
    const running =
      snapshot.stage === "downloading" ||
      snapshot.stage === "verifying" ||
      snapshot.stage === "installing";
    if (running) return snapshot;
    // 下载完成：展示版本、文件名、真实路径与「立即安装 / 打开文件所在目录」
    if (snapshot.pending) return snapshot;
    const canInstall = updateState.value.canInstall;
    if (canInstall && (installStarted.value || snapshot.stage === "available")) {
      return snapshot;
    }
    return null;
  });

  /**
   * 状态事件订阅；整个应用只订阅一次（控制器单例）。
   *
   * R214：安装进度事件**不再回写清单事实**。曾经在这里把 `available` 事件的版本
   * 直接写进 installableVersion，导致探测失败后旧版本被事件重新填回、入口重新放开；
   * 清单结论现在只由 `refreshInstallable()` 写 `manifestFacts`。
   */
  void onUpdateState((snapshot) => {
    updateSnapshot.value = snapshot;
    if (snapshot.stage === "downloading" || snapshot.stage === "installing") {
      // 后端已经在跑任务（例如窗口重载后接管状态）：恢复进度展示
      installStarted.value = true;
    }
  }).catch(() => {
    /* 事件订阅失败只影响进度实时性：面板仍可通过 update_state 读取一次 */
  });

  // 挂载时对齐一次后端状态：避免重载后继续显示上一轮的残留进度
  void fetchUpdateState()
    .then((snapshot) => {
      updateSnapshot.value = snapshot;
      // R214：快照只用于进度展示，不回写清单事实（清单结论只来自 refreshInstallable）
    })
    .catch(() => {
      /* 读不到状态就保持 idle：不影响其它功能 */
    });

  /**
   * 记录一次 GitHub 检查结论（R212：启动检查与设置页检查共用）。
   *
   * - 只更新事实与正式构建的通知，不自行判断「能不能装」——那是 `updateState` 的事；
   * - 测试构建（清单权威）下不写通知：GitHub 无更新不能挡住清单给出的 0.6.5；
   * - 检查失败不清空已确认的旧通知（一个来源失败不应抹掉另一个有效结论）。
   */
  function applyGithubCheck(info: UpdateInfo | null, failed = false): void {
    githubInfo.value = info;
    githubFacts.value = failed || !info
      ? {
          status: failed ? "failed" : "idle",
          hasUpdate: false,
          version: null,
          currentVersion: githubFacts.value.currentVersion,
        }
      : {
          status: "done",
          hasUpdate: info.hasUpdate === true,
          version: info.latestVersion ?? null,
          currentVersion: info.currentVersion ?? null,
        };

    if (manifestAuthority || failed || !info) return;
    if (!info.hasUpdate) {
      // GitHub 明确说没有新版本：撤回 GitHub 来源的通知；清单来源的通知不动
      if (!noticeFromManifest) updateNotice.value = null;
      return;
    }
    if (!sameReleaseVersion(info.latestVersion, updateSnapshot.value.version)) {
      // 换了新版本：上一轮安装尝试的进度 / 失败态不应带到新提示上
      installStarted.value = false;
    }
    updateNotice.value = {
      version: info.latestVersion,
      currentVersion: info.currentVersion,
      releaseUrl: info.releaseUrl,
      notes: info.notes,
      releaseName: info.releaseName,
      publishedAt: info.publishedAt,
    };
    noticeFromManifest = false;
  }

  /**
   * 手动「检查更新」（设置 → 关于）：与启动检查走同一条 GitHub 链路、同一份事实。
   *
   * 跳过节流（用户主动点了），失败照常抛出，由调用方展示错误文案；
   * 事实是否可靠由这里统一记录，UI 不需要自己记状态。
   */
  async function checkUpdateNow(): Promise<UpdateInfo> {
    const seq = (githubSeq += 1);
    githubFacts.value = { ...githubFacts.value, status: "checking" };
    try {
      const info = await checkUpdate();
      if (seq === githubSeq) {
        writeLastCheckAt();
        applyGithubCheck(info);
      }
      return info;
    } catch (e) {
      if (seq === githubSeq) applyGithubCheck(null, true);
      throw e;
    }
  }

  /**
   * 把清单结论同步成通知面板的数据源（R210 / R212，仅测试构建）。
   *
   * - 正式构建直接返回：通知面板仍只由 GitHub 结论驱动，清单再新也不越过 GitHub 闸门；
   * - 展示条件：清单给出可安装版本，且该版本**严格高于**当前安装版本；
   * - 版本号、更新日志一律取清单，不掺 GitHub 通知里的版本；
   * - 清单没有结论 / 不高于当前版本 / 安装类型不允许（`refreshInstallable` 提前返回）时，
   *   撤回本函数写进去的通知，不留陈旧入口。
   */
  function syncManifestNotice(outcome: UpdateCheckOutcome): void {
    if (!manifestAuthority) return;
    const version = outcome.version;
    if (!outcome.available || !version || !isNewerVersion(version, outcome.currentVersion)) {
      clearManifestNotice();
      return;
    }
    if (version === dismissedVersion.value) {
      // 用户关闭过这个版本：保留状态（设置页入口仍在），只是不再弹通知
      clearManifestNotice();
      return;
    }
    updateNotice.value = {
      version,
      currentVersion: outcome.currentVersion,
      releaseUrl: MANIFEST_NOTICE_RELEASE_URL,
      notes: outcome.notes,
      releaseName: `v${version}`,
      publishedAt: outcome.publishedAt,
    };
    noticeFromManifest = true;
  }

  /** 撤回「清单来源」的通知；GitHub 来源的通知不受影响 */
  function clearManifestNotice(): void {
    if (!noticeFromManifest) return;
    noticeFromManifest = false;
    updateNotice.value = null;
  }

  /**
   * 重新向 Updater 清单确认「可安装版本」（R207 起对设置页开放）。
   *
   * - 只在 confirmed `installed` 时发起：Portable / unknown 永远不请求清单；
   * - **单飞**：并发调用共享同一次请求，不重复打清单；
   * - **序号保护**：更晚发起的请求会作废更早的返回，旧结论不得覆盖新结论；
   * - 本函数是 `manifestFacts` 的**唯一写入点**（R214）：成功写 done、失败写 failed、
   *   非安装版写 done + 无版本；`installableVersion` 由它派生，不再单独赋值。
   */
  function refreshInstallable(): Promise<void> {
    if (manifestRequest) return manifestRequest;
    const seq = (manifestSeq += 1);
    manifestFacts.value = { ...manifestFacts.value, status: "checking" };
    manifestRequest = (async () => {
      const status = await loadInstallStatusOnce();
      installStatus.value = status;
      if (!(status.kind === "installed" && status.autoUpdate)) {
        manifestFacts.value = {
          status: "done",
          version: null,
          currentVersion: null,
          available: false,
        };
        clearManifestNotice();
        return;
      }
      try {
        const outcome = await updateCheck();
        if (seq !== manifestSeq) return;
        manifestOutcome.value = outcome;
        manifestFacts.value = {
          status: "done",
          version: outcome.available ? outcome.version : null,
          currentVersion: outcome.currentVersion ?? null,
          available: outcome.available === true,
        };
        // R210：测试构建下清单同时是通知面板的数据源
        syncManifestNotice(outcome);
      } catch {
        if (seq !== manifestSeq) return;
        manifestOutcome.value = null;
        manifestFacts.value = {
          status: "failed",
          version: null,
          currentVersion: null,
          available: false,
        };
        clearManifestNotice();
      }
    })().finally(() => {
      manifestRequest = null;
    });
    return manifestRequest;
  }

  /**
   * 探测一次「是否有可安装的新版本」（R190 / R207）。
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
    if (typeof window !== "undefined" && window.navigator.onLine === false) return;
    void loadInstallStatusOnce().then((status) => {
      installStatus.value = status;
      if (!(status.kind === "installed" && status.autoUpdate)) return;
      void refreshInstallable();
    });
  }

  /**
   * 启动应用内更新：只做「检查 → 下载 → 验签」，**不安装**（R220）。
   *
   * R214：这是下载的**唯一入口**，准入与设置页、面板共用 `updateState.canInstall`。
   * 即使有调用方绕过按钮直接调用本函数，也拿不到启动许可：
   * - `updateState` 进入 failed / upToDate / 检查未完成时一律拒绝；
   * - 保留 `canStartAppUpdate`（防重复点击、防并行下载、安装中拒绝）；
   * - `expectedVersion` 是调用方看到的版本（面板来自统一结论，设置页来自本次检查结果）：
   *   与 Updater 清单确认的可安装版本不一致时仍然**拒绝启动**，这是最后一道版本一致性保护。
   *
   * 下载与验签完成后，Rust 侧停在 `readyToInstall` 并返回 `downloaded`；
   * 安装必须由用户点「立即安装」→ `installPendingUpdate()`。
   */
  async function startAutoUpdate(expectedVersion?: string | null): Promise<void> {
    // 统一准入：与设置页、通知面板同一结论，旧通知不再能单独放开下载
    if (!updateState.value.canInstall) return;
    if (!canStartAppUpdate.value) return;
    const target =
      expectedVersion ?? updateConclusion.value?.version ?? updateNotice.value?.version ?? null;
    // 正式构建：目标版本必须与清单确认的可安装版本一致；
    // 测试构建（R209）：清单权威，只要清单给出结论即可启动（实际版本由 Rust 侧清单决定）。
    const versionAllowed = manifestAuthority
      ? installableVersion.value !== null
      : sameReleaseVersion(target, installableVersion.value);
    if (!versionAllowed) return;
    installStarted.value = true;
    // R226：新的一次下载开始，旧的「关闭」标记作废（新包应当重新提示）
    pendingNoticeDismissed.value = false;
    appUpdateRequesting.value = true;
    try {
      const result = await updateInstall();
      if (result === "cancelled") deps.showToast(tr("update.autoCancelled"));
      else deps.showToast(tr("update.autoDownloadedToast"));
    } catch (e) {
      deps.showToast(translateBackendMessage(deps.normalizeError(e)), "error");
    } finally {
      appUpdateRequesting.value = false;
    }
  }

  /**
   * 安装已经下载并验签通过的更新包（R220：**唯一**会启动安装器的入口）。
   *
   * R225：只要本次运行有验签通过的包即可安装；下载入口不再被它挡住。
   * 重复点击由 `appUpdateRequesting` 与 Rust 侧 `begin()` 双重拦截。
   * Windows 上安装器启动后进程会退出，Promise 通常不会解析。
   */
  async function installPendingUpdate(): Promise<void> {
    if (!canInstallPending.value) return;
    appUpdateRequesting.value = true;
    try {
      const result = await updateInstallPending();
      if (result === "cancelled") deps.showToast(tr("update.autoCancelled"));
    } catch (e) {
      deps.showToast(translateBackendMessage(deps.normalizeError(e)), "error");
    } finally {
      appUpdateRequesting.value = false;
    }
  }

  /**
   * 在文件管理器中定位刚下载的安装包（R225）。
   *
   * 路径完全来自后端（真实保存位置），前端不拼路径；后端只对「本次运行下载完成」
   * 的包放行，取消自动恢复后它不会猜上一次运行留下的文件。
   */
  async function revealPendingPackage(): Promise<void> {
    if (!updateSnapshot.value.pending) return;
    try {
      await updateRevealPending();
    } catch (e) {
      deps.showToast(translateBackendMessage(deps.normalizeError(e)), "error");
    }
  }

  /**
   * 请求取消：插件的下载无法中断，取消只保证「不进入安装阶段」。
   * 因此文案是「已取消安装」，绝不写成「已停止下载」。
   */
  async function cancelAutoUpdate(): Promise<void> {
    try {
      const accepted = await updateCancel();
      if (accepted) deps.showToast(tr("update.autoCancelRequested"));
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
  onTaskSettled((task) => {
    if (task.kind !== "local_update") return;
    if (task.status === "done") {
      if (task.entryId) markUpdated(task.entryId);
      deps.showToast(tr("update.modDoneToast"));
      scheduleRescan();
    } else if (task.status === "failed" && task.error) {
      deps.showToast(task.error, "error");
    }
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
      deps.showToast(tr("online.offlineBlocked"), "error");
      return;
    }
    if (deps.blocksRescan.value) {
      deps.showToast(tr("sort.unsavedBlock"), "error");
      return;
    }
    const result = enqueueLocalUpdate(modId, mod.displayName, mod.id);
    if (!result.accepted && result.reason === "duplicate") {
      deps.showToast(tr("downloader.alreadyQueued"), "error");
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
    // R210 / R212：测试构建（本地清单权威）下，清单就是唯一数据源，
    // 不再发 GitHub 请求（既省一次网络，也不会出现「面板写 0.6.4、实际装 0.6.5」的错位）。
    // 正式构建不走这条分支，GitHub 结论仍是通知的唯一来源。
    if (manifestAuthority) return;
    // 断网时不发请求：Rust 侧三个镜像会各等一次超时，白拖住后台线程十几秒
    if (window.navigator.onLine === false) return;
    const last = readLastCheckAt();
    if (last > 0 && Date.now() - last < STARTUP_CHECK_MIN_INTERVAL_MS) return;
    try {
      await checkUpdateNow();
    } catch {
      /* 静默失败：没网 / 限流不该在界面上刷错误 */
    }
  }

  /** 点击右下角提示：拉系统浏览器到 Release 页面（不在 WebView 里跳转） */
  async function openUpdatePage(): Promise<void> {
    const url = updateNotice.value?.releaseUrl;
    const version = updateNotice.value?.version;
    if (!url) return;
    try {
      await openExternalUrl(url);
      // 用户已经去看 Release：本会话不再重复提示该版本（设置页安装入口不受影响）
      if (version) dismissedVersion.value = version;
      updateNotice.value = null;
    } catch (e) {
      deps.showToast(translateBackendMessage(deps.normalizeError(e)), "error");
    }
  }

  /** 手动关闭提示（用户不想现在更新，或「稍后安装」） */
  function dismissUpdateNotice(): void {
    // 只关闭通知展示：真实更新状态与设置页入口都保留。
    // R223：待安装状态下通知可能由清单/状态层给出，`updateNotice` 未必有值，
    // 因此关闭时用统一结论的版本兜底，确保同版本不会再弹回。
    const version = updateNotice.value?.version ?? updateState.value.version;
    if (version) dismissedVersion.value = version;
    // R226：下载完成提示也有独立的关闭标记：只影响面板，不动安装包与设置页入口
    if (hasPendingPackage.value) pendingNoticeDismissed.value = true;
    noticeFromManifest = false;
    updateNotice.value = null;
  }

  /**
   * 设置页消费用：本次检查到的版本是否等于 Updater 清单确认的可安装版本。
   * 供 AboutTab 决定是否显示「应用内更新」按钮（避免 GitHub API 与清单两条数据源串版本）。
   */
  function matchesInstallable(version: string | null | undefined): boolean {
    return sameReleaseVersion(version, installableVersion.value);
  }

  return {
    api: {
      updateNotice,
      installStatus,
      canAutoUpdate,
      ensureInstallStatus,
      // R190 / R207：应用内更新（安装版）
      updateSnapshot,
      appUpdateView,
      inAppAvailable,
      canStartAppUpdate,
      canInstallPending,
      installableVersion,
      noticeMatchesInstallable,
      // R209：是否处于「本地清单版本权威」的测试构建（正式构建恒为 false）
      manifestAuthority,
      // R212：统一状态层（通知面板与设置页共用同一结论）
      updateState,
      updateConclusion,
      // R226：已下载安装包与检查结论相互独立
      hasPendingPackage,
      pendingNotice,
      updateNoticeView,
      updatePanelVisible,
      githubInfo,
      checkUpdateNow,
      matchesInstallable,
      refreshInstallable,
      startAutoUpdate,
      installPendingUpdate,
      revealPendingPackage,
      cancelAutoUpdate,
      updatingEntryId,
      handleUpdateMod,
      runStartupUpdateCheck,
      openUpdatePage,
      dismissUpdateNotice,
    },
    /** 后挂载的消费方用真实依赖覆盖兜底依赖（例如设置页先于本地页创建单例） */
    setDeps(next: LocalUpdateDeps): void {
      deps = next;
    },
  };
}

export type UpdateController = ReturnType<typeof createUpdateController>;
export type LocalUpdate = UpdateController["api"];

/** 模块级单例：整个应用只有一份更新状态、一份事件订阅、一次清单探测 */
let sharedController: UpdateController | null = null;

/** 只读消费方的兜底依赖：不弹 toast、不触发 rescan（真实依赖由本地页覆盖） */
const FALLBACK_DEPS: LocalUpdateDeps = {
  blocksRescan: computed(() => false),
  rescan: async () => undefined,
  normalizeError: (e) => String(e),
  showToast: () => undefined,
  translate: (key) => key,
};

function wrapTranslate(t: (key: string, named?: Record<string, unknown>) => unknown): Translate {
  return (key, named) => String(named ? t(key, named) : t(key));
}

/**
 * 本地页入口：注入真实依赖（toast / rescan / 排序闸门），返回共享控制器。
 * 重复调用只更新依赖，不会新建实例。
 */
export function useLocalUpdate(deps: Omit<LocalUpdateDeps, "translate">): LocalUpdate {
  const { t } = useI18n();
  const withTranslate: LocalUpdateDeps = {
    ...deps,
    translate: wrapTranslate(t as (key: string, named?: Record<string, unknown>) => unknown),
  };
  if (!sharedController) {
    sharedController = createUpdateController(withTranslate);
  } else {
    sharedController.setDeps(withTranslate);
  }
  return sharedController.api;
}

/**
 * 设置页等只读消费方入口：复用同一个控制器。
 *
 * 只读消费方不注入 toast / rescan（避免在设置页里制造与本地页不同的副作用），
 * 一旦本地页挂载过，其真实依赖会成为共享依赖。
 */
export function useAppUpdate(): LocalUpdate {
  if (sharedController) return sharedController.api;
  const { t } = useI18n();
  sharedController = createUpdateController({
    ...FALLBACK_DEPS,
    translate: wrapTranslate(t as (key: string, named?: Record<string, unknown>) => unknown),
  });
  return sharedController.api;
}
