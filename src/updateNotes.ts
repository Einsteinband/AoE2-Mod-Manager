/**
 * GitHub Release 更新日志的双语拆分（纯函数，无副作用）。
 *
 * 现状背景：
 * - 现有 Release 正文同时包含简体中文与 English 两段，标题措辞不统一
 *   （What's New / Update Notes / Under the hood / Fixes & Improvements 与
 *   更新内容 / 更新日志 / 底层升级 / 修复与优化），不能靠标题关键词识别语言。
 * - 因此这里按「标题切节 + 脚本占比」判定：每一小节统计 CJK 汉字数与拉丁字母数，
 *   CJK 占优归入中文，其余归入英文；标题上出现明确语言标记（简体中文 / 中文 /
 *   English / 英文）时优先采用标记。
 * - 不依赖固定行数、固定条目数；兼容标题大小写、空行与普通 Markdown 差异。
 */

export type ReleaseLang = "zh" | "en";

export interface ReleaseNotes {
  /** 简体中文段落原始 Markdown；没有则为 null */
  zh: string | null;
  /** English 段落原始 Markdown；没有则为 null */
  en: string | null;
  /** 正文为空、解析不出任何可见内容时为 true */
  empty: boolean;
}

const HEADING_RE = /^(#{1,6})\s+(.*)$/;
const CJK_RE = /[一-鿿]/;
const LATIN_RE = /[A-Za-z]/;

interface Section {
  headingLevel: number;
  headingText: string;
  lines: string[];
}

/** 统计小节内 CJK 汉字与拉丁字母数量 */
function scriptCounts(section: Section): { cjk: number; latin: number } {
  let cjk = 0;
  let latin = 0;
  for (const line of section.lines) {
    for (const char of line) {
      if (CJK_RE.test(char)) cjk += 1;
      else if (LATIN_RE.test(char)) latin += 1;
    }
  }
  return { cjk, latin };
}

/** 标题上的显式语言标记：命中则直接覆盖脚本占比判定 */
function explicitLang(headingText: string): ReleaseLang | null {
  const text = headingText.trim().toLowerCase();
  if (/简体中文|中文|chinese/.test(text)) return "zh";
  if (/english|英文/.test(text)) return "en";
  return null;
}

/** 小节归类：CJK 占优归中文，其余归英文 */
function classifySection(section: Section): ReleaseLang {
  const marked = explicitLang(section.headingText);
  if (marked) return marked;
  const { cjk, latin } = scriptCounts(section);
  if (cjk > 0 && cjk >= latin) return "zh";
  return "en";
}

/** 把小节还原成 Markdown 文本：二级标题是语言分隔标题，不保留；三级及以下子标题保留 */
function renderSection(section: Section): string {
  const kept: string[] = [];
  if (section.headingLevel >= 3) {
    kept.push(`${"#".repeat(section.headingLevel)} ${section.headingText}`);
  }
  kept.push(...section.lines);
  return kept.join("\n").trim();
}

/**
 * 解析 Release 正文为双语段落。
 *
 * 回退规则：
 * - 空 / 纯空白：zh、en 均为 null，empty=true。
 * - 历史纯 Markdown（没有任何标题）：整段按脚本占比归入一种语言，另一种为 null。
 * - 解析异常或清理后无可见内容：两种语言均为 null，empty=true。
 */
export function parseReleaseNotes(body: string | null | undefined): ReleaseNotes {
  const raw = String(body ?? "").replace(/\r\n?/g, "\n").trim();
  if (!raw) {
    return { zh: null, en: null, empty: true };
  }

  const lines = raw.split("\n");
  const sections: Section[] = [];
  let current: Section | null = null;

  for (const rawLine of lines) {
    const match = HEADING_RE.exec(rawLine);
    if (match) {
      current = {
        headingLevel: match[1].length,
        headingText: match[2].trim(),
        lines: [],
      };
      sections.push(current);
      continue;
    }
    if (current) {
      current.lines.push(rawLine);
    } else {
      // 标题之前的前置内容：并入一个虚拟小节（按整段脚本判定）
      current = { headingLevel: 0, headingText: "", lines: [rawLine] };
      sections.push(current);
    }
  }

  if (sections.length === 0) {
    return { zh: null, en: null, empty: true };
  }

  // 无标题的历史正文：整段按脚本占比归一种语言
  if (sections.every((section) => section.headingLevel === 0)) {
    const whole: Section = {
      headingLevel: 0,
      headingText: "",
      lines: sections.flatMap((section) => section.lines),
    };
    const lang = classifySection(whole);
    const text = renderSection(whole);
    if (!text) return { zh: null, en: null, empty: true };
    return lang === "zh"
      ? { zh: text, en: null, empty: false }
      : { zh: null, en: text, empty: false };
  }

  const zhParts: string[] = [];
  const enParts: string[] = [];
  for (const section of sections) {
    const text = renderSection(section);
    if (!text) continue;
    if (classifySection(section) === "zh") zhParts.push(text);
    else enParts.push(text);
  }

  const zh = zhParts.length > 0 ? zhParts.join("\n\n") : null;
  const en = enParts.length > 0 ? enParts.join("\n\n") : null;
  if (!zh && !en) return { zh: null, en: null, empty: true };
  return { zh, en, empty: false };
}

/**
 * 按首选语言取段落；首选缺失时回退到另一种语言。
 * 返回所选语言、是否属于回退、对应段落文本。
 */
export function pickReleaseSection(
  notes: ReleaseNotes,
  preferred: ReleaseLang,
): { lang: ReleaseLang; fallback: boolean; text: string | null } {
  if (notes.empty) return { lang: preferred, fallback: false, text: null };
  if (preferred === "zh") {
    if (notes.zh) return { lang: "zh", fallback: false, text: notes.zh };
    if (notes.en) return { lang: "en", fallback: true, text: notes.en };
  } else {
    if (notes.en) return { lang: "en", fallback: false, text: notes.en };
    if (notes.zh) return { lang: "zh", fallback: true, text: notes.zh };
  }
  return { lang: preferred, fallback: false, text: null };
}
