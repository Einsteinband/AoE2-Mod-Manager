//! 在线模组全量索引（`online_index.json`）—— 中文搜索的底座。
//!
//! ## 为什么需要它
//! 官方 `/Find` 的 `q` 只认英文：搜「车」永远 0 条。所以把每个模组的
//! **纯文本骨架**（ID / 英文标题 / 作者 / 分类 / 更新时间 / 体积）静默存到本地，配合
//! `translation_cache.json` 里的中文标题，就能做纯离线的中文搜索。
//!
//! ## 四条硬规则（都是踩过的坑）
//! 1. **绝不走 `online_find` 命令**：那个命令每次成功都会把整页写进
//!    `online_cache.json`。200 页 × 128KB 会把真正的搜索结果挤掉
//!    （`cache.rs` MAX_ENTRIES=10000 / MAX_BYTES=200MB）。这里直接调
//!    [`ApiClient::find`]，只写自己的文件。
//! 2. **宁慢勿封**：两次请求之间硬性 1.2s + 0~300ms 抖动；单次运行最多
//!    [`MAX_PAGES_PER_RUN`] 页，跑不完下次启动接着来。快几秒换来 IP 被拉黑不值。
//! 3. **不拉长描述**：列表接口本来就不带 description，天然满足；`raw`
//!    （接口原始 JSON，占 90%+ 体积）在写索引前就丢掉，单条约 200 字节。
//! 4. **写盘绝不能每页一次**：整文件原子替换很贵（1 万条 ≈ 2.5MB），
//!    所以每 [`FLUSH_EVERY_PAGES`] 页 + 结束时各落一次盘。
//!
//! ## 分页真相（v1.5，抓包确认）
//! 官方 `/Find` 的 `start` 是**页码（从 1 起）**，不是偏移量！之前把 `start` 当偏移量用，
//! 每次多 50，于是实际只翻到了第 1、51、101…页（采样），自然感觉「到 850 就断了」。
//! 现在 `cursor` = 页码，每成功一页 `+1`，`order/count/filter/status/modid` 完全照拄官网。
//!
//! - `partitions` = 主窗口（lastUpdate 全量翻到底）+ 其余排序 / q 前缀 / 分类窗口（各只取第 1 页）；
//! - 主窗口 41114 条 / 每页 50 ≈ 823 页，一轮 ≈ 1 小时就能跑满全站；
//! - `cursor` 是页码，`total` 是条数；到达 `ceil(total/PAGE_SIZE)` 或空页就 `exhausted`；
//! - 已 `exhausted` 的窗口重启后**一个请求都不发**，直接跳过；
//! - 中断 / 暂停一律 `done = false`，游标每 5 页落一次盘，下次从那一页接着爬。
//!
//! ## 增量同步的判定（v1.6，修复「只探 1 页就报最新」）
//! 完整扫过一轮之后，每轮只做「探测 + 按需补差」：
//! 1. 探主窗口第 1 页 —— 既刷新最新模组的字段，也拿 API 报的**全局总量**；
//! 2. 用**本地索引条数**和 API 总量比较（`total_count` ≠ `items.len()`，两者绝不混用）；
//! 3. 本地已追平（达到 `API 总量 - 已验证不可入库差值`）→ 立即结束，只花 1 个请求；
//! 4. 没追平 → 从第 2 页继续翻主窗口，直到追平 / 翻到末页 / 页数预算用尽；
//!    不归零游标、不重爬 q 前缀与分类窗口，因此仍然保持增量的性能优势。

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tauri::Emitter;
use time::{Date, Month, PrimitiveDateTime, Time};

use crate::online::api::{ApiClient, ApiFailure, GAME_AOE2DE};
use crate::online::models::{
    detail_gallery_count, detail_image_urls, detail_top_cover_url, pick_str, FindResult, OnlineModSummary,
};
use crate::user_err;

pub const FILE_NAME: &str = "online_index.json";
/// 索引进度事件名：每写入一批数据推一次，前端据此实时刷新进度（不再轮询）
pub const PROGRESS_EVENT: &str = "online://index-progress";
/// 退出登录 / 会话结束时广播：前端据此立刻把登录态归零并停止在线请求
pub const CANCEL_EVENT: &str = "online://index-cancelled";
/// 中断原因（同时写进索引状态与日志）
const CANCEL_MESSAGE: &str = "aoe2mm:err:index.cancelled";
/// Cookie 失效 / 未登录时的统一文案（界面红点直接用这句）
pub const NEED_LOGIN_MESSAGE: &str = "aoe2mm:err:index.needLogin";
/// 2 = 分区遍历（v1 的单游标模型会把「深翻页截断」误判成「全网扫完」）
pub const CURRENT_VERSION: u32 = 2;

/// `/Find` 的 `start` 是**页码（1 基）**，`count` 是每页条数（抓包确认）。
/// 官网默认 `count=12`，但服务端接受 50（实测每页确实返回 50 条）：
/// 41114 条从 3427 页降到 823 页，对服务端反而更友好。
/// **页码与 count 绑定**：改 PAGE_SIZE 必须同时把 [`PLAN_VERSION`] +1（旧 cursor 会错位）。
const PAGE_SIZE: i64 = 50;
/// `/Find` 深翻页的有效页码上限（抓包注释：start=851 起直接返回空页）。
/// createDate 补齐只使用主 `lastUpdate` 窗口；超过这个页数就明确停手，不假装已经全量覆盖。
const MAX_FIND_PAGES: i64 = 850;
/// 两次请求之间的硬性间隔：宁可慢，也不能被限流
const REQUEST_GAP_MS: u64 = 1_200;
/// 间隔抖动上限（避免固定节奏被识别成脚本）
const JITTER_MAX_MS: u64 = 300;
/// 硬上限：10 万条。官方总量 4 万+ 且仍在增长，一步到位留足余量避免漏搜；
/// 纯文本单条约 200 字节，10 万条 ≈ 20MB，内存与写盘都不成问题。
/// 到顶仍会停止增长，绝不让异常数据把磁盘撑爆。
pub const MAX_ITEMS: usize = 100_000;
/// 单次运行最多拉几页（到上限暂停，下次启动 / 点「继续索引」接着爬）。
/// 3000 页 ≈ 2 小时，足够一轮把 q 层 + 派生层跑完；仍留硬上限防止一个进程无限跑
const MAX_PAGES_PER_RUN: u32 = 3000;
/// 每成功爬完一页后的强制休眠：官方对连续翻页有静默限流，宁可慢也不能被掐断。
/// 与 [`REQUEST_GAP_MS`] 的硬间隔叠加（1.2s + 0~300ms 抖动 + 0.5s），实际约 1.8s / 页。
const PAGE_REST_MS: u64 = 500;
/// 网络类错误（TLS close_notify / 连接重置 / 超时）自动重试次数
const PAGE_RETRY_TIMES: u32 = 3;
/// 每次重试前等待多久（给代理 / TLS 握手一个喘息时间）
const PAGE_RETRY_DELAY_MS: u64 = 3_000;
/// 每多少页落一次盘（断点续传：硬杀进程最多丢掉这么多页的游标与条目）
const FLUSH_EVERY_PAGES: u32 = 5;
/// 完整扫描的刷新周期：订阅数 / 下载量会漂移
const FULL_SYNC_INTERVAL_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// 距上次更新不足这个时间 → 启动时一个请求都不发
const INCREMENTAL_INTERVAL_MS: u64 = 24 * 60 * 60 * 1000;
/// 被限流后的冷却时间（本轮内不再尝试）
const COOLDOWN_MS: u64 = 30 * 60 * 1000;
/// 启动后等多久才开始后台同步：让首屏、登录校验、更新检查先跑
const BG_START_DELAY_SECS: u64 = 8;
/// 分区遍历的排序窗口。
///
/// **服务端对深翻页有截断**（实测 `recentpopular` 从 start=851 起直接返回空页），
/// 单排序永远只能扫到前 ~850 条；而官方总量是 4 万+。所以必须用多个互不相同的
/// 窗口取并集：按「价值顺序」排，前几个窗口扫完就能覆盖用户最常搜到的模组。
const SORTS: [&str; 7] = [
    "lastUpdate",
    "recentpopular",
    "popular",
    "createDate",
    "rating",
    "modName",
    "creatorName",
];
/// 标签分区用「最多订阅」：每个标签只取最热门的那一截
const TAG_SORT: &str = "popular";
/// 遍历计划结构版本：4 = 页码语义（v1.5 抓包修正）
///
/// 只比 `CURRENT_VERSION` 轻：计划版本不匹配只重建「窗口列表」，
/// 已爬到的 items 全部保留。但游标语义变了（偏移量 → 页码），
/// 旧 cursor 是错的，所以 v3→v4 这一次会故意不继承游标（要从第 1 页重新翻一遍）。
pub const PLAN_VERSION: u32 = 4;
/// 单字符 q 前缀窗口的字符集（仅用于探测官方 q 参数是否生效）
const PREFIX_CHARS: &str = "0123456789abcdefghijklmnopqrstuvwxyz";
/// 遍历计划最多多少个窗口
const MAX_PARTITIONS: usize = 1500;
const ORDER: &str = "DESC";
/// 搜索一次最多返回多少条（前端按 24 分页，这里留余量）
const SEARCH_LIMIT_MAX: i64 = 60;

// ---------------- 数据结构 ----------------

/// 一次遍历分区（一个排序窗口，或「某个分类 + 某个排序」）。
///
/// 每个分区**独立游标**：`cursor` 是**页码**（1 基），不是偏移量。
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Partition {
    pub sort: String,
    #[serde(default)]
    pub tags: Vec<i64>,
    /// 该窗口的搜索前缀（`/Find` 的 q 参数）。空 = 全量窗口（不带 q）
    #[serde(default)]
    pub q: String,
    /// 可读名称（日志与状态展示用）
    #[serde(default)]
    pub label: String,
    /// 下一页的 `start` —— 即**页码**（从 1 起）
    #[serde(default = "partition_default_cursor")]
    pub cursor: i64,
    /// 该分区服务端总量（条数，0 = 未知）
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub exhausted: bool,
}

/// 该窗口最后一页的页码（1 基）
fn last_page(total: i64) -> i64 {
    if total <= 0 {
        return i64::MAX;
    }
    (total + PAGE_SIZE - 1) / PAGE_SIZE
}

/// 该窗口最多爬几页。
///
/// 只有「主窗口」（lastUpdate、无 q、无 tags）才允许翻到服务端总量 —— 它一份就包含全站；
/// 其余排序 / q 前缀 / 分类窗口只取第 1 页（拿来刷新最新模组字段 + 探测 q 是否生效）。
/// 这样一轮约 823 页（≈1 小时）就能把 4 万条爬满，而不是 7 个排序窗口各爬 823 页。
fn page_limit(part: &Partition) -> i64 {
    if part.q.is_empty() && part.tags.is_empty() && part.sort == SORTS[0] {
        i64::MAX
    } else {
        1
    }
}

fn partition_default_cursor() -> i64 {
    1
}

/// 索引里的一条模组（只存搜索与卡片渲染需要的纯文本骨架）
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct IndexItem {
    pub mod_id: i64,
    pub title: String,
    #[serde(default)]
    pub creator: String,
    #[serde(default)]
    pub thumbnail: String,
    #[serde(default)]
    pub installs: i64,
    #[serde(default)]
    pub rating: Option<f64>,
    #[serde(default)]
    pub tag_ids: Vec<i64>,
    #[serde(default)]
    pub tag_names: Vec<String>,
    /// 服务端 `lastUpdate` 原文（ISO 时间串）：列表接口自带，随每轮同步刷新；
    /// 详情页「更新时间」在详情未回包前可直接复用该值（详情回来后以详情为准）。
    #[serde(default)]
    pub last_update: String,
    /// 列表接口的 `modFileSize`（字节）：模组固有元数据，详情页体积展示可直接复用。
    /// 缺失 / 非正数一律为 None（不拿 0 冒充真实体积）。
    #[serde(default)]
    pub file_size: Option<i64>,
    /// 发布时间（`/Find` 顶层 `createDate` 原文）。与 `lastUpdate` / `firstSeenMs` 完全不同；
    /// 缺失或非法时保持 None，绝不用其他时间字段填充。
    #[serde(default)]
    pub create_date: Option<String>,
    /// `create_date` 解析后的固定基准毫秒值，仅用于本地排序；缺失/非法为 None。
    /// 无时区字符串按同一固定基准解释，不做 UTC 转换，避免时区偏移改变排序。
    #[serde(default)]
    pub create_date_ms: Option<i64>,
    #[serde(default)]
    pub first_seen_ms: u64,
    /// `/Detail/{id}` 回包原文：由后台静默补齐写入，详情面板命中即零网络秒开。
    /// **列表 upsert 不得覆盖它**（[`upsert_items`] 会把旧值原样带到新条目上）；
    /// 旧 `online_index.json` 缺该字段时按 None 读取，不触发索引重建。
    #[serde(default)]
    pub detail: Option<Value>,
    /// 详情写入时间（本地毫秒）；`None` = 从未成功取到过。
    /// 同时充当「已尝试」标记：超长 / 空负载不会反复重试同一条。
    #[serde(default)]
    pub detail_fetched_at: Option<u64>,
    /// 详情处理结果分类：`success` | `permanent_skip` | `transient_failure` | `legacy_unclassified`。
    /// 旧索引缺该字段时按 None 读取，由 [`detail_status_of`] 推导兼容态，不触发索引重建。
    #[serde(default)]
    pub detail_status: Option<String>,
    /// 结果细分原因：`http_404` | `response_empty` | `response_invalid` | `response_too_large` |
    /// `http_401` | `http_429` | `http_5xx` | `network_error` | `parse_error` | `legacy_unclassified`。
    #[serde(default)]
    pub detail_reason: Option<String>,
    /// 最近一次显式详情检查时间（本地毫秒）；`None` = 还没有过明确分类。
    #[serde(default)]
    pub detail_checked_at: Option<u64>,
}

/// createDate 历史补齐的持久化断点。只记录可恢复的数据，不把“正在跑”写进磁盘：
/// 进程意外退出后，下次读到的是最后一个成功页，running 由运行时状态另行推导。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CreateDateBackfill {
    /// 下一页页码（1 基）；默认 1
    #[serde(default)]
    pub cursor: i64,
    /// 本轮计划总页数（按 /Find 的页码语义，不是 offset）
    #[serde(default)]
    pub total_pages: i64,
    /// 已处理的原始条目数（含重复/缺失字段）
    #[serde(default)]
    pub processed: usize,
    /// 本次真正写入有效 createDate 的条目数
    #[serde(default)]
    pub valid_written: usize,
    /// 原本已有有效 createDate、未被空值覆盖的条目数
    #[serde(default)]
    pub already_present: usize,
    /// 列表项没有 createDate 的条目数
    #[serde(default)]
    pub missing: usize,
    /// createDate 存在但格式非法的条目数
    #[serde(default)]
    pub invalid: usize,
    /// 失败页及原因（最多保留前 20 条，避免状态无限膨胀）
    #[serde(default)]
    pub failed_pages: Vec<BackfillPageFailure>,
    #[serde(default)]
    pub last_success_at_ms: u64,
    /// 是否已经遍历到计划末页（不代表每个条目都有有效 createDate）
    #[serde(default)]
    pub complete: bool,
    /// 是否完成全量覆盖校验（所有页成功、总数稳定、无失败页）
    #[serde(default)]
    pub verified: bool,
    /// 本轮开始时的服务端总量，用于检测运行中的总数漂移
    #[serde(default)]
    pub start_total: i64,
    #[serde(default)]
    pub last_error: String,
}

impl Default for CreateDateBackfill {
    fn default() -> Self {
        Self {
            cursor: 1,
            total_pages: 0,
            processed: 0,
            valid_written: 0,
            already_present: 0,
            missing: 0,
            invalid: 0,
            failed_pages: Vec::new(),
            last_success_at_ms: 0,
            complete: false,
            verified: false,
            start_total: 0,
            last_error: String::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BackfillPageFailure {
    pub page: i64,
    pub reason: String,
    pub at_ms: u64,
}

/// 给前端展示的补齐状态：持久化断点 + 运行时 running / 当前覆盖率。
#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct CreateDateBackfillStatus {
    #[serde(flatten)]
    pub state: CreateDateBackfill,
    pub running: bool,
    /// 当前索引中 create_date_ms 有效（可排序）的条数
    pub coverage: usize,
    /// 当前索引条目总数
    pub indexed: usize,
    /// 一行可读状态，前端可直接展示
    pub message: String,
}

/// 一次用户点击的历史补齐批次：只拉一页（50 条），成功后立即停止。
#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct CreateDateBatchResult {
    /// 本批完成后的索引状态（running 已归 false）
    pub status: IndexStatus,
    /// 本批实际拉取的页码
    pub page: i64,
    /// 当前计划总页数
    pub total_pages: i64,
    /// 本页新写入索引的条目（前端直接追加到列表）
    pub items: Vec<SearchItem>,
    /// 是否还有下一页可继续（false = 当前计划已到底）
    pub has_more: bool,
    /// 本批实际处理条数（服务端返回的原始条目数）
    pub batch_size: usize,
    /// 服务端总量（0 = 未知）
    pub total: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Store {
    pub version: u32,
    #[serde(default)]
    pub game: i64,
    #[serde(default)]
    pub sort: String,
    #[serde(default)]
    pub order: String,
    #[serde(default)]
    pub created_at_ms: u64,
    #[serde(default)]
    pub updated_at_ms: u64,
    /// 服务端报的全局总量（前端据此显示「已收录 N / M」）
    #[serde(default)]
    pub total_count: i64,
    /// 遍历计划：排序窗口 + 每个分类各一个分区
    #[serde(default)]
    pub partitions: Vec<Partition>,
    /// 当前分区下标（== partitions.len() 表示全部扫完）
    #[serde(default)]
    pub active: usize,
    #[serde(default)]
    pub done: bool,
    /// 上一次中断的原因（空 = 没中断过）：被服务端/代理掐断后从这里看「断在哪」
    #[serde(default)]
    pub last_error: String,
    #[serde(default)]
    pub last_error_at_ms: u64,
    /// 用户主动暂停：true 时启动后不再自动续爬，必须点「继续索引」
    #[serde(default)]
    pub paused: bool,
    /// 上一次完整扫描完成的时间（>7 天触发全量重扫）
    #[serde(default)]
    pub full_synced_at_ms: u64,
    /// 已验证的「不可入库差值」：API 报的总量比实际能入库的条目多这么多
    /// （服务端返回了 modId 非法 / 标题为空的条目）。补差分页翻到末页仍差这么多时记录，
    /// 下一轮用它当容差，避免每次启动都为同一批不可索引条目重爬整个窗口。
    #[serde(default)]
    pub unindexable_gap: i64,
    /// 遍历计划版本（< PLAN_VERSION 时只重建窗口列表，条目全部保留）
    #[serde(default)]
    pub plan_version: u32,
    /// createDate 历史补齐断点（独立于主同步 cursor；旧文件没有该字段时自动为空）
    #[serde(default)]
    pub create_date_backfill: CreateDateBackfill,
    /// 最近一次主列表同步 / 自动入库**真正新增**（不是更新）的条目数。
    /// 持久化：重启后设置页仍能提示「上次更新新增了 N 个」。0 = 没有可提示的新增。
    #[serde(default)]
    pub new_mods_count: usize,
    /// modId 字符串 → 条目：增量补充天然幂等，不会出现重复
    #[serde(default)]
    pub items: BTreeMap<String, IndexItem>,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            game: GAME_AOE2DE,
            sort: SORTS[0].to_string(),
            order: ORDER.to_string(),
            created_at_ms: 0,
            updated_at_ms: 0,
            total_count: 0,
            partitions: Vec::new(),
            active: 0,
            done: false,
            last_error: String::new(),
            last_error_at_ms: 0,
            paused: false,
            full_synced_at_ms: 0,
            unindexable_gap: 0,
            plan_version: 0,
            create_date_backfill: CreateDateBackfill::default(),
            new_mods_count: 0,
            items: BTreeMap::new(),
        }
    }
}

/// 详情缓存后台补齐的运行状态（独立于主索引同步；仅内存，不落盘）。
///
/// 进度口径：`batchDone / batchGoal` 的分母是**当前批次**上限（DETAIL_BACKFILL_MAX_PER_RUN），
/// 不是全部待补齐候选；后端不提供全局完成百分比，前端不得按批次推算总进度。
#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct DetailBackfillStatus {
    /// 是否有补齐线程在跑（与 phase 配合展示）
    pub running: bool,
    /// idle | running | waiting | paused | failed | completed
    pub phase: String,
    /// 当前批次已处理条目数（成功 + 404 跳过 + 失败尝试）
    pub batch_done: usize,
    /// 当前批次上限（固定 = DETAIL_BACKFILL_MAX_PER_RUN）
    pub batch_goal: usize,
    /// 当前批次成功入库条数
    pub success: usize,
    /// 当前批次遇非 404 错误的条数（遇错即停，通常为 0 或 1）
    pub failed: usize,
    /// 因 404 / 下架被跳过的条数（新一轮开始清零）
    pub skipped: usize,
    /// 当前正在处理的 Mod ID（未取到候选时为 None）
    pub current_mod: Option<i64>,
    /// 待补齐详情候选条数（只读统计）
    pub pending: usize,
    /// 已写入详情的条目数（只读统计）
    pub cached: usize,
    /// 最近一次状态更新时间（本地毫秒）
    pub updated_at_ms: u64,
    /// 停止时的原始错误信息（空 = 无失败）
    pub last_error: String,
}

/// 一条问题 Mod 的只读快照（设置页问题清单展示用；数据来自持久化索引条目）。
#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct DetailProblem {
    pub mod_id: i64,
    pub title: String,
    /// success | permanent_skip | transient_failure | legacy_unclassified
    pub status: String,
    /// 细分原因（http_404 / response_too_large / http_401 …）
    pub reason: String,
    /// 最近一次显式检查时间（本地毫秒；None = 旧记录尚未复检）
    pub checked_at: Option<u64>,
    /// 是否允许重试：临时失败 / 历史未分类可重试；永久跳过不可普通重试
    pub retryable: bool,
}

/// 索引状态（设置页 / 搜索拦截都会读）
#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct IndexStatus {
    /// 已收录条数
    pub indexed: usize,
    /// 服务端报的总量（0 = 还没拿到）
    pub total_count: i64,
    /// 已顺序消费的条数
    pub scanned: i64,
    /// 是否已完整扫描过一遍
    pub done: bool,
    /// 是否有同步在进行
    pub syncing: bool,
    /// 是否已开启「本地中文搜索与自动索引」（settings.json 的 `enable_indexing`）
    pub indexing_enabled: bool,
    /// idle | checking | syncing | done | paused | needLogin | error
    pub phase: String,
    /// 一行可读状态（前端直接展示，不含底层术语）
    pub message: String,
    pub updated_at_ms: u64,
    pub full_synced_at_ms: u64,
    pub cooldown_until_ms: u64,
    pub path: String,
    pub max_items: usize,
    /// 用户已暂停（前端按钮据此显示「继续索引」）
    pub paused: bool,
    /// 上一次中断原因（空 = 无）
    pub last_error: String,
    /// 还有断点可继续（未完成 / 暂停中 / 中断过）
    pub resumable: bool,
    /// 最近一轮同步真实新增条目数（仅内存；0 = 无结果）
    pub last_sync_added: usize,
    /// 最近一轮同步真实更新条目数
    pub last_sync_updated: usize,
    /// 最近一轮同步失败条目数（整轮失败记 1）
    pub last_sync_failed: usize,
    /// 最近一轮同步结果时间（本地毫秒）
    pub last_sync_at_ms: u64,
    /// 最近一轮同步触发来源：startup / settings / resume / manual / login
    pub last_sync_reason: String,
    /// 最近一轮是否真正完整结束（部分分页 / 暂停 / 中途失败都为 false）
    pub last_sync_complete: bool,
    /// 最近一轮是否成功（只有 complete 且无错误才为 true）
    pub last_sync_ok: bool,
    /// 发布时间历史补齐状态（与主索引同步独立）
    pub create_date_backfill: CreateDateBackfillStatus,
    /// 已写入详情的条目数（详情预缓存覆盖率；只读统计，不参与抓取）
    pub detail_cached: usize,
    /// 详情预缓存是否在跑（仅内存）
    pub detail_running: bool,
    /// 本轮详情补齐里因 404（已下架 / 失效）被跳过的数量（仅内存；新一轮开始清零）
    pub detail_skipped: Option<usize>,
    /// 待补齐详情的条目数量（未解决：从未尝试 + 临时失败 + 历史未分类；只读统计）
    pub detail_pending: usize,
    /// 已确认无法缓存（404 / 超大小限制）的条目数（持久化分类；只读统计）
    pub detail_permanent_skipped: usize,
    /// 临时失败（401 / 429 / 5xx / 网络 / 解析 / 空或无效结构）条目数（持久化分类）
    pub detail_transient: usize,
    /// 历史尝试过但原因不明的条目数（旧数据兼容态；持久化分类）
    pub detail_legacy: usize,
    /// 问题 Mod 清单（已确认跳过 / 临时失败 / 历史未分类；不含从未尝试的新候选）
    pub detail_problems: Vec<DetailProblem>,
    /// 详情补齐独立运行状态（批次进度 / 相位 / 计数）
    pub detail: DetailBackfillStatus,
    /// 上次主列表同步 / 自动入库真正新增的 Mod 数量（持久化；0 = 无新增可提示）
    pub new_mods_count: Option<usize>,
}

/// 一轮同步的结果
#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    /// 本轮写入 / 更新的条目数
    pub fetched: usize,
    /// 本轮真正新增的条目数（items.insert 时 key 原本不存在）
    pub added: usize,
    /// 本轮更新的已有条目数
    pub updated: usize,
    /// 本轮失败条目数（当前按“整轮失败”记 1，成功为 0）
    pub failed: usize,
    pub pages: u32,
    pub scanned: i64,
    pub total_count: i64,
    pub indexed: usize,
    pub done: bool,
    /// true = 因新鲜度闸门跳过，一个请求都没发
    pub skipped: bool,
    /// true = 触到 3 万条硬上限
    pub capped: bool,
    pub message: String,
}

/// 统一用真实写入量收口：`fetched` 是 items.insert 的写入/更新次数，
/// `added` 是其中 key 原本不存在的次数，两者之差就是更新次数。
fn finalize_report_counts(report: &mut SyncReport) {
    report.updated = report.fetched.saturating_sub(report.added);
    report.failed = 0;
}

/// 搜索命中的一条（字段与 `OnlineModSummary` 对齐，前端可直接喂给现有卡片组件）
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SearchItem {
    pub mod_id: i64,
    pub title: String,
    pub creator: Option<String>,
    /// `IndexItem.last_update` 原文；索引未记录 / 缓存池条目未携带时为 None
    pub last_update: Option<String>,
    /// 发布时间原文（来自索引的 `/Find` createDate）；缺失时 None，绝不回退到 lastUpdate
    pub create_date: Option<String>,
    pub thumbnail: Option<String>,
    pub installs: Option<i64>,
    pub installs_truncated: bool,
    pub rating: Option<f64>,
    pub mod_status: Option<String>,
    pub user_installed: bool,
    pub user_downloaded: bool,
    pub update_available: bool,
    pub game_title_id: Option<i64>,
    pub tag_ids: Vec<i64>,
    pub tag_names: Vec<String>,
    pub file_size: Option<i64>,
    pub raw: Value,
    /// 本地译文标题（中文命中时非空，前端直接上屏）
    pub zh_title: Option<String>,
    /// 命中字段：zhTitle | title | creator | tag | modId
    pub matched_by: String,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub query: String,
    pub total: usize,
    pub offset: i64,
    pub limit: i64,
    /// 索引当前条数
    pub indexed: usize,
    /// 服务端总量（0 = 未知）
    pub total_count: i64,
    pub index_done: bool,
    /// 索引尚未建完（后台还在爬）：前端据此提示「后台仍在努力同步」
    pub index_pending: bool,
    /// 当前索引中 createDate 有效、可用于最早发布本地排序的条数
    pub create_date_coverage: usize,
    /// createDate 历史补齐是否已完成全量覆盖校验
    pub create_date_backfill_complete: bool,
    /// createDate 历史补齐是否正在进行
    pub create_date_backfill_running: bool,
    /// 本次检索额外并入了多少条缓存池条目（`online_cache.json`）
    pub cached: usize,
    /// 查询里是否含汉字（前端据此切「本地搜索」文案与空态）
    pub has_cjk: bool,
    pub lang: String,
    pub items: Vec<SearchItem>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ClearReport {
    pub removed: bool,
    pub path: String,
    pub items_before: usize,
}

// ---------------- 进程内存储 ----------------

struct Memory {
    path: PathBuf,
    store: Store,
    dirty: bool,
}

/// 整个进程只从磁盘读一次
static MEM: Mutex<Option<Memory>> = Mutex::new(None);
/// 写盘互斥：同一进程内绝不能两个线程同时动同一个临时文件
static IO_LOCK: Mutex<()> = Mutex::new(());
/// 临时文件名序号
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct Runtime {
    syncing: bool,
    phase: String,
    message: String,
    cooldown_until_ms: u64,
    /// 最近一轮同步的真实结果（只放内存，不写入 online_index.json）
    last_sync_added: usize,
    last_sync_updated: usize,
    last_sync_failed: usize,
    last_sync_at_ms: u64,
    last_sync_reason: String,
    last_sync_complete: bool,
    last_sync_ok: bool,
    /// createDate 历史补齐运行时状态（持久化断点在 Store 里）
    backfill_running: bool,
    backfill_message: String,
    /// 详情静默补齐是否在跑（仅内存；断点由每条目的 `detail_fetched_at` 自然承担）
    detail_running: bool,
    /// 本轮详情补齐因 404 跳过的条数（仅内存；新一轮开始清零）
    detail_skipped: usize,
    /// 详情补齐相位：idle | running | waiting | paused | failed | completed
    detail_phase: String,
    /// 当前批次已处理条数（成功 + 跳过 + 失败尝试）
    detail_batch_done: usize,
    /// 当前批次成功入库条数
    detail_success: usize,
    /// 当前批次非 404 错误条数
    detail_failed: usize,
    /// 当前正在处理的 Mod ID
    detail_current_mod: Option<i64>,
    /// 最近一次详情补齐状态更新时间（本地毫秒）
    detail_updated_at_ms: u64,
    /// 详情补齐停止时的原始错误信息
    detail_last_error: String,
    /// 本轮被显式「重试」放行的临时失败 Mod ID（仅内存队列闸门；不持久化问题分类）
    detail_retry_allow: Vec<i64>,
}

static RUNTIME: Mutex<Runtime> = Mutex::new(Runtime {
    syncing: false,
    phase: String::new(),
    message: String::new(),
    cooldown_until_ms: 0,
    last_sync_added: 0,
    last_sync_updated: 0,
    last_sync_failed: 0,
    last_sync_at_ms: 0,
    last_sync_reason: String::new(),
    last_sync_complete: false,
    last_sync_ok: false,
    backfill_running: false,
    backfill_message: String::new(),
    detail_running: false,
    detail_skipped: 0,
    detail_phase: String::new(),
    detail_batch_done: 0,
    detail_success: 0,
    detail_failed: 0,
    detail_current_mod: None,
    detail_updated_at_ms: 0,
    detail_last_error: String::new(),
    detail_retry_allow: Vec::new(),
});

/// 「暂停」请求：同步线程在每个循环开头读它，读到就收手并保留分区游标。
/// 用 AtomicBool 而不是锁：命令层要能在一页请求进行中就立刻生效。
static PAUSE_REQUESTED: AtomicBool = AtomicBool::new(false);

/// createDate 历史补齐的暂停请求：与主索引暂停分离，避免“停止补齐”误停整轮索引。
static BACKFILL_PAUSE_REQUESTED: AtomicBool = AtomicBool::new(false);

pub fn request_create_date_backfill_pause() {
    BACKFILL_PAUSE_REQUESTED.store(true, Ordering::SeqCst);
}

fn clear_create_date_backfill_pause() {
    BACKFILL_PAUSE_REQUESTED.store(false, Ordering::SeqCst);
}

fn is_create_date_backfill_pause_requested() -> bool {
    BACKFILL_PAUSE_REQUESTED.load(Ordering::SeqCst)
}

/// 详情预缓存的暂停请求：与主索引 / createDate 补齐都分离。
/// 只影响「本轮还要不要继续下发请求」，不改抓取内容与写入规则。
static DETAIL_PAUSE_REQUESTED: AtomicBool = AtomicBool::new(false);

pub fn request_detail_backfill_pause() {
    DETAIL_PAUSE_REQUESTED.store(true, Ordering::SeqCst);
}

fn clear_detail_backfill_pause() {
    DETAIL_PAUSE_REQUESTED.store(false, Ordering::SeqCst);
}

fn is_detail_backfill_pause_requested() -> bool {
    DETAIL_PAUSE_REQUESTED.load(Ordering::SeqCst)
}

/// 请求暂停（命令层调用，立即返回；线程最多再等当前这一页）
pub fn request_pause() {
    PAUSE_REQUESTED.store(true, Ordering::SeqCst);
}

/// 清掉暂停请求（继续爬之前调，避免上一次的暂停标记把新一轮直接误停）
pub fn clear_pause_request() {
    PAUSE_REQUESTED.store(false, Ordering::SeqCst);
}

pub fn is_pause_requested() -> bool {
    PAUSE_REQUESTED.load(Ordering::SeqCst)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn lock_runtime() -> std::sync::MutexGuard<'static, Runtime> {
    RUNTIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 命令线程等待 RUNTIME 锁的上限（ms）：超时即降级返回，绝不无限阻塞 IPC 线程。
const RUNTIME_LOCK_TIMEOUT_MS: u64 = 200;

/// 带超时获取 RUNTIME 锁；超时返回 `None`，由调用方按「状态暂不可读」降级返回。
fn try_lock_runtime_bounded(
) -> Option<std::sync::MutexGuard<'static, Runtime>> {
    use std::sync::TryLockError;
    let started = now_ms();
    loop {
        match RUNTIME.try_lock() {
            Ok(guard) => return Some(guard),
            Err(TryLockError::Poisoned(poisoned)) => return Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => {}
        }
        if now_ms().saturating_sub(started) >= RUNTIME_LOCK_TIMEOUT_MS {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 记录最近一轮同步的真实结果（仅内存；**不写 online_index.json**）。
/// `complete=false` 表示只完成了部分分页 / 暂停 / 预算用尽，底栏不得显示“今日已同步”。
fn record_last_sync(
    ok: bool,
    complete: bool,
    added: usize,
    updated: usize,
    failed: usize,
    reason: &str,
) {
    let mut rt = lock_runtime();
    rt.last_sync_added = added;
    rt.last_sync_updated = updated;
    rt.last_sync_failed = failed;
    rt.last_sync_at_ms = now_ms();
    rt.last_sync_reason = reason.to_string();
    rt.last_sync_complete = complete;
    rt.last_sync_ok = ok;
}

/// 「上次更新新增」持久计数：写进 `online_index.json`，重启后设置页仍能提示。
/// 只在数值真的变化时落盘，避免每轮同步都多一次 IO。
fn set_new_mods_count(app: &tauri::AppHandle, count: usize) {
    let changed = {
        let Ok(mut guard) = ensure_loaded(app) else { return };
        let Some(mem) = guard.as_mut() else { return };
        if mem.store.new_mods_count == count {
            false
        } else {
            mem.store.new_mods_count = count;
            mem.dirty = true;
            true
        }
    };
    if changed {
        flush(app);
    }
}

pub fn path_for(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    // v1.x：跟随「数据与缓存总目录」（未自定义时即 %APPDATA%\<bundleId>）
    crate::data_root(app).map(|dir| dir.join(FILE_NAME))
}

fn read_store(path: &Path) -> Store {
    let Ok(bytes) = fs::read(path) else { return Store::default() };
    let stripped = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) { &bytes[3..] } else { &bytes[..] };
    let mut store = match serde_json::from_slice::<Store>(stripped) {
        Ok(store) => store,
        Err(e) => {
            log::warn!(target: "index", "online_index.json 解析失败（{e}），已重建空索引");
            return Store::default();
        }
    };
    if store.version != CURRENT_VERSION {
        log::info!(
            target: "index",
            "索引结构版本不匹配（文件={} 期望={}），已丢弃重建",
            store.version,
            CURRENT_VERSION
        );
        return Store::default();
    }
    // 脏条目剔除：modId 与键不一致 / 标题为空的条目没有任何搜索价值
    store
        .items
        .retain(|key, item| item.mod_id > 0 && !item.title.trim().is_empty() && key.parse::<i64>().is_ok());
    if store.created_at_ms == 0 {
        store.created_at_ms = now_ms();
    }
    store
}

/// 同目录 + 进程号 + 序号：rename 不会跨盘符，也不会和并发写撞名
fn unique_tmp(path: &Path) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| FILE_NAME.to_string());
    path.with_file_name(format!("{name}.{}-{seq}.tmp", std::process::id()))
}

/// 先写唯一临时文件，再原子替换；rename 失败用 copy 兜底，**绝不删除旧文件**
fn write_store(path: &Path, store: &Store) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("无法创建配置目录 {}：{e}", parent.display()))?;
    }
    let text = serde_json::to_vec(store).map_err(|e| format!("索引序列化失败：{e}"))?;
    let _io = IO_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let tmp = unique_tmp(path);
    fs::write(&tmp, &text).map_err(|e| format!("写入临时索引失败（{}）：{e}", tmp.display()))?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(first) => match fs::copy(&tmp, path) {
            Ok(_) => {
                let _ = fs::remove_file(&tmp);
                log::warn!(target: "index", "rename 失败（{first}），已用 copy 兜底写入");
                Ok(())
            }
            Err(second) => {
                let _ = fs::remove_file(&tmp);
                Err(format!(
                    "rename 失败（{first}）；copy 兜底也失败（{second}）；tmp={} target={}",
                    tmp.display(),
                    path.display()
                ))
            }
        },
    }
}

/// 内存索引需要从磁盘载入（首次 / 数据目录切换）时执行的共享逻辑。
fn reload_memory(guard: &mut Option<Memory>, path: PathBuf) {
    let need_reload = match guard.as_ref() {
        Some(mem) => mem.path != path,
        None => true,
    };
    if !need_reload {
        return;
    }
    let mut store = read_store(&path);
    // 旧索引里「有详情、没 createDate」的条目就地回填（不发网络）；有变化则标记待落盘
    let hydrated = hydrate_create_dates_from_details(&mut store);
    if hydrated > 0 {
        log::info!(
            target: "index",
            "已从本地详情回填 {hydrated} 条 createDate（不请求网络）"
        );
    }
    log::info!(
        target: "index",
        "在线索引已载入内存：{} 条（{}）",
        store.items.len(),
        path.display()
    );
    *guard = Some(Memory { path, store, dirty: hydrated > 0 });
}

fn ensure_loaded(app: &tauri::AppHandle) -> Result<std::sync::MutexGuard<'static, Option<Memory>>, String> {
    let path = path_for(app)?;
    let mut guard = MEM.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    reload_memory(&mut guard, path);
    Ok(guard)
}

/// 命令线程等待 MEM 锁的上限（ms）：与 RUNTIME 一致，超时降级返回，绝不无限等待。
const MEM_LOCK_TIMEOUT_MS: u64 = 200;

/// 带超时尝试载入内存索引；超时拿不到锁返回 `Ok(None)`（调用方读不到统计，按空降级）。
fn try_ensure_loaded(
    app: &tauri::AppHandle,
) -> Result<Option<std::sync::MutexGuard<'static, Option<Memory>>>, String> {
    use std::sync::TryLockError;
    let path = path_for(app)?;
    let started = now_ms();
    loop {
        match MEM.try_lock() {
            Ok(mut guard) => {
                reload_memory(&mut guard, path.clone());
                return Ok(Some(guard));
            }
            Err(TryLockError::Poisoned(poisoned)) => {
                let mut guard = poisoned.into_inner();
                reload_memory(&mut guard, path.clone());
                return Ok(Some(guard));
            }
            Err(TryLockError::WouldBlock) => {}
        }
        if now_ms().saturating_sub(started) >= MEM_LOCK_TIMEOUT_MS {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn flush(app: &tauri::AppHandle) {
    // R242：门禁在 MEM 之前取（顺序固定：门禁 → MEM / IO_LOCK）
    let _gate = crate::data_dir::write_guard();
    let Ok(mut guard) = ensure_loaded(app) else { return };
    let Some(mem) = guard.as_mut() else { return };
    if !mem.dirty {
        return;
    }
    mem.dirty = false;
    let snapshot = mem.store.clone();
    let path = mem.path.clone();
    // 序列化期间必须放开锁：几 MB 的 clone 不能挡住搜索
    drop(guard);
    if let Err(e) = write_store(&path, &snapshot) {
        log::warn!(target: "index", "写入在线索引失败：{e}");
    }
}

/// 超过硬上限时按订阅数保留最能被搜到的那些（其余丢弃，绝不无限增长）
fn prune(store: &mut Store) {
    if store.items.len() <= MAX_ITEMS {
        return;
    }
    let mut ranked: Vec<(String, i64)> =
        store.items.iter().map(|(key, item)| (key.clone(), item.installs)).collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1));
    let keep: std::collections::HashSet<String> =
        ranked.into_iter().take(MAX_ITEMS).map(|(key, _)| key).collect();
    let before = store.items.len();
    store.items.retain(|key, _| keep.contains(key));
    log::info!(target: "index", "索引超过 {MAX_ITEMS} 条硬上限，按订阅数保留该数量（{} → {}）", before, store.items.len());
}

// ---------------- 网络：匿名 / 登录两套通道 ----------------

fn api_client(app: &tauri::AppHandle, anonymous: bool) -> Result<ApiClient, ApiFailure> {
    // 未登录时 current_cookie_header 会返回 Err：索引同步允许匿名，所以这里不当作错误
    let cookie = if anonymous {
        String::new()
    } else {
        crate::online::session::current_cookie_header(app).unwrap_or_default()
    };
    let settings = crate::settings::load_for_app(app);
    let resolved = crate::net::resolve(&crate::net::NetConfig::from_settings(&settings))
        .map_err(|e| ApiFailure::new("network", user_err("net.configInvalid", json!({ "error": e.to_string() })), None))?;
    let proxy = crate::net::ureq_proxy(&resolved)
        .map_err(|e| ApiFailure::new("network", e, None))?;
    Ok(ApiClient::new(cookie, proxy))
}

/// `/Find` 拉页器。
///
/// **Cookie 失效（401）立即中止整轮同步**：官方 `/Find` 对匿名请求同样返回 401，
/// 所以「降级到匿名通道重试」只会白打一次请求、把日志刷满（v1.1 的老逻辑）。
/// 现在记下 `auth_failed`，本轮后续请求一个都不发，直接让上层把状态改成
/// 「索引同步失败：请先登录」，等用户重新登录后由前端重新触发。
/// v1.5：401 不再直接放弃，由 [`relogin_and_refresh`] 静默重登一次后重试同一页（每轮最多 1 次）。
struct Fetcher {
    client: ApiClient,
    auth_failed: bool,
}

/// 401 的统一错误：文案直接可展示
fn auth_failed_error() -> ApiFailure {
    ApiFailure::new("unauthenticated", NEED_LOGIN_MESSAGE, Some(401))
}

impl Fetcher {
    fn new(app: &tauri::AppHandle) -> Result<Self, ApiFailure> {
        let client = api_client(app, false)?;
        Ok(Self { client, auth_failed: false })
    }

    /// 401 后已拿到新 Cookie：重建底层客户端，并清掉本轮的失权标记
    fn refresh(&mut self, app: &tauri::AppHandle) -> Result<(), ApiFailure> {
        let fresh = Fetcher::new(app)?;
        self.client = fresh.client;
        self.auth_failed = false;
        Ok(())
    }

    /// 拉一页。`query` = q 前缀（空串 = 全量窗口），`tags` = 分类过滤。
    ///
    /// v1.3：加 q 参数是为绕开服务端「start > 850 一律返回空页」的深翻页截断：
    /// 同一个排序窗口只能看到前 850 条，但加上 q 前缀就把「同一批数据」切成互不重叠的子集，
    /// 每个子集都能从 start=1 重新翻一遍。
    fn find(
        &mut self,
        start: i64,
        sort: &str,
        tags: &[i64],
        query: &str,
    ) -> Result<FindResult, ApiFailure> {
        // 本轮已经确认失权：一个请求都不再发（彻底断掉 401 刷屏）
        if self.auth_failed {
            return Err(auth_failed_error());
        }
        match self.client.find(query, start, PAGE_SIZE, sort, ORDER, tags) {
            Ok(result) => Ok(result),
            Err(err) if err.kind == "unauthenticated" => {
                self.auth_failed = true;
                log::warn!(
                    target: "index",
                    "索引请求返回 401（Cookie 已失效，start={start}）：立即停止本轮同步，不再重试"
                );
                Err(auth_failed_error())
            }
            Err(err) => Err(err),
        }
    }

    /// 分类字典（构建遍历计划用，一次请求）
    fn tags(&mut self) -> Result<Vec<crate::online::models::ModTag>, ApiFailure> {
        if self.auth_failed {
            return Err(auth_failed_error());
        }
        match self.client.tags() {
            Ok(list) => Ok(list),
            Err(err) if err.kind == "unauthenticated" => {
                self.auth_failed = true;
                log::warn!(target: "index", "分类字典请求返回 401：立即停止本轮同步");
                Err(auth_failed_error())
            }
            Err(err) => Err(err),
        }
    }
}

/// 401 兜底：隐藏窗口自动重登一次，换到新 Cookie 后重建客户端。
/// 每轮同步只允许调一次（由调用处的 `relogin_used` 保证），
/// 避免“Cookie 永远不生效”时无限拉起窗口。失败返回可直接展示的错误。
fn relogin_and_refresh(
    app: &tauri::AppHandle,
    fetcher: &mut Fetcher,
    page: i64,
) -> Result<(), ApiFailure> {
    if crate::online::session::is_sync_cancelled() {
        log::warn!(
            target: "index",
            "会话已结束：跳过自动重登（第 {page} 页），直接中断索引"
        );
        return Err(ApiFailure::new(
            "cancelled",
            CANCEL_MESSAGE.to_string(),
            Some(401),
        ));
    }
    set_phase("syncing", &user_err("index.autoRelogging", json!({})));
    emit_progress(app);
    log::warn!(target: "index", "第 {page} 页返回 401：开始静默自动重登");

    crate::online::session::ensure_session(app).map_err(|e| {
        log::warn!(target: "index", "自动重登失败：{e}");
        ApiFailure::new("unauthenticated", e, Some(401))
    })?;

    fetcher.refresh(app)?;
    log::info!(target: "index", "自动重登成功，重试第 {page} 页（断点未丢）");
    Ok(())
}

/// 把当前索引进度推给前端（纯内存读，每批一次，开销可忽略）
pub fn emit_progress(app: &tauri::AppHandle) {
    let status = status_for_app(app);
    if let Err(err) = app.emit(PROGRESS_EVENT, status) {
        log::debug!(target: "index", "索引进度事件发送失败：{err}");
    }
}

/// 开关状态：settings.json 的 `enable_indexing`（默认关闭）
pub fn is_enabled(app: &tauri::AppHandle) -> bool {
    crate::settings::load_for_app(app).enable_indexing
}

/// 设置里刚把开关打开：立刻在后台补建一次索引（不阻塞命令返回）
pub fn spawn_now(app: tauri::AppHandle) {
    std::thread::spawn(move || {
        if let Err(err) = sync_blocking(&app, "settings") {
            log::info!(
                target: "index",
                "开关触发的索引同步未执行：{}（kind={}）",
                err.message,
                err.kind
            );
        }
    });
}

/// 「继续索引 / 立即更新索引」：**强制续爬**（跳过 24h / 7d 新鲜度闸门），后台线程跑。
/// `reason = "resume"` 与 `reason = "manual"` 是 [`scan`] 里 force 的两个来源，别改这两个名字。
pub fn spawn_resume(app: tauri::AppHandle) {
    std::thread::spawn(move || {
        if let Err(err) = sync_blocking(&app, "resume") {
            log::info!(
                target: "index",
                "继续索引未执行：{}（kind={}）",
                err.message,
                err.kind
            );
        }
    });
}

/// 开关被关闭：立刻把状态切成「未开启」并推给前端（指示灯变 ⚪）
pub fn mark_disabled(app: &tauri::AppHandle) {
    set_phase("disabled", &user_err("index.disabledByUser", json!({})));
    emit_progress(app);
}

/// 两次请求之间的等待：固定间隔 + 轻量抖动（不引入 rand 依赖）
fn sleep_gap() {
    let jitter = now_ms() % (JITTER_MAX_MS + 1);
    std::thread::sleep(Duration::from_millis(REQUEST_GAP_MS + jitter));
}

// ---------------- 进度读写 ----------------

struct Snapshot {
    items: usize,
    partitions: usize,
    active: usize,
    total: i64,
    done: bool,
    updated_at_ms: u64,
    full_synced_at_ms: u64,
    paused: bool,
    last_error: String,
    plan_version: u32,
    unindexable_gap: i64,
}

fn snapshot(app: &tauri::AppHandle) -> Result<Snapshot, ApiFailure> {
    let guard = ensure_loaded(app).map_err(|e| ApiFailure::new("internal", e, None))?;
    let mem = guard
        .as_ref()
        .ok_or_else(|| ApiFailure::new("internal", user_err("index.storeNotReady", json!({})), None))?;
    Ok(Snapshot {
        items: mem.store.items.len(),
        partitions: mem.store.partitions.len(),
        active: mem.store.active,
        total: mem.store.total_count,
        done: mem.store.done,
        updated_at_ms: mem.store.updated_at_ms,
        full_synced_at_ms: mem.store.full_synced_at_ms,
        paused: mem.store.paused,
        last_error: mem.store.last_error.clone(),
        plan_version: mem.store.plan_version,
        unindexable_gap: mem.store.unindexable_gap,
    })
}

/// 从 `/Find` 列表项取 `createDate`。只认官网顶层字段 `createDate`，
/// 不用 lastUpdate / firstSeenMs 等语义不同的字段兜底。
fn create_date_from_summary(summary: &OnlineModSummary) -> Option<String> {
    summary
        .create_date
        .clone()
        .or_else(|| pick_str(&summary.raw, &["createDate"]))
}

/// 解析官网无时区 ISO 时间串 `YYYY-MM-DDTHH:MM:SS[.fff]`。
///
/// 这是**纯比较基准**，不是时区换算：官网字段没有 offset，这里按同一固定基准
/// 解析成毫秒，只用于本地排序；绝不把它当作 UTC 再转换到本地时间。
fn parse_create_date_ms(text: &str) -> Option<i64> {
    let s = text.trim();
    if s.len() < 19 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') || bytes.get(10) != Some(&b'T')
    {
        return None;
    }
    if bytes.get(13) != Some(&b':') || bytes.get(16) != Some(&b':') {
        return None;
    }
    let year = s.get(0..4)?.parse::<i32>().ok()?;
    let month = s.get(5..7)?.parse::<u8>().ok()?;
    let day = s.get(8..10)?.parse::<u8>().ok()?;
    let hour = s.get(11..13)?.parse::<u8>().ok()?;
    let minute = s.get(14..16)?.parse::<u8>().ok()?;
    let second = s.get(17..19)?.parse::<u8>().ok()?;
    let rest = &s[19..];
    let nanos = if rest.is_empty() {
        0u32
    } else if let Some(frac) = rest.strip_prefix('.') {
        if frac.is_empty() || frac.len() > 9 || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let padded = format!("{frac:0<9}");
        padded.parse::<u32>().ok()?
    } else {
        // 当前列表/详情证据都是无时区格式；带 Z/offset 的变体不在本方案里猜测。
        return None;
    };
    let month = Month::try_from(month).ok()?;
    let date = Date::from_calendar_date(year, month, day).ok()?;
    let time = Time::from_hms_nano(hour, minute, second, nanos).ok()?;
    let dt = PrimitiveDateTime::new(date, time).assume_utc();
    let ns = dt.unix_timestamp_nanos();
    i64::try_from(ns / 1_000_000).ok()
}

fn index_item_from(summary: &OnlineModSummary) -> IndexItem {
    let create_date = create_date_from_summary(summary);
    let create_date_ms = create_date.as_deref().and_then(parse_create_date_ms);
    IndexItem {
        mod_id: summary.mod_id,
        title: summary.title.trim().to_string(),
        creator: summary.creator.clone().unwrap_or_default(),
        thumbnail: summary.thumbnail.clone().unwrap_or_default(),
        installs: summary.installs.unwrap_or(0),
        rating: summary.rating,
        tag_ids: summary.tag_ids.clone(),
        tag_names: summary.tag_names.clone(),
        last_update: pick_str(&summary.raw, &["lastUpdate", "lastUpdateDate", "updateDate"])
            .unwrap_or_default(),
        file_size: summary.file_size.filter(|size| *size > 0),
        create_date,
        create_date_ms,
        first_seen_ms: now_ms(),
        // 详情由后台补齐 / 详情命令单独写入，列表骨架构建时一律为空
        detail: None,
        detail_fetched_at: None,
        detail_status: None,
        detail_reason: None,
        detail_checked_at: None,
    }
}

/// 一页数据写入后的统计。`written` = 写入 / 更新的条目数（upsert 幂等，重复页不会重复插入），
/// `added` = 其中**本地原本没有**的条目数（v1.6 起用它区分「新增」与「更新」，也是补差是否见效的依据）
#[derive(Default, Clone, Copy, Debug)]
struct UpsertCount {
    written: usize,
    added: usize,
}

impl UpsertCount {
    fn updated(&self) -> usize {
        self.written.saturating_sub(self.added)
    }
}

/// upsert 一页数据（只动 items，不动进度）
fn upsert_items(store: &mut Store, items: &[OnlineModSummary]) -> UpsertCount {
    let mut count = UpsertCount::default();
    for summary in items {
        if summary.mod_id <= 0 || summary.title.trim().is_empty() {
            continue;
        }
        let key = summary.mod_id.to_string();
        let mut next = index_item_from(summary);
        // 首次出现时间保持不变（用于观察老模组是否被服务端下线）
        match store.items.get(&key) {
            Some(previous) => {
                next.first_seen_ms = previous.first_seen_ms;
                // 详情是后台补齐的昂贵数据（每条一次 /Detail 请求）：列表页 upsert
                // 只刷新骨架字段，绝不能把已取到的 detail 冲成 None。
                next.detail = previous.detail.clone();
                next.detail_fetched_at = previous.detail_fetched_at;
                next.detail_status = previous.detail_status.clone();
                next.detail_reason = previous.detail_reason.clone();
                next.detail_checked_at = previous.detail_checked_at;
                // createDate 是稳定元数据：新页没给 / 给空 / 给非法值时，
                // 保留已有有效值，绝不用本次空值或非法值覆盖历史有效日期。
                if next.create_date_ms.is_none() && previous.create_date_ms.is_some() {
                    next.create_date = previous.create_date.clone();
                    next.create_date_ms = previous.create_date_ms;
                } else if next.create_date.is_none() {
                    next.create_date = previous.create_date.clone();
                    next.create_date_ms = previous.create_date_ms;
                }
            }
            None => count.added += 1,
        }
        store.items.insert(key, next);
        count.written += 1;
    }
    count
}

/// 最新 `/Find` 列表成功返回后，索引开关开启时立即 upsert 一页。
/// 这是「用户不需要手动建索引」的最新数据链路；不推进主同步分区 cursor，
/// 也不触发整轮扫描，避免把一次普通浏览变成 830 页后台任务。
pub fn ingest_find_page(app: &tauri::AppHandle, items: &[OnlineModSummary]) {
    if items.is_empty() || !is_enabled(app) {
        return;
    }
    let Ok(mut guard) = ensure_loaded(app) else { return };
    let Some(mem) = guard.as_mut() else { return };
    let count = upsert_items(&mut mem.store, items);
    if count.written == 0 {
        return;
    }
    // 浏览触发的自动入库：把真正新增的条数累进持久计数（更新不算新增）
    if count.added > 0 {
        mem.store.new_mods_count = mem.store.new_mods_count.saturating_add(count.added);
    }
    mem.dirty = true;
    drop(guard);
    flush(app);
    log::info!(
        target: "index",
        "最新 /Find 自动入库：处理 {}，新增/更新 {}",
        items.len(),
        count.written
    );
}

/// 把一页写进内存索引，并把**当前分区**的游标往前推
fn apply_partition_page(
    app: &tauri::AppHandle,
    items: &[OnlineModSummary],
    cursor_after: i64,
    part_total: i64,
    global_total: i64,
) -> Result<UpsertCount, ApiFailure> {
    let mut guard = ensure_loaded(app).map_err(|e| ApiFailure::new("internal", e, None))?;
    let mem = guard
        .as_mut()
        .ok_or_else(|| ApiFailure::new("internal", user_err("index.storeNotReady", json!({})), None))?;
    let count = upsert_items(&mut mem.store, items);
    if let Some(part) = mem.store.partitions.get_mut(mem.store.active) {
        part.cursor = cursor_after;
        if part_total > 0 {
            part.total = part_total;
        }
    }
    if global_total > 0 {
        mem.store.total_count = global_total;
    }
    mem.store.updated_at_ms = now_ms();
    mem.dirty = true;
    Ok(count)
}

/// 刷新用：只 upsert 一个窗口的第 1 页（不推进分区游标）
fn apply_global_page(
    app: &tauri::AppHandle,
    items: &[OnlineModSummary],
    global_total: i64,
) -> Result<UpsertCount, ApiFailure> {
    let mut guard = ensure_loaded(app).map_err(|e| ApiFailure::new("internal", e, None))?;
    let mem = guard
        .as_mut()
        .ok_or_else(|| ApiFailure::new("internal", user_err("index.storeNotReady", json!({})), None))?;
    let count = upsert_items(&mut mem.store, items);
    if global_total > 0 {
        mem.store.total_count = global_total;
    }
    mem.store.updated_at_ms = now_ms();
    mem.dirty = true;
    Ok(count)
}

// ---------------- 增量补差（v1.6） ----------------
//
// 旧实现（v1.4 / v1.5）在「索引已完整扫过一轮」时只探主窗口第 1 页，然后**无条件**
// `done = true` + 「索引已是最新（N 条）」返回。API 全局总量从 41306 涨到 41323、
// 本地只有 41243 时，这一探只写 50 条、差值几十条永远补不上，每轮都误报「最新」。
// 现在把两件事分开：**探测**（拿 API 总量 + 刷新最新字段）与**是否已追平**（拿本地条数比目标）。
// 没追平就从第 2 页继续翻主窗口，追平即停 —— 不归零游标、不重爬整份计划。

/// 补差分页的目标条数：API 总量扣掉「已验证不可入库」的差值
fn catch_up_target(api_total: i64, unindexable_gap: i64) -> i64 {
    if api_total <= 0 {
        return 0;
    }
    let gap = unindexable_gap.clamp(0, api_total);
    api_total - gap
}

/// 补差分页的一步判定
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CatchUpStep {
    /// 还没追平：继续请求 `next_page`
    Continue,
    /// 本地条数已达目标（追平）
    CaughtUp,
    /// 已翻到 API 总量对应的最后一页，仍然差一点：剩下的是服务端有、但无法入库的条目
    LastPage,
    /// 本轮页数预算用尽（断点已落盘，下一轮接着补）
    Budget,
    /// 连续空页：服务端不再返回该页码的数据，避免异常响应把循环拖死
    Empty,
}

/// 补差分页的纯状态（不碰网络、不碰磁盘）：所有终止条件都在 [`CatchUpStep`] 里显式表达，
/// 便于单测覆盖「不追平不许停」这条规则。
struct CatchUpWindow {
    /// 追平目标（条数）
    target: i64,
    /// API 报的全局总量（中途可能涨，用最新值覆盖）
    api_total: i64,
    /// 本地索引当前条数（每写一页刷新一次）
    indexed: usize,
    /// 下一个要请求的页码（1 基）
    next_page: i64,
    /// 本轮已发出的补差请求数
    pages: u32,
    /// 本轮剩余页数预算
    budget: u32,
    /// 连续空页次数
    empty_streak: u32,
}

impl CatchUpWindow {
    fn new(
        api_total: i64,
        unindexable_gap: i64,
        indexed: usize,
        start_page: i64,
        budget: u32,
    ) -> Self {
        Self {
            target: catch_up_target(api_total, unindexable_gap),
            api_total,
            indexed,
            next_page: start_page.max(1),
            pages: 0,
            budget,
            empty_streak: 0,
        }
    }

    fn step(&self) -> CatchUpStep {
        // 总量未知：没有可验证的目标，只能按「翻到末页」收场，绝不谎报追平
        if self.target <= 0 {
            return CatchUpStep::LastPage;
        }
        if self.indexed as i64 >= self.target {
            return CatchUpStep::CaughtUp;
        }
        if self.api_total > 0 && self.next_page > last_page(self.api_total) {
            return CatchUpStep::LastPage;
        }
        if self.empty_streak >= 2 {
            return CatchUpStep::Empty;
        }
        if self.pages >= self.budget {
            return CatchUpStep::Budget;
        }
        CatchUpStep::Continue
    }

    /// 记一页结果：`page_items` = 本页返回条数（0 = 空页，用于空页兜底）
    fn record_page(&mut self, page_items: usize, indexed: usize, api_total: Option<i64>) {
        self.next_page = self.next_page.saturating_add(1);
        self.pages = self.pages.saturating_add(1);
        self.indexed = indexed;
        if page_items == 0 {
            self.empty_streak = self.empty_streak.saturating_add(1);
        } else {
            self.empty_streak = 0;
        }
        if let Some(total) = api_total.filter(|t| *t > 0) {
            // API 总量中途上涨：目标同步抬高，不能拿着旧目标提前收官
            if total > self.api_total {
                let raise = total - self.api_total;
                self.target = self.target.saturating_add(raise);
                self.api_total = total;
            }
        }
    }
}

/// 补差开始前把游标交回主窗口：中途被掐断时，下一轮直接从这一页续爬，不会重爬前面的页
fn prepare_catch_up(app: &tauri::AppHandle, start_page: i64) -> Result<(), ApiFailure> {
    let mut guard = ensure_loaded(app).map_err(|e| ApiFailure::new("internal", e, None))?;
    let mem = guard
        .as_mut()
        .ok_or_else(|| ApiFailure::new("internal", user_err("index.storeNotReady", json!({})), None))?;
    let Some(index) = mem
        .store
        .partitions
        .iter()
        .position(|p| p.q.is_empty() && p.tags.is_empty() && p.sort == SORTS[0])
    else {
        return Ok(());
    };
    if let Some(part) = mem.store.partitions.get_mut(index) {
        part.cursor = start_page.max(1);
        part.exhausted = false;
    }
    mem.store.active = index;
    mem.store.done = false;
    mem.dirty = true;
    Ok(())
}

/// 记录「已验证不可入库」的差值：翻到末页仍差这么多，就不是漏爬，而是服务端有、本地无法入库的条目
fn record_unindexable_gap(app: &tauri::AppHandle, gap: i64) -> Result<(), ApiFailure> {
    let mut guard = ensure_loaded(app).map_err(|e| ApiFailure::new("internal", e, None))?;
    let mem = guard
        .as_mut()
        .ok_or_else(|| ApiFailure::new("internal", user_err("index.storeNotReady", json!({})), None))?;
    let gap = gap.max(0);
    if mem.store.unindexable_gap != gap {
        mem.store.unindexable_gap = gap;
        mem.dirty = true;
    }
    Ok(())
}

/// 补差收尾：主窗口标记扫完，`done` 落 true。
/// `refresh_full` = 真的翻到了末页（等价于一次完整扫描），否则不动 `full_synced_at_ms`
fn finalize_catch_up(app: &tauri::AppHandle, refresh_full: bool) -> Result<(), ApiFailure> {
    mark_partition_exhausted(app, 0)?;
    advance_partition(app)?;
    let mut guard = ensure_loaded(app).map_err(|e| ApiFailure::new("internal", e, None))?;
    let mem = guard
        .as_mut()
        .ok_or_else(|| ApiFailure::new("internal", user_err("index.storeNotReady", json!({})), None))?;
    let now = now_ms();
    mem.store.done = true;
    mem.store.updated_at_ms = now;
    if refresh_full {
        mem.store.full_synced_at_ms = now;
    }
    mem.dirty = true;
    prune(&mut mem.store);
    Ok(())
}

/// 窗口唯一键：`sort|tags|q`。重建计划时用它把旧窗口的断点（cursor / exhausted）
/// 接过来，绝不因为换计划就把几万条进度归零。
fn partition_key(sort: &str, tags: &[i64], q: &str) -> String {
    let tags = tags.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(",");
    format!("{sort}|{tags}|{q}")
}

/// 继承旧窗口的断点；返回 `(窗口, 是否命中旧窗口)`
fn inherit_partition(
    previous: &std::collections::HashMap<String, Partition>,
    mut next: Partition,
) -> (Partition, bool) {
    let key = partition_key(&next.sort, &next.tags, &next.q);
    match previous.get(&key) {
        Some(old) => {
            next.cursor = old.cursor;
            next.total = old.total;
            next.exhausted = old.exhausted;
            (next, true)
        }
        None => (next, false),
    }
}

/// 重建遍历计划：主窗口（lastUpdate 全量）+ 其余排序 + 36 个 q 前缀 + 分类。
///
/// **增量重建**：按 `sort|tags|q` 匹配旧窗口并继承 `cursor / exhausted`，只有真正新增的
/// 窗口才从第 1 页开爬；`active` 直接指向第一个未完成的窗口，所以「重启 / 点继续」不会重爬。
///
/// **唯一的例外**：`plan_version < PLAN_VERSION` 时（例如 v3→v4 从「偏移量」改成「页码」），
/// 旧 cursor 的语义已经过期，必须不继承 —— 这是唯一一次从头翻，之后永远精确续传。
fn build_plan(app: &tauri::AppHandle, fetcher: &mut Fetcher) -> Result<(), ApiFailure> {
    // 先把旧窗口拍平成 map（只读内存，不碰网络）；版本不一致时故意留空
    let previous: std::collections::HashMap<String, Partition> = {
        let guard = ensure_loaded(app).map_err(|e| ApiFailure::new("internal", e, None))?;
        match guard.as_ref() {
            Some(mem) if mem.store.plan_version == PLAN_VERSION => mem
                .store
                .partitions
                .iter()
                .map(|p| (partition_key(&p.sort, &p.tags, &p.q), p.clone()))
                .collect(),
            Some(mem) => {
                log::warn!(
                    target: "index",
                    "计划版本 {} → {}：游标语义已变（偏移量 → 页码），本次从第 1 页重新翻一遍（条目全部保留）",
                    mem.store.plan_version,
                    PLAN_VERSION
                );
                std::collections::HashMap::new()
            }
            None => std::collections::HashMap::new(),
        }
    };
    let mut inherited = 0usize;
    let mut partitions: Vec<Partition> = Vec::new();
    for sort in SORTS.iter() {
        let next = Partition {
            sort: (*sort).to_string(),
            tags: Vec::new(),
            q: String::new(),
            label: (*sort).to_string(),
            cursor: 1,
            total: 0,
            exhausted: false,
        };
        let (next, hit) = inherit_partition(&previous, next);
        if hit {
            inherited += 1;
        }
        partitions.push(next);
    }
    // ① q 前缀窗口：每前缀只取第 1 页（探测官方 q 是否生效，不指望靠它切全集）
    for ch in PREFIX_CHARS.chars() {
        let next = Partition {
            sort: SORTS[0].to_string(),
            tags: Vec::new(),
            q: ch.to_string(),
            label: format!("q={ch}"),
            cursor: 1,
            total: 0,
            exhausted: false,
        };
        let (next, hit) = inherit_partition(&previous, next);
        if hit {
            inherited += 1;
        }
        partitions.push(next);
    }
    // ② 分类窗口（保留：每个标签只看最热门的一截，成本很低）
    match fetcher.tags() {
        Ok(tags) => {
            let mut seen = std::collections::HashSet::new();
            for tag in tags {
                if tag.mod_type_id <= 0 || !seen.insert(tag.mod_type_id) {
                    continue;
                }
                if partitions.len() >= MAX_PARTITIONS {
                    break;
                }
                let next = Partition {
                    sort: TAG_SORT.to_string(),
                    tags: vec![tag.mod_type_id],
                    q: String::new(),
                    label: tag.mod_type_name.clone(),
                    cursor: 1,
                    total: 0,
                    exhausted: false,
                };
                let (next, hit) = inherit_partition(&previous, next);
                if hit {
                    inherited += 1;
                }
                partitions.push(next);
            }
        }
        Err(err) => log::warn!(
            target: "index",
            "拉取分类字典失败（{}），本轮只扫排序与 q 前缀窗口",
            err.message
        ),
    }
    // q 参数探测：官方到底认不认 q（1 个请求，失败不影响计划）。
    // 认不认都不影响主窗口的全量翻页，只是给日志一个结论。
    let known_total = snapshot(app).map(|s| s.total).unwrap_or(0);
    match fetcher.find(1, SORTS[0], &[], "a") {
        Ok(probe) => {
            let q_total = probe.total_count.unwrap_or(0);
            let effective = known_total > 0 && (q_total as f64) < known_total as f64 * 0.95;
            log::info!(
                target: "index",
                "q 参数探测：q=a → 该窗口总量 {}（全局 {}）→ {}",
                q_total,
                known_total,
                if effective { "生效" } else { "未生效/被忽略" }
            );
        }
        Err(err) => log::warn!(target: "index", "q 参数探测失败：{}", err.message),
    }
    // 旧计划里派生出来的窗口（本次没重建到的）也要保留，否则派生层的断点就丢了
    let mut kept_appended = 0usize;
    for (key, old) in previous.iter() {
        if partitions.iter().any(|p| partition_key(&p.sort, &p.tags, &p.q) == *key) {
            continue;
        }
        if partitions.len() >= MAX_PARTITIONS {
            break;
        }
        partitions.push(old.clone());
        kept_appended += 1;
    }
    // active 指向第一个未完成的窗口：已完成的窗口重启后一律跳过（不发请求）
    let active = partitions.iter().position(|p| !p.exhausted).unwrap_or(partitions.len());
    let done = active >= partitions.len();
    let resume = partitions.get(active).map(|p| (p.label.clone(), p.q.clone(), p.cursor));

    let mut guard = ensure_loaded(app).map_err(|e| ApiFailure::new("internal", e, None))?;
    let mem = guard
        .as_mut()
        .ok_or_else(|| ApiFailure::new("internal", user_err("index.storeNotReady", json!({})), None))?;
    log::info!(
        target: "index",
        "索引遍历计划已重建（v{PLAN_VERSION}）：{} 个窗口（排序 {} + q 前缀 {} + 分类/派生 {}），继承断点 {} 个，保留旧派生窗口 {} 个",
        partitions.len(),
        SORTS.len(),
        PREFIX_CHARS.chars().count(),
        partitions.len().saturating_sub(SORTS.len() + PREFIX_CHARS.chars().count()),
        inherited,
        kept_appended
    );
    if let Some((label, q, cursor)) = resume {
        log::info!(
            target: "index",
            "断点续传：从窗口「{}」（q={}）的 start={} 继续，已完成 {} / {} 个窗口",
            label,
            if q.is_empty() { "-" } else { q.as_str() },
            cursor,
            active,
            partitions.len()
        );
    }
    mem.store.partitions = partitions;
    mem.store.active = active;
    mem.store.done = done;
    // 老计划换新：清掉「上次中断」标记，否则状态栏会一直挂着上一轮的错误
    mem.store.last_error.clear();
    mem.store.last_error_at_ms = 0;
    mem.store.plan_version = PLAN_VERSION;
    mem.store.updated_at_ms = now_ms();
    mem.dirty = true;
    Ok(())
}

/// v1.5：**已删除 derive_next_level / mark_partition_truncated**。
/// 所谓「start=851 深翻页截断」其实是把页码当偏移量用的 bug（见模块注释），
/// 修正分页后根本不存在截断，也就不再需要派生窗口。

/// v1.4：**已删除 reset_plan**。原逻辑会在「全局总量变化 / 满 7 天 / 点继续」时
/// 把所有游标归 1，等于让几万条从头重爬（几小时）。现在任何路径都不再重置游标。

fn current_partition(app: &tauri::AppHandle) -> Result<Option<Partition>, ApiFailure> {
    let guard = ensure_loaded(app).map_err(|e| ApiFailure::new("internal", e, None))?;
    let mem = guard
        .as_ref()
        .ok_or_else(|| ApiFailure::new("internal", user_err("index.storeNotReady", json!({})), None))?;
    Ok(mem.store.partitions.get(mem.store.active).cloned())
}

fn advance_partition(app: &tauri::AppHandle) -> Result<(), ApiFailure> {
    let mut guard = ensure_loaded(app).map_err(|e| ApiFailure::new("internal", e, None))?;
    let mem = guard
        .as_mut()
        .ok_or_else(|| ApiFailure::new("internal", user_err("index.storeNotReady", json!({})), None))?;
    mem.store.active += 1;
    mem.dirty = true;
    Ok(())
}

/// 标记当前分区扫完（真空页 / 游标越过总量：这窗口真的没数据了）
fn mark_partition_exhausted(app: &tauri::AppHandle, part_total: i64) -> Result<(), ApiFailure> {
    let mut guard = ensure_loaded(app).map_err(|e| ApiFailure::new("internal", e, None))?;
    let mem = guard
        .as_mut()
        .ok_or_else(|| ApiFailure::new("internal", user_err("index.storeNotReady", json!({})), None))?;
    if let Some(part) = mem.store.partitions.get_mut(mem.store.active) {
        part.exhausted = true;
        if part_total > 0 {
            part.total = part_total;
        }
    }
    mem.dirty = true;
    Ok(())
}

fn finalize(app: &tauri::AppHandle, done: bool) -> Result<(), ApiFailure> {
    let mut guard = ensure_loaded(app).map_err(|e| ApiFailure::new("internal", e, None))?;
    let mem = guard
        .as_mut()
        .ok_or_else(|| ApiFailure::new("internal", user_err("index.storeNotReady", json!({})), None))?;
    let now = now_ms();
    mem.store.done = done;
    mem.store.updated_at_ms = now;
    if done {
        mem.store.full_synced_at_ms = now;
        // 完整扫完：上一次的中断原因不再有意义，不清掉会让 24h 闸门永久失效
        mem.store.last_error.clear();
        mem.store.last_error_at_ms = 0;
    }
    mem.dirty = true;
    prune(&mut mem.store);
    Ok(())
}

fn set_phase(phase: &str, message: &str) {
    let mut rt = lock_runtime();
    rt.phase = phase.to_string();
    rt.message = message.to_string();
}

/// 把「用户主动暂停」落到索引文件：重启后界面仍然是「已暂停」，不会自动续爬
fn mark_paused(app: &tauri::AppHandle, paused: bool) {
    if let Ok(mut guard) = ensure_loaded(app) {
        if let Some(mem) = guard.as_mut() {
            if mem.store.paused != paused {
                mem.store.paused = paused;
                mem.dirty = true;
            }
        }
    }
    flush(app);
}

/// 记录中断原因 + 把 `done` 拉回 false（**被掐断绝不能留下 🟢 已就绪**）。
/// 分区游标已经在每页成功后写进内存，这里 flush 一次就等于「存盘断点」。
fn mark_interrupted(app: &tauri::AppHandle, message: &str) {
    if let Ok(mut guard) = ensure_loaded(app) {
        if let Some(mem) = guard.as_mut() {
            mem.store.last_error = message.to_string();
            mem.store.last_error_at_ms = now_ms();
            mem.store.done = false;
            mem.dirty = true;
        }
    }
    flush(app);
}

// ---------------- 同步主流程 ----------------

fn begin_run() -> Result<(), ApiFailure> {
    let mut rt = lock_runtime();
    if rt.syncing {
        return Err(ApiFailure::new("busy", user_err("index.alreadyRunning", json!({})), None));
    }
    // createDate 历史补齐与主索引同步共用 /Find 限速通道：补齐运行期间禁止启动主同步，
    // 避免两条 830 页级别的循环同时打官网。
    if rt.backfill_running {
        return Err(ApiFailure::new("busy", user_err("index.createDateBusy", json!({})), None));
    }
    // 详情静默补齐同样走 /api：运行期间不再起第二条循环，避免两条线程同时打官网
    if rt.detail_running {
        return Err(ApiFailure::new("busy", user_err("index.alreadyRunning", json!({})), None));
    }
    let now = now_ms();
    if rt.cooldown_until_ms > now {
        let minutes = (rt.cooldown_until_ms - now + 59_999) / 60_000;
        return Err(ApiFailure::new(
            "cooling",
            format!("服务端限流，索引同步将在约 {minutes} 分钟后重试"),
            None,
        ));
    }
    rt.syncing = true;
    rt.phase = "checking".to_string();
    rt.message = user_err("index.preparing", json!({}));
    Ok(())
}

fn end_run(phase: &str, message: &str, cooldown_ms: u64) {
    let mut rt = lock_runtime();
    rt.syncing = false;
    rt.phase = phase.to_string();
    rt.message = message.to_string();
    if cooldown_ms > 0 {
        rt.cooldown_until_ms = now_ms().saturating_add(cooldown_ms);
    }
}

fn is_rate_limited(err: &ApiFailure) -> bool {
    if err.status == Some(429) {
        return true;
    }
    let text = err.message.to_lowercase();
    text.contains("429") || text.contains("too many") || text.contains("quota") || text.contains("rate limit")
}

fn phase_for(err: &ApiFailure) -> &'static str {
    if err.kind == "unauthenticated" {
        "needLogin"
    } else if err.kind == "network" {
        "paused"
    } else {
        "error"
    }
}

/// 一轮同步（阻塞，调用方负责丢进 `spawn_blocking` 或后台线程）。
///
/// `reason` 用于日志与手动强制：startup | settings | resume | login | manual。
/// `manual` 会绕过 24h 新鲜度闸门，保证用户主动点击「立即更新索引」真的发请求。
pub fn sync_blocking(app: &tauri::AppHandle, reason: &str) -> Result<SyncReport, ApiFailure> {
    // 开关关闭：一个请求都不发（本地搜索仍然可用，只是只查已缓存的条目）
    if !is_enabled(app) {
        return Err(ApiFailure::new("disabled", user_err("index.disabledByUser", json!({})), None));
    }
    // 会话已结束（退出登录）：一个请求都不发，避免拿失效 Cookie 把 401 刷满
    if crate::online::session::is_sync_cancelled() {
        set_phase("needLogin", CANCEL_MESSAGE);
        emit_progress(app);
        return Err(ApiFailure::new("cancelled", CANCEL_MESSAGE.to_string(), None));
    }
    begin_run()?;
    // 能走到这一步说明用户点了「继续索引」或触发了新一轮：
    // 清掉暂停标记、清掉上次中断原因，否则上一轮的残留会把这一轮直接误停。
    clear_pause_request();
    mark_paused(app, false);
    let started = now_ms();
    // 无论成功失败都把已拿到的进度落盘：断点续传的前提
    // 手动同步（含设置页「立即更新索引」）与「继续索引」一样必须真的发请求，
    // 不能让 24h 新鲜度闸门把用户主动操作变成一次空跳过。
    let mut result = scan(app, reason == "resume" || reason == "manual");
    flush(app);
    match &mut result {
        Ok(report) => {
            let phase = if report.done || report.skipped { "done" } else { "paused" };
            // 只有“完整成功”才记录为今日同步结果；skipped 是新鲜度闸门，不算一次同步。
            if !report.skipped {
                record_last_sync(
                    report.done,
                    report.done,
                    report.added,
                    report.updated,
                    report.failed,
                    reason,
                );
                // 持久化「上次更新新增」：金额取本轮真实新增（更新不算），0 也写明避免旧数字残留
                set_new_mods_count(app, report.added);
            }
            log::info!(
                target: "index",
                "索引同步结束（{reason}）：新增 {} 更新 {} 失败 {}；{}（本轮 {} 页 / 写入 {} 条，总计 {} 条，用时 {}ms）",
                report.added,
                report.updated,
                report.failed,
                report.message,
                report.pages,
                report.fetched,
                report.indexed,
                now_ms().saturating_sub(started)
            );
            end_run(phase, &report.message, 0);
            emit_progress(app);
            result
        }
        Err(err) => {
            let cooldown = if is_rate_limited(err) { COOLDOWN_MS } else { 0 };
            // 失败也是一轮“已结束”的同步：complete=true / ok=false，底栏据此显示“今日同步失败”；
            // 部分分页 / 暂停（scan 返回 Ok(done=false)）仍是 complete=false，不能冒充失败或成功。
            record_last_sync(false, true, 0, 0, 1, reason);
            log::warn!(
                target: "index",
                "索引同步中断（{reason}）：failed=1（本轮未完成，新增/更新未计入）；{}（{}ms，冷却={}ms）",
                err.message,
                now_ms().saturating_sub(started),
                cooldown
            );
            let phase = phase_for(err);
            // 401 一律给可执行的一句话（界面红点直接用），不把底层英文错误推给用户
            let message = if phase == "needLogin" {
                NEED_LOGIN_MESSAGE.to_string()
            } else {
                err.message.clone()
            };
            // 被网络/代理/服务端掐断：分区游标已落到磁盘，但 done 必须回 false，
            // 否则下次启动会被 24h 新鲜度闸门当成「已就绪」直接跳过（老 bug）。
            mark_interrupted(app, &message);
            end_run(phase, &message, cooldown);
            emit_progress(app);
            result
        }
    }
}

fn scan(app: &tauri::AppHandle, force: bool) -> Result<SyncReport, ApiFailure> {
    let mut report = SyncReport::default();
    let snap = snapshot(app)?;
    report.indexed = snap.items;
    report.total_count = snap.total;
    report.done = snap.done;
    // 老计划（没有 q 前缀窗口）：只重建窗口列表，条目全部保留
    let plan_stale = snap.partitions > 0 && snap.plan_version < PLAN_VERSION;

    // ① 新鲜度闸门：完整扫过一轮且在 24h 内 → 一个请求都不发。
    //    以下三种情况绝不放行闸门：
    //    - 有断点（暂停中 / 上次中断过）；
    //    - 计划结构过期（老版本没有 q 窗口，必须重建后接着爬）；
    //    - 用户主动触发的「继续索引 / 立即更新索引」（force = true，强探一次，不受 24h / 7d 限制）。
    let interrupted = snap.paused || !snap.last_error.is_empty();
    if snap.done
        && !interrupted
        && !plan_stale
        && !force
        && now_ms().saturating_sub(snap.updated_at_ms) < INCREMENTAL_INTERVAL_MS
    {
        report.skipped = true;
        report.message = format!("索引已是最新（{} 条）", snap.items);
        return Ok(report);
    }

    set_phase("syncing", &user_err("index.connecting", json!({})));
    // 让界面立刻从「未开始 / 旧进度」切到 🟡 同步中，不用等第一页回来
    emit_progress(app);
    // v1.2：未登录就别浪费请求了。官方 `/Find` 匿名一律 401，
    // 「先打一次再降级」只会把日志刷满；直接给出可执行状态，等用户登录。
    if crate::online::session::current_cookie_header(app).is_err() {
        set_phase("needLogin", NEED_LOGIN_MESSAGE);
        emit_progress(app);
        return Err(auth_failed_error());
    }
    let mut fetcher = Fetcher::new(app)?;
    let mut global_total = snap.total;

    // 重启后先把「从哪里继续」写进日志，方便核对断点是否生效
    if snap.partitions > 0 {
        if let Ok(Some(part)) = current_partition(app) {
            log::info!(
                target: "index",
                "断点续传：从窗口「{}」（q={}）的 start={} 继续，已完成 {} / {} 个窗口，已收录 {} 条",
                part.label,
                if part.q.is_empty() { "-" } else { part.q.as_str() },
                part.cursor,
                snap.active,
                snap.partitions,
                snap.items
            );
        }
    }

    // ② 计划：没有就建一个；计划结构过期（没有 q 窗口）一律重建；
    //    完整扫过一轮则先探一个窗口，判断要不要重扫
    if snap.partitions == 0 || plan_stale {
        if plan_stale {
            log::info!(
                target: "index",
                "遍历计划结构过期（文件={} 期望={}）：保留 {} 条已爬数据，只重建窗口列表",
                snap.plan_version,
                PLAN_VERSION,
                snap.items
            );
        }
        build_plan(app, &mut fetcher)?;
        report.pages += 1; // /Tags 也算一次请求
    } else if snap.done {
        // v1.6 修复（本段的旧逻辑就是 bug 现场）：以前探一页 → 写一页 → **无条件**
        // `done = true` + 「索引已是最新（N 条）」返回，于是 API 总量涨了、本地没追平也照报「最新」，
        // 每轮只拉 50 条，差值几十条永远补不上。现在探测与「是否追平」分开判断。
        sleep_gap();
        let probe = fetcher.find(1, SORTS[0], &[], "")?;
        report.pages += 1;
        if let Some(total) = probe.total_count.filter(|t| *t > 0) {
            global_total = total;
        }
        let probe_count = apply_global_page(app, &probe.items, global_total)?;
        report.fetched += probe_count.written;
        report.added += probe_count.added;
        let indexed_now = snapshot(app).map(|s| s.items).unwrap_or(snap.items);
        let target = catch_up_target(global_total, snap.unindexable_gap);
        let gap = (global_total - indexed_now as i64).max(0);
        let needs_catch_up = target > 0 && (indexed_now as i64) < target;
        let stale_full = now_ms().saturating_sub(snap.full_synced_at_ms) >= FULL_SYNC_INTERVAL_MS;
        let grown = global_total != snap.total;
        log::info!(
            target: "index",
            "增量探测：API 总量 {} 条，本地索引 {} 条，差值 {} 条（已确认不可入库 {} 条，追平目标 {} 条）；第 1 页 {} 条（新增 {} / 更新 {}）；总量变化={}，距上次完整扫描过久={} → {}",
            global_total,
            indexed_now,
            gap,
            snap.unindexable_gap,
            target,
            probe.items.len(),
            probe_count.added,
            probe_count.updated(),
            grown,
            stale_full,
            if needs_catch_up { "继续分页补差" } else { "已追平，快速结束" }
        );
        report.indexed = indexed_now;
        report.total_count = global_total;
        if global_total <= 0 {
            // API 没报总量：既无法证明追平，也不该凭空补差，只报告事实
            report.done = true;
            report.message = format!("索引已是最新（{} 条，API 未返回总量）", indexed_now);
            finalize_report_counts(&mut report);
            return Ok(report);
        }
        if !needs_catch_up {
            report.done = true;
            report.message = format!("索引已是最新（{} / {} 条）", indexed_now, global_total);
            finalize_report_counts(&mut report);
            return Ok(report);
        }

        // 补差分页：从第 2 页起接着翻主窗口（lastUpdate、无 q、无 tags），
        // 只翻「还没追平」的这部分，绝不把游标归零重爬整份计划。
        let start_page = 2;
        prepare_catch_up(app, start_page)?;
        let mut window = CatchUpWindow::new(
            global_total,
            snap.unindexable_gap,
            indexed_now,
            start_page,
            MAX_PAGES_PER_RUN.saturating_sub(report.pages),
        );
        let mut added_total = probe_count.added;
        let mut stop_step = CatchUpStep::Continue;
        loop {
            // 与主循环同一套收手条件：退出登录 / 暂停 / 开关关闭
            if crate::online::session::is_sync_cancelled() {
                mark_interrupted(app, CANCEL_MESSAGE);
                set_phase("needLogin", CANCEL_MESSAGE);
                emit_progress(app);
                return Err(ApiFailure::new("cancelled", CANCEL_MESSAGE.to_string(), None));
            }
            if is_pause_requested() {
                mark_paused(app, true);
                stop_step = CatchUpStep::Budget;
                break;
            }
            if !is_enabled(app) {
                stop_step = CatchUpStep::Budget;
                break;
            }
            let step = window.step();
            if step != CatchUpStep::Continue {
                stop_step = step;
                break;
            }
            let page = window.next_page;
            sleep_gap();
            let result = fetcher.find(page, SORTS[0], &[], "")?;
            report.pages += 1;
            let page_total = result.total_count.filter(|t| *t > 0);
            if let Some(total) = page_total {
                global_total = total;
            }
            if result.items.is_empty() {
                // 空页只可能是「页码越界 / 服务端异常」：记一次，靠 `empty_streak` 与末页上限收场
                log::warn!(
                    target: "index",
                    "增量补差：第 {} 页返回空页（API 总量 {}，本地 {}），停止补差",
                    page,
                    global_total,
                    window.indexed
                );
                let _ = apply_partition_page(app, &result.items, page + 1, 0, global_total)?;
                window.record_page(0, window.indexed, page_total);
                continue;
            }
            let count = apply_partition_page(
                app,
                &result.items,
                page + 1,
                page_total.unwrap_or(0),
                global_total,
            )?;
            report.fetched += count.written;
            report.added += count.added;
            added_total += count.added;
            let indexed_now = snapshot(app).map(|s| s.items).unwrap_or(window.indexed);
            window.record_page(result.items.len(), indexed_now, page_total);
            set_phase(
                "syncing",
                &format!(
                    "正在补差索引 {} / {} 条（第 {} 页）",
                    indexed_now, global_total, page
                ),
            );
            emit_progress(app);
            log::info!(
                target: "index",
                "增量补差：第 {} 页 {} 条（新增 {} / 更新 {}），本地 {} / API {} 条；{}",
                page,
                result.items.len(),
                count.added,
                count.updated(),
                indexed_now,
                global_total,
                if window.indexed as i64 >= window.target {
                    "已追平，停止分页"
                } else {
                    "继续分页"
                }
            );
            std::thread::sleep(Duration::from_millis(PAGE_REST_MS));
            if report.pages % FLUSH_EVERY_PAGES == 0 {
                flush(app);
            }
        }

        let final_indexed = snapshot(app).map(|s| s.items).unwrap_or(indexed_now);
        report.indexed = final_indexed;
        report.total_count = global_total;
        match stop_step {
            CatchUpStep::CaughtUp => {
                // 本地已达目标：主窗口收尾，done = true（这次没翻到底，所以不刷新 full_synced_at）
                record_unindexable_gap(app, (global_total - final_indexed as i64).max(0))?;
                finalize_catch_up(app, false)?;
                report.done = true;
                report.message = format!(
                    "索引已追平（本地 {} / API {} 条，本轮新增 {} 条）",
                    final_indexed, global_total, added_total
                );
                log::info!(
                    target: "index",
                    "增量补差完成：本地 {} 条，API 总量 {} 条，本轮新增 {} 条，共 {} 页",
                    final_indexed, global_total, added_total, window.pages
                );
            }
            CatchUpStep::LastPage => {
                // 真翻到了末页：剩下的是服务端有、但本地无法入库的条目，记成容差，下一轮不再为它重爬
                let leftover = (global_total - final_indexed as i64).max(0);
                record_unindexable_gap(app, leftover)?;
                finalize_catch_up(app, true)?;
                report.done = true;
                report.message = format!(
                    "索引已翻到末页：本地 {} / API {} 条（{} 条为服务端返回但无法入库，已记为容差）",
                    final_indexed, global_total, leftover
                );
                log::info!(
                    target: "index",
                    "增量补差翻到末页：本地 {} 条，API 总量 {} 条，不可入库 {} 条；本轮新增 {} 条，共 {} 页",
                    final_indexed, global_total, leftover, added_total, window.pages
                );
            }
            CatchUpStep::Empty => {
                let leftover = (global_total - final_indexed as i64).max(0);
                report.done = false;
                report.message = format!(
                    "已收录 {} / {} 条，服务端连续返回空页，本轮补差中止",
                    final_indexed, global_total
                );
                log::warn!(
                    target: "index",
                    "增量补差被空页中止：本地 {} 条，API 总量 {} 条，剩余 {} 条",
                    final_indexed, global_total, leftover
                );
            }
            CatchUpStep::Budget | CatchUpStep::Continue => {
                report.done = false;
                report.message = if is_pause_requested() {
                    user_err("index.paused", json!({}))
                } else if !is_enabled(app) {
                    user_err("index.disabled", json!({}))
                } else {
                    user_err("index.reachedLimit", json!({}))
                };
                log::info!(
                    target: "index",
                    "增量补差暂停：本地 {} / API {} 条，等下一轮从断点继续（本轮 {} 页 / 新增 {} 条）",
                    final_indexed, global_total, window.pages, added_total
                );
            }
        }
        finalize_report_counts(&mut report);
        return Ok(report);
    }

    // ③ 分区遍历：每个窗口独立游标；空页只代表「这个窗口到头了」
    let mut capped = false;
    // 401 自动重登预算：每轮同步最多一次
    let mut relogin_used = false;
    let mut stop_note = String::new();
    let mut done = false;
    loop {
        // 每一页开始前先看「会话是否已结束」：退出登录后立刻收手，
        // 绝不再拿失效 Cookie 去刷 401（旧实现正是死循环的源头）
        if crate::online::session::is_sync_cancelled() {
            log::warn!(
                target: "index",
                "会话已结束：本轮第 {} 个请求之前中断索引同步",
                report.pages + 1
            );
            mark_interrupted(app, CANCEL_MESSAGE);
            stop_note = CANCEL_MESSAGE.to_string();
            emit_progress(app);
            break;
        }
        // 用户点了「暂停」：保留分区游标立即收手，done 绝不置 true
        if is_pause_requested() {
            mark_paused(app, true);
            stop_note = user_err("index.paused", json!({}));
            break;
        }
        if report.pages >= MAX_PAGES_PER_RUN {
            stop_note = user_err("index.reachedLimit", json!({}));
            break;
        }
        // v1.2：用户在设置里把开关关掉 → 立刻停下，不再发任何请求
        if !is_enabled(app) {
            stop_note = user_err("index.disabled", json!({}));
            break;
        }
        if snapshot(app).map(|s| s.items).unwrap_or(0) >= MAX_ITEMS {
            capped = true;
            stop_note = format!("已达 {MAX_ITEMS} 条上限，索引不再增长");
            break;
        }
        let Some(part) = current_partition(app)? else {
            done = true;
            break;
        };
        if part.exhausted {
            // 已完成的窗口重启后直接跳过，一个请求都不发
            advance_partition(app)?;
            continue;
        }
        // 页码语义：`cursor` = 第几页。主窗口一直翻到最后一页，其余窗口只取第 1 页
        let limit = page_limit(&part);
        if part.cursor > limit || (part.total > 0 && part.cursor > last_page(part.total)) {
            mark_partition_exhausted(app, part.total)?;
            advance_partition(app)?;
            continue;
        }
        if report.pages > 0 {
            sleep_gap();
        }
        // 网络类错误（TLS close_notify / 连接重置 / 超时）不当作任务失败：
        // 等 3 秒重试**同一页**，连续 3 次都失败才真正中断（断点已落盘，下次接着爬）。
        // 401（unauthenticated）/限流都不是重试能解决的，一律立即返回。
        let mut attempt = 0u32;
        let result = loop {
            match fetcher.find(part.cursor, &part.sort, &part.tags, &part.q) {
                Ok(result) => break result,
                Err(err) => {
                    // 会话已结束（退出登录）：**绝不自动重登**，
                    // 否则 ensure_session 会把凭证重新拉回来，形成 401 死循环
                    if crate::online::session::is_sync_cancelled() {
                        log::warn!(
                            target: "index",
                            "会话已结束：第 {} 页返回 {}，中断本轮同步（不尝试自动重登）",
                            part.cursor,
                            err.kind
                        );
                        mark_interrupted(app, CANCEL_MESSAGE);
                        emit_progress(app);
                        flush(app);
                        return Err(ApiFailure::new(
                            "cancelled",
                            CANCEL_MESSAGE.to_string(),
                            err.status,
                        ));
                    }
                    // 401：先静默重登一次（每轮最多 1 次），成功就重试同一页，断点不丢
                    if err.kind == "unauthenticated" && !relogin_used {
                        relogin_used = true;
                        if let Err(fail) = relogin_and_refresh(app, &mut fetcher, part.cursor) {
                            flush(app);
                            set_phase("needLogin", NEED_LOGIN_MESSAGE);
                            emit_progress(app);
                            return Err(fail);
                        }
                        continue;
                    }
                    if err.kind != "network" || attempt >= PAGE_RETRY_TIMES {
                        if attempt > 0 {
                            log::warn!(
                                target: "index",
                                "第 {} 页重试 {} 次仍失败，中断本轮：{}",
                                part.cursor,
                                attempt,
                                err.message
                            );
                        }
                        flush(app);
                        return Err(err);
                    }
                    attempt += 1;
                    log::warn!(
                        target: "index",
                        "第 {} 页请求失败（{}）：{}，{}ms 后重试（{}/{}）",
                        part.cursor,
                        err.kind,
                        err.message,
                        PAGE_RETRY_DELAY_MS,
                        attempt,
                        PAGE_RETRY_TIMES
                    );
                    // 状态栏也告诉用户「在重试」，不要看起来像卡死了
                    set_phase(
                        "syncing",
                        &format!(
                            "网络不稳定，正在重试第 {} 页（{}/{}）",
                            part.cursor, attempt, PAGE_RETRY_TIMES
                        ),
                    );
                    emit_progress(app);
                    std::thread::sleep(Duration::from_millis(PAGE_RETRY_DELAY_MS));
                }
            }
        };
        report.pages += 1;
        let part_total = result.total_count.unwrap_or(0);
        // 全局总量只允许由「主窗口」（无 q、无 tags、lastUpdate）提供，否则会被子集总量污染
        if part.tags.is_empty() && part.q.is_empty() && part.sort == SORTS[0] && part_total > 0 {
            global_total = part_total;
        }
        // q 参数探测（run 只取第 1 页，代价 1 个请求）：验证官方到底认不认 q
        if !part.q.is_empty() && part.cursor <= 1 {
            let effective = global_total > 0
                && (part_total as f64) < (global_total as f64) * 0.95;
            log::info!(
                target: "index",
                "q 参数探测：q={} → 该窗口总量 {}（全局 {}）→ {}",
                part.q,
                part_total,
                global_total,
                if effective { "生效" } else { "未生效/被忽略" }
            );
            if !effective {
                mark_partition_exhausted(app, part_total)?;
                advance_partition(app)?;
                continue;
            }
        }
        if result.items.is_empty() {
            // 页码越过末页：真没数据了，该窗口结束
            log::info!(
                target: "index",
                "窗口「{}」（q={}）第 {} 页为空，该窗口结束（总量 {}）",
                part.label,
                if part.q.is_empty() { "-" } else { part.q.as_str() },
                part.cursor,
                part.total.max(part_total)
            );
            mark_partition_exhausted(app, part_total)?;
            advance_partition(app)?;
            continue;
        }
        // 页码 +1（不是 + 每页条数）：这就是之前「只能爬到 850」的根源
        let next_page = part.cursor + 1;
        let upsert = apply_partition_page(
            app,
            &result.items,
            next_page,
            part_total,
            global_total,
        )?;
        report.fetched += upsert.written;
        report.added += upsert.added;
        let current = snapshot(app)?;
        report.indexed = current.items;
        report.total_count = global_total;
        set_phase(
            "syncing",
            &format!(
                "正在建立索引 {} 条（第 {} 页，窗口 {}/{}）",
                current.items,
                next_page.saturating_sub(1),
                (current.active + 1).min(current.partitions),
                current.partitions
            ),
        );
        // 每批成功入库就推一次进度：前端边爬边搜，不用等全部爬完
        emit_progress(app);
        // 每成功一页强制休眠：官方对连续翻页会静默返回空页（等于把你掐断）
        std::thread::sleep(Duration::from_millis(PAGE_REST_MS));
        if report.pages % FLUSH_EVERY_PAGES == 0 {
            flush(app);
        }
        // 下一页越过上限 / 超过末页：该窗口收尾
        if next_page > limit || (part_total > 0 && next_page > last_page(part_total)) {
            mark_partition_exhausted(app, part_total.max(part.total))?;
            advance_partition(app)?;
        }
    }

    let finished = done && !capped;
    finalize(app, finished)?;
    // 计划全部走完但覆盖严重不足：先把事实写进日志（现在是真正的异常，不再正常）
    if finished && global_total > 0 {
        let reach = snapshot(app).map(|s| s.items).unwrap_or(0);
        if (reach as f64) < global_total as f64 * 0.9 {
            log::warn!(
                target: "index",
                "遍历计划已全部走完，但只覆盖 {} / {} 条：检查主窗口（lastUpdate）是否被提前标成 exhausted",
                reach,
                global_total
            );
        }
    }
    report.done = finished;
    report.capped = capped;
    report.indexed = snapshot(app).map(|s| s.items).unwrap_or(report.indexed);
    report.total_count = snapshot(app).map(|s| s.total).unwrap_or(global_total);
    report.scanned = report.indexed as i64;
    report.message = if finished {
        format!("索引建立完成（{} 条）", report.indexed)
    } else if !stop_note.is_empty() {
        stop_note
    } else {
        format!("已收录 {} 条，后台会继续补充", report.indexed)
    };
    finalize_report_counts(&mut report);
    Ok(report)
}

/// 启动时的后台同步：等首屏稳定后跑一轮，失败只记日志（绝不弹窗、绝不重试刷屏）
pub fn spawn_background(app: tauri::AppHandle) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(BG_START_DELAY_SECS));
        // v1.2：开关未开 → 启动后一个爬取请求都不发，只把状态标成「未开启」
        if !is_enabled(&app) {
            set_phase("disabled", &user_err("index.disabledByUser", json!({})));
            emit_progress(&app);
            log::info!(target: "index", "本地索引未开启（设置 → 通用），跳过后台同步");
            return;
        }
        // v1.2：未登录 → 一个请求都不发，直接把状态标成「请先登录」推给前端
        // （页面上的红点 + 登录按钮就是从此处来的），登录后由前端重新触发
        if crate::online::session::current_cookie_header(&app).is_err() {
            set_phase("needLogin", NEED_LOGIN_MESSAGE);
            emit_progress(&app);
            log::info!(target: "index", "未登录，跳过后台索引同步（登录后会自动继续）");
            return;
        }
        // 上一轮是用户主动暂停的：启动后不自动续爬，等用户点「继续索引」
        if snapshot(&app).map(|s| s.paused).unwrap_or(false) {
            set_phase("paused", &user_err("index.paused", json!({})));
            emit_progress(&app);
            log::info!(target: "index", "索引处于暂停状态，跳过后台自动续爬");
            return;
        }
        match sync_blocking(&app, "startup") {
            Ok(_) => {
                // 索引骨架建好之后顺带把详情静默补一遍（同一开关、同一限速通道；
                // 互斥失败只是「这次没跑」，下一轮启动会继续，不打扰用户）
                if let Err(err) = start_detail_backfill(&app, false) {
                    log::info!(target: "index", "启动详情补齐未执行：{err}");
                }
            }
            Err(err) => log::info!(
                target: "index",
                "启动索引同步未执行：{}（kind={}）",
                err.message,
                err.kind
            ),
        }
    });
}

// ---------------- 对外命令实现 ----------------

pub fn status_for_app(app: &tauri::AppHandle) -> IndexStatus {
    // 设置开关先于任何索引锁读取：避免持有 RUNTIME 期间做文件 IO。
    let enabled = is_enabled(app);

    // 短超时内一次性读取内存索引；拿不到锁就降级为默认统计，命令立即返回，绝不阻塞。
    let mut snap = Snapshot {
        items: 0,
        partitions: 0,
        active: 0,
        total: 0,
        done: false,
        updated_at_ms: 0,
        full_synced_at_ms: 0,
        paused: false,
        last_error: String::new(),
        plan_version: 0,
        unindexable_gap: 0,
    };
    let mut create_date_coverage = 0;
    let mut create_date_backfill: Option<CreateDateBackfill> = None;
    let mut detail_cached = 0;
    let mut detail_pending = 0;
    let mut detail_permanent_skipped = 0;
    let mut detail_transient = 0;
    let mut detail_legacy = 0;
    let mut detail_problems: Vec<DetailProblem> = Vec::new();
    let mut new_mods_count = 0;
    if let Ok(Some(guard)) = try_ensure_loaded(app) {
        if let Some(mem) = guard.as_ref() {
            snap = Snapshot {
                items: mem.store.items.len(),
                partitions: mem.store.partitions.len(),
                active: mem.store.active,
                total: mem.store.total_count,
                done: mem.store.done,
                updated_at_ms: mem.store.updated_at_ms,
                full_synced_at_ms: mem.store.full_synced_at_ms,
                paused: mem.store.paused,
                last_error: mem.store.last_error.clone(),
                plan_version: mem.store.plan_version,
                unindexable_gap: mem.store.unindexable_gap,
            };
            create_date_coverage = mem
                .store
                .items
                .values()
                .filter(|item| item.create_date_ms.is_some() && item.create_date.is_some())
                .count();
            for item in mem.store.items.values() {
                let status = detail_status_of(item);
                let reason = item.detail_reason.clone().unwrap_or_default();
                match status {
                    DETAIL_STATUS_SUCCESS => detail_cached += 1,
                    DETAIL_STATUS_PERMANENT_SKIP => {
                        detail_permanent_skipped += 1;
                        detail_problems.push(DetailProblem {
                            mod_id: item.mod_id,
                            title: item.title.clone(),
                            status: status.to_string(),
                            reason,
                            checked_at: item.detail_checked_at,
                            retryable: false,
                        });
                    }
                    DETAIL_STATUS_TRANSIENT => {
                        detail_transient += 1;
                        detail_pending += 1;
                        detail_problems.push(DetailProblem {
                            mod_id: item.mod_id,
                            title: item.title.clone(),
                            status: status.to_string(),
                            reason,
                            checked_at: item.detail_checked_at,
                            retryable: true,
                        });
                    }
                    DETAIL_STATUS_LEGACY => {
                        detail_legacy += 1;
                        detail_pending += 1;
                        detail_problems.push(DetailProblem {
                            mod_id: item.mod_id,
                            title: item.title.clone(),
                            status: status.to_string(),
                            reason,
                            checked_at: item.detail_checked_at,
                            retryable: true,
                        });
                    }
                    // 从未尝试：未解决候选，计入待补，不进问题清单
                    _ => detail_pending += 1,
                }
            }
            create_date_backfill = Some(mem.store.create_date_backfill.clone());
            new_mods_count = mem.store.new_mods_count;
        }
    }
    let indexed = snap.items;
    let total = snap.total;
    let scanned = snap.items as i64;
    let done = snap.done;
    let updated_at_ms = snap.updated_at_ms;
    let full_synced_at_ms = snap.full_synced_at_ms;
    let paused = snap.paused;
    let last_error = snap.last_error.clone();
    // 有断点：未完成 / 主动暂停 / 上次中断过
    let resumable = !done || paused || !last_error.is_empty();

    // RUNTIME 同样短超时获取；超时返回保守默认状态，下一次轮询再收敛，命令不得卡死。
    let Some(rt) = try_lock_runtime_bounded() else {
        return IndexStatus {
            indexed,
            total_count: total,
            scanned,
            done,
            indexing_enabled: enabled,
            updated_at_ms,
            full_synced_at_ms,
            paused,
            last_error,
            resumable,
            create_date_backfill: CreateDateBackfillStatus {
                state: create_date_backfill.unwrap_or_default(),
                running: false,
                coverage: create_date_coverage,
                indexed,
                message: String::new(),
            },
            detail_cached,
            detail_skipped: Some(0),
            detail_pending,
            detail: DetailBackfillStatus {
                running: false,
                phase: "idle".to_string(),
                cached: detail_cached,
                pending: detail_pending,
                ..Default::default()
            },
            new_mods_count: Some(new_mods_count),
            ..Default::default()
        };
    };

    let phase = if !enabled {
        "disabled".to_string()
    } else if !rt.syncing && paused {
        // 用户主动暂停：即使上一轮的 phase 还停在 syncing，也一律报 paused
        "paused".to_string()
    } else if rt.phase.is_empty() {
        "idle".to_string()
    } else {
        rt.phase.clone()
    };
    let message = if phase == "paused" && rt.message.is_empty() {
        user_err("index.paused", json!({}))
    } else {
        rt.message.clone()
    };
    let detail_status = DetailBackfillStatus {
        running: rt.detail_running,
        phase: if rt.detail_phase.is_empty() {
            "idle".to_string()
        } else {
            rt.detail_phase.clone()
        },
        batch_done: rt.detail_batch_done,
        batch_goal: DETAIL_BACKFILL_MAX_PER_RUN,
        success: rt.detail_success,
        failed: rt.detail_failed,
        skipped: rt.detail_skipped,
        current_mod: rt.detail_current_mod,
        pending: detail_pending,
        cached: detail_cached,
        updated_at_ms: rt.detail_updated_at_ms,
        last_error: rt.detail_last_error.clone(),
    };
    IndexStatus {
        indexed,
        total_count: total,
        scanned,
        done,
        syncing: rt.syncing,
        indexing_enabled: enabled,
        phase,
        message,
        updated_at_ms,
        full_synced_at_ms,
        cooldown_until_ms: rt.cooldown_until_ms,
        path: path_for(app).map(|p| p.display().to_string()).unwrap_or_default(),
        max_items: MAX_ITEMS,
        paused,
        last_error,
        resumable,
        last_sync_added: rt.last_sync_added,
        last_sync_updated: rt.last_sync_updated,
        last_sync_failed: rt.last_sync_failed,
        last_sync_at_ms: rt.last_sync_at_ms,
        last_sync_reason: rt.last_sync_reason.clone(),
        last_sync_complete: rt.last_sync_complete,
        last_sync_ok: rt.last_sync_ok,
        create_date_backfill: CreateDateBackfillStatus {
            state: create_date_backfill.unwrap_or_default(),
            running: rt.backfill_running,
            coverage: create_date_coverage,
            indexed: snap.items,
            message: rt.backfill_message.clone(),
        },
        detail_cached,
        detail_running: rt.detail_running,
        detail_skipped: Some(rt.detail_skipped),
        detail_pending,
        detail_permanent_skipped,
        detail_transient,
        detail_legacy,
        detail_problems,
        detail: detail_status,
        new_mods_count: Some(new_mods_count),
    }
}

/// 一页 createDate 补齐的纯写入结果（脱离网络可单测）。
#[derive(Default, Clone, Copy, Debug, PartialEq)]
struct CreateDateApplyCount {
    processed: usize,
    written: usize,
    already: usize,
    missing: usize,
    invalid: usize,
}

/// 只补 createDate，不覆盖其他索引字段。
/// 已有有效日期时，即使新页缺字段也保留旧值；新页字段非法也不伪造。
fn apply_create_date_page(store: &mut Store, items: &[OnlineModSummary]) -> CreateDateApplyCount {
    let mut count = CreateDateApplyCount::default();
    for summary in items {
        if summary.mod_id <= 0 || summary.title.trim().is_empty() {
            continue;
        }
        count.processed += 1;
        let raw_date = create_date_from_summary(summary);
        let parsed = raw_date.as_deref().and_then(parse_create_date_ms);
        let key = summary.mod_id.to_string();
        if let Some(existing) = store.items.get_mut(&key) {
            if existing.create_date_ms.is_some() && existing.create_date.is_some() {
                count.already += 1;
            } else if let (Some(date), Some(ms)) = (raw_date.clone(), parsed) {
                existing.create_date = Some(date);
                existing.create_date_ms = Some(ms);
                count.written += 1;
            } else if raw_date.is_some() {
                count.invalid += 1;
            } else {
                count.missing += 1;
            }
        } else {
            // 补齐期间服务端新增的条目：完整插入一条新索引项；不存在的旧字段不会被“覆盖”。
            let mut item = index_item_from(summary);
            item.create_date = raw_date.clone();
            item.create_date_ms = parsed;
            if item.create_date_ms.is_some() {
                count.written += 1;
            } else if raw_date.is_some() {
                count.invalid += 1;
            } else {
                count.missing += 1;
            }
            store.items.insert(key, item);
        }
    }
    count
}

/// 一页成功后的断点推进（纯函数，脱离 AppHandle 可单测）。
/// 任何失败都不调用它，因此 cursor 不会越过失败页。
fn advance_create_date_page(
    state: &mut CreateDateBackfill,
    page: i64,
    total_pages: i64,
    start_total: i64,
    count: CreateDateApplyCount,
) {
    state.cursor = page.saturating_add(1);
    state.total_pages = total_pages;
    state.start_total = start_total;
    state.processed = state.processed.saturating_add(count.processed);
    state.valid_written = state.valid_written.saturating_add(count.written);
    state.already_present = state.already_present.saturating_add(count.already);
    state.missing = state.missing.saturating_add(count.missing);
    state.invalid = state.invalid.saturating_add(count.invalid);
    state.last_success_at_ms = now_ms();
    state.last_error.clear();
}

/// 一页补齐成功后的断点更新：先写内存，再由调用方 flush；任何失败都不动 cursor。
fn record_create_date_page(
    app: &tauri::AppHandle,
    page: i64,
    total_pages: i64,
    start_total: i64,
    count: CreateDateApplyCount,
) -> Result<(), String> {
    let mut guard = ensure_loaded(app)?;
    let mem = guard.as_mut().ok_or_else(|| user_err("index.notReady", json!({})))?;
    advance_create_date_page(&mut mem.store.create_date_backfill, page, total_pages, start_total, count);
    mem.dirty = true;
    Ok(())
}

fn record_create_date_failure(
    app: &tauri::AppHandle,
    page: i64,
    reason: &str,
) {
    if let Ok(mut guard) = ensure_loaded(app) {
        if let Some(mem) = guard.as_mut() {
            let state = &mut mem.store.create_date_backfill;
            state.complete = false;
            state.verified = false;
            state.last_error = reason.to_string();
            if !state.failed_pages.iter().any(|f| f.page == page) {
                state.failed_pages.push(BackfillPageFailure {
                    page,
                    reason: reason.to_string(),
                    at_ms: now_ms(),
                });
                if state.failed_pages.len() > 20 {
                    state.failed_pages.remove(0);
                }
            }
            mem.dirty = true;
        }
    }
    flush(app);
}

fn finish_create_date_backfill(app: &tauri::AppHandle, verified: bool) {
    if let Ok(mut guard) = ensure_loaded(app) {
        if let Some(mem) = guard.as_mut() {
            let state = &mut mem.store.create_date_backfill;
            // 走到计划末页只代表“这一轮扫完了”；verified 还要求总数未漂移、没有失败页。
            state.complete = true;
            state.verified = verified;
            if verified {
                state.last_error.clear();
            }
            mem.dirty = true;
        }
    }
    flush(app);
}

/// 拉取一页 createDate 补齐数据：网络类错误最多重试 2 次；401 / 429 立即停手，
/// 避免用重试掩盖登录失效或限流。
fn fetch_create_date_page(fetcher: &mut Fetcher, page: i64) -> Result<FindResult, ApiFailure> {
    let mut attempt = 0u32;
    loop {
        match fetcher.find(page, SORTS[0], &[], "") {
            Ok(result) => return Ok(result),
            Err(err) => {
                if attempt >= 2
                    || err.kind == "unauthenticated"
                    || err.status == Some(401)
                    || err.status == Some(429)
                {
                    return Err(err);
                }
                attempt += 1;
                log::warn!(
                    target: "index",
                    "createDate 补齐第 {page} 页失败（第 {attempt} 次重试）：{}",
                    err.message
                );
                sleep_gap();
            }
        }
    }
}

/// 补齐的起始页：正常从断点续跑；若上一轮到了末页但没有通过验证，
/// 必须从第 1 页重新验证，不能凭 cursor 直接宣称完成。
fn create_date_start_page(cursor: i64, total_pages: i64, previously_verified: bool) -> i64 {
    let cursor = cursor.max(1);
    if cursor > total_pages && !previously_verified {
        1
    } else {
        cursor
    }
}

/// 本页条目 → 前端卡片行（只读刚写入的索引，不额外请求详情）。
fn create_date_page_items(app: &tauri::AppHandle, summaries: &[OnlineModSummary]) -> Vec<SearchItem> {
    let mut ids: BTreeMap<i64, ()> = BTreeMap::new();
    for summary in summaries {
        if summary.mod_id > 0 {
            ids.insert(summary.mod_id, ());
        }
    }
    let Ok(guard) = ensure_loaded(app) else { return Vec::new() };
    let Some(mem) = guard.as_ref() else { return Vec::new() };
    ids.into_keys()
        .filter_map(|id| mem.store.items.get(&id.to_string()))
        .map(|item| search_item_from_index_item(item, None, "createDate"))
        .collect()
}

/// 历史补齐页同时写入列表缓存（与 `online_find` 同一 key 口径），
/// 索引开启时用户无需再手动建立索引；缓存失败只打日志，不影响补齐本身。
fn cache_create_date_page(app: &tauri::AppHandle, page: i64, result: &FindResult) {
    let key = crate::cache::find_key("", page, PAGE_SIZE, SORTS[0], ORDER, &[]);
    if let Ok(value) = serde_json::to_value(result) {
        crate::cache::put_for_app(app, &key, "find", value);
    }
}

/// 一批 = 一页。只拉取、写入、缓存并立即返回；**绝不在这里循环下一页**。
fn run_create_date_batch_inner(
    app: &tauri::AppHandle,
) -> Result<CreateDateBatchResult, String> {
    if crate::online::session::current_cookie_header(app).is_err() {
        return Err(user_err("index.needLogin", json!({})));
    }
    let snap = snapshot(app).map_err(|e| e.message)?;
    let mut fetcher = Fetcher::new(app).map_err(|e| e.message)?;
    let mut total = snap.total;
    let mut start_total = total;
    let mut total_pages = if total <= 0 { 1 } else { last_page(total) };
    let mut total_stable = true;
    let (mut page, previously_verified) = {
        let guard = ensure_loaded(app)?;
        guard
            .as_ref()
            .map(|m| {
                let state = &m.store.create_date_backfill;
                (state.cursor.max(1), state.verified)
            })
            .unwrap_or((1, false))
    };
    page = create_date_start_page(page, total_pages, previously_verified);
    {
        let mut guard = ensure_loaded(app)?;
        let mem = guard.as_mut().ok_or_else(|| user_err("index.notReady", json!({})))?;
        let state = &mut mem.store.create_date_backfill;
        if state.cursor <= 0 {
            state.cursor = 1;
        }
        state.complete = false;
        state.verified = false;
        state.last_error.clear();
        state.failed_pages.clear();
        state.start_total = total;
        state.total_pages = total_pages;
        mem.dirty = true;
    }
    flush(app);

    if is_create_date_backfill_pause_requested() {
        if let Ok(mut guard) = ensure_loaded(app) {
            if let Some(mem) = guard.as_mut() {
                let state = &mut mem.store.create_date_backfill;
                state.last_error = user_err("index.createDatePaused", json!({}));
                mem.dirty = true;
            }
        }
        flush(app);
        return Ok(CreateDateBatchResult {
            status: status_for_app(app),
            page,
            total_pages,
            items: Vec::new(),
            has_more: true,
            batch_size: 0,
            total,
        });
    }
    if total_pages > MAX_FIND_PAGES {
        let reason = user_err(
            "index.createDatePageLimit",
            json!({ "pages": total_pages, "limit": MAX_FIND_PAGES }),
        );
        record_create_date_failure(app, page, &reason);
        return Err(reason);
    }
    if page > total_pages {
        finish_create_date_backfill(app, total_stable);
        return Ok(CreateDateBatchResult {
            status: status_for_app(app),
            page,
            total_pages,
            items: Vec::new(),
            has_more: false,
            batch_size: 0,
            total,
        });
    }
    if page > 1 {
        sleep_gap();
    }
    let result = match fetch_create_date_page(&mut fetcher, page) {
        Ok(result) => result,
        Err(err) => {
            record_create_date_failure(app, page, &err.message);
            return Err(err.message);
        }
    };
    if let Some(next_total) = result.total_count.filter(|t| *t > 0) {
        if start_total == 0 {
            start_total = next_total;
        }
        if next_total != total {
            total_stable = false;
            log::info!(
                target: "index",
                "createDate 补齐：总数从 {total} 变为 {next_total}（page={page}），重新计算末页"
            );
            total = next_total;
            total_pages = last_page(total);
        }
    }
    if result.items.is_empty() {
        let reason = user_err("index.createDateEmptyPage", json!({ "page": page }));
        record_create_date_failure(app, page, &reason);
        return Err(reason);
    }
    if total_pages <= 0 {
        total_pages = 1;
    }
    let batch_size = result.items.len();
    let summaries = result.items.clone();
    let count = {
        let mut guard = ensure_loaded(app)?;
        let mem = guard.as_mut().ok_or_else(|| user_err("index.notReady", json!({})))?;
        apply_create_date_page(&mut mem.store, &summaries)
    };
    record_create_date_page(app, page, total_pages, start_total, count)?;
    flush(app);
    cache_create_date_page(app, page, &result);
    log::info!(
        target: "index",
        "createDate 补齐第 {page}/{total_pages} 页：处理 {}，写入 {}，已有 {}，缺失 {}，非法 {}",
        count.processed,
        count.written,
        count.already,
        count.missing,
        count.invalid
    );
    emit_progress(app);

    let has_more = page < total_pages;
    if !has_more {
        finish_create_date_backfill(app, total_stable);
    }
    Ok(CreateDateBatchResult {
        status: status_for_app(app),
        page,
        total_pages,
        items: create_date_page_items(app, &summaries),
        has_more,
        batch_size,
        total,
    })
}

fn begin_create_date_batch(app: &tauri::AppHandle) -> Result<(), String> {
    if !is_enabled(app) {
        return Err(user_err("index.disabledByUser", json!({})));
    }
    {
        let Some(rt) = try_lock_runtime_bounded() else {
            return Err(user_err("index.alreadyRunning", json!({})));
        };
        if rt.backfill_running {
            return Err(user_err("index.createDateBusy", json!({})));
        }
        // 主同步 / 详情静默补齐占用同一通道时，用通用“索引正忙”提示（不新增文案）
        if rt.syncing || rt.detail_running {
            return Err(user_err("index.alreadyRunning", json!({})));
        }
    }
    clear_create_date_backfill_pause();
    {
        let Some(mut rt) = try_lock_runtime_bounded() else {
            return Err(user_err("index.alreadyRunning", json!({})));
        };
        rt.backfill_running = true;
        rt.backfill_message = user_err("index.createDateRunning", json!({}));
    }
    Ok(())
}

fn end_create_date_batch(app: &tauri::AppHandle) {
    {
        let mut rt = lock_runtime();
        rt.backfill_running = false;
        rt.backfill_message.clear();
    }
    emit_progress(app);
}

/// 供新批次命令直接等待：调用方负责 `spawn_blocking`。
pub fn run_create_date_batch(app: &tauri::AppHandle) -> Result<CreateDateBatchResult, String> {
    begin_create_date_batch(app)?;
    let mut result = run_create_date_batch_inner(app);
    end_create_date_batch(app);
    if let Ok(batch) = result.as_mut() {
        // inner 里 `status_for_app` 读到的 running 还是 true；结束后回读一次，
        // 前端拿到的批次状态必须与“本批已停止”一致。
        batch.status = status_for_app(app);
    }
    result
}

pub fn start_create_date_backfill(app: &tauri::AppHandle) -> Result<IndexStatus, String> {
    begin_create_date_batch(app)?;
    let app_for_thread = app.clone();
    let app_for_status = app.clone();
    std::thread::spawn(move || {
        if let Err(err) = run_create_date_batch_inner(&app_for_thread) {
            log::warn!(target: "index", "createDate 补齐停止：{err}");
        }
        end_create_date_batch(&app_for_thread);
    });
    Ok(status_for_app(&app_for_status))
}

pub fn pause_create_date_backfill(app: &tauri::AppHandle) -> IndexStatus {
    request_create_date_backfill_pause();
    status_for_app(app)
}

/// 请求暂停详情预缓存：当前这一条写完即收手，已写入的条目全部保留。
pub fn pause_detail_backfill(app: &tauri::AppHandle) -> IndexStatus {
    request_detail_backfill_pause();
    status_for_app(app)
}

// ---------------- 详情后台静默补齐 ----------------

/// 单片预算：一次 inner 切片最多补这么多条；外层线程循环会自动开下一片，直到候选抽干
const DETAIL_BACKFILL_MAX_PER_RUN: usize = 120;
/// 两条详情请求之间的固定间隔：与 `/Find` 一样宁慢勿封
const DETAIL_BACKFILL_GAP_MS: u64 = 300;
/// 两片之间的休息间隔：给网络与索引锁留出喘息窗口，避免连续切片突发请求
const DETAIL_ROUND_GAP_MS: u64 = 1000;
/// 落盘节流：整份 `online_index.json` 计入详情后会明显变大，
/// 每写一条就整份重写会把磁盘吃满；这里每 N 条落一次盘，收尾再强制落盘。
const DETAIL_FLUSH_EVERY: usize = 100;
/// 单条详情入库上限：异常超长负载不写索引，只记「已尝试」避免反复重试
const DETAIL_MAX_BYTES: usize = 96 * 1024;

/// 详情结果分类：成功缓存（算已解决）
const DETAIL_STATUS_SUCCESS: &str = "success";
/// 详情结果分类：已确认无法缓存（404 / 超大小限制，算已解决，但持久保留原因）
const DETAIL_STATUS_PERMANENT_SKIP: &str = "permanent_skip";
/// 详情结果分类：临时错误（401 / 429 / 5xx / 网络 / 解析 / 空或无效结构，不算已解决）
const DETAIL_STATUS_TRANSIENT: &str = "transient_failure";
/// 详情结果分类：历史尝试过但原因不明（旧数据兼容态，不算已解决）
const DETAIL_STATUS_LEGACY: &str = "legacy_unclassified";

/// 读取条目当前详情分类；旧记录（有 `detail_fetched_at` 但无显式 `detail_status`）兼容推导为历史未分类。
/// 返回空串表示从未尝试过（既无详情也无检查记录）。
fn detail_status_of(item: &IndexItem) -> &str {
    if item.detail.is_some() {
        return DETAIL_STATUS_SUCCESS;
    }
    match item.detail_status.as_deref() {
        Some(s) if !s.is_empty() => s,
        _ => {
            if item.detail_fetched_at.is_some() {
                DETAIL_STATUS_LEGACY
            } else {
                ""
            }
        }
    }
}

/// 把 HTTP / 传输层失败映射为「结果分类 + 细分原因」。
/// 404 才是确认的永久跳过；401 / 429 / 5xx / 网络 / 解析一律临时失败，不把 Mod 判成无效。
fn classify_detail_failure(err: &ApiFailure) -> (&'static str, &'static str) {
    match err.kind.as_str() {
        "unauthenticated" => (DETAIL_STATUS_TRANSIENT, "http_401"),
        "not_found" => (DETAIL_STATUS_PERMANENT_SKIP, "http_404"),
        "parse" => (DETAIL_STATUS_TRANSIENT, "parse_error"),
        "network" | "timeout" => (DETAIL_STATUS_TRANSIENT, "network_error"),
        "http" => match err.status {
            Some(404) => (DETAIL_STATUS_PERMANENT_SKIP, "http_404"),
            Some(429) => (DETAIL_STATUS_TRANSIENT, "http_429"),
            Some(401) => (DETAIL_STATUS_TRANSIENT, "http_401"),
            Some(code) if (500..=599).contains(&code) => (DETAIL_STATUS_TRANSIENT, "http_5xx"),
            _ => (DETAIL_STATUS_TRANSIENT, "http_5xx"),
        },
        _ => (DETAIL_STATUS_TRANSIENT, "network_error"),
    }
}

/// 把 HTTP 200 回包映射为「结果分类 + 细分原因」。
/// 空负载 / 结构不符合预期先记临时失败（没有证据证明 Mod 无效）；超大小限制记永久跳过，
/// 原因单独标注为「缓存大小限制」，不与「已下架失效」混为一谈。
fn classify_detail_ok(value: &Value, too_big: bool) -> (&'static str, &'static str) {
    if too_big {
        return (DETAIL_STATUS_PERMANENT_SKIP, "response_too_large");
    }
    if value.is_null() {
        return (DETAIL_STATUS_TRANSIENT, "response_empty");
    }
    if !value.is_object() {
        return (DETAIL_STATUS_TRANSIENT, "response_invalid");
    }
    (DETAIL_STATUS_SUCCESS, "success")
}

/// 未解决条目数：从未尝试 + 临时失败 + 历史未分类。成功 / 永久跳过不算未解决。
fn count_detail_unresolved(store: &Store) -> usize {
    store
        .items
        .values()
        .filter(|it| {
            !matches!(
                detail_status_of(it),
                DETAIL_STATUS_SUCCESS | DETAIL_STATUS_PERMANENT_SKIP
            )
        })
        .count()
}

/// 从 `/Detail` 回包里取 `createDate`（字符串 + 毫秒），统一走 `parse_create_date_ms`。
///
/// 详情接口顶层 `createDate` 与 `/Find` 同格式（`2025-08-12T14:16:47.227`），
/// 所以不需要另写一套时间解析；空值 / 非法值一律 None，绝不伪造时间。
fn create_date_from_detail(detail: &Value) -> Option<(String, i64)> {
    let raw = pick_str(detail, &["createDate"])?;
    let raw = raw.trim().to_string();
    if raw.is_empty() {
        return None;
    }
    let ms = parse_create_date_ms(&raw)?;
    Some((raw, ms))
}

/// 从 `/Detail` 回包里取 `createDate`，补齐索引条目的发布时间。
///
/// 只在条目**还没有**可用 `create_date_ms` 时写入：createDate 是稳定元数据，
/// 已有有效值不被覆盖（与 `upsert_items` 的「保留旧值」规则一致）。
/// 写入时 `create_date` 与 `create_date_ms` 来自同一个字符串，保证两者自洽。
fn fill_create_date_from_detail(item: &mut IndexItem, detail: &Value) -> bool {
    if item.create_date_ms.is_some() {
        return false;
    }
    let Some((raw, ms)) = create_date_from_detail(detail) else {
        return false;
    };
    item.create_date = Some(raw);
    item.create_date_ms = Some(ms);
    true
}

/// 载入索引时顺便回填：**已经存了详情**但还缺 date 的条目直接从 `detail` 里取，
/// 不额外发任何请求（历史上详情补齐只写 detail、不写 createDate）。
fn hydrate_create_dates_from_details(store: &mut Store) -> usize {
    let mut filled = 0usize;
    for item in store.items.values_mut() {
        if item.create_date_ms.is_some() {
            continue;
        }
        let Some(detail) = item.detail.as_ref() else { continue };
        let Some((raw, ms)) = create_date_from_detail(detail) else {
            continue;
        };
        item.create_date = Some(raw);
        item.create_date_ms = Some(ms);
        filled += 1;
    }
    filled
}

/// 挑下一条待补详情的 modId：骨架完整、**从未尝试过**，**最近刚入库的优先**。
///
/// 排序键 `(first_seen_ms, installs)` 降序：
/// - `first_seen_ms` 是「首次被收录进索引」的时间（更新已有条目时保留原值），
///   所以主索引同步 / `/Find` 新入库的 Mod 天然排在队首，进索引后立刻能拿到详情；
/// - `installs` 只做同毫秒兜底，避免同一批入库时 `HashMap` 迭代顺序随机导致挑选不稳定。
fn pick_detail_candidate(
    store: &Store,
    skip: &std::collections::HashSet<i64>,
    retryable: &[i64],
) -> Option<i64> {
    store
        .items
        .values()
        .filter(|item| match detail_status_of(item) {
            // 从未尝试 / 历史未分类：自动纳入队列；临时失败只在显式重试放行后才入队
            "" | DETAIL_STATUS_LEGACY => true,
            DETAIL_STATUS_TRANSIENT => retryable.contains(&item.mod_id),
            _ => false,
        })
        .filter(|item| !skip.contains(&item.mod_id))
        .max_by_key(|item| (item.first_seen_ms, item.installs))
        .map(|item| item.mod_id)
}

/// 读索引里已补齐的详情（详情面板秒开用）：没有返回 None，**绝不发网络**。
pub fn detail_for_app(app: &tauri::AppHandle, mod_id: i64) -> Option<Value> {
    if mod_id <= 0 {
        return None;
    }
    // 开关关闭时连索引文件都不读（`ensure_loaded` 会把整份 JSON 解析进内存）
    if !is_enabled(app) {
        return None;
    }
    let guard = ensure_loaded(app).ok()?;
    let mem = guard.as_ref()?;
    mem.store
        .items
        .get(&mod_id.to_string())
        .and_then(|item| item.detail.clone())
}

/// 批量读取索引已补齐详情的图集数量（只读内存，**绝不发网络**）。
/// 未命中 / 无详情 / 计数为 0 的条目不出现在返回表里；前端缺省按「无元数据」处理，不猜成多图。
pub fn gallery_counts_for_app(
    app: &tauri::AppHandle,
    mod_ids: &[i64],
) -> std::collections::HashMap<i64, usize> {
    let mut out = std::collections::HashMap::new();
    if !is_enabled(app) {
        return out;
    }
    let Ok(guard) = ensure_loaded(app) else {
        return out;
    };
    let Some(mem) = guard.as_ref() else {
        return out;
    };
    for mod_id in mod_ids {
        if *mod_id <= 0 {
            continue;
        }
        if let Some(item) = mem.store.items.get(&mod_id.to_string()) {
            if let Some(detail) = &item.detail {
                let count = detail_gallery_count(detail, *mod_id);
                if count > 0 {
                    out.insert(*mod_id, count);
                }
            }
        }
    }
    out
}

/// 详情回包写回索引（`online_detail` 成功后调用）。
/// 只更新**索引里已存在**的条目：不为陌生 modId 凭空插入一条没有 createDate 的骨架。
pub fn remember_detail(app: &tauri::AppHandle, mod_id: i64, value: &Value) -> bool {
    if mod_id <= 0 || value.is_null() || !is_enabled(app) {
        return false;
    }
    let stored = {
        let Ok(mut guard) = ensure_loaded(app) else { return false };
        let Some(mem) = guard.as_mut() else { return false };
        match mem.store.items.get_mut(&mod_id.to_string()) {
            Some(item) => {
                // 用户手动打开详情同样顺手补发布时间（与详情补齐同一套规则）
                fill_create_date_from_detail(item, value);
                // 详情回包顶层封面候选回填顶层 thumbnail：重启后列表仍能拿到正确候选；
                // 详情无可用封面时保留索引原有 thumbnail，不用空值覆盖。
                if let Some(cover) = detail_top_cover_url(value, mod_id) {
                    if !cover.trim().is_empty() {
                        item.thumbnail = cover;
                    }
                }
                item.detail = Some(value.clone());
                item.detail_fetched_at = Some(now_ms());
                item.detail_status = Some(DETAIL_STATUS_SUCCESS.to_string());
                item.detail_reason = None;
                item.detail_checked_at = Some(now_ms());
                mem.dirty = true;
                true
            }
            None => false,
        }
    };
    // 只打脏标记，不在这里整份落盘：手动点开详情时避免每次全量克隆 + 序列化卡界面；
    // 由后台补齐切片的节流落盘 / 下一次索引同步统一写回磁盘。
    stored
}

/// 一片详情补齐的结果：`written` 为本片真正入库条数；`drained` 表示已无候选（全部抓完）。
#[derive(Clone, Debug, Default)]
pub struct BackfillResult {
    pub written: usize,
    pub drained: bool,
}

/// 详情补齐单片流程：一条一条取，互不重叠地写回索引。
///
/// 停止条件：单片预算用尽 / 无候选 / 索引开关被关 / 会话取消 / 401、429、网络类错误。
/// 任何失败都不写 `detail_fetched_at`（除超长负载），下次启动会重试同一条。
pub fn run_detail_backfill_inner(app: &tauri::AppHandle) -> Result<BackfillResult, ApiFailure> {
    if !is_enabled(app) {
        return Err(ApiFailure::new("disabled", user_err("index.disabledByUser", json!({})), None));
    }
    if crate::online::session::current_cookie_header(app).is_err() {
        return Err(auth_failed_error());
    }
    let client = api_client(app, false)?;
    let mut written = 0usize;
    let mut since_flush = 0usize;
    let mut drained = false;
    // 本片已尝试过的 modId：失败页 / 条目消失都不会把循环卡在同一条上
    let mut tried: std::collections::HashSet<i64> = std::collections::HashSet::new();

    while written < DETAIL_BACKFILL_MAX_PER_RUN {
        if !is_enabled(app) || crate::online::session::is_sync_cancelled() {
            break;
        }
        // 用户点了「暂停」：当前这一条写完就收手，断点由 detail_fetched_at 自然承担
        if is_detail_backfill_pause_requested() {
            break;
        }
        // 候选只在极短的锁窗口里取：MEM 锁绝不跨网络请求
        let retryable: Vec<i64> = lock_runtime().detail_retry_allow.clone();
        let next_id = {
            let Ok(guard) = ensure_loaded(app) else { break };
            let Some(mem) = guard.as_ref() else { break };
            pick_detail_candidate(&mem.store, &tried, &retryable)
        };
        let Some(mod_id) = next_id else {
            drained = true;
            break;
        };
        tried.insert(mod_id);
        {
            let mut rt = lock_runtime();
            rt.detail_current_mod = Some(mod_id);
            rt.detail_batch_done = rt.detail_batch_done.saturating_add(1);
            rt.detail_updated_at_ms = now_ms();
        }

        match client.detail(mod_id) {
            Ok(mut value) => {
                let bytes = serde_json::to_vec(&value).map(|buf| buf.len()).unwrap_or(0);
                let too_big = bytes > DETAIL_MAX_BYTES;
                let (status, reason) = classify_detail_ok(&value, too_big);
                if status == DETAIL_STATUS_SUCCESS && value.is_object() {
                    // 与 online_detail 同一套图集提取：补齐入库的详情也带 images 字段
                    let images = detail_image_urls(&value, mod_id);
                    value["images"] = json!(images);
                }
                let stored = {
                    let Ok(mut guard) = ensure_loaded(app) else { break };
                    let Some(mem) = guard.as_mut() else { break };
                    match mem.store.items.get_mut(&mod_id.to_string()) {
                        Some(item) => {
                            if status == DETAIL_STATUS_SUCCESS {
                                // 详情里带 createDate：顺手补发布时间，省掉一轮独立的 createDate 补齐
                                fill_create_date_from_detail(item, &value);
                                item.detail = Some(value);
                            }
                            // 无论是否入库都记尝试时间与明确分类：超长 / 空 / 无效结构不再反复重试同一条
                            item.detail_fetched_at = Some(now_ms());
                            item.detail_status = Some(status.to_string());
                            item.detail_reason = Some(reason.to_string());
                            item.detail_checked_at = Some(now_ms());
                            mem.dirty = true;
                            true
                        }
                        None => false,
                    }
                };
                if stored {
                    let mut rt = lock_runtime();
                    rt.detail_retry_allow.retain(|&x| x != mod_id);
                    match status {
                        DETAIL_STATUS_SUCCESS => {
                            written += 1;
                            since_flush += 1;
                            rt.detail_success = rt.detail_success.saturating_add(1);
                        }
                        DETAIL_STATUS_PERMANENT_SKIP => {
                            rt.detail_skipped = rt.detail_skipped.saturating_add(1);
                        }
                        // 200 空负载 / 结构无效：记临时失败计数，但不阻断本片继续处理下一条
                        _ => rt.detail_failed = rt.detail_failed.saturating_add(1),
                    }
                    rt.detail_updated_at_ms = now_ms();
                }
                if since_flush >= DETAIL_FLUSH_EVERY {
                    since_flush = 0;
                    flush(app);
                }
            }
            Err(err) => {
                let (status, reason) = classify_detail_failure(&err);
                // 先把明确分类落库：404 永久跳过；401 / 429 / 5xx / 网络 / 解析记临时失败
                {
                    let Ok(mut guard) = ensure_loaded(app) else { break };
                    let Some(mem) = guard.as_mut() else { break };
                    if let Some(item) = mem.store.items.get_mut(&mod_id.to_string()) {
                        item.detail_fetched_at = Some(now_ms());
                        item.detail_status = Some(status.to_string());
                        item.detail_reason = Some(reason.to_string());
                        item.detail_checked_at = Some(now_ms());
                        mem.dirty = true;
                    }
                }
                if status == DETAIL_STATUS_PERMANENT_SKIP {
                    let mut rt = lock_runtime();
                    rt.detail_skipped = rt.detail_skipped.saturating_add(1);
                    rt.detail_updated_at_ms = now_ms();
                    log::info!(target: "index", "详情补齐跳过已下架条目（modId={mod_id}）");
                    // 与正常条目保持同样的间隔，别把 404 变成突发请求
                    std::thread::sleep(Duration::from_millis(DETAIL_BACKFILL_GAP_MS));
                    continue;
                }
                // 401 / 429 / 网络类一律立即停手：本片不再发任何请求，保留已写入的部分
                log::warn!(
                    target: "index",
                    "详情补齐停止（modId={mod_id}，kind={}，status={:?}，reason={reason}）：{}",
                    err.kind,
                    err.status,
                    err.message
                );
                {
                    let mut rt = lock_runtime();
                    rt.detail_retry_allow.retain(|&x| x != mod_id);
                    rt.detail_failed = rt.detail_failed.saturating_add(1);
                    rt.detail_phase = "failed".to_string();
                    rt.detail_last_error = err.message.clone();
                    rt.detail_current_mod = None;
                    rt.detail_updated_at_ms = now_ms();
                }
                emit_progress(app);
                flush(app);
                return Err(err);
            }
        }
        std::thread::sleep(Duration::from_millis(DETAIL_BACKFILL_GAP_MS));
        emit_progress(app);
    }
    flush(app);
    Ok(BackfillResult { written, drained })
}

/// 启动详情静默补齐：与主索引同步 / createDate 补齐互斥，后台线程**自循环**跑到候选抽干、
/// 被暂停或遇到致命错误再收尾。复用既有的「本地中文搜索与自动索引」开关，不新增 UI 开关。
/// 显式重试：把指定（或全部）临时失败 / 历史未分类条目放行进本轮队列，复用既有补齐线程。
/// 永久跳过条目不允许普通重试；空列表 = 重试所有可重试问题条目。
pub fn retry_detail_problems(app: &tauri::AppHandle, mod_ids: Vec<i64>) -> Result<bool, String> {
    if !is_enabled(app) {
        return Err(user_err("index.disabledByUser", json!({})));
    }
    let targets: Vec<i64> = {
        let guard = ensure_loaded(app)?;
        let Some(mem) = guard.as_ref() else { return Ok(false) };
        if mod_ids.is_empty() {
            mem.store
                .items
                .values()
                .filter(|it| {
                    matches!(
                        detail_status_of(it),
                        DETAIL_STATUS_TRANSIENT | DETAIL_STATUS_LEGACY
                    )
                })
                .map(|it| it.mod_id)
                .collect()
        } else {
            mod_ids
                .into_iter()
                .filter(|&id| {
                    id > 0
                        && mem
                            .store
                            .items
                            .get(&id.to_string())
                            .map(|it| {
                                matches!(
                                    detail_status_of(it),
                                    DETAIL_STATUS_TRANSIENT | DETAIL_STATUS_LEGACY
                                )
                            })
                            .unwrap_or(false)
                })
                .collect()
        }
    };
    if targets.is_empty() {
        return Ok(false);
    }
    {
        let mut rt = lock_runtime();
        for id in &targets {
            rt.detail_retry_allow.push(*id);
        }
    }
    start_detail_backfill(app, true)
}

pub fn start_detail_backfill(app: &tauri::AppHandle, keep_retry_allow: bool) -> Result<bool, String> {
    if !is_enabled(app) {
        return Err(user_err("index.disabledByUser", json!({})));
    }
    {
        let Some(rt) = try_lock_runtime_bounded() else {
            return Err(user_err("index.alreadyRunning", json!({})));
        };
        if rt.syncing || rt.backfill_running || rt.detail_running {
            return Err(user_err("index.alreadyRunning", json!({})));
        }
    }
    {
        let Some(mut rt) = try_lock_runtime_bounded() else {
            return Err(user_err("index.alreadyRunning", json!({})));
        };
        rt.detail_running = true;
        rt.detail_skipped = 0;
        rt.detail_phase = "running".to_string();
        rt.detail_batch_done = 0;
        rt.detail_success = 0;
        rt.detail_failed = 0;
        rt.detail_current_mod = None;
        rt.detail_last_error = String::new();
        rt.detail_updated_at_ms = now_ms();
        // 普通新一轮开始前清掉上一轮的临时失败放行集合；显式重试（keep_retry_allow）保留刚写入的放行 ID
        if !keep_retry_allow {
            rt.detail_retry_allow.clear();
        }
    }
    // 新一轮开始前清掉上一轮的暂停标记
    clear_detail_backfill_pause();
    let handle = app.clone();
    std::thread::spawn(move || {
        let mut total_written = 0usize;
        loop {
            // 开关关闭 / 会话取消 / 用户暂停：整条链退出，不再开下一片
            if !is_enabled(&handle)
                || crate::online::session::is_sync_cancelled()
                || is_detail_backfill_pause_requested()
            {
                let phase = if is_detail_backfill_pause_requested() { "paused" } else { "idle" };
                let mut rt = lock_runtime();
                rt.detail_phase = phase.to_string();
                rt.detail_current_mod = None;
                rt.detail_updated_at_ms = now_ms();
                break;
            }
            match run_detail_backfill_inner(&handle) {
                Ok(result) => {
                    total_written += result.written;
                    // 完成判定基于持久化分类，而不是“本轮没选到候选”：
                    // 仍有临时失败 / 历史未分类 / 从未尝试条目时，不得报真正完成。
                    let unresolved = match ensure_loaded(&handle) {
                        Ok(guard) => match guard.as_ref() {
                            Some(mem) => count_detail_unresolved(&mem.store),
                            None => 0,
                        },
                        Err(_) => 0,
                    };
                    if unresolved == 0 {
                        log::info!(target: "index", "详情补齐已全部完成：累计写入 {total_written} 条");
                        let mut rt = lock_runtime();
                        rt.detail_phase = "completed".to_string();
                        rt.detail_current_mod = None;
                        rt.detail_updated_at_ms = now_ms();
                        break;
                    }
                    // 无候选（drained）或本片 0 入库：当前无可重试候选，停下保留问题清单；
                    // 未解决条目继续持久化在索引里，等用户显式重试或后续复检。
                    if result.drained || result.written == 0 {
                        log::info!(
                            target: "index",
                            "详情补齐本轮结束：仍有 {unresolved} 条未解决（累计写入 {total_written} 条）"
                        );
                        let mut rt = lock_runtime();
                        rt.detail_phase = "idle".to_string();
                        rt.detail_current_mod = None;
                        rt.detail_updated_at_ms = now_ms();
                        break;
                    }
                    // 仍有候选：休息一片再继续，直到抽干 / 被暂停 / 出错
                    {
                        let mut rt = lock_runtime();
                        rt.detail_phase = "waiting".to_string();
                        rt.detail_batch_done = 0;
                        rt.detail_success = 0;
                        rt.detail_failed = 0;
                        rt.detail_current_mod = None;
                        rt.detail_updated_at_ms = now_ms();
                    }
                    emit_progress(&handle);
                    std::thread::sleep(Duration::from_millis(DETAIL_ROUND_GAP_MS));
                }
                Err(err) => {
                    log::info!(
                        target: "index",
                        "详情补齐停止（kind={}，status={:?}）：{}",
                        err.kind,
                        err.status,
                        err.message
                    );
                    break;
                }
            }
        }
        {
            let mut rt = lock_runtime();
            rt.detail_running = false;
            rt.detail_current_mod = None;
        }
        emit_progress(&handle);
    });
    Ok(true)
}

/// 批量标题翻译的候选：索引里的全部条目，**热门优先**（订阅数降序）。
/// 返回 `(modId, 标题)`；调用方自己过滤掉已经是中文的标题。
pub fn title_candidates(app: &tauri::AppHandle) -> Vec<(i64, String)> {
    let Ok(guard) = ensure_loaded(app) else { return Vec::new() };
    let Some(mem) = guard.as_ref() else { return Vec::new() };
    let mut ranked: Vec<(i64, String, i64)> = mem
        .store
        .items
        .values()
        .filter(|item| item.mod_id > 0 && !item.title.trim().is_empty())
        .map(|item| (item.mod_id, item.title.clone(), item.installs))
        .collect();
    ranked.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    ranked.into_iter().map(|(mod_id, title, _)| (mod_id, title)).collect()
}

pub fn clear_for_app(app: &tauri::AppHandle) -> Result<ClearReport, String> {
    let path = path_for(app)?;
    let items_before = {
        let mut guard = ensure_loaded(app)?;
        let mem = guard.as_mut().ok_or_else(|| user_err("index.notReady", json!({})))?;
        let before = mem.store.items.len();
        *mem = Memory { path: path.clone(), store: Store::default(), dirty: true };
        before
    };
    let snapshot_store = {
        let guard = ensure_loaded(app)?;
        guard.as_ref().map(|mem| mem.store.clone()).unwrap_or_default()
    };
    let removed = match write_store(&path, &snapshot_store) {
        Ok(()) => true,
        Err(e) => {
            log::warn!(target: "index", "清空索引写盘失败：{e}");
            false
        }
    };
    set_phase("idle", &user_err("index.cleared", json!({})));
    Ok(ClearReport { removed, path: path.display().to_string(), items_before })
}

/// 中文检索：`query` 走本地索引 + 本地译文标题，**绝不发网络请求**。
///
/// v1.2 **边爬边搜**：检索范围 = 本地索引已入库的条目 ∪ `online_cache.json` 里所有
/// 已经见过的条目（用户浏览 / 翻页留下的），因此后台还在爬的时候也能立刻出结果，
/// 不用等 4 万条全部爬完。索引里已经有的 modId 以索引为准（字段更全）。
///
/// 匹配优先级：中文标题 > 英文标题 > 作者 > 分类 > `#ID`。
/// 排序：优先级升序 → 订阅数降序 → modId 降序（同订阅数时新的在前）。
pub fn search_for_app(
    app: &tauri::AppHandle,
    query: &str,
    offset: i64,
    limit: i64,
    lang: &str,
) -> SearchResult {
    let offset = offset.max(0);
    let limit = limit.clamp(1, SEARCH_LIMIT_MAX);
    let query_has_cjk = has_cjk(query);
    let term = normalize_term(query);
    let mut result = SearchResult {
        query: query.trim().to_string(),
        offset,
        limit,
        has_cjk: query_has_cjk,
        lang: lang.to_string(),
        ..SearchResult::default()
    };
    if term.is_empty() {
        return result;
    }

    let titles = crate::translator::search_titles(app, lang);
    let snap = match snapshot(app) {
        Ok(snap) => snap,
        Err(_) => return result,
    };
    result.indexed = snap.items;
    result.total_count = snap.total;
    result.index_done = snap.done;
    result.index_pending = !snap.done || (snap.total > 0 && (snap.items as i64) < snap.total);
    {
        let guard = ensure_loaded(app).ok();
        if let Some(store) = guard.as_ref().and_then(|g| g.as_ref()).map(|m| &m.store) {
            result.create_date_coverage = store
                .items
                .values()
                .filter(|item| item.create_date_ms.is_some() && item.create_date.is_some())
                .count();
            result.create_date_backfill_complete = store.create_date_backfill.verified;
            result.create_date_backfill_running = lock_runtime().backfill_running;
        }
    }

    // 缓存池：online_cache.json 里全部已见过的条目（已去重、按订阅数降序）。
    // 必须在拿索引锁之前读，避免两个模块的锁交叉。
    let cache_rows = crate::cache::all_items_for_app(app);
    let cache_map: std::collections::HashMap<i64, &Value> = cache_rows
        .iter()
        .filter_map(|value| {
            value
                .get("modId")
                .and_then(|v| v.as_i64())
                .filter(|id| *id > 0)
                .map(|id| (id, value))
        })
        .collect();
    result.cached = cache_map.len();

    // `#409484` 或纯数字：直接按 ID 前缀命中，不参与文本匹配
    let numeric = term.trim_start_matches('#').to_string();
    let numeric_hit = !numeric.is_empty() && numeric.chars().all(|c| c.is_ascii_digit());
    // 查询含汉字时，纯 ASCII 标题/作者/分类不可能命中：省掉 3 万次 to_lowercase 分配
    let cjk_term = has_cjk(&term);

    /// 标题类命中：中文标题（0）> 英文标题（1）
    fn title_weight(
        term: &str,
        cjk_term: bool,
        zh: Option<&str>,
        title: &str,
    ) -> Option<(u8, &'static str)> {
        if let Some(text) = zh {
            if contains_fold(text, term) {
                return Some((0, "zhTitle"));
            }
        }
        if !(cjk_term && !has_cjk(title)) && contains_fold(title, term) {
            return Some((1, "title"));
        }
        None
    }

    /// 作者命中（2）
    fn creator_weight(term: &str, cjk_term: bool, creator: &str) -> Option<(u8, &'static str)> {
        if !(cjk_term && !has_cjk(creator)) && !creator.is_empty() && contains_fold(creator, term) {
            return Some((2, "creator"));
        }
        None
    }

    /// (优先级, 订阅数, modId, 中文标题, 命中字段, 是否来自缓存池)
    struct Hit {
        weight: u8,
        installs: i64,
        mod_id: i64,
        zh_title: Option<String>,
        matched_by: &'static str,
        from_cache: bool,
    }

    let mut hits: Vec<Hit> = Vec::new();
    {
        let Ok(guard) = ensure_loaded(app) else { return result };
        let Some(mem) = guard.as_ref() else { return result };

        // ① 索引里已入库的条目
        for item in mem.store.items.values() {
            let zh = titles.get(&item.mod_id).map(|text| text.as_str());
            let mut weight = title_weight(&term, cjk_term, zh, &item.title);
            if weight.is_none() {
                weight = creator_weight(&term, cjk_term, &item.creator);
            }
            if weight.is_none()
                && !cjk_term
                && item.tag_names.iter().any(|name| contains_fold(name, &term))
            {
                weight = Some((3, "tag"));
            }
            if weight.is_none() && numeric_hit && item.mod_id.to_string().starts_with(&numeric) {
                weight = Some((0, "modId"));
            }
            let Some((level, matched_by)) = weight else { continue };
            hits.push(Hit {
                weight: level,
                installs: item.installs,
                mod_id: item.mod_id,
                zh_title: zh.map(|text| text.to_string()),
                matched_by,
                from_cache: false,
            });
        }

        // ② 缓存池里索引还没有的条目（边爬边搜的另一半）
        for (mod_id, value) in &cache_map {
            if mem.store.items.contains_key(&mod_id.to_string()) {
                continue;
            }
            let title = value.get("title").and_then(|v| v.as_str()).unwrap_or("");
            if title.trim().is_empty() {
                continue;
            }
            let creator = value.get("creator").and_then(|v| v.as_str()).unwrap_or("");
            let zh = titles.get(mod_id).map(|text| text.as_str());
            let mut weight = title_weight(&term, cjk_term, zh, title);
            if weight.is_none() {
                weight = creator_weight(&term, cjk_term, creator);
            }
            if weight.is_none() && !cjk_term && cache_tags_match(value, &term) {
                weight = Some((3, "tag"));
            }
            if weight.is_none() && numeric_hit && mod_id.to_string().starts_with(&numeric) {
                weight = Some((0, "modId"));
            }
            let Some((level, matched_by)) = weight else { continue };
            hits.push(Hit {
                weight: level,
                installs: value.get("installs").and_then(|v| v.as_i64()).unwrap_or(0),
                mod_id: *mod_id,
                zh_title: zh.map(|text| text.to_string()),
                matched_by,
                from_cache: true,
            });
        }

        // 排序：命中优先级 → 订阅数降序 → modId 降序（同订阅数时新模组在前）
        hits.sort_by(|a, b| {
            a.weight
                .cmp(&b.weight)
                .then_with(|| b.installs.cmp(&a.installs))
                .then_with(|| b.mod_id.cmp(&a.mod_id))
        });
        result.total = hits.len();

        let start = offset as usize;
        if start < hits.len() {
            let end = (start + limit as usize).min(hits.len());
            for hit in &hits[start..end] {
                if hit.from_cache {
                    if let Some(value) = cache_map.get(&hit.mod_id) {
                        result.items.push(cache_search_item(
                            value,
                            hit.zh_title.clone(),
                            hit.matched_by,
                        ));
                    }
                    continue;
                }
                let Some(item) = mem.store.items.get(&hit.mod_id.to_string()) else { continue };
                result.items.push(search_item_from_index_item(
                    item,
                    hit.zh_title.clone(),
                    hit.matched_by,
                ));
            }
        }
    }
    result
}

/// 最早发布本地列表：只读 `online_index`，按有效 `createDate` 排序分页。
///
/// **绝不发网络请求**，也不回退到 `firstSeenMs` / `lastUpdate`：
/// - 只纳入 `create_date` 与 `create_date_ms` 都有效的条目；
/// - 缺字段的条目不会混进有效排序，前端通过覆盖率单独提示；
/// - 同一时间的次级键固定为 modId，保证翻页顺序稳定。
pub fn list_by_create_date_for_app(
    app: &tauri::AppHandle,
    query: &str,
    offset: i64,
    limit: i64,
    order: &str,
    tag: Option<i64>,
    lang: &str,
) -> SearchResult {
    let offset = offset.max(0);
    let limit = limit.clamp(1, SEARCH_LIMIT_MAX);
    let query_has_cjk = has_cjk(query);
    let term = normalize_term(query);
    let mut result = SearchResult {
        query: query.trim().to_string(),
        offset,
        limit,
        has_cjk: query_has_cjk,
        lang: lang.to_string(),
        ..SearchResult::default()
    };

    let titles = crate::translator::search_titles(app, lang);
    let Ok(guard) = ensure_loaded(app) else { return result };
    let Some(mem) = guard.as_ref() else { return result };
    let store = &mem.store;

    result.indexed = store.items.len();
    result.total_count = store.total_count;
    result.index_done = store.done;
    result.index_pending = !store.done || (store.total_count > 0 && (store.items.len() as i64) < store.total_count);
    result.create_date_coverage = store
        .items
        .values()
        .filter(|item| item.create_date_ms.is_some() && item.create_date.is_some())
        .count();
    result.create_date_backfill_complete = store.create_date_backfill.verified;
    result.create_date_backfill_running = lock_runtime().backfill_running;

    let mut hits: Vec<&IndexItem> = store
        .items
        .values()
        .filter(|item| item.create_date_ms.is_some() && item.create_date.is_some())
        .filter(|item| tag.map(|id| item.tag_ids.contains(&id)).unwrap_or(true))
        .filter(|item| {
            if term.is_empty() {
                return true;
            }
            let zh = titles.get(&item.mod_id).map(|s| s.as_str()).unwrap_or("");
            contains_fold(&item.title, &term)
                || contains_fold(&item.creator, &term)
                || contains_fold(zh, &term)
                || item.tag_names.iter().any(|name| contains_fold(name, &term))
                || item.mod_id.to_string().contains(&term)
        })
        .collect();

    let descending = order.eq_ignore_ascii_case("DESC");
    hits.sort_by(|a, b| {
        let date_cmp = a.create_date_ms.unwrap_or(0).cmp(&b.create_date_ms.unwrap_or(0));
        let date_cmp = if descending { date_cmp.reverse() } else { date_cmp };
        date_cmp.then_with(|| a.mod_id.cmp(&b.mod_id))
    });
    result.total = hits.len();

    let start = offset as usize;
    if start < hits.len() {
        let end = (start + limit as usize).min(hits.len());
        for item in &hits[start..end] {
            result.items.push(search_item_from_index_item(
                item,
                titles.get(&item.mod_id).cloned(),
                if term.is_empty() { "createDate" } else { "title" },
            ));
        }
    }
    result
}

/// 索引条目 → 搜索结果行：作者 / 更新时间 / 体积全部直取索引已有值，
/// 前端卡片与详情页无需再为这三项发一次详情请求。
fn search_item_from_index_item(
    item: &IndexItem,
    zh_title: Option<String>,
    matched_by: &str,
) -> SearchItem {
    SearchItem {
        mod_id: item.mod_id,
        title: item.title.clone(),
        creator: Some(item.creator.clone()).filter(|text| !text.trim().is_empty()),
        last_update: Some(item.last_update.clone()).filter(|text| !text.trim().is_empty()),
        create_date: item.create_date.clone(),
        thumbnail: Some(item.thumbnail.clone()).filter(|text| !text.trim().is_empty()),
        installs: Some(item.installs).filter(|value| *value > 0),
        installs_truncated: false,
        rating: item.rating,
        mod_status: None,
        user_installed: false,
        user_downloaded: false,
        update_available: false,
        game_title_id: Some(GAME_AOE2DE),
        tag_ids: item.tag_ids.clone(),
        tag_names: item.tag_names.clone(),
        file_size: item.file_size,
        raw: Value::Object(Map::new()),
        zh_title,
        matched_by: matched_by.to_string(),
    }
}

/// 缓存池条目的分类名是否命中
fn cache_tags_match(value: &Value, term: &str) -> bool {
    value
        .get("tagNames")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter().any(|name| {
                name.as_str()
                    .map(|text| contains_fold(text, term))
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

/// 缓存池条目（`online_cache.json` 的列表项）→ 搜索结果行
fn cache_search_item(value: &Value, zh_title: Option<String>, matched_by: &str) -> SearchItem {
    let text = |key: &str| -> Option<String> {
        value
            .get(key)
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let tag_ids = value
        .get("tagIds")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|x| x.as_i64()).collect::<Vec<i64>>())
        .unwrap_or_default();
    let tag_names = value
        .get("tagNames")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect::<Vec<String>>()
        })
        .unwrap_or_default();
    SearchItem {
        mod_id: value.get("modId").and_then(|v| v.as_i64()).unwrap_or(0),
        title: text("title").unwrap_or_default(),
        creator: text("creator"),
        // 缓存池落盘时已剥离 raw，列表项本身不带更新时间：保持 None，
        // 由索引命中（search_item_from_index_item）或后续详情回包补齐。
        last_update: None,
        create_date: text("createDate"),
        thumbnail: text("thumbnail"),
        installs: value.get("installs").and_then(|v| v.as_i64()),
        installs_truncated: value
            .get("installsTruncated")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        rating: value.get("rating").and_then(|v| v.as_f64()),
        mod_status: text("modStatus"),
        user_installed: value.get("userInstalled").and_then(|v| v.as_bool()).unwrap_or(false),
        user_downloaded: value.get("userDownloaded").and_then(|v| v.as_bool()).unwrap_or(false),
        update_available: value.get("updateAvailable").and_then(|v| v.as_bool()).unwrap_or(false),
        game_title_id: value.get("gameTitleId").and_then(|v| v.as_i64()),
        tag_ids,
        tag_names,
        file_size: value.get("fileSize").and_then(|v| v.as_i64()),
        raw: Value::Object(Map::new()),
        zh_title,
        matched_by: matched_by.to_string(),
    }
}

/// 空白折叠 + 小写：中英混合的查询也能稳定命中
fn normalize_term(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// 大小写不敏感的子串判定（`needle` 必须已是小写）
fn contains_fold(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() || haystack.is_empty() {
        return false;
    }
    haystack.to_lowercase().contains(needle)
}

/// 汉字判定（CJK 统一表意 + 扩展A + 兼容区）：与前端正则保持完全一致
pub fn has_cjk(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(c as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjk_detection_covers_chinese_only() {
        assert!(has_cjk("车"));
        assert!(has_cjk("中国载具 pack"));
        assert!(!has_cjk("vehicle pack"));
        assert!(!has_cjk("#409484"));
    }

    #[test]
    fn term_normalization_folds_space_and_case() {
        assert_eq!(normalize_term("  Vehicle   Pack "), "vehicle pack");
        assert_eq!(normalize_term("车"), "车");
    }

    // ---------------- 增量补差回归（v1.6） ----------------
    //
    // 故障现场：API 全局总量 41306 → 41323，本地索引 41243。
    // 旧实现探第 1 页（50 条）后无条件 done=true + 「索引已是最新（41243 条）」，
    // 差值 80 条每轮都补不上。下面这些用例锁死「没追平不许停」。

    fn summary(id: i64, title: &str) -> OnlineModSummary {
        OnlineModSummary {
            mod_id: id,
            title: title.to_string(),
            creator: Some("tester".to_string()),
            thumbnail: None,
            installs: Some(1),
            installs_truncated: false,
            rating: None,
            mod_status: None,
            user_installed: false,
            user_downloaded: false,
            update_available: false,
            game_title_id: Some(GAME_AOE2DE),
            tag_ids: Vec::new(),
            tag_names: Vec::new(),
            file_size: None,
            create_date: None,
            raw: Value::Null,
        }
    }

    fn page(start_id: i64, count: i64) -> Vec<OnlineModSummary> {
        (0..count)
            .map(|i| summary(start_id + i, &format!("Mod {}", start_id + i)))
            .collect()
    }

    #[test]
    fn last_page_math_matches_api_total() {
        assert_eq!(last_page(41323), 827);
        assert_eq!(last_page(50), 1);
        assert_eq!(last_page(0), i64::MAX);
    }

    #[test]
    fn create_date_parser_accepts_official_format_and_rejects_garbage() {
        assert!(parse_create_date_ms("2025-08-12T14:16:47.227").is_some());
        assert!(parse_create_date_ms("2019-11-13T15:41:40.067").is_some());
        assert!(parse_create_date_ms("2025-08-12T14:16:47.9").is_some());
        assert_eq!(parse_create_date_ms("2025-08-12T14:16:47.227Z"), None);
        assert_eq!(parse_create_date_ms(""), None);
        assert_eq!(parse_create_date_ms("not-a-date"), None);
        assert_eq!(parse_create_date_ms("2025-02-30T10:00:00.000"), None);
    }

    #[test]
    fn create_date_is_extracted_from_raw_find_item_and_is_not_last_update() {
        let raw = json!({
            "modId": 409484,
            "modName": "Legacy ES Maps",
            "createDate": "2025-08-12T14:16:47.227",
            "lastUpdate": "2025-08-13T14:31:28.84"
        });
        let summary = OnlineModSummary::from_value(&raw).expect("summary");
        let item = index_item_from(&summary);
        assert_eq!(item.create_date.as_deref(), Some("2025-08-12T14:16:47.227"));
        assert!(item.create_date_ms.is_some());
        assert_eq!(item.last_update, "2025-08-13T14:31:28.84");
        assert_ne!(item.create_date.as_deref(), Some(item.last_update.as_str()));
    }

    #[test]
    fn create_date_missing_and_invalid_are_none_without_fabrication() {
        let mut raw = json!({ "modId": 7, "modName": "No date" });
        let missing = OnlineModSummary::from_value(&raw).expect("summary");
        let item = index_item_from(&missing);
        assert!(item.create_date.is_none());
        assert!(item.create_date_ms.is_none());

        raw["createDate"] = json!("bad-date");
        let invalid = OnlineModSummary::from_value(&raw).expect("summary");
        let item = index_item_from(&invalid);
        assert_eq!(item.create_date.as_deref(), Some("bad-date"));
        assert!(item.create_date_ms.is_none());
    }

    #[test]
    fn create_date_upsert_preserves_existing_valid_value() {
        let mut store = Store::default();
        let mut old = summary(11, "Old");
        old.create_date = Some("2024-01-01T00:00:00.000".to_string());
        let old_item = index_item_from(&old);
        store.items.insert("11".to_string(), old_item);
        let before = store.items.get("11").unwrap().create_date.clone();

        let mut next = summary(11, "Old");
        next.create_date = None;
        apply_create_date_page(&mut store, &[next]);
        assert_eq!(store.items.get("11").unwrap().create_date, before);

        let mut invalid = summary(11, "Old");
        invalid.create_date = Some("bad".to_string());
        apply_create_date_page(&mut store, &[invalid]);
        assert_eq!(store.items.get("11").unwrap().create_date, before);
    }

    #[test]
    fn create_date_upsert_does_not_overwrite_valid_with_malformed() {
        let mut store = Store::default();
        let mut old = summary(31, "Old");
        old.create_date = Some("2024-01-01T00:00:00.000".to_string());
        store.items.insert("31".to_string(), index_item_from(&old));

        let mut invalid = summary(31, "Old");
        invalid.create_date = Some("2024-02-30T00:00:00.000".to_string());
        upsert_items(&mut store, &[invalid]);
        let item = store.items.get("31").unwrap();
        assert_eq!(item.create_date.as_deref(), Some("2024-01-01T00:00:00.000"));
        assert!(item.create_date_ms.is_some(), "非法新值不得清空旧的有效毫秒值");
    }

    #[test]
    fn create_date_backfill_writes_only_missing_dates() {
        let mut store = Store::default();
        let mut existing = summary(21, "Existing");
        existing.create_date = Some("2020-01-01T00:00:00.000".to_string());
        store.items.insert("21".to_string(), index_item_from(&existing));

        let mut new_item = summary(22, "New");
        new_item.create_date = Some("2025-01-01T00:00:00.000".to_string());
        let count = apply_create_date_page(&mut store, &[existing.clone(), new_item]);
        assert_eq!(count.processed, 2);
        assert_eq!(count.written, 1);
        assert_eq!(count.already, 1);
        assert_eq!(store.items.len(), 2);
        assert!(store.items.get("22").unwrap().create_date_ms.is_some());
    }

    #[test]
    fn create_date_backfill_advances_across_pages_and_resumes() {
        let mut state = CreateDateBackfill::default();
        advance_create_date_page(
            &mut state,
            1,
            3,
            120,
            CreateDateApplyCount { processed: 50, written: 45, already: 3, missing: 2, invalid: 0 },
        );
        assert_eq!(state.cursor, 2, "成功后游标必须指向下一页");
        assert_eq!(state.total_pages, 3);
        assert_eq!(state.processed, 50);
        assert_eq!(state.valid_written, 45);
        assert_eq!(state.already_present, 3);

        advance_create_date_page(
            &mut state,
            2,
            3,
            120,
            CreateDateApplyCount { processed: 50, written: 40, already: 8, missing: 1, invalid: 1 },
        );
        assert_eq!(state.cursor, 3);
        assert_eq!(state.processed, 100, "多页统计必须累加");
        assert_eq!(state.valid_written, 85);

        // 模拟中断后重启：持久化 cursor=3，从第 3 页继续，不重置前两页统计
        let resumed = state.cursor;
        assert_eq!(resumed, 3);
    }

    #[test]
    fn create_date_resume_restarts_when_last_run_was_unverified() {
        assert_eq!(create_date_start_page(5, 3, false), 1);
        assert_eq!(create_date_start_page(5, 3, true), 5);
        assert_eq!(create_date_start_page(2, 3, false), 2);
        assert_eq!(create_date_start_page(0, 3, false), 1);
    }

    #[test]
    fn create_date_backfill_failure_keeps_cursor_before_page() {
        let mut state = CreateDateBackfill::default();
        advance_create_date_page(
            &mut state,
            1,
            3,
            120,
            CreateDateApplyCount { processed: 50, written: 50, already: 0, missing: 0, invalid: 0 },
        );
        // 失败页不调用 advance：cursor 仍停在第 2 页，重试会重拉同一页
        assert_eq!(state.cursor, 2);
    }

    #[test]
    fn create_date_store_defaults_keep_old_index_compatible() {
        let store: Store = serde_json::from_value(json!({
            "version": CURRENT_VERSION,
            "items": {
                "1": { "modId": 1, "title": "Legacy" }
            }
        }))
        .expect("old store");
        assert_eq!(store.create_date_backfill.cursor, 1);
        assert!(store.items.get("1").unwrap().create_date.is_none());
    }

    #[test]
    fn catch_up_starts_from_second_page_when_api_total_grew() {
        // 第 1 页探测完：本地仍 41243，API 41323 → 必须继续，从第 2 页开始
        let window = CatchUpWindow::new(41323, 0, 41243, 2, MAX_PAGES_PER_RUN);
        assert_eq!(window.step(), CatchUpStep::Continue);
        assert_eq!(window.next_page, 2);
        assert_eq!(window.target, 41323);
    }

    #[test]
    fn probe_page_with_no_new_items_must_not_finish() {
        // 这条就是原 bug：探一页、一条没新增 → 旧代码报「已是最新」
        let mut window = CatchUpWindow::new(41323, 0, 41243, 2, MAX_PAGES_PER_RUN);
        window.record_page(50, 41243, Some(41323)); // 50 条全是本地已有的
        assert_eq!(window.step(), CatchUpStep::Continue);
        assert_ne!(window.step(), CatchUpStep::CaughtUp);
    }

    #[test]
    fn catch_up_chases_new_items_across_pages_until_total() {
        // 41323 / 41243：新增项不只在第 1 页 —— 第 2 页补 50，第 3 页再补 30 才追平
        let mut window = CatchUpWindow::new(41323, 0, 41243, 2, MAX_PAGES_PER_RUN);
        let mut indexed = 41243usize;
        let mut pages = 0;
        let mut saw_caught_up = false;
        while !saw_caught_up {
            match window.step() {
                CatchUpStep::Continue => {}
                CatchUpStep::CaughtUp => {
                    saw_caught_up = true;
                    break;
                }
                other => panic!("不应提前结束：{other:?}"),
            }
            pages += 1;
            let added = match pages {
                1 => 50usize,
                2 => 30,
                _ => 0,
            };
            indexed += added;
            window.record_page(50, indexed, Some(41323));
        }
        assert_eq!(indexed, 41323);
        assert_eq!(pages, 2, "应在第 3 页（共两页补差）追平");
        assert_eq!(window.indexed, 41323);
    }

    #[test]
    fn caught_up_total_finishes_fast_without_extra_pages() {
        // 已追平：探测完就该结束，不能再去翻页
        let window = CatchUpWindow::new(41323, 0, 41323, 2, MAX_PAGES_PER_RUN);
        assert_eq!(window.step(), CatchUpStep::CaughtUp);
    }

    #[test]
    fn verified_unindexable_gap_allows_fast_finish() {
        // 上一轮已翻到末页并确认有 80 条无法入库：本地 41243 就是「已追平」
        let window = CatchUpWindow::new(41323, 80, 41243, 2, MAX_PAGES_PER_RUN);
        assert_eq!(window.target, 41243);
        assert_eq!(window.step(), CatchUpStep::CaughtUp);
        // 但 API 又涨了 100 条 → 目标随之抬高，必须继续
        let grown = CatchUpWindow::new(41423, 80, 41243, 2, MAX_PAGES_PER_RUN);
        assert_eq!(grown.step(), CatchUpStep::Continue);
    }

    #[test]
    fn last_page_terminates_instead_of_looping_forever() {
        let window = CatchUpWindow::new(41323, 0, 41243, last_page(41323) + 1, MAX_PAGES_PER_RUN);
        assert_eq!(window.step(), CatchUpStep::LastPage);
    }

    #[test]
    fn budget_stops_and_keeps_resume_position() {
        let mut window = CatchUpWindow::new(41323, 0, 41243, 2, 3);
        for _ in 0..3 {
            assert_eq!(window.step(), CatchUpStep::Continue);
            window.record_page(50, window.indexed, Some(41323));
        }
        assert_eq!(window.step(), CatchUpStep::Budget);
        assert_eq!(window.next_page, 5, "断点必须停在下一页，续爬不重头");
    }

    #[test]
    fn consecutive_empty_pages_stop_the_loop() {
        let mut window = CatchUpWindow::new(41323, 0, 41243, 2, MAX_PAGES_PER_RUN);
        window.record_page(0, 41243, Some(41323));
        assert_eq!(window.step(), CatchUpStep::Continue, "偶尔一页空白先容忍");
        window.record_page(0, 41243, Some(41323));
        assert_eq!(window.step(), CatchUpStep::Empty);
    }

    #[test]
    fn api_total_growth_midway_raises_target() {
        let mut window = CatchUpWindow::new(41323, 0, 41243, 2, MAX_PAGES_PER_RUN);
        window.record_page(50, 41250, Some(41340)); // 翻页途中 API 又涨了 17 条
        assert_eq!(window.api_total, 41340);
        assert_eq!(window.target, 41340);
        assert_eq!(window.step(), CatchUpStep::Continue);
    }

    #[test]
    fn unknown_api_total_never_claims_caught_up() {
        // 总量拿不到（0）：不许谎报追平，只能按「翻到末页」结束
        let window = CatchUpWindow::new(0, 0, 41243, 2, MAX_PAGES_PER_RUN);
        assert_eq!(window.step(), CatchUpStep::LastPage);
    }

    #[test]
    fn upsert_is_idempotent_and_separates_new_from_updated() {
        let mut store = Store::default();
        let first = upsert_items(&mut store, &page(1000, 50));
        assert_eq!(first.written, 50);
        assert_eq!(first.added, 50);
        assert_eq!(store.items.len(), 50);
        // 同一页再写一次：不重复插入，全部算「更新」
        let again = upsert_items(&mut store, &page(1000, 50));
        assert_eq!(again.written, 50);
        assert_eq!(again.added, 0);
        assert_eq!(store.items.len(), 50);
        // 半重叠页：只把新 id 计为新增
        let overlap = upsert_items(&mut store, &page(1040, 20));
        assert_eq!(overlap.added, 10);
        assert_eq!(store.items.len(), 60);
    }

    #[test]
    fn first_full_index_still_crawls_main_window_to_end() {
        // 全量首次索引不能被「补差」逻辑影响：只有主窗口允许翻到底
        let main = Partition {
            sort: SORTS[0].to_string(),
            tags: Vec::new(),
            q: String::new(),
            label: "lastUpdate".to_string(),
            cursor: 1,
            total: 0,
            exhausted: false,
        };
        assert_eq!(page_limit(&main), i64::MAX);
        let derived = Partition { sort: "popular".to_string(), ..main.clone() };
        assert_eq!(page_limit(&derived), 1);
        let prefixed = Partition { q: "a".to_string(), ..main.clone() };
        assert_eq!(page_limit(&prefixed), 1);
        let tagged = Partition { tags: vec![1], sort: TAG_SORT.to_string(), ..main.clone() };
        assert_eq!(page_limit(&tagged), 1);
    }

    #[test]
    fn resumed_plan_keeps_cursor_and_exhausted_state() {
        // resume 模式：重建计划必须继承断点，绝不能把游标归零
        let mut old = Partition {
            sort: SORTS[0].to_string(),
            tags: Vec::new(),
            q: String::new(),
            label: "lastUpdate".to_string(),
            cursor: 412,
            total: 20600,
            exhausted: false,
        };
        let mut previous = std::collections::HashMap::new();
        previous.insert(partition_key(&old.sort, &old.tags, &old.q), old.clone());
        let next = Partition { cursor: 1, total: 0, ..old.clone() };
        let (merged, hit) = inherit_partition(&previous, next);
        assert!(hit);
        assert_eq!(merged.cursor, 412);
        assert_eq!(merged.total, 20600);
        old.exhausted = true;
        previous.insert(partition_key(&old.sort, &old.tags, &old.q), old);
        let next = Partition { cursor: 1, total: 0, exhausted: false, ..main_like() };
        let (merged, _) = inherit_partition(&previous, next);
        assert!(merged.exhausted, "已完成的窗口重启后必须直接跳过");
    }

    fn main_like() -> Partition {
        Partition {
            sort: SORTS[0].to_string(),
            tags: Vec::new(),
            q: String::new(),
            label: "lastUpdate".to_string(),
            cursor: 1,
            total: 0,
            exhausted: false,
        }
    }

    // ---------------- 第八十四轮：索引固定元数据（作者 / 更新时间 / 体积） ----------------

    fn summary_with_meta(
        id: i64,
        title: &str,
        creator: Option<&str>,
        last_update: Option<&str>,
        file_size: Option<i64>,
    ) -> OnlineModSummary {
        let mut raw = serde_json::Map::new();
        if let Some(text) = last_update {
            raw.insert("lastUpdate".to_string(), Value::String(text.to_string()));
        }
        OnlineModSummary {
            mod_id: id,
            title: title.to_string(),
            creator: creator.map(|text| text.to_string()),
            thumbnail: None,
            installs: Some(7),
            installs_truncated: false,
            rating: Some(4.5),
            mod_status: None,
            user_installed: false,
            user_downloaded: false,
            update_available: false,
            game_title_id: Some(GAME_AOE2DE),
            tag_ids: vec![15],
            tag_names: vec!["Random Maps".to_string()],
            file_size,
            create_date: None,
            raw: if raw.is_empty() { Value::Null } else { Value::Object(raw) },
        }
    }

    #[test]
    fn index_item_carries_author_update_time_and_file_size() {
        let item = index_item_from(&summary_with_meta(
            1001,
            "38k_B-Mangrove",
            Some("Myk38k"),
            Some("2019-11-16T16:15:11.673"),
            Some(2_048),
        ));
        assert_eq!(item.mod_id, 1001);
        assert_eq!(item.title, "38k_B-Mangrove");
        assert_eq!(item.creator, "Myk38k");
        assert_eq!(item.last_update, "2019-11-16T16:15:11.673");
        assert_eq!(item.file_size, Some(2_048));
        assert!(item.first_seen_ms > 0);
    }

    #[test]
    fn index_item_tolerates_missing_author_date_and_size() {
        // 列表缺作者 / 缺时间 / 体积为 0（服务端占位）时不得 panic、不得伪造值
        let item = index_item_from(&summary_with_meta(2002, "Bare Mod", None, None, Some(0)));
        assert_eq!(item.creator, "");
        assert_eq!(item.last_update, "");
        assert_eq!(item.file_size, None, "0 字节不得当作真实体积");
    }

    #[test]
    fn upsert_refreshes_last_update_and_keeps_first_seen() {
        let mut store = Store::default();
        upsert_items(
            &mut store,
            &[summary_with_meta(
                1001,
                "Mod A",
                Some("old author"),
                Some("2019-11-16T16:15:11.673"),
                Some(1_024),
            )],
        );
        let first_seen = store.items.get("1001").unwrap().first_seen_ms;

        upsert_items(
            &mut store,
            &[summary_with_meta(
                1001,
                "Mod A",
                Some("new author"),
                Some("2026-11-25T10:00:00"),
                Some(2_048),
            )],
        );
        let item = store.items.get("1001").unwrap();
        assert_eq!(item.last_update, "2026-11-25T10:00:00", "更新时间必须随同步刷新");
        assert_eq!(item.creator, "new author");
        assert_eq!(item.file_size, Some(2_048));
        assert_eq!(item.first_seen_ms, first_seen, "首次收录时间不因更新而丢失");
    }

    #[test]
    fn search_item_projects_index_metadata() {
        let item = index_item_from(&summary_with_meta(
            1001,
            "38k_B-Mangrove",
            Some("Myk38k"),
            Some("2019-11-16T16:15:11.673"),
            Some(2_048),
        ));
        let hit = search_item_from_index_item(&item, None, "creator");
        assert_eq!(hit.mod_id, 1001);
        assert_eq!(hit.title, "38k_B-Mangrove");
        assert_eq!(hit.creator.as_deref(), Some("Myk38k"));
        assert_eq!(hit.last_update.as_deref(), Some("2019-11-16T16:15:11.673"));
        assert_eq!(hit.file_size, Some(2_048));
        assert!(hit.raw.as_object().map(|map| map.is_empty()).unwrap_or(false));

        // 空作者 / 空时间在结果里必须是 None，不能返回空串冒充数据
        let bare = index_item_from(&summary_with_meta(2002, "Bare Mod", None, None, None));
        let hit = search_item_from_index_item(&bare, None, "title");
        assert_eq!(hit.creator, None);
        assert_eq!(hit.last_update, None);
        assert_eq!(hit.file_size, None);
    }

    fn temp_index_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "aoe2mm-index-{tag}-{}-{}.json",
            std::process::id(),
            now_ms()
        ))
    }

    #[test]
    fn legacy_index_without_new_fields_loads_and_keeps_items() {
        // 模拟升级前的 v2 索引文件：条目没有 fileSize 字段，读盘后不得整份丢弃
        let mut store = Store::default();
        upsert_items(&mut store, &[summary(1, "Legacy")]);
        let mut value = serde_json::to_value(&store).expect("索引应可序列化");
        for item in value["items"].as_object_mut().expect("items 是对象").values_mut() {
            item.as_object_mut().expect("条目是对象").remove("fileSize");
        }
        let path = temp_index_path("legacy");
        std::fs::write(&path, serde_json::to_vec(&value).expect("值应可序列化")).expect("写入临时索引");

        let loaded = read_store(&path);
        let _ = std::fs::remove_file(&path);
        assert_eq!(loaded.version, CURRENT_VERSION, "旧文件版本一致，不得触发重建");
        assert_eq!(loaded.items.len(), 1, "旧条目必须保留");
        let item = loaded.items.get("1").expect("旧条目应可读取");
        assert_eq!(item.file_size, None, "缺字段按 None 处理");
        assert_eq!(item.last_update, "");
        assert_eq!(item.creator, "tester");
    }

    #[test]
    fn missing_author_and_date_do_not_drop_index_entry() {
        // 缺作者 / 缺更新时间属于正常数据，不是坏条目：读盘后必须仍在索引里（仍可被搜到）
        let mut store = Store::default();
        upsert_items(&mut store, &[summary_with_meta(3003, "No Meta Mod", None, None, None)]);
        let path = temp_index_path("nometa");
        std::fs::write(&path, serde_json::to_vec(&store).expect("值应可序列化")).expect("写入临时索引");

        let loaded = read_store(&path);
        let _ = std::fs::remove_file(&path);
        let item = loaded.items.get("3003").expect("缺作者/时间的条目不得被剔除");
        assert_eq!(item.creator, "");
        assert_eq!(item.last_update, "");
    }

    #[test]
    fn detail_candidate_prefers_newest_first_seen() {
        let mut store = Store::default();
        // 老条目：订阅数极高，但入库很早
        upsert_items(&mut store, &[summary_with_meta(1001, "Old Popular", None, None, None)]);
        {
            let item = store.items.get_mut("1001").expect("老条目应存在");
            item.first_seen_ms = 1_000;
            item.installs = 90_000;
        }
        // 新条目：订阅数很低，但刚刚入库（模拟 /Find 新增）
        upsert_items(&mut store, &[summary_with_meta(2002, "Fresh Mod", None, None, None)]);
        {
            let item = store.items.get_mut("2002").expect("新条目应存在");
            item.first_seen_ms = 9_000;
            item.installs = 3;
        }

        let skip = std::collections::HashSet::new();
        let allow: Vec<i64> = Vec::new();
        assert_eq!(
            pick_detail_candidate(&store, &skip, &allow),
            Some(2002),
            "新入库的 Mod 必须先抓详情，而不是先抓订阅数最高的老条目"
        );

        // 已确认永久跳过的条目不再入选，自动退回下一条
        {
            let item = store.items.get_mut("2002").expect("新条目应存在");
            item.detail_status = Some(DETAIL_STATUS_PERMANENT_SKIP.to_string());
            item.detail_fetched_at = Some(1);
        }
        assert_eq!(pick_detail_candidate(&store, &skip, &allow), Some(1001));

        // 临时失败条目只有被显式重试放行后才入队；未放行时不入选
        {
            let item = store.items.get_mut("1001").expect("老条目应存在");
            item.detail_status = Some(DETAIL_STATUS_TRANSIENT.to_string());
            item.detail_fetched_at = Some(1);
        }
        assert_eq!(pick_detail_candidate(&store, &skip, &allow), None);
        let mut allow = vec![1001];
        assert_eq!(pick_detail_candidate(&store, &skip, &allow), Some(1001));

        // 本轮已尝试过的条目（skip）不会被反复挑中
        let mut skip = std::collections::HashSet::new();
        skip.insert(1001);
        assert_eq!(pick_detail_candidate(&store, &skip, &allow), None);
    }

    #[test]
    fn detail_payload_fills_create_date_only_when_missing() {
        // 列表里没给 createDate 的条目：详情回包补上，字符串与毫秒同源
        let mut store = Store::default();
        upsert_items(&mut store, &[summary_with_meta(3003, "No Date", None, None, None)]);
        let detail = json!({
            "modId": 3003,
            "modName": "No Date",
            "createDate": "2025-08-12T14:16:47.227",
            "lastUpdate": "2025-08-13T14:31:28.84"
        });
        {
            let item = store.items.get_mut("3003").expect("条目应存在");
            assert!(item.create_date_ms.is_none());
            assert!(fill_create_date_from_detail(item, &detail));
            assert_eq!(item.create_date.as_deref(), Some("2025-08-12T14:16:47.227"));
            assert!(item.create_date_ms.is_some());
            // 发布时间绝不能被 lastUpdate 顶替
            assert_ne!(item.create_date.as_deref(), Some(item.last_update.as_str()));
        }

        // 已有有效 createDate：不被详情里的新值覆盖
        let mut store = Store::default();
        let mut existing = summary_with_meta(4004, "Has Date", None, None, None);
        existing.create_date = Some("2020-01-01T00:00:00.000".to_string());
        upsert_items(&mut store, &[existing]);
        let before = store.items.get("4004").and_then(|item| item.create_date_ms);
        assert!(before.is_some());
        let detail = json!({ "modId": 4004, "createDate": "2026-01-01T00:00:00.000" });
        {
            let item = store.items.get_mut("4004").expect("条目应存在");
            assert!(!fill_create_date_from_detail(item, &detail));
            assert_eq!(item.create_date.as_deref(), Some("2020-01-01T00:00:00.000"));
            assert_eq!(item.create_date_ms, before);
        }

        // 详情没有 createDate / 值非法：保持 None，不伪造时间
        let mut store = Store::default();
        upsert_items(&mut store, &[summary_with_meta(5005, "Bad Date", None, None, None)]);
        let detail = json!({ "modId": 5005, "createDate": "not-a-date" });
        {
            let item = store.items.get_mut("5005").expect("条目应存在");
            assert!(!fill_create_date_from_detail(item, &detail));
            assert!(item.create_date.is_none());
            assert!(item.create_date_ms.is_none());
        }
    }

    #[test]
    fn hydrate_uses_cached_details_without_network() {
        let mut store = Store::default();
        upsert_items(&mut store, &[summary_with_meta(6006, "Cached Detail", None, None, None)]);
        {
            let item = store.items.get_mut("6006").expect("条目应存在");
            assert!(item.create_date_ms.is_none());
            item.detail = Some(json!({ "modId": 6006, "createDate": "2024-05-16T00:24:15.073" }));
        }
        // 另一条没有详情：不得凭 lastUpdate 编造 createDate
        upsert_items(&mut store, &[summary_with_meta(7007, "No Detail", None, Some("2024-06-01T00:00:00.000"), None)]);

        assert_eq!(hydrate_create_dates_from_details(&mut store), 1);
        let cached = store.items.get("6006").expect("条目应存在");
        assert_eq!(cached.create_date.as_deref(), Some("2024-05-16T00:24:15.073"));
        assert!(cached.create_date_ms.is_some());
        let bare = store.items.get("7007").expect("条目应存在");
        assert!(bare.create_date.is_none());
        assert!(bare.create_date_ms.is_none());
        // 再跑一次：已补齐的不重复计数
        assert_eq!(hydrate_create_dates_from_details(&mut store), 0);
    }

    #[test]
    fn detail_failure_classification_separates_permanent_from_transient() {
        let cases = [
            (ApiFailure::new("not_found", "x", Some(404)), DETAIL_STATUS_PERMANENT_SKIP, "http_404"),
            (ApiFailure::new("unauthenticated", "x", Some(401)), DETAIL_STATUS_TRANSIENT, "http_401"),
            (ApiFailure::new("http", "x", Some(429)), DETAIL_STATUS_TRANSIENT, "http_429"),
            (ApiFailure::new("http", "x", Some(503)), DETAIL_STATUS_TRANSIENT, "http_5xx"),
            (ApiFailure::new("network", "x", None), DETAIL_STATUS_TRANSIENT, "network_error"),
            (ApiFailure::new("parse", "x", None), DETAIL_STATUS_TRANSIENT, "parse_error"),
        ];
        for (err, expect_status, expect_reason) in cases {
            let (status, reason) = classify_detail_failure(&err);
            assert_eq!(status, expect_status, "kind={} status", err.kind);
            assert_eq!(reason, expect_reason, "kind={} reason", err.kind);
        }
    }

    #[test]
    fn detail_ok_classification_empty_invalid_transient_too_large_skip() {
        assert_eq!(
            classify_detail_ok(&json!({ "a": 1 }), false),
            (DETAIL_STATUS_SUCCESS, "success")
        );
        assert_eq!(
            classify_detail_ok(&Value::Null, false),
            (DETAIL_STATUS_TRANSIENT, "response_empty")
        );
        assert_eq!(
            classify_detail_ok(&json!([1, 2, 3]), false),
            (DETAIL_STATUS_TRANSIENT, "response_invalid")
        );
        assert_eq!(
            classify_detail_ok(&json!({ "a": 1 }), true),
            (DETAIL_STATUS_PERMANENT_SKIP, "response_too_large")
        );
    }

    #[test]
    fn detail_status_legacy_compat_and_unresolved_count() {
        let mut store = Store::default();
        // 1 fresh，2 success，3 permanent_skip，4 transient，5 legacy（旧记录兼容态）
        upsert_items(&mut store, &[summary(1, "Fresh")]);
        upsert_items(&mut store, &[summary(2, "Success")]);
        upsert_items(&mut store, &[summary(3, "Permanent")]);
        upsert_items(&mut store, &[summary(4, "Transient")]);
        upsert_items(&mut store, &[summary(5, "Legacy")]);

        {
            let s = store.items.get_mut("2").expect("条目应存在");
            s.detail = Some(json!({ "modId": 2 }));
        }
        {
            let s = store.items.get_mut("3").expect("条目应存在");
            s.detail_status = Some(DETAIL_STATUS_PERMANENT_SKIP.to_string());
            s.detail_fetched_at = Some(1);
        }
        {
            let s = store.items.get_mut("4").expect("条目应存在");
            s.detail_status = Some(DETAIL_STATUS_TRANSIENT.to_string());
            s.detail_fetched_at = Some(1);
        }
        {
            // 旧记录：有 fetched_at 但无显式 status → 兼容推导 legacy
            let s = store.items.get_mut("5").expect("条目应存在");
            s.detail_fetched_at = Some(1);
        }

        assert_eq!(detail_status_of(store.items.get("1").expect("条目应存在")), "");
        assert_eq!(
            detail_status_of(store.items.get("5").expect("条目应存在")),
            DETAIL_STATUS_LEGACY
        );
        // 未解决：fresh + transient + legacy = 3；success / permanent 不计入
        assert_eq!(count_detail_unresolved(&store), 3);

        let skip = std::collections::HashSet::new();
        let allow_empty: Vec<i64> = Vec::new();
        // 未放行时 transient 不入队；候选只能是 fresh 或 legacy
        let picked = pick_detail_candidate(&store, &skip, &allow_empty);
        assert!(picked == Some(1) || picked == Some(5));

        let mut allow = vec![4];
        let picked_with_transient = pick_detail_candidate(&store, &skip, &allow);
        assert!(picked_with_transient.is_some());
        allow.clear();
    }
}
