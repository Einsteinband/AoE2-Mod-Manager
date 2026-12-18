/**
 * 待处理任务（待安装 / 待完成登记）的模块级共享状态。
 *
 * 为什么需要单例：右下角下载管理器与在线页右侧详情面板都要展示、都要能触发操作，
 * 两处各自持有一份列表会出现「一边装完了，另一边还显示待安装」。
 * 因此列表、忙碌标记、版本号都放在模块级，任一侧操作成功后统一广播刷新。
 *
 * 严格约定：
 * - 这里**只响应用户点击**，不做轮询、不在任何生命周期里自动安装或自动登记；
 * - 命令失败一律抛出，由调用方展示后端错误码翻译后的文案并保留任务。
 */
import { ref } from "vue";
import { translateBackendMessage } from "../format";
import { rawMessageOf } from "./errors";
import { completePendingRegistration, installStagedMod, listPendingRegistrations } from "./service";
import type { InstallOutcome, PendingRegistration } from "./types";

/** 全部待处理任务（只读快照，由后端 JSON 决定顺序） */
export const pendingEntries = ref<PendingRegistration[]>([]);
/** 每次成功操作后自增：本机索引等派生状态据此刷新 */
export const pendingRevision = ref(0);
/** key → 正在执行的动作，用于禁用同一任务的重复点击 */
export const pendingBusy = ref<Record<string, "install" | "complete">>({});
/**
 * key → 本会话内该任务最近一次失败原因（**后端原始错误串**，渲染时再翻译）。
 *
 * 必须按 key 存：失败原因只属于那一条任务，不能变成全局状态——
 * 否则「游戏正在运行」这类错误会在切换模组后继续显示在别的详情里。
 * 存原始串而不是成品译文：切换界面语言后提示要跟着变。
 */
export const pendingErrors = ref<Record<string, string>>({});

/** 读取最新列表；失败时清空但保留错误（不影响主界面） */
export async function refreshPending(): Promise<void> {
  try {
    pendingEntries.value = await listPendingRegistrations();
  } catch {
    pendingEntries.value = [];
  }
}

export function isPendingBusy(key: string): boolean {
  return pendingBusy.value[key] !== undefined;
}

function setBusy(key: string, action: "install" | "complete" | null): void {
  const next = { ...pendingBusy.value };
  if (action) next[key] = action;
  else delete next[key];
  pendingBusy.value = next;
}

/** 该模组是否有一条「已暂存、等待手动安装」的任务 */
export function stagedOf(modId: number): PendingRegistration | null {
  return (
    pendingEntries.value.find(
      (item) => item.phase === "staged_install" && item.workshopId === modId,
    ) ?? null
  );
}

/** 该模组是否有一条「文件已在正式目录、等待完成登记」的任务 */
export function statusPendingOf(modId: number): PendingRegistration | null {
  return (
    pendingEntries.value.find(
      (item) => item.phase === "status_pending" && item.workshopId === modId,
    ) ?? null
  );
}

/** 面向用户的错误文案：后端错误码协议串 → 当前语言 */
export function pendingErrorMessage(e: unknown): string {
  return translateBackendMessage(rawMessageOf(e));
}

/** 该任务最近一次失败原因（已翻译）；只在用户真的执行过并失败后才有值 */
export function pendingErrorOf(key: string | null | undefined): string | null {
  if (!key) return null;
  const raw = pendingErrors.value[key];
  return raw ? translateBackendMessage(raw) : null;
}

function setError(key: string, message: string | null): void {
  const next = { ...pendingErrors.value };
  if (message) next[key] = message;
  else delete next[key];
  pendingErrors.value = next;
}

/**
 * 用户点击「安装」：执行第二阶段正式安装。
 * 成功返回安装结果；失败抛出，任务保留。
 */
export async function runStagedInstall(key: string): Promise<InstallOutcome> {
  if (isPendingBusy(key)) throw new Error("pending action already running");
  setBusy(key, "install");
  setError(key, null);
  try {
    const outcome = await installStagedMod(key);
    await refreshPending();
    pendingRevision.value += 1;
    return outcome;
  } catch (e) {
    setError(key, rawMessageOf(e));
    throw e;
  } finally {
    setBusy(key, null);
  }
}

/** 用户点击「完成登记」：只处理这一条遗留任务。 */
export async function runCompleteRegistration(key: string): Promise<void> {
  if (isPendingBusy(key)) throw new Error("pending action already running");
  setBusy(key, "complete");
  setError(key, null);
  try {
    await completePendingRegistration(key);
    await refreshPending();
    pendingRevision.value += 1;
  } catch (e) {
    setError(key, rawMessageOf(e));
    throw e;
  } finally {
    setBusy(key, null);
  }
}
