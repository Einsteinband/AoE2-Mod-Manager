use serde::Serialize;
use serde_json::{json, Value};
use std::io::Read;
use std::time::Duration;

use crate::user_err;

use super::models::{pick_str, FindResult, ModTag};

/// 官方模组服务基址（来自官网 main.js：const V="https://api.ageofempires.com",
/// F=V+"/api/v4/mods"）
pub const API_BASE: &str = "https://api.ageofempires.com";
pub const MODS_PATH: &str = "/api/v4/mods";
pub const WEBSITE_ORIGIN: &str = "https://www.ageofempires.com";
pub const MODS_REFERER: &str = "https://www.ageofempires.com/mods/";
/// AoE II: DE 在官网 mods 页对应 game=2（`_gameHero`： "2" → aoeII）
pub const GAME_AOE2DE: i64 = 2;

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ApiFailure {
    /// unauthenticated | http | network | timeout | parse | not_found | invalid
    pub kind: String,
    pub message: String,
    pub status: Option<u16>,
    /// 429 / 503 响应头 Retry-After 的秒数；只在能解析成整数秒时给出，前端缺省按 60 秒兜底
    pub retry_after_secs: Option<u64>,
}

impl ApiFailure {
    pub fn new(kind: &str, message: impl Into<String>, status: Option<u16>) -> Self {
        Self { kind: kind.to_string(), message: message.into(), status, retry_after_secs: None }
    }
    pub fn unauthenticated() -> Self {
        // v0.4.9：不再硬编码中文，走 aoe2mm:err 错误码协议，前端按 i18n 三语展示。
        Self::new("unauthenticated", "aoe2mm:err:account.sessionExpired", Some(401))
    }
    pub fn network(msg: impl Into<String>) -> Self {
        // 调用方应传 user_err 协议串；这里只包 kind，不再加中文前缀。
        Self::new("network", msg.into(), None)
    }
    pub fn parse(msg: impl Into<String>) -> Self {
        Self::new("parse", msg.into(), None)
    }
}

/// 官方业务错误（如 200 + errorCode=-1）与「解析不了 JSON/结构」必须可区分：
/// 前者是 kind=server，后者是 kind=parse；否则前端无法给出正确状态。
fn find_parse_failure(message: String) -> ApiFailure {
    if message.starts_with("aoe2mm:err:online.findServiceRejected") {
        ApiFailure::new("server", message, Some(200))
    } else {
        ApiFailure::parse(message)
    }
}

/// 代理由 [`crate::net`] 统一决定（手动 > 系统注册表 > 环境变量 > 直连），
/// 这里只负责把它交给 ureq。ureq 2.x 自己不会读 Windows 系统代理设置。
pub struct ApiClient {
    agent: ureq::Agent,
    cookie: String,
    /// 诊断用：本次请求 Cookie 的来源（webview=实时 / cache=DPAPI 缓存 / unknown=未标注）。
    /// 只参与日志标记，不参与任何鉴权判定。
    cookie_source: &'static str,
}

impl ApiClient {
    pub fn new(cookie: impl Into<String>, proxy: Option<ureq::Proxy>) -> Self {
        let mut builder = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(12))
            .timeout_read(Duration::from_secs(45))
            .timeout_write(Duration::from_secs(20))
            .user_agent("AoE2ModManager/0.1 (Windows; local read-only prototype)");
        match proxy {
            Some(proxy) => {
                builder = builder.proxy(proxy);
            }
            None => {
                log::info!(target: "http", "本次请求直连（未使用代理）");
            }
        }
        Self { agent: builder.build(), cookie: cookie.into(), cookie_source: "unknown" }
    }

    /// 标注本次请求 Cookie 来源（只写诊断日志，不改变请求行为）。
    pub fn with_cookie_source(mut self, source: &'static str) -> Self {
        self.cookie_source = source;
        self
    }

    /// 统一请求头：官方接口要求同站来源
    fn request(&self, method: &str, path: &str) -> ureq::Request {
        let url = format!("{API_BASE}{MODS_PATH}{path}");
        let req = if method == "GET" { self.agent.get(&url) } else { self.agent.post(&url) };
        req.set("Cookie", &self.cookie)
            .set("Origin", WEBSITE_ORIGIN)
            .set("Referer", MODS_REFERER)
            .set("Accept", "application/json")
    }

    fn finish(
        &self,
        url: &str,
        result: Result<ureq::Response, ureq::Error>,
    ) -> Result<Value, ApiFailure> {
        match result {
            Ok(resp) => {
                // R256：URL 统一走脱敏入口，避免将来查询串/凭据被原样落盘。
                log::info!(
                    target: "http",
                    "HTTP {}（{}）",
                    resp.status(),
                    crate::log_safe::redact_url(url)
                );
                resp.into_string()
                    .map_err(|e| ApiFailure::network(user_err("api.readBodyFailed", json!({ "error": e.to_string() }))))
                    .and_then(|text| {
                        if text.trim().is_empty() {
                            // 订阅类接口可能返回 200 + 空响应体
                            return Ok(Value::Null);
                        }
                        serde_json::from_str::<Value>(&text).map_err(|e| {
                            ApiFailure::parse(user_err("api.parseBodyFailed", json!({
                                "error": e.to_string(),
                                "preview": snippet(&text, 160),
                            })))
                        })
                    })
            }
            Err(ureq::Error::Status(code, resp)) => {
                let allow = resp.header("Allow").unwrap_or("").to_string();
                // Retry-After 只保证是「秒数」或 HTTP-date；这里只解析整数秒，
                // HTTP-date 交给前端兜底（60 秒），绝不瞎猜一个更短的冷却。
                let retry_after_secs = resp
                    .header("Retry-After")
                    .and_then(|value| value.trim().parse::<u64>().ok())
                    .filter(|secs| *secs > 0);
                log::warn!(
                    target: "http",
                    "HTTP {code}（{}）Allow={allow} Retry-After={retry_after_secs:?}",
                    crate::log_safe::redact_url(url)
                );
                let body = resp.into_string().unwrap_or_default();
                if code == 401 {
                    return Err(ApiFailure::unauthenticated());
                }
                let server_msg = serde_json::from_str::<Value>(&body)
                    .ok()
                    .and_then(|v| pick_str(&v, &["errorMessage", "message"]));
                let mut failure = ApiFailure::new(
                    if code == 404 { "not_found" } else { "http" },
                    user_err("api.serverHttpError", json!({
                        "code": code,
                        "serverMessage": server_msg.unwrap_or_default(),
                        "allow": if code == 405 { allow } else { String::new() },
                    })),
                    Some(code),
                );
                failure.retry_after_secs = retry_after_secs;
                Err(failure)
            }
            Err(ureq::Error::Transport(t)) => {
                let msg = t.to_string();
                // 代理节点质量差导致的底层断连（TLS 握手被强行中断 / 对端提前关连接）
                // 不是程序缺陷，逐次刷 [ERROR] 只会把真正的问题埋掉 → 降级为 WARN。
                if is_connection_dropped(&msg) {
                    log::warn!(
                        target: "http",
                        "连接被中断（{}）：{msg}",
                        crate::log_safe::redact_url(url)
                    );
                } else {
                    log::error!(
                        target: "http",
                        "传输层错误（{}）：{msg}",
                        crate::log_safe::redact_url(url)
                    );
                }
                // DNS / 连接 / TLS / 超时 一律归为 kind="network"：
                // 前端据此点亮全局「网络已断开」，并在断网时停止一切后续请求。
                Err(transport_failure(msg))
            }
        }
    }

    /// 只有 Find / Installed / Featured / Tags 是 POST（实测 GET 返回 405）
    fn post(&self, path: &str, body: &Value) -> Result<Value, ApiFailure> {
        let url = format!("{API_BASE}{MODS_PATH}{path}");
        log::info!(target: "http", "POST {}", crate::log_safe::redact_url(&url));
        let result = self.request("POST", path).send_json(body);
        self.finish(&url, result)
    }

    /// Detail / Download / Subscribe / UnSubscribe 实测为 **GET**：
    /// POST 会返回 405 且响应头 `Allow: GET`，GET 才正常进入认证或成功。
    fn get(&self, path: &str) -> Result<Value, ApiFailure> {
        let url = format!("{API_BASE}{MODS_PATH}{path}");
        log::info!(target: "http", "GET {}", crate::log_safe::redact_url(&url));
        let result = self.request("GET", path).call();
        self.finish(&url, result)
    }

    /// POST {F}/Find —— 请求体字段来自官网 `queryParams` 的构造方式
    pub fn find(
        &self,
        query: &str,
        start: i64,
        count: i64,
        sort: &str,
        order: &str,
        tags: &[i64],
    ) -> Result<FindResult, ApiFailure> {
        let body = json!({
            "q": query,
            "game": GAME_AOE2DE,
            "modid": 0,
            "filter": 0,
            "status": "",
            "tags": tags,
            "sort": sort,
            "order": order,
            "start": start,
            "count": count,
        });
        log::info!(
            target: "online",
            "/Find request sort={sort} order={order} start={start} count={count} tags={tags:?} q_len={}",
            query.chars().count()
        );
        let value = self.post("/Find", &body)?;
        let result = FindResult::from_value(&value).map_err(|message| {
            log::warn!(
                target: "online",
                "/Find invalid payload sort={sort} order={order} start={start} count={count} stage=parse detail=\"{}\" message={message}",
                FindResult::diagnose_payload(&value)
            );
            find_parse_failure(message)
        })?;
        result.validate_page(start, count).map_err(|message| {
            log::warn!(
                target: "online",
                "/Find invalid page sort={sort} order={order} start={start} count={count} items={} total={:?} server_code={:?} logged_on={} logged_on_known={} detail=\"{}\" message={message}",
                result.items.len(),
                result.total_count,
                result.server_code,
                result.is_logged_on,
                result.is_logged_on_known,
                FindResult::diagnose_payload(&value)
            );
            ApiFailure::parse(message)
        })?;
        if result.data_accepted_despite_code {
            log::warn!(
                target: "online",
                "/Find accepted non-zero server code sort={sort} order={order} start={start} count={count} items={} total={:?} server_code={:?} logged_on={} logged_on_known={} data_valid=true accepted=true cache_eligible=true",
                result.items.len(),
                result.total_count,
                result.server_code,
                result.is_logged_on,
                result.is_logged_on_known
            );
        } else {
            log::info!(
                target: "online",
                "/Find response sort={sort} order={order} start={start} count={count} items={} total={:?} server_code={:?} logged_on={} logged_on_known={} data_valid=true accepted=true cache_eligible=true",
                result.items.len(),
                result.total_count,
                result.server_code,
                result.is_logged_on,
                result.is_logged_on_known
            );
        }
        Ok(result)
    }

    /// POST {F}/Installed —— 已订阅模组列表（官网 subscribed 页使用）
    pub fn installed(&self, start: i64, count: i64) -> Result<FindResult, ApiFailure> {
        let body = json!({
            "q": "",
            "game": GAME_AOE2DE,
            "modid": 0,
            "filter": 0,
            "status": "",
            "tags": [],
            "sort": "recentpopular",
            "order": "DESC",
            "start": start,
            "count": count,
        });
        let value = self.post("/Installed", &body)?;
        let result = FindResult::from_value_lenient(&value);
        let user_scoped = result
            .items
            .iter()
            .filter(|item| item.user_installed || item.user_downloaded)
            .count();
        let top_keys = value
            .as_object()
            .map(|obj| {
                let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
                keys.sort_unstable();
                keys.join(",")
            })
            .unwrap_or_else(|| "<not-object>".to_string());
        log::info!(
            target: "account",
            "/Installed probe start={start} count={count} items={} total={:?} logged_on={} logged_on_known={} server_code={:?} accepted_with_nonzero_code={} cookie_source={} user_scoped_items={user_scoped} top_keys=[{top_keys}]",
            result.items.len(),
            result.total_count,
            result.is_logged_on,
            result.is_logged_on_known,
            result.server_code,
            result.data_accepted_despite_code,
            self.cookie_source
        );
        Ok(result)
    }

    /// POST {F}/Detail/{id}
    pub fn detail(&self, mod_id: i64) -> Result<Value, ApiFailure> {
        self.get(&format!("/Detail/{mod_id}"))
    }

    /// GET {F}/Download/{id} —— 从响应里取 downloadUrl（官网：`t.downloadUrl`）
    pub fn download_url(&self, mod_id: i64) -> Result<String, ApiFailure> {
        let value = self.get(&format!("/Download/{mod_id}"))?;
        pick_str(&value, &["downloadUrl", "downloadURL", "url"]).ok_or_else(|| {
            ApiFailure::parse(user_err("api.noDownloadUrl", json!({
                "preview": snippet(&value.to_string(), 200),
            })))
        })
    }

    /// 下载非 JSON 资源（模组缩略图），复用同一个 agent / 代理配置。
    /// 仅允许 https，且限制最大体积，避免被异常内容拖死。
    pub fn fetch_bytes(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, ApiFailure> {
        let parsed = tauri::Url::parse(url)
            .map_err(|e| ApiFailure::new("invalid", user_err("api.resourceInvalid", json!({ "error": e.to_string() })), None))?;
        if parsed.scheme() != "https" {
            return Err(ApiFailure::new("invalid", user_err("api.resourceNotHttps", json!({})), None));
        }
        let response = self
            .agent
            .get(url)
            .set("Accept", "image/*,*/*")
            .set("Referer", MODS_REFERER)
            .call()
            .map_err(|e| match e {
                ureq::Error::Status(code, _) => ApiFailure::new(
                    "http",
                    user_err("api.thumbnailHttpError", json!({ "code": code })),
                    Some(code),
                ),
                ureq::Error::Transport(t) => {
                    ApiFailure::network(user_err("api.thumbnailTransport", json!({ "error": t.to_string() })))
                }
            })?;
        let mut buf: Vec<u8> = Vec::new();
        response
            .into_reader()
            .take(max_bytes + 1)
            .read_to_end(&mut buf)
            .map_err(|e| ApiFailure::network(user_err("api.thumbnailReadFailed", json!({ "error": e.to_string() }))))?;
        if buf.len() as u64 > max_bytes {
            return Err(ApiFailure::new(
                "invalid",
                user_err("api.thumbnailTooLarge", json!({ "maxBytes": max_bytes })),
                None,
            ));
        }
        if buf.is_empty() {
            return Err(ApiFailure::new("invalid", user_err("api.thumbnailEmpty", json!({})), None));
        }
        Ok(buf)
    }

    /// GET {F}/Tags —— 官方分类字典。实测：GET 匿名即可返回全部游戏的标签数组，
    /// POST 会返回 405（与 Detail / Download 同一条规则）。
    pub fn tags(&self) -> Result<Vec<ModTag>, ApiFailure> {
        let value = self.get("/Tags")?;
        let items = value.as_array().cloned().unwrap_or_default();
        Ok(items.iter().filter_map(ModTag::from_value).collect())
    }

    /// POST {F}/Featured —— 官网首页推荐位（当前 UI 未使用）
    #[allow(dead_code)]
    pub fn featured(&self, count: i64) -> Result<FindResult, ApiFailure> {
        let body = json!({
            "q": "", "game": GAME_AOE2DE, "modid": 0, "filter": 0, "status": "",
            "tags": [], "sort": "recentpopular", "order": "DESC", "start": 1, "count": count,
        });
        let value = self.post("/Featured", &body)?;
        let result = FindResult::from_value(&value).map_err(ApiFailure::parse)?;
        result.validate_page(1, count).map_err(ApiFailure::parse)?;
        Ok(result)
    }
}

/// 传输层错误归一化。
///
/// 之前超时被单独归为 `timeout`、其余归为 `network`，前端要分别判断；
/// 现在统一成 `network` 并给出人话提示，前端只要看到 kind=network 就点亮断网标志。
fn transport_failure(msg: String) -> ApiFailure {
    let lower = msg.to_lowercase();
    let friendly = if lower.contains("dns")
        || lower.contains("lookup")
        || lower.contains("name or service")
        || lower.contains("failed to resolve")
    {
        user_err("api.dnsFailed", json!({ "error": msg }))
    } else if lower.contains("timed out") || lower.contains("timeout") {
        user_err("api.networkTimeout", json!({ "error": msg }))
    } else if is_connection_dropped(&msg) {
        user_err("api.connectionDropped", json!({ "error": msg }))
    } else if lower.contains("refused") || lower.contains("unreachable") || lower.contains("reset") {
        user_err("api.connectionRefused", json!({ "error": msg }))
    } else {
        user_err("api.networkFailed", json!({ "error": msg }))
    };
    ApiFailure::new("network", friendly, None)
}

/// 判断一条传输层错误是否属于「代理 / 网络把连接掐断」这一类。
///
/// 只用于日志级别与一句人话文案，**不改 ApiFailure 的 kind**（仍是 network），
/// 因此前端的断网标志、缓存降级逻辑都不受影响。
/// 关键词全部来自 ureq / rustls / std::io 的英文原文；匹配不到就按普通错误处理。
fn is_connection_dropped(msg: &str) -> bool {
    const HINTS: [&str; 8] = [
        "tls",
        "handshake",
        "peer closed connection",
        "closed connection",
        "unexpected end of file",
        "connection reset",
        "connection aborted",
        "broken pipe",
    ];
    let lower = msg.to_lowercase();
    HINTS.iter().any(|hint| lower.contains(hint))
}

fn snippet(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    let head: String = trimmed.chars().take(max).collect();
    format!("{head}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unauthenticated_message_is_friendly() {
        let failure = ApiFailure::unauthenticated();
        assert_eq!(failure.kind, "unauthenticated");
        assert_eq!(failure.status, Some(401));
        // v0.4.9：message 已走 aoe2mm:err 错误码协议，前端 translateBackendMessage 按 i18n 三语展示
        assert!(
            failure.message.starts_with("aoe2mm:err:account."),
            "实际提示：{}",
            failure.message
        );
    }

    /// DNS 失败必须归为 kind="network"：前端靠这个点亮「网络已断开」并停止后续请求。
    #[test]
    fn dns_error_maps_to_network_kind() {
        let failure = transport_failure(
            "dns error: failed to lookup address information: No such host is known".to_string(),
        );
        assert_eq!(failure.kind, "network");
        assert_eq!(failure.status, None);
        assert!(failure.message.starts_with("aoe2mm:err:api.dnsFailed"), "{}", failure.message);
    }

    #[test]
    fn timeout_error_maps_to_network_kind() {
        let failure = transport_failure("timed out reading response".to_string());
        assert_eq!(failure.kind, "network", "超时也要算网络不可用");
        assert!(failure.message.starts_with("aoe2mm:err:api.networkTimeout"));
    }

    /// 代理断开类错误：仍归 kind=network，但文案要说清「可能换节点就好了」。
    #[test]
    fn dropped_connection_error_is_recognized_and_friendly() {
        let failure = transport_failure(
            "tls connection init failed: peer closed connection without sending TLS close_notify"
                .to_string(),
        );
        assert_eq!(failure.kind, "network");
        assert!(failure.message.starts_with("aoe2mm:err:api.connectionDropped"), "{}", failure.message);

        assert!(is_connection_dropped("tls connection init failed: unexpected end of file"));
        assert!(is_connection_dropped("peer closed connection"));
        assert!(!is_connection_dropped("connection refused"));
        assert!(!is_connection_dropped("dns error: Failed to lookup address information"));
    }

    #[test]
    fn official_find_business_error_is_server_kind_not_parse() {
        let failure = find_parse_failure(
            "aoe2mm:err:online.findServiceRejectedNoMessage:{\"code\":-1}".to_string(),
        );
        assert_eq!(failure.kind, "server");
        assert_eq!(failure.status, Some(200));

        let failure = find_parse_failure("aoe2mm:err:online.findMissingList:{}".to_string());
        assert_eq!(failure.kind, "parse");
    }

    #[test]
    fn other_transport_errors_still_network_kind() {
        let failure = transport_failure("connection refused".to_string());
        assert_eq!(failure.kind, "network");
        assert!(failure.message.starts_with("aoe2mm:err:api.connectionRefused"));
    }

    #[test]
    fn snippet_truncates_long_text() {
        let text = "a".repeat(500);
        let cut = snippet(&text, 120);
        assert_eq!(cut.chars().count(), 121);
        assert!(cut.ends_with('…'));
    }

    /// 真实联网验证：没有 Cookie 时官方接口返回 401，客户端应映射为 unauthenticated。
    /// 默认跳过，用 `cargo test -- --ignored` 单独执行（需外网/代理）。
    #[test]
    #[ignore = "需要访问 api.ageofempires.com"]
    fn live_find_without_cookie_is_unauthenticated() {
        let settings = crate::models::Settings::default();
        let resolved = crate::net::resolve(&crate::net::NetConfig::from_settings(&settings))
            .expect("默认设置必须能解析出网络配置");
        let proxy = crate::net::ureq_proxy(&resolved).expect("代理应可用");
        let client = ApiClient::new("", proxy);
        let failure = client
            .find("", 1, 5, "recentpopular", "DESC", &[])
            .expect_err("匿名调用应当失败");
        println!(
            "实际返回: kind={} status={:?} message={}",
            failure.kind, failure.status, failure.message
        );
        assert_eq!(failure.kind, "unauthenticated");
        assert_eq!(failure.status, Some(401));
    }
}
