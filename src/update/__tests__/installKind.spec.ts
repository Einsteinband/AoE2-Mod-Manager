import { describe, expect, it } from "vitest";
import {
  canAutoUpdate,
  isInstallKindKnown,
  normalizeInstallStatus,
  UNKNOWN_INSTALL_STATUS,
} from "../installKind";

/**
 * R189：安装类型的收敛层。
 * 这里只验纯函数：后端返回值是不可控输入，必须保证「脏数据 → unknown → 手动更新」。
 */
describe("normalizeInstallStatus", () => {
  it("保留三种合法枚举值", () => {
    expect(normalizeInstallStatus({ kind: "installed", reason: "registryMatch" })).toEqual({
      kind: "installed",
      reason: "registryMatch",
      autoUpdate: true,
    });
    expect(normalizeInstallStatus({ kind: "portable", reason: "noRegistryEntry" }).kind).toBe("portable");
    expect(normalizeInstallStatus({ kind: "unknown", reason: "readFailed" }).kind).toBe("unknown");
  });

  it("未知枚举值收敛成 unknown", () => {
    for (const bad of ["portable ", "INSTALLED", "msi", "", 0, null, undefined]) {
      expect(normalizeInstallStatus({ kind: bad }).kind).toBe("unknown");
    }
  });

  it("缺失 / 非对象输入一律 unknown", () => {
    const expected = { ...UNKNOWN_INSTALL_STATUS };
    expect(normalizeInstallStatus(null)).toEqual(expected);
    expect(normalizeInstallStatus(undefined)).toEqual(expected);
    expect(normalizeInstallStatus("installed")).toEqual(expected);
    expect(normalizeInstallStatus({})).toEqual(expected);
  });

  it("autoUpdate 由 kind 重新推导，不采信后端下发的值", () => {
    // 后端字段写错也不允许把 Portable / unknown 放行
    expect(normalizeInstallStatus({ kind: "portable", autoUpdate: true }).autoUpdate).toBe(false);
    expect(normalizeInstallStatus({ kind: "unknown", autoUpdate: true }).autoUpdate).toBe(false);
    // 反向也不采信：installed 一定是 true
    expect(normalizeInstallStatus({ kind: "installed", autoUpdate: false }).autoUpdate).toBe(true);
  });

  it("reason 非字符串时退化为空串，不影响判定", () => {
    const status = normalizeInstallStatus({ kind: "unknown", reason: 42 });
    expect(status.reason).toBe("");
    expect(status.kind).toBe("unknown");
  });
});

describe("canAutoUpdate", () => {
  it("只有 confirmed installed 才允许自动更新", () => {
    expect(canAutoUpdate({ kind: "installed", reason: "registryMatch", autoUpdate: true })).toBe(true);
    expect(canAutoUpdate({ kind: "portable", reason: "noRegistryEntry", autoUpdate: false })).toBe(false);
    expect(canAutoUpdate({ ...UNKNOWN_INSTALL_STATUS })).toBe(false);
  });

  it("kind 为 installed 但 autoUpdate 被改成 false 时仍视为不允许（双条件与）", () => {
    expect(canAutoUpdate({ kind: "installed", reason: "registryMatch", autoUpdate: false })).toBe(false);
  });
});

describe("isInstallKindKnown", () => {
  it("unknown 不算明确类型", () => {
    expect(isInstallKindKnown({ kind: "installed", reason: "", autoUpdate: true })).toBe(true);
    expect(isInstallKindKnown({ kind: "portable", reason: "", autoUpdate: false })).toBe(true);
    expect(isInstallKindKnown({ ...UNKNOWN_INSTALL_STATUS })).toBe(false);
  });
});
