/**
 * 详情面板宽度偏好（用户拖动列表与详情之间的分隔线后产生）。
 *
 * 与项目其它 UI 装饰开关保持一致：只走 localStorage，不改 Rust settings.json 协议；
 * 未保存过宽度的用户保持 `null`，仍由 style.css 的响应式 `--layout-detail-width` 决定，
 * 这样旧用户升级后窄窗口下的断点行为完全不变。
 *
 * 夹取 / 收敛 / 读写规则与左侧筛选栏共用 `panelWidth.ts` 的纯函数，
 * 但常量、存储键与状态彼此独立（左右两侧互不覆盖）。
 */
import { ref } from "vue";
import {
  PANEL_WIDTH_STEP,
  clampPanelWidth,
  fitPanelWidth,
  persistPanelWidth,
  readStoredPanelWidth,
} from "./panelWidth";

/** 详情面板宽度偏好存储键 */
export const DETAIL_PANEL_WIDTH_KEY = "aoe2mm.detailPanelWidth";
/** 允许的最小宽度：与 style.css 的 --layout-detail-min-width 一致，避免面板被拖得过窄 */
export const DETAIL_PANEL_MIN_WIDTH = 260;
/** 允许的最大宽度：防止详情面板吞掉整个窗口 */
export const DETAIL_PANEL_MAX_WIDTH = 640;
/** 与 style.css :root 的 --layout-detail-width 一致的默认宽度（未拖动过时的展示值） */
export const DETAIL_PANEL_DEFAULT_WIDTH = 372;
/** 拖动 / 键盘调整的单步像素 */
export const DETAIL_PANEL_STEP = PANEL_WIDTH_STEP;

/** 把任意输入夹进 [最小, 最大]；非数字（坏值 / 历史脏数据）一律回落到最小宽度 */
export function clampDetailPanelWidth(value: unknown): number {
  return clampPanelWidth(value, DETAIL_PANEL_MIN_WIDTH, DETAIL_PANEL_MAX_WIDTH);
}

/**
 * 按当前窗口实际可用宽度约束宽度。
 *
 * `available` = 三栏容器宽 − 侧栏实宽 − 内容列最小宽（即详情栏最多能拿到的像素）。
 * 窗口变窄导致可用宽度不足时，详情栏优先让位给中间列表，绝不溢出 / 挤成负宽度。
 */
export function fitDetailPanelWidth(preferred: unknown, available: number): number {
  return fitPanelWidth(preferred, available, DETAIL_PANEL_MIN_WIDTH, DETAIL_PANEL_MAX_WIDTH);
}

/** 读取已保存的宽度；没有任何记录时返回 null（交给 style.css 断点） */
export function readStoredDetailPanelWidth(): number | null {
  return readStoredPanelWidth(DETAIL_PANEL_WIDTH_KEY, DETAIL_PANEL_MIN_WIDTH, DETAIL_PANEL_MAX_WIDTH);
}

/** 落盘：只保存用户自己的选择，被窗口挤窄后的临时值不覆盖偏好 */
export function persistDetailPanelWidth(width: number): void {
  persistPanelWidth(DETAIL_PANEL_WIDTH_KEY, width, DETAIL_PANEL_MIN_WIDTH, DETAIL_PANEL_MAX_WIDTH);
}

/** 全应用共享的宽度偏好（本地 / 在线 / 收藏三个页面共用同一份，切换页面不跳变） */
export const detailPanelWidth = ref<number | null>(readStoredDetailPanelWidth());

/** 写入偏好（拖动、键盘调整、外部调用统一入口） */
export function setDetailPanelWidth(width: number | null): void {
  detailPanelWidth.value = width === null ? null : clampDetailPanelWidth(width);
}
