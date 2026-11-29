import { describe, expect, it } from "vitest";
import type { OnlineMod } from "../types";
import { buildOnlineListSections } from "../listSections";

function mod(modId: number, createDate: string | null = null): OnlineMod {
  return {
    modId,
    title: `mod-${modId}`,
    creator: "c",
    description: "",
    thumbnail: "",
    fileSize: null,
    lastUpdate: null,
    createDate,
    tagIds: [],
    tagNames: [],
    installs: 0,
    rating: null,
    origin: "online",
    raw: {},
  } as unknown as OnlineMod;
}

function ids(mods: OnlineMod[]): number[] {
  return mods.map((item) => item.modId);
}

describe("在线列表最新区 / 历史区构建", () => {
  it("第 1 页 3 条全部属于最新区，卡片索引为 3", () => {
    const sections = buildOnlineListSections([mod(1), mod(2), mod(3)], []);
    expect(ids(sections.latest)).toEqual([1, 2, 3]);
    expect(sections.cardIndex).toBe(3);
    expect(sections.history).toEqual([]);
  });

  it("加载第 2 页后，第 2 页仍属最新区，卡片移动到第 6 条之后", () => {
    const sections = buildOnlineListSections([mod(1), mod(2), mod(3), mod(4), mod(5), mod(6)], []);
    expect(ids(sections.latest)).toEqual([1, 2, 3, 4, 5, 6]);
    expect(sections.cardIndex).toBe(6);
  });

  it("加载第 3 页后，卡片移动到第 9 条之后", () => {
    const official = Array.from({ length: 9 }, (_, i) => mod(i + 1));
    const sections = buildOnlineListSections(official, []);
    expect(sections.cardIndex).toBe(9);
    expect(sections.history).toEqual([]);
  });

  it("历史区增加 50 条后，卡片索引仍只由官方已加载长度决定", () => {
    const history = Array.from({ length: 50 }, (_, i) => mod(100 + i));
    const sections = buildOnlineListSections([mod(1), mod(2), mod(3)], history);
    expect(sections.cardIndex).toBe(3);
    expect(sections.history).toHaveLength(50);
  });

  it("官方结果后台刷新增加第 4 条时，卡片移动到最后一条官方结果之后", () => {
    const sections = buildOnlineListSections([mod(10), mod(11), mod(12)], [mod(1), mod(2)]);
    expect(sections.cardIndex).toBe(3);
    const refreshed = buildOnlineListSections([mod(10), mod(11), mod(12), mod(13)], [mod(1), mod(2)]);
    expect(refreshed.cardIndex).toBe(4);
    expect(ids(refreshed.latest)).toEqual([10, 11, 12, 13]);
    expect(ids(refreshed.history)).toEqual([1, 2]);
  });

  it("最新区为空时，卡片索引为 0，位于历史区之前", () => {
    const sections = buildOnlineListSections([], [mod(1), mod(2)]);
    expect(sections.cardIndex).toBe(0);
    expect(sections.latest).toEqual([]);
    expect(ids(sections.history)).toEqual([1, 2]);
  });

  it("同一 Mod 同时出现在官方结果和历史补齐时，只保留一次", () => {
    const sections = buildOnlineListSections(
      [mod(1), mod(2), mod(2), mod(3)],
      [mod(3), mod(4), mod(1)],
    );
    expect(ids(sections.latest)).toEqual([1, 2, 3]);
    expect(ids(sections.history)).toEqual([4]);
    expect([...ids(sections.latest), ...ids(sections.history)]).toEqual([1, 2, 3, 4]);
  });

  it("官方已加载 120 条时全部属于最新区，卡片索引为 120，没有历史区", () => {
    const official = Array.from({ length: 120 }, (_, i) => mod(i + 1));
    const sections = buildOnlineListSections(official, []);
    expect(sections.cardIndex).toBe(120);
    expect(sections.history).toHaveLength(0);
  });

  it("旧刷新结果被丢弃时，用新官方结果重建的序列不会保留旧最新区", () => {
    const oldSections = buildOnlineListSections([mod(500), mod(501), mod(502)], [mod(1)]);
    const newSections = buildOnlineListSections([mod(600)], [mod(1), mod(500)]);
    expect(oldSections.cardIndex).toBe(3);
    expect(newSections.cardIndex).toBe(1);
    expect(ids(newSections.latest)).toEqual([600]);
    expect(ids(newSections.history)).toEqual([1, 500]);
  });

  it("刷新与补齐并发时，重复卡片和重复 Mod 都不会出现", () => {
    const sections = buildOnlineListSections(
      [mod(1), mod(2), mod(3)],
      [mod(2), mod(3), mod(4), mod(4), mod(5)],
    );
    expect(sections.cardIndex).toBe(3);
    expect(ids(sections.latest)).toEqual([1, 2, 3]);
    expect(ids(sections.history)).toEqual([4, 5]);
    expect(new Set([...ids(sections.latest), ...ids(sections.history)])).toHaveProperty("size", 5);
  });
});
