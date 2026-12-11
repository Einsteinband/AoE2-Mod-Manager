import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import {
  RELEASE_HISTORY_SEEN_KEY,
  markReleaseHistorySeen,
  normalizeSeenVersion,
  readReleaseHistorySeen,
  shouldShowReleaseHistory,
} from "../../releaseHistoryTrigger";

describe("R205 安装后弹窗触发判定", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  afterEach(() => {
    window.localStorage.clear();
  });

  it("版本号归一化忽略 v 前缀 / 大小写 / 空白", () => {
    expect(normalizeSeenVersion(" v0.6.4 ")).toBe("0.6.4");
    expect(normalizeSeenVersion("V0.6.4")).toBe("0.6.4");
    expect(normalizeSeenVersion(null)).toBe("");
  });

  it("首次安装（没有已读标记）需要弹出", () => {
    expect(shouldShowReleaseHistory("", "0.6.4")).toBe(true);
    expect(shouldShowReleaseHistory(null, "0.6.4")).toBe(true);
  });

  it("成功安装新版本并重启后弹出：版本变了 → 弹", () => {
    expect(shouldShowReleaseHistory("0.6.3", "0.6.4")).toBe(true);
    expect(shouldShowReleaseHistory("v0.6.3", "0.6.4")).toBe(true);
  });

  it("普通启动不弹：同一版本（含 v 前缀差异）→ 不弹", () => {
    expect(shouldShowReleaseHistory("0.6.4", "0.6.4")).toBe(false);
    expect(shouldShowReleaseHistory("v0.6.4", "0.6.4")).toBe(false);
    expect(shouldShowReleaseHistory("0.6.4", "v0.6.4")).toBe(false);
  });

  it("读不到当前版本时一律不弹，也不写标记", () => {
    expect(shouldShowReleaseHistory("0.6.3", "")).toBe(false);
    expect(shouldShowReleaseHistory("0.6.3", null)).toBe(false);
    expect(window.localStorage.getItem(RELEASE_HISTORY_SEEN_KEY)).toBeNull();
  });

  it("只有关闭弹窗才写入已读标记，写出后同一版本不再弹（不会重复弹）", () => {
    expect(readReleaseHistorySeen()).toBe("");
    markReleaseHistorySeen("0.6.4");
    expect(readReleaseHistorySeen()).toBe("0.6.4");
    expect(window.localStorage.getItem(RELEASE_HISTORY_SEEN_KEY)).toBe("0.6.4");
    expect(shouldShowReleaseHistory(readReleaseHistorySeen(), "0.6.4")).toBe(false);
    // 下一个版本照常弹
    expect(shouldShowReleaseHistory(readReleaseHistorySeen(), "0.6.5")).toBe(true);
  });
});

describe("R205 接线：两个入口共用组件与本地历史", () => {
  const read = (p: string) => readFileSync(join("src", p), "utf8");

  it("安装后弹窗使用 ReleaseHistoryList 并传入本次安装版本，不再请求 GitHub Release", () => {
    const app = read("App.vue");
    expect(app).toContain("<ReleaseHistoryList");
    expect(app).toContain(':focus-version="installedVersion"');
    expect(app).toContain("show-focus-fallback");
    // 旧实现从 GitHub Releases 取正文，现已删除
    expect(app).not.toContain("fetchGithubReleases");
    expect(app).not.toContain("versionNotes.html");
  });

  it("设置 → 关于 → 更新历史复用同一个组件", () => {
    const about = read("components/settings/AboutTab.vue");
    expect(about).toContain("<ReleaseHistoryList");
    expect(about).toContain(":entries=\"history\"");
    // 不再自己逐条渲染正文（避免第二套解析）
    expect(about).not.toContain("formatReleaseDate");
    expect(about).not.toContain("release.body");
  });

  it("历史数据来自整份 RELEASE_NOTES.md，不读 latest.json / GitHub API", () => {
    const source = read("releaseHistory.ts");
    expect(source).toContain('RELEASE_NOTES.md?raw');
    expect(source).not.toContain("latest.json");
    expect(source).not.toContain("github.com");
    expect(source).not.toContain("fetch(");
  });

  it("语言偏好是独立的 localStorage 键，不写进 settings", () => {
    const source = read("releaseHistoryLang.ts");
    expect(source).toContain('"aoe2.releaseHistoryLang"');
    expect(source).not.toContain("saveSettings");
    expect(source).not.toContain("setLocale");
  });
});
