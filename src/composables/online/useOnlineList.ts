/**
 * 在线页的「列表数据层」：缓存优先 → 官方 /Find（或 /Installed）→ 无限滚动翻页。
 *
 * 三条硬约束（都是踩坑后定下来的，不要简化）：
 * 1. **缓存优先展示**：命中就先渲染；但「排序/方向变化」必须随后发一次官方首屏请求，
 *    过期（24h）或手动刷新同理。只有「排序没变且缓存新鲜」才保持缓存即最终展示。
 * 2. **单飞 + 冷却**：同一筛选同一时刻只允许一个请求在飞，手动刷新也有 2 秒防连点；
 *    排序切换是新意图，允许新请求，旧响应由 seq 丢弃。
 * 3. **换筛选 = replace，同筛选 = merge**：replace 复用已存在对象（不闪、选中项引用不失效），
 *    merge 逐条比对只 patch 真变的字段。
 *
 * 收藏视图是**纯本地**的：只拿 user_data.json 的收藏 ID 匹配「缓存池 + 当前列表」，
 * 绝不调用 /Find 或 /Installed，断网也完全可用。
 *
 * 官方搜索词 / 排序 / 升降序由顶栏（App.vue）持有，这里只通过 deps 读取，不自己维护一份。
 */
import { computed, ref, watch, type Ref } from "vue";
import { readCachedPages, readInstalledPages } from "../../online/cache";
import { messageOf, rawMessageOf } from "../../online/errors";
import { isNetworkError, isNetworkFailure } from "../../online/networkError";
import { findMods, installedMods, listIndexByCreateDate } from "../../online/service";
import { type OnlineMod, type IndexSearchResult, isApiFailure } from "../../online/types";
import { isUnauthenticatedError } from "../../online/sessionVerdict";
import { validSize } from "./sortOnlineMods";
import {
  cachePageInBatch,
  comparatorForSort,
  isPageComplete,
  isPageNumberComplete,
  isValidTotalCount,
  resolveServerOrder,
  resolveServerSort,
  reversePage,
  serverStartForPage,
  totalPagesOf,
  validateFindPage,
  type SortOrder,
} from "./listPagination";
import { sessionPhase, setStatusMessageKey } from "../../sessionState";

import type { OnlineSelection } from "./useOnlineSelection";

/** 每批加载数量：本地网格每行 6 个（约 197px 列宽），24 = 4 行 */
export const PAGE_SIZE = 24;

/** 一次 invoke 最多读回几页缓存（每页 24 条 → 最多 192 条，覆盖一屏 + 多次翻页） */
const CACHE_PAGE_LIMIT = 8;
/** 缓存过期阈值：只有缓存超过 24 小时，才允许「自动」补一次网络请求 */
const CACHE_STALE_MS = 24 * 60 * 60 * 1000;
/**
 * 「已订阅」（/Installed）的缓存过期阈值：订阅状态随本机安装 / 官网退订随时变化，
 * 沿用 24 小时会把「只缓存到 6 条」的半截结果当成事实卡一整天，所以单独收紧到 10 分钟。
 */
const INSTALLED_STALE_MS = 10 * 60 * 1000;
/** 已订阅一次最多读回几页缓存：20 × 24 = 480 条，覆盖绝大多数账号的订阅量 */
const INSTALLED_CACHE_PAGE_LIMIT = 20;
/** 滚动加载最小间隔：连续滚轮 / 惯性滚动不会触发连环请求 */
const MIN_LOAD_MORE_GAP_MS = 900;
/** 用户手动刷新时同一筛选的最小间隔（防连点，但不会被 30 秒闸门挡住） */
const USER_MIN_GAP_MS = 2_000;
/**
 * 同一次列表抓取内，允许拼进缓存的页与首批的最大时间差。
 * 超过这个差值的页来自上一次浏览（可能隔了几天/几周），拼进来会造成边界错位与漏条。
 */
const CACHE_BATCH_TOLERANCE_MS = 10 * 60 * 1000;
/** HTTP 429 没给 Retry-After 时的兜底冷却 */
const RATE_LIMIT_FALLBACK_SECS = 60;

/** 底栏中间提示用的 HH:mm */
function clockText(ms: number): string {
  const date = new Date(ms);
  const pad = (value: number) => String(value).padStart(2, "0");
  return pad(date.getHours()) + ":" + pad(date.getMinutes());
}

/**
 * 429 / 503 的 Retry-After（秒）。后端优先给出响应头里的值，缺失时兜底 60 秒。
 * 命中冷却期间绝不重试（无限重试只会让封禁更长）。
 */
function retryAfterSecsOf(e: unknown): number | null {
  if (!isApiFailure(e)) return null;
  if (e.status !== 429 && e.status !== 503) return null;
  const secs = typeof e.retryAfterSecs === "number" && e.retryAfterSecs > 0 ? e.retryAfterSecs : RATE_LIMIT_FALLBACK_SECS;
  return Math.min(secs, 600);
}

/** 只有字段真的变了才写回：避免无意义的响应式更新让卡片重绘（“不闪”的关键） */
function patchIfChanged(current: OnlineMod, fresh: OnlineMod): void {
  let changed = false;
  for (const key of Object.keys(fresh) as (keyof OnlineMod)[]) {
    // raw 是原始负载不参与比较；origin 是本地计算出来的来源标记，不能被重载覆盖
    if (key === "raw" || key === "origin") continue;
    const a = current[key];
    const b = fresh[key];
    if (Array.isArray(a) && Array.isArray(b)) {
      if (a.length !== b.length || a.some((value, index) => value !== b[index])) {
        changed = true;
        break;
      }
      continue;
    }
    if (a !== b) {
      changed = true;
      break;
    }
  }
  if (changed) Object.assign(current, fresh);
}

export function useOnlineList(deps: {
  selection: OnlineSelection;
  /** 官方搜索已提交的词（空 = 显示最新列表） */
  query: Ref<string>;
  sort: Ref<string>;
  order: Ref<"DESC" | "ASC">;
  /** 网格的真实滚动容器（换筛选时归零） */
  scrollEl: Ref<HTMLElement | null>;
  /** 列表一变就把已缓存的译文接回来（只读缓存，零网络） */
  hydrateList: (list: OnlineMod[]) => void;
  /** 列表一变就同步封面（本地优先） */
  syncImages: (list: OnlineMod[]) => void;
  /** 接口明确返回 401：交给登录层处理（清会话 + 尝试静默重登） */
  onUnauthorized: (error: unknown, message: string) => void;
  /**
   * 网络类失败（断线 / TLS 被掐断 / 超时）时回调：页面用它弹一条轻提示，
   * 不然用户只看得到「正在加载」而不知道是代理节点阵了。
   */
  onNetworkInterrupted?: () => void;
  /** 退出本地搜索态（返回调用前是否处于本地搜索视图）—— 与官方列表互斥 */
  clearLocalSearch: () => boolean;
}) {
  const { selection, scrollEl } = deps;

  /** 列表（无限滚动累加） */
  const items = ref<OnlineMod[]>([]);
  /** 滚动哨兵的 DOM（由页面在模板 ref 上写入；收藏 / 本地搜索视图不挂哨兵） */
  const sentinel = ref<HTMLElement | null>(null);
  const totalCount = ref<number | null>(null);
  const loading = ref(false);
  /** 当前 items 实际对应的请求签名；筛选一变即为 false，历史恢复据此避免拿旧列表配对。 */
  const loadedSignature = ref("");
  const loadingMore = ref(false);
  /**
   * 错误只存**原始协议串**，展示时再翻译。
   * 若在赋值时就 messageOf()，用户切到 de/en 后旧错误会一直停留在赋值时的语言。
   */
  const errorRaw = ref<string | null>(null);
  const error = computed(() => (errorRaw.value ? messageOf(errorRaw.value) : null));
  const moreErrorRaw = ref<string | null>(null);
  const moreError = computed(() => (moreErrorRaw.value ? messageOf(moreErrorRaw.value) : null));
  const hasMore = ref(true);
  /**
   * 已消费的**原始**条数（含重复项）：只用于 /Installed 偏移与本地最早排序。
   * `/Find` 的分页游标必须用 `loadedPageCount`，不能用这个数字递推页码。
   */
  let fetchedCount = 0;
  /** `/Find` 已消费的服务器页数（0 起下一页页号）；与缓存页、服务器页一一对应。 */
  let loadedPageCount = 0;
  /** ASC 反向定位用的总数快照：一次列表构建内固定，避免翻页中 total 变化导致窗口漂移。 */
  let totalSnapshot: number | null = null;
  /** 当前列表首批缓存的写入时间；后续页必须与之同批次才允许拼进列表。 */
  let listCacheAnchorMs = 0;
  /** HTTP 429 冷却截止时间（遵循 Retry-After）。 */
  let rateLimitedUntilMs = 0;
  /** 上一次 reload 使用的排序键；排序/方向变化必须触发一次官方首屏请求。 */
  let lastLoadedSortKey = `${deps.sort.value}|${deps.order.value}`;

  const onlySubscribed = ref(false);
  /** 当前 query/tag/服务端排序条件命中的本地列表缓存大小映射；只按 modId 补当前列表缺失大小。 */
  const cachedSizeByModId = ref<Map<number, number>>(new Map());
  /** true = 断网且该分类无缓存：显示“暂无本地缓存”的空态，不发任何请求 */
  const noCacheOffline = ref(false);
  /** 最早发布本地列表的有效 createDate 覆盖数（用于“部分数据”提示） */
  const createDateCoverage = ref(0);
  /** createDate 历史补齐是否已完成全量覆盖校验 */
  const createDateBackfillComplete = ref(false);
  /** createDate 历史补齐是否正在运行 */
  const createDateBackfillRunning = ref(false);
  /** 当前列表的筛选签名：变了说明是「另一个列表」，数据整体替换而不是合并 */
  let listSignature = "";

  /** 左侧分类（官方 /api/v4/mods/Tags） */
  const activeTag = ref<number | null>(null);

  /**
   * 实际生效的分类：已订阅接口不支持 tags 过滤，单一出口保证请求参数 / 缓存 key / 前端过滤口径一致。
   */
  const effectiveTag = computed<number | null>(() => activeTag.value);

  /**
   * 发布时间排序是否走本地索引（ASC / DESC 两个方向都走）。
   *
   * 官网 `/Find` 的 `createDate` 顺序已不可信（深翻页截断 + 历史区三来源混拼会乱序），
   * 所以「最新发布」「最早发布」统一由 `online_index` 的 `create_date_ms` 决定顺序，
   * 不再依赖服务器返回顺序。切去其他排序字段时自动退出本地模式。
   */
  const earliestLocalMode = ref(deps.sort.value === "createDate");

  /**
   * 索引暂时不可用（设置里的开关默认关闭 / 后端拒绝）：本会话内退回缓存 + 服务器链路。
   * 只由「本地取页发现索引被关」点亮，切换排序时复位再试。
   */
  const indexUnavailable = ref(false);

  watch([deps.sort, deps.order], ([sort]) => {
    // order 只影响索引内的排序方向（list_by_create_date_for_app 同时支持 ASC / DESC），
    // 不再决定「是否本地」——两个方向都不发 /Find。
    earliestLocalMode.value = sort === "createDate";
    // 换了排序就重新给索引一次机会（用户可能刚在设置里打开开关）
    indexUnavailable.value = false;
  });

  /**
   * 发布时间本地视图 = createDate + 已进入本地模式 + 索引可用。
   * 已订阅列表没有本地订阅态字段，不能伪装成本地全量，继续走原服务器路径。
   */
  const localEarliest = computed(
    () =>
      deps.sort.value === "createDate" &&
      earliestLocalMode.value &&
      !indexUnavailable.value &&
      !onlySubscribed.value,
  );

  /** 索引被用户在设置里关闭（默认关闭）：不是列表错误，只是本地数据源暂不可用 */
  function isIndexDisabledError(e: unknown): boolean {
    return rawMessageOf(e).startsWith("aoe2mm:err:index.disabledByUser");
  }

  /**
   * 「返回最新发布」：方向切到 DESC 即可。
   * 新语义下 DESC 也是本地索引（只是排序方向反过来），所以这里不再退出本地模式，
   * 由页面 `watch(order)` 触发一次本地重载。
   */
  function restoreServerRecent(): void {
    if (deps.order.value !== "DESC") {
      deps.order.value = "DESC";
      return;
    }
    // 已经是 DESC：改方向不会触发 watch，必须主动重载
    void reload();
  }

  /** 网格实际渲染的官方列表（本地搜索态由页面另行决定，不在这里掺和） */
  const visibleOfficialItems = computed<OnlineMod[]>(() => items.value);

  /** 请求序号：筛选条件变化时自增，丢弃过期响应 */
  let seq = 0;
  /** signature → 上次真正发网络请求的时间 */
  const lastFetchMsBySignature = new Map<string, number>();
  /** 当前正在飞的请求属于哪个筛选（单飞，防叠加） */
  let fetchSignature: string | null = null;
  /** 正在飞的请求序号：用于避免旧请求清掉同一签名的新请求 */
  let fetchToken = 0;
  /** 已缓存页的后台刷新，按“签名|offset”单飞；同一页不重复发 /Find */
  const refreshingPages = new Set<string>();
  /** 每次 reload / 手动强制刷新都递增；旧后台响应不得覆盖更新的列表 */
  let refreshGeneration = 0;
  /** 上次 loadMore 的时间 */
  let lastLoadMoreMs = 0;

  function exceedsTagFilter(mod: OnlineMod): boolean {
    if (effectiveTag.value === null) return true;
    // 已订阅接口不支持 tags 过滤，这里按官方 modTagIds 前端过滤
    return mod.tagIds.includes(effectiveTag.value);
  }

  /** 文件大小是前端已加载子集排序；官方 /Find 无该参数，请求与缓存回落到默认服务端排序。 */
  function serverSort(): string {
    return resolveServerSort(deps.sort.value);
  }

  function serverOrder(): SortOrder {
    return resolveServerOrder(deps.sort.value, deps.order.value);
  }

  /** ASC（最早发布 / 最久未更新）：接口按「从最新端往旧」分页，必须反向定位起始页。 */
  function usesReversePagination(): boolean {
    return !onlySubscribed.value && serverOrder() === "ASC";
  }

  /**
   * 下一次请求游标：
   * - `/Find` = 服务器页序号（0 起，`start = cursor + 1` 或 ASC 反向页号）；
   * - `/Installed` = 沿用原有条目偏移（该接口不是本轮修复目标，不能凭假设改）。
   */
  function nextCursor(): number {
    return onlySubscribed.value ? fetchedCount : loadedPageCount;
  }

  /** 一页之后是否到底：`/Find` 按页码判断，`/Installed` 仍按已消费条数。 */
  function pageComplete(args: {
    cursor: number;
    pageLength: number;
    total: number | null;
  }): boolean {
    if (onlySubscribed.value) {
      return isPageComplete({
        fetchedCount,
        total: args.total,
        lastPageLength: args.pageLength,
        pageSize: PAGE_SIZE,
      });
    }
    return isPageNumberComplete({
      pageNumber: args.cursor + 1,
      total: args.total,
      lastPageLength: args.pageLength,
      pageSize: PAGE_SIZE,
    });
  }

  /** 记录成功消费一页：`/Find` 只推进页号，绝不按返回条数推进。 */
  function consumePage(cursor: number, pageLength: number, acceptedPages = 1): void {
    if (onlySubscribed.value) {
      fetchedCount += pageLength;
      return;
    }
    fetchedCount += pageLength;
    if (acceptedPages > 0) loadedPageCount = Math.max(loadedPageCount, cursor + acceptedPages);
  }

  /** 列表数据的结构异常（缺总数 / 空页与总数矛盾），不是网络错误，也不是“没有结果”。 */
  function pageDataFailure(code: string): never {
    throw { kind: "parse", message: `aoe2mm:err:${code}`, status: null };
  }

  /**
   * ASC 反向定位**必须**先拿到本次请求的官方总数。
   *
   * 第 89 轮证据：历史缓存里的 total（41107 / 41166）会把窗口算偏 344 / 284 条，
   * 最终请求 41084 / 41143 并拿到空页。因此这里：
   * - 只信任本次 probe 返回、且通过有效性校验的 total；
   * - 不读 `totalBySignature` / 缓存页 total 作为定位依据（它们只用于展示）；
   * - 拿不到可信 total 就抛错，由调用方显示失败状态，绝不退回 DESC 首页伪装“最早”。
   */
  async function ensureCurrentTotalForReverse(): Promise<void> {
    if (totalSnapshot !== null) return;
    const probe = await findMods({
      query: deps.query.value.trim(),
      start: 1,
      count: 1,
      sort: serverSort(),
      order: "DESC",
      tags: effectiveTag.value === null ? [] : [effectiveTag.value],
    });
    const total = probe.totalCount;
    if (!isValidTotalCount(total)) {
      console.warn("[online-list] ASC total invalid", { signature: signatureOf(), total });
      pageDataFailure("online.findMissingTotal");
    }
    // count=1 的探针在 total>0 时必须能取到条目；total=0 时又必须没有条目。
    if ((total > 0 && probe.items.length === 0) || (total === 0 && probe.items.length > 0)) {
      console.warn("[online-list] ASC probe inconsistent", { total, items: probe.items.length });
      pageDataFailure("online.findInconsistentPage");
    }
    totalSnapshot = total;
    totalCount.value = total;
    console.info("[online-list] ASC total verified", {
      signature: signatureOf(),
      sort: serverSort(),
      order: deps.order.value,
      total,
    });
  }

  /**
   * cursor 语义：
   * - `/Find`：服务器页序号（0 起），`start` 永远是页码；
   * - `/Installed`：沿用原来的条目偏移（0 起）。
   */
  async function requestChunk(cursor: number) {
    if (onlySubscribed.value) return installedMods(cursor + 1, PAGE_SIZE);
    const reverse = usesReversePagination();
    if (reverse) {
      await ensureCurrentTotalForReverse();
      if (totalSnapshot === 0) {
        // 官方明确说这个筛选 0 条：不发无意义的深页请求，直接返回合法空结果。
        return {
          totalCount: 0,
          isLoggedOn: true,
          isLoggedOnKnown: true,
          items: [],
          serverCode: null,
          dataAcceptedDespiteCode: false,
          serverMessage: null,
        };
      }
    }
    const pageIndex = Math.max(0, cursor);
    const start = serverStartForPage({
      order: serverOrder(),
      pageIndex,
      pageSize: PAGE_SIZE,
      total: totalSnapshot,
    });
    console.info("[online-list] /Find request", {
      signature: signatureOf(),
      sort: serverSort(),
      order: reverse ? "DESC" : serverOrder(),
      displayOrder: deps.order.value,
      pageIndex,
      start,
      count: PAGE_SIZE,
      total: totalSnapshot,
      totalPages: totalPagesOf(totalSnapshot, PAGE_SIZE),
      reverse,
    });
    const result = await findMods({
      query: deps.query.value.trim(),
      start,
      count: PAGE_SIZE,
      sort: serverSort(),
      // ASC 一律用 DESC 取回同一窗口，再页内反转：页号与 count 绑定。
      order: reverse ? "DESC" : serverOrder(),
      tags: effectiveTag.value === null ? [] : [effectiveTag.value],
    });
    const check = validateFindPage({
      itemsLength: result.items.length,
      total: result.totalCount,
      start,
      pageSize: PAGE_SIZE,
      requireTotal: reverse || pageIndex === 0,
    });
    if (!check.ok) {
      console.warn("[online-list] /Find invalid page", {
        signature: signatureOf(),
        sort: serverSort(),
        start,
        pageIndex,
        count: PAGE_SIZE,
        items: result.items.length,
        total: result.totalCount,
        serverCode: result.serverCode ?? null,
        isLoggedOn: result.isLoggedOn,
        isLoggedOnKnown: result.isLoggedOnKnown ?? null,
        reason: check.reason,
      });
      pageDataFailure("online.findInconsistentPage");
    }
    if (result.dataAcceptedDespiteCode) {
      console.warn("[online-list] /Find accepted non-zero server code", {
        sort: serverSort(),
        order: reverse ? "DESC" : serverOrder(),
        start,
        pageIndex,
        count: PAGE_SIZE,
        items: result.items.length,
        total: result.totalCount,
        serverCode: result.serverCode ?? null,
        isLoggedOn: result.isLoggedOn,
        isLoggedOnKnown: result.isLoggedOnKnown ?? null,
        dataAccepted: true,
      });
    }
    console.info("[online-list] /Find response", {
      sort: serverSort(),
      order: reverse ? "DESC" : serverOrder(),
      start,
      pageIndex,
      count: PAGE_SIZE,
      items: result.items.length,
      total: result.totalCount,
      serverCode: result.serverCode ?? null,
      isLoggedOn: result.isLoggedOn,
      isLoggedOnKnown: result.isLoggedOnKnown ?? null,
      dataAcceptedDespiteCode: result.dataAcceptedDespiteCode === true,
      valid: true,
      empty: result.items.length === 0,
    });
    if (reverse && result.items.length > 0) {
      return { ...result, items: reversePage(result.items) };
    }
    return result;
  }

  /** 当前筛选条件的签名：变了 = 另一个列表（整体替换），没变 = 同一列表（逐条比对） */
  function signatureOf(): string {
    return [
      onlySubscribed.value ? "sub" : "all",
      deps.query.value.trim().toLowerCase(),
      deps.sort.value,
      deps.order.value,
      localEarliest.value ? "local" : "server",
      effectiveTag.value === null ? "" : String(effectiveTag.value),
    ].join("|");
  }

  function updateCachedSizeMap(mods: OnlineMod[], replace: boolean): void {
    const next = replace ? new Map<number, number>() : new Map(cachedSizeByModId.value);
    for (const mod of mods) {
      const size = validSize(mod.fileSize);
      if (size !== null) next.set(mod.modId, size);
    }
    cachedSizeByModId.value = next;
  }

  /**
   * 读缓存并拼成列表。**一次 invoke**（Rust 侧是纯内存查找，微秒级）。
   *
   * `cursor` 语义与 `requestChunk` 一致：`/Find` 是服务器页序号（0 起），
   * `/Installed` 沿用条目偏移。缓存 key 的 `start` 对 `/Find` 就是页码，因此
   * 第 N 个缓存页永远等于第 N 个服务器页，不受页内实际条数影响。
   */
  async function loadCachePages(fromCursor = 0, allowStale = false): Promise<{
    hit: boolean;
    items: OnlineMod[];
    rawCount: number;
    /** 本次命中里第一页的原始条数：后台刷新只能替换这一页，不能吞掉后续缓存页 */
    firstRawCount: number;
    /** 连续命中的缓存页数（`/Find` 用它推进服务器页号，不用条数猜） */
    acceptedPages: number;
    /** 本次命中第一页对应的服务器页码（`/Find`；`/Installed` 为 0） */
    firstPageNumber: number;
    complete: boolean;
    savedAtMs: number;
    total: number | null;
  }> {
    const installed = onlySubscribed.value;
    const reverse = usesReversePagination();
    try {
      let pages: Awaited<ReturnType<typeof readCachedPages>> = [];
      if (installed) {
        // 已订阅：走 /Installed 专用 key（installed|start|count），绝不掺搜索 / 排序 / 分类，
        // 否则 key 与 online_installed 写入时不一致，永远读不到自己写的缓存。
        pages = await readInstalledPages({
          start: fromCursor + 1,
          count: PAGE_SIZE,
          maxPages: INSTALLED_CACHE_PAGE_LIMIT,
        });
      } else if (reverse) {
        // ASC 反向定位只认本次已校验的 totalSnapshot。缓存页里的 total 可能是旧快照
        // （第 89 轮：41107 / 41166），绝不能拿来算 start。
        const knownTotal = totalSnapshot;
        if (knownTotal === null || knownTotal <= 0) {
          return {
            hit: false, items: [], rawCount: 0, firstRawCount: 0, acceptedPages: 0,
            firstPageNumber: 0, complete: false, savedAtMs: 0, total: null,
          };
        }
        const starts: number[] = [];
        for (let i = 0; i < CACHE_PAGE_LIMIT; i += 1) {
          const pageIndex = fromCursor + i;
          if (pageIndex * PAGE_SIZE >= knownTotal) break;
          const start = serverStartForPage({
            order: "ASC",
            pageIndex,
            pageSize: PAGE_SIZE,
            total: knownTotal,
          });
          if (starts.includes(start) || start <= 0) break;
          starts.push(start);
        }
        for (const start of starts) {
          const group = await readCachedPages({
            query: deps.query.value.trim(),
            start,
            count: PAGE_SIZE,
            sort: serverSort(),
            order: "DESC",
            tags: effectiveTag.value === null ? [] : [effectiveTag.value],
            maxPages: 1,
          });
          // 缺一页就停止：跳页继续拼会把不连续的窗口伪装成连续历史。
          if (!group.length) break;
          pages.push(...group);
        }
      } else {
        pages = await readCachedPages({
          query: deps.query.value.trim(),
          start: fromCursor + 1,
          count: PAGE_SIZE,
          sort: serverSort(),
          order: serverOrder(),
          tags: effectiveTag.value === null ? [] : [effectiveTag.value],
          maxPages: CACHE_PAGE_LIMIT,
        });
      }

      const firstSavedAt = pages[0]?.savedAtMs ?? 0;
      if (fromCursor === 0) listCacheAnchorMs = firstSavedAt;
      const anchor = fromCursor === 0 ? firstSavedAt : listCacheAnchorMs;

      const merged: OnlineMod[] = [];
      let total: number | null = null;
      let rawCount = 0;
      let firstRawCount = 0;
      let lastPageLength = 0;
      let savedAtMs = 0;
      let acceptedPages = 0;
      for (const page of pages) {
        // 空页但没有明确的 total=0：第 90 轮之前的异常空响应可能曾落盘（如 41084/41143），
        // 绝不能再被当成可信缓存命中，否则会再次出现“空白却显示缓存已加载”。
        if (page.items.length === 0 && page.totalCount !== 0) {
          console.warn("[online-list] ignore invalid cached page", {
            start: page.start,
            items: 0,
            total: page.totalCount,
          });
          break;
        }
        // 不同批次（隔了几小时/几天）的页绝不拼进同一列表：边界会错位、条目会漏。
        // 滚动续页例外：key 已包含排序/查询/页码，命中即可先展示，随后后台刷新该页。
        if (!allowStale && anchor && page.savedAtMs && !cachePageInBatch(anchor, page.savedAtMs, CACHE_BATCH_TOLERANCE_MS)) {
          break;
        }
        if (!savedAtMs && page.savedAtMs) savedAtMs = page.savedAtMs;
        if (total === null && page.totalCount !== null) total = page.totalCount;
        const pageItems = reverse ? reversePage(page.items as unknown as OnlineMod[]) : (page.items as unknown as OnlineMod[]);
        for (const mod of pageItems) {
          if (typeof mod?.modId !== "number") continue;
          if (installed && !exceedsTagFilter(mod)) continue;
          if (!merged.some((seen) => seen.modId === mod.modId)) merged.push(mod);
        }
        rawCount += page.items.length;
        if (acceptedPages === 0) firstRawCount = page.items.length;
        lastPageLength = page.items.length;
        acceptedPages += 1;
        if (installed && page.items.length < PAGE_SIZE) break;
      }
      updateCachedSizeMap(merged, fromCursor === 0);
      const effectiveTotal = reverse ? totalSnapshot : total;
      if (effectiveTotal !== null) totalCount.value = effectiveTotal;
      let complete = false;
      if (acceptedPages > 0) {
        if (installed) {
          complete = isPageComplete({
            fetchedCount: fromCursor + rawCount,
            total: effectiveTotal,
            lastPageLength,
            pageSize: PAGE_SIZE,
          });
        } else {
          complete = isPageNumberComplete({
            pageNumber: fromCursor + acceptedPages,
            total: effectiveTotal,
            lastPageLength,
            pageSize: PAGE_SIZE,
          });
        }
      }
      // hit = 这个 key 在缓存里真实存在（哪怕结果是 0 条）
      return {
        hit: acceptedPages > 0,
        items: merged,
        rawCount,
        firstRawCount,
        acceptedPages,
        firstPageNumber: acceptedPages > 0 && !installed ? pages[0].start : 0,
        complete,
        savedAtMs,
        total: effectiveTotal,
      };
    } catch {
      if (fromCursor === 0) cachedSizeByModId.value = new Map();
      return {
        hit: false, items: [], rawCount: 0, firstRawCount: 0, acceptedPages: 0,
        firstPageNumber: 0, complete: false, savedAtMs: 0, total: null,
      };
    }
  }

  /**
   * 把数据写进列表，两种模式：
   * - merge：同一筛选的静默刷新 / 翻页 → 逐条比对，只有真变的卡片被 patch，新条目追加；
   * - replace：换了筛选（分类 / 搜索 / 排序 / 来源 / 收藏）→ 整体替换，但**复用已存在的对象**，
   *   一次赋值完成，中间不出现空白帧，selected 引用也不失效（详情面板不闪）。
   */
  function applyList(next: OnlineMod[], mode: "merge" | "replace"): void {
    if (mode === "replace") {
      const existing = new Map(items.value.map((mod) => [mod.modId, mod]));
      const reused = next.map((fresh) => {
        const current = existing.get(fresh.modId);
        if (!current) return fresh;
        patchIfChanged(current, fresh);
        return current;
      });
      items.value = reused;
      // 选中项必须属于新列表：换了分类还对着一张不存在的卡片，详情面板就会挂错模组
      const kept = selection.selected.value
        ? reused.find((m) => m.modId === selection.selected.value?.modId) ?? null
        : null;
      selection.select(kept);
      deps.hydrateList(items.value);
      return;
    }
    const existing = new Map(items.value.map((mod) => [mod.modId, mod]));
    const appended: OnlineMod[] = [];
    for (const fresh of next) {
      const current = existing.get(fresh.modId);
      if (!current) {
        appended.push(fresh);
        continue;
      }
      patchIfChanged(current, fresh);
    }
    if (appended.length) {
      // 名称排序可以本地定位插入点；日期 / 热度类排序的列表项没有对应字段
      // （第 87 轮实测 lastUpdate / createDate 在列表项 0/5,924），只能按服务端页序追加，
      // 刷新则整页 replace，绝不把新条目瞎塞到末尾冒充正确顺序。
      const comparator = comparatorForSort(deps.sort.value, resolveServerOrder(deps.sort.value, deps.order.value));
      if (comparator) {
        items.value = [...items.value, ...appended].sort(comparator);
      } else {
        items.value = [...items.value, ...appended];
      }
    }
    deps.hydrateList(items.value);
  }

  /**
   * 用服务器返回的某一页替换/更新已显示页，同时保留其他页与滚动位置。
   *
   * 不能复用 applyList(..., "merge")：那样新条目会被追加到末尾，page 2 的新 Mod 会跑到
   * 第 100 条之后。这里按 offset 播种新页，再把旧页里不在本页的条目接回后面。
   */
  function applyPageAtOffset(next: OnlineMod[], offset: number, oldCount: number): void {
    const existing = new Map(items.value.map((mod) => [mod.modId, mod]));
    const page = next.map((fresh) => {
      const current = existing.get(fresh.modId);
      if (!current) return fresh;
      patchIfChanged(current, fresh);
      return current;
    });
    const pageIds = new Set(page.map((mod) => mod.modId));
    const end = offset + Math.max(0, oldCount);
    const rest = items.value.filter(
      (mod, index) => (index < offset || index >= end) && !pageIds.has(mod.modId),
    );
    const at = Math.max(0, Math.min(rest.length, offset));
    const rebuilt = [...rest.slice(0, at), ...page, ...rest.slice(at)];
    const unchanged =
      rebuilt.length === items.value.length &&
      rebuilt.every((mod, index) => mod === items.value[index]);
    if (unchanged) return;
    items.value = rebuilt;
    const kept = selection.selected.value
      ? rebuilt.find((mod) => mod.modId === selection.selected.value?.modId) ?? null
      : null;
    selection.select(kept);
    deps.hydrateList(rebuilt);
  }

  /**
   * 换筛选时把滚动容器归零（在替换数据之前调用）。
   * 新分类的卡片数量/高度都不同，等 applyList 之后再让浏览器纠正会导致「先弹顶再乱窜」。
   */
  function resetScrollToTop(): void {
    savedScrollTop = 0;
    const el = scrollEl.value;
    if (el) el.scrollTop = 0;
  }

  /** 响应结构类错误（缺字段 / 空页与总数矛盾），与断网、401 分开处理。 */
  function isPageDataError(e: unknown): boolean {
    return isApiFailure(e) && (e.kind === "parse" || e.kind === "invalid" || e.kind === "server");
  }

  /**
   * reload 失败的统一状态出口。
   * 只有这里显式给出失败文案；成功路径（包括合法空结果）不会再被它覆盖。
   */
  function reportReloadFailure(e: unknown): void {
    const retrySeconds = retryAfterSecsOf(e);
    if (retrySeconds !== null) {
      rateLimitedUntilMs = Date.now() + retrySeconds * 1000;
      if (!items.value.length) errorRaw.value = rawMessageOf(e);
      setStatusMessageKey("statusbar.rateLimited", { seconds: retrySeconds });
    } else if (isUnauthenticatedError(e)) {
      if (!items.value.length) errorRaw.value = rawMessageOf(e);
      setStatusMessageKey("statusbar.offlineHint");
      deps.onUnauthorized(e, rawMessageOf(e));
    } else if (isNetworkFailure(e)) {
      noCacheOffline.value = !items.value.length;
      errorRaw.value = null;
      setStatusMessageKey("statusbar.networkDownHint");
      deps.onNetworkInterrupted?.();
    } else if (isPageDataError(e)) {
      if (!items.value.length) errorRaw.value = rawMessageOf(e);
      setStatusMessageKey("statusbar.refreshFailed");
    } else {
      if (!items.value.length) errorRaw.value = rawMessageOf(e);
      setStatusMessageKey("statusbar.offlineHint");
    }
    loading.value = false;
    loadingMore.value = false;
  }

  /**
   * 列表加载唯一入口（官方搜索专用）。
   *
   * 规则（第 90 轮修正）：
   * 1. 先查缓存并立即渲染（缓存作为即时占位）；ASC 必须先 probe 本次 total 才能定位缓存窗口；
   * 2. 排序/方向变化、用户手动刷新、缓存超过 24h、已订阅过期 → 必须走官方首屏；
   * 3. ASC 反向定位前必须探测**本次**官方 total，旧缓存 total 只用于展示，不参与定位；
   * 4. 异常空响应 / 缺字段 / 空页与 total 矛盾 → 保留已有列表、标记刷新失败，绝不写入成功态；
   * 5. 换筛选时强制 scrollTop = 0，避免列表高度变化让滚动条乱窜；
   * 6. 收藏视图完全不发网络请求。
   */
  /**
   * 发布时间本地取页（最新 / 最早两个方向）：不读 `online_cache`，不调 `/Find`，不调详情。
   * 只使用索引里 create_date 有效的条目；方向由 `order` 直接交给索引排序。
   */
  async function loadLocalCreateDatePage(offset: number): Promise<IndexSearchResult> {
    return listIndexByCreateDate({
      query: deps.query.value.trim(),
      offset,
      limit: PAGE_SIZE,
      order: deps.order.value,
      tag: effectiveTag.value,
    });
  }

  function applyLocalCreateDatePage(result: IndexSearchResult, replace: boolean): void {
    createDateCoverage.value = result.createDateCoverage ?? 0;
    createDateBackfillComplete.value = result.createDateBackfillComplete === true;
    createDateBackfillRunning.value = result.createDateBackfillRunning === true;
    totalCount.value = result.total;
    applyList(result.items, replace ? "replace" : "merge");
    deps.syncImages(visibleOfficialItems.value);
  }

  /**
   * 发布时间（最新 / 最早）首屏：只读本地索引。
   *
   * 返回 true = 本地链路已处理（含真实错误，已在 errorRaw / 状态栏说明）；
   * 返回 false = 索引不可用（开关默认关闭），调用方必须退回缓存 + 服务器链路，
   * 否则「发布时间」在索引关闭时会直接空白。
   */
  async function reloadLocalCreateDate(mySeq: number): Promise<boolean> {
    loading.value = true;
    errorRaw.value = null;
    moreErrorRaw.value = null;
    noCacheOffline.value = false;
    // 新一轮列表生成开始：作废上一代遗留的“加载更多”指示。
    // 上一代在途的翻页请求返回时会按 mySeq 过期判定丢弃，不得保留其 loadingMore。
    loadingMore.value = false;
    fetchedCount = 0;
    totalSnapshot = null;
    listCacheAnchorMs = 0;
    listSignature = signatureOf();
    try {
      const result = await loadLocalCreateDatePage(0);
      if (mySeq !== seq) return true;
      applyLocalCreateDatePage(result, true);
      fetchedCount = result.items.length;
      hasMore.value = fetchedCount < result.total;
      setStatusMessageKey(
        result.total === 0 ? "statusbar.emptyResult" : "statusbar.cacheLoaded",
      );
      return true;
    } catch (e) {
      if (isIndexDisabledError(e)) {
        // 索引被关：不当作列表错误，交回调用方走服务器链路
        indexUnavailable.value = true;
        errorRaw.value = null;
        return false;
      }
      errorRaw.value = rawMessageOf(e);
      applyList([], "replace");
      hasMore.value = false;
      setStatusMessageKey("statusbar.refreshFailed");
      return true;
    } finally {
      loading.value = false;
    }
  }

  /** 最早发布本地翻页：只读索引，失败不前进 offset。 */
  async function loadMoreLocalCreateDate(): Promise<void> {
    if (loading.value || loadingMore.value || !hasMore.value) return;
    // 以当前列表生成号作为本次翻页的所有权凭证：过期请求既不能写入列表数据，
    // 也不能清除新一代已经点亮的 loadingMore。
    const mySeq = seq;
    loadingMore.value = true;
    moreErrorRaw.value = null;
    try {
      const result = await loadLocalCreateDatePage(fetchedCount);
      if (mySeq !== seq) return;
      if (result.items.length === 0) {
        hasMore.value = false;
        return;
      }
      applyLocalCreateDatePage(result, false);
      fetchedCount += result.items.length;
      totalCount.value = result.total;
      hasMore.value = fetchedCount < result.total;
    } catch (e) {
      if (mySeq === seq) {
        moreErrorRaw.value = rawMessageOf(e);
        setStatusMessageKey("statusbar.refreshFailed");
      }
    } finally {
      if (mySeq === seq) loadingMore.value = false;
    }
  }

  /** 后台刷新一页的通用前置检查：不阻塞 UI，不覆盖别的筛选，不重复发同一页。 */
  function backgroundRefreshBlocked(
    signature: string,
    offset: number,
    minGapMs = USER_MIN_GAP_MS,
    force = false,
  ): boolean {
    if (refreshingPages.has(`${signature}|${offset}`)) return true;
    // 同一签名的首屏/翻页正在飞：不叠加第二个请求
    if (fetchSignature === signature) return true;
    if (onlySubscribed.value && sessionPhase.value !== "online") return true;
    if (isNetworkError.value) return true;
    if (Date.now() < rateLimitedUntilMs) return true;
    if (force) return false;
    const lastFetch = lastFetchMsBySignature.get(signature) ?? 0;
    if (Date.now() - lastFetch < minGapMs) return true;
    return false;
  }

  /**
   * 缓存首屏显示后，后台刷新第 1 页。
   * 只更新首屏与缓存对应页，不把已加载的后续页清空，不改变 loading / 滚动位置。
   */
  async function refreshFirstPageInBackground(
    mySeq: number,
    signature: string,
    oldCount: number,
    force = false,
  ): Promise<void> {
    if (mySeq !== seq || backgroundRefreshBlocked(signature, 0, USER_MIN_GAP_MS, force)) return;
    const generation = refreshGeneration;
    refreshingPages.add(`${signature}|0`);
    lastFetchMsBySignature.set(signature, Date.now());
    setStatusMessageKey("statusbar.refreshing");
    try {
      const result = await requestChunk(0);
      if (mySeq !== seq || generation !== refreshGeneration) return;
      if (result.totalCount !== null) {
        totalCount.value = result.totalCount;
        if (totalSnapshot === null) totalSnapshot = result.totalCount;
      }
      const usableItems = onlySubscribed.value
        ? result.items.filter(exceedsTagFilter)
        : result.items;
      if (!usableItems.length) {
        if (result.totalCount === 0) {
          applyList([], "replace");
          hasMore.value = false;
          errorRaw.value = null;
          noCacheOffline.value = false;
          setStatusMessageKey("statusbar.emptyResult");
          deps.syncImages(visibleOfficialItems.value);
        }
        return;
      }
      applyPageAtOffset(usableItems, 0, oldCount);
      errorRaw.value = null;
      noCacheOffline.value = false;
      setStatusMessageKey("statusbar.freshAt", { time: clockText(Date.now()) });
      deps.syncImages(visibleOfficialItems.value);
      console.info("[online-list] background first page refreshed", {
        signature,
        items: usableItems.length,
      });
    } catch (e) {
      if (mySeq === seq) {
        // 缓存继续保留；只记录状态，不把列表清空、不进入整屏 loading。
        reportReloadFailure(e);
        console.warn("[online-list] background first page failed", {
          signature,
          kind: isApiFailure(e) ? e.kind : "unknown",
        });
      }
    } finally {
      refreshingPages.delete(`${signature}|0`);
    }
  }

  /**
   * 滚动命中缓存页后，后台刷新同一页。成功时原位替换该页，保留前后页与滚动位置；
   * 失败只记录状态，缓存页继续显示。
   */
  async function refreshPageInBackground(
    mySeq: number,
    signature: string,
    requestCursor: number,
    uiOffset: number,
    oldCount: number,
  ): Promise<void> {
    if (mySeq !== seq || backgroundRefreshBlocked(signature, requestCursor, MIN_LOAD_MORE_GAP_MS)) return;
    const generation = refreshGeneration;
    refreshingPages.add(`${signature}|${requestCursor}`);
    lastFetchMsBySignature.set(signature, Date.now());
    setStatusMessageKey("statusbar.refreshing");
    try {
      const result = await requestChunk(requestCursor);
      if (mySeq !== seq || generation !== refreshGeneration) return;
      if (result.totalCount !== null) {
        totalCount.value = result.totalCount;
        if (totalSnapshot === null) totalSnapshot = result.totalCount;
      }
      if (!result.items.length) return;
      const usableItems = onlySubscribed.value
        ? result.items.filter(exceedsTagFilter)
        : result.items;
      if (!usableItems.length) return;
      applyPageAtOffset(usableItems, uiOffset, oldCount);
      errorRaw.value = null;
      noCacheOffline.value = false;
      setStatusMessageKey("statusbar.freshAt", { time: clockText(Date.now()) });
      deps.syncImages(visibleOfficialItems.value);
      console.info("[online-list] background page refreshed", {
        signature,
        requestCursor,
        uiOffset,
        items: usableItems.length,
      });
    } catch (e) {
      if (mySeq === seq) {
        setStatusMessageKey("statusbar.refreshFailed");
        console.warn("[online-list] background page failed; cache kept", {
          signature,
          requestCursor,
          uiOffset,
          kind: isApiFailure(e) ? e.kind : "unknown",
        });
      }
    } finally {
      refreshingPages.delete(`${signature}|${requestCursor}`);
    }
  }

  async function reload(forceNetwork = false): Promise<void> {
    seq += 1;
    refreshGeneration += 1;
    // 手动刷新：给索引一次重新尝试的机会（用户可能刚在设置里打开开关）
    if (forceNetwork && deps.sort.value === "createDate") indexUnavailable.value = false;
    const mySeq = seq;
    let signature = signatureOf();
    const sortKey = `${deps.sort.value}|${deps.order.value}`;
    const sortChanged = sortKey !== lastLoadedSortKey;
    lastLoadedSortKey = sortKey;

    // 发布时间（最新 / 最早）：只读本地索引，不读 online_cache、不发 /Find。
    // 必须在任何缓存 / 反向分页 / 服务器探针之前分流，否则会先打出一次官方请求。
    if (localEarliest.value) {
      if (sortChanged && items.value.length) applyList([], "replace");
      if (await reloadLocalCreateDate(mySeq)) {
        if (mySeq === seq) loadedSignature.value = signature;
        return;
      }
      // 索引不可用（开关默认关闭 / 后端拒绝）：退回下面的缓存 + 服务器链路（旧行为）。
      // 清掉签名，让服务器首屏按“换列表”整体替换，避免和本地尝试留下的分页状态混在一起。
      if (mySeq !== seq) return;
      listSignature = "";
      // 数据源已切回服务器：签名里的 local 标记也要跟着改，否则 loadedSignature 与实际不符
      signature = signatureOf();
    }
    const mode: "merge" | "replace" = signature === listSignature ? "merge" : "replace";
    const reverse = usesReversePagination();

    // 换筛选：先归零（在替换数据之前，避免高度变化导致跳动）
    if (mode === "replace") {
      resetScrollToTop();
      fetchedCount = 0;
      loadedPageCount = 0;
      totalSnapshot = null;
      listCacheAnchorMs = 0;
    }
    // ASC 每次重建都必须重新探测官方 total；旧 total 只允许用于展示，绝不能用于定位。
    if (reverse) totalSnapshot = null;
    // 排序切换后，上一种排序的卡片不能继续冒充新排序的结果。
    if (sortChanged && items.value.length) applyList([], "replace");

    let cached = {
      hit: false,
      items: [] as OnlineMod[],
      rawCount: 0,
      firstRawCount: 0,
      acceptedPages: 0,
      firstPageNumber: 0,
      complete: false,
      savedAtMs: 0,
      total: null as number | null,
    };

    // 本地搜索不再掺入官方列表——两条搜索链路彻底分开，这里只管官方（缓存 → /Find）
    if (reverse) {
      // ASC 没有可信 total 就定位不了缓存窗口；断网/离线时连探针都不发，
      // 直接给出失败提示，绝不退回旧排序或伪造“最早”。
      if (isNetworkError.value && !forceNetwork) {
        loading.value = false;
        hasMore.value = false;
        noCacheOffline.value = !items.value.length;
        setStatusMessageKey("statusbar.networkDownHint");
        return;
      }
      loading.value = items.value.length === 0;
      setStatusMessageKey("statusbar.fetching");
      try {
        await ensureCurrentTotalForReverse();
      } catch (e) {
        if (mySeq === seq) {
          console.warn("[online-list] ASC total probe failed", { signature });
          reportReloadFailure(e);
        }
        return;
      }
      if (mySeq !== seq) return;
    }

    cached = await loadCachePages(0);
    if (mySeq !== seq) return;

    // 已订阅用更短的过期阈值（10 分钟），其余列表仍是 24 小时
    const ttl = onlySubscribed.value ? INSTALLED_STALE_MS : CACHE_STALE_MS;
    const cacheAge = cached.savedAtMs ? Date.now() - cached.savedAtMs : Number.MAX_SAFE_INTEGER;
    const lastFetch = lastFetchMsBySignature.get(signature) ?? 0;
    const sinceFetch = Date.now() - lastFetch;
    const expired = cacheAge >= ttl;

    if (cached.hit) {
      // ① 命中缓存：立刻渲染（哪怕合法空结果）
      noCacheOffline.value = false;
      listSignature = signature;
      applyList(cached.items, mode);
      // 缓存里可能一次读出多页：`/Find` 按“页数”推进，`/Installed` 才按原始条数。
      if (onlySubscribed.value) {
        fetchedCount = mode === "replace" || expired || forceNetwork || sortChanged
          ? cached.rawCount
          : Math.max(fetchedCount, cached.rawCount);
      } else {
        loadedPageCount = mode === "replace" || expired || forceNetwork || sortChanged
          ? cached.acceptedPages
          : Math.max(loadedPageCount, cached.acceptedPages);
        fetchedCount += cached.rawCount;
      }
      if (cached.total !== null) totalCount.value = cached.total;
      hasMore.value = !cached.complete;
      loadedSignature.value = signature;
      errorRaw.value = null;
      loading.value = false;
      loadingMore.value = false;
      setStatusMessageKey(
        cached.items.length === 0 && cached.total === 0 ? "statusbar.emptyResult" : "statusbar.cacheLoaded",
      );
      deps.syncImages(visibleOfficialItems.value);
      // 过期或手动强制刷新时，旧缓存里的缺失大小不继续作为补充来源，等待本次响应结果。
      if (expired || forceNetwork) cachedSizeByModId.value = new Map();
      console.info("[online-list] cache hit", {
        signature,
        sort: deps.sort.value,
        order: deps.order.value,
        items: cached.items.length,
        rawCount: cached.rawCount,
        total: cached.total,
        savedAtMs: cached.savedAtMs,
        ageMs: cacheAge === Number.MAX_SAFE_INTEGER ? null : cacheAge,
        fresh: !expired,
        sortChanged,
        forceNetwork,
      });
    } else {
      // ② 从未缓存过
      listSignature = signature;
      fetchedCount = 0;
      loadedPageCount = 0;
      hasMore.value = true;
      // 已知断网：一个请求都不发，直接给友好提示（避免终端满屏 Dns Failed）
      if (isNetworkError.value && !forceNetwork) {
        items.value = [];
        loading.value = false;
        noCacheOffline.value = true;
        setStatusMessageKey("statusbar.networkDownHint");
        return;
      }
      noCacheOffline.value = false;
      loading.value = items.value.length === 0;
      console.info("[online-list] cache miss", { signature, sort: deps.sort.value, order: deps.order.value });
    }

    if (cached.hit && !forceNetwork) {
      // 命中缓存先显示，绝不再阻塞等待 /Find；过期只影响后台刷新策略。
      loading.value = false;
      void refreshFirstPageInBackground(mySeq, signature, cached.firstRawCount);
      console.info("[online-list] cache shown; background refresh scheduled", {
        signature,
        savedAtMs: cached.savedAtMs,
        expired,
      });
      return;
    }

    // 同一筛选连点：2 秒内不重复请求；排序切换和顶栏手动刷新是明确的新意图，
    // 不受该闸门限制（同签名在飞请求仍由下面的单飞检查拦住）。
    if (!sortChanged && !forceNetwork && sinceFetch < USER_MIN_GAP_MS) {
      loading.value = false;
      return;
    }

    // 429 冷却：严格等 Retry-After，期间不发请求，也不假装列表已刷新
    if (Date.now() < rateLimitedUntilMs) {
      loading.value = false;
      setStatusMessageKey("statusbar.rateLimited", {
        seconds: Math.max(1, Math.ceil((rateLimitedUntilMs - Date.now()) / 1000)),
      });
      return;
    }

    // 已订阅列表是账号态功能；公开 /Find 不受登录态影响，必须继续放行。
    if (onlySubscribed.value && sessionPhase.value !== "online") {
      loading.value = false;
      noCacheOffline.value = !items.value.length;
      setStatusMessageKey("statusbar.offlineHint");
      return;
    }

    // 已知断网：不再撞墙，继续展示缓存
    if (isNetworkError.value && !forceNetwork) {
      loading.value = false;
      hasMore.value = false;
      noCacheOffline.value = !items.value.length;
      setStatusMessageKey("statusbar.networkDownHint");
      return;
    }

    // 同一筛选已经有一个请求在飞：绝不叠加；排序切换 / 手动强刷允许新请求，旧响应由 seq 丢弃。
    if (!sortChanged && !forceNetwork && fetchSignature === signature) {
      loading.value = false;
      return;
    }

    /**
     * 从 offset 0 重新取 = 这次响应代表整个列表，必须 replace（清掉旧的半截数据）。
     * 过期缓存、手动刷新、排序切换都走这条路：首屏永远是最新结果。
     */
    const replaceOnFirst = nextCursor() === 0 || expired || forceNetwork || sortChanged;
    if (replaceOnFirst) {
      fetchedCount = 0;
      loadedPageCount = 0;
      if (!reverse) totalSnapshot = null;
      // 新批次锚点 = 现在：此前写下的旧缓存页不得混进新列表
      listCacheAnchorMs = Date.now();
      hasMore.value = true;
    }
    fetchSignature = signature;
    fetchToken += 1;
    const myFetchToken = fetchToken;
    lastFetchMsBySignature.set(signature, Date.now());
    setStatusMessageKey(cached.hit ? "statusbar.refreshing" : "statusbar.fetching");
    try {
      const cursor = nextCursor();
      const result = await requestChunk(cursor);
      if (mySeq !== seq) return;
      if (result.totalCount !== null) {
        totalCount.value = result.totalCount;
        if (totalSnapshot === null) totalSnapshot = result.totalCount;
      }
      consumePage(cursor, result.items.length);
      const effectiveTotal = reverse ? totalSnapshot : (totalSnapshot ?? result.totalCount);
      loadedSignature.value = signature;
      const usableItems = onlySubscribed.value
        ? result.items.filter(exceedsTagFilter)
        : result.items;

      if (!usableItems.length) {
        // 只有“通过结构校验的合法空结果”才会走到这里：清空旧缓存并明确显示空，
        // 异常空响应在 requestChunk 里已经抛错，绝不会被当成刷新成功。
        applyList([], replaceOnFirst ? "replace" : "merge");
        hasMore.value = false;
        errorRaw.value = null;
        noCacheOffline.value = false;
        setStatusMessageKey("statusbar.emptyResult");
        deps.syncImages(visibleOfficialItems.value);
        console.info("[online-list] valid empty result", {
          signature,
          sort: deps.sort.value,
          order: deps.order.value,
          total: result.totalCount,
        });
        return;
      }

      hasMore.value = !pageComplete({
        cursor,
        pageLength: result.items.length,
        total: effectiveTotal,
      });
      applyList(usableItems, replaceOnFirst ? "replace" : "merge");
      errorRaw.value = null;
      noCacheOffline.value = false;
      setStatusMessageKey("statusbar.freshAt", { time: clockText(Date.now()) });
      deps.syncImages(visibleOfficialItems.value);
      console.info("[online-list] refresh success", {
        signature,
        sort: deps.sort.value,
        order: deps.order.value,
        items: usableItems.length,
        fetchedCount,
        total: effectiveTotal,
        hasMore: hasMore.value,
      });
    } catch (e) {
      if (mySeq === seq) {
        console.warn("[online-list] refresh failed", {
          signature,
          sort: deps.sort.value,
          order: deps.order.value,
          kind: isApiFailure(e) ? e.kind : "unknown",
        });
        reportReloadFailure(e);
        // 重建失败：列表还是旧缓存，offset 必须回到旧缓存的真实条数，
        // 否则下一次 loadMore 会从 0 重读同一批，页序被搅乱。
        if (replaceOnFirst && loadedPageCount === 0 && fetchedCount === 0 && items.value.length) {
          if (onlySubscribed.value) {
            fetchedCount = cached.rawCount;
          } else {
            loadedPageCount = cached.acceptedPages;
            fetchedCount = cached.rawCount;
          }
          hasMore.value = !cached.complete;
        }
      }
    } finally {
      if (mySeq === seq) loading.value = false;
      if (fetchToken === myFetchToken && fetchSignature === signature) fetchSignature = null;
    }
  }

  /** 滚动到底部：追加下一批（同样缓存优先，只显示底部小 spinner，绝不整屏转圈） */
  async function loadMore(): Promise<void> {
    if (loading.value || loadingMore.value || !hasMore.value) return;
    // 收藏视图纯本地：不翻页、不发请求
    if (error.value || !items.value.length) return;
    if (localEarliest.value) {
      await loadMoreLocalCreateDate();
      return;
    }
    // 连续滚轮 / 惯性滚动：两次加载之间至少间隔 900ms
    const now = Date.now();
    if (now - lastLoadMoreMs < MIN_LOAD_MORE_GAP_MS) return;
    lastLoadMoreMs = now;
    const mySeq = seq;

    // 缓存里还有下一页就直接用，不碰网络。
    // `/Find` 的 cursor 是服务器页序号；页内 10/12/15 条都不会让下一页跳页。
    // 续页允许旧批次缓存：key 已精确包含排序/查询/页码，先显示再后台刷新该页。
    const cursor = nextCursor();
    const cached = await loadCachePages(cursor, true);
    if (mySeq !== seq) return;
    if (cached.hit && cached.acceptedPages > 0 && cached.rawCount > 0) {
      const before = items.value.length;
      applyList(cached.items, "merge");
      const uiOffset = before;
      consumePage(cursor, cached.rawCount, cached.acceptedPages);
      hasMore.value = !cached.complete;
      const reloadCursor = cached.firstPageNumber > 0 ? cached.firstPageNumber - 1 : cursor;
      console.info("[online-list] cache page accepted; cursor advanced", {
        sort: deps.sort.value,
        order: deps.order.value,
        requestCursor: cursor,
        reloadCursor,
        acceptedPages: cached.acceptedPages,
        rawCount: cached.rawCount,
        items: cached.items.length,
        complete: cached.complete,
      });
      // 不等待网络：缓存页先上屏，后台再刷新同一页。
      void refreshPageInBackground(mySeq, signatureOf(), reloadCursor, uiOffset, cached.firstRawCount);
      if (items.value.length > before) {
        deps.syncImages(visibleOfficialItems.value);
        return;
      }
      return;
    } else if (cached.hit) {
      // 这一页在缓存里确实是空的：真到底了，不要再打网络
      hasMore.value = false;
      return;
    }

    // 已订阅续页需要登录；公开 /Find 未登录也可继续翻页。
    if (onlySubscribed.value && sessionPhase.value !== "online") {
      hasMore.value = false;
      setStatusMessageKey("statusbar.offlineHint");
      return;
    }
    // 已知断网：不再尝试翻页（否则滑动一次就多一条 DNS 报错）
    if (isNetworkError.value) {
      hasMore.value = false;
      return;
    }
    // 429 冷却：不发请求，保留当前列表，底部给提示
    if (Date.now() < rateLimitedUntilMs) {
      setStatusMessageKey("statusbar.rateLimited", {
        seconds: Math.max(1, Math.ceil((rateLimitedUntilMs - Date.now()) / 1000)),
      });
      return;
    }

    loadingMore.value = true;
    moreErrorRaw.value = null;
    try {
      let guard = 0;
      while (mySeq === seq && hasMore.value && guard < 3) {
        guard += 1;
        const pageCursor = nextCursor();
        const result = await requestChunk(pageCursor);
        if (mySeq !== seq) return;
        if (result.totalCount !== null) {
          totalCount.value = result.totalCount;
          // totalSnapshot 一旦确定就不再改写：翻页中途 total 变化时，
          // 让窗口保持稳定，宁可少一条也不重复/漏条（下次重建再校正）。
          if (totalSnapshot === null) totalSnapshot = result.totalCount;
        }
        if (result.items.length === 0) {
          hasMore.value = false;
          break;
        }
        consumePage(pageCursor, result.items.length);
        const effectiveTotal = totalSnapshot ?? result.totalCount;
        const fetchedAll = pageComplete({
          cursor: pageCursor,
          pageLength: result.items.length,
          total: effectiveTotal,
        });
        console.info("[online-list] page accepted; cursor advanced", {
          sort: serverSort(),
          order: deps.order.value,
          pageCursor,
          pageNumber: pageCursor + 1,
          loadedPageCount,
          items: result.items.length,
          total: effectiveTotal,
          serverCode: result.serverCode ?? null,
          isLoggedOn: result.isLoggedOn,
          isLoggedOnKnown: result.isLoggedOnKnown ?? null,
          acceptedWithNonzeroCode: result.dataAcceptedDespiteCode === true,
          fetchedAll,
        });
        const usableItems = onlySubscribed.value
          ? result.items.filter(exceedsTagFilter)
          : result.items;
        const before = items.value.length;
        applyList(usableItems, "merge");
        if (items.value.length > before) {
          // 已追加新卡片：下一批交给滚动事件 / keepFilling，不在这里连发
          hasMore.value = !fetchedAll;
          break;
        }
        // 服务端忽略了 start / 全部重复：没有新条目就停止翻页，避免无限请求
        hasMore.value = false;
        break;
      }
      deps.syncImages(visibleOfficialItems.value);
    } catch (e) {
      if (mySeq === seq) {
        const retrySeconds = retryAfterSecsOf(e);
        if (retrySeconds !== null) {
          rateLimitedUntilMs = Date.now() + retrySeconds * 1000;
          setStatusMessageKey("statusbar.rateLimited", { seconds: retrySeconds });
        } else {
          moreErrorRaw.value = rawMessageOf(e);
          setStatusMessageKey("statusbar.refreshFailed");
        }
        // 失败时 offset 不推进；下一次重试会重新请求同一页。
        console.warn("[online-list] load more failed", {
          sort: deps.sort.value,
          order: deps.order.value,
          cursor: nextCursor(),
          loadedPageCount,
          items: items.value.length,
          hasMore: hasMore.value,
          kind: isApiFailure(e) ? e.kind : "unknown",
        });
      }
    } finally {
      if (mySeq === seq) {
        loadingMore.value = false;
        keepFilling();
      }
    }
  }

  /** 一批加载完仍没填满视口时继续拉（IntersectionObserver 不会重复触发已相交的哨兵） */
  function keepFilling(): void {
    const el = scrollEl.value;
    const marker = sentinel.value;
    if (!el || !marker || !hasMore.value || moreError.value) return;
    const box = el.getBoundingClientRect();
    const markerBox = marker.getBoundingClientRect();
    if (markerBox.top - box.bottom < 400) {
      // 视口没被填满：等节流窗口过去再补一页，避免与 loadMore 的冷却互相卡死
      const wait = Math.max(0, MIN_LOAD_MORE_GAP_MS - (Date.now() - lastLoadMoreMs));
      window.setTimeout(() => void loadMore(), wait + 30);
    }
  }

  /** 就地改列表里的对象：selected 引用同一个对象，详情面板会自动同步 */
  function patchMod(modId: number, patch: Partial<OnlineMod>): void {
    const item = items.value.find((m) => m.modId === modId);
    if (item) Object.assign(item, patch);
    // 列表曾重建过时，详情可能持有另一份引用，这里兜底同步
    if (selection.selected.value && selection.selected.value.modId === modId && selection.selected.value !== item) {
      Object.assign(selection.selected.value, patch);
    }
  }

  function pickTag(id: number | null): void {
    // 点官方分类 = 回到官方列表，本地搜索框自动清空
    const wasLocal = deps.clearLocalSearch();
    if (activeTag.value === id && !wasLocal) return;
    activeTag.value = id;
    void reload();
  }

  function pickSubscribed(value: boolean): void {
    // 切来源也是回官方列表，本地搜索框一并清空
    const wasLocal = deps.clearLocalSearch();
    if (onlySubscribed.value === value && !wasLocal) return;
    onlySubscribed.value = value;
    // /Installed 不支持 tags 过滤：进入「已订阅」必须清空官方分类，
    // 否则前端过滤会把「全部订阅」砍成只剩几条（看起来像只同步了少量模组）
    if (value) activeTag.value = null;
    noCacheOffline.value = false;
    void reload();
  }

  /**
   * 滚动位置记忆（仅组件内部状态，不触发渲染）。
   * KeepAlive 把子树移出文档后 clientHeight/scrollHeight 都变 0，
   * 所以必须在滚动事件里持续记录，且只在容器确实有滚动高度时才覆写。
   */
  let savedScrollTop = 0;

  function rememberScroll(): void {
    const el = scrollEl.value;
    if (!el) return;
    if (el.scrollHeight > el.clientHeight) savedScrollTop = el.scrollTop;
  }

  /** 被 KeepAlive 再次显示：把 scrollTop 还原（数据不动、不发请求） */
  function restoreScrollTop(): void {
    const el = scrollEl.value;
    if (!el) return;
    const target = savedScrollTop;
    if (target <= 0) return;
    el.scrollTop = target;
    // 缩略图 / 字体回流会让高度暂时不足导致 scrollTop 被截断，下一帧补一次
    if (el.scrollTop < target) {
      requestAnimationFrame(() => {
        const again = scrollEl.value;
        if (again && again.scrollTop < target) again.scrollTop = target;
      });
    }
  }

  /** 当前 items 是否属于当前筛选签名；筛选切换后、新数据回来前为 false。 */
  const loadedSignatureCurrent = computed(() => loadedSignature.value === signatureOf());

  /** 退出登录 / 会话失效时由页面重新走一次 reload（列表保留缓存，不在这里清空） */
  return {
    items,
    totalCount,
    loading,
    loadingMore,
    error,
    moreError,
    hasMore,
    onlySubscribed,
    cachedSizeByModId,
    noCacheOffline,
    localEarliest,
    restoreServerRecent,
    createDateCoverage,
    createDateBackfillComplete,
    createDateBackfillRunning,
    activeTag,
    effectiveTag,
    visibleOfficialItems,
    sentinel,
    reload,
    loadMore,
    resetScrollToTop,
    patchMod,
    pickTag,
    pickSubscribed,
    rememberScroll,
    restoreScrollTop,
    loadedSignatureCurrent,
  };
}

export type OnlineList = ReturnType<typeof useOnlineList>;
