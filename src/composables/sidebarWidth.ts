/**
 * 左侧筛选栏宽度偏好（用户拖动筛选栏与主内容之间的分隔线后产生）。
 *
 * 与详情面板完全对称，但**状态、存储键、上下限都独立**：
 * 调整左侧栏绝不会改写详情面板宽度，反之亦然。
 * 未保存过宽度的用户保持 `null`，继续按 style.css 的 0 / 1180 / 1024 / compact 断点收窄。
 */
import { ref } from "vue";
import {
  PANEL_WIDTH_STEP,
  clampPanelWidth,
  fitPanelWidth,
  persistPanelWidth,
  readStoredPanelWidth,
} from "./panelWidth";

/** 左侧筛选栏宽度偏好存储键（与 aoe2mm.detailPanelWidth 相互独立） */
export const SIDEBAR_WIDTH_KEY = "aoe2mm.sidebarWidth";
/** 允许的最小宽度：与 style.css 的 --layout-sidebar-min-width 一致 */
export const SIDEBAR_MIN_WIDTH = 150;
/** 允许的最大宽度：再宽就要侵占主内容区与右侧详情面板 */
export const SIDEBAR_MAX_WIDTH = 320;
/** 与 style.css :root 的 --layout-sidebar-width 一致的默认宽度（未拖动过时的展示值） */
export const SIDEBAR_DEFAULT_WIDTH = 216;
/** 键盘调整的单步像素（与详情面板分隔线一致） */
export const SIDEBAR_STEP = PANEL_WIDTH_STEP;

/** 夹进 [最小, 最大]；历史脏值回落到最小宽度 */
export function clampSidebarWidth(value: unknown): number {
  return clampPanelWidth(value, SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
}

/**
 * 按当前布局可用宽度收敛：`available` 已扣除主内容列最小宽与右侧详情面板宽度。
 * 窗口过窄时优先保证主内容区，筛选栏允许被压到下限以下也不溢出。
 */
export function fitSidebarWidth(preferred: unknown, available: number): number {
  return fitPanelWidth(preferred, available, SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
}

/** 读取已保存的宽度；没有记录时返回 null（交给 style.css 断点） */
export function readStoredSidebarWidth(): number | null {
  return readStoredPanelWidth(SIDEBAR_WIDTH_KEY, SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
}

/** 落盘：只保存用户自己的选择 */
export function persistSidebarWidth(width: number): void {
  persistPanelWidth(SIDEBAR_WIDTH_KEY, width, SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
}

/** 全应用共享的左侧栏宽度偏好（三个工作区共用同一份） */
export const sidebarWidth = ref<number | null>(readStoredSidebarWidth());

/** 写入偏好（拖动、键盘调整、外部调用统一入口） */
export function setSidebarWidth(width: number | null): void {
  sidebarWidth.value = width === null ? null : clampSidebarWidth(width);
}
