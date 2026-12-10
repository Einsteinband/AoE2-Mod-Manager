import { describe, expect, it } from "vitest";
import {
  IDLE_UPDATE_SNAPSHOT,
  canStartUpdate,
  isBusyStage,
  normalizeUpdateSnapshot,
  progressPercent,
} from "../updateFlow";

/**
 * R190：应用内更新状态的收敛层。
 * 只验纯函数：事件 payload 是不可控输入，且「总大小未知」绝不能被显示成 0% / 已完成。
 */
describe("normalizeUpdateSnapshot", () => {
  it("保留十个合法阶段与字段", () => {
    const stages = [
      "idle",
      "checking",
      "available",
      "downloading",
      "verifying",
      "readyToInstall",
      "installing",
      "completed",
      "cancelled",
      "failed",
    ] as const;
    for (const stage of stages) {
      expect(normalizeUpdateSnapshot({ stage, receivedBytes: 1, totalBytes: 2 }).stage).toBe(stage);
    }
  });

  it("未知阶段 / 非对象输入一律收敛成 idle", () => {
    const expected = { ...IDLE_UPDATE_SNAPSHOT };
    expect(normalizeUpdateSnapshot({ stage: "downloading!", receivedBytes: 5 })).toEqual(expected);
    expect(normalizeUpdateSnapshot({ stage: "DOWNLOADING" })).toEqual(expected);
    expect(normalizeUpdateSnapshot(null)).toEqual(expected);
    expect(normalizeUpdateSnapshot(undefined)).toEqual(expected);
    expect(normalizeUpdateSnapshot("downloading")).toEqual(expected);
    expect(normalizeUpdateSnapshot({})).toEqual(expected);
  });

  it("totalBytes 非法或 ≤0 归一成 null（表示未知，不是 0）", () => {
    for (const bad of [0, -1, Number.NaN, Number.POSITIVE_INFINITY, "2048", null, undefined]) {
      const snapshot = normalizeUpdateSnapshot({
        stage: "downloading",
        receivedBytes: 100,
        totalBytes: bad,
      });
      expect(snapshot.totalBytes).toBeNull();
    }
    expect(
      normalizeUpdateSnapshot({ stage: "downloading", receivedBytes: 1, totalBytes: 2048 })
        .totalBytes,
    ).toBe(2048);
  });

  it("receivedBytes 非法时归零，version / message 非字符串归 null", () => {
    const snapshot = normalizeUpdateSnapshot({
      stage: "downloading",
      receivedBytes: -5,
      totalBytes: 10,
      version: 42,
      message: "   ",
    });
    expect(snapshot.receivedBytes).toBe(0);
    expect(snapshot.version).toBeNull();
    expect(snapshot.message).toBeNull();
  });

  it("小数字节数向下取整，不产生小数进度", () => {
    const snapshot = normalizeUpdateSnapshot({
      stage: "downloading",
      receivedBytes: 10.9,
      totalBytes: 100.7,
    });
    expect(snapshot.receivedBytes).toBe(10);
    expect(snapshot.totalBytes).toBe(100);
  });
});

describe("progressPercent", () => {
  it("总大小已知时给出 0–100 的整数百分比", () => {
    expect(
      progressPercent({ ...IDLE_UPDATE_SNAPSHOT, stage: "downloading", receivedBytes: 0, totalBytes: 200 }),
    ).toBe(0);
    expect(
      progressPercent({ ...IDLE_UPDATE_SNAPSHOT, stage: "downloading", receivedBytes: 50, totalBytes: 200 }),
    ).toBe(25);
    expect(
      progressPercent({ ...IDLE_UPDATE_SNAPSHOT, stage: "verifying", receivedBytes: 200, totalBytes: 200 }),
    ).toBe(100);
  });

  it("总大小未知时返回 null，绝不显示成 0% 或 100%", () => {
    expect(
      progressPercent({ ...IDLE_UPDATE_SNAPSHOT, stage: "downloading", receivedBytes: 4096, totalBytes: null }),
    ).toBeNull();
  });

  it("超出总量或尚未进入下载时不报百分比", () => {
    expect(
      progressPercent({ ...IDLE_UPDATE_SNAPSHOT, stage: "downloading", receivedBytes: 300, totalBytes: 200 }),
    ).toBe(100);
    expect(
      progressPercent({ ...IDLE_UPDATE_SNAPSHOT, stage: "checking", receivedBytes: 10, totalBytes: 100 }),
    ).toBeNull();
    expect(progressPercent({ ...IDLE_UPDATE_SNAPSHOT, stage: "installing" })).toBeNull();
  });
});

describe("isBusyStage / canStartUpdate", () => {
  it("检查、下载、验签、安装算忙碌", () => {
    for (const stage of ["checking", "downloading", "verifying", "installing"] as const) {
      expect(isBusyStage(stage)).toBe(true);
      expect(canStartUpdate(stage)).toBe(false);
    }
  });

  it("空闲、已确认可更新、已取消、已失败都允许再次开始", () => {
    for (const stage of ["idle", "available", "cancelled", "failed", "completed"] as const) {
      expect(isBusyStage(stage)).toBe(false);
      expect(canStartUpdate(stage)).toBe(true);
    }
  });
});
