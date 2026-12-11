/**
 * 更新日志语言偏好（R205）
 *
 * 「安装后自动弹出的完整更新日志」与「设置 → 关于 → 更新历史」共用同一份选择：
 * 一次切换，两处同步；下次打开都从上次的选择开始。
 *
 * 刻意不写进 settings.json：
 * - 这是更新日志这一块内容的阅读偏好，与应用界面语言相互独立（界面可以是英文，
 *   更新日志仍看中文）；
 * - 复用本项目已有的 localStorage 方案（同 `aoe2.lastSeenVersion`），不新增设置字段、
 *   不改 Rust 侧结构、不需要设置文件迁移。
 *
 * 模块级 ref 即唯一真源：任何组件读到的都是同一个值。
 */
import { ref } from "vue";
import type { ReleaseLang } from "./updateNotes";

export const RELEASE_HISTORY_LANG_KEY = "aoe2.releaseHistoryLang";

/** 用户上次的选择；null = 从没选过（跟随界面语言） */
export const releaseHistoryLang = ref<ReleaseLang | null>(readStoredLang());

function readStoredLang(): ReleaseLang | null {
  try {
    const raw = window.localStorage.getItem(RELEASE_HISTORY_LANG_KEY);
    return raw === "zh" || raw === "en" ? raw : null;
  } catch {
    return null;
  }
}

/** 语言按钮 → 存储值；非 zh / en 一律不写，避免脏值锁死默认行为 */
export function setReleaseHistoryLang(lang: ReleaseLang): void {
  releaseHistoryLang.value = lang;
  try {
    window.localStorage.setItem(RELEASE_HISTORY_LANG_KEY, lang);
  } catch {
    // 隐私模式 / 存储被禁用：本次会话内仍然生效，下次回到跟随界面语言
  }
}

/**
 * 当前应显示的语言：用户选过就用用户的，否则按界面语言初始化为 zh / en。
 * `uiLocale` 用原始 locale 字符串即可（zh-CN 也算 zh）。
 */
export function resolveReleaseHistoryLang(uiLocale: string | null | undefined): ReleaseLang {
  if (releaseHistoryLang.value) return releaseHistoryLang.value;
  return String(uiLocale ?? "").toLowerCase().startsWith("zh") ? "zh" : "en";
}
