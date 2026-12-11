/**
 * 内置更新历史（设置 → 关于 → 更新历史）
 *
 * 数据源是仓库根目录的 `RELEASE_NOTES.md`：构建时由 Vite 以 `?raw` 方式把整份文件
 * 打进前端产物，运行期只做纯字符串解析，不发送任何网络请求。因此断网、GitHub
 * 不可达、API 限流都不会再让「更新历史」空掉或报错。
 *
 * 文件格式（由 scripts/changelog/build-archive.mjs 生成，手工新增版本也必须照此写）：
 *
 *   # v0.5.2 — 2026-11-14
 *
 *   <正文 Markdown>
 *
 *   ---
 *
 *   # v0.2.0 — 2026-10-29 — v0.2.0 - Drag & Drop Sorting & Update Checker
 *
 * 头部三段：`tag`、发布日期（`YYYY-MM-DD`，发布者本地日历日，直接展示不再做时区换算）、
 * 可选的 Release 标题（只有和 tag 不同时才写）。正文与正文之间的 `---` 是分隔线，不进正文。
 *
 * 将来发版：在文件顶部追加一节（含日期），然后照常打包。发布到 GitHub 时仍用
 * `--notes-file`，正文会在创建后用 `gh release edit` 收窄为当前版本（见 DECISIONS D067）。
 */
import releaseNotesRaw from "../RELEASE_NOTES.md?raw";
import { parseReleaseNotes, pickReleaseSection, type ReleaseLang } from "./updateNotes";

export interface ReleaseHistoryEntry {
  /** 原始 tag，如 v0.5.2 */
  tagName: string;
  /** 去掉 v 前缀的版本号，如 0.5.2 */
  version: string;
  /** Release 标题（没有单独标题时等于 tagName） */
  name: string;
  /** 发布日期 `YYYY-MM-DD`；格式不合规时为空串 */
  publishedAt: string;
  /** 更新说明 Markdown 原文（可能为空） */
  body: string;
}

/** 版本头部：`# v0.5.2 — 2026-11-14 [— 标题]`（破折号必须是 U+2014，两侧各一个空格） */
const ENTRY_HEAD = /^#\s+v(\d+(?:\.\d+)*)\s+—\s+(\d{4}-\d{2}-\d{2})(?:\s+—\s+(.+?))?\s*$/;

/** 只保留真正的内容行：结尾的分隔线与空行都不属于正文 */
function trimBody(lines: string[]): string {
  const copy = [...lines];
  while (copy.length && !copy[copy.length - 1].trim()) copy.pop();
  if (copy.length && copy[copy.length - 1].trim() === "---") copy.pop();
  while (copy.length && !copy[copy.length - 1].trim()) copy.pop();
  while (copy.length && !copy[0].trim()) copy.shift();
  return copy.join("\n");
}

/**
 * 解析整份更新记录。没有条目时返回空数组（「关于」页据此显示空状态）。
 * 同一日期内保持文件顺序（文件本身就是从新到旧手写的）。
 */
export function parseReleaseHistory(raw: string): ReleaseHistoryEntry[] {
  const lines = String(raw ?? "").replace(/\r\n?/g, "\n").split("\n");
  const entries: ReleaseHistoryEntry[] = [];
  let current: ReleaseHistoryEntry | null = null;
  let bodyLines: string[] = [];

  const flush = () => {
    if (!current) return;
    entries.push({ ...current, body: trimBody(bodyLines) });
    bodyLines = [];
  };

  for (const line of lines) {
    const head = line.match(ENTRY_HEAD);
    if (head) {
      flush();
      const tagName = `v${head[1]}`;
      current = {
        tagName,
        version: head[1],
        name: head[3]?.trim() || tagName,
        publishedAt: head[2],
        body: "",
      };
      continue;
    }
    if (current) bodyLines.push(line);
  }
  flush();

  // 文件按从新到旧维护；这里再按日期兜底排序，写错顺序也不会让历史倒着显示
  return entries.sort((a, b) => b.publishedAt.localeCompare(a.publishedAt));
}

/** 随软件构建、安装的更新历史；「关于」页直接读它，不触网 */
export const releaseHistory: ReleaseHistoryEntry[] = parseReleaseHistory(releaseNotesRaw);

/**
 * R205：单个版本的正文按语言拆开。
 *
 * 复用 `updateNotes.ts` 的 `parseReleaseNotes`（按 `##` 切节 + 脚本占比判定），
 * 因此 `## v0.6.3 - What's New` / `## v0.6.3 - 更新内容` 这类二级标题只作为语言分隔，
 * 不会被当成历史版本；旧的自由标题（`## v0.3.4 — UI & UX Revolution` 等）同样按正文
 * 脚本占比归类，不需要针对某个版本写特例。
 */
const localizedBodyCache = new Map<string, ReturnType<typeof parseReleaseNotes>>();

function localizedBody(entry: ReleaseHistoryEntry) {
  const key = entry.body;
  const cached = localizedBodyCache.get(key);
  if (cached) return cached;
  const parsed = parseReleaseNotes(key);
  localizedBodyCache.set(key, parsed);
  return parsed;
}

export interface ReleaseHistoryBody {
  /** 该版本在所选语言下的 Markdown；该语言缺内容时为 null */
  text: string | null;
  /** 实际显示的语言（首选语言缺失时会回退） */
  lang: ReleaseLang;
  /** true = 首选语言没有内容，这里显示的是另一种语言 */
  fallback: boolean;
}

/** 取某个版本在指定语言下的正文；没有该语言的段落时回退到另一种语言 */
export function releaseBodyFor(entry: ReleaseHistoryEntry, lang: ReleaseLang): ReleaseHistoryBody {
  const parsed = localizedBody(entry);
  if (parsed.empty) return { text: null, lang, fallback: false };
  const picked = pickReleaseSection(parsed, lang);
  return { text: picked.text, lang: picked.lang, fallback: picked.fallback };
}

/** 版本号归一化：去掉 v 前缀与首尾空白，用于「当前运行版本 ↔ 历史条目」匹配 */
export function normalizeReleaseVersion(value: string | null | undefined): string {
  return String(value ?? "")
    .trim()
    .replace(/^v/i, "")
    .trim();
}

/**
 * 在历史里定位「本次刚安装的版本」。
 * 找不到（例如开发版比更新日志新）时回退到最新一条，并给出 diagnosing 用的 fallback 标记。
 */
export function resolveReleaseHistoryFocus(
  entries: ReleaseHistoryEntry[],
  version: string | null | undefined,
): { index: number; version: string; fallback: boolean } {
  const wanted = normalizeReleaseVersion(version);
  if (wanted) {
    const hit = entries.findIndex((entry) => normalizeReleaseVersion(entry.version) === wanted);
    if (hit >= 0) return { index: hit, version: entries[hit].version, fallback: false };
  }
  return { index: entries.length ? 0 : -1, version: entries[0]?.version ?? "", fallback: Boolean(wanted) };
}
