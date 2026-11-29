import type { OnlineMod } from "./types";

/**
 * 在线列表的三段式展示序列。
 *
 * 最新发布页面的所有已加载服务器页（缓存页 + 网络页 + loadMore 页）都属于 latest；
 * 历史补齐批次属于 history。cardIndex = latest.length，即最新区最后一条之后。
 * 官方列表与历史批次按 modId 去重，保证同一 Mod 只出现一次。
 */
export interface OnlineListSections {
  latest: OnlineMod[];
  history: OnlineMod[];
  cardIndex: number;
}

export function buildOnlineListSections(
  officialItems: OnlineMod[],
  backfillItems: OnlineMod[],
): OnlineListSections {
  const latest: OnlineMod[] = [];
  const seen = new Set<number>();
  for (const mod of officialItems) {
    if (seen.has(mod.modId)) continue;
    seen.add(mod.modId);
    latest.push(mod);
  }
  const history: OnlineMod[] = [];

  for (const mod of backfillItems) {
    if (seen.has(mod.modId)) continue;
    seen.add(mod.modId);
    history.push(mod);
  }

  return { latest, history, cardIndex: latest.length };
}
