/**
 * 侧栏宽度通用规则（左侧筛选栏 / 右侧详情面板共用）。
 *
 * 这里只放与具体侧栏无关的纯函数：夹取、按可用宽度收敛、localStorage 读写。
 * 每个侧栏各自持有独立的常量、独立存储键与独立状态（见 detailPanelWidth.ts / sidebarWidth.ts），
 * 绝不把左右两个侧栏合并成同一个值。
 */
/** 键盘 / 辅助调整的单步像素（两个侧栏保持一致） */
export const PANEL_WIDTH_STEP = 16;

/** 把任意输入夹进 [最小, 最大]；非数字（坏值 / 历史脏数据）回落到最小宽度 */
export function clampPanelWidth(value: unknown, min: number, max: number): number {
  const raw = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(raw)) return min;
  return Math.round(Math.min(max, Math.max(min, raw)));
}

/**
 * 按当前布局实际可用宽度收敛宽度。
 *
 * `available` = 该侧栏在保留其它必要区域（内容列最小宽 + 另一侧栏）之后最多能拿到的像素。
 * 可用宽度不足下限时直接返回上限，优先保证主内容区不被挤压 / 不溢出。
 */
export function fitPanelWidth(preferred: unknown, available: number, min: number, max: number): number {
  const wanted = clampPanelWidth(preferred, min, max);
  if (!Number.isFinite(available)) return wanted;
  const upper = Math.floor(available);
  if (upper <= 0) return 0;
  if (upper <= min) return upper;
  return Math.min(wanted, upper);
}

/** 读取已保存的宽度；没有任何记录时返回 null（交给 style.css 的响应式断点） */
export function readStoredPanelWidth(key: string, min: number, max: number): number | null {
  try {
    const raw = window.localStorage.getItem(key);
    if (raw === null) return null;
    const value = Number(raw);
    return Number.isFinite(value) ? clampPanelWidth(value, min, max) : null;
  } catch {
    return null;
  }
}

/** 落盘：只保存用户自己的选择（夹取边界后的值） */
export function persistPanelWidth(key: string, width: number, min: number, max: number): void {
  try {
    window.localStorage.setItem(key, String(clampPanelWidth(width, min, max)));
  } catch {
    /* 忽略：隐私模式 / 存储被禁用时不影响本次会话 */
  }
}
