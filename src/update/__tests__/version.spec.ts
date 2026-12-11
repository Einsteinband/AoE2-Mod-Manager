import { describe, expect, it } from "vitest";
import {
  compareVersions,
  isNewerVersion,
  normalizeVersionLabel,
} from "../version";

/**
 * R211：版本比较的唯一实现。
 *
 * 这里锁定的是「哪些写法算同一个版本、哪些输入必须拒绝比较」，
 * 因为 updater 一旦把版本判错，后果是装错包或永远不提示更新。
 */
describe("compareVersions 基本顺序", () => {
  it("0.6.5 大于 0.6.4", () => {
    expect(compareVersions("0.6.5", "0.6.4")).toBe(1);
  });

  it("0.6.4 小于 0.6.5", () => {
    expect(compareVersions("0.6.4", "0.6.5")).toBe(-1);
  });

  it("相同版本返回 0", () => {
    expect(compareVersions("0.6.5", "0.6.5")).toBe(0);
  });

  it("按数字段比较，不是字符串比较", () => {
    expect(compareVersions("1.10.0", "1.9.9")).toBe(1);
    expect(compareVersions("1.9.9", "1.10.0")).toBe(-1);
    expect(compareVersions("0.7.0", "0.6.99")).toBe(1);
    expect(compareVersions("10.0.0", "9.99.99")).toBe(1);
  });

  it("缺失段按 0 处理：1.2 等于 1.2.0", () => {
    expect(compareVersions("1.2", "1.2.0")).toBe(0);
    expect(compareVersions("1.2.0", "1.2")).toBe(0);
    expect(compareVersions("1.2.0.1", "1.2.0")).toBe(1);
    expect(compareVersions("1.2.0", "1.2.0.1")).toBe(-1);
  });

  it("比较结果可重复且对称", () => {
    expect(compareVersions("0.6.5", "0.6.5")).toBe(compareVersions("0.6.5", "0.6.5"));
    expect(compareVersions("0.6.5", "0.6.4")).toBe(-compareVersions("0.6.4", "0.6.5")!);
    expect(compareVersions("1.2", "1.2.0.0.0")).toBe(0);
  });
});

describe("compareVersions 归一化与后缀", () => {
  it("忽略 - 之后的预发布标识", () => {
    expect(compareVersions("0.6.5-beta.1", "0.6.5")).toBe(0);
    expect(compareVersions("0.6.5-beta.1", "0.6.4")).toBe(1);
    expect(compareVersions("0.6.5-rc.2", "0.6.5-alpha.9")).toBe(0);
  });

  it("忽略 + 之后的构建元数据", () => {
    expect(compareVersions("0.6.5+local", "0.6.5")).toBe(0);
    expect(compareVersions("0.6.5+20261211", "0.6.4+build.7")).toBe(1);
    expect(compareVersions("0.6.4+sha.abc", "0.6.5")).toBe(-1);
  });

  it("同时带预发布与构建元数据时只比较正式段", () => {
    expect(compareVersions("0.6.5-beta.1+local", "0.6.5")).toBe(0);
    expect(compareVersions("v0.6.5 -beta", "0.6.4")).toBe(1);
  });

  it("v 前缀、大小写与首尾空白不影响比较", () => {
    expect(compareVersions("v0.6.5", "0.6.5")).toBe(0);
    expect(compareVersions(" V0.6.5 ", "0.6.4")).toBe(1);
    expect(compareVersions("0.6.5", "v0.6.4")).toBe(1);
  });
});

describe("compareVersions 非法输入", () => {
  it("空字符串、纯空白一律返回 null", () => {
    expect(compareVersions("", "0.6.5")).toBeNull();
    expect(compareVersions("0.6.5", "")).toBeNull();
    expect(compareVersions("   ", "0.6.5")).toBeNull();
    expect(compareVersions("", "")).toBeNull();
  });

  it("非数字段返回 null，不把无法解析的版本当作 0", () => {
    expect(compareVersions("0.6.x", "0.6.5")).toBeNull();
    expect(compareVersions("abc", "0.6.5")).toBeNull();
    expect(compareVersions("0.6.5", "1.0.0-beta.x")).toBe(-1);
    expect(compareVersions("x.y.z", "0.0.1")).toBeNull();
  });

  it("负数、指数写法与空段返回 null", () => {
    expect(compareVersions("0.-1.0", "0.6.5")).toBeNull();
    expect(compareVersions("0.6.1e2", "0.6.1")).toBeNull();
    expect(compareVersions("0x10", "0.6.5")).toBeNull();
  });

  it("段数更多仍然合法：0.6.1.5 大于 0.6.1", () => {
    expect(compareVersions("0.6.1.5", "0.6.1")).toBe(1);
    expect(compareVersions("0.6.1", "0.6.1.0")).toBe(0);
  });

  it("null / undefined / 任意一方非法时均返回 null", () => {
    expect(compareVersions(null, "0.6.5")).toBeNull();
    expect(compareVersions("0.6.5", null)).toBeNull();
    expect(compareVersions(undefined, undefined)).toBeNull();
    expect(compareVersions("0.6.5", "0.6.")).toBeNull();
    expect(compareVersions("0..6", "0.6")).toBeNull();
  });
});

describe("isNewerVersion 是 compareVersions 的兼容包装", () => {
  it("与 compareVersions 结果保持严格一致", () => {
    const pairs: Array<[string, string]> = [
      ["0.6.5", "0.6.4"],
      ["0.6.4", "0.6.5"],
      ["0.6.5", "0.6.5"],
      ["1.10.0", "1.9.9"],
      ["1.2", "1.2.0"],
      ["0.6.5-beta.1", "0.6.5"],
      ["0.6.5+local", "0.6.5"],
      ["v0.6.5", "0.6.3"],
      ["abc", "0.6.3"],
      ["", "0.6.3"],
    ];
    for (const [a, b] of pairs) {
      expect(isNewerVersion(a, b)).toBe(compareVersions(a, b) === 1);
    }
  });

  it("无法比较或相等时一律 false，绝不误报有更新", () => {
    expect(isNewerVersion("0.6.5", "0.6.5")).toBe(false);
    expect(isNewerVersion("0.6.3", "0.6.5")).toBe(false);
    expect(isNewerVersion(null, "0.6.3")).toBe(false);
    expect(isNewerVersion("0.6.5", null)).toBe(false);
    expect(isNewerVersion("0.6.x", "0.6.3")).toBe(false);
  });
});

describe("normalizeVersionLabel 单一实现", () => {
  it("只做去 v 前缀、去空白、转小写", () => {
    expect(normalizeVersionLabel(" v0.6.4 ")).toBe("0.6.4");
    expect(normalizeVersionLabel("0.6.4")).toBe("0.6.4");
    expect(normalizeVersionLabel(null)).toBe("");
    expect(normalizeVersionLabel(undefined)).toBe("");
  });
});
