use serde::Serialize;
use serde_json::{json, Value};

use crate::user_err;

/// 在线模组列表项。
/// 字段名来自官网列表模板实际渲染用到的键（main.js 中的 _.each(items...) 模板），
/// 未确认的字段一律不解析、不臆造，原始 JSON 保留在 `raw` 里以便排查。
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct OnlineModSummary {
    pub mod_id: i64,
    pub title: String,
    pub creator: Option<String>,
    pub thumbnail: Option<String>,
    pub installs: Option<i64>,
    pub installs_truncated: bool,
    pub rating: Option<f64>,
    pub mod_status: Option<String>,
    pub user_installed: bool,
    pub user_downloaded: bool,
    pub update_available: bool,
    pub game_title_id: Option<i64>,
    /// 官方分类（`modTagIds` / `modTagNames` 一一对应），来自 `/api/v4/mods/Tags` 的 modTypeId
    pub tag_ids: Vec<i64>,
    pub tag_names: Vec<String>,
    /// 列表接口通常不带体积；若服务端带了 `modFileSize`（字节）则透传，否则由详情补
    pub file_size: Option<i64>,
    /// 发布时间（`/Find` 列表项顶层 `createDate`，ISO 字符串）。
    /// 与 `lastUpdate` 是不同字段；缺失 / 非法时保持 None，绝不回退到其他时间。
    pub create_date: Option<String>,
    pub raw: Value,
}

/// `/api/v4/mods/Tags` 的单项：官方分类字典（含所有游戏的标签，前端按 gameTitleId 过滤）
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ModTag {
    pub mod_type_id: i64,
    pub mod_type_name: String,
    pub game_title_id: Option<i64>,
}

impl ModTag {
    pub fn from_value(raw: &Value) -> Option<Self> {
        Some(Self {
            mod_type_id: pick_i64(raw, &["modTypeId", "modtypeid", "id"])?,
            mod_type_name: pick_str(raw, &["modTypeName", "modtypename", "name"])?,
            game_title_id: pick_i64(raw, &["gameTitleId", "gameId"]),
        })
    }
}

fn pick_value<'a>(raw: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    for key in keys {
        if let Some(v) = raw.get(*key) {
            if !v.is_null() {
                return Some(v);
            }
        }
    }
    None
}

pub fn pick_str(raw: &Value, keys: &[&str]) -> Option<String> {
    let v = pick_value(raw, keys)?;
    match v {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

pub fn pick_i64(raw: &Value, keys: &[&str]) -> Option<i64> {
    let v = pick_value(raw, keys)?;
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

pub fn pick_f64(raw: &Value, keys: &[&str]) -> Option<f64> {
    let v = pick_value(raw, keys)?;
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

pub fn pick_i64_vec(raw: &Value, keys: &[&str]) -> Vec<i64> {
    pick_value(raw, keys)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| match v {
                    Value::Number(n) => n.as_i64(),
                    Value::String(s) => s.trim().parse::<i64>().ok(),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn pick_str_vec(raw: &Value, keys: &[&str]) -> Vec<String> {
    pick_value(raw, keys)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| match v {
                    Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn pick_bool_opt(raw: &Value, keys: &[&str]) -> Option<bool> {
    match pick_value(raw, keys) {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::Number(n)) => Some(n.as_i64().unwrap_or(0) != 0),
        Some(Value::String(s)) => {
            let lower = s.to_lowercase();
            if matches!(lower.as_str(), "true" | "1" | "yes") {
                Some(true)
            } else if matches!(lower.as_str(), "false" | "0" | "no") {
                Some(false)
            } else {
                None
            }
        }
        _ => None,
    }
}

pub fn pick_bool(raw: &Value, keys: &[&str]) -> bool {
    pick_bool_opt(raw, keys).unwrap_or(false)
}

/// 官方列表模板实际用的键（已从 www.ageofempires.com 的 main.js 验证）：
/// `<%= item.modName %>`（标题）、`item.creatorName`、`item.thumbnail`、`item.installs`、
/// `item.installsTruncated`、`item.modStatus`、`item.userInstalled`、`item.updateAvailable`。
/// 厂商把标题叫 `modName` 而不是 `title`，这就是之前全显示“(未命名模组)”的原因。
impl OnlineModSummary {
    pub fn from_value(raw: &Value) -> Option<Self> {
        let mod_id = pick_i64(raw, &["modId", "modid", "id"])?;
        let title = pick_str(raw, &["modName", "title", "name"])
            .unwrap_or_else(|| format!("(未命名模组 #{mod_id})"));
        Some(Self {
            mod_id,
            title,
            creator: pick_str(raw, &["creatorName", "creator", "userName", "author"]),
            thumbnail: pick_str(raw, &["thumbnail", "thumbnailUrl", "image"])
                .filter(|url| !is_placeholder_thumbnail(url)),
            installs: pick_i64(raw, &["installs", "downloadCount"]),
            installs_truncated: pick_bool(raw, &["installsTruncated"]),
            rating: pick_f64(raw, &["rating", "avgRating"]),
            mod_status: pick_str(raw, &["modStatus", "status"]),
            user_installed: pick_bool(raw, &["userInstalled"]),
            user_downloaded: pick_bool(raw, &["userDownloaded"]),
            update_available: pick_bool(raw, &["updateAvailable"]),
            game_title_id: pick_i64(raw, &["gameTitleId", "gameId"]),
            tag_ids: pick_i64_vec(raw, &["modTagIds", "modTagId", "tags"]),
            tag_names: pick_str_vec(raw, &["modTagNames", "modTagName"]),
            file_size: pick_i64(raw, &["modFileSize", "fileSize", "size"]),
            create_date: pick_str(raw, &["createDate"]),
            raw: raw.clone(),
        })
    }
}

/// 官方占位图形如 `https://cdn.ageofempires.com/aoe/mods/thumb_`，
/// 官网模板判断无封面的方式就是对比这个字符串（见 main.js 里 length 为 1 的那个 `thumb_`）
fn is_placeholder_thumbnail(url: &str) -> bool {
    let lower = url.trim().trim_end_matches('/').to_ascii_lowercase();
    lower.ends_with("thumb_") || lower.is_empty()
}

/// 从官方 Detail 原始 JSON 提取封面地址。
/// Detail 模板使用 `imageUrls[].imageThumbnail`；同时保留列表兼容键作为兜底。
pub fn detail_cover_url(raw: &Value) -> Option<String> {
    if let Some(items) = raw.get("imageUrls").and_then(|v| v.as_array()) {
        for item in items {
            let keys = ["imageThumbnail", "thumbnail", "imageName", "imageUrl", "url"];
            if let Some(url) = pick_str(item, &keys) {
                if !is_placeholder_thumbnail(&url) {
                    return Some(url);
                }
            }
        }
    }

    let direct_keys = ["thumbnail", "thumbnailUrl", "image", "modIcon", "imageUrl"];
    if let Some(url) = pick_str(raw, &direct_keys) {
        if !is_placeholder_thumbnail(&url) {
            return Some(url);
        }
    }

    None
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FindResult {
    pub total_count: Option<i64>,
    /// 官方 `isLoggedOn` 的值；字段缺失时固定为 false，必须同时看 `is_logged_on_known`
    pub is_logged_on: bool,
    /// `isLoggedOn` 是否真实存在且可解析。缺失/非法 ≠ 官方确认未登录
    pub is_logged_on_known: bool,
    pub items: Vec<OnlineModSummary>,
    /// 服务端返回的非零 `errorCode`；只作诊断，不直接决定列表是否可用
    pub server_code: Option<i64>,
    /// 数据结构完整、条目全部可解析、且分页校验通过后，非零 code 仍被接受
    pub data_accepted_despite_code: bool,
    /// 服务端在未抛错但返回 errorCode 时给出的原始提示
    pub server_message: Option<String>,
}

impl FindResult {
    /// `/Find` 的统一解析：
    /// - `modList` 必须存在且为数组，每个条目都必须可解析（不允许静默丢弃半页）；
    /// - 非零 `errorCode` 在结构完整、分页校验通过时可放行；`-1` 允许显式空页，
    ///   其他非零 code 的空页仍拒绝；`server_code` 始终保留诊断；
    /// - 缺 `totalCount` / 负数 / 分页矛盾由 `validate_page` 拒绝。
    ///
    /// 之前把任何缺 `modList` 的响应当成空数组，导致第 89 轮的高位 `start=41084/41143`
    /// 空响应被写进缓存、并在前端显示成“刷新成功”。空数组只能来自官方**明确返回**
    /// `modList: []`，不能来自字段缺失或错误负载。
    pub fn from_value(value: &Value) -> Result<Self, String> {
        if !value.is_object() {
            return Err(user_err("online.findInvalidPayload", json!({
                "preview": value.to_string().chars().take(160).collect::<String>(),
            })));
        }

        let code = pick_i64(value, &["errorCode", "error_code"]);
        let message = pick_str(value, &["errorMessage", "message"]);
        let rejected = |code: i64| -> String {
            if message.as_deref().map(str::trim).unwrap_or("").is_empty() {
                user_err("online.findServiceRejectedNoMessage", json!({ "code": code }))
            } else {
                user_err("online.findServiceRejected", json!({
                    "code": code,
                    "message": message.clone().unwrap_or_default(),
                }))
            }
        };

        let list = match value.get("modList") {
            Some(list) => list,
            None => {
                if let Some(code) = code.filter(|code| *code != 0) {
                    return Err(rejected(code));
                }
                return Err(user_err("online.findMissingList", json!({
                    "message": message.unwrap_or_default(),
                })));
            }
        };
        let arr = list.as_array().ok_or_else(|| {
            user_err("online.findInvalidList", json!({ "preview": list.to_string().chars().take(120).collect::<String>() }))
        })?;

        // 严格逐条解析：有一条坏数据就拒绝整页，不能 filter_map 后把残页伪装成完整页。
        let mut items = Vec::with_capacity(arr.len());
        for (index, raw) in arr.iter().enumerate() {
            let item = OnlineModSummary::from_value(raw).ok_or_else(|| {
                user_err("online.findInvalidItem", json!({
                    "count": arr.len(),
                    "index": index,
                }))
            })?;
            items.push(item);
        }

        // 非零 code + 空列表：`-1` 是已证实的“带数据也出现的软状态码”，
        // 显式空数组 + total=0 可进入分页校验后按合法空结果处理；
        // 其他非零 code 无法证明是合法空结果，仍按业务拒绝。
        if arr.is_empty() {
            if let Some(code) = code.filter(|code| *code != 0 && *code != -1) {
                return Err(rejected(code));
            }
        }

        let is_logged_on = pick_bool_opt(value, &["isLoggedOn"]);
        Ok(Self {
            total_count: pick_i64(value, &["totalCount"]),
            is_logged_on: is_logged_on.unwrap_or(false),
            is_logged_on_known: is_logged_on.is_some(),
            items,
            server_code: code,
            // 非零 code 的“软状态”被接受：有效页，或 -1 + 显式空页（后续仍由 validate_page 管 total）
            data_accepted_despite_code: code
                .map(|code| code != 0 && (code == -1 || !arr.is_empty()))
                .unwrap_or(false),
            server_message: message,
        })
    }

    /// `/Find` 诊断摘要：只输出顶层字段名、类型和计数，不输出完整 body / Cookie。
    ///
    /// 用途：第 91 轮 `errorCode=-1` 只有 message 空串，现有日志无法判断
    /// `modList` 是否存在、totalCount 是否为空。失败时必须能凭这一行区分
    /// 「官方业务错误」「缺字段」「空响应」。
    pub fn diagnose_payload(value: &Value) -> String {
        let obj = value.as_object();
        let top_keys: Vec<&str> = obj
            .map(|o| o.keys().take(12).map(String::as_str).collect())
            .unwrap_or_default();
        let mod_list = value.get("modList");
        let mod_list_type = match mod_list {
            Some(Value::Array(_)) => "array",
            Some(Value::Null) => "null",
            Some(_) => "other",
            None => "missing",
        };
        let mod_list_len = mod_list.and_then(Value::as_array).map(Vec::len);
        let message_len = pick_str(value, &["errorMessage", "message"]).map(|m| m.chars().count());
        format!(
            "body_kind={} top_keys={:?} errorCode={:?} errorMessage_len={:?} modList={}({:?}) totalCount={:?} isLoggedOn={:?} bytes={}",
            if value.is_object() { "object" } else { "non-object" },
            top_keys,
            pick_i64(value, &["errorCode", "error_code"]),
            message_len,
            mod_list_type,
            mod_list_len,
            value.get("totalCount"),
            value.get("isLoggedOn"),
            value.to_string().len()
        )
    }

    /// `/Installed` 的宽松解析：保留旧的空响应兼容（未订阅时可能 200 + 空 body）。
    pub fn from_value_lenient(value: &Value) -> Self {
        if value.is_null() || value.as_object().map(|o| o.is_empty()).unwrap_or(false) {
            return Self {
                total_count: Some(0),
                is_logged_on: false,
                is_logged_on_known: false,
                items: Vec::new(),
                server_code: None,
                data_accepted_despite_code: false,
                server_message: None,
            };
        }
        Self::from_value(value).unwrap_or_else(|message| Self {
            total_count: None,
            is_logged_on: false,
            is_logged_on_known: false,
            items: Vec::new(),
            server_code: None,
            data_accepted_despite_code: false,
            server_message: Some(message),
        })
    }

    /// 页数据一致性校验（服务端返回 200 但内容不可信时拒绝写缓存 / 拒绝当成功）。
    pub fn validate_page(&self, start: i64, count: i64) -> Result<(), String> {
        if start < 1 || count < 1 {
            return Err(user_err("online.findInconsistentPage", json!({
                "start": start, "count": count, "total": self.total_count.unwrap_or(-1), "items": self.items.len(),
            })));
        }
        let total = self.total_count.ok_or_else(|| {
            user_err("online.findMissingTotal", json!({ "start": start, "count": count }))
        })?;
        if total < 0 {
            return Err(user_err("online.findInconsistentPage", json!({
                "start": start, "count": count, "total": total, "items": self.items.len(),
            })));
        }
        if self.items.len() > count as usize {
            return Err(user_err("online.findInconsistentPage", json!({
                "start": start, "count": count, "total": total, "items": self.items.len(),
            })));
        }
        if self.items.is_empty() {
            if total == 0 {
                return Ok(());
            }
            return Err(user_err("online.findInconsistentPage", json!({
                "start": start, "count": count, "total": total, "items": 0,
            })));
        }
        if total == 0 || start > total {
            return Err(user_err("online.findInconsistentPage", json!({
                "start": start, "count": count, "total": total, "items": self.items.len(),
            })));
        }
        // start + 实际条目数 - 1 不得超过官方总数；最后一页不足 count 是合法的。
        let last_index = start + self.items.len() as i64 - 1;
        if last_index > total {
            return Err(user_err("online.findInconsistentPage", json!({
                "start": start, "count": count, "total": total, "items": self.items.len(),
            })));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(extra: Value) -> Value {
        let mut base = json!({
            "modId": 409484,
            "modName": "Legacy Ensemble Studios Maps",
            "creatorName": "AoE Official",
            "thumbnail": "https://cdn.ageofempires.com/aoe/mods/409484.jpg",
            "installs": 2215000,
            "installsTruncated": true,
            "modStatus": "Published",
            "userInstalled": true,
            "gameTitleId": 2
        });
        if let (Some(obj), Value::Object(next)) = (base.as_object_mut(), extra) {
            for (k, v) in next {
                obj.insert(k, v);
            }
        }
        base
    }

    #[test]
    fn title_comes_from_mod_name() {
        let parsed = OnlineModSummary::from_value(&item(json!({}))).unwrap();
        assert_eq!(parsed.title, "Legacy Ensemble Studios Maps");
        assert_eq!(parsed.creator.as_deref(), Some("AoE Official"));
        assert_eq!(parsed.installs, Some(2_215_000));
        assert!(parsed.installs_truncated);
        assert!(parsed.user_installed);
    }

    #[test]
    fn title_falls_back_to_title_then_placeholder() {
        let parsed = OnlineModSummary::from_value(&json!({"modId": 7, "title": "Old Field Name"})).unwrap();
        assert_eq!(parsed.title, "Old Field Name");

        let parsed = OnlineModSummary::from_value(&json!({"modId": 8})).unwrap();
        assert_eq!(parsed.title, "(未命名模组 #8)");
    }

    #[test]
    fn tags_and_size_are_parsed() {
        let parsed = OnlineModSummary::from_value(&item(json!({
            "modTagIds": [15, 22],
            "modTagNames": ["Random Maps", "User Interface"],
            "modFileSize": 1048576
        })))
        .unwrap();
        assert_eq!(parsed.tag_ids, vec![15, 22]);
        assert_eq!(parsed.tag_names, vec!["Random Maps", "User Interface"]);
        assert_eq!(parsed.file_size, Some(1_048_576));
    }

    #[test]
    fn tags_default_to_empty_when_absent() {
        let parsed = OnlineModSummary::from_value(&item(json!({}))).unwrap();
        assert!(parsed.tag_ids.is_empty());
        assert!(parsed.tag_names.is_empty());
        assert_eq!(parsed.file_size, None);
    }

    #[test]
    fn mod_tag_parses_from_tags_payload() {
        let tag = ModTag::from_value(&json!({
            "modTypeId": 15,
            "modTypeName": "Random Maps",
            "gameTitleId": 2
        }))
        .unwrap();
        assert_eq!(tag.mod_type_id, 15);
        assert_eq!(tag.mod_type_name, "Random Maps");
        assert_eq!(tag.game_title_id, Some(2));
        assert!(ModTag::from_value(&json!({ "modTypeName": "缺 id" })).is_none());
    }

    #[test]
    fn placeholder_thumbnail_is_dropped() {
        let parsed = OnlineModSummary::from_value(&item(json!({ "thumbnail": "https://cdn.ageofempires.com/aoe/mods/thumb_" })))
            .unwrap();
        assert_eq!(parsed.thumbnail, None);
    }

    #[test]
    fn find_result_rejects_missing_mod_list() {
        let err = FindResult::from_value(&json!({ "totalCount": 41451 })).unwrap_err();
        assert!(err.starts_with("aoe2mm:err:online.findMissingList"));
        assert!(FindResult::from_value(&json!({ "foo": 1 })).is_err());
        assert!(FindResult::from_value(&json!([])).is_err());
    }

    #[test]
    fn find_result_rejects_error_code_and_invalid_items() {
        let err = FindResult::from_value(&json!({
            "errorCode": 2,
            "errorMessage": "denied",
            "modList": []
        }))
        .unwrap_err();
        assert!(err.starts_with("aoe2mm:err:online.findServiceRejected"));

        let err = FindResult::from_value(&json!({ "errorCode": -1, "errorMessage": "" })).unwrap_err();
        assert!(err.starts_with("aoe2mm:err:online.findServiceRejectedNoMessage"));

        let err = FindResult::from_value(&json!({ "modList": [{"title": "no id"}] })).unwrap_err();
        assert!(err.starts_with("aoe2mm:err:online.findInvalidItem"));

        let err = FindResult::from_value(&json!({
            "errorCode": -1,
            "modList": {},
            "totalCount": 41451
        }))
        .unwrap_err();
        assert!(err.starts_with("aoe2mm:err:online.findInvalidList"));
    }

    #[test]
    fn find_result_accepts_nonzero_code_with_valid_page_data() {
        let items: Vec<Value> = (0..24)
            .map(|i| item(json!({ "modId": 409484 + i })))
            .collect();
        let parsed = FindResult::from_value(&json!({
            "errorCode": -1,
            "errorMessage": null,
            "modList": items,
            "totalCount": 41451,
            "isLoggedOn": false
        }))
        .unwrap();

        assert_eq!(parsed.items.len(), 24);
        assert_eq!(parsed.total_count, Some(41451));
        assert_eq!(parsed.server_code, Some(-1));
        assert!(parsed.data_accepted_despite_code);
        assert!(parsed.is_logged_on_known);
        assert!(!parsed.is_logged_on);
        parsed.validate_page(1, 24).unwrap();
    }

    #[test]
    fn find_result_accepts_zero_code_with_valid_page_data() {
        let parsed = FindResult::from_value(&json!({
            "errorCode": 0,
            "modList": [item(json!({}))],
            "totalCount": 1
        }))
        .unwrap();
        assert_eq!(parsed.items.len(), 1);
        assert_eq!(parsed.server_code, Some(0));
        assert!(!parsed.data_accepted_despite_code);
    }

    #[test]
    fn find_result_treats_minus_one_empty_page_as_legal_empty_result() {
        let parsed = FindResult::from_value(&json!({
            "errorCode": -1,
            "modList": [],
            "totalCount": 0,
            "isLoggedOn": false
        }))
        .unwrap();
        assert!(parsed.items.is_empty());
        assert_eq!(parsed.server_code, Some(-1));
        assert!(parsed.data_accepted_despite_code);
        parsed.validate_page(1, 24).unwrap();
    }

    #[test]
    fn find_result_rejects_nonzero_code_with_empty_or_partial_data() {
        let err = FindResult::from_value(&json!({
            "errorCode": 2,
            "modList": [],
            "totalCount": 0
        }))
        .unwrap_err();
        assert!(err.starts_with("aoe2mm:err:online.findServiceRejectedNoMessage"));

        let mut partial = Vec::new();
        partial.push(item(json!({})));
        partial.push(json!({ "title": "no id" }));
        let err = FindResult::from_value(&json!({
            "errorCode": -1,
            "modList": partial,
            "totalCount": 41451
        }))
        .unwrap_err();
        assert!(err.starts_with("aoe2mm:err:online.findInvalidItem"));
    }

    #[test]
    fn find_result_tracks_whether_login_flag_was_present() {
        let parsed = FindResult::from_value(&json!({
            "modList": [item(json!({}))],
            "totalCount": 1
        }))
        .unwrap();
        assert!(!parsed.is_logged_on);
        assert!(!parsed.is_logged_on_known);

        let parsed = FindResult::from_value(&json!({
            "modList": [item(json!({}))],
            "totalCount": 1,
            "isLoggedOn": false
        }))
        .unwrap();
        assert!(!parsed.is_logged_on);
        assert!(parsed.is_logged_on_known);
    }

    #[test]
    fn find_page_validation_rejects_negative_total_and_overrun() {
        let negative = FindResult::from_value(&json!({
            "modList": [item(json!({}))],
            "totalCount": -1
        }))
        .unwrap();
        assert!(negative.validate_page(1, 24).is_err());

        let overrun = FindResult::from_value(&json!({
            "modList": [item(json!({ "modId": 1 })), item(json!({ "modId": 2 }))],
            "totalCount": 2
        }))
        .unwrap();
        assert!(overrun.validate_page(2, 24).is_err());
    }

    #[test]
    fn find_payload_diagnostics_do_not_leak_message_or_body() {
        let summary = FindResult::diagnose_payload(&json!({
            "errorCode": -1,
            "errorMessage": "secret-ish text",
            "modList": [],
            "totalCount": 41451,
            "isLoggedOn": false
        }));
        assert!(summary.contains("errorCode=Some(-1)"));
        assert!(summary.contains("modList=array(Some(0))"));
        assert!(summary.contains("errorMessage_len=Some(15)"));
        assert!(!summary.contains("secret-ish text"));
    }

    #[test]
    fn find_result_accepts_explicit_empty_list() {
        let parsed = FindResult::from_value(&json!({
            "modList": [],
            "totalCount": 0,
            "isLoggedOn": true
        }))
        .unwrap();
        assert!(parsed.items.is_empty());
        assert_eq!(parsed.total_count, Some(0));
        parsed.validate_page(1, 24).unwrap();
    }

    #[test]
    fn find_result_page_validation_rejects_inconsistent_empty() {
        let parsed = FindResult::from_value(&json!({
            "modList": [],
            "totalCount": 41451
        }))
        .unwrap();
        let err = parsed.validate_page(41084, 24).unwrap_err();
        assert!(err.starts_with("aoe2mm:err:online.findInconsistentPage"));

        let missing = FindResult::from_value(&json!({ "modList": [] })).unwrap();
        assert!(missing.validate_page(1, 24).is_err());
    }

    #[test]
    fn find_result_page_validation_rejects_past_end_and_bad_start() {
        let parsed = FindResult::from_value(&json!({
            "modList": [{"modId": 1, "modName": "x"}],
            "totalCount": 2
        }))
        .unwrap();
        assert!(parsed.validate_page(3, 24).is_err());
        assert!(parsed.validate_page(1, 24).is_ok());
        assert!(parsed.validate_page(0, 24).is_err());
    }


    #[test]
    fn detail_cover_prefers_image_thumbnail_then_direct_key() {
        let detail = json!({
            "thumbnail": "https://cdn.example/list.jpg",
            "imageUrls": [{
                "imageThumbnail": "https://cdn.example/detail-thumb.webp",
                "imageName": "https://cdn.example/detail-full.png"
            }]
        });
        assert_eq!(
            detail_cover_url(&detail).as_deref(),
            Some("https://cdn.example/detail-thumb.webp")
        );

        let fallback = json!({ "thumbnailUrl": "https://cdn.example/fallback.jpg" });
        assert_eq!(
            detail_cover_url(&fallback).as_deref(),
            Some("https://cdn.example/fallback.jpg")
        );
    }

    #[test]
    fn detail_cover_drops_placeholder_and_missing_url() {
        let detail = json!({
            "thumbnail": "https://cdn.ageofempires.com/aoe/mods/thumb_",
            "imageUrls": [{ "imageThumbnail": null, "imageName": "https://cdn.example/full.png" }]
        });
        assert_eq!(
            detail_cover_url(&detail).as_deref(),
            Some("https://cdn.example/full.png")
        );

        assert_eq!(detail_cover_url(&json!({})), None);
    }
}
