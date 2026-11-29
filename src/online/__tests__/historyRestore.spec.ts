/**
 * 第 104 轮：历史区从持久化缓存 / 索引恢复的单测。
 * 只验证数据选择与上限，不启动程序、不调用真实 Tauri。
 */
import { describe, it, expect, vi } from "vitest";
import type { OnlineMod } from "../types";
import {
  HISTORY_RESTORE_LIMIT,
  mergeHistoryItems,
  prioritizeHistoryCandidates,
  readHistoryOrder,
  restorePersistedHistory,
  saveHistoryOrder,
} from "../historyRestore";

function mod(modId: number): OnlineMod {
  return {
    modId,
    title: `mod-${modId}`,
    creator: "c",
    description: "",
    thumbnail: "",
    fileSize: null,
    lastUpdate: null,
    createDate: null,
    tagIds: [],
    tagNames: [],
    installs: 0,
    rating: null,
    origin: "online",
    raw: {},
  } as unknown as OnlineMod;
}

describe("mergeHistoryItems", () => {
  it("排除最新区与已有历史，最多补到 50 条", () => {
    const cached = Array.from({ length: 80 }, (_, i) => mod(i + 1));
    const official = Array.from({ length: 10 }, (_, i) => mod(i + 1));
    const existing = [mod(999)];
    const restored = mergeHistoryItems({ candidates: cached, official, existing, limit: HISTORY_RESTORE_LIMIT });
    expect(restored).toHaveLength(HISTORY_RESTORE_LIMIT);
    expect(restored[0].modId).toBe(999);
    expect(restored[1].modId).toBe(11);
    expect(restored.at(-1)?.modId).toBe(59);
    expect(restored.some((item) => item.modId <= 10)).toBe(false);
  });

  it("候选重复 / 非法 modId 不进入历史区", () => {
    const restored = mergeHistoryItems({
      candidates: [mod(2), mod(2), { ...mod(3), modId: 0 }, mod(4)],
      official: [mod(2)],
      existing: [],
      limit: 3,
    });
    expect(restored.map((item) => item.modId)).toEqual([4]);
  });
});

describe("历史顺序持久化", () => {
  function memoryStorage() {
    const values = new Map<string, string>();
    return {
      getItem: (key: string) => values.get(key) ?? null,
      setItem: (key: string, value: string) => void values.set(key, value),
    };
  }

  it("保存的 modId 顺序在重启后可读回，并优先用于缓存候选", () => {
    const storage = memoryStorage();
    saveHistoryOrder([5, 3, 1], storage);
    const order = readHistoryOrder(storage);
    expect(order).toEqual([5, 3, 1]);
    const ordered = prioritizeHistoryCandidates([mod(1), mod(2), mod(3), mod(4), mod(5)], order);
    expect(ordered.map((item) => item.modId)).toEqual([5, 3, 1, 2, 4]);
  });

  it("损坏 / 非数组 / 非法 ID 一律忽略", () => {
    const storage = memoryStorage();
    storage.setItem("aoe2mm.history.restoreIds.v1", "{bad");
    expect(readHistoryOrder(storage)).toEqual([]);
    storage.setItem("aoe2mm.history.restoreIds.v1", JSON.stringify([1, "x", 0, -1, 2.5, 2]));
    expect(readHistoryOrder(storage)).toEqual([1, 2]);
  });

  it("点击补齐的 50 条重启后优先从缓存恢复，不被其它缓存条目挤出", async () => {
    const storage = memoryStorage();
    const batch = Array.from({ length: 50 }, (_, i) => mod(i + 500));
    saveHistoryOrder(batch.map((item) => item.modId), storage);
    const cached = [...Array.from({ length: 100 }, (_, i) => mod(i + 1)), ...batch];
    const restored = await restorePersistedHistory({
      official: [],
      existing: [],
      preferredIds: readHistoryOrder(storage),
      limit: 50,
      loadCachedItems: async () => cached,
    });
    expect(restored.map((item) => item.modId)).toEqual(batch.map((item) => item.modId));
  });
});

describe("restorePersistedHistory", () => {
  it("已经持久化的 50 条历史缓存，重新进入页面后仍可恢复", async () => {
    const persisted = Array.from({ length: 50 }, (_, i) => mod(i + 100));
    const restored = await restorePersistedHistory({
      official: [],
      existing: [],
      loadCachedItems: async () => persisted,
    });
    expect(restored).toHaveLength(50);
    expect(restored[0].modId).toBe(100);
    expect(restored.at(-1)?.modId).toBe(149);
  });

  it("缓存没有可用条目时，从索引只取一页（最多 50 条）恢复", async () => {
    const indexPage = {
      items: Array.from({ length: 50 }, (_, i) => mod(i + 200)),
    };
    const restored = await restorePersistedHistory({
      official: [mod(200)],
      existing: [],
      loadCachedItems: async () => [],
      loadIndexPage: async () => indexPage,
    });
    expect(restored).toHaveLength(49);
    expect(restored[0].modId).toBe(201);
  });

  it("缓存读取失败不清空已有历史，并继续索引兜底", async () => {
    const existing = [mod(1)];
    const restored = await restorePersistedHistory({
      official: [],
      existing,
      loadCachedItems: async () => {
        throw new Error("cache broken");
      },
      loadIndexPage: async () => ({ items: [mod(2), mod(3)] }),
    });
    expect(restored.map((item) => item.modId)).toEqual([1, 2, 3]);
  });

  it("已经有 50 条历史时不再读缓存 / 索引", async () => {
    const existing = Array.from({ length: 50 }, (_, i) => mod(i + 1));
    const loadCachedItems = vi.fn(async () => [mod(999)]);
    const loadIndexPage = vi.fn(async () => ({ items: [mod(999)] }));
    const restored = await restorePersistedHistory({
      official: [],
      existing,
      loadCachedItems,
      loadIndexPage,
    });
    expect(restored).toHaveLength(50);
    expect(loadCachedItems).not.toHaveBeenCalled();
    expect(loadIndexPage).not.toHaveBeenCalled();
  });
});
