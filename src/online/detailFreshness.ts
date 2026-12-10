/**
 * 详情快照新鲜度选择（纯函数，零副作用 / 零网络）。
 *
 * 背景：同一个 Mod 的详情可能来自三个本地入口——索引内嵌详情（后台静默补齐写入）、
 * 详情离线缓存、网络回包。旧实现「索引命中即直接返回」，索引里的旧快照会压过更新的
 * 详情缓存。本模块用同一套可测试的规则，在多个候选详情里选出较新且完整的一份。
 *
 * 比较口径（按优先级）：
 * 1. 内容新鲜度：详情自带的 `lastUpdate`（官方更新时间）；
 * 2. 版本号：`modVersion`，按数字段语义化比较；
 * 3. 兜底时间：缓存保存时间 `savedAtMs`（仅当前两份都缺内容日期时使用，
 *    不允许仅凭文件落盘时间就认定内容更新）；
 * 4. 内容完整性：新候选明显更残缺时，不允许覆盖旧的完整详情。
 *
 * 无法可靠判断新旧（日期 / 版本 / 时间都打平或缺失）时，保守保留先出现的候选，不猜测。
 */
import { parseOnlineDate } from "../favorites/model";

/** 候选详情来源 */
export type DetailSource = "index" | "cache" | "network";

export interface DetailCandidate {
  source: DetailSource;
  value: Record<string, unknown>;
  /** 详情缓存保存时间（仅 cache 来源可提供；索引内嵌详情不暴露该字段） */
  savedAtMs?: number;
}

const TITLE_KEYS = ["modName", "title", "name"] as const;
const DESCRIPTION_KEYS = ["description", "modDescription"] as const;
const COVER_KEYS = [
  "imageThumbnail",
  "thumbnail",
  "thumbnailUrl",
  "image",
  "modIcon",
  "imageUrl",
  "url",
] as const;

function pickString(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value.trim() : null;
}

function hasAnyKey(
  raw: Record<string, unknown>,
  keys: readonly string[],
): boolean {
  return keys.some((key) => pickString(raw[key]) !== null);
}

/**
 * 详情是否为可比较的有效记录：空对象 / 数组 / null 视为无效。
 * 完整性（标题 / 描述 / 封面 / 图集是否齐全）不在这里否决，交给比较时的完整性兜底；
 * 一条只带日期的缓存详情仍是有效记录，不能被直接丢掉。
 */
export function isValidDetail(value: unknown): boolean {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const raw = value as Record<string, unknown>;
  return Object.keys(raw).length > 0;
}

/** 详情自带的官方更新时间（ms epoch）；解析不出来返回 null，不靠文件时间猜 */
function detailLastUpdateMs(value: Record<string, unknown>): number | null {
  for (const key of ["lastUpdate", "updated", "lastModified"]) {
    const ms = parseOnlineDate(value[key]);
    if (ms !== null) return ms;
  }
  return null;
}

/** `modVersion` 数字段数组；非版本号返回空数组 */
function versionSegments(value: Record<string, unknown>): number[] {
  const text = pickString(value.modVersion ?? value.version);
  if (!text) return [];
  const cleaned = text.replace(/^v/i, "");
  return cleaned
    .split(/[.\-_]/)
    .map((seg) => Number.parseInt(seg, 10))
    .filter((seg) => Number.isFinite(seg));
}

function compareVersion(a: number[], b: number[]): number {
  const len = Math.max(a.length, b.length);
  for (let i = 0; i < len; i += 1) {
    const av = a[i] ?? 0;
    const bv = b[i] ?? 0;
    if (av !== bv) return av < bv ? -1 : 1;
  }
  return 0;
}

/** 内容完整性打分：出现过的关键信息字段数量（0 ~ 6），只用于“残缺不覆盖完整”的兜底 */
export function detailCompleteness(value: Record<string, unknown>): number {
  let score = 0;
  if (hasAnyKey(value, TITLE_KEYS)) score += 1;
  if (hasAnyKey(value, DESCRIPTION_KEYS)) score += 1;
  if (hasAnyKey(value, COVER_KEYS)) score += 1;
  if (Array.isArray(value.imageUrls) && value.imageUrls.length > 0) score += 1;
  if (detailLastUpdateMs(value) !== null) score += 1;
  if (versionSegments(value).length > 0) score += 1;
  return score;
}

/**
 * 比较两份候选详情的新旧。
 * 返回 `> 0` 表示 b 更新；`< 0` 表示 a 更新；`0` 表示无法可靠区分。
 */
export function compareFreshness(a: DetailCandidate, b: DetailCandidate): number {
  const aTime = detailLastUpdateMs(a.value);
  const bTime = detailLastUpdateMs(b.value);

  if (aTime !== null && bTime !== null) {
    if (aTime !== bTime) return aTime < bTime ? 1 : -1;
    const byVersion = compareVersion(versionSegments(a.value), versionSegments(b.value));
    if (byVersion !== 0) return -byVersion;
  } else if (aTime === null && bTime !== null) {
    // b 有内容日期、a 没有：只有当 a 并不比 b 更完整时才让 b 胜出；
    // 否则日期缺失不构成降级理由，保留更完整的 a。
    if (detailCompleteness(a.value) > detailCompleteness(b.value)) return -1;
    return 1;
  } else if (aTime !== null) {
    if (detailCompleteness(b.value) > detailCompleteness(a.value)) return 1;
    return -1;
  }

  // 两份都缺内容日期：先比版本，再比缓存落盘时间；都打平则无法区分。
  const byVersion = compareVersion(versionSegments(a.value), versionSegments(b.value));
  if (byVersion !== 0) return -byVersion;
  const aSaved = a.savedAtMs ?? null;
  const bSaved = b.savedAtMs ?? null;
  if (aSaved !== null && bSaved !== null && aSaved !== bSaved) {
    return aSaved < bSaved ? 1 : -1;
  }
  return 0;
}

/**
 * 从候选里选出较新且完整的详情。
 * - 无效候选（空对象 / 缺最小内容）直接剔除；
 * - 只有一份有效候选时直接采用；
 * - 比较后若胜出方完整性明显更低（低于落败方且落败方已具备 3 项以上），
 *   保留更完整的旧详情，不用残缺新快照覆盖；
 * - 无法判断新旧时保留先出现的候选。
 */
export function chooseFreshDetail(
  candidates: DetailCandidate[],
): DetailCandidate | null {
  const valid = candidates.filter((candidate) => isValidDetail(candidate.value));
  if (valid.length === 0) return null;

  let best = valid[0];
  for (const next of valid.slice(1)) {
    const cmp = compareFreshness(best, next);
    if (cmp > 0) {
      // next 判定更新；完整性兜底：旧的更完整且已具备基本信息时，不被残缺新快照替换
      if (
        detailCompleteness(best.value) >= 3 &&
        detailCompleteness(next.value) < detailCompleteness(best.value)
      ) {
        continue;
      }
      best = next;
    }
    // cmp <= 0：保留 best（含无法区分的打平情况）
  }
  return best;
}
