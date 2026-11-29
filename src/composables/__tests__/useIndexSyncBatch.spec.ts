import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  batch: vi.fn(),
  status: vi.fn(),
  start: vi.fn(),
  pause: vi.fn(),
  sync: vi.fn(),
  kick: vi.fn(),
  setStatus: vi.fn(),
}));

vi.mock("../../online/service", () => ({
  indexCreateDateBackfillBatch: mocks.batch,
  indexCreateDateBackfillPause: mocks.pause,
  indexCreateDateBackfillStart: mocks.start,
  indexPause: vi.fn(),
  indexStatus: mocks.status,
  indexSync: mocks.sync,
}));
vi.mock("../../online/indexSync", () => ({ kickIndexSync: mocks.kick }));
vi.mock("../../sessionState", () => ({
  sessionEpoch: { value: 1 },
  setStatusMessageKey: mocks.setStatus,
}));
vi.mock("vue-i18n", () => ({ useI18n: () => ({ t: (key: string) => key }) }));

import { useIndexSync } from "../online/useIndexSync";
import type { CreateDateBatchResult, IndexStatus } from "../../online/types";

function status(extra: Partial<IndexStatus> = {}): IndexStatus {
  return {
    indexed: 100,
    totalCount: 100,
    scanned: 100,
    done: true,
    syncing: false,
    indexingEnabled: true,
    phase: "done",
    message: "",
    updatedAtMs: 1,
    fullSyncedAtMs: 1,
    cooldownUntilMs: 0,
    path: "",
    maxItems: 100,
    paused: true,
    lastError: "",
    resumable: false,
    lastSyncAdded: 0,
    lastSyncUpdated: 0,
    lastSyncFailed: 0,
    lastSyncAtMs: 0,
    lastSyncReason: "manual",
    lastSyncComplete: true,
    lastSyncOk: true,
    createDateBackfill: {
      running: false,
      cursor: 3,
      totalPages: 10,
      processed: 100,
      validWritten: 90,
      alreadyPresent: 0,
      missing: 8,
      invalid: 2,
      failedPages: [],
      lastSuccessAtMs: 1,
      complete: false,
      verified: false,
      startTotal: 500,
      lastError: "",
      coverage: 90,
      indexed: 100,
      message: "",
    },
    ...extra,
  };
}

function batch(page: number, hasMore = true): CreateDateBatchResult {
  return {
    status: status(),
    page,
    totalPages: 10,
    items: [
      {
        modId: page,
        title: `History ${page}`,
        creator: null,
        lastUpdate: null,
        createDate: `2020-01-0${page}T00:00:00.000`,
        thumbnail: null,
        installs: null,
        installsTruncated: false,
        rating: null,
        modStatus: null,
        userInstalled: false,
        userDownloaded: false,
        updateAvailable: false,
        gameTitleId: 2,
        tagIds: [],
        tagNames: [],
        fileSize: null,
        raw: {},
        zhTitle: null,
        matchedBy: "createDate",
      },
    ],
    hasMore,
    batchSize: 1,
    total: 500,
  };
}

describe("useIndexSync 单批历史补齐", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.status.mockResolvedValue(status());
    mocks.start.mockResolvedValue(status());
    mocks.pause.mockResolvedValue(status());
  });

  it("一次点击只调用一次 batch，返回本批条目后立即停止", async () => {
    mocks.batch.mockResolvedValue(batch(1, true));
    const sync = useIndexSync({ afterIndexChange: vi.fn() });
    await sync.refreshIndexStatus();

    const result = await sync.fetchCreateDateBatch();
    expect(mocks.batch).toHaveBeenCalledTimes(1);
    expect(result?.page).toBe(1);
    expect(result?.items).toHaveLength(1);
    expect(sync.createDateBatchBusy.value).toBe(false);
  });

  it("第二次点击才请求下一批，不自动连扫", async () => {
    mocks.batch.mockResolvedValueOnce(batch(1, true)).mockResolvedValueOnce(batch(2, true));
    const sync = useIndexSync({ afterIndexChange: vi.fn() });
    await sync.refreshIndexStatus();

    await sync.fetchCreateDateBatch();
    expect(mocks.batch).toHaveBeenCalledTimes(1);
    const second = await sync.fetchCreateDateBatch();
    expect(mocks.batch).toHaveBeenCalledTimes(2);
    expect(second?.page).toBe(2);
  });

  it("失败时把错误抛给卡片，不伪造成功批次", async () => {
    mocks.batch.mockRejectedValue(new Error("boom"));
    const sync = useIndexSync({ afterIndexChange: vi.fn() });
    await sync.refreshIndexStatus();

    await expect(sync.fetchCreateDateBatch()).rejects.toThrow("boom");
    expect(mocks.status).toHaveBeenCalled(); // 失败后回读真实状态
    expect(sync.createDateBatchBusy.value).toBe(false);
  });
});
