/**
 * 「安装新版本后是否弹更新日志」的判定（R205）
 *
 * 安装版的应用内更新走的是「下载 → 验签 → 安装器退出本进程 → 重启」，重启后
 * 唯一的可靠信号就是**当前运行版本变了**：
 * - 普通启动：版本与上次已读版本相同 → 不弹；
 * - 检查更新 / 下载但未安装：进程没重启，版本没变 → 不弹；
 * - 安装完成并重新启动：版本变成新装的版本 → 弹一次；关掉后写入标记，下次启动不再弹。
 *
 * 标记沿用本项目既有的 localStorage 键 `aoe2.lastSeenVersion`（settings.json 不新增字段），
 * 读写都包在 try / catch 里：隐私模式或存储被禁用时最多重复弹一次，不影响主流程。
 *
 * 这里只做纯判定与存储访问，不依赖 Vue / Tauri，便于单测。
 */

export const RELEASE_HISTORY_SEEN_KEY = "aoe2.lastSeenVersion";

/** 版本号归一化：忽略 `v` 前缀、大小写与首尾空白 */
export function normalizeSeenVersion(value: string | null | undefined): string {
  return String(value ?? "")
    .trim()
    .replace(/^v/i, "")
    .trim()
    .toLowerCase();
}

/** 上次已经展示过更新日志的版本；读不到当作「从没展示过」 */
export function readReleaseHistorySeen(): string {
  try {
    return window.localStorage.getItem(RELEASE_HISTORY_SEEN_KEY) ?? "";
  } catch {
    return "";
  }
}

/** 记录已展示版本；只有关闭弹窗时才调用 */
export function markReleaseHistorySeen(version: string): void {
  try {
    window.localStorage.setItem(RELEASE_HISTORY_SEEN_KEY, version);
  } catch {
    // 存储不可用：下次启动会再弹一次，不影响功能
  }
}

/**
 * 是否需要弹出更新日志。
 * 当前版本读不到（空）时一律不弹，也绝不写标记 —— 由调用方在下次启动重试。
 */
export function shouldShowReleaseHistory(
  seenVersion: string | null | undefined,
  currentVersion: string | null | undefined,
): boolean {
  const current = normalizeSeenVersion(currentVersion);
  if (!current) return false;
  return normalizeSeenVersion(seenVersion) !== current;
}
