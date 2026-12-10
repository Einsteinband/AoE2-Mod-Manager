import { describe, expect, it } from "vitest";
import {
  parseReleaseNotes,
  pickReleaseSection,
  type ReleaseLang,
} from "../updateNotes";

const BILINGUAL = `## v0.6.2 - What's New

- **🚀 Background Data Sync:** The index sync task now runs in a continuous loop until all details are cached.
- **🛡 UI Status Fix:** Resolved the issue where the progress panel falsely displayed "Idle" after a batch finished.

## v0.6.2 - 更新内容

- **🚀 后台数据同步：** 索引同步任务现在会自动连续运行，不再需要每次手动重新点击。
- **🛡 状态显示修复：** 修复了批次抓取结束后进度面板误显示“空闲”的问题。
`;

const ZH_ONLY = `## v0.6.2 - 更新内容

- **🚀 后台数据同步：** 索引同步任务现在会自动连续运行。
- **🛡 状态显示修复：** 修复了批次结束后误显示空闲的问题。
`;

const EN_ONLY = `## v0.6.2 - What's New

- **🚀 Background Data Sync:** The index sync task runs in a continuous loop.
- **🛡 UI Status Fix:** Resolved the idle status issue.
`;

const CJK_RE = /[一-鿿]/;

describe("parseReleaseNotes 双语拆分", () => {
  it("正确拆分中文与 English 两段，互不混杂", () => {
    const notes = parseReleaseNotes(BILINGUAL);
    expect(notes.empty).toBe(false);
    expect(notes.zh).not.toBeNull();
    expect(notes.en).not.toBeNull();
    expect(notes.zh ?? "").toContain("后台数据同步");
    expect(notes.en ?? "").toContain("Background Data Sync");
    // 英文段不含中文，中文段含中文
    expect(CJK_RE.test(notes.en ?? "")).toBe(false);
    expect(CJK_RE.test(notes.zh ?? "")).toBe(true);
  });

  it("中文在前、英文在后的顺序同样可拆分", () => {
    const reversed = [
      "## v0.6.2 - 更新内容",
      "",
      "- **🚀 后台数据同步：** 索引同步任务自动连续运行。",
      "",
      "## v0.6.2 - What's New",
      "",
      "- **🚀 Background Data Sync:** The index sync runs continuously.",
      "",
    ].join("\n");
    const notes = parseReleaseNotes(reversed);
    expect(notes.zh ?? "").toContain("后台数据同步");
    expect(notes.en ?? "").toContain("Background Data Sync");
  });

  it("只有中文时 English 段为 null", () => {
    const notes = parseReleaseNotes(ZH_ONLY);
    expect(notes.en).toBeNull();
    expect(notes.zh).not.toBeNull();
  });

  it("只有英文时中文段为 null", () => {
    const notes = parseReleaseNotes(EN_ONLY);
    expect(notes.zh).toBeNull();
    expect(notes.en).not.toBeNull();
  });

  it("空正文与纯空白回退为空状态", () => {
    expect(parseReleaseNotes("")).toEqual({ zh: null, en: null, empty: true });
    expect(parseReleaseNotes("   \n  \t ")).toEqual({ zh: null, en: null, empty: true });
    expect(parseReleaseNotes(null)).toEqual({ zh: null, en: null, empty: true });
    expect(parseReleaseNotes(undefined)).toEqual({ zh: null, en: null, empty: true });
  });

  it("历史纯 Markdown（无标题）按脚本占比归入一种语言", () => {
    const legacy = [
      "Background Data Sync: the sync task runs continuously.",
      "UI Status Fix: resolved the idle status issue.",
      "",
    ].join("\n");
    const notes = parseReleaseNotes(legacy);
    expect(notes.empty).toBe(false);
    expect(notes.zh).toBeNull();
    expect(notes.en).not.toBeNull();
  });

  it("标题上的显式语言标记优先于脚本占比判定", () => {
    const marked = `## 简体中文

- **🚀 后台数据同步：** 索引同步任务自动连续运行。

## English

- **🚀 Background Data Sync:** The index sync runs continuously.
`;
    const notes = parseReleaseNotes(marked);
    expect(notes.zh ?? "").toContain("后台数据同步");
    expect(notes.en ?? "").toContain("Background Data Sync");
  });

  it("保留三级及以下子标题，二级语言分隔标题不进入正文", () => {
    const withSub = `## v0.6.2 - 更新内容

### 新增

- **🚀 后台数据同步：** 索引同步任务自动连续运行。

### 修复

- **🛡 状态显示修复：** 修复了空闲误显示问题。
`;
    const notes = parseReleaseNotes(withSub);
    expect(notes.zh ?? "").toContain("### 新增");
    expect(notes.zh ?? "").toContain("### 修复");
    expect(notes.zh ?? "").not.toContain("## v0.6.2");
  });

  it("兼容 Windows 换行与多余空行", () => {
    const crlf = BILINGUAL.replace(/\n/g, "\r\n");
    const notes = parseReleaseNotes(crlf);
    expect(notes.zh ?? "").toContain("后台数据同步");
    expect(notes.en ?? "").toContain("Background Data Sync");
  });
});

describe("pickReleaseSection 语言回退", () => {
  it("首选语言存在时直接取首选，不标记回退", () => {
    const notes = parseReleaseNotes(BILINGUAL);
    const zh = pickReleaseSection(notes, "zh" as ReleaseLang);
    expect(zh.lang).toBe("zh");
    expect(zh.fallback).toBe(false);
    expect(zh.text).toContain("后台数据同步");
  });

  it("首选缺失时回退到另一种语言并标记 fallback", () => {
    const notes = parseReleaseNotes(ZH_ONLY);
    const picked = pickReleaseSection(notes, "en" as ReleaseLang);
    expect(picked.lang).toBe("zh");
    expect(picked.fallback).toBe(true);
    expect(picked.text).toContain("后台数据同步");
  });

  it("空状态返回 text=null", () => {
    const notes = parseReleaseNotes("");
    const picked = pickReleaseSection(notes, "zh" as ReleaseLang);
    expect(picked.text).toBeNull();
    expect(picked.fallback).toBe(false);
  });
});
