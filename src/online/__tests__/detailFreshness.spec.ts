/**
 * 详情快照新鲜度选择规则（纯函数，零网络 / 零副作用）。
 *
 * 覆盖 P1 验收口径：
 * 1. 旧索引详情 + 新详情缓存 → 选较新的详情缓存；
 * 2. 新索引详情 + 旧详情缓存 → 选较新的索引详情；
 * 3. 时间较新但内容不完整 → 不覆盖旧的完整详情；
 * 4. 新旧无法判断 → 保守保留先出现的候选；
 * 5. 无效候选（空对象 / 缺最小内容）被剔除；
 * 6. 缺日期缺版本时，缓存落盘时间 savedAtMs 作为兜底。
 */
import { describe, expect, it } from "vitest";
import {
  chooseFreshDetail,
  compareFreshness,
  detailCompleteness,
  isValidDetail,
  type DetailCandidate,
} from "../detailFreshness";

function indexed(value: Record<string, unknown>): DetailCandidate {
  return { source: "index", value };
}

function cached(value: Record<string, unknown>, savedAtMs: number): DetailCandidate {
  return { source: "cache", value, savedAtMs };
}

const OLD = {
  modName: "Old Mod",
  thumbnail: "https://cdn.example/old-cover.png",
  description: "完整旧描述",
  modVersion: "1.3",
  lastUpdate: "2026-12-03T08:27:09Z",
  imageUrls: ["https://cdn.example/old-1.png", "https://cdn.example/old-2.png", "https://cdn.example/old-3.png"],
};

const NEW = {
  modName: "New Mod",
  thumbnail: "https://cdn.example/new-cover.png",
  description: "更新后的描述",
  modVersion: "1.5",
  lastUpdate: "2026-12-09T14:44:50Z",
  imageUrls: ["https://cdn.example/new-1.png", "https://cdn.example/new-2.png", "https://cdn.example/new-3.png"],
};

describe("detailFreshness: 有效性与完整性", () => {
  it("空对象 / 非对象 / 纯占位记录视为无效", () => {
    expect(isValidDetail({})).toBe(false);
    expect(isValidDetail(null)).toBe(false);
    expect(isValidDetail(undefined)).toBe(false);
    expect(isValidDetail([])).toBe(false);
    expect(isValidDetail({ modName: "x" })).toBe(true);
    expect(isValidDetail({ thumbnail: "https://cdn.example/x.png" })).toBe(true);
  });

  it("完整性统计：标题 / 描述 / 封面 / 图集 / 日期 / 版本各计一项", () => {
    expect(detailCompleteness(OLD)).toBe(6);
    const minimal = { thumbnail: "https://cdn.example/x.png" };
    expect(detailCompleteness(minimal)).toBe(1);
  });
});

describe("detailFreshness: 新旧选择", () => {
  it("旧索引详情 + 新详情缓存 → 选择新详情缓存（按 lastUpdate）", () => {
    const chosen = chooseFreshDetail([indexed(OLD), cached(NEW, 1_733_731_490_000)]);
    expect(chosen?.source).toBe("cache");
    expect(chosen?.value).toBe(NEW);
  });

  it("新索引详情 + 旧详情缓存 → 选择新索引详情", () => {
    const chosen = chooseFreshDetail([indexed(NEW), cached(OLD, 1_733_731_490_000)]);
    expect(chosen?.source).toBe("index");
    expect(chosen?.value).toBe(NEW);
  });

  it("时间较新但内容残缺：不覆盖旧的完整详情", () => {
    // 新快照只有一个图集 URL，缺标题 / 描述 / 封面 / 版本 / 日期以外的基本信息
    const thin: Record<string, unknown> = {
      lastUpdate: "2026-12-10T01:00:00Z",
      imageUrls: ["https://cdn.example/thin-1.png"],
    };
    const chosen = chooseFreshDetail([indexed(OLD), cached(thin, 1_733_900_000_000)]);
    expect(chosen?.value).toBe(OLD);
  });

  it("两份详情都缺日期 / 版本且落盘时间相同：无法区分，保留先出现的候选", () => {
    const a = { modName: "A", thumbnail: "https://cdn.example/a.png" };
    const b = { modName: "B", thumbnail: "https://cdn.example/b.png" };
    expect(compareFreshness(cached(a, 1000), cached(b, 1000))).toBe(0);
    const chosen = chooseFreshDetail([cached(a, 1000), cached(b, 1000)]);
    expect(chosen?.value).toBe(a);
  });

  it("缺日期缺版本：以缓存落盘时间 savedAtMs 兜底，较新者胜出", () => {
    const a = { modName: "A", thumbnail: "https://cdn.example/a.png" };
    const b = { modName: "B", thumbnail: "https://cdn.example/b.png" };
    expect(compareFreshness(cached(a, 1000), cached(b, 2000))).toBeGreaterThan(0);
    const chosen = chooseFreshDetail([cached(a, 1000), cached(b, 2000)]);
    expect(chosen?.value).toBe(b);
  });

  it("无效候选被剔除；仅剩有效候选时直接采用", () => {
    const chosen = chooseFreshDetail([indexed({}), cached(NEW, 1_733_731_490_000)]);
    expect(chosen?.value).toBe(NEW);
  });

  it("全部无效时返回 null", () => {
    expect(chooseFreshDetail([indexed({}), cached({}, 1)])).toBeNull();
  });

  it("版本号在 lastUpdate 相同时参与比较，高版本胜出", () => {
    const a = { modName: "A", modVersion: "1.3", lastUpdate: "2026-12-03T08:27:09Z" };
    const b = { modName: "B", modVersion: "1.5", lastUpdate: "2026-12-03T08:27:09Z" };
    expect(compareFreshness(cached(a, 1), cached(b, 1))).toBeGreaterThan(0);
  });
});
