//! R257：诊断日志安全导出（独立脱敏副本）。
//!
//! 设计边界：
//! - 只**读**原始日志，导出内容写到用户另选的新文件，原始日志的字节不做任何改动。
//! - 脱敏规则复用 R256 的 [`crate::log_safe`]，本模块只补充「路径 / 用户名 / Cookie 行 /
//!   URL 查询参数」这些日志文件里才会大量出现、而实时日志阶段无法逐条处理的场景。
//! - 导出前统计 → 导出后二次扫描；扫描结果分 `safe` / `warning` / `blocked`，
//!   发现明确未脱敏的高风险凭据时必须阻止落盘。
//! - 不联网、不上传、不清理任何日志。

use crate::log_safe;
use serde::Serialize;

/// Cookie / Set-Cookie 整行值的占位符（值里通常带 `; Path=` 等属性，只掩第一段没有意义）。
pub const REDACTED_COOKIE: &str = "<REDACTED_COOKIE>";
/// 敏感查询参数值的占位符。
pub const REDACTED_VALUE: &str = "***";

/// 单份日志最多读取 5 MB（与日志插件滚动阈值一致）；超出时保留最近的尾部内容。
pub const MAX_BYTES_PER_FILE: u64 = 5 * 1024 * 1024;
/// 一次导出最多读取 20 MB，避免用户日志异常膨胀时导出过程长时间占用线程。
pub const MAX_BYTES_TOTAL: u64 = 20 * 1024 * 1024;

/// 运行时已知、需要精确匹配的目录。全部为 `Option<String>`：拿不到就跳过，不影响其它规则。
#[derive(Clone, Debug, Default)]
pub struct ExportPaths {
    pub home: Option<String>,
    pub local_app_data: Option<String>,
    pub roaming_app_data: Option<String>,
    pub app_config_dir: Option<String>,
    pub app_data_dir: Option<String>,
    pub data_root: Option<String>,
    pub log_dir: Option<String>,
    pub user_name: Option<String>,
}

/// 各类脱敏替换的计数，直接展示给用户（不包含任何原始值）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RedactStats {
    pub user_name: usize,
    pub home: usize,
    pub local_app_data: usize,
    pub roaming_app_data: usize,
    pub app_config_dir: usize,
    pub app_data_dir: usize,
    pub data_root: usize,
    pub log_dir: usize,
    pub credentials: usize,
    pub cookies: usize,
    pub bearer: usize,
    pub url_userinfo: usize,
    pub url_sensitive_query: usize,
    pub url_suspicious_query: usize,
    pub unknown_url: usize,
    pub urls: usize,
}

impl RedactStats {
    /// 所有「实际发生了替换」的数量之和。
    pub fn total(&self) -> usize {
        self.user_name
            + self.home
            + self.local_app_data
            + self.roaming_app_data
            + self.app_config_dir
            + self.app_data_dir
            + self.data_root
            + self.log_dir
            + self.credentials
            + self.cookies
            + self.bearer
            + self.url_userinfo
            + self.url_sensitive_query
            + self.url_suspicious_query
    }
}

/// 二次扫描的发现项：只给类别与数量，绝不回传原始值。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagFinding {
    pub kind: String,
    pub count: usize,
}

impl DiagFinding {
    fn new(kind: &str, count: usize) -> Option<Self> {
        (count > 0).then(|| Self {
            kind: kind.to_string(),
            count,
        })
    }
}

/// 导出结果（预览与最终保存共用同一份构建逻辑）。
#[derive(Clone, Debug)]
pub struct ExportOutcome {
    pub content: String,
    pub files: Vec<String>,
    pub stats: RedactStats,
    pub findings: Vec<DiagFinding>,
    pub status: &'static str,
}

/// 导出头部的固定元信息（版本 / 系统 / 导出范围）。
#[derive(Clone, Debug, Default)]
pub struct ExportMeta {
    pub version: String,
    pub os: String,
    /// 已翻译好的范围标签（`仅本次运行` / `本次 + 上次运行`）；由命令层填入。
    pub scope: String,
}

/// R259：导出范围。只允许两种，刻意不提供「全部历史」。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportScope {
    Current,
    CurrentAndPrevious,
}

impl ExportScope {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "current" => Some(Self::Current),
            "currentAndPrevious" => Some(Self::CurrentAndPrevious),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::CurrentAndPrevious => "currentAndPrevious",
        }
    }
}

/// 同一次运行产生的全部日志（含按大小滚动的归档）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunFiles {
    /// 运行实例 ID：进程启动时间生成的 `aoe2mm-YYYYMMDD-HHMMSS`。
    pub id: String,
    pub files: Vec<std::path::PathBuf>,
}

/// 一次导出实际选中的运行实例。
#[derive(Clone, Debug)]
pub struct ScopeSelection {
    /// 按运行时间从旧到新；`Current` 模式只有 1 个。
    pub runs: Vec<RunFiles>,
    /// 「本次 + 上次」模式但目录里没有更早运行日志。
    pub previous_missing: bool,
}

impl ScopeSelection {
    pub fn current(&self) -> &RunFiles {
        self.runs.last().expect("selection always contains current run")
    }

    pub fn previous(&self) -> Option<&RunFiles> {
        if self.runs.len() >= 2 {
            self.runs.first()
        } else {
            None
        }
    }

    pub fn file_names(&self) -> Vec<String> {
        self.runs
            .iter()
            .flat_map(|run| run.files.iter())
            .filter_map(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().to_string())
            })
            .collect()
    }
}

// ---------------- 运行实例识别 ----------------

/// 从日志文件名解析运行实例 ID。
///
/// 现行命名由 `session_log_name()` 固定为 `aoe2mm-YYYYMMDD-HHMMSS`；
/// tauri-plugin-log 按大小滚动时改名为 `<file_name>_<YYYY-MM-DD_HH-MM-SS>.log`，
/// 同日同秒冲突时再退化为 `.log.bak`。三种形态都属于同一个运行实例。
pub fn parse_run_id(name: &str) -> Option<String> {
    let rest = name.strip_prefix("aoe2mm-")?;
    if rest.len() < 15 {
        return None;
    }
    let id = &rest[..15];
    let bytes = id.as_bytes();
    if !(bytes[0..8].iter().all(u8::is_ascii_digit)
        && bytes[8] == b'-'
        && bytes[9..15].iter().all(u8::is_ascii_digit))
    {
        return None;
    }
    let suffix = &rest[15..];
    let suffix_ok = suffix == ".log"
        || suffix.ends_with(".log.bak")
        || (suffix.starts_with('_') && suffix.contains(".log"));
    if !suffix_ok {
        return None;
    }
    Some(format!("aoe2mm-{id}"))
}

/// 收集日志目录里按运行实例分组的日志。
///
/// 返回 (按启动时间升序的运行分组, 无法识别归属的文件名)。
/// 只有文件名前缀能解析出运行 ID 才算同一运行；**不用**修改时间推断归属。
pub fn collect_runs(dir: &std::path::Path) -> (Vec<RunFiles>, Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (Vec::new(), Vec::new());
    };
    let mut runs: std::collections::BTreeMap<String, Vec<std::path::PathBuf>> =
        std::collections::BTreeMap::new();
    let mut unknown: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("aoe2mm") || !name.contains(".log") {
            continue;
        }
        match parse_run_id(&name) {
            Some(id) => runs.entry(id).or_default().push(path),
            None => unknown.push(name),
        }
    }
    let mut grouped: Vec<RunFiles> = runs
        .into_iter()
        .map(|(id, mut files)| {
            sort_run_files(&mut files);
            RunFiles { id, files }
        })
        .collect();
    grouped.sort_by(|a, b| a.id.cmp(&b.id));
    (grouped, unknown)
}

/// 同一次运行内部按写入先后排序：滚动归档在前、当前文件在后。
/// 这里用修改时间只为**组内**排序，不参与运行归属判断。
fn sort_run_files(files: &mut [std::path::PathBuf]) {
    files.sort_by(|a, b| {
        let mtime = |path: &std::path::Path| {
            std::fs::metadata(path)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
        };
        mtime(a).cmp(&mtime(b)).then_with(|| a.cmp(b))
    });
}

/// 按范围挑出运行实例；任何无法识别归属的文件都会让导出直接失败，而不是猜。
pub fn select_runs(
    dir: &std::path::Path,
    current_id: &str,
    scope: ExportScope,
) -> Result<ScopeSelection, String> {
    let (runs, unknown) = collect_runs(dir);
    if !unknown.is_empty() {
        return Err(crate::user_err(
            "diag.exportUnknownLog",
            serde_json::json!({ "count": unknown.len() }),
        ));
    }
    let current = runs
        .iter()
        .find(|run| run.id == current_id)
        .cloned()
        .ok_or_else(|| crate::user_err("diag.exportNoCurrentLog", serde_json::json!({})))?;
    let previous = runs
        .iter()
        .filter(|run| run.id.as_str() < current_id)
        .max_by(|a, b| a.id.cmp(&b.id))
        .cloned();
    match scope {
        ExportScope::Current => Ok(ScopeSelection {
            runs: vec![current],
            previous_missing: false,
        }),
        ExportScope::CurrentAndPrevious => match previous {
            Some(previous) => Ok(ScopeSelection {
                runs: vec![previous, current],
                previous_missing: false,
            }),
            None => Ok(ScopeSelection {
                runs: vec![current],
                previous_missing: true,
            }),
        },
    }
}

/// 保存前比对「预览时的文件集合」与「当前重新识别出的文件集合」。
/// 顺序不敏感；集合变化（新增滚动文件、出现新的上次运行等）即视为过期预览。
pub fn files_match(expected: &[String], actual: &[String]) -> bool {
    let mut left: Vec<&String> = expected.iter().collect();
    let mut right: Vec<&String> = actual.iter().collect();
    left.sort();
    right.sort();
    left == right
}

/// 读一份日志（UTF-8 lossy；超过单文件上限时保留尾部），返回 (文件名, 文本)。
pub fn read_log_file(path: &std::path::Path) -> std::io::Result<(String, String, u64)> {
    let bytes = std::fs::read(path)?;
    let original_len = bytes.len() as u64;
    let slice: &[u8] = if original_len > MAX_BYTES_PER_FILE {
        let start = bytes.len() - MAX_BYTES_PER_FILE as usize;
        &bytes[start..]
    } else {
        &bytes
    };
    let text = String::from_utf8_lossy(slice).to_string();
    let name = path
        .file_name()
        .map(|v| v.to_string_lossy().to_string())
        .unwrap_or_else(|| "aoe2mm.log".to_string());
    Ok((name, text, original_len))
}

// ---------------- 脱敏主流程 ----------------

/// 对任意日志文本执行完整脱敏，并返回统计。
pub fn sanitize_log_text(text: &str, paths: &ExportPaths) -> (String, RedactStats) {
    let mut stats = RedactStats::default();

    // 1) URL：用解析器处理 userinfo / 查询参数 / fragment，保留 scheme、host、path。
    let text = sanitize_urls(&text, &mut stats);

    // 2) 已知目录与用户名（正/反斜杠、大小写、URL 编码分别处理）。
    let text = mask_known_paths(&text, paths, &mut stats);

    // 3) 复用 R256 的字段掩码：username / password / authorization / token ...
    let counted = log_safe::redact_text_counted(&text);
    stats.credentials += counted.credentials;
    stats.url_userinfo += counted.userinfo;
    let text = counted.text;

    // 4) 认证头 / Cookie 整行：`Authorization: Bearer xxx` 这类值只掩第一个词是不够的，
    //    导出文件要能直接公开，因此按行掩到行尾（含属性与后续 token）。
    let (text, header_hits) = mask_header_value_lines(&text);
    stats.credentials += header_hits;
    let (text, cookies) = mask_cookie_lines(&text);
    stats.cookies = cookies;

    // 5) 裸 `Bearer xxx`（不在 key:value 形态里时）。
    let (text, bearer) = mask_bearer_tokens(&text);
    stats.bearer = bearer;

    // 6) 路径掩完后仍残留的裸用户名（加词边界，避免误伤 Mod 名/作者名）。
    let text = match paths.user_name.as_deref() {
        Some(name) if !name.is_empty() => {
            let (masked, count) = replace_username_bounded(&text, name);
            stats.user_name = count;
            masked
        }
        _ => text,
    };

    (text, stats)
}

/// R260：任意「已经拼好的诊断文本」的脱敏 + 二次扫描结论。
///
/// 与导出共用同一条 pipeline：复制到剪贴板的内容也必须经过同一套规则，
/// 否则会出现「导出安全、复制不安全」的两套口径。
#[derive(Clone, Debug)]
pub struct SanitizedText {
    pub text: String,
    pub stats: RedactStats,
    pub findings: Vec<DiagFinding>,
    pub status: &'static str,
}

/// 对任意文本执行完整脱敏，再对脱敏结果做二次扫描。
///
/// 传入的应当是**最终要复制 / 落盘的全文**（含版本、系统、日志路径与日志正文），
/// 这样拼接字段里的敏感内容不会被漏掉。
pub fn sanitize_export_text(text: &str, paths: &ExportPaths) -> SanitizedText {
    let (clean, stats) = sanitize_log_text(text, paths);
    let findings = scan_export(&clean, paths);
    let status = classify(&findings, stats.unknown_url);
    SanitizedText {
        text: clean,
        stats,
        findings,
        status,
    }
}

/// 把多份日志拼成最终导出内容，并执行二次扫描。
pub fn build_export(
    files: &[(String, String)],
    meta: &ExportMeta,
    paths: &ExportPaths,
) -> ExportOutcome {
    let mut body = String::new();
    for (name, text) in files {
        body.push_str(&format!("\n=== {name} ===\n"));
        body.push_str(text.trim_end());
        body.push('\n');
    }
    let SanitizedText {
        text: sanitized,
        stats,
        findings,
        status,
    } = sanitize_export_text(&body, paths);

    let mut content = String::new();
    content.push_str("=== AoE2ModManager 诊断日志（已脱敏副本） ===\n");
    content.push_str(&format!("版本: {}\n", meta.version));
    content.push_str(&format!("系统: {}\n", meta.os));
    if !meta.scope.is_empty() {
        content.push_str(&format!("导出范围: {}\n", meta.scope));
    }
    content.push_str(&format!("原始日志文件数: {}\n", files.len()));
    content.push_str(
        "说明: 本文件是独立副本，原始日志未被修改；自动脱敏无法保证覆盖所有个人信息，公开前请自行检查。\n",
    );
    content.push_str(&format!("安全扫描: {status}\n"));
    content.push_str(&sanitized);

    ExportOutcome {
        content,
        files: files.iter().map(|(name, _)| name.clone()).collect(),
        stats,
        findings,
        status,
    }
}

// ---------------- Cookie / 认证头 ----------------

/// 认证类请求/响应头：值可能带空格（`Bearer xxx`）、分号属性或多个 token，
/// 逐行掩到行尾，保留字段名便于定位错误。
const AUTH_HEADERS: [&str; 4] = [
    "authorization:",
    "proxy-authorization:",
    "x-api-key:",
    "api-key:",
];

fn mask_header_value_lines(text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut hits = 0usize;
    for line in text.split_inclusive('\n') {
        let (body, ending) = split_line_ending(line);
        let lower = body.to_ascii_lowercase();
        let header_at = AUTH_HEADERS
            .iter()
            .filter_map(|key| lower.find(key))
            .filter(|idx| is_word_boundary(body, *idx))
            .min();
        match header_at {
            Some(idx) => {
                let colon = idx + lower[idx..].find(':').unwrap_or(0);
                let value = body[colon + 1..].trim_start();
                if value.is_empty() || value == REDACTED_VALUE || value.starts_with('<') {
                    out.push_str(body);
                } else {
                    out.push_str(&body[..=colon]);
                    out.push(' ');
                    out.push_str(REDACTED_VALUE);
                    hits += 1;
                }
                out.push_str(ending);
            }
            None => {
                out.push_str(body);
                out.push_str(ending);
            }
        }
    }
    (out, hits)
}

fn split_line_ending(line: &str) -> (&str, &str) {
    match line.strip_suffix('\n') {
        Some(rest) => match rest.strip_suffix('\r') {
            Some(body) => (body, "\r\n"),
            None => (rest, "\n"),
        },
        None => (line, ""),
    }
}

/// 掩掉 `Cookie:` / `Set-Cookie:` 头之后直到行尾的全部内容。
fn mask_cookie_lines(text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut hits = 0usize;
    for line in text.split_inclusive('\n') {
        let (body, ending) = split_line_ending(line);
        let lower = body.to_ascii_lowercase();
        let header_at = ["set-cookie:", "cookie:"]
            .iter()
            .filter_map(|key| lower.find(key))
            .filter(|idx| is_word_boundary(body, *idx))
            .min();
        match header_at {
            Some(idx) => {
                let value_at = idx + lower[idx..].find(':').unwrap_or(0) + 1;
                let value = body[value_at..].trim_start();
                if value.starts_with(REDACTED_COOKIE) || value.is_empty() {
                    out.push_str(body);
                } else {
                    let prefix = &body[..value_at];
                    out.push_str(prefix);
                    out.push(' ');
                    out.push_str(REDACTED_COOKIE);
                    hits += 1;
                }
                out.push_str(ending);
            }
            None => {
                out.push_str(body);
                out.push_str(ending);
            }
        }
    }
    (out, hits)
}

// ---------------- URL ----------------

/// 查询参数名里出现即视为敏感（小写比较）。
const SENSITIVE_QUERY_KEYS: [&str; 24] = [
    "token",
    "access_token",
    "refresh_token",
    "id_token",
    "auth",
    "authorization",
    "api_key",
    "apikey",
    "api-key",
    "key",
    "secret",
    "client_secret",
    "signature",
    "sig",
    "credential",
    "credentials",
    "password",
    "passwd",
    "session",
    "sessionid",
    "code",
    "x-amz-signature",
    "x-amz-credential",
    "x-amz-security-token",
];

/// 常见的非敏感参数名：即使值很长也不当作「疑似令牌」。
const SAFE_QUERY_KEYS: [&str; 12] = [
    "id", "v", "ver", "version", "page", "lang", "q", "name", "file", "download", "platform",
    "channel",
];

fn is_sensitive_query_key(key: &str) -> bool {
    let lower = decode_pct(key).to_ascii_lowercase();
    SENSITIVE_QUERY_KEYS.contains(&lower.as_str())
}

fn is_safe_query_key(key: &str) -> bool {
    let lower = decode_pct(key).to_ascii_lowercase();
    SAFE_QUERY_KEYS.contains(&lower.as_str())
}

/// 查询参数名的百分号解码（只处理 ASCII，够用于字段名比较）。
fn decode_pct(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// 文本中扫描 `http://` / `https://`，逐个用解析器脱敏 userinfo、敏感查询参数与 fragment。
fn sanitize_urls(text: &str, stats: &mut RedactStats) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find("http") {
        let start = cursor + rel;
        let head = &lower[start..];
        let is_http = head.starts_with("http://") || head.starts_with("https://");
        if !is_http {
            out.push_str(&text[cursor..start + 4]);
            cursor = start + 4;
            continue;
        }
        let tail = &text[start..];
        let token_len = tail
            .find(|c: char| {
                c.is_whitespace()
                    || matches!(
                        c,
                        '"' | '\'' | '<' | '>' | ')' | ']' | '}' | ',' | ';' | '`' | '|'
                    )
            })
            .unwrap_or(tail.len());
        let token = &tail[..token_len];
        if token.is_empty() {
            out.push_str(&text[cursor..start + 4]);
            cursor = start + 4;
            continue;
        }
        out.push_str(&text[cursor..start]);
        stats.urls += 1;
        match tauri::Url::parse(token) {
            Ok(url) => {
                out.push_str(&sanitize_url(url, stats));
            }
            Err(_) => {
                // 解析失败：不能原样输出（可能带 userinfo 或敏感参数）。
                // 退回按 `?` / `&` / `#` 手工切参数，只认参数名与高熵值，宁可多掩一层。
                if token.contains('@') || token.contains('?') {
                    stats.unknown_url += 1;
                }
                out.push_str(&fallback_sanitize_url_token(token, stats));
            }
        }
        cursor = start + token_len;
    }
    out.push_str(&text[cursor..]);
    out
}

/// URL 解析失败时的兜底脱敏（R261）。
///
/// 不依赖 URL 解析器：按 `?` 切 query、按 `&` 切参数、`#` 之后整段丢弃（与正常路径同规则）。
/// 只对「参数名命中敏感清单」和「值像高熵令牌」两种情况掩码，普通参数保持原样，
/// 因此既不会把凭据原样输出，也不会因为解析失败就把整条 URL 抹掉。
fn fallback_sanitize_url_token(token: &str, stats: &mut RedactStats) -> String {
    // fragment 一律丢弃：OAuth 隐式流的 token 常在 fragment 里，诊断日志不需要它。
    let no_fragment = match token.split_once('#') {
        Some((head, _)) => head,
        None => token,
    };
    let (base, query) = match no_fragment.split_once('?') {
        Some((base, query)) => (base, Some(query)),
        None => (no_fragment, None),
    };
    let mut out = mask_userinfo_fallback(base, stats);
    if let Some(query) = query {
        let mut parts: Vec<String> = Vec::new();
        for pair in query.split('&') {
            let (key, value) = match pair.split_once('=') {
                Some((key, value)) => (key, value),
                None => (pair, ""),
            };
            if value.is_empty() || value == REDACTED_VALUE || value.starts_with('<') {
                parts.push(pair.to_string());
                continue;
            }
            if is_sensitive_query_key(key) {
                parts.push(format!("{key}={REDACTED_VALUE}"));
                stats.url_sensitive_query += 1;
            } else if !is_safe_query_key(key) && looks_like_token(value) {
                parts.push(format!("{key}={REDACTED_VALUE}"));
                stats.url_suspicious_query += 1;
            } else {
                parts.push(pair.to_string());
            }
        }
        out.push('?');
        out.push_str(&parts.join("&"));
    }
    out
}

/// 把 authority 段里 `@` 之前的 userinfo 换成 `***`（不依赖解析器的兜底）。
fn mask_userinfo_fallback(base: &str, stats: &mut RedactStats) -> String {
    let auth_start = match base.find("://") {
        Some(index) => index + 3,
        None => 0,
    };
    let rest = &base[auth_start..];
    let authority_len = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..authority_len];
    match authority.rfind('@') {
        Some(at) => {
            stats.url_userinfo += 1;
            format!("{}***@{}", &base[..auth_start], &base[auth_start + at + 1..])
        }
        None => base.to_string(),
    }
}

fn sanitize_url(mut url: tauri::Url, stats: &mut RedactStats) -> String {
    if !url.username().is_empty() || url.password().is_some() {
        let _ = url.set_username("");
        let _ = url.set_password(None);
        stats.url_userinfo += 1;
    }
    if let Some(query) = url.query() {
        let mut changed = false;
        let mut parts: Vec<String> = Vec::new();
        for pair in query.split('&') {
            let (key, value) = match pair.split_once('=') {
                Some((key, value)) => (key, value),
                None => (pair, ""),
            };
            if value.is_empty() || value == REDACTED_VALUE || value.starts_with('<') {
                parts.push(pair.to_string());
                continue;
            }
            if is_sensitive_query_key(key) {
                parts.push(format!("{key}={REDACTED_VALUE}"));
                stats.url_sensitive_query += 1;
                changed = true;
            } else if !is_safe_query_key(key) && looks_like_token(value) {
                parts.push(format!("{key}={REDACTED_VALUE}"));
                stats.url_suspicious_query += 1;
                changed = true;
            } else {
                parts.push(pair.to_string());
            }
        }
        if changed {
            url.set_query(Some(&parts.join("&")));
        }
    }
    // OAuth implicit flow 的 token 经常放在 fragment 里；诊断日志不需要 fragment。
    if url.fragment().is_some() {
        url.set_fragment(None);
    }
    url.to_string()
}

/// 高熵值启发式：足够长、字母与数字混合、无空白、只由常见 token 字符组成。
fn looks_like_token(value: &str) -> bool {
    value.len() >= 40
        && !value.chars().any(|c| c.is_whitespace())
        && value.chars().any(|c| c.is_ascii_digit())
        && value.chars().any(|c| c.is_ascii_alphabetic())
        && value.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~' | '+' | '/' | '=' | '%')
        })
}

// ---------------- 路径 / 用户名 ----------------

fn path_targets(paths: &ExportPaths) -> Vec<(&'static str, &str, usize)> {
    // kind: 0=home 1=local 2=roaming 3=appConfig 4=appData 5=dataRoot 6=logDir
    let mut targets: Vec<(&'static str, &str, usize)> = Vec::new();
    if let Some(v) = paths.home.as_deref().filter(|v| !v.trim().is_empty()) {
        targets.push(("<USER_HOME>", v, 0));
    }
    if let Some(v) = paths.local_app_data.as_deref().filter(|v| !v.trim().is_empty()) {
        targets.push(("<LOCAL_APP_DATA>", v, 1));
    }
    if let Some(v) = paths.roaming_app_data.as_deref().filter(|v| !v.trim().is_empty()) {
        targets.push(("<APP_DATA>", v, 2));
    }
    if let Some(v) = paths.app_config_dir.as_deref().filter(|v| !v.trim().is_empty()) {
        targets.push(("<APP_CONFIG>", v, 3));
    }
    if let Some(v) = paths.app_data_dir.as_deref().filter(|v| !v.trim().is_empty()) {
        targets.push(("<APP_DATA_DIR>", v, 4));
    }
    if let Some(v) = paths.data_root.as_deref().filter(|v| !v.trim().is_empty()) {
        targets.push(("<USER_DATA>", v, 5));
    }
    if let Some(v) = paths.log_dir.as_deref().filter(|v| !v.trim().is_empty()) {
        targets.push(("<LOG_DIR>", v, 6));
    }
    // 长路径优先，避免 `<USER_HOME>` 先吃掉 `<USER_HOME>\AppData\...` 的更长匹配。
    targets.sort_by(|a, b| b.1.len().cmp(&a.1.len()));
    targets
}

fn mask_known_paths(text: &str, paths: &ExportPaths, stats: &mut RedactStats) -> String {
    let mut current = text.to_string();
    for (placeholder, raw, kind) in path_targets(paths) {
        for variant in path_variants(raw) {
            let (masked, count) = replace_ci(&current, &variant, placeholder);
            if count == 0 {
                continue;
            }
            match kind {
                0 => stats.home += count,
                1 => stats.local_app_data += count,
                2 => stats.roaming_app_data += count,
                3 => stats.app_config_dir += count,
                4 => stats.app_data_dir += count,
                5 => stats.data_root += count,
                _ => stats.log_dir += count,
            }
            current = masked;
        }
    }
    current
}

/// 同一目录的多种写法：原样、正斜杠、URL 编码反斜杠 `%5C`。
fn path_variants(raw: &str) -> Vec<String> {
    let trimmed = raw.trim().trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut variants = vec![trimmed.to_string()];
    if trimmed.contains('\\') {
        variants.push(trimmed.replace('\\', "/"));
        variants.push(trimmed.replace('\\', "/").replace(' ', "%20"));
        variants.push(trimmed.replace('\\', "%5C").replace(' ', "%20"));
        // URL 里盘符冒号同样会被编码：`C%3A%5CUsers%5C...`
        variants.push(
            trimmed
                .replace('\\', "%5C")
                .replace(' ', "%20")
                .replace(':', "%3A"),
        );
    } else if trimmed.contains('/') {
        variants.push(trimmed.replace('/', "\\"));
        variants.push(trimmed.replace('/', "%2F"));
        variants.push(trimmed.replace('/', "/").replace(' ', "%20"));
    } else if trimmed.contains(' ') {
        variants.push(trimmed.replace(' ', "%20"));
    }
    variants.sort();
    variants.dedup();
    variants
}

fn lower_char(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn starts_with_ci(hay: &str, needle: &[char]) -> bool {
    let mut it = hay.chars();
    for expected in needle {
        match it.next() {
            Some(actual) if lower_char(actual) == *expected => {}
            _ => return false,
        }
    }
    true
}

/// 大小写不敏感的字符串替换，返回替换后的文本与次数。
fn replace_ci(hay: &str, needle: &str, replacement: &str) -> (String, usize) {
    if needle.is_empty() || hay.is_empty() {
        return (hay.to_string(), 0);
    }
    let needle_chars: Vec<char> = needle.chars().map(lower_char).collect();
    let mut out = String::with_capacity(hay.len());
    let mut last = 0usize;
    let mut pos = 0usize;
    let mut hits = 0usize;
    while pos < hay.len() {
        if !hay.is_char_boundary(pos) {
            pos += 1;
            continue;
        }
        if starts_with_ci(&hay[pos..], &needle_chars) {
            let mut end = pos;
            for _ in 0..needle_chars.len() {
                end += hay[end..].chars().next().map(|c| c.len_utf8()).unwrap_or(0);
            }
            out.push_str(&hay[last..pos]);
            out.push_str(replacement);
            last = end;
            pos = end;
            hits += 1;
        } else {
            pos += hay[pos..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        }
    }
    out.push_str(&hay[last..]);
    (out, hits)
}

fn count_ci(hay: &str, needle: &str) -> usize {
    replace_ci(hay, needle, "").1
}

/// 裸用户名替换：两侧必须是边界（非字母数字、非下划线），避免误伤 `LibohanMod` 之类名称。
fn replace_username_bounded(text: &str, name: &str) -> (String, usize) {
    let needle_chars: Vec<char> = name.chars().map(lower_char).collect();
    let mut out = String::with_capacity(text.len());
    let mut last = 0usize;
    let mut pos = 0usize;
    let mut hits = 0usize;
    while pos < text.len() {
        if !text.is_char_boundary(pos) {
            pos += 1;
            continue;
        }
        let boundary_before = pos == 0
            || text[..pos]
                .chars()
                .next_back()
                .map(|c| !(c.is_alphanumeric() || c == '_' || c == '-'))
                .unwrap_or(true);
        if boundary_before && starts_with_ci(&text[pos..], &needle_chars) {
            let mut end = pos;
            for _ in 0..needle_chars.len() {
                end += text[end..].chars().next().map(|c| c.len_utf8()).unwrap_or(0);
            }
            let boundary_after = end == text.len()
                || text[end..]
                    .chars()
                    .next()
                    .map(|c| !(c.is_alphanumeric() || c == '_' || c == '-'))
                    .unwrap_or(true);
            if boundary_after {
                out.push_str(&text[last..pos]);
                out.push_str("<USER_NAME>");
                last = end;
                pos = end;
                hits += 1;
                continue;
            }
        }
        pos += text[pos..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }
    out.push_str(&text[last..]);
    (out, hits)
}

// ---------------- Bearer ----------------

fn mask_bearer_tokens(text: &str) -> (String, usize) {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let mut hits = 0usize;
    while let Some(rel) = lower[cursor..].find("bearer") {
        let start = cursor + rel;
        if !is_word_boundary(text, start) {
            out.push_str(&text[cursor..start + 6]);
            cursor = start + 6;
            continue;
        }
        let after = start + 6;
        let rest = &text[after..];
        let spaces = rest.len() - rest.trim_start_matches([' ', '\t']).len();
        let token_start = after + spaces;
        let token = &text[token_start..];
        let token_len = token
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~' | '+' | '/' | '=')))
            .unwrap_or(token.len());
        if token_len < 16 {
            out.push_str(&text[cursor..after]);
            cursor = after;
            continue;
        }
        out.push_str(&text[cursor..token_start]);
        out.push_str(REDACTED_VALUE);
        hits += 1;
        cursor = token_start + token_len;
    }
    out.push_str(&text[cursor..]);
    (out, hits)
}

fn is_word_boundary(text: &str, index: usize) -> bool {
    index == 0
        || text[..index]
            .chars()
            .next_back()
            .map(|c| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(true)
}

// ---------------- 二次安全扫描 ----------------

/// 扫描最终内容里是否还残留已知敏感信息。只回报类别与数量。
pub fn scan_export(text: &str, paths: &ExportPaths) -> Vec<DiagFinding> {
    let mut findings = Vec::new();

    // 已确认的高风险项：凭据 / Cookie / Bearer / URL userinfo / 敏感查询参数。
    let credentials = count_residual_credentials(text);
    if let Some(finding) = DiagFinding::new("credential", credentials) {
        findings.push(finding);
    }
    let cookies = count_residual_cookies(text);
    if let Some(finding) = DiagFinding::new("cookie", cookies) {
        findings.push(finding);
    }
    let bearer = count_residual_bearer(text);
    if let Some(finding) = DiagFinding::new("bearer", bearer) {
        findings.push(finding);
    }
    let userinfo = count_url_userinfo(text);
    if let Some(finding) = DiagFinding::new("urlUserinfo", userinfo) {
        findings.push(finding);
    }
    let query = count_residual_sensitive_query(text);
    if let Some(finding) = DiagFinding::new("sensitiveQuery", query) {
        findings.push(finding);
    }

    // 隐私但非凭据：本机路径 / 用户名。
    let path_hits = count_known_paths(text, paths);
    if let Some(finding) = DiagFinding::new("userPath", path_hits) {
        findings.push(finding);
    }
    let name_hits = paths
        .user_name
        .as_deref()
        .map(|name| count_username_bounded(text, name))
        .unwrap_or(0);
    if let Some(finding) = DiagFinding::new("userName", name_hits) {
        findings.push(finding);
    }

    findings
}

/// `safe` / `warning` / `blocked`。
///
/// R263：`unknown_url > 0`（解析失败、走兜底脱敏的 URL）即使二次扫描没有发现残留凭据，
/// 也不能直接判 `safe` —— 兜底规则比解析器口径窄，可能漏掩。至少降级为 `warning`，
/// 提示人工检查；`blocked` 优先级保持不变。预览、复制、保存都经这同一个函数判定。
pub fn classify(findings: &[DiagFinding], unknown_url: usize) -> &'static str {
    let blocked = findings.iter().any(|f| {
        matches!(
            f.kind.as_str(),
            "credential" | "cookie" | "bearer" | "urlUserinfo" | "sensitiveQuery"
        )
    });
    if blocked {
        "blocked"
    } else if !findings.is_empty() || unknown_url > 0 {
        "warning"
    } else {
        "safe"
    }
}

/// R263：与 `log_safe::SENSITIVE_FIELDS` 同口径补齐的扫描侧字段。
/// 扫描侧只能加严；脱敏侧掩不到的残留会在这里被二次扫描拦下（fail-closed）。
const EXTRA_CREDENTIAL_KEYS: [&str; 14] = [
    "secret",
    "client_secret",
    "private_key",
    "apikey",
    "api-key",
    "x-amz-security-token",
    "session",
    "sessionid",
    "bearer",
    "credentials",
    "credential",
    "signature",
    "token",
    "pwd",
];

fn count_residual_credentials(text: &str) -> usize {
    let lower = text.to_ascii_lowercase();
    let mut hits = 0usize;
    let mut keys: Vec<&str> = log_safe::sensitive_field_names().to_vec();
    keys.extend(EXTRA_CREDENTIAL_KEYS.iter().copied());
    for key in keys {
        let mut cursor = 0usize;
        while let Some(rel) = lower[cursor..].find(key) {
            let start = cursor + rel;
            cursor = start + key.len();
            if !is_word_boundary(text, start) {
                continue;
            }
            let mut probe = start + key.len();
            while probe < lower.len() && matches!(lower.as_bytes()[probe], b' ' | b'\t' | b'"') {
                probe += 1;
            }
            if probe >= lower.len() || !matches!(lower.as_bytes()[probe], b':' | b'=') {
                continue;
            }
            let mut value_start = probe + 1;
            while value_start < lower.len()
                && matches!(lower.as_bytes()[value_start], b' ' | b'\t')
            {
                value_start += 1;
            }
            let value = &text[value_start.min(text.len())..];
            let value_trim = value.trim_start();
            if value_trim.starts_with(REDACTED_VALUE)
                || value_trim.starts_with('<')
                || value_trim.starts_with("Some(***")
                || value_trim.starts_with("\"***")
                || value_trim.starts_with("''")
                || value_trim.starts_with("\"\"")
                || value_trim.is_empty()
                || value_trim.starts_with(',')
                || value_trim.starts_with('}')
                || value_trim.starts_with(')')
            {
                continue;
            }
            hits += 1;
        }
    }
    hits
}

fn count_residual_cookies(text: &str) -> usize {
    text.lines()
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            ["set-cookie:", "cookie:"].iter().any(|key| {
                lower
                    .find(key)
                    .filter(|idx| is_word_boundary(line, *idx))
                    .map(|idx| {
                        let value = line[idx + key.len()..].trim_start();
                        !value.is_empty()
                                            && !value.starts_with(REDACTED_COOKIE)
                                            && value != REDACTED_VALUE
                    })
                    .unwrap_or(false)
            })
        })
        .count()
}

fn count_residual_bearer(text: &str) -> usize {
    let lower = text.to_ascii_lowercase();
    let mut hits = 0usize;
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find("bearer") {
        let start = cursor + rel;
        cursor = start + 6;
        if !is_word_boundary(text, start) {
            continue;
        }
        let token = text[(start + 6).min(text.len())..].trim_start();
        if token.starts_with(REDACTED_VALUE) || token.starts_with('<') {
            continue;
        }
        let token_len = token
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~' | '+' | '/' | '=')))
            .unwrap_or(token.len());
        if token_len >= 16 {
            hits += 1;
        }
    }
    hits
}

fn count_url_userinfo(text: &str) -> usize {
    let mut hits = 0usize;
    let mut cursor = 0usize;
    while let Some(rel) = text[cursor..].find("://") {
        let authority_start = cursor + rel + 3;
        let tail = &text[authority_start..];
        let len = tail
            .find(|c: char| {
                matches!(
                    c,
                    '/' | '?' | '#' | '"' | '\'' | ' ' | '\t' | '\n' | '\r' | ')' | ',' | '}' | ']'
                )
            })
            .unwrap_or(tail.len());
        if tail[..len].contains('@') {
            hits += 1;
        }
        cursor = authority_start + len.max(1);
    }
    hits
}

fn count_residual_sensitive_query(text: &str) -> usize {
    let mut hits = 0usize;
    for key in SENSITIVE_QUERY_KEYS {
        let needle = format!("{key}=");
        let mut cursor = 0usize;
        while let Some(rel) = text[cursor..].find(&needle) {
            let start = cursor + rel;
            cursor = start + needle.len();
            let ok_prefix = text[..start]
                .chars()
                .next_back()
                .map(|c| matches!(c, '?' | '&'))
                .unwrap_or(false);
            if !ok_prefix {
                continue;
            }
            let value = &text[start + needle.len()..];
            let value_trim = value.trim_start();
            if !value_trim.starts_with(REDACTED_VALUE) && !value_trim.starts_with('<') {
                hits += 1;
            }
        }
    }
    hits
}

fn count_known_paths(text: &str, paths: &ExportPaths) -> usize {
    let mut hits = 0usize;
    for (_, raw, _) in path_targets(paths) {
        for variant in path_variants(raw) {
            hits += count_ci(text, &variant);
        }
    }
    hits
}

fn count_username_bounded(text: &str, name: &str) -> usize {
    replace_username_bounded(text, name).1
}

/// 建议的导出文件名：`AoE2ModManager_Diagnostics_Redacted_YYYYMMDD_HHMMSS.log`。
pub fn suggested_file_name() -> String {
    let now = time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
    format!(
        "AoE2ModManager_Diagnostics_Redacted_{:04}{:02}{:02}_{:02}{:02}{:02}.log",
        now.year(),
        now.month() as u8,
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths() -> ExportPaths {
        ExportPaths {
            home: Some(r"C:\Users\Libohan Test".to_string()),
            local_app_data: Some(r"C:\Users\Libohan Test\AppData\Local".to_string()),
            roaming_app_data: Some(r"C:\Users\Libohan Test\AppData\Roaming".to_string()),
            app_config_dir: Some(
                r"C:\Users\Libohan Test\AppData\Roaming\com.aoe2.modmanager".to_string(),
            ),
            app_data_dir: Some(
                r"C:\Users\Libohan Test\AppData\Roaming\com.aoe2.modmanager".to_string(),
            ),
            data_root: Some(r"D:\AoE2Data".to_string()),
            log_dir: Some(r"C:\Users\Libohan Test\AppData\Local\com.aoe2.modmanager\logs".to_string()),
            user_name: Some("Libohan Test".to_string()),
        }
    }

    fn sanitize(text: &str) -> (String, RedactStats) {
        sanitize_log_text(text, &paths())
    }

    fn kind_count(findings: &[DiagFinding], kind: &str) -> usize {
        findings
            .iter()
            .find(|f| f.kind == kind)
            .map(|f| f.count)
            .unwrap_or(0)
    }

    // ---- 路径 ----

    #[test]
    fn masks_user_paths_in_all_spellings() {
        let input = concat!(
            "open C:\\Users\\Libohan Test\\AppData\\Local\\com.aoe2.modmanager\\logs\\a.log\n",
            "open C:/Users/Libohan Test/AppData/Local/com.aoe2.modmanager/logs/b.log\n",
            "open c:\\users\\libohan test\\appdata\\local\\x.log\n",
            "url=C%3A%5CUsers%5CLibohan%20Test%5CAppData%5CLocal\n",
            "home C:\\Users\\Libohan Test\\Documents\\note.txt\n"
        );
        let (out, stats) = sanitize(input);
        assert!(!out.contains("Libohan Test"), "用户名必须消失：{out}");
        assert!(!out.contains("Libohan%20Test"), "URL 编码形式也必须消失：{out}");
        assert!(out.contains("<USER_HOME>"), "{out}");
        assert!(out.contains("<LOCAL_APP_DATA>"), "{out}");
        assert!(stats.home >= 1, "{stats:?}");
        assert!(stats.local_app_data >= 2, "{stats:?}");
    }

    #[test]
    fn keeps_mod_paths_and_ids() {
        let input = "WorkshopID=123456789 path=D:\\SteamLibrary\\steamapps\\workshop\\content\\813780";
        let (out, _) = sanitize(input);
        assert_eq!(out, input);
    }

    // ---- 凭据 ----

    #[test]
    fn masks_cookie_headers_entirely() {
        let input = "Cookie: wordpress_logged_in_abc=secretvalue; Path=/; HttpOnly\n\
                     Set-Cookie: sid=anothervalue; Secure\n";
        let (out, stats) = sanitize(input);
        assert!(!out.contains("secretvalue"), "{out}");
        assert!(!out.contains("anothervalue"), "{out}");
        assert!(out.contains("Cookie: <REDACTED_COOKIE>"), "{out}");
        assert_eq!(stats.cookies, 2);
    }

    #[test]
    fn masks_debug_style_credentials() {
        let input = r#"Transport { password: Some("hunter2"), access_token: "abc123", note: "ok" }"#;
        let (out, stats) = sanitize(input);
        assert!(!out.contains("hunter2"), "{out}");
        assert!(!out.contains("abc123"), "{out}");
        assert!(out.contains("password"), "字段名保留便于定位：{out}");
        assert!(out.contains("\"ok\""), "非敏感字段必须保留：{out}");
        assert!(stats.credentials >= 2, "{stats:?}");
    }

    #[test]
    fn masks_bearer_tokens() {
        let input = "auth failed: Bearer eyJhbGciOiJIUzI1NiJ9abcdefgh";
        let (out, stats) = sanitize(input);
        assert!(!out.contains("eyJhbGciOiJIUzI1NiJ9abcdefgh"), "{out}");
        assert!(stats.bearer >= 1 || stats.credentials >= 1, "{stats:?}");
    }

    // ---- URL ----

    #[test]
    fn plain_url_keeps_diagnostics_and_query() {
        let input = "GET https://api.example.com/v1/mods?page=2&lang=zh -> 404";
        let (out, _) = sanitize(input);
        assert!(out.contains("https://api.example.com/v1/mods"), "{out}");
        assert!(out.contains("page=2"), "非敏感查询参数应保留：{out}");
        assert!(out.contains("404"), "{out}");
    }

    #[test]
    fn url_userinfo_is_masked() {
        let (out, stats) = sanitize("GET https://alice:s3cr3t@api.example.com/x");
        assert!(!out.contains("alice"), "{out}");
        assert!(!out.contains("s3cr3t"), "{out}");
        assert!(out.contains("api.example.com/x"), "{out}");
        assert!(stats.url_userinfo >= 1, "{stats:?}");
    }

    #[test]
    fn signed_query_params_are_masked_but_others_kept() {
        let input = "https://cdn.example.com/file.zip?id=42&token=abcdef&signature=sigvalue";
        let (out, stats) = sanitize(input);
        assert!(!out.contains("abcdef"), "{out}");
        assert!(!out.contains("sigvalue"), "{out}");
        assert!(out.contains("id=42"), "{out}");
        assert!(stats.url_sensitive_query >= 2, "{stats:?}");
    }

    #[test]
    fn urlencoded_sensitive_param_is_masked() {
        let input = "https://example.com/cb?access%5Ftoken=abc123&scope=read";
        let (out, _) = sanitize(input);
        assert!(!out.contains("abc123"), "{out}");
        assert!(out.contains("scope=read"), "{out}");
    }

    #[test]
    fn ipv6_url_keeps_shape() {
        let (out, _) = sanitize("https://[::1]:8443/path?page=1");
        assert!(out.contains("https://[::1]:8443/path"), "{out}");
    }

    #[test]
    fn long_opaque_query_value_is_masked() {
        let token = "a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0";
        let (out, stats) = sanitize(&format!("https://example.com/x?uid={token}"));
        assert!(!out.contains(token), "{out}");
        assert!(stats.url_suspicious_query >= 1, "{stats:?}");
    }

    // ---- 二次扫描 ----

    #[test]
    fn clean_text_is_safe() {
        let findings = scan_export("HTTP 404 for WorkshopID 123456789 (v0.6.5)", &paths());
        assert!(findings.is_empty(), "{findings:?}");
        assert_eq!(classify(&findings, 0), "safe");
    }

    #[test]
    fn residual_username_and_path_trigger_warning() {
        let findings = scan_export("C:\\Users\\Libohan Test\\x.log by Libohan Test", &paths());
        assert!(kind_count(&findings, "userPath") > 0, "{findings:?}");
        assert!(kind_count(&findings, "userName") > 0, "{findings:?}");
        assert_eq!(classify(&findings, 0), "warning");
    }

    #[test]
    fn residual_credentials_are_blocked() {
        for text in [
            "password=hunter2",
            "Authorization: Basic dXNlcjpwYXNz",
            "Cookie: sid=secretvalue",
            "Bearer eyJhbGciOiJIUzI1NiJ9abcdefgh",
            "https://alice:pw@example.com/x",
            "https://example.com/cb?token=abc123",
        ] {
            let findings = scan_export(text, &paths());
            assert_eq!(
                classify(&findings, 0),
                "blocked",
                "应判为 blocked：{text} -> {findings:?}"
            );
        }
    }

    #[test]
    fn sanitized_credentials_scan_clean() {
        let input = concat!(
            "Cookie: wordpress_logged_in_abc=secretvalue; Path=/\n",
            "Authorization: Bearer abcdefghijklmnopqrstuvwxyz\n",
            "proxy=http://alice:s3cr3t@127.0.0.1:7897\n",
            "GET https://user:pw@example.com/x?token=abc123&page=2\n"
        );
        let (out, stats) = sanitize(input);
        let findings = scan_export(&out, &paths());
        assert_eq!(classify(&findings, stats.unknown_url), "safe", "{out}\n{findings:?}");
    }

    // ---- R263：补齐字段 + unknownUrl 降级 ----

    #[test]
    fn new_field_family_is_masked_and_scans_clean() {
        let input = concat!(
            "token=tokvalue1 pwd=pwvalue2 signature=sigvalue3 ",
            "credential=credvalue4 credentials=credvalue5 ",
            "x-amz-security-token=amzvalue6 bearer=bearervalue7"
        );
        let (out, stats) = sanitize(input);
        for leaked in [
            "tokvalue1", "pwvalue2", "sigvalue3", "credvalue4", "credvalue5", "amzvalue6",
            "bearervalue7",
        ] {
            assert!(!out.contains(leaked), "泄漏 {leaked}：{out}");
        }
        let findings = scan_export(&out, &paths());
        assert_eq!(
            classify(&findings, stats.unknown_url),
            "safe",
            "补齐字段掩干净后不应再 blocked：{out}\n{findings:?}"
        );
    }

    #[test]
    fn http_code_is_not_a_credential() {
        let findings = scan_export("response code=200 http_code=404 status=code", &paths());
        assert_eq!(kind_count(&findings, "credential"), 0, "{findings:?}");
    }

    #[test]
    fn unknown_url_without_blocked_finding_degrades_to_warning() {
        assert_eq!(classify(&[], 1), "warning");
        assert_eq!(classify(&[], 0), "safe");
        // blocked 仍优先于 warning
        let blocked = vec![DiagFinding::new("credential", 1).unwrap()];
        assert_eq!(classify(&blocked, 1), "blocked");
    }

    // ---- 文件安全 ----

    #[test]
    fn original_logs_are_byte_identical_after_export() {
        let dir = std::env::temp_dir().join(format!(
            "aoe2mm-diag-export-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("aoe2mm-20261201-120000.log");
        let new = dir.join("aoe2mm-20261214-120000.log");
        std::fs::write(
            &old,
            "INFO open C:\\Users\\Libohan Test\\AppData\\Local\\x.log\nCookie: sid=secretvalue\n",
        )
        .unwrap();
        std::fs::write(&new, "INFO GET https://user:pw@example.com/x?token=abc123\n").unwrap();
        let before: Vec<Vec<u8>> = [&old, &new]
            .iter()
            .map(|p| std::fs::read(p).unwrap())
            .collect();

        let selected = select_runs(&dir, "aoe2mm-20261214-120000", ExportScope::Current)
            .expect("current run must be found");
        let collected: Vec<_> = selected.current().files.clone();
        assert_eq!(collected.len(), 1, "{collected:?}");
        let files: Vec<(String, String)> = collected
            .iter()
            .map(|p| {
                let (name, text, _) = read_log_file(p).unwrap();
                (name, text)
            })
            .collect();
        let outcome = build_export(
            &files,
            &ExportMeta {
                version: "0.6.5".to_string(),
                os: "windows x86_64".to_string(),
                scope: "仅本次运行日志".to_string(),
            },
            &paths(),
        );

        let after: Vec<Vec<u8>> = [&old, &new]
            .iter()
            .map(|p| std::fs::read(p).unwrap())
            .collect();
        assert_eq!(before, after, "原始日志必须一字节不变");

        assert!(!outcome.content.contains("secretvalue"), "{}", outcome.content);
        assert!(!outcome.content.contains("abc123"), "{}", outcome.content);
        assert!(!outcome.content.contains("Libohan Test"), "{}", outcome.content);
        assert!(outcome.content.contains("WorkshopID") || outcome.content.contains("GET"));
        assert_eq!(classify(&outcome.findings, outcome.stats.unknown_url), "safe", "{:?}", outcome.findings);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn diagnostics_values_survive_export() {
        let files = vec![(
            "aoe2mm.log".to_string(),
            "ERROR workshop 123456789 download failed: HTTP 500 after 320ms".to_string(),
        )];
        let outcome = build_export(
            &files,
            &ExportMeta {
                version: "0.6.5".to_string(),
                os: "windows".to_string(),
                scope: "仅本次运行日志".to_string(),
            },
            &paths(),
        );
        for needle in ["123456789", "HTTP 500", "320ms", "0.6.5", "ERROR"] {
            assert!(outcome.content.contains(needle), "缺少诊断信息 {needle}");
        }
    }

    // ---- R259：运行实例识别与导出范围 ----

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aoe2mm-r259-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(files: &[std::path::PathBuf]) -> Vec<String> {
        files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect()
    }

    #[test]
    fn parse_run_id_accepts_active_rotated_and_backup_names() {
        let id = "aoe2mm-20261214-020050".to_string();
        for name in [
            "aoe2mm-20261214-020050.log",
            "aoe2mm-20261214-020050_2026-12-14_02-01-01.log",
            "aoe2mm-20261214-020050_2026-12-14_02-01-01.log.bak",
        ] {
            assert_eq!(parse_run_id(name), Some(id.clone()), "{name}");
        }
        for name in [
            "aoe2mm.log",
            "aoe2mm-2026-2014-020050.log",
            "aoe2mm-20261214-02005.log",
            "aoe2mm-20261214-020050.txt",
            "readme.log",
        ] {
            assert_eq!(parse_run_id(name), None, "{name}");
        }
    }

    #[test]
    fn groups_rotated_files_into_the_same_run() {
        let dir = temp_dir("group");
        for name in [
            "aoe2mm-20261213-210000.log",
            "aoe2mm-20261214-010000_2026-12-14_01-30-00.log",
            "aoe2mm-20261214-010000.log",
            "aoe2mm-20261214-010000_2026-12-14_01-10-00.log.bak",
            "aoe2mm-20261214-020000.log",
            "aoe2mm.log",
            "unrelated.txt",
        ] {
            std::fs::write(dir.join(name), format!("{name}\n")).unwrap();
        }
        let (runs, unknown) = collect_runs(&dir);
        assert_eq!(runs.len(), 3, "{runs:?}");
        assert_eq!(runs[0].id, "aoe2mm-20261213-210000");
        assert_eq!(runs[1].files.len(), 3, "滚动文件必须归入同一运行：{:?}", runs[1]);
        assert_eq!(runs[2].id, "aoe2mm-20261214-020000");
        assert_eq!(unknown, vec!["aoe2mm.log".to_string()]);

        let error = select_runs(&dir, "aoe2mm-20261214-020000", ExportScope::Current)
            .expect_err("无法识别的日志必须拒绝猜测");
        assert!(error.contains("diag.exportUnknownLog"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn current_scope_only_contains_current_run_files() {
        let dir = temp_dir("current");
        std::fs::write(dir.join("aoe2mm-20261213-210000.log"), "old\n").unwrap();
        std::fs::write(dir.join("aoe2mm-20261214-010000.log"), "previous\n").unwrap();
        std::fs::write(
            dir.join("aoe2mm-20261214-020000_2026-12-14_02-30-00.log"),
            "current-rotated\n",
        )
        .unwrap();
        std::fs::write(dir.join("aoe2mm-20261214-020000.log"), "current\n").unwrap();

        let selection =
            select_runs(&dir, "aoe2mm-20261214-020000", ExportScope::Current).unwrap();
        assert_eq!(selection.runs.len(), 1);
        assert_eq!(selection.previous(), None);
        assert_eq!(selection.current().files.len(), 2);
        let shown = names(&selection.current().files);
        assert!(shown.iter().all(|name| name.contains("20261214-020000")), "{shown:?}");
        assert!(!shown.iter().any(|name| name.contains("20261213")), "{shown:?}");
        assert!(!shown.iter().any(|name| name.contains("20261214-010000")), "{shown:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn current_and_previous_scope_uses_only_adjacent_run() {
        let dir = temp_dir("two");
        for name in [
            "aoe2mm-20261212-090000.log",
            "aoe2mm-20261213-210000.log",
            "aoe2mm-20261214-020000.log",
        ] {
            std::fs::write(dir.join(name), format!("{name}\n")).unwrap();
        }
        let selection = select_runs(
            &dir,
            "aoe2mm-20261214-020000",
            ExportScope::CurrentAndPrevious,
        )
        .unwrap();
        assert!(!selection.previous_missing);
        assert_eq!(selection.runs.len(), 2, "{selection:?}");
        assert_eq!(selection.previous().unwrap().id, "aoe2mm-20261213-210000");
        assert_eq!(selection.current().id, "aoe2mm-20261214-020000");
        let all = selection.file_names();
        assert!(!all.iter().any(|name| name.contains("20261212")), "更早的运行不得混入：{all:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn previous_missing_is_reported_without_widening_scope() {
        let dir = temp_dir("missing-prev");
        std::fs::write(dir.join("aoe2mm-20261214-020000.log"), "current\n").unwrap();
        let selection = select_runs(
            &dir,
            "aoe2mm-20261214-020000",
            ExportScope::CurrentAndPrevious,
        )
        .unwrap();
        assert!(selection.previous_missing);
        assert_eq!(selection.runs.len(), 1);
        assert_eq!(selection.current().id, "aoe2mm-20261214-020000");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_current_run_is_an_error() {
        let dir = temp_dir("missing-current");
        std::fs::write(dir.join("aoe2mm-20261213-210000.log"), "previous\n").unwrap();
        let error = select_runs(&dir, "aoe2mm-20261214-020000", ExportScope::Current)
            .expect_err("当前运行日志不存在时必须报错");
        assert!(error.contains("diag.exportNoCurrentLog"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotation_and_new_files_mark_preview_stale() {
        let dir = temp_dir("stale");
        std::fs::write(
            dir.join("aoe2mm-20261214-020000_2026-12-14_02-10-00.log"),
            "a\n",
        )
        .unwrap();
        std::fs::write(dir.join("aoe2mm-20261214-020000.log"), "b\n").unwrap();

        let selection =
            select_runs(&dir, "aoe2mm-20261214-020000", ExportScope::Current).unwrap();
        let preview = selection.file_names();
        assert!(files_match(&preview, &selection.file_names()));

        // 预览后日志发生滚动：文件集合变化，旧预览必须被判定为过期
        std::fs::write(
            dir.join("aoe2mm-20261214-020000_2026-12-14_02-20-00.log"),
            "c\n",
        )
        .unwrap();
        let fresh = select_runs(&dir, "aoe2mm-20261214-020000", ExportScope::Current)
            .unwrap()
            .file_names();
        assert!(!files_match(&preview, &fresh), "新增滚动文件后必须拒绝旧预览");

        // 预览时没有上次运行，预览后又出现一次更早运行 → 两运行范围也必须过期
        std::fs::write(dir.join("aoe2mm-20261213-210000.log"), "prev\n").unwrap();
        let two = select_runs(
            &dir,
            "aoe2mm-20261214-020000",
            ExportScope::CurrentAndPrevious,
        )
        .unwrap()
        .file_names();
        assert!(!files_match(&preview, &two));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_run_export_orders_runs_and_masks_both() {
        let dir = temp_dir("two-export");
        let prev = dir.join("aoe2mm-20261213-210000.log");
        let cur = dir.join("aoe2mm-20261214-020000.log");
        std::fs::write(&prev, "Cookie: sid=previous-secret\nGET https://u:p@example.com/x?token=t1\n")
            .unwrap();
        std::fs::write(&cur, "password: \"current-secret\"\npath C:\\Users\\Libohan Test\\x.log\n")
            .unwrap();
        let before_prev = std::fs::read(&prev).unwrap();
        let before_cur = std::fs::read(&cur).unwrap();

        let selection = select_runs(
            &dir,
            "aoe2mm-20261214-020000",
            ExportScope::CurrentAndPrevious,
        )
        .unwrap();
        let files: Vec<(String, String)> = selection
            .runs
            .iter()
            .flat_map(|run| run.files.iter())
            .map(|p| {
                let (name, text, _) = read_log_file(p).unwrap();
                (name, text)
            })
            .collect();
        let outcome = build_export(
            &files,
            &ExportMeta {
                version: "0.6.5".to_string(),
                os: "windows".to_string(),
                scope: "本次 + 上次运行日志".to_string(),
            },
            &paths(),
        );

        let prev_at = outcome.content.find("aoe2mm-20261213-210000").unwrap();
        let cur_at = outcome.content.find("aoe2mm-20261214-020000").unwrap();
        assert!(prev_at < cur_at, "两次运行必须按时间顺序拼接");
        assert!(outcome.content.contains("导出范围: 本次 + 上次运行日志"));
        for leaked in ["previous-secret", "current-secret", "t1", "Libohan Test"] {
            assert!(!outcome.content.contains(leaked), "泄漏 {leaked}");
        }
        assert_eq!(classify(&outcome.findings, outcome.stats.unknown_url), "safe", "{:?}", outcome.findings);
        assert_eq!(std::fs::read(&prev).unwrap(), before_prev, "原始日志必须保持不变");
        assert_eq!(std::fs::read(&cur).unwrap(), before_cur, "原始日志必须保持不变");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scope_parser_rejects_history_scope() {
        assert_eq!(ExportScope::parse("current"), Some(ExportScope::Current));
        assert_eq!(
            ExportScope::parse("currentAndPrevious"),
            Some(ExportScope::CurrentAndPrevious)
        );
        assert_eq!(ExportScope::parse("all"), None);
        assert_eq!(ExportScope::parse(""), None);
    }

    #[test]
    fn suggested_name_matches_pattern() {
        let name = suggested_file_name();
        assert!(name.starts_with("AoE2ModManager_Diagnostics_Redacted_"), "{name}");
        assert!(name.ends_with(".log"), "{name}");
        assert_eq!(name.len(), "AoE2ModManager_Diagnostics_Redacted_".len() + 15 + 4);
    }

    // ---- R260：复制诊断信息前的统一脱敏 + 扫描 ----

    fn sanitize_export(text: &str) -> SanitizedText {
        sanitize_export_text(text, &paths())
    }

    #[test]
    fn copy_text_masks_proxy_credentials() {
        let out = sanitize_export(
            "proxy=https://alice:s3cr3t@proxy.local:8080 连接失败\nfallback http://u%40er:p%40ss@127.0.0.1:7897",
        );
        assert!(!out.text.contains("alice"), "{}", out.text);
        assert!(!out.text.contains("s3cr3t"), "{}", out.text);
        assert!(!out.text.contains("u%40er"), "URL 编码账号也必须消失：{}", out.text);
        assert!(!out.text.contains("p%40ss"), "{}", out.text);
        assert!(out.text.contains("proxy.local:8080"), "主机端口要保留便于排查：{}", out.text);
        assert_eq!(out.status, "safe", "{:?}", out.findings);
    }

    #[test]
    fn copy_text_masks_query_and_drops_fragment() {
        let out = sanitize_export(
            "GET https://api.example.com/cb?access_token=abc123&page=2#access_token=fragtoken",
        );
        assert!(!out.text.contains("abc123"), "{}", out.text);
        assert!(!out.text.contains("fragtoken"), "fragment 里的 token 必须消失：{}", out.text);
        assert_eq!(out.status, "safe", "{:?}", out.findings);

        // 非敏感参数在单独出现时必须保留（不受敏感参数掩码影响）
        let plain = sanitize_export("GET https://api.example.com/cb?page=2&lang=zh");
        assert!(plain.text.contains("page=2"), "{}", plain.text);
        assert!(plain.text.contains("lang=zh"), "{}", plain.text);
    }

    #[test]
    fn copy_text_masks_cookie_and_auth_headers() {
        let out = sanitize_export(
            "Cookie: sid=cookiesecret; Path=/; HttpOnly\n\
             Set-Cookie: other=setsecret; Secure\n\
             Authorization: Basic dXNlcjpwYXNz\n\
             Proxy-Authorization: Bearer proxytoken123\n",
        );
        for leaked in ["cookiesecret", "setsecret", "dXNlcjpwYXNz", "proxytoken123"] {
            assert!(!out.text.contains(leaked), "泄漏 {leaked}：{}", out.text);
        }
        assert!(out.text.contains("Authorization:"), "字段名保留：{}", out.text);
        assert_eq!(out.status, "safe", "{:?}", out.findings);
    }

    #[test]
    fn copy_text_masks_bearer_tokens() {
        let out = sanitize_export("请求失败: Bearer eyJhbGciOiJIUzI1NiJ9abc.def-ghi");
        assert!(!out.text.contains("eyJhbGciOiJIUzI1NiJ9abc"), "{}", out.text);
        assert_eq!(out.status, "safe", "{:?}", out.findings);
    }

    #[test]
    fn copy_text_masks_system_fields_not_only_log_body() {
        // 版式与前端拼出的 Prompt 一致：系统字段里的路径与用户名同样必须脱敏
        let raw = concat!(
            "版本: 0.6.5\n",
            "系统: windows x86_64 / Windows 10 Pro\n",
            "日志文件: C:\\Users\\Libohan Test\\AppData\\Local\\com.aoe2.modmanager\\logs\\aoe2mm-20261214-020000.log\n",
            "问题: Libohan Test 在 C:\\Users\\Libohan Test\\Desktop\\mods 里安装失败\n"
        );
        let out = sanitize_export(raw);
        assert!(!out.text.contains("Libohan Test"), "用户名必须消失：{}", out.text);
        assert!(
            out.text.contains("<LOG_DIR>") || out.text.contains("<LOCAL_APP_DATA>"),
            "日志路径必须换成占位符：{}",
            out.text
        );
        assert!(out.text.contains("版本: 0.6.5"), "非敏感字段保留：{}", out.text);
        assert!(out.text.contains("Windows 10 Pro"), "{}", out.text);
        assert_eq!(out.status, "safe", "{:?}", out.findings);
    }

    #[test]
    fn copy_text_masks_all_kinds_together() {
        let raw = concat!(
            "版本: 0.6.5\n",
            "日志文件: C:\\Users\\Libohan Test\\AppData\\Local\\aoe2mm.log\n",
            "proxy=http://alice:s3cr3t@127.0.0.1:7897\n",
            "GET https://api.example.com/x?token=qtoken123&page=1\n",
            "Cookie: sid=cookiesecret\n",
            "Authorization: Bearer bearertoken123\n",
            "Transport { password: Some(\"hunter2\") }\n",
            "用户 Libohan Test 反馈打不开\n"
        );
        let out = sanitize_export(raw);
        for leaked in [
            "Libohan Test",
            "alice",
            "s3cr3t",
            "qtoken123",
            "cookiesecret",
            "bearertoken123",
            "hunter2",
        ] {
            assert!(!out.text.contains(leaked), "泄漏 {leaked}：{}", out.text);
        }
        assert!(out.stats.total() >= 6, "统计应覆盖多处替换：{:?}", out.stats);
        assert_eq!(out.status, "safe", "{:?}", out.findings);
    }

    #[test]
    fn copy_text_without_sensitive_data_stays_safe_and_readable() {
        let raw = "版本: 0.6.5\n系统: windows x86_64\n日志文件: (未找到)\n问题: 安装后游戏里没有模组\n";
        let out = sanitize_export(raw);
        assert_eq!(out.text, raw, "无敏感内容时不应改动原文");
        assert_eq!(out.status, "safe", "{:?}", out.findings);
    }

    #[test]
    fn copy_text_masks_x_amz_security_token_instead_of_blocking() {
        // R263：`x-amz-security-token` 已补入脱敏侧，自动掩码后不应再仅因规则缺失 blocked。
        let out = sanitize_export("config: x-amz-security-token=abc123");
        assert!(!out.text.contains("abc123"), "该键已自动掩码：{}", out.text);
        assert_ne!(out.status, "blocked", "补齐规则后不应误判 blocked：{:?}", out.findings);
    }

    // ---- R261：secret / client_secret / session / apikey 可脱敏，不再误判 blocked ----

    #[test]
    fn copy_text_masks_secret_family_instead_of_blocking() {
        let out = sanitize_export(concat!(
            "secret=topsecret1\n",
            "client_secret=topsecret2\n",
            "clientSecret: \"topsecret3\"\n",
            "CLIENT_SECRET=topsecret4\n",
            "session=sess1\n",
            "apikey=key1\n",
            "API_KEY=key2\n"
        ));
        for leaked in ["topsecret1", "topsecret2", "topsecret3", "topsecret4", "sess1", "key1", "key2"]
        {
            assert!(!out.text.contains(leaked), "泄漏 {leaked}：{}", out.text);
        }
        assert_eq!(out.status, "safe", "补齐脱敏后不应再被判 blocked：{:?}", out.findings);
        assert!(out.stats.credentials >= 7, "{:?}", out.stats);
    }

    #[test]
    fn copy_text_masks_secret_family_in_json() {
        let out = sanitize_export(
            r#"{"client_secret": "jsonsecret", "apikey": "jsonkey", "session": "jsonsession", "note": "keep"}"#,
        );
        for leaked in ["jsonsecret", "jsonkey", "jsonsession"] {
            assert!(!out.text.contains(leaked), "泄漏 {leaked}：{}", out.text);
        }
        assert!(out.text.contains("\"note\": \"keep\""), "{}", out.text);
        assert_eq!(out.status, "safe", "{:?}", out.findings);
    }

    #[test]
    fn copy_text_keeps_similar_but_harmless_fields() {
        let raw = "session_count=3 secret_mode=on sessions=2 apikeys=0\n";
        let out = sanitize_export(raw);
        assert_eq!(out.text, raw, "相似字段名不得被误掩");
        assert_eq!(out.status, "safe", "{:?}", out.findings);
    }

    // ---- R261：URL 参数级脱敏，不再吞掉后续普通参数 ----

    fn url_once(url: &str) -> SanitizedText {
        sanitize_export(&format!("GET {url} -> 200"))
    }

    #[test]
    fn url_masks_only_the_sensitive_value_and_keeps_other_params() {
        for url in [
            // 敏感参数在第一个 / 中间 / 最后一个
            "https://example.com/api?access_token=abc123&page=2&limit=20",
            "https://example.com/api?page=2&access_token=abc123&limit=20",
            "https://example.com/api?page=2&limit=20&access_token=abc123",
        ] {
            let out = url_once(url);
            assert!(!out.text.contains("abc123"), "{url} 泄漏：{}", out.text);
            assert!(out.text.contains("page=2"), "{url} 丢了普通参数：{}", out.text);
            assert!(out.text.contains("limit=20"), "{url} 丢了普通参数：{}", out.text);
            assert!(out.text.contains("access_token=***"), "{url}：{}", out.text);
            assert_eq!(out.status, "safe", "{url}：{:?}", out.findings);
        }
    }

    #[test]
    fn url_handles_multiple_duplicate_and_alternating_params() {
        let out = url_once("https://example.com/api?token=aaa&page=1&api_key=bbb&limit=20&token=ccc");
        for leaked in ["aaa", "bbb", "ccc"] {
            assert!(!out.text.contains(leaked), "泄漏 {leaked}：{}", out.text);
        }
        assert!(out.text.contains("page=1"), "{}", out.text);
        assert!(out.text.contains("limit=20"), "{}", out.text);
        // 参数顺序保持原样
        let text = &out.text;
        let p1 = text.find("token=***").unwrap();
        let p2 = text.find("page=1").unwrap();
        let p3 = text.find("api_key=***").unwrap();
        let p4 = text.find("limit=20").unwrap();
        assert!(p1 < p2 && p2 < p3 && p3 < p4, "参数顺序被改动：{}", out.text);
    }

    #[test]
    fn url_handles_case_and_percent_encoded_keys() {
        for url in [
            "https://example.com/api?ACCESS_TOKEN=abc123&page=2",
            "https://example.com/api?access%5Ftoken=abc123&page=2",
        ] {
            let out = url_once(url);
            assert!(!out.text.contains("abc123"), "{url} 泄漏：{}", out.text);
            assert!(out.text.contains("page=2"), "{url}：{}", out.text);
        }
    }

    #[test]
    fn url_keeps_userinfo_rule_and_drops_fragment() {
        let out = url_once("https://alice:pw@example.com/x?token=abc123&page=2#frag=zzz");
        assert!(!out.text.contains("alice"), "{}", out.text);
        assert!(!out.text.contains("pw@"), "{}", out.text);
        assert!(!out.text.contains("abc123"), "{}", out.text);
        assert!(!out.text.contains("zzz"), "fragment 必须丢弃：{}", out.text);
        assert!(out.text.contains("example.com/x"), "{}", out.text);
        assert!(out.text.contains("page=2"), "{}", out.text);
    }

    #[test]
    fn malformed_url_falls_back_to_param_level_masking() {
        // 端口非法 → 解析器必然失败，必须走兜底而不是原样输出
        let out = url_once("https://alice:pw@example.com:badport/x?token=abc123&page=2&limit=20");
        assert!(!out.text.contains("alice"), "{}", out.text);
        assert!(!out.text.contains("abc123"), "{}", out.text);
        assert!(out.text.contains("page=2"), "兜底也要保住普通参数：{}", out.text);
        assert!(out.text.contains("limit=20"), "{}", out.text);
    }
}
