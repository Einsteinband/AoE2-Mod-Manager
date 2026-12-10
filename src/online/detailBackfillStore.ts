/**
 * 详情缓存后台补齐的**全局状态单例**（底部状态栏第二个独立状态块）。
 *
 * 与索引同步（`indexStatusStore.ts`）相互独立：
 * - 详情补齐是 Rust 后台线程自循环任务，不能挂在在线页 / 详情面板组件上——
 *   用户关闭官网浏览窗口、详情面板或切换页面，底栏仍要能看到真实进度；
 * - 状态只做展示层推导：任务启停、计数、候选数全部以 Rust `IndexStatus.detail` 为准，
 *   前端不发起第二条补齐链路，也不做取消 / 重试入口。
 *
 * 进度口径（与后端一致）：
 * - `batchDone / batchGoal` 的分母是**当前批次**上限（每批 120 条），不是全部待补齐候选；
 * - 后端不提供全局完成百分比，本模块不按批次推算总进度。
 *
 * 事件复用现有 `online://index-progress`（载荷是完整 `IndexStatus`），
 * 另挂一条 4s 轻量轮询兜底：任务在前端订阅建立之前就可能已开跑，先读一次快照再订阅，避免漏报。
 */
import { reactive } from "vue";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { indexStatus as fetchIndexStatus, onIndexProgress } from "./service";
import type { DetailBackfillStatus, IndexStatus } from "./types";

/** 状态轮询间隔（事件推送为主，轮询只在事件丢失时兜底） */
const POLL_MS = 4000;

export interface DetailBarState {
  status: DetailBackfillStatus | null;
}

export const detailBar = reactive<DetailBarState>({
  status: null,
});

export type DetailBarKind = "hidden" | "running" | "waiting" | "failed";

export interface DetailBarView {
  kind: DetailBarKind;
  /** 当前批次已处理条数（running 时有效；waiting 保留上一批计数供悬停参考） */
  batchDone: number;
  /** 当前批次上限 */
  batchGoal: number;
}

function count(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) ? Math.max(0, Math.round(value)) : 0;
}

/**
 * 纯推导：把后端详情补齐状态压成底栏要展示的一种形态。
 * 脱离 Tauri / Vue 可直接单测。
 *
 * - `idle` / `completed`：无在跑任务，整块隐藏，不常驻“已补齐”字样；
 * - `running`：展示当前批次 `done / goal`；
 * - `waiting`：批次间休整，明确显示等待下一批，不报完成；
 * - `paused`：暂停不代表故障，整块隐藏（后端真实状态仍保留在 `detailBar.status`，
 *   恢复到 `running` 后会重新显示）；
 * - `failed`：停止态，保留红色错误提示。
 */
export function deriveDetailBar(state: DetailBarState): DetailBarView {
  const hidden: DetailBarView = { kind: "hidden", batchDone: 0, batchGoal: 0 };
  const st = state.status;
  if (!st) return hidden;
  switch (st.phase) {
    case "running":
      return { kind: "running", batchDone: count(st.batchDone), batchGoal: count(st.batchGoal) };
    case "waiting":
      return { kind: "waiting", batchDone: count(st.batchDone), batchGoal: count(st.batchGoal) };
    case "paused":
      return hidden;
    case "failed":
      return { kind: "failed", batchDone: 0, batchGoal: 0 };
    case "completed":
    case "idle":
    default:
      return hidden;
  }
}

/** 把一份最新 `IndexStatus` 喂进全局状态（事件推送与轮询都走这里）。 */
export function applyDetailStatus(next: IndexStatus | null): void {
  if (!next) {
    detailBar.status = null;
    return;
  }
  // 自动索引 / 详情补齐共用同一个开关：关闭时整块静默，不残留旧状态
  if (!next.indexingEnabled) {
    detailBar.status = null;
    return;
  }
  detailBar.status = next.detail ?? null;
}

let started = false;
let unlisten: UnlistenFn | null = null;
let pollTimer: number | null = null;

function stopPoll(): void {
  if (pollTimer !== null) {
    window.clearInterval(pollTimer);
    pollTimer = null;
  }
}

function schedulePoll(): void {
  if (pollTimer !== null) return;
  pollTimer = window.setInterval(() => {
    void refreshDetailStatus();
  }, POLL_MS);
}

/** 读一次详情补齐状态（命令纯内存读，开销可忽略）。 */
export async function refreshDetailStatus(): Promise<void> {
  try {
    const st = await fetchIndexStatus();
    applyDetailStatus(st);
  } catch {
    // 读不到状态（未登录 / 后端未就绪 / 纯浏览器预览）→ 保持现状，不弹任何东西
  }
}

/**
 * 启动全局详情补齐观察（App 顶层只调用一次）：
 * 1. 先读一次当前状态，补齐订阅建立前就已开跑的任务；
 * 2. 订阅 `online://index-progress`，每批进度实时进底栏；
 * 3. 挂 4s 轻量轮询兜底，事件漏帧时也能把开始 / 结束收敛回正确状态。
 */
export async function startDetailBackfillWatch(): Promise<void> {
  if (started) return;
  started = true;
  await refreshDetailStatus();
  try {
    unlisten = await onIndexProgress((status) => applyDetailStatus(status));
  } catch {
    unlisten = null;
  }
  schedulePoll();
}

/** 仅供单测 / 卸载时清理（生产环境不调用，观察器与 App 同生命周期）。 */
export function stopDetailBackfillWatch(): void {
  started = false;
  stopPoll();
  if (unlisten) {
    unlisten();
    unlisten = null;
  }
}
