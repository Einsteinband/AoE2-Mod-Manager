import { describe, expect, it } from "vitest";
import type { DetailBackfillStatus, IndexStatus } from "../types";
import {
  applyDetailStatus,
  deriveDetailBar,
  detailBar,
} from "../detailBackfillStore";

/**
 * 详情缓存补齐在底栏的展示规则（纯推导 + 状态机）。
 *
 * 进度口径：`batchDone / batchGoal` 是当前批次上限，不是全部待补齐候选；
 * 这里刻意断言前端不输出全局百分比、不按批次推算总进度。
 */
function detail(overrides: Partial<DetailBackfillStatus> = {}): DetailBackfillStatus {
  return {
    running: true,
    phase: "running",
    batchDone: 68,
    batchGoal: 120,
    success: 60,
    failed: 0,
    skipped: 8,
    currentMod: 123,
    pending: 40000,
    cached: 1628,
    updatedAtMs: 1,
    lastError: "",
    ...overrides,
  };
}

function indexStatus(overrides: Partial<IndexStatus> = {}): IndexStatus {
  return {
    indexed: 100,
    totalCount: 200,
    scanned: 100,
    done: false,
    syncing: false,
    indexingEnabled: true,
    phase: "idle",
    message: "",
    updatedAtMs: 1,
    fullSyncedAtMs: 0,
    cooldownUntilMs: 0,
    path: "",
    maxItems: 30000,
    paused: false,
    lastError: "",
    resumable: false,
    lastSyncAdded: 0,
    lastSyncUpdated: 0,
    lastSyncFailed: 0,
    lastSyncAtMs: 0,
    lastSyncReason: "",
    lastSyncComplete: false,
    lastSyncOk: false,
    detail: detail(),
    ...overrides,
  };
}

describe("deriveDetailBar", () => {
  it("无状态 / idle / completed 整块隐藏，不常驻已补齐字样", () => {
    expect(deriveDetailBar({ status: null }).kind).toBe("hidden");
    expect(deriveDetailBar({ status: detail({ phase: "idle" }) }).kind).toBe("hidden");
    expect(deriveDetailBar({ status: detail({ phase: "completed" }) }).kind).toBe("hidden");
  });

  it("running 只暴露当前批次 done / goal，不提供全局百分比", () => {
    const view = deriveDetailBar({ status: detail({ phase: "running", batchDone: 68, batchGoal: 120 }) });
    expect(view.kind).toBe("running");
    expect(view.batchDone).toBe(68);
    expect(view.batchGoal).toBe(120);
  });

  it("waiting 明确显示等待下一批，不误报完成", () => {
    expect(deriveDetailBar({ status: detail({ phase: "waiting" }) }).kind).toBe("waiting");
  });

  it("paused 整块隐藏（暂停不代表故障，不弹红色提示）；failed 仍保留红色错误态", () => {
    expect(deriveDetailBar({ status: detail({ phase: "paused" }) }).kind).toBe("hidden");
    expect(deriveDetailBar({ status: detail({ phase: "failed" }) }).kind).toBe("failed");
  });
});

describe("applyDetailStatus", () => {
  it("开关关闭时清空旧状态，不残留运行中标签", () => {
    applyDetailStatus(indexStatus({ indexingEnabled: false }));
    expect(detailBar.status).toBeNull();
  });

  it("读取到 detail 快照后写入全局状态", () => {
    applyDetailStatus(indexStatus({ detail: detail({ phase: "waiting" }) }));
    expect(detailBar.status?.phase).toBe("waiting");
    expect(deriveDetailBar(detailBar).kind).toBe("waiting");
  });

  it("paused 隐藏不清除后端真实状态，恢复到 running 后重新显示", () => {
    applyDetailStatus(indexStatus({ detail: detail({ phase: "paused" }) }));
    // 后端状态仍保留在单例里，只是底栏不渲染
    expect(detailBar.status?.phase).toBe("paused");
    expect(deriveDetailBar(detailBar).kind).toBe("hidden");

    applyDetailStatus(indexStatus({ detail: detail({ phase: "running", batchDone: 68, batchGoal: 120 }) }));
    expect(detailBar.status?.phase).toBe("running");
    expect(deriveDetailBar(detailBar).kind).toBe("running");
  });
});
