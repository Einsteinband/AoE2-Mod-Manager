//! 日志脱敏工具：唯一入口，所有模块在把「代理地址 / URL / 错误对象」写进日志前都必须经过这里。
//!
//! 为什么单独成模块：R254 审查发现代理凭据、完整响应头与错误对象 Debug 三条潜在泄露路径，
//! 分散在 net / session / webpage / translator / download / update 多处；各自实现脱敏迟早会漂移，
//! 因此集中成纯函数，方便单测覆盖特殊字符、URL 编码与 IPv6。
//!
//! 约定：
//! - 只处理**展示用字符串**，绝不改调用方持有的真实配置（代理连接仍用原始 URL）。
//! - 保留 scheme / host / port / path，去掉 userinfo、query 与 fragment；
//!   排查网络问题需要知道「连的是哪台机器」，不需要知道「用谁的账号连」。
//! - 解析失败时退回字符串级掩码，宁可多掩一层，也不能把凭据原样写进日志。

// 项目未直接依赖 url crate，统一从 tauri 的再导出取 `Url`（与 session/webpage 同一类型）。
use tauri::Url;

/// 日志里代表「已脱敏」的占位标记。
const MASK: &str = "[redacted]";

/// URL 脱敏：保留 `scheme://host[:port]/path`，去掉 userinfo、query 与 fragment，
/// 末尾固定追加 `[redacted]`（与历史日志格式保持一致，避免破坏既有排查习惯）。
pub fn redact_url(raw: &str) -> String {
    match Url::parse(raw) {
        Ok(mut parsed) => {
            // set_username/set_password 会按 URL 规范重新编码，天然处理 %xx 与特殊字符，
            // 不需要手工做字符串替换（手工替换在 `user:p@ss@host` 这类输入上必然出错）。
            if parsed.set_username("").is_ok() {
                let _ = parsed.set_password(None);
            }
            parsed.set_query(None);
            parsed.set_fragment(None);
            format!("{}{}", parsed.as_str(), MASK)
        }
        Err(_) => "[redacted-url]".to_string(),
    }
}

/// 代理地址脱敏：保留 `scheme://host[:port]`（若原始串带 path 也一并保留），
/// userinfo / query / fragment 一律抹掉。
/// 输入非法（例如少了 scheme 的 `user:pass@host:port`）时走字符串级掩码，绝不原样输出。
pub fn redact_proxy(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // 必须带 `://` 且解析出 host 才算合法代理地址：否则 `alice:s3cr3t@host:8080`
    // 会被当成 scheme=alice 的 URL，userinfo 反而原样输出。
    let parsed = if trimmed.contains("://") {
        Url::parse(trimmed).ok().filter(|u| u.has_host())
    } else {
        None
    };
    match parsed {
        Some(mut parsed) => {
            // 与 redact_url 同理：规范层清除 userinfo 才能正确处理 URL 编码的账号密码。
            if parsed.set_username("").is_ok() {
                let _ = parsed.set_password(None);
            }
            parsed.set_query(None);
            parsed.set_fragment(None);
            let mut out = parsed.to_string();
            // `http://127.0.0.1:7897` 会被序列化成带尾斜杠的形式，去掉以保持日志紧凑。
            if parsed.path() == "/" && !trimmed.ends_with('/') {
                while out.ends_with('/') {
                    out.pop();
                }
            }
            out
        }
        None => mask_userinfo_fallback(trimmed),
    }
}

/// 任意日志文本脱敏：掩掉文本中内嵌 URL 的 userinfo，以及 username/password 等字段值。
///
/// 用途是包裹错误对象的 `{:?}`：错误链里可能带 `Url { username: "...", password: Some("...") }`
/// 或直接拼进去的 `https://user:pass@host`，两条路径都要挡住。
pub fn redact_text(text: &str) -> String {
    redact_text_counted(text).text
}

/// 与 [`redact_text`] 结果完全一致，额外回报「实际掩掉了几处」。
///
/// R257 的诊断导出需要向用户展示脱敏统计；独立实现一套计数规则迟早会与脱敏行为漂移，
/// 因此计数直接由同一套掩码逻辑产生，不在调用方另做字符串扫描。
pub struct RedactedText {
    pub text: String,
    /// 内嵌 URL 里被抹掉的 userinfo 段数
    pub userinfo: usize,
    /// username / password / authorization 等敏感字段值被替换的处数
    pub credentials: usize,
}

pub fn redact_text_counted(text: &str) -> RedactedText {
    let (masked, userinfo) = mask_embedded_userinfo(text);
    let (masked, credentials) = mask_sensitive_fields(&masked);
    RedactedText {
        text: masked,
        userinfo,
        credentials,
    }
}

/// 错误对象 Display / Debug 这类**混合文本**专用脱敏：在 [`redact_text`] 基础上，
/// 再剥掉内嵌 URL 的 query 与 fragment。
///
/// 诊断导出（`diag_export`）有自己的按参数脱敏管线，因此普通 [`redact_text`]
/// 不动查询串；错误链里的 URL 不在那条管线上，这里单独兜住，避免 query / fragment
/// 明文写进磁盘日志。实际网络请求使用的原始 URL 不受影响，这里只处理展示文本。
pub fn redact_mixed_text(text: &str) -> String {
    let stripped = strip_embedded_url_query(text);
    redact_text(&stripped)
}

/// 剥掉混合文本中每个内嵌 URL 的 query 与 fragment（保留 scheme / host / port / path）。
///
/// 解析成功走 URL 规范层；解析失败退回字符串兜底：截到 `?` 或 `#` 为止。userinfo 已由
/// [`mask_embedded_userinfo`] 先行处理，这里不重复计数。
fn strip_embedded_url_query(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(rel) = text[cursor..].find("://") {
        let scheme_sep = cursor + rel;
        // 回退取完整 scheme 名（`http` / `https` / `steam` ...），供解析器识别。
        let mut scheme_start = scheme_sep;
        while scheme_start > 0 {
            let prev = text[..scheme_start].chars().next_back().unwrap();
            if prev.is_ascii_alphanumeric() || matches!(prev, '+' | '-' | '.') {
                scheme_start -= prev.len_utf8();
            } else {
                break;
            }
        }
        let authority_start = scheme_sep + 3;
        let tail = &text[authority_start..];
        let token_len = tail
            .find(|c: char| {
                matches!(
                    c,
                    ' ' | '\t' | '\n' | '\r' | '"' | '\'' | ')' | ',' | '}' | ']' | ';'
                )
            })
            .unwrap_or(tail.len());
        let candidate = &text[scheme_start..authority_start + token_len];
        out.push_str(&text[cursor..scheme_start]);
        match Url::parse(candidate) {
            Ok(mut url) => {
                url.set_query(None);
                url.set_fragment(None);
                out.push_str(url.as_str());
            }
            Err(_) => {
                let cut = candidate
                    .find('?')
                    .or_else(|| candidate.find('#'))
                    .unwrap_or(candidate.len());
                out.push_str(&candidate[..cut]);
            }
        }
        cursor = authority_start + token_len;
    }
    out.push_str(&text[cursor..]);
    out
}

/// 解析失败时的兜底：把 authority 段里 `@` 之前的 userinfo 换成 `***`。
fn mask_userinfo_fallback(raw: &str) -> String {
    let auth_start = match raw.find("://") {
        Some(index) => index + 3,
        None => 0,
    };
    let rest = &raw[auth_start..];
    let authority_len = rest
        .find(|c: char| matches!(c, '/' | '?' | '#'))
        .unwrap_or(rest.len());
    let authority = &rest[..authority_len];
    match authority.rfind('@') {
        Some(at) => {
            let absolute = auth_start + at;
            format!("{}***@{}", &raw[..auth_start], &raw[absolute + 1..])
        }
        None => raw.to_string(),
    }
}

/// 掩掉文本里每个 URL 的 userinfo（`://` 到 `@` 之间），并返回掩掉的段数。
fn mask_embedded_userinfo(text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut hits = 0usize;
    let mut cursor = 0usize;
    while let Some(rel) = text[cursor..].find("://") {
        let authority_start = cursor + rel + 3;
        out.push_str(&text[cursor..authority_start]);
        let tail = &text[authority_start..];
        let authority_len = tail
            .find(|c: char| {
                matches!(
                    c,
                    '/' | '?' | '#' | '"' | '\'' | ' ' | '\t' | '\n' | '\r' | ')' | ',' | '}' | ']'
                )
            })
            .unwrap_or(tail.len());
        let authority = &tail[..authority_len];
        match authority.rfind('@') {
            Some(at) => {
                hits += 1;
                out.push_str("***@");
                out.push_str(&authority[at + 1..]);
            }
            None => out.push_str(authority),
        }
        cursor = authority_start + authority_len;
    }
    out.push_str(&text[cursor..]);
    (out, hits)
}

/// Debug 结构体 / JSON / 配置文本里可能出现的敏感字段名（小写比较）。
///
/// R261 补齐：`secret` / `client_secret` / `session` / `apikey` 之前只有扫描侧识别，
/// 脱敏侧不覆盖，导致正常文本也会被判 blocked。这里同时覆盖下划线、连字符与驼峰三种写法，
/// 与 `diag_export` 的扫描清单保持同一口径（扫描侧只能加严，不能因为脱敏变宽而放松）。
///
/// R263 补齐：`token` / `pwd` / `signature` / `credential` / `credentials` /
/// `x-amz-security-token` / `bearer`；长键排在短键前面，避免短键在长键内部被先命中。
/// `code` 刻意不进清单：HTTP `code=200` 是正常状态值，若以后要识别需另走长度 / 熵阈值。
const SENSITIVE_FIELDS: [&str; 25] = [
    "username",
    "password",
    "access_token",
    "refresh_token",
    "id_token",
    "x-amz-security-token",
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "client_secret",
    "client-secret",
    "clientsecret",
    "api_key",
    "api-key",
    "apikey",
    "sessionid",
    "session",
    "secret",
    "credentials",
    "credential",
    "signature",
    "token",
    "pwd",
    "bearer",
];

/// 敏感字段名清单：供 R257 诊断导出的「二次扫描」复用同一份定义，避免两套规则漂移。
pub fn sensitive_field_names() -> &'static [&'static str] {
    &SENSITIVE_FIELDS
}

fn mask_sensitive_fields(text: &str) -> (String, usize) {
    let mut current = text.to_string();
    let mut hits = 0usize;
    for key in SENSITIVE_FIELDS {
        let (masked, count) = mask_key_value(&current, key);
        current = masked;
        hits += count;
    }
    (current, hits)
}

/// 把 `key: "value"` / `key = value` / `key: Some("value")` 的值换成 `***`，键名与分隔符保留。
/// 返回替换后的文本与实际替换次数。
fn mask_key_value(text: &str, key: &str) -> (String, usize) {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let mut hits = 0usize;
    loop {
        let Some(rel) = lower[cursor..].find(key) else {
            out.push_str(&text[cursor..]);
            break;
        };
        let start = cursor + rel;
        let after_key = start + key.len();
        // 词边界：避免 `my_username` 这类字段被误判成 `username`（误掩无害，但会丢诊断信息）。
        let boundary_ok = start == 0
            || !text[..start]
                .chars()
                .next_back()
                .map(|c| c.is_ascii_alphanumeric() || c == '_')
                .unwrap_or(false);
        if !boundary_ok {
            out.push_str(&text[cursor..after_key]);
            cursor = after_key;
            continue;
        }
        let mut probe = after_key;
        // 键名后面可能紧跟引号：JSON / 配置文本里是 `"client_secret": "x"`。
        // 与扫描侧（count_residual_credentials）跳过引号的口径一致，否则「扫得到、掩不到」。
        while probe < bytes.len() && matches!(bytes[probe], b' ' | b'\t' | b'"' | b'\'') {
            probe += 1;
        }
        let has_separator = probe < bytes.len() && matches!(bytes[probe], b':' | b'=');
        if !has_separator {
            out.push_str(&text[cursor..after_key]);
            cursor = after_key;
            continue;
        }
        // 键名 + 分隔符 + 紧随的空白原样输出。
        let mut value_start = probe + 1;
        while value_start < bytes.len() && matches!(bytes[value_start], b' ' | b'\t') {
            value_start += 1;
        }
        // R263：区分「URL 查询参数」与「普通键值文本」。
        // 查询参数里 `&` / `#` 是下一个参数 / fragment 的边界，必须在这里停住，
        // 否则 `access_token=***&page=2` 会把后面的普通参数一起吞掉（R261 过度脱敏）；
        // 普通文本里 `&` / `#` 属于凭据值本身（`password=a&b`、`password=a#b`），
        // 不能当成终止符留下半截凭据。判定口径与扫描侧 `?` / `&` 前缀一致。
        let in_query = text[..start]
            .chars()
            .next_back()
            .map(|c| c == '?' || c == '&')
            .unwrap_or(false);
        // 支持 Debug 里的 `Some("...")` 形态。
        let debug_wrapped = text[value_start..].starts_with("Some(");
        let payload_start = if debug_wrapped { value_start + 5 } else { value_start };
        let value_end = match bytes.get(payload_start) {
            Some(b'"') | Some(b'\'') => {
                let quote = bytes[payload_start];
                let mut end = payload_start + 1;
                while end < bytes.len() && bytes[end] != quote {
                    end += 1;
                }
                (end + 1).min(bytes.len())
            }
            _ => {
                let mut end = payload_start;
                let stops = |b: u8| {
                    matches!(
                        b,
                        b',' | b'}' | b')' | b' ' | b'\t' | b'\n' | b'\r' | b'"' | b'\''
                    ) || (in_query && matches!(b, b'&' | b'#'))
                };
                while end < bytes.len() && !stops(bytes[end]) {
                    end += 1;
                }
                end
            }
        };
        out.push_str(&text[cursor..payload_start]);
        out.push_str("***");
        hits += 1;
        cursor = value_end;
    }
    (out, hits)
}

#[cfg(test)]
mod tests {
    use super::{redact_mixed_text, redact_proxy, redact_text, redact_url};

    #[test]
    fn proxy_keeps_scheme_host_port() {
        assert_eq!(redact_proxy("http://127.0.0.1:7897"), "http://127.0.0.1:7897");
        assert_eq!(redact_proxy("http://proxy.local:8080"), "http://proxy.local:8080");
    }

    #[test]
    fn proxy_masks_plain_credentials() {
        let out = redact_proxy("http://alice:s3cr3t@127.0.0.1:7897");
        assert_eq!(out, "http://127.0.0.1:7897");
        assert!(!out.contains("alice"));
        assert!(!out.contains("s3cr3t"));
    }

    #[test]
    fn proxy_masks_urlencoded_credentials() {
        let out = redact_proxy("http://us%40er:p%40ss%3Aword@proxy.local:8080");
        assert!(out.contains("proxy.local:8080"), "主机端口必须保留：{out}");
        assert!(!out.contains("us%40er"), "编码后的用户名不能泄漏：{out}");
        assert!(!out.contains("p%40ss"), "编码后的密码不能泄漏：{out}");
    }

    #[test]
    fn proxy_keeps_ipv6_shape() {
        let out = redact_proxy("http://alice:s3cr3t@[::1]:7897");
        assert_eq!(out, "http://[::1]:7897");
    }

    #[test]
    fn proxy_fallback_masks_unparsable_credentials() {
        let out = redact_proxy("alice:s3cr3t@proxy.local:8080");
        assert!(!out.contains("alice"));
        assert!(!out.contains("s3cr3t"));
        assert!(out.contains("proxy.local:8080"));
    }

    #[test]
    fn password_with_at_sign_is_still_masked() {
        let out = redact_proxy("http://alice:p@ss!word@host:1234");
        assert!(!out.contains("p@ss"), "密码中的 @ 不能把脱敏截断：{out}");
        assert!(out.contains("host:1234") || out.contains("1234"), "端口必须保留：{out}");
    }

    #[test]
    fn url_removes_userinfo_query_fragment() {
        assert_eq!(
            redact_url("https://alice:s3cr3t@example.com/path?a=b#c"),
            "https://example.com/path[redacted]"
        );
        assert_eq!(redact_url("not-a-url"), "[redacted-url]");
    }

    #[test]
    fn text_masks_embedded_url_userinfo() {
        let out = redact_text("GET https://alice:s3cr3t@api.example.com/x failed");
        assert!(!out.contains("alice"), "{out}");
        assert!(!out.contains("s3cr3t"), "{out}");
        assert!(out.contains("api.example.com/x"), "主机与路径必须保留：{out}");
    }

    #[test]
    fn text_masks_debug_secret_fields() {
        let out = redact_text(
            "Transport { url: Some(Url { scheme: \"https\", username: \"alice\", password: Some(\"s3cr3t\") }) }",
        );
        assert!(!out.contains("alice"), "{out}");
        assert!(!out.contains("s3cr3t"), "{out}");
        assert!(out.contains("scheme: \"https\""), "非敏感字段应保留：{out}");
    }

    #[test]
    fn text_masks_authorization_headers_in_debug() {
        let out = redact_text("headers: Authorization: \"Bearer abc123\"");
        assert!(!out.contains("abc123"), "{out}");
        assert!(out.contains("Authorization"), "字段名保留便于定位：{out}");
    }

    #[test]
    fn counted_variant_reports_masked_places() {
        let counted = super::redact_text_counted(
            "https://alice:pw@example.com/x password: \"hunter2\"",
        );
        assert_eq!(counted.userinfo, 1);
        assert_eq!(counted.credentials, 1);
        assert!(!counted.text.contains("alice"), "{}", counted.text);
        assert!(!counted.text.contains("hunter2"), "{}", counted.text);
    }

    // ---- R261：secret / client_secret / session / apikey 补入脱敏侧 ----

    #[test]
    fn masks_secret_family_in_all_spellings() {
        let input = concat!(
            "secret=topsecret1 client_secret=topsecret2 clientSecret=topsecret3 ",
            "CLIENT_SECRET=topsecret4 client-secret=topsecret5 session=sess1 ",
            "sessionid=sess2 apikey=key1 api-key=key2 API_KEY=key3"
        );
        let out = redact_text(input);
        for leaked in [
            "topsecret1", "topsecret2", "topsecret3", "topsecret4", "topsecret5", "sess1",
            "sess2", "key1", "key2", "key3",
        ] {
            assert!(!out.contains(leaked), "泄漏 {leaked}：{out}");
        }
        // 字段名保留，方便定位错误
        assert!(out.contains("client_secret"), "{out}");
        assert!(out.contains("apikey"), "{out}");
    }

    #[test]
    fn does_not_mask_similar_field_names() {
        let input = "session_count=3 secret_mode=on sessions=2 secretive=yes";
        assert_eq!(redact_text(input), input);
    }

    #[test]
    fn masks_json_style_secret_fields() {
        let input = r#"{"client_secret": "abc123", "apikey": "def456", "note": "ok"}"#;
        let out = redact_text(input);
        assert!(!out.contains("abc123"), "{out}");
        assert!(!out.contains("def456"), "{out}");
        assert!(out.contains("\"note\": \"ok\""), "非敏感字段保留：{out}");
        assert!(out.contains("\"client_secret\""), "键名保留：{out}");
    }

    #[test]
    fn masked_value_stops_at_query_separator() {
        // 已经掩过的值后面跟着普通参数，不能把后面的参数一起吃掉（R261 过度脱敏）
        let out = redact_text("GET x?access_token=***&page=2&limit=20");
        assert!(out.contains("page=2"), "{out}");
        assert!(out.contains("limit=20"), "{out}");

        let out = redact_text("GET x?access_token=abc123&page=2&limit=20");
        assert!(!out.contains("abc123"), "{out}");
        assert!(out.contains("page=2"), "{out}");
        assert!(out.contains("limit=20"), "{out}");
    }

    // ---- R263：补齐裸字段 ----

    #[test]
    fn masks_new_sensitive_field_family() {
        let input = concat!(
            "token=tok1 pwd=pw1 signature=sig1 credential=cred1 credentials=cred2 ",
            "x-amz-security-token=amz1 bearer=br1 TOKEN=tok2 PWD=pw2 Signature=sig2"
        );
        let out = redact_text(input);
        for leaked in ["tok1", "pw1", "sig1", "cred1", "cred2", "amz1", "br1", "tok2", "pw2", "sig2"] {
            assert!(!out.contains(leaked), "泄漏 {leaked}：{out}");
        }
        // 键名保留，便于定位问题
        assert!(out.contains("token"), "{out}");
        assert!(out.contains("x-amz-security-token"), "{out}");
        assert!(out.contains("bearer"), "{out}");
    }

    #[test]
    fn does_not_mask_similar_names_or_http_code() {
        let input = concat!(
            "token_count=3 pwd_file=/tmp/x signature_set=on credential_id=5 ",
            "sessions=2 code=200 http_code=404"
        );
        assert_eq!(redact_text(input), input, "普通相似字段与状态码不得被误伤：{}", redact_text(input));
    }

    // ---- R263：非 URL 凭据中的 & / # 必须完整遮蔽 ----

    #[test]
    fn non_url_credential_value_with_ampersand_and_hash_is_fully_masked() {
        let out = redact_text("password=a&b note=keep password2=plain");
        assert!(!out.contains("a&b"), "凭据值里的 & 不能留下半截：{out}");
        assert!(!out.contains("b "), "{out}");
        assert!(out.contains("note=keep"), "无关字段保留：{out}");

        let out = redact_text("secret=a#b");
        assert!(!out.contains("a#b"), "凭据值里的 # 不能留下半截：{out}");
        assert!(!out.contains("#b"), "{out}");
    }

    #[test]
    fn url_query_credential_stops_at_ampersand() {
        // 无 scheme 的查询串走字段掩码路径：`?` 前缀判定为查询上下文，`&` 停在当前值边界。
        let out = redact_text("GET x?token=abc123&page=2");
        assert!(!out.contains("abc123"), "{out}");
        assert!(out.contains("page=2"), "普通查询参数保留：{out}");
    }

    #[test]
    fn embedded_url_in_mixed_text_strips_query_and_fragment() {
        let out = redact_mixed_text("Transport failed: https://api.example.com/x?token=abc123&lang=zh#top detail");
        assert!(!out.contains("abc123"), "{out}");
        assert!(!out.contains("lang=zh"), "混合文本里的查询参数不得明文落盘：{out}");
        assert!(!out.contains("#top"), "{out}");
        assert!(out.contains("api.example.com/x"), "主机与路径保留：{out}");
        assert!(out.contains("detail"), "{out}");
    }
}
