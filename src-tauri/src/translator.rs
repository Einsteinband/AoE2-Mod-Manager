//! 在线模组「一键翻译」+ 本地译文缓存。
//!
//! 设计要点（与 cache.rs 保持同一套心智模型，便于排查）：
//! 1. **请求全部在 Rust 端**：前端只 `invoke("translate_mod_text")`，与 CSP / CORS 无关；
//!    代理复用 [`crate::net`]（手动 > 系统注册表 > 环境变量 > 直连）。
//! 2. **免 key 两级链路**：Google 免费端点 → MyMemory，都不需要注册或申请额度。
//!    有代理时 Google 优先（译文质量最好）；直连时 MyMemory 优先（国内多数可直连）。
//! 3. **单飞 + 全局 FIFO 队列 + 自适应发送节奏**：同一 modId 同时只跑一个任务；
//!    全局按票号 FIFO 起步、最多 3 个请求同时在飞、任意两次外部请求至少隔 250ms；
//!    一旦检测到 429 / quota 立刻退避抬高间隔，连续成功后再逐步收回基础间隔。
//! 4. **本地缓存（v2，按语言隔离）**：`%APPDATA%\com.aoe2.modmanager\translation_cache.json`
//!    结构 `{version:2, entries: {modId: {语言代码: {...}}}}`，各语言互不覆盖；
//!    v1 的扁平结构（只有中文）读盘时自动迁移到 `zh-cn` 并写回文件。
//! 5. **originalHash（FNV-1a 64）**：作者改了标题或描述 → 哈希变化 → 整条重译并覆盖，
//!    绝不把旧译文贴到新文本上。哈希只用于变化检测，**不引入 md5 crate**（红线：不加依赖）。
//! 6. **绝不自动翻译**：本模块只在用户点击时被调用。
//! 7. **目标语言与 UI 语言解耦**：语言由设置（`target_language`）决定，缺省时跟随界面语言；
//!    前端每次调用都显式传 `targetLang`，Rust 读设置兜底，不写死任何语言。

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};


use crate::net;
use crate::online::ApiFailure;
use crate::settings;
use crate::user_err;

pub const FILE_NAME: &str = "translation_cache.json";
/// 可选配置（不存在 = 自动选择接口）；与其它配置同目录，**不动 settings.rs**
pub const CONFIG_FILE: &str = "translate_config.json";
/// 1 = 扁平 `{modId: entry}`（只可能是中文）；2 = 按语言隔离 `{modId: {lang: entry}}`
pub const CURRENT_VERSION: u32 = 2;
/// 找不到任何语言线索时的兼底语言（也是 v1 缓存迁移到的语言）
pub const DEFAULT_LANG: &str = "zh-cn";
/// 旧版缓存全是中文，迁移时统一放进这个 key
const LEGACY_LANG: &str = "zh-cn";
/// 设置页可选的目标语言（与前端下拉框一致；顺序不影响逻辑）
pub const SUPPORTED_LANGS: [&str; 9] = ["zh-cn", "zh-tw", "en", "ja", "ko", "ru", "fr", "de", "es"];
/// 单次翻译的原文上限（字符）：描述动辄上万字，超出部分截断并提示，避免一次点击发几十个请求
const MAX_TOTAL_CHARS: usize = 6_000;
/// 描述少于此字符数就**拒绝翻译**（详情还没加载完 / 本来就没描述）。
/// 历史 bug：空描述会被当成原文算进 hash，存进缓存后永远不再翻译。
const MIN_DESC_CHARS: usize = 5;
/// 批量只读探测一次最多接受多少条（列表一页也就几十条）
const MAX_BATCH_PROBES: usize = 400;
/// 分块数量上限（安全阀，正常描述远低于此值）
const MAX_CHUNKS: usize = 12;
/// Google gtx 端点的单次 q 长度上限（保守值）
const GOOGLE_CHUNK: usize = 1_500;
/// MyMemory 匿名调用单次上限约 500 字节，取 450 字符保守值
const MYMEMORY_CHUNK: usize = 450;
/// 两次外部翻译请求之间的**硬性**最小间隔（基础值）。
/// 10 次连点、或一个长描述被拆成多块，出口实际节奏都受这里控制。
/// 250ms → 800ms：Google 免费端点按 250ms 节奏批量打很容易被判定为脚本（429），
/// 统一提到 800ms 降速；自适应退避只会在它之上继续拉长，永远不会低于这个值。
const MIN_REQUEST_GAP_MS: u64 = 800;
/// 自适应退避的上限：持续被限流时最多放慢到这个间隔
const MAX_REQUEST_GAP_MS: u64 = 4_000;
/// 连续成功多少次就把发送间隔收窄一档（逐步回到 [`MIN_REQUEST_GAP_MS`]）
const GAP_RELAX_AFTER: u64 = 20;
/// 同时在飞的翻译请求上限（与批量 worker 数一致；起跑顺序仍严格 FIFO）
const MAX_INFLIGHT_REQUESTS: usize = 3;
/// 发送间隔的随机抖动上限：完全固定节奏反而更容易被判定为脚本
const GAP_JITTER_MS: u64 = 60;
/// 网络抖动 / 服务端 5xx 在同一 provider 内的有限重试次数（不含首次请求）；限流与不可重试错误不重试
const TRANSLATE_RETRY_MAX: u32 = 1;
/// 有限重试前的短退避（ms），仅用于网络 / 5xx 抖动；限流不等待、直接切备用引擎
const TRANSLATE_RETRY_BACKOFF_MS: u64 = 300;

// ---------------- 数据结构 ----------------

/// 翻译结果（前端直接使用）
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Translation {
    pub mod_id: i64,
    /// 目标语言（小写：zh-cn / ja …）
    pub lang: String,
    /// FNV-1a 64 的 16 位 hex，来自 title + description
    pub original_hash: String,
    /// 译文标题（字段名不再带 zh 前缀：目标语言是任意的）
    pub title: String,
    pub desc: String,
    /// google | mymemory
    pub provider: String,
    /// 实际送去翻译的字符数（标题 + 描述）
    pub char_count: u64,
    pub saved_at_ms: u64,
    /// true = 直接命中本地缓存，一个 HTTP 都没发
    pub cached: bool,
    /// true = 描述过长被截断，只翻译了前 MAX_TOTAL_CHARS 个字符
    pub truncated: bool,
}

/// 缓存里的一条译文（键 = modId → 语言代码）
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    #[serde(default)]
    pub original_hash: String,
    /// 只由标题算出的哈希。列表卡片拿不到描述（官方列表不带 description），
    /// 重启后靠它把译文标题接回来，而不必等详情。
    #[serde(default)]
    pub title_hash: String,
    /// v1 的 `zhTitle` 靠 alias 兼容读入
    #[serde(default, alias = "zhTitle")]
    pub title: String,
    /// v1 的 `zhDesc` 靠 alias 兼容读入
    #[serde(default, alias = "zhDesc")]
    pub desc: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub char_count: u64,
    #[serde(default)]
    pub saved_at_ms: u64,
}

impl Entry {
    /// 空内容脏数据：描述或标题为空、哈希不是 16 位 hex —— 一律视为无效条目。
    /// （历史 bug：详情未加载完就点翻译，会把空描述存进缓存，导致永远不再翻译）
    fn is_dirty(&self) -> bool {
        self.title.trim().is_empty()
            || self.desc.trim().is_empty()
            || self.original_hash.trim().len() != 16
    }
    fn into_translation(self, mod_id: i64, lang: &str, cached: bool, truncated: bool) -> Translation {
        Translation {
            mod_id,
            lang: lang.to_string(),
            original_hash: self.original_hash,
            title: self.title,
            desc: self.desc,
            provider: self.provider,
            char_count: self.char_count,
            saved_at_ms: self.saved_at_ms,
            cached,
            truncated,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Store {
    #[serde(default = "default_version")]
    pub version: u32,
    /// modId（字符串）→ 语言代码 → 译文。按语言隔离：切目标语言不会互相覆盖。
    #[serde(default)]
    pub entries: BTreeMap<String, BTreeMap<String, Entry>>,
}

fn default_version() -> u32 {
    CURRENT_VERSION
}

impl Default for Store {
    fn default() -> Self {
        Self { version: CURRENT_VERSION, entries: BTreeMap::new() }
    }
}

/// 可选配置文件（`translate_config.json`）。
/// 不存在时全部走默认值 —— **不配 key 也能完整使用**。
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    /// auto（默认） | google | mymemory
    pub provider: String,
    /// 预留：百度通用翻译需要 appId + 密钥 + MD5 签名，当前版本未启用（不加 md5 依赖）
    #[allow(dead_code)]
    pub baidu: BaiduKeys,
    /// 预留：彩云小译需要 token，当前版本未启用
    #[allow(dead_code)]
    pub caiyun: CaiyunKeys,
}

#[allow(dead_code)]
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct BaiduKeys {
    pub app_id: String,
    pub secret: String,
}

#[allow(dead_code)]
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct CaiyunKeys {
    pub token: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Provider {
    Google,
    MyMemory,
}

impl Provider {
    fn name(self) -> &'static str {
        match self {
            Provider::Google => "google",
            Provider::MyMemory => "mymemory",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Provider::Google => "Google 翻译（免费端点）",
            Provider::MyMemory => "MyMemory",
        }
    }

    fn chunk_chars(self) -> usize {
        match self {
            Provider::Google => GOOGLE_CHUNK,
            Provider::MyMemory => MYMEMORY_CHUNK,
        }
    }
}

// ---------------- 队列与限速 ----------------

/// 全局翻译队列状态。
///
/// 语义（用户 10 秒内点 10 个模组也不会碰限流）：
/// 1. **严格 FIFO 起步**：按票号顺序开跑，最多 [`MAX_INFLIGHT_REQUESTS`] 个请求同时在飞；
/// 2. **发送间隔**：任意两次外部 HTTP 请求之间至少 [`MIN_REQUEST_GAP_MS`]（800ms + 抖动），
///    包括同一个模组描述分段时产生的多块请求。
///
/// 突发怎么控制：800ms 间隔保证 `throttle()` 不会把请求挤成一团，在飞数 ≤ 3 保证并发有上限；
/// 一旦某个请求返回 429 / quota，`note_rate_limited()` 立刻把间隔翻倍并追加冷却，
/// 连续成功 [`GAP_RELAX_AFTER`] 次后再收窄一档，全程不需要用户手动调速。
struct Queue {
    /// 下一个要发的票号
    next_ticket: u64,
    /// 下一个允许起跑的票号（起跑顺序 = 票号顺序，保证 FIFO）
    serving: u64,
    /// 已拿到执行权、还没释放的请求数
    active: usize,
    /// 下一次允许对外发请求的时间点（毫秒）
    next_allowed_ms: u64,
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue {
    next_ticket: 0,
    serving: 0,
    active: 0,
    next_allowed_ms: 0,
});

/// 当前发送间隔（毫秒）：被 429 抬高，被连续成功收窄
static GAP_MS: AtomicU64 = AtomicU64::new(MIN_REQUEST_GAP_MS);
/// 连续成功计数
static SUCCESS_STREAK: AtomicU64 = AtomicU64::new(0);
/// 抖动用的 xorshift 种子（不引入 rand 依赖）
static JITTER_SEED: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
static QUEUE_CV: Condvar = Condvar::new();

/// 队列里的一个位置：拿到即独占执行权，`drop` 时自动把执行权交给下一位
struct Slot {
    ticket: u64,
}

impl Slot {
    fn acquire() -> Slot {
        let mut queue = QUEUE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let ticket = queue.next_ticket;
        queue.next_ticket = queue.next_ticket.saturating_add(1);
        // 两道门：① 必须轮到自己（严格 FIFO，后来者不会被饿死）② 在飞数不超过上限
        while queue.serving != ticket || queue.active >= MAX_INFLIGHT_REQUESTS {
            queue = QUEUE_CV.wait(queue).unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        queue.serving = queue.serving.saturating_add(1);
        queue.active += 1;
        log::debug!(target: "translate", "获得翻译队列执行权：ticket={ticket}");
        Slot { ticket }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut queue = QUEUE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.active = queue.active.saturating_sub(1);
        log::debug!(target: "translate", "交还翻译队列执行权：ticket={}", self.ticket);
        QUEUE_CV.notify_all();
    }
}

/// 每个外部请求前调用：在全局发送时间轴上给自己占一个位置，然后等到能发为止。
///
/// 位置是**原子预定**的（先推进 next_allowed_ms，再放锁去睡），所以即使有
/// [`MAX_INFLIGHT_REQUESTS`] 个任务同时在跑，两次真实请求的间隔也不会被压扁。
fn throttle() {
    let gap = GAP_MS.load(Ordering::Relaxed) + jitter_ms(GAP_JITTER_MS);
    let mut queue = QUEUE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let now = now_ms();
    let start_at = queue.next_allowed_ms.max(now);
    queue.next_allowed_ms = start_at.saturating_add(gap);
    // 睡之前放开队列锁：排队者不会因为这一次等待被卡在互斥量上
    drop(queue);
    if start_at > now {
        std::thread::sleep(Duration::from_millis(start_at - now));
    }
}

/// xorshift 抖动：不引入 rand 依赖（红线：不加依赖）
fn jitter_ms(max: u64) -> u64 {
    if max == 0 {
        return 0;
    }
    let mut x = JITTER_SEED.load(Ordering::Relaxed);
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    JITTER_SEED.store(x, Ordering::Relaxed);
    x % (max + 1)
}

/// 429 / quota / rate limit：这些错误需要退避，而不是换接口或重试
fn rate_limited(err: &ApiFailure) -> bool {
    if err.kind == "quota" || err.status == Some(429) {
        return true;
    }
    let text = err.message.to_lowercase();
    text.contains("429")
        || text.contains("too many")
        || text.contains("quota")
        || text.contains("rate limit")
}

/// 错误在「同一 provider 内」是否值得有限重试的分类。
///
/// - [`RetryClass::RateLimited`]：429 / 限流，不在当前引擎内重试，立即交上层切备用引擎；
/// - [`RetryClass::Retryable`]：网络传输抖动、服务端 5xx，允许有限次重试后再切备用；
/// - [`RetryClass::Fatal`]：参数 / 内容 / 响应格式 / 鉴权拦截等不可重试错误，直接切备用或失败。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RetryClass {
    RateLimited,
    Retryable,
    Fatal,
}

fn classify_retry(err: &ApiFailure) -> RetryClass {
    if rate_limited(err) {
        return RetryClass::RateLimited;
    }
    match err.kind.as_str() {
        "network" => RetryClass::Retryable,
        "http" => match err.status {
            Some(s) if (500..=599).contains(&s) => RetryClass::Retryable,
            _ => RetryClass::Fatal,
        },
        "blocked" | "invalid" | "parse" | "unauthenticated" => RetryClass::Fatal,
        _ => RetryClass::Fatal,
    }
}

/// 一次请求成功：连续成功 [`GAP_RELAX_AFTER`] 次就把间隔收窄一档，逐步回到基础值
fn note_request_success() {
    let streak = SUCCESS_STREAK.fetch_add(1, Ordering::Relaxed) + 1;
    if streak % GAP_RELAX_AFTER != 0 {
        return;
    }
    let previous = GAP_MS.load(Ordering::Relaxed);
    if previous <= MIN_REQUEST_GAP_MS {
        return;
    }
    let next = (previous * 3 / 4).max(MIN_REQUEST_GAP_MS);
    GAP_MS.store(next, Ordering::Relaxed);
    log::info!(target: "translate", "翻译接口恢复正常，发送间隔收窄到 {next}ms");
}

/// 检测到 429 / quota：立刻抬高发送间隔，并把整个队列的下一次发送时间往后推（冷却）
fn note_rate_limited() {
    let previous = GAP_MS.load(Ordering::Relaxed);
    let next = (previous * 2).clamp(MIN_REQUEST_GAP_MS, MAX_REQUEST_GAP_MS);
    GAP_MS.store(next, Ordering::Relaxed);
    SUCCESS_STREAK.store(0, Ordering::Relaxed);
    let cooldown = next * 2;
    {
        let mut queue = QUEUE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.next_allowed_ms = queue.next_allowed_ms.max(now_ms().saturating_add(cooldown));
    }
    if next != previous {
        log::warn!(
            target: "translate",
            "检测到限流，发送间隔 {previous}ms → {next}ms（冷却 {cooldown}ms）"
        );
    } else {
        log::warn!(target: "translate", "持续限流，发送间隔已在上限 {next}ms（冷却 {cooldown}ms）");
    }
}

/// 单飞：同一个 modId 同时只允许一个翻译任务（多入口 / 连点 / 多窗口都挡得住）
struct Inflight {
    mod_id: i64,
}

static INFLIGHT: Mutex<Vec<i64>> = Mutex::new(Vec::new());

impl Inflight {
    fn acquire(mod_id: i64) -> Result<Inflight, ApiFailure> {
        let mut list = INFLIGHT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if list.contains(&mod_id) {
            return Err(ApiFailure::new("busy", user_err("translate.busy", json!({})), None));
        }
        list.push(mod_id);
        Ok(Inflight { mod_id })
    }
}

impl Drop for Inflight {
    fn drop(&mut self) {
        let mut list = INFLIGHT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        list.retain(|id| *id != self.mod_id);
    }
}

// ---------------- 小工具 ----------------

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn strip_bom(bytes: &[u8]) -> &[u8] {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        &bytes[3..]
    } else {
        bytes
    }
}

/// FNV-1a 64：只用于「原文是否变了」的变化检测，不是安全哈希
fn fnv1a64(text: &str) -> u64 {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    }
    hash
}

/// 哈希前的归一化。
///
/// 同一个模组的描述文本在两处的来源不同：
/// - 在线页：API 的 HTML 经前端 `plainText()`（保留换行、不解 `&#39;`）；
/// - 本地页：info.json 经 `scan.rs clean_description()`（逐行 trim、解 `&#39;`）。
/// 空白与实体的差异是**系统性**的，不归一化就会出现「在线翻过、本地却认不出」
/// （更糟的是两个页面反复互相覆盖缓存）。所以算 hash 前先解实体、再去掉所有空白。
fn normalize_for_hash(text: &str) -> String {
    unescape_basic(text).chars().filter(|c| !c.is_whitespace()).collect()
}

/// 标题 + 描述拼起来算哈希：任一实质内容变化都会重译；
/// 仅空白/实体差异不算变化（避免两页互相失效）。
fn hash_of(title: &str, description: &str) -> String {
    format!(
        "{:016x}",
        fnv1a64(&format!(
            "{}{}{}",
            normalize_for_hash(title),
            '\u{1}',
            normalize_for_hash(description)
        ))
    )
}

/// 只由标题算出的哈希：列表卡片拿不到描述时用它匹配缓存（重启后标题不发回英文）
fn title_hash(title: &str) -> String {
    format!("{:016x}", fnv1a64(&normalize_for_hash(title)))
}

/// 语言代码规范化：小写、`_` → `-`、只留字母数字与连字符。
/// 非法/空 → 空串（由调用方决定兼底）。
fn normalize_lang(raw: &str) -> String {
    let lowered = raw.trim().to_lowercase().replace('_', "-");
    if !(2..=10).contains(&lowered.len()) {
        return String::new();
    }
    if !lowered.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return String::new();
    }
    lowered
}

/// 界面语言 → 翻译目标语言（设置里选「跟随界面语言」时用）。
/// zh → zh-cn；zh-tw/zh-hant → zh-tw；其它同码即目标码。
fn lang_from_locale(locale: &str) -> String {
    match normalize_lang(locale).as_str() {
        "" => DEFAULT_LANG.to_string(),
        "zh" | "zh-hans" | "zh-cn" | "zh-sg" => "zh-cn".to_string(),
        "zh-tw" | "zh-hk" | "zh-hant" => "zh-tw".to_string(),
        other => other.to_string(),
    }
}

/// 供应商要求的语言字串（MyMemory / 部分 Google 入口要大写区）
fn provider_target(lang: &str) -> String {
    match lang {
        "zh-cn" => "zh-CN".to_string(),
        "zh-tw" => "zh-TW".to_string(),
        other => other.to_string(),
    }
}

/// 解析本次翻译的目标语言：命令参数 → settings.target_language → 界面语言 → zh-cn
///
/// `pub(crate)`：在线索引的本地搜索要用同一套语言解析，
/// 避免「设置里选了跟随界面语言，搜索却按 zh-cn 匹配」这种错位。
pub(crate) fn resolve_lang(app: &tauri::AppHandle, requested: Option<&str>) -> String {
    if let Some(lang) = requested {
        let normalized = normalize_lang(lang);
        if !normalized.is_empty() {
            return normalized;
        }
    }
    let settings = settings::load_for_app(app);
    let from_settings = normalize_lang(&settings.target_language);
    if !from_settings.is_empty() {
        return from_settings;
    }
    lang_from_locale(&settings.locale)
}

fn truncate_chars(text: &str, max: usize) -> (String, bool) {
    if text.chars().count() <= max {
        return (text.to_string(), false);
    }
    (text.chars().take(max).collect(), true)
}

fn snippet(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    format!("{}…", trimmed.chars().take(max).collect::<String>())
}

/// 按行装箱分块：每块不超过 `max` 字符，超长行硬切；
/// 块与块之间用 "\n" 拼回，保证段落结构不塌陷。
fn chunk_text(text: &str, max: usize) -> Vec<String> {
    // 上限由调用方按 provider 决定（Google 1500 / MyMemory 450），这里只防 0 造成的死循环
    let max = max.max(1);
    let mut out: Vec<String> = Vec::new();
    let mut buf = String::new();
    for line in text.lines() {
        let line = line.trim_end();
        if line.chars().count() > max {
            if !buf.trim().is_empty() {
                out.push(std::mem::take(&mut buf));
            }
            let mut piece = String::new();
            for ch in line.chars() {
                piece.push(ch);
                if piece.chars().count() >= max {
                    out.push(std::mem::take(&mut piece));
                    if out.len() >= MAX_CHUNKS {
                        return out;
                    }
                }
            }
            if !piece.trim().is_empty() {
                out.push(piece);
            }
            if out.len() >= MAX_CHUNKS {
                return out;
            }
            continue;
        }
        let need = if buf.is_empty() { 0 } else { 1 };
        if !buf.is_empty() && buf.chars().count() + need + line.chars().count() > max {
            out.push(std::mem::take(&mut buf));
            if out.len() >= MAX_CHUNKS {
                return out;
            }
        }
        if !buf.is_empty() {
            buf.push('\n');
        }
        buf.push_str(line);
    }
    if !buf.trim().is_empty() {
        out.push(buf);
    }
    out
}

/// MyMemory 会把引号等转成 HTML 实体，这里做最小还原（绝不注入 v-html）
fn unescape_basic(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

// ---------------- 译文缓存 ----------------

struct Memory {
    path: PathBuf,
    store: Store,
}

static MEM: Mutex<Option<Memory>> = Mutex::new(None);
/// 写盘互斥：同一进程内绝不能同时动临时文件
static IO_LOCK: Mutex<()> = Mutex::new(());
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn path_for(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    // v3.2：目录可由用户在「设置 → 缓存与存储」里改到其它磁盘；
    // 默认仍然是应用配置目录（get_cache_dir 里做「读配置优先、回退默认」的判定）
    Ok(crate::get_cache_dir(app, "translation")?.join(FILE_NAME))
}

/// 读盘结果：除内存快照外，还告诉调用方要不要把文件重写一遍
struct LoadOutcome {
    store: Store,
    /// 被剔除的脏条目数
    dropped: usize,
    /// 是否从 v1 扁平结构迁移过来
    migrated: bool,
}

/// 读缓存：自动迁移 v1 → v2，并剔除脏条目（空标题 / 空描述 / 哈希格式不对）
fn read_store(path: &Path) -> LoadOutcome {
    let (mut store, migrated) = read_store_raw(path);

    let mut dropped = 0usize;
    for langs in store.entries.values_mut() {
        let before = langs.len();
        langs.retain(|lang, entry| !lang.trim().is_empty() && !entry.is_dirty());
        dropped += before.saturating_sub(langs.len());
    }
    store.entries.retain(|_, langs| !langs.is_empty());

    if dropped > 0 {
        log::warn!(target: "translate", "剔除 {dropped} 条空内容脏译文（历史 bug 残留）");
    }
    LoadOutcome { store, dropped, migrated }
}

fn read_store_raw(path: &Path) -> (Store, bool) {
    let Ok(bytes) = fs::read(path) else { return (Store::default(), false) };
    let stripped = strip_bom(&bytes);
    let Ok(value) = serde_json::from_slice::<Value>(stripped) else {
        log::warn!(target: "translate", "译文缓存不是合法 JSON，已按空缓存处理");
        return (Store::default(), false);
    };

    if is_v2_shape(&value) {
        let store = match serde_json::from_value::<Store>(value) {
            Ok(store) => {
                if store.version != CURRENT_VERSION {
                    log::info!(
                        target: "translate",
                        "译文缓存版本 {} 与当前 {} 不同，按同名结构继续读取",
                        store.version,
                        CURRENT_VERSION
                    );
                }
                Store { version: CURRENT_VERSION, entries: store.entries }
            }
            Err(e) => {
                log::warn!(target: "translate", "译文缓存结构无法解析（{e}），已按空缓存处理");
                Store::default()
            }
        };
        return (store, false);
    }

    // 其余情况都是 v1：`{version:1, entries:{modId: Entry}}` 或无包裹裸 map
    let flat: BTreeMap<String, Entry> = match value.get("entries") {
        Some(entries) => serde_json::from_value(entries.clone()).unwrap_or_default(),
        None => serde_json::from_value(value.clone()).unwrap_or_default(),
    };
    if flat.is_empty() {
        return (Store::default(), false);
    }
    let mut entries: BTreeMap<String, BTreeMap<String, Entry>> = BTreeMap::new();
    for (mod_id, entry) in flat {
        let mut langs = BTreeMap::new();
        // 旧缓存一定是用中文翻的，统一迁到 zh-cn，不丢数据
        langs.insert(LEGACY_LANG.to_string(), entry);
        entries.insert(mod_id, langs);
    }
    log::info!(
        target: "translate",
        "译文缓存是 v1 结构，已迁移 {} 个模组到 `{LEGACY_LANG}`",
        entries.len()
    );
    (Store { version: CURRENT_VERSION, entries }, true)
}

/// 判定是否为 v2 结构：`entries[modId]` 是一个「语言代码 → Entry」的对象，
/// 而不是一个 Entry（后者含 originalHash / title / zhTitle 这些字段）。
fn is_v2_shape(value: &Value) -> bool {
    let Some(first) = value.get("entries").and_then(|v| v.as_object()).and_then(|o| o.values().next())
    else {
        return false;
    };
    let Some(obj) = first.as_object() else { return false };
    !obj.keys().any(|key| {
        matches!(
            key.as_str(),
            "originalHash" | "titleHash" | "title" | "desc" | "zhTitle" | "zhDesc"
        )
    })
}

fn unique_tmp(path: &Path) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| FILE_NAME.to_string());
    path.with_file_name(format!("{name}.{}-{seq}.tmp", std::process::id()))
}

/// 先写唯一临时文件，再原子替换；rename 失败退 copy；都失败也**绝不删旧缓存**
fn write_store(path: &Path, store: &Store) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("无法创建配置目录 {}：{e}", parent.display()))?;
    }
    let text = serde_json::to_vec(store).map_err(|e| format!("译文缓存序列化失败：{e}"))?;
    let _io = IO_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let tmp = unique_tmp(path);
    fs::write(&tmp, &text).map_err(|e| format!("写入临时译文缓存失败（{}）：{e}", tmp.display()))?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(first) => match fs::copy(&tmp, path) {
            Ok(_) => {
                let _ = fs::remove_file(&tmp);
                log::warn!(target: "translate", "rename 失败（{first}），已用 copy 兜底写入译文缓存");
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

fn lock_mem() -> std::sync::MutexGuard<'static, Option<Memory>> {
    MEM.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn ensure_loaded(app: &tauri::AppHandle) -> Result<std::sync::MutexGuard<'static, Option<Memory>>, String> {
    // R242：载入过程可能就地重写（迁移旧格式 / 剔除坏条目），因此按写入路径保护。
    // 门禁在 MEM 之前取，避免「持 MEM 等门禁」与「持门禁等 MEM」形成等待环；
    // 同一线程内 put() 已取过门禁，这里靠 thread-local 重入，不会重复排队。
    let _gate = crate::data_dir::write_guard();
    let path = path_for(app)?;
    let mut guard = lock_mem();
    let need_reload = match guard.as_ref() {
        Some(mem) => mem.path != path,
        None => true,
    };
    if need_reload {
        let outcome = read_store(&path);
        let LoadOutcome { store, dropped, migrated } = outcome;
        log::info!(
            target: "translate",
            "译文缓存已载入内存：{} 个模组 / {} 条（{}）",
            store.entries.len(),
            store.entries.values().map(|langs| langs.len()).sum::<usize>(),
            path.display()
        );
        if migrated || dropped > 0 {
            match write_store(&path, &store) {
                Ok(()) => log::info!(
                    target: "translate",
                    "译文缓存已重写（迁移={migrated} 剔除={dropped} 条）"
                ),
                Err(e) => log::warn!(target: "translate", "重写译文缓存失败（下次写入会再试）：{e}"),
            }
        }
        *guard = Some(Memory { path, store });
    }
    Ok(guard)
}

/// 读缓存（只读，不刷新访问时间：译文没有 LRU 需求）
pub fn lookup(app: &tauri::AppHandle, mod_id: i64, lang: &str) -> Option<Entry> {
    let guard = ensure_loaded(app).ok()?;
    let mem = guard.as_ref()?;
    mem.store
        .entries
        .get(&mod_id.to_string())
        .and_then(|langs| langs.get(lang))
        .cloned()
}

/// 某个语言下**所有**已缓存译文标题（modId → 标题）。
///
/// 只给在线索引的中文搜索用：一次加锁扫全表，比在 3 万条索引上
/// 逐条 [`lookup`]（每次都要过一遍 Mutex + 字符串解析）快一个数量级。
/// 空标题 / 解析不出 modId 的脏条目直接跳过。
pub fn search_titles(app: &tauri::AppHandle, lang: &str) -> std::collections::HashMap<i64, String> {
    let normalized = normalize_lang(lang);
    let lang = if normalized.is_empty() { DEFAULT_LANG.to_string() } else { normalized };
    let mut out: std::collections::HashMap<i64, String> = std::collections::HashMap::new();

    // ① 批量标题翻译（只翻标题，覆盖面大）—— 语言槽位不匹配就整批忽略
    if let Ok(guard) = ensure_title_loaded(app) {
        if let Some(mem) = guard.as_ref() {
            if mem.store.target_lang == lang {
                for (key, entry) in mem.store.entries.iter() {
                    let title = entry.title.trim();
                    if title.is_empty() {
                        continue;
                    }
                    let Ok(mod_id) = key.parse::<i64>() else { continue };
                    if mod_id > 0 {
                        out.insert(mod_id, title.to_string());
                    }
                }
            }
        }
    }

    // ② 详情页翻过的完整译文：信息更全，覆盖 ①
    let Ok(guard) = ensure_loaded(app) else { return out };
    let Some(mem) = guard.as_ref() else { return out };
    for (key, langs) in mem.store.entries.iter() {
        let Some(title) = langs.get(&lang).map(|entry| entry.title.trim()).filter(|text| !text.is_empty())
        else {
            continue;
        };
        let Ok(mod_id) = key.parse::<i64>() else { continue };
        if mod_id <= 0 {
            continue;
        }
        out.insert(mod_id, title.to_string());
    }
    out
}

/// 写缓存：成功返回 path 便于日志；失败只记日志，绝不影响翻译结果。
/// **只写当前语言的槽位**，其它语言的译文原样保留。
pub fn put(app: &tauri::AppHandle, mod_id: i64, lang: &str, entry: Entry) -> Result<PathBuf, String> {
    // R242：门禁先于路径解析——迁移期间这次写入要么在迁移前写完，要么等迁移结束后
    // 解析到新目录再写，不会落回旧目录。
    let _gate = crate::data_dir::write_guard();
    let mut guard = ensure_loaded(app)?;
    let Some(mem) = guard.as_mut() else {
        return Err(user_err("translate.cacheNotReady", json!({})));
    };
    mem.store
        .entries
        .entry(mod_id.to_string())
        .or_default()
        .insert(lang.to_string(), entry);
    let snapshot = mem.store.clone();
    let path = mem.path.clone();
    drop(guard);
    if let Err(e) = write_store(&path, &snapshot) {
        log::warn!(target: "translate", "写入译文缓存失败：{e}");
        return Err(e);
    }
    Ok(path)
}

// ---------------- 配置 ----------------

fn config_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    // v1.x：translate_config.json 也跟随「数据与缓存总目录」，否则总目录里会出现“缺一个文件”
    crate::data_root(app).map(|dir| dir.join(CONFIG_FILE))
}

fn load_config(app: &tauri::AppHandle) -> Config {
    let Ok(path) = config_path(app) else { return Config::default() };
    let Ok(bytes) = fs::read(&path) else { return Config::default() };
    serde_json::from_slice::<Config>(strip_bom(&bytes)).unwrap_or_else(|e| {
        log::warn!(target: "translate", "translate_config.json 解析失败（{e}），已按自动选择接口处理");
        Config::default()
    })
}

/// 接口顺序：设置里显式指定就用指定的（auto / google / mymemory）；
/// 其它值（含已下线的 custom）一律回落到 auto：有代理 → Google 优先，直连 → MyMemory 优先。
/// 兼容旧 `translate_config.json` 的 provider 字段（settings 未写时生效）。
fn plan(provider_setting: &str, config: &Config, resolved: &net::NetResolution) -> Vec<Provider> {
    let chosen = if provider_setting.trim().is_empty() {
        config.provider.trim().to_ascii_lowercase()
    } else {
        provider_setting.trim().to_ascii_lowercase()
    };
    match chosen.as_str() {
        "google" => vec![Provider::Google],
        "mymemory" => vec![Provider::MyMemory],
        // 自定义接口已下线：历史配置里的 custom 与其它未知值一样回落到 auto 链路
        _ => auto_plan(resolved),
    }
}

fn auto_plan(resolved: &net::NetResolution) -> Vec<Provider> {
    if resolved.proxy_url.is_some() {
        vec![Provider::Google, Provider::MyMemory]
    } else {
        vec![Provider::MyMemory, Provider::Google]
    }
}

fn build_agent(proxy: Option<ureq::Proxy>) -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(Duration::from_secs(20))
        .timeout_write(Duration::from_secs(10))
        .user_agent("AoE2ModManager/0.2 (mod translator)");
    if let Some(proxy) = proxy {
        builder = builder.proxy(proxy);
    }
    builder.build()
}

// ---------------- 具体接口 ----------------

fn status_failure(provider: Provider, code: u16, body: &str) -> ApiFailure {
    let kind = match code {
        401 | 403 => "blocked",
        429 => "quota",
        400 | 413 | 414 => "invalid",
        _ => "http",
    };
    ApiFailure::new(
        kind,
        user_err("translate.providerHttpError", json!({
            "provider": provider.label(),
            "code": code,
            "body": snippet(body, 120),
        })),
        Some(code),
    )
}

/// 传输层错误统一归为 kind="network"（DNS / 超时 / 拒绝连接 / TLS 都一样），
/// 前端据此提示「请检查代理或网络」，并在底栏点亮断网标志。
fn transport_failure(provider: Provider, error: ureq::Transport) -> ApiFailure {
    let msg = error.to_string();
    let lower = msg.to_lowercase();
    let code = if lower.contains("dns")
        || lower.contains("lookup")
        || lower.contains("resolve")
        || lower.contains("name or service")
    {
        "translate.dnsFailed"
    } else if lower.contains("timed out") || lower.contains("timeout") {
        "translate.timeout"
    } else if lower.contains("refused") || lower.contains("unreachable") {
        "translate.connectionRefused"
    } else if lower.contains("reset") {
        "translate.connectionReset"
    } else {
        "translate.networkFailed"
    };
    ApiFailure::new(
        "network",
        user_err(code, json!({ "provider": provider.label(), "error": msg })),
        None,
    )
}

/// Google 免费翻译端点（实测 2026-10：`client=gtx` 在代理出口 IP 上返回 429，
/// `client=dict-chrome-ex` 正常；两个域名都试一遍，谁通用谁）
const GOOGLE_ENDPOINTS: [&str; 2] = [
    "https://translate.googleapis.com/translate_a/single",
    "https://clients5.google.com/translate_a/t",
];

/// Google 译文解析。两个端点的嵌套层级不同，按形状自适应：
/// - `single`：`[[["译文","原文",…],…],null,"en"]` → 第 0 项是「片段数组的数组」
/// - `t`：`[["译文","en"]]` → 第 0 项本身就是 `[译文, 源语言]`
fn parse_google_body(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    let top = value.get(0)?.as_array()?;
    let out = match top.first() {
        // 形状 A：每个元素是 [译文, 原文, …]，逐段拼接
        Some(Value::Array(_)) => {
            let mut joined = String::new();
            for item in top {
                if let Some(text) = item.as_array().and_then(|arr| arr.first()).and_then(|v| v.as_str()) {
                    joined.push_str(text);
                }
            }
            joined
        }
        // 形状 B：顶层就是 [译文, 源语言]，只取译文
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    };
    let out = out.trim().to_string();
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Google 免费端点：逐端点尝试，任何一个成功即返回。`target` 为供应商要求的语言串。
fn google(agent: &ureq::Agent, text: &str, target: &str) -> Result<String, ApiFailure> {
    let mut last: Option<ApiFailure> = None;
    for url in GOOGLE_ENDPOINTS {
        // 每个端点都是一次真实外部请求：单独占一个发送名额（≥ MIN_REQUEST_GAP_MS）
        throttle();
        let call = agent
            .get(url)
            .query("client", "dict-chrome-ex")
            .query("sl", "auto")
            .query("tl", target)
            .query("dt", "t")
            .query("q", text)
            .set("Accept", "application/json")
            .call();

        let body = match call {
            Ok(resp) => resp
                .into_string()
                .map_err(|e| ApiFailure::parse(user_err("translate.readGoogleFailed", json!({ "error": e.to_string() }))))?,
            Err(ureq::Error::Status(code, resp)) => {
                let body = resp.into_string().unwrap_or_default();
                let failure = status_failure(Provider::Google, code, &body);
                // 限流（429 / quota）：不在同一家第二个端点上重复打，直接交上层切备用引擎
                if rate_limited(&failure) {
                    return Err(failure);
                }
                log::warn!(target: "translate", "Google {} 返回 HTTP {code}，尝试下一个端点", crate::log_safe::redact_url(url));
                last = Some(failure);
                continue;
            }
            Err(ureq::Error::Transport(t)) => {
                // 传输抖动属于可有限重试：换到同一家的下一个端点再试一次
                last = Some(transport_failure(Provider::Google, t));
                continue;
            }
        };

        match parse_google_body(&body) {
            Some(text) => return Ok(text),
            None => {
                // 响应格式 / 空译文属不可重试错误：不再换端点空打，直接交上层切备用引擎
                return Err(ApiFailure::parse(user_err("translate.googleEmpty", json!({
                    "body": snippet(&body, 120),
                }))));
            }
        }
    }
    Err(last.unwrap_or_else(|| ApiFailure::parse(user_err("translate.googleUnavailable", json!({})))))
}

/// MyMemory 免费接口：返回 `{responseData:{translatedText}, responseStatus, responseDetails}`
/// 源语言固定 en（模组标题/描述以英文为主）；目标语言由 `target` 决定。
fn mymemory(agent: &ureq::Agent, text: &str, target: &str) -> Result<String, ApiFailure> {
    let langpair = format!("en|{target}");
    // 真实外部请求：先占发送名额（≥ MIN_REQUEST_GAP_MS）
    throttle();
    let call = agent
        .get("https://api.mymemory.translated.net/get")
        .query("q", text)
        .query("langpair", &langpair)
        .set("Accept", "application/json")
        .call();

    let body = match call {
        Ok(resp) => resp
            .into_string()
            .map_err(|e| ApiFailure::parse(user_err("translate.readMyMemoryFailed", json!({ "error": e.to_string() }))))?,
        Err(ureq::Error::Status(code, resp)) => {
            let body = resp.into_string().unwrap_or_default();
            return Err(status_failure(Provider::MyMemory, code, &body));
        }
        Err(ureq::Error::Transport(t)) => return Err(transport_failure(Provider::MyMemory, t)),
    };

    let value: Value = serde_json::from_str(&body)
        .map_err(|e| ApiFailure::parse(user_err("translate.myMemoryInvalidJson", json!({ "error": e.to_string() }))))?;
    let translated = value
        .get("responseData")
        .and_then(|d| d.get("translatedText"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    if translated.is_empty() || translated.to_ascii_uppercase().contains("MYMEMORY WARNING") {
        let status = value.get("responseStatus").and_then(|v| v.as_i64());
        let detail = value
            .get("responseDetails")
            .and_then(|v| v.as_str())
            .unwrap_or("aoe2mm:err:translate.noTranslationReturned")
            .to_string();
        let kind = if status == Some(429) || detail.to_ascii_uppercase().contains("QUOTA") {
            "quota"
        } else {
            "parse"
        };
        return Err(ApiFailure::new(
            kind,
            format!("MyMemory：{detail}"),
            status.map(|s| s.clamp(0, 65535) as u16),
        ));
    }

    Ok(unescape_basic(&translated))
}

fn translate_chunk(
    agent: &ureq::Agent,
    provider: Provider,
    text: &str,
    target: &str,
) -> Result<String, ApiFailure> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(String::new());
    }

    let mut attempt = 0u32;
    loop {
        // 限速下沉到「每一次真实 HTTP 请求」：google() 的两个端点各自名额，
        // 避免失败重试的那一次请求绕开间隔。
        let result = match provider {
            Provider::Google => google(agent, text, target),
            Provider::MyMemory => mymemory(agent, text, target),
        };
        match &result {
            Ok(_) => {
                note_request_success();
                return result;
            }
            Err(err) => match classify_retry(err) {
                RetryClass::RateLimited => {
                    // 限流：记录全局退避节奏，但不在当前引擎内重试，立即交上层切备用引擎
                    note_rate_limited();
                    return result;
                }
                RetryClass::Retryable if attempt < TRANSLATE_RETRY_MAX => {
                    attempt += 1;
                    log::warn!(
                        target: "translate",
                        "{} 第 {attempt} 次有限重试（网络/5xx）：{}",
                        provider.name(),
                        err.message
                    );
                    std::thread::sleep(Duration::from_millis(TRANSLATE_RETRY_BACKOFF_MS));
                    continue;
                }
                // 不可重试错误，或有限重试已耗尽：交上层切备用引擎
                _ => return result,
            },
        }
    }
}

/// 按 provider 顺序逐个尝试；网络 / 5xx 在当前 provider 内有限重试，任一块失败即整体换下一个备用 provider
fn translate_text(
    agent: &ureq::Agent,
    text: &str,
    providers: &[Provider],
    target: &str,
) -> Result<(String, Provider), ApiFailure> {
    let mut last: Option<ApiFailure> = None;
    for provider in providers {
        let chunks = chunk_text(text, provider.chunk_chars());
        if chunks.is_empty() {
            return Ok((String::new(), *provider));
        }
        let mut parts: Vec<String> = Vec::with_capacity(chunks.len());
        let mut ok = true;
        for chunk in &chunks {
            match translate_chunk(agent, *provider, chunk, target) {
                Ok(part) => parts.push(part),
                Err(err) => {
                    log::warn!(
                        target: "translate",
                        "{} 分块翻译失败（{}）：{}",
                        provider.name(),
                        chunk.chars().count(),
                        err.message
                    );
                    last = Some(err);
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            let joined = parts.join("\n");
            if !joined.trim().is_empty() {
                log::info!(target: "translate", "{} 翻译完成：{} 块", provider.name(), chunks.len());
                return Ok((joined, *provider));
            }
            last = Some(ApiFailure::parse(user_err("translate.providerEmpty", json!({ "provider": provider.label() }))));
        }
    }
    Err(last.unwrap_or_else(|| ApiFailure::new("network", user_err("translate.noProvider", json!({})), None)))
}

// ---------------- 主流程 ----------------

fn run_translation(
    app: &tauri::AppHandle,
    mod_id: i64,
    title: &str,
    description: &str,
    hash: &str,
    truncated: bool,
    lang: &str,
) -> Result<Translation, ApiFailure> {
    // 信号量在阻塞线程里获取：不会把异步运行时的工作线程堵住
    let _slot = Slot::acquire();

    let settings = settings::load_for_app(app);
    let resolved = net::resolve(&net::NetConfig::from_settings(&settings))
        .map_err(|e| ApiFailure::new("network", user_err("net.configInvalid", json!({ "error": e.to_string() })), None))?;
    let proxy = net::ureq_proxy(&resolved).map_err(|e| ApiFailure::new("network", e, None))?;
    let config = load_config(app);
    let providers = plan(&settings.translate_provider, &config, &resolved);
    let agent = build_agent(proxy);
    let target = provider_target(lang);

    // R256：代理只记 scheme://host:port，凭据不进日志。
    let safe_proxy = resolved
        .proxy_url
        .as_deref()
        .map(crate::log_safe::redact_proxy)
        .unwrap_or_else(|| "None".to_string());
    log::info!(
        target: "translate",
        "开始翻译 modId={mod_id} → {lang}：接口顺序={:?}，代理={}",
        providers.iter().map(|p| p.name()).collect::<Vec<_>>(),
        safe_proxy
    );

    let (translated_title, title_provider) = if title.is_empty() {
        (String::new(), providers[0])
    } else {
        translate_text(&agent, title, &providers, &target)?
    };

    let (translated_desc, desc_provider) = if description.is_empty() {
        (String::new(), title_provider)
    } else {
        translate_text(&agent, description, &providers, &target)?
    };

    let provider = if description.is_empty() { title_provider } else { desc_provider };
    let char_count = (title.chars().count() + description.chars().count()) as u64;
    let saved_at_ms = now_ms();

    let entry = Entry {
        original_hash: hash.to_string(),
        title_hash: title_hash(title),
        title: translated_title.clone(),
        desc: translated_desc.clone(),
        provider: provider.name().to_string(),
        char_count,
        saved_at_ms,
    };

    match put(app, mod_id, lang, entry) {
        Ok(path) => log::info!(
            target: "translate",
            "译文已写入缓存：{}（modId={mod_id} lang={lang}）",
            path.display()
        ),
        Err(e) => log::warn!(target: "translate", "译文缓存写入失败（不影响本次结果）：{e}"),
    }

    Ok(Translation {
        mod_id,
        lang: lang.to_string(),
        original_hash: hash.to_string(),
        title: translated_title,
        desc: translated_desc,
        provider: provider.name().to_string(),
        char_count,
        saved_at_ms,
        cached: false,
        truncated,
    })
}

/// 一键翻译：缓存命中即零请求返回；否则走免费接口翻译并写回缓存。
/// 默认**不会**被自动调用 —— 只有用户点按钮才会进来。
#[tauri::command]
pub async fn translate_mod_text(
    app: tauri::AppHandle,
    mod_id: i64,
    title: String,
    description: String,
    target_lang: Option<String>,
) -> Result<Translation, ApiFailure> {
    if mod_id <= 0 {
        return Err(ApiFailure::new("invalid", user_err("translate.invalidModId", json!({})), None));
    }
    let lang = resolve_lang(&app, target_lang.as_deref());
    let title = title.trim().to_string();
    let description = description.trim().to_string();
    if title.is_empty() {
        return Err(ApiFailure::new("invalid", user_err("translate.noTitle", json!({})), None));
    }
    // 标题与描述**独立判断**：描述为空/过短只表示「这次不翻描述」，
    // 绝不能拦住标题翻译（否则描述只有 "🙂" 的模组连标题都翻不出来）。
    // 描述翻译的最小长度规则（MIN_DESC_CHARS）保持不变，只是它不再是一票否决。
    let desc_chars = description.chars().count();
    if desc_chars < MIN_DESC_CHARS && !description.is_empty() {
        log::warn!(
            target: "translate",
            "跳过描述翻译 modId={mod_id}：描述只有 {desc_chars} 个字符（描述翻译至少 {MIN_DESC_CHARS}）→ 只翻标题"
        );
    }
    // 过短描述不参与翻译、也不进 hash：等详情真正带出长描述后会因 hash 变化重新翻译
    let description = if desc_chars >= MIN_DESC_CHARS {
        description
    } else {
        String::new()
    };

    let (description, truncated) = truncate_chars(&description, MAX_TOTAL_CHARS);
    let hash = hash_of(&title, &description);

    // ① 本地缓存命中且原文未变 → 直接返回，一个 HTTP 都不发（只看当前语言的槽位）
    if let Some(entry) = lookup(&app, mod_id, &lang) {
        if entry.original_hash == hash {
            log::info!(target: "translate", "译文缓存命中：modId={mod_id} lang={lang}（hash={hash}）");
            return Ok(entry.into_translation(mod_id, &lang, true, truncated));
        }
        log::info!(
            target: "translate",
            "原文已变化，重新翻译：modId={mod_id} lang={lang}（缓存 {} → 现在 {}）",
            entry.original_hash,
            hash
        );
    }

    // ② 单飞：同一模组同时只跑一个任务
    let _inflight = Inflight::acquire(mod_id)?;

    let handle = app.clone();
    let task_title = title.clone();
    let task_desc = description.clone();
    let task_hash = hash.clone();
    let task_lang = lang.clone();
    let joined = tauri::async_runtime::spawn_blocking(move || {
        run_translation(
            &handle,
            mod_id,
            &task_title,
            &task_desc,
            &task_hash,
            truncated,
            &task_lang,
        )
    })
    .await
    .map_err(|e| ApiFailure::new("internal", user_err("translate.taskFailed", json!({ "error": e.to_string() })), None))?;

    joined
}

/// 缓存条目是否可用于本次探测。
///
/// - 有完整描述（≥ [`MIN_DESC_CHARS`]）→ 严格比 `originalHash`；
/// - 只有标题（列表卡片）→ 比 `titleHash`；
/// - 旧条目（本字段引入前写入的，`title_hash` 为空）→ 按 modId 认下。
///   升级不能把用户已有的中文标题一次抹掉；下次重译会自动种上 titleHash。
fn entry_matches(entry: &Entry, title: &str, description: &str) -> bool {
    if description.trim().chars().count() >= MIN_DESC_CHARS {
        return entry.original_hash == hash_of(title, description);
    }
    if entry.title_hash.trim().is_empty() {
        return true;
    }
    entry.title_hash == title_hash(title)
}

/// 单个只读探测（本地模组详情页用）
/// 只读探测（**绝不发任何网络请求**），只看 `lang` 语言的槽位。
///
/// 匹配规则见 [`entry_matches`]：有描述就严格、只有标题就按 titleHash，
/// 保证重启后译文标题不会退回原文。
fn probe_cached(
    app: &tauri::AppHandle,
    mod_id: i64,
    title: &str,
    description: &str,
    lang: &str,
) -> Option<Translation> {
    if mod_id <= 0 {
        return None;
    }
    let title = title.trim();
    let (description, truncated) = truncate_chars(description.trim(), MAX_TOTAL_CHARS);
    if title.is_empty() && description.is_empty() {
        return None;
    }
    let entry = lookup(app, mod_id, lang)?;
    if !entry_matches(&entry, title, &description) {
        return None;
    }
    Some(entry.into_translation(mod_id, lang, true, truncated))
}

/// 单个只读探测（本地模组详情页用）
#[tauri::command]
pub async fn translation_cached(
    app: tauri::AppHandle,
    mod_id: i64,
    title: String,
    description: String,
    target_lang: Option<String>,
) -> Option<Translation> {
    let lang = resolve_lang(&app, target_lang.as_deref());
    tauri::async_runtime::spawn_blocking(move || {
        probe_cached(&app, mod_id, &title, &description, &lang)
    })
    .await
    .ok()
    .flatten()
}

/// 批量只读探测：列表渲染前一次性把已缓存的译文接回来（仍不联网、不写盘）。
///
/// 历史 bug：前端启动时从不查缓存，重启后整个列表又变回原文。
#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ProbeItem {
    pub mod_id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// 不传则回到设置/界面语言
    #[serde(default)]
    pub target_lang: Option<String>,
}

#[tauri::command]
pub async fn translations_cached(app: tauri::AppHandle, items: Vec<ProbeItem>) -> Vec<Translation> {
    let items: Vec<ProbeItem> = items
        .into_iter()
        .filter(|item| item.mod_id > 0)
        .take(MAX_BATCH_PROBES)
        .collect();
    if items.is_empty() {
        return Vec::new();
    }
    tauri::async_runtime::spawn_blocking(move || {
        // 语言只解析一次（避免每条都读一遍 settings.json）
        let lang = resolve_lang(&app, items.first().and_then(|item| item.target_lang.as_deref()));
        items
            .iter()
            .filter_map(|item| probe_cached(&app, item.mod_id, &item.title, &item.description, &lang))
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default()
}

// ---------------- 设置与缓存管理（设置页「翻译」页签） ----------------

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TranslateSettingsView {
    /// 用户存下的值；空串 = 跟随界面语言
    pub target_language: String,
    /// 实际生效的语言（小写）
    pub resolved_language: String,
    /// auto | google | mymemory
    pub provider: String,
    /// 已下线（自定义接口）：字段保留只为兼容前端类型，值恒为空
    pub custom_url: Option<String>,
    /// 已下线（自定义接口）：字段保留只为兼容前端类型，值恒为 false
    pub custom_key_set: bool,
    pub supported_languages: Vec<String>,
}

fn translate_view(app: &tauri::AppHandle) -> TranslateSettingsView {
    let settings = settings::load_for_app(app);
    let resolved = if normalize_lang(&settings.target_language).is_empty() {
        lang_from_locale(&settings.locale)
    } else {
        normalize_lang(&settings.target_language)
    };
    TranslateSettingsView {
        target_language: normalize_lang(&settings.target_language),
        resolved_language: resolved,
        provider: if settings.translate_provider.trim().is_empty() {
            "auto".to_string()
        } else {
            settings.translate_provider.trim().to_ascii_lowercase()
        },
        // 自定义接口已下线：不再回传任何残留的 URL / Key 状态
        custom_url: None,
        custom_key_set: false,
        supported_languages: SUPPORTED_LANGS.iter().map(|lang| lang.to_string()).collect(),
    }
}

#[tauri::command]
pub fn get_translate_settings(app: tauri::AppHandle) -> TranslateSettingsView {
    translate_view(&app)
}

/// 保存翻译设置。`target_language` 传空串 = 跟随界面语言。
#[tauri::command]
pub fn set_translate_settings(
    app: tauri::AppHandle,
    target_language: Option<String>,
    provider: Option<String>,
    custom_url: Option<String>,
    custom_key: Option<String>,
) -> Result<TranslateSettingsView, String> {
    let mut settings = settings::load_for_app(&app);

    if let Some(lang) = target_language {
        let trimmed = lang.trim().to_string();
        if trimmed.is_empty() {
            settings.target_language = String::new(); // 跟随界面语言
        } else {
            let normalized = normalize_lang(&trimmed);
            if normalized.is_empty() {
                return Err(user_err("translate.unsupportedLang", json!({ "lang": trimmed })));
            }
            if !SUPPORTED_LANGS.contains(&normalized.as_str()) {
                log::warn!(
                    target: "translate",
                    "目标语言 {normalized} 不在预设列表内，仍按客户端支持处理"
                );
            }
            settings.target_language = normalized;
        }
    }

    if let Some(provider) = provider {
        let normalized = provider.trim().to_ascii_lowercase();
        let allowed = ["auto", "google", "mymemory"];
        if !allowed.contains(&normalized.as_str()) {
            return Err(user_err("translate.unsupportedProvider", json!({ "provider": provider })));
        }
        settings.translate_provider = normalized;
    }

    // 自定义接口已下线：入参保留（命令签名不变）但一律忽略，
    // 并把 settings.json 里遗留的 URL / Key 直接抹掉，防止旧数据继续起作用。
    let _ = (custom_url, custom_key);
    if settings.translate_custom_url.is_some() || settings.translate_custom_key.is_some() {
        log::info!(target: "translate", "已清理设置里遗留的自定义翻译接口配置");
        settings.translate_custom_url = None;
        settings.translate_custom_key = None;
    }

    settings::save_for_app(&app, &settings)?;
    log::info!(
        target: "translate",
        "翻译设置已保存：语言={} 引擎={}",
        if settings.target_language.is_empty() { "跟随界面" } else { &settings.target_language },
        settings.translate_provider
    );
    Ok(translate_view(&app))
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LangCount {
    pub lang: String,
    pub count: usize,
}

/// 翻译缓存总览：设置页显示条目数与语言分布
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TranslationCacheStat {
    pub path: String,
    /// 条目总数（模组 × 语言）
    pub entries: usize,
    /// 涉及多少个模组
    pub mods: usize,
    pub bytes: u64,
    pub by_language: Vec<LangCount>,
    pub oldest_ms: Option<u64>,
    pub newest_ms: Option<u64>,
}

#[tauri::command]
pub async fn translation_cache_stat(app: tauri::AppHandle) -> TranslationCacheStat {
    let path = path_for(&app).ok();
    let display = path.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
    let bytes = path
        .as_ref()
        .and_then(|p| fs::metadata(p).ok())
        .map(|meta| meta.len())
        .unwrap_or(0);

    let (mods, entries, by_language, oldest, newest) = match ensure_loaded(&app) {
        Ok(guard) => match guard.as_ref() {
            Some(mem) => {
                let mut counts: BTreeMap<String, usize> = BTreeMap::new();
                let mut total = 0usize;
                for langs in mem.store.entries.values() {
                    for (lang, entry) in langs {
                        *counts.entry(lang.clone()).or_insert(0) += 1;
                        total += 1;
                        let _ = entry;
                    }
                }
                let oldest = mem
                    .store
                    .entries
                    .values()
                    .flat_map(|langs| langs.values())
                    .map(|entry| entry.saved_at_ms)
                    .min();
                let newest = mem
                    .store
                    .entries
                    .values()
                    .flat_map(|langs| langs.values())
                    .map(|entry| entry.saved_at_ms)
                    .max();
                let by_language = counts
                    .into_iter()
                    .map(|(lang, count)| LangCount { lang, count })
                    .collect();
                (mem.store.entries.len(), total, by_language, oldest, newest)
            }
            None => (0, 0, Vec::new(), None, None),
        },
        Err(_) => (0, 0, Vec::new(), None, None),
    };

    TranslationCacheStat {
        path: display,
        entries,
        mods,
        bytes,
        by_language,
        oldest_ms: oldest,
        newest_ms: newest,
    }
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TranslationClearReport {
    pub removed: bool,
    pub path: String,
    pub entries_removed: usize,
}

#[tauri::command]
pub async fn translation_cache_clear(app: tauri::AppHandle) -> Result<TranslationClearReport, String> {
    let path = path_for(&app)?;
    let display = path.display().to_string();
    let entries_removed = {
        let mut guard = lock_mem();
        let removed = guard
            .as_ref()
            .map(|mem| mem.store.entries.values().map(|langs| langs.len()).sum::<usize>())
            .unwrap_or(0);
        *guard = Some(Memory {
            path: path.clone(),
            store: Store::default(),
        });
        removed
    };
    let removed = if path.is_file() {
        let _io = IO_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        fs::remove_file(&path).map_err(|e| format!("删除翻译缓存失败：{e}"))?;
        true
    } else {
        false
    };
    log::info!(target: "translate", "翻译缓存已清理：{display}（{entries_removed} 条）");
    Ok(TranslationClearReport { removed, path: display, entries_removed })
}

// ---------------- v1.0：批量标题翻译（online_titles_zh.json） ----------------
//
// 为什么**单独一个文件**，而不是塞进 translation_cache.json：
// [`Entry::is_dirty`] 要求 `desc` 非空（描述为空 = 详情还没加载完就点了翻译，历史 bug）。
// 「只翻标题」的条目一旦写进译文缓存，下次加载会被当成脏数据剔除，白翻。
//
// 限速与队列**完全复用**上面的 [`Slot`] + [`throttle()`]（严格 FIFO 起步、在飞 ≤ 3、
// 任意两次外部请求间隔 ≥ 250ms 且随 429 自适应变慢），所以批量任务与详情页手动翻译
// 共享同一套限速，绝不会因为并发而把频率翻倍。
// 每次请求前单独取 Slot（**不是整个任务占着**）：用户中途点开详情手动翻译，不会被
// 几小时的批量任务堵死。
//
// 只存标题 + titleHash：作者改了标题 → 哈希变化 → 该条自动失效待重翻，
// 绝不把旧译文贴到新标题上。

pub const TITLE_FILE_NAME: &str = "online_titles_zh.json";
/// 1 = `{version, targetLang, entries: {modId: {titleHash, title, provider, savedAtMs}}}`
const TITLE_VERSION: u32 = 1;
/// 单次运行上限（2000 条，3 并发 + 250ms 间隔 ≈ 4 条/秒 ≈ 8 分钟），到顶就停，下次启动接着来
const TITLE_MAX_PER_RUN: usize = 2_000;
/// 每翻多少条落一次盘（整文件重写很贵，30 万条也不可能每页都写）
const TITLE_FLUSH_EVERY: usize = 20;
/// 连续失败几次就结束本轮（网络断了别原地空转）
const TITLE_MAX_FAILURES: u32 = 3;
/// 连续「限流类」失败几次才收手：429 已由自适应退避处理，不该第一次就终止整批
const TITLE_MAX_QUOTA_FAILURES: u32 = 12;
/// 并发 worker 数（与 [`MAX_INFLIGHT_REQUESTS`] 一致）
const TITLE_WORKERS: usize = 3;
/// worker 把结果送回主线程（写盘、进度、flush 全在主线程做，存储结构不变）
type TitleJobResult = (i64, String, Result<(String, Provider), ApiFailure>);

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TitleEntry {
    /// 只由标题算出的哈希（与译文缓存同一套 `title_hash`）
    #[serde(default)]
    pub title_hash: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub saved_at_ms: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TitleStore {
    #[serde(default = "title_default_version")]
    pub version: u32,
    /// 这批译文属于哪个语言（换语言 = 全部作废重翻）
    #[serde(default)]
    pub target_lang: String,
    #[serde(default)]
    pub entries: BTreeMap<String, TitleEntry>,
}

fn title_default_version() -> u32 {
    TITLE_VERSION
}

impl Default for TitleStore {
    fn default() -> Self {
        Self { version: TITLE_VERSION, target_lang: String::new(), entries: BTreeMap::new() }
    }
}

/// 批量标题翻译的状态（设置页展示用）
#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct TitleJobStatus {
    pub running: bool,
    pub lang: String,
    /// 索引里可翻译（英文标题）的候选条数
    pub total: usize,
    /// 已有可用译文（titleHash 与当前标题一致）的条数
    pub done: usize,
    /// 本轮失败次数
    pub failed: usize,
    pub remaining: usize,
    /// 一行可读状态
    pub message: String,
    pub started_at_ms: u64,
    pub finished_at_ms: u64,
    pub path: String,
    /// 索引是否可用（false = 还没建立，没东西可翻）
    pub index_ready: bool,
}

struct TitleMemory {
    path: PathBuf,
    store: TitleStore,
    dirty: bool,
}

static TITLE_MEM: Mutex<Option<TitleMemory>> = Mutex::new(None);

struct TitleJob {
    running: bool,
    stop: bool,
    lang: String,
    total: usize,
    done: usize,
    failed: usize,
    message: String,
    started_at_ms: u64,
    finished_at_ms: u64,
}

static TITLE_JOB: Mutex<TitleJob> = Mutex::new(TitleJob {
    running: false,
    stop: false,
    lang: String::new(),
    total: 0,
    done: 0,
    failed: 0,
    message: String::new(),
    started_at_ms: 0,
    finished_at_ms: 0,
});

fn lock_title_job() -> std::sync::MutexGuard<'static, TitleJob> {
    TITLE_JOB.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn title_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    // 与译文缓存同一类（translation）：用户换目录时两份一起走，不会一个在新盘一个在旧盘
    Ok(crate::get_cache_dir(app, "translation")?.join(TITLE_FILE_NAME))
}

fn read_title_store(path: &Path) -> TitleStore {
    let Ok(bytes) = fs::read(path) else { return TitleStore::default() };
    let mut store = match serde_json::from_slice::<TitleStore>(strip_bom(&bytes)) {
        Ok(store) => store,
        Err(e) => {
            log::warn!(target: "translate", "online_titles_zh.json 解析失败（{e}），已重建空表");
            return TitleStore::default();
        }
    };
    if store.version != TITLE_VERSION {
        log::info!(
            target: "translate",
            "标题译文表版本不匹配（文件={} 期望={}），已丢弃重建",
            store.version,
            TITLE_VERSION
        );
        return TitleStore::default();
    }
    // 脏条目剔除：ModId 解析不出 / 标题为空 / 哈希不是 16 位 hex
    store.entries.retain(|key, entry| {
        key.parse::<i64>().is_ok()
            && !entry.title.trim().is_empty()
            && entry.title_hash.trim().len() == 16
    });
    store
}

fn write_title_store(path: &Path, store: &TitleStore) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("无法创建配置目录 {}：{e}", parent.display()))?;
    }
    let text = serde_json::to_vec(store).map_err(|e| format!("标题译文序列化失败：{e}"))?;
    let _io = IO_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let tmp = unique_tmp(path);
    fs::write(&tmp, &text).map_err(|e| format!("写入临时标题译文表失败（{}）：{e}", tmp.display()))?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(first) => match fs::copy(&tmp, path) {
            Ok(_) => {
                let _ = fs::remove_file(&tmp);
                log::warn!(target: "translate", "标题译文表 rename 失败（{first}），已用 copy 兜底");
                Ok(())
            }
            Err(second) => {
                let _ = fs::remove_file(&tmp);
                Err(user_err("translate.titleWriteFailed", json!({ "rename": first.to_string(), "copy": second.to_string() })))
            }
        },
    }
}

fn ensure_title_loaded(
    app: &tauri::AppHandle,
) -> Result<std::sync::MutexGuard<'static, Option<TitleMemory>>, String> {
    let path = title_path(app)?;
    let mut guard = TITLE_MEM.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let need_reload = match guard.as_ref() {
        Some(mem) => mem.path != path,
        None => true,
    };
    if need_reload {
        let store = read_title_store(&path);
        log::info!(
            target: "translate",
            "标题译文表已载入内存：{} 条（{}）",
            store.entries.len(),
            path.display()
        );
        *guard = Some(TitleMemory { path, store, dirty: false });
    }
    Ok(guard)
}

fn flush_titles(app: &tauri::AppHandle) {
    // R242：落盘前先过门禁，迁移期间等结束再用新目录里的路径写
    let _gate = crate::data_dir::write_guard();
    let Ok(mut guard) = ensure_title_loaded(app) else { return };
    let Some(mem) = guard.as_mut() else { return };
    if !mem.dirty {
        return;
    }
    mem.dirty = false;
    let snapshot = mem.store.clone();
    let path = mem.path.clone();
    drop(guard);
    if let Err(e) = write_title_store(&path, &snapshot) {
        log::warn!(target: "translate", "写入标题译文表失败：{e}");
    }
}

fn put_title(app: &tauri::AppHandle, mod_id: i64, entry: TitleEntry) -> Result<(), String> {
    let mut guard = ensure_title_loaded(app)?;
    let mem = guard.as_mut().ok_or_else(|| user_err("translate.titleNotReady", json!({})))?;
    mem.store.entries.insert(mod_id.to_string(), entry);
    mem.dirty = true;
    Ok(())
}

/// 换语言 → 旧译文全部作废（译文是语言相关的，留着只会把中文当日语用）
fn reset_title_lang(app: &tauri::AppHandle, lang: &str) -> Result<(), String> {
    let mut guard = ensure_title_loaded(app)?;
    let mem = guard.as_mut().ok_or_else(|| user_err("translate.titleNotReady", json!({})))?;
    if mem.store.target_lang == lang {
        return Ok(());
    }
    let had = mem.store.entries.len();
    mem.store.entries.clear();
    mem.store.target_lang = lang.to_string();
    mem.dirty = true;
    if had > 0 {
        log::info!(target: "translate", "标题译文语言切换为 {lang}，作废旧译文 {had} 条");
    }
    Ok(())
}

/// 索引里「英文标题」的候选（热门优先）：中文标题不必再翻
fn title_candidates(app: &tauri::AppHandle) -> Vec<(i64, String)> {
    crate::online_index::title_candidates(app)
        .into_iter()
        .filter(|(_, title)| {
            let trimmed = title.trim();
            !trimmed.is_empty() && !crate::online_index::has_cjk(trimmed)
        })
        .collect()
}

/// 已有译文的 `modId → titleHash` 快照。
///
/// 进度查询每 2 秒一次，若逐条查表就是 3 万次加锁 + 3 万次重算哈希；
/// 这里一次加锁取回整表，调用方再在内存里比对。
fn existing_title_hashes(app: &tauri::AppHandle) -> std::collections::HashMap<i64, String> {
    let mut out: std::collections::HashMap<i64, String> = std::collections::HashMap::new();
    let Ok(guard) = ensure_title_loaded(app) else { return out };
    let Some(mem) = guard.as_ref() else { return out };
    for (key, entry) in mem.store.entries.iter() {
        if entry.title.trim().is_empty() {
            continue;
        }
        let Ok(mod_id) = key.parse::<i64>() else { continue };
        out.insert(mod_id, entry.title_hash.clone());
    }
    out
}

fn title_update_progress(done: usize, failed: usize, total: usize, message: &str) {
    let mut job = lock_title_job();
    job.done = done;
    job.failed = failed;
    job.total = total;
    job.message = message.to_string();
}

fn title_stop_requested() -> bool {
    lock_title_job().stop
}

/// 启动批量标题翻译（后台线程，3 并发 + 250ms 间隔 ≈ 4 条/秒，可随时停止，断点续跑）
pub fn start_title_job(
    app: tauri::AppHandle,
    requested_lang: Option<String>,
) -> Result<TitleJobStatus, ApiFailure> {
    let lang = resolve_lang(&app, requested_lang.as_deref());
    {
        let mut job = lock_title_job();
        if job.running {
            return Err(ApiFailure::new("busy", user_err("translate.titleBusy", json!({})), None));
        }
        job.running = true;
        job.stop = false;
        job.lang = lang.clone();
        job.total = 0;
        job.done = 0;
        job.failed = 0;
        job.message = user_err("translate.jobPreparing", json!({}));
        job.started_at_ms = now_ms();
        job.finished_at_ms = 0;
    }
    let handle = app.clone();
    let worker_lang = lang.clone();
    std::thread::spawn(move || run_title_job(handle, worker_lang));
    Ok(title_job_status(&app))
}

pub fn stop_title_job(app: &tauri::AppHandle) -> TitleJobStatus {
    {
        let mut job = lock_title_job();
        if job.running {
            job.stop = true;
            job.message = user_err("translate.jobStopping", json!({}));
        }
    }
    title_job_status(app)
}

pub fn title_job_status(app: &tauri::AppHandle) -> TitleJobStatus {
    let (running, job_lang, failed, message, started_at_ms, finished_at_ms) = {
        let job = lock_title_job();
        (
            job.running,
            job.lang.clone(),
            job.failed,
            job.message.clone(),
            job.started_at_ms,
            job.finished_at_ms,
        )
    };
    let lang = if job_lang.trim().is_empty() {
        resolve_lang(app, None)
    } else {
        job_lang
    };
    let index_status = crate::online_index::status_for_app(app);
    let index_ready = index_status.indexed > 0;
    let candidates = if index_ready { title_candidates(app) } else { Vec::new() };
    let total = candidates.len();
    // 一次加锁取回整表，避免 3 万次逐条加锁（每 2 秒轮询一次）
    let existing = existing_title_hashes(app);
    let done = candidates
        .iter()
        .filter(|(mod_id, title)| {
            existing.get(mod_id).is_some_and(|hash| *hash == title_hash(title))
        })
        .count();
    TitleJobStatus {
        running,
        lang,
        total,
        done,
        failed,
        remaining: total.saturating_sub(done),
        message: if message.trim().is_empty() {
            if index_ready {
                user_err("translate.jobIdle", json!({}))
            } else {
                user_err("translate.jobNoIndex", json!({}))
            }
        } else {
            message
        },
        started_at_ms,
        finished_at_ms,
        path: title_path(app).map(|p| p.display().to_string()).unwrap_or_default(),
        index_ready,
    }
}

fn run_title_job(app: tauri::AppHandle, lang: String) {
    let outcome = run_title_job_inner(&app, &lang);
    let mut job = lock_title_job();
    job.running = false;
    job.stop = false;
    job.finished_at_ms = now_ms();
    match outcome {
        Ok(message) => {
            log::info!(target: "translate", "批量标题翻译结束（{lang}）：{message}");
            job.message = message;
        }
        Err(err) => {
            log::warn!(target: "translate", "批量标题翻译中断（{lang}）：{}", err.message);
            job.message = format!("已中断：{}", err.message);
        }
    }
}

fn run_title_job_inner(app: &tauri::AppHandle, lang: &str) -> Result<String, ApiFailure> {
    reset_title_lang(app, lang).map_err(|e| ApiFailure::new("internal", e, None))?;

    let existing = existing_title_hashes(app);
    let pending: Vec<(i64, String)> = title_candidates(app)
        .into_iter()
        .filter(|(mod_id, title)| {
            existing.get(mod_id).map_or(true, |hash| *hash != title_hash(title))
        })
        .collect();
    let total = pending.len();
    if total == 0 {
        title_update_progress(0, 0, 0, &user_err("translate.allDone", json!({})));
        return Ok(user_err("translate.allDone", json!({})));
    }

    let settings = settings::load_for_app(app);
    let resolved = net::resolve(&net::NetConfig::from_settings(&settings))
        .map_err(|e| ApiFailure::new("network", user_err("net.configInvalid", json!({ "error": e.to_string() })), None))?;
    let proxy = net::ureq_proxy(&resolved).map_err(|e| ApiFailure::new("network", e, None))?;
    let config = load_config(app);
    let providers = plan(&settings.translate_provider, &config, &resolved);
    let agent = build_agent(proxy);
    let target = provider_target(lang);
    let safe_proxy = resolved
        .proxy_url
        .as_deref()
        .map(crate::log_safe::redact_proxy)
        .unwrap_or_else(|| "None".to_string());
    log::info!(
        target: "translate",
        "批量标题翻译开始：{total} 条待翻 → {lang}，接口顺序={:?}，代理={}",
        providers.iter().map(|p| p.name()).collect::<Vec<_>>(),
        safe_proxy
    );

    let mut translated = 0usize;
    let mut failed = 0usize;
    let mut consecutive = 0u32;
    title_update_progress(0, 0, total, "正在翻译标题");

    // 3 个 worker 并发取任务：起跑顺序仍严格 FIFO、在飞数 ≤ 3、发送间隔 ≥ 800ms（429 退避），
    // 实际吞吐约 1.2 条/秒（3 并发只用来避开单条请求卡死拖住整批）。
    // worker 只负责「发请求 + 取译文」，写盘 / 落盘节流 / 进度全部留在主线程，
    // 所以缓存文件的结构和写入时机跟以前完全一样。
    let workers = TITLE_WORKERS.min(total).max(1);
    let cursor = AtomicUsize::new(0);
    let abort = AtomicBool::new(false);
    let (tx, rx) = std::sync::mpsc::channel::<TitleJobResult>();
    let mut outcome: Option<Result<String, ApiFailure>> = None;

    std::thread::scope(|scope| {
        for _ in 0..workers {
            let tx = tx.clone();
            let cursor = &cursor;
            let abort = &abort;
            let pending = &pending;
            let agent = &agent;
            let providers: &[Provider] = &providers;
            let target = target.as_str();
            scope.spawn(move || loop {
                if abort.load(Ordering::Relaxed) || title_stop_requested() {
                    break;
                }
                let index = cursor.fetch_add(1, Ordering::Relaxed);
                let Some((mod_id, title)) = pending.get(index) else { break };
                // 每条请求单独取 Slot（不是整个任务占着）：中途点开详情手动翻译不会被整批堵死
                let result = {
                    let _slot = Slot::acquire();
                    if abort.load(Ordering::Relaxed) || title_stop_requested() {
                        break;
                    }
                    translate_text(agent, title, providers, target)
                };
                if tx.send((*mod_id, title.clone(), result)).is_err() {
                    break;
                }
            });
        }
        drop(tx);

        // 主线程逐条消费结果：先把已经拿到的译文落盘，再判断要不要停
        for (mod_id, title, result) in rx {
            match result {
                Ok((text, provider)) => {
                    let text = text.trim().to_string();
                    if text.is_empty() {
                        failed += 1;
                        consecutive += 1;
                    } else {
                        let entry = TitleEntry {
                            title_hash: title_hash(&title),
                            title: text,
                            provider: provider.name().to_string(),
                            saved_at_ms: now_ms(),
                        };
                        if let Err(e) = put_title(app, mod_id, entry) {
                            log::warn!(target: "translate", "标题译文写入失败（modId={mod_id}）：{e}");
                        }
                        translated += 1;
                        consecutive = 0;
                    }
                }
                Err(err) => {
                    failed += 1;
                    consecutive += 1;
                    // 限流不再第一枪就收手：间隔已被 note_rate_limited 抬高，
                    // 连续失败到上限（限流 12 次 / 其它 3 次）才终止本轮
                    let quota = rate_limited(&err);
                    let limit =
                        if quota { TITLE_MAX_QUOTA_FAILURES } else { TITLE_MAX_FAILURES };
                    if outcome.is_none() && consecutive >= limit {
                        abort.store(true, Ordering::Relaxed);
                        outcome = Some(Err(err));
                    }
                }
            }
            if translated > 0 && translated % TITLE_FLUSH_EVERY == 0 {
                flush_titles(app);
            }
            title_update_progress(translated, failed, total, &user_err("translate.jobTranslating", json!({})));
            if outcome.is_none() {
                if title_stop_requested() {
                    abort.store(true, Ordering::Relaxed);
                    outcome = Some(Ok(user_err("translate.jobStopped", json!({ "translated": translated }))));
                } else if translated >= TITLE_MAX_PER_RUN {
                    abort.store(true, Ordering::Relaxed);
                    outcome = Some(Ok(user_err("translate.jobReachedLimit", json!({ "limit": TITLE_MAX_PER_RUN }))));
                }
            }
        }
    });

    flush_titles(app);
    outcome.unwrap_or_else(|| Ok(user_err("translate.jobFinished", json!({ "translated": translated, "failed": failed }))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_stable_and_sensitive_to_both_fields() {
        let base = hash_of("Japanese Villager", "Replaces the sound.");
        assert_eq!(base, hash_of("  Japanese Villager  ", "Replaces the sound."));
        assert_eq!(base.chars().count(), 16);
        assert_ne!(base, hash_of("Japanese Villager 2", "Replaces the sound."));
        assert_ne!(base, hash_of("Japanese Villager", "Replaces the sound!"));
    }

    /// 在线（plainText）与本地（clean_description）拿到的文本空白/实体不同，
    /// 必须算出同一个 hash，否则同一个 modId 会在两个页面互相覆盖缓存。
    #[test]
    fn hash_ignores_whitespace_and_entity_differences() {
        let from_online = "Replaces the villager&#39;s sound.\n\n\nWorks in 1v1.";
        let from_local = "Replaces the villager's sound.\n\nWorks in 1v1.";
        assert_eq!(
            hash_of("Villager pack", from_online),
            hash_of("Villager pack", from_local),
            "空白与 &#39; 的差异不得让缓存失效"
        );
        // 实质内容变化仍然要能识别
        assert_ne!(
            hash_of("Villager pack", "Replaces the sound."),
            hash_of("Villager pack", "Replaces the music.")
        );
    }

    #[test]
    fn fnv1a64_matches_known_vector() {
        // FNV-1a 64 of empty string = offset basis
        assert_eq!(fnv1a64(""), 0xCBF2_9CE4_8422_2325);
        // "a" = 0xaf63dc4c8601ec8c
        assert_eq!(fnv1a64("a"), 0xAF63_DC4C_8601_EC8C);
    }

    #[test]
    fn chunk_text_respects_limit_and_keeps_order() {
        let text = "line one\nline two\nline three";
        let chunks = chunk_text(text, 12);
        assert!(chunks.len() > 1);
        for chunk in &chunks {
            assert!(chunk.chars().count() <= 12, "{chunk:?} 超过上限");
        }
        let joined = chunks.join("\n");
        assert!(joined.contains("line one") && joined.contains("line three"));
    }

    #[test]
    fn chunk_text_hard_splits_long_line() {
        let long = "x".repeat(100);
        let chunks = chunk_text(&long, 30);
        assert!(chunks.len() >= 4);
        assert!(chunks.iter().all(|c| c.chars().count() <= 30));
        assert_eq!(chunks.concat().chars().count(), 100);
    }

    #[test]
    fn chunk_text_never_exceeds_max_chunks() {
        let text = (0..500).map(|i| format!("sentence {i}")).collect::<Vec<_>>().join("\n");
        assert!(chunk_text(&text, 80).len() <= MAX_CHUNKS);
    }

    #[test]
    fn truncate_chars_is_char_safe() {
        let (text, cut) = truncate_chars("替换了日本村民的音效", 3);
        assert!(cut);
        assert_eq!(text.chars().count(), 3);
        let (same, cut) = truncate_chars("短", 10);
        assert!(!cut);
        assert_eq!(same, "短");
    }

    #[test]
    fn read_store_accepts_wrapped_and_bare_formats() {
        let dir = std::env::temp_dir().join(format!("aoe2mm-translate-{}", now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);

        // 裸 map（用户示例的旧形态）→ 迁移到 zh-cn
        fs::write(
            &path,
            br#"{"155009":{"originalHash":"0123456789abcdef","zhTitle":"\u65e5\u672c\u5973\u6751\u6c11\u97f3\u6548","zhDesc":"x"}}"#,
        )
        .unwrap();
        let outcome = read_store(&path);
        assert!(outcome.migrated, "v1 必须标记为已迁移并写回");
        assert_eq!(outcome.dropped, 0);
        assert_eq!(outcome.store.version, CURRENT_VERSION);
        assert_eq!(outcome.store.entries["155009"]["zh-cn"].title, "日本女村民音效");

        // 包裹的 v1 形态
        fs::write(
            &path,
            br#"{"version":1,"entries":{"42":{"originalHash":"fedcba9876543210","zhTitle":"t","zhDesc":"d"}}}"#,
        )
        .unwrap();
        let outcome = read_store(&path);
        assert_eq!(outcome.store.entries["42"]["zh-cn"].title, "t");

        // 已是 v2：不应重写
        fs::write(
            &path,
            br#"{"version":2,"entries":{"9":{"ja":{"originalHash":"0123456789abcdef","title":"\u65e5\u672c\u8a9e","desc":"d"}}}}"#,
        )
        .unwrap();
        let outcome = read_store(&path);
        assert!(!outcome.migrated);
        assert_eq!(outcome.dropped, 0);
        assert_eq!(outcome.store.entries["9"]["ja"].title, "日本語");

        // 损坏文件不能把界面搞崩
        fs::write(&path, b"\xEF\xBB\xBFnot json").unwrap();
        assert!(read_store(&path).store.entries.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    /// 语言隔离：同一个模组的中日译文必须共存，切语言不互相覆盖。
    #[test]
    fn store_keeps_languages_isolated() {
        let dir = std::env::temp_dir().join(format!("aoe2mm-translate-lang-{}", now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);

        let mut store = Store::default();
        let mut langs = BTreeMap::new();
        langs.insert(
            "zh-cn".to_string(),
            Entry {
                original_hash: "0123456789abcdef".into(),
                title: "遗迹".into(),
                desc: "描述".into(),
                ..Default::default()
            },
        );
        langs.insert(
            "ja".to_string(),
            Entry {
                original_hash: "0123456789abcdef".into(),
                title: "遺跡".into(),
                desc: "説明".into(),
                ..Default::default()
            },
        );
        store.entries.insert("37614".to_string(), langs);
        write_store(&path, &store).unwrap();

        let reloaded = read_store(&path).store;
        assert_eq!(reloaded.entries["37614"]["zh-cn"].title, "遗迹");
        assert_eq!(reloaded.entries["37614"]["ja"].title, "遺跡");
        assert_eq!(reloaded.entries["37614"].len(), 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalize_lang_and_locale_mapping() {
        assert_eq!(normalize_lang("  ZH_CN "), "zh-cn");
        assert_eq!(normalize_lang("ja"), "ja");
        assert_eq!(normalize_lang(""), "");
        assert_eq!(normalize_lang("!!"), "");
        // 跟随界面语言
        assert_eq!(lang_from_locale("zh"), "zh-cn");
        assert_eq!(lang_from_locale("zh-TW"), "zh-tw");
        assert_eq!(lang_from_locale("en"), "en");
        assert_eq!(lang_from_locale(""), DEFAULT_LANG);
        // v0.6：新增界面语言 de / ru 必须原样透传，不能回退到 en 或 zh-cn；
        // 区域变体（de-AT / ru-RU）也不做猜测，交给供应商按主语言处理。
        assert_eq!(lang_from_locale("de"), "de");
        assert_eq!(lang_from_locale("ru"), "ru");
        assert_eq!(lang_from_locale("de-AT"), "de-at");
        assert_eq!(lang_from_locale("ru-RU"), "ru-ru");
        assert!(SUPPORTED_LANGS.contains(&"de"));
        assert!(SUPPORTED_LANGS.contains(&"ru"));
        // 供应商字串
        assert_eq!(provider_target("zh-cn"), "zh-CN");
        assert_eq!(provider_target("ja"), "ja");
        assert_eq!(provider_target("de"), "de");
        assert_eq!(provider_target("ru"), "ru");
    }

    /// 历史 bug 的残留：详情未加载完就点翻译 → 空描述被写进缓存。
    /// 这些条目必须在读盘时就被剔除。
    #[test]
    fn read_store_drops_empty_content_entries() {
        let dir = std::env::temp_dir().join(format!("aoe2mm-translate-dirty-{}", now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        fs::write(
            &path,
            br#"{"version":2,"entries":{"9":{
                "zh-cn":{"originalHash":"0123456789abcdef","title":"t","desc":""}
            },"10":{
                "zh-cn":{"originalHash":"0123456789abcdef","title":"  ","desc":"d"},
                "ja":{"originalHash":"bad","title":"t","desc":"d"},
                "en":{"originalHash":"0123456789abcdef","title":"t","desc":"d"}
            }}}"#,
        )
        .unwrap();
        let outcome = read_store(&path);
        assert_eq!(outcome.dropped, 3, "空描述 / 空标题 / 坏哈希都要剔除");
        assert_eq!(outcome.store.entries.len(), 1, "模组 9 整个被清空后应消失");
        assert_eq!(outcome.store.entries["10"].len(), 1);
        assert!(outcome.store.entries["10"].contains_key("en"));
    }

    #[test]
    fn write_store_is_atomic_and_leaves_no_tmp() {
        let dir = std::env::temp_dir().join(format!("aoe2mm-translate-w-{}", now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);

        let mut store = Store::default();
        let mut langs = BTreeMap::new();
        langs.insert(
            "zh-cn".to_string(),
            Entry {
                original_hash: "0123456789abcdef".into(),
                title_hash: title_hash("标题"),
                title: "标题".into(),
                desc: "描述".into(),
                ..Default::default()
            },
        );
        store.entries.insert("7".to_string(), langs);
        write_store(&path, &store).expect("写盘不得失败");

        let outcome = read_store(&path);
        assert_eq!(outcome.dropped, 0);
        assert_eq!(outcome.store.entries["7"]["zh-cn"].title, "标题");
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "不得留下临时文件");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_google_body_handles_both_shapes() {
        // single 端点
        let single = r#"[[["日本村民声音替换","Japanese villager sound replacement",null,null,3]],null,"en"]"#;
        assert_eq!(parse_google_body(single).unwrap(), "日本村民声音替换");
        // t 端点（平面结构）
        assert_eq!(
            parse_google_body(r#"[["日本村民声音替换","en"]]"#).unwrap(),
            "日本村民声音替换"
        );
        // 多片段要拼接
        assert_eq!(parse_google_body(r#"[[["A","a"],["B","b"]]]"#).unwrap(), "AB");
        // 不合法/空值一律 None，由上层换 provider
        assert!(parse_google_body("not json").is_none());
        assert!(parse_google_body("[]").is_none());
    }

    /// 真实联网验证：走当前系统代理调 Google / MyMemory（默认跳过）。
    /// 跑法：`cargo test --lib translator::tests::live -- --ignored --nocapture`
    #[test]
    #[ignore = "需要访问 translate.googleapis.com / api.mymemory.translated.net"]
    fn live_translate_uses_real_endpoints() {
        let settings = crate::models::Settings::default();
        let resolved = net::resolve(&net::NetConfig::from_settings(&settings))
            .expect("默认设置必须能解析出网络配置");
        let proxy = net::ureq_proxy(&resolved).expect("代理应可用");
        let agent = build_agent(proxy);
        println!(
            "代理：{}",
            resolved
                .proxy_url
                .as_deref()
                .map(crate::log_safe::redact_proxy)
                .unwrap_or_else(|| "None".to_string())
        );

        match google(&agent, "Japanese villager sound replacement", "zh-CN") {
            Ok(text) => println!("Google OK: {text}"),
            Err(e) => println!("Google 失败：kind={} msg={}", e.kind, e.message),
        }
        match mymemory(&agent, "Japanese villager sound replacement", "zh-CN") {
            Ok(text) => println!("MyMemory OK: {text}"),
            Err(e) => println!("MyMemory 失败：kind={} msg={}", e.kind, e.message),
        }
    }

    /// 确定性等待：轮询共享状态直到满足条件，不用 sleep 猜时序。
    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..20_000 {
            if done() {
                return;
            }
            std::thread::yield_now();
        }
        panic!("等待超时：{what}");
    }

    /// 两个队列用例都直接读写全局 `QUEUE`，并行跑会互相踩状态。
    static QUEUE_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn queue_test_guard() -> std::sync::MutexGuard<'static, ()> {
        QUEUE_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 五个并发任务都必须拿到执行权，且票号是互不重复的连续区间（不丢票、不重票、不饿死）。
    ///
    /// 注意这里的断言**不是**「上报顺序 == 票号顺序」：线程从 `Slot::acquire()`
    /// 返回到调用 `send()` 之间随时可能被抢占，票号 3 晚于 4 上报是调度结果，
    /// 不是队列乱序（R242 首次全量运行就是这样假失败 `[0,1,2,4,3]`）。
    /// 真正的「按票号依次起跑」由下一个用例确定性地验证。
    #[test]
    fn queue_serves_tickets_in_fifo_order() {
        use std::sync::mpsc;
        let _serial = queue_test_guard();
        let (tx, rx) = mpsc::channel::<u64>();
        let mut handles = Vec::new();
        for _ in 0..5 {
            let tx = tx.clone();
            handles.push(std::thread::spawn(move || {
                let slot = Slot::acquire();
                let ticket = slot.ticket;
                // 拿到执行权后立即上报票号
                tx.send(ticket).unwrap();
                std::thread::sleep(Duration::from_millis(5));
            }));
        }
        drop(tx);
        let mut served: Vec<u64> = rx.iter().collect();
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(served.len(), 5, "五个任务必须都执行到");
        served.sort_unstable();
        let base = served[0];
        let expected: Vec<u64> = (0..5).map(|i| base + i).collect();
        assert_eq!(served, expected, "五个任务必须拿到互不重复的连续票号：{served:?}");
    }

    /// 严格 FIFO 的确定性验证：票号没轮到时 `Slot::acquire()` 不得返回，
    /// 轮到之后必须立刻返回。这里直接制造「serving 落后 next_ticket 一格」的缺口，
    /// 用 `wait_until` / `recv_timeout` 观察门禁行为，不依赖线程调度顺序。
    #[test]
    fn ticket_cannot_start_before_its_turn() {
        use std::sync::mpsc;
        let _serial = queue_test_guard();

        // 人为占用一张票（模拟「前一张票还没轮到」）：serving 停在 reserved
        let reserved = {
            let mut queue = QUEUE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let ticket = queue.next_ticket;
            queue.next_ticket = queue.next_ticket.saturating_add(1);
            queue.serving = ticket;
            ticket
        };

        let (tx, rx) = mpsc::channel::<u64>();
        let handle = std::thread::spawn(move || {
            let slot = Slot::acquire();
            tx.send(slot.ticket).unwrap();
            drop(slot);
        });

        // 等它已经取到票（next_ticket 前进），确认它没有越过尚未轮到的票号。
        // `serving` 只在 `Slot::acquire()` 内部、拿到 QUEUE 锁后推进，
        // 所以「serving 仍等于 reserved」就是「它确实还在等」的确定性证据。
        wait_until("工作线程取号", || {
            QUEUE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).next_ticket
                == reserved + 2
        });
        assert_eq!(
            QUEUE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).serving,
            reserved,
            "票号没轮到时不得推进 serving"
        );
        assert!(rx.try_recv().is_err(), "票号没轮到时不得进入执行区");

        // 放行 reserved：下一张票必须立刻起跑
        {
            let mut queue = QUEUE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            queue.serving = reserved + 1;
            QUEUE_CV.notify_all();
        }
        let ticket = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("轮到票号后必须立刻进入执行区");
        assert_eq!(ticket, reserved + 1, "起跑的必须正好是下一张票");
        handle.join().unwrap();

        // 队列状态自洽：不留缺口、不留占位
        let queue = QUEUE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(queue.serving, queue.next_ticket);
        assert_eq!(queue.active, 0);
    }

    /// 并发下的安全底线：两次外部请求之间仍按 [`MIN_REQUEST_GAP_MS`] 隔开。
    #[test]
    fn throttle_spaces_requests_by_min_gap() {
        throttle(); // 第一个请求立即放行
        let start = now_ms();
        throttle(); // 第二个必须等满基础间隔（当前 GAP 只会 ≥ 基础值）
        let elapsed = now_ms().saturating_sub(start);
        assert!(
            elapsed >= MIN_REQUEST_GAP_MS - 50,
            "两次请求间隔不足 {MIN_REQUEST_GAP_MS}ms：{elapsed}ms"
        );
    }

    /// 429 退避：抬高间隔 + 重置冷却，连续成功后再逐步收回基础间隔。
    #[test]
    fn rate_limit_backoff_raises_gap_then_recovers() {
        let saved = GAP_MS.load(Ordering::Relaxed);
        GAP_MS.store(MIN_REQUEST_GAP_MS, Ordering::Relaxed);
        SUCCESS_STREAK.store(0, Ordering::Relaxed);
        let before = QUEUE.lock().unwrap().next_allowed_ms;

        note_rate_limited();
        let raised = GAP_MS.load(Ordering::Relaxed);
        assert!(raised > MIN_REQUEST_GAP_MS, "限流后必须抬高发送间隔：{raised}ms");
        assert!(raised <= MAX_REQUEST_GAP_MS, "发送间隔不得超过上限：{raised}ms");
        let after = QUEUE.lock().unwrap().next_allowed_ms;
        assert!(after > before, "限流后必须把下一次发送时间往后推（冷却）");

        // 连续成功 GAP_RELAX_AFTER * 6 次：足够从退避值收窄回基础值
        for _ in 0..(GAP_RELAX_AFTER * 6) {
            note_request_success();
        }
        assert_eq!(
            GAP_MS.load(Ordering::Relaxed),
            MIN_REQUEST_GAP_MS,
            "连续成功后应回到基础间隔"
        );

        GAP_MS.store(saved, Ordering::Relaxed);
    }

    #[test]
    fn rate_limited_recognizes_429_and_quota() {
        assert!(rate_limited(&ApiFailure::new("quota", "too many requests", None)));
        assert!(rate_limited(&ApiFailure::new("http", "429", Some(429))));
        assert!(!rate_limited(&ApiFailure::new("network", "连接超时", None)));
    }

    #[test]
    fn classify_retry_maps_error_types_correctly() {
        // 429 / quota：限流，不在当前引擎内重试，快速切备用
        assert_eq!(
            classify_retry(&ApiFailure::new("quota", "quota", None)),
            RetryClass::RateLimited
        );
        assert_eq!(
            classify_retry(&ApiFailure::new("http", "429", Some(429))),
            RetryClass::RateLimited
        );
        // 网络传输抖动：有限重试后再切备用
        assert_eq!(
            classify_retry(&ApiFailure::network("dns failed")),
            RetryClass::Retryable
        );
        // 服务端 5xx：有限重试后再切备用
        assert_eq!(
            classify_retry(&ApiFailure::new("http", "boom", Some(503))),
            RetryClass::Retryable
        );
        // 4xx / 鉴权拦截 / 参数 / 响应格式：不可重试，直接切备用或失败
        assert_eq!(
            classify_retry(&ApiFailure::new("blocked", "403", Some(403))),
            RetryClass::Fatal
        );
        assert_eq!(
            classify_retry(&ApiFailure::new("invalid", "413", Some(413))),
            RetryClass::Fatal
        );
        assert_eq!(classify_retry(&ApiFailure::parse("bad json")), RetryClass::Fatal);
        assert_eq!(
            classify_retry(&ApiFailure::new("http", "404", Some(404))),
            RetryClass::Fatal
        );
    }

    #[test]
    fn entry_matches_strict_and_title_level() {
        let title = "Villager pack";
        let desc = "Replaces the villager sound.";
        let entry = Entry {
            original_hash: hash_of(title, desc),
            title_hash: title_hash(title),
            title: "村民包".into(),
            desc: "替换村民音效".into(),
            ..Default::default()
        };
        // 带描述 → 严格匹配
        assert!(entry_matches(&entry, title, desc));
        assert!(!entry_matches(&entry, title, "Replaces the music."));
        // 只有标题（列表卡片）→ 按 titleHash
        assert!(entry_matches(&entry, title, ""));
        assert!(!entry_matches(&entry, "Another pack", ""));

        // 旧条目（没有 titleHash）：不能因为升级就把已有的中文标题抹掉
        let legacy = Entry {
            original_hash: hash_of(title, desc),
            title_hash: String::new(),
            title: "村民包".into(),
            desc: "替换村民音效".into(),
            ..Default::default()
        };
        assert!(entry_matches(&legacy, title, ""));
        // 但它仍要接受描述级严格校验
        assert!(!entry_matches(&legacy, title, "Replaces the music."));
    }

    #[test]
    fn plan_prefers_google_behind_proxy() {
        let config = Config::default();
        let via_proxy = net::NetResolution {
            mode: "system".into(),
            source: "system".into(),
            proxy_url: Some("http://127.0.0.1:7897".into()),
            note: None,
        };
        let direct = net::NetResolution {
            mode: "system".into(),
            source: "direct".into(),
            proxy_url: None,
            note: None,
        };
        // auto：有代理 Google 优先，直连 MyMemory 优先
        assert_eq!(plan("auto", &config, &via_proxy)[0], Provider::Google);
        assert_eq!(plan("auto", &config, &direct)[0], Provider::MyMemory);
        // 设置里写死的引擎优先
        assert_eq!(plan("mymemory", &config, &via_proxy)[0], Provider::MyMemory);
        assert_eq!(plan("google", &config, &direct)[0], Provider::Google);
        // 已下线的 custom / 未知值 → 回落到 auto
        assert_eq!(plan("custom", &config, &via_proxy)[0], Provider::Google);
        assert_eq!(plan("something-else", &config, &direct)[0], Provider::MyMemory);
    }
}
