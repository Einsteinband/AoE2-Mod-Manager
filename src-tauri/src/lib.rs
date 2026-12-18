use std::fs;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use tauri::{Emitter, Manager, Theme};
use tauri_plugin_window_state::{AppHandleExt, WindowExt};

use serde_json::json;

// R239：单文件原子写入（临时文件 → fsync → rename），供预设与元数据共用
mod atomic;
mod cache;
mod data_dir;
mod download;
mod download_queue;
mod images;
mod install;
// R189：安装类型识别（NSIS 安装版 / Portable / unknown），供自动更新的安全闸门使用
mod install_kind;
mod import;
// R256：日志脱敏统一入口（代理地址 / URL / 错误对象 Debug）
mod log_safe;
// R257：诊断日志安全导出（独立脱敏副本，不改动原始日志）
mod diag_export;
mod metadata;
mod models;
mod modupdate;
mod net;
mod presets;
mod pending_registry;
mod online;
mod online_index;
mod scan;
mod secure;
mod settings;
mod translator;
mod update;
// R189：更新后端的类型与任务状态位（本轮只有结构，不下载 / 不安装）
mod update_backend;
// R190：应用内更新核心链路（检查 / 下载 / 验签 / 安装）
mod update_flow;
mod user_data;

use online::api::ApiClient;
use online::ApiFailure;

/// 数据与缓存总目录的统一入口（图片/在线数据/索引/译文/收藏/预设/队列/会话凭证）
pub use data_dir::data_root;

/// 生成 `aoe2mm:err:<code>[:<json>]` 格式的用户可见错误串。
///
/// 前端 `src/format.ts#translateBackendMessage` 识别此前缀后，按
/// `backendErrors.code.<code>` 查三语文案，`json` 里的字段用 `{name}` 占位符注入。
/// params 为空对象时省略 `:<json>` 段，与历史 `aoe2mm:err:account.notLoggedIn` 兼容。
pub fn user_err(code: &str, params: serde_json::Value) -> String {
    let is_empty = params
        .as_object()
        .map(|o| o.is_empty())
        .unwrap_or(params.is_null());
    if is_empty {
        format!("aoe2mm:err:{code}")
    } else {
        format!("aoe2mm:err:{code}:{}", params)
    }
}

fn settings_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    settings::path_for(app)
}

fn mod_root(app: &tauri::AppHandle) -> Result<PathBuf, ApiFailure> {
    let path = settings_path(app)
        .ok()
        .map(|p| settings::load(&p))
        .and_then(|s| s.mod_root)
        .ok_or_else(|| {
            ApiFailure::new(
                "no_root",
                user_err("lib.modRootNotSet", json!({})),
                None,
            )
        })?;
    Ok(PathBuf::from(path))
}

fn client(app: &tauri::AppHandle, allow_cache: bool) -> Result<ApiClient, ApiFailure> {
    // v0.4.9：probe_session 失败的 e 已经是 aoe2mm:err 错误码协议字符串，
    // 直接塞进 ApiFailure.message，前端 translateBackendMessage 自动按 i18n 三语展示。
    // 保留 probe 来源（webview 实时 / cache DPAPI），仅用于 /Installed 诊断日志标记。
    // allow_cache=false（手动登录重认证）时禁止回退 DPAPI 旧缓存，避免旧会话冒充新登录。
    let probe = online::session::probe_session(app, allow_cache).map_err(|e| {
        ApiFailure::new("unauthenticated", e, Some(401))
    })?;
    let cookie = probe.header;
    let cookie_source = probe.source.as_str();

    // 代理统一由 net 模块决定：手动 > 系统注册表 > 环境变量 > 直连
    let settings = settings::load_for_app(app);
    let resolved = net::resolve(&net::NetConfig::from_settings(&settings))
        .map_err(|e| ApiFailure::new("network", user_err("net.configInvalid", json!({ "error": e.to_string() })), None))?;
    let proxy = net::ureq_proxy(&resolved).map_err(|e| ApiFailure::new("network", e, None))?;

    Ok(ApiClient::new(cookie, proxy).with_cookie_source(cookie_source))
}

// ---------------- 本地扫描（阶段一，保持行为不变） ----------------

#[tauri::command]
fn get_settings(app: tauri::AppHandle) -> models::Settings {
    match settings_path(&app) {
        Ok(path) => {
            let mut current = settings::load(&path);
            // v2.4：老 settings.json 里的扁平排版字段一次性搬进 reader_*，
            // 顺手把迁移结果写回（写盘失败不影响本次读取，迁移本身可重复执行）。
            if current.migrate_legacy_typography() {
                let _ = settings::save(&path, &current);
            }
            current
        }
        Err(_) => models::Settings::default(),
    }
}

/// 保存界面语言；具体有哪些语言由前端 src/i18n/locales/ 目录决定，
/// 后端只校验格式（2-5 位英文字母），新增语言不需要改 Rust。
#[tauri::command]
fn set_locale(app: tauri::AppHandle, locale: String) -> Result<String, String> {
    let normalized = locale.trim().to_lowercase();
    if !normalized.is_empty() {
        let valid_len = (2..=5).contains(&normalized.len());
        let ascii_alpha = normalized.chars().all(|c| c.is_ascii_alphabetic());
        if !valid_len || !ascii_alpha {
            return Err(user_err("lib.unsupportedLocale", json!({ "locale": locale })));
        }
    }
    let path = settings_path(&app)?;
    let mut current = settings::load(&path);
    current.locale = normalized.clone();
    settings::save(&path, &current)?;
    Ok(normalized)
}

// ---------------- v0.4：软件更新检测（GitHub Releases） ----------------

/// 当前版本号（编译期常量；前端「关于」页与更新提示都用它，避免前端硬编码）
#[tauri::command]
fn app_version() -> String {
    update::current_version()
}

/// 检查更新：代理链路与在线接口保持一致（手动 > 系统 > 环境变量 > 直连），
/// 因此用户设了手动代理时 GitHub 也能通；请求本身匿名，不需要登录态。
#[tauri::command]
async fn check_update(app: tauri::AppHandle) -> Result<update::UpdateInfo, String> {
    let settings = settings::load_for_app(&app);
    let resolved = net::resolve(&net::NetConfig::from_settings(&settings))
        .map_err(|e| user_err("net.configInvalid", json!({ "error": e.to_string() })))?;
    let proxy_url = resolved.proxy_url.clone().unwrap_or_default();
    let proxy = net::ureq_proxy(&resolved).map_err(move |e| user_err("net.proxyClientRejected", json!({ "url": proxy_url, "error": e.to_string() })))?;

    tauri::async_runtime::spawn_blocking(move || update::fetch_latest(proxy))
        .await
        .map_err(|e| user_err("lib.updateThreadFailed", json!({ "error": e.to_string() })))?
}

/// 启动静默检查：24 小时内已自动查过就直接跳过（不发请求、不打日志）。
/// 手动「检查更新」仍走 check_update，不受时间锁限制。
#[tauri::command]
async fn check_update_auto(app: tauri::AppHandle) -> Result<Option<update::UpdateInfo>, String> {
    let settings = settings::load_for_app(&app);
    let resolved = net::resolve(&net::NetConfig::from_settings(&settings))
        .map_err(|e| user_err("net.configInvalid", json!({ "error": e.to_string() })))?;
    let proxy_url = resolved.proxy_url.clone().unwrap_or_default();
    let proxy = net::ureq_proxy(&resolved).map_err(move |e| user_err("net.proxyClientRejected", json!({ "url": proxy_url, "error": e.to_string() })))?;

    tauri::async_runtime::spawn_blocking(move || update::fetch_latest_auto(&app, proxy))
        .await
        .map_err(|e| user_err("lib.updateThreadFailed", json!({ "error": e.to_string() })))?
}

/// 当前安装类型（NSIS 安装版 / Portable / 无法判定），R189 新增。
///
/// 只读注册表 + 自身 EXE 目录，无参数、无缓存、不写任何东西；前端一次运行内只问一次。
/// **`unknown` 与真错误必须区分**：
/// - `Ok(kind = unknown)`：证据不足或互相矛盾 → 前端按 Portable 的保守策略（手动更新）；
/// - `Err(...)`：连自身 EXE 路径都取不到，属环境异常，前端同样降级但可记日志。
#[tauri::command]
fn install_status() -> Result<install_kind::InstallStatus, String> {
    let status = install_kind::detect(install_kind::PRODUCT_NAME)?;
    log::info!(
        target: "install-kind",
        "安装类型判定：{:?}（reason={}），自动更新={}",
        status.kind,
        status.reason,
        status.auto_update
    );
    Ok(status)
}
// ---------------- v3.1：GitHub Releases 全量列表（更新历史 / 首启「新版本特性」） ----------------

/// 公开仓库的 Releases 列表：匿名可读（60 次/小时）；
/// **必须带 User-Agent**，否则 GitHub 直接 403。
const RELEASES_LIST_URL: &str =
    "https://api.github.com/repos/Einsteinband/AoE2-Mod-Manager/releases?per_page=30";

/// 单条 Release 的精简视图：只给前端需要的字段，body 原样返回（Markdown 交给前端渲染）
#[derive(serde::Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct GithubRelease {
    /// 原始 tag（如 v0.3.3）
    tag_name: String,
    /// 去掉 v 前缀的版本号（如 0.3.3）：前端用它和 appVersion 比对
    version: String,
    /// Release 标题（缺省回落到 tag）
    name: String,
    /// 更新说明（Markdown 原文，可能为空）
    body: String,
    /// ISO8601 发布时间
    published_at: String,
    /// Release 页面地址（只放行 github.com）
    html_url: String,
    /// 是否就是当前运行版本
    is_current: bool,
}

/// 去掉 tag 的 v 前缀并 trim，仅用于版本比对
fn normalize_version_tag(value: &str) -> String {
    value.trim().trim_start_matches(['v', 'V']).trim().to_string()
}

/// 拉取 Releases 列表（阻塞；调用方放进 spawn_blocking）
fn fetch_releases_blocking(proxy: Option<ureq::Proxy>) -> Result<Vec<GithubRelease>, String> {
    // 镜像优先 + 直连兜底：国内直连 api.github.com 基本不可达，
    // 与软件更新检查共用 update::fetch_with_mirrors。
    // User-Agent / 代理 / 镜像顺序与超时都在那一层统一处理，这里只管解析。
    let (_reached, result) = update::fetch_with_mirrors(proxy, RELEASES_LIST_URL);
    let raw = result.map_err(|e| user_err("update.fetchFailed", json!({ "error": e.to_string() })))?;
    let value: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| user_err("update.invalidJson", json!({ "error": e.to_string() })))?;
    let items = value
        .as_array()
        .ok_or_else(|| user_err("update.invalidJson", json!({ "error": "expected Release array" })))?;

    let current = normalize_version_tag(&update::current_version());
    let mut releases: Vec<GithubRelease> = items
        .iter()
        .filter(|item| item.get("draft").and_then(|v| v.as_bool()) != Some(true))
        .map(|item| {
            let tag = item
                .get("tag_name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let version = normalize_version_tag(&tag);
            let name = item
                .get("name")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| tag.clone());
            GithubRelease {
                is_current: !version.is_empty() && version == current,
                tag_name: tag,
                version,
                name,
                body: item
                    .get("body")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                published_at: item
                    .get("published_at")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                html_url: item
                    .get("html_url")
                    .and_then(|v| v.as_str())
                    .filter(|url| url.starts_with("https://github.com/"))
                    .unwrap_or(update::REPO_URL)
                    .to_string(),
            }
        })
        .filter(|release| !release.tag_name.is_empty())
        .collect();

    // 时间倒序：ISO8601 字符串按字典序比较即可（同一天内同样成立）
    releases.sort_by(|a, b| b.published_at.cmp(&a.published_at));
    Ok(releases)
}

/// 更新历史：设置页「关于」与启动首启弹窗共用。
/// 前端绝不直连 GitHub API（跨域会被 CORS 拦），一律走这里。
#[tauri::command]
async fn fetch_github_releases(app: tauri::AppHandle) -> Result<Vec<GithubRelease>, String> {
    let settings = settings::load_for_app(&app);
    let resolved = net::resolve(&net::NetConfig::from_settings(&settings))
        .map_err(|e| user_err("net.configInvalid", json!({ "error": e.to_string() })))?;
    let proxy_url = resolved.proxy_url.clone().unwrap_or_default();
    let proxy = net::ureq_proxy(&resolved).map_err(move |e| user_err("net.proxyClientRejected", json!({ "url": proxy_url, "error": e.to_string() })))?;

    tauri::async_runtime::spawn_blocking(move || fetch_releases_blocking(proxy))
        .await
        .map_err(|e| user_err("lib.releaseThreadFailed", json!({ "error": e.to_string() })))?
}

// ---------------- v0.4：本地模组批量更新检测 ----------------

/// 批量检查本地模组是否有新版本。
///
/// 只用官方 `/Installed`（每页 50 条，最多 20 页），**绝不逐个请求 Detail**；
/// 比对全部在 Rust 内存里完成，返回的 items 带 hasUpdate / unknown 标记。
#[tauri::command]
async fn check_mod_updates(app: tauri::AppHandle) -> Result<modupdate::ModUpdateReport, ApiFailure> {
    let root = mod_root(&app)?;
    let store = metadata::load_for_app(&app);
    let client = client(&app, true)?;
    let app_for_events = app.clone();

    tauri::async_runtime::spawn_blocking(move || -> Result<modupdate::ModUpdateReport, ApiFailure> {
        let locals = modupdate::local_mods(&root, &store);
        if locals.is_empty() {
            return Ok(modupdate::build_report(
                &locals,
                &std::collections::HashMap::new(),
                None,
                0,
            ));
        }

        let total = locals.len();

        // 发送开始事件
        let _ = app_for_events.emit("mod-update://started", serde_json::json!({
            "total": total,
        }));

        let mut server: std::collections::HashMap<i64, modupdate::ServerMod> =
            std::collections::HashMap::new();
        let mut server_total: Option<i64> = None;
        let mut pages = 0usize;
        let mut start: i64 = 1;

        while pages < modupdate::MAX_PAGES {
            let page = client.installed(start, modupdate::PAGE_SIZE)?;
            pages += 1;
            if server_total.is_none() {
                server_total = page.total_count;
            }
            if page.items.is_empty() {
                break;
            }
            modupdate::collect_page(&page, &mut server);

            // 本机模组全部命中就提前收工，少发请求
            if locals.iter().all(|local| server.contains_key(&local.mod_id)) {
                break;
            }
            start += modupdate::PAGE_SIZE;
            if let Some(total) = server_total {
                if start > total {
                    break;
                }
            }
        }

        log::info!(
            target: "modupdate",
            "批量更新检测完成：本地 {} 个，服务端已订阅 {:?}，请求 {} 页",
            locals.len(),
            server_total,
            pages
        );

        let mut report = modupdate::build_report(&locals, &server, server_total, pages);

        // 阶段1：发送 /Installed 匹配结果（所有非 known_not_in_installed 的项）
        // 同时计算 Detail 补充检测阶段的进度基数
        for (i, item) in report.items.iter().enumerate() {
            let _ = app_for_events.emit("mod-update://item", item);
            let _ = app_for_events.emit("mod-update://progress", serde_json::json!({
                "completed": i + 1,
                "total": total,
                "phase": "installed",
            }));
        }

        // Detail 补充检测：缓存优先 + 5 路并发
        let pending_count = report
            .items
            .iter()
            .filter(|i| i.category == "known_not_in_installed" && i.workshop_id > 0)
            .count();
        if pending_count > 0 {
            log::info!(
                target: "modupdate",
                "Detail 补充检测开始：{} 个待查询，并发上限 {}",
                pending_count,
                modupdate::DETAIL_CONCURRENCY
            );

            // Detail 阶段进度 = 阶段1已完成 + 当前 Detail 序号
            let base_progress = total - pending_count;
            let app_cb = app_for_events.clone();
            let app_for_cache = app_for_events.clone();

            // 缓存优先闭包：先查 24h 内的 detail 缓存，未命中才发网络请求
            let detail_with_cache = |ws_id: i64| -> modupdate::DetailResult {
                let cache_key = cache::detail_key(ws_id);

                // 1. 查缓存
                if let Some(hit) = cache::get_for_app(&app_for_cache, &cache_key) {
                    let age_ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0)
                        .saturating_sub(hit.saved_at_ms);
                    if age_ms < modupdate::DETAIL_CACHE_TTL_MS {
                        return match modupdate::parse_server_ms(hit.value.get("lastUpdate")) {
                            Some(ms) => modupdate::DetailResult::CacheHit(ms),
                            None => modupdate::DetailResult::CacheNoTime,
                        };
                    }
                }

                // 2. 缓存未命中或过期，发网络请求
                match client.detail(ws_id) {
                    Ok(value) => {
                        cache::put_for_app(&app_for_cache, &cache_key, "detail", value.clone());
                        match modupdate::parse_server_ms(value.get("lastUpdate")) {
                            Some(ms) => modupdate::DetailResult::NetworkTime(ms),
                            None => modupdate::DetailResult::NetworkNoTime,
                        }
                    }
                    Err(_) => modupdate::DetailResult::NetworkFailed,
                }
            };

            modupdate::supplement_with_detail(&mut report, detail_with_cache, Some(&move |detail_done: usize, _detail_total: usize, item: &modupdate::ModUpdateItem| {
                let _ = app_cb.emit("mod-update://item", item);
                let _ = app_cb.emit("mod-update://progress", serde_json::json!({
                    "completed": base_progress + detail_done,
                    "total": total,
                    "phase": "detail",
                }));
            }));
            log::info!(
                target: "modupdate",
                "Detail 检测完成：总计 {}，缓存命中 {}，网络成功 {}，网络失败 {}，有效时间 {}，缺少时间 {}",
                report.detail_requested,
                report.detail_cache_hit,
                report.detail_network_ok,
                report.detail_network_failed,
                report.detail_succeeded - report.items.iter().filter(|i| i.category == "data_incomplete" && i.server_last_update_ms.is_none()).count(),
                report.detail_requested.saturating_sub(report.detail_succeeded),
            );
        }

        // 发送完成事件
        let _ = app_for_events.emit("mod-update://finished", serde_json::json!({
            "total": total,
            "updateCount": report.update_count,
            "detailRequested": report.detail_requested,
            "detailSucceeded": report.detail_succeeded,
            "detailFailed": report.detail_failed,
            "detailCacheHit": report.detail_cache_hit,
            "detailNetworkOk": report.detail_network_ok,
            "detailNetworkFailed": report.detail_network_failed,
        }));

        Ok(report)
    })
    .await
    .map_err(|e| ApiFailure::new("internal", user_err("lib.batchCheckFailed", json!({ "error": e.to_string() })), None))?
}
/// 首次启动引导用：本机真实存在、含 local/subscribed 的候选路径（只有路径）
#[tauri::command]
fn candidate_roots() -> Vec<String> {
    settings::detect_roots()
}

/// 首次启动引导用：带来源说明的候选路径（注册表 / Steam 库 / 用户目录 / 全盘扫描）
#[tauri::command]
fn detect_root_candidates() -> Vec<models::RootCandidate> {
    settings::detect_candidates()
}

async fn run_scan(app: tauri::AppHandle, root: PathBuf) -> Result<models::ScanReport, String> {
    // 只读放行缩略图所在目录（asset 协议），不涉及任何写操作
    let _ = app.asset_protocol_scope().allow_directory(&root, true);

    let target = root.clone();
    // 软件自己的元数据（官方 Tag，记录在配置目录，不写游戏目录）
    let meta = metadata::load_for_app(&app);
    let report = tauri::async_runtime::spawn_blocking(move || scan::scan(&target, &meta))
        .await
        .map_err(|e| user_err("lib.scanThreadFailed", json!({ "error": e.to_string() })))?;

    if let Ok(path) = settings_path(&app) {
        let mut current = settings::load(&path);
        current.mod_root = report.root.clone();
        current.last_scan_ms = Some(report.scanned_at_ms);
        let _ = settings::save(&path, &current);
    }

    Ok(report)
}

#[tauri::command]
async fn scan_mods(
    app: tauri::AppHandle,
    root: Option<String>,
) -> Result<models::ScanReport, String> {
    let resolved: PathBuf = match root {
        Some(raw) if !raw.trim().is_empty() => PathBuf::from(raw),
        _ => match settings_path(&app).map(|p| settings::load(&p)) {
            Ok(saved) => match saved.mod_root {
                Some(raw) if !raw.trim().is_empty() => PathBuf::from(raw),
                _ => return Err(user_err("lib.modRootNotSet", json!({}))),
            },
            Err(e) => return Err(e),
        },
    };
    run_scan(app, resolved).await
}

#[tauri::command]
async fn set_mod_root(
    app: tauri::AppHandle,
    root: String,
) -> Result<models::ScanReport, String> {
    let trimmed = root.trim().to_string();
    if trimmed.is_empty() {
        return Err(user_err("lib.pathEmpty", json!({})));
    }
    let path = PathBuf::from(&trimmed);
    if !path.exists() {
        return Err(user_err("lib.pathNotExist", json!({ "path": trimmed })));
    }
    if !path.is_dir() {
        return Err(user_err("lib.pathNotDir", json!({ "path": trimmed })));
    }
    if !settings::is_mod_root(&path) {
        return Err(user_err("lib.notModRoot", json!({ "path": trimmed })));
    }

    let report = run_scan(app.clone(), path).await?;
    if let Ok(cfg) = settings_path(&app) {
        let mut current = settings::load(&cfg);
        current.mod_root = Some(trimmed);
        let _ = settings::save(&cfg, &current);
    }
    Ok(report)
}

/// 选中模组后按需统计真实体积；路径必须位于已配置的根目录内
#[tauri::command]
async fn mod_stats(app: tauri::AppHandle, path: String) -> Result<models::ModStats, String> {
    let root = settings_path(&app)
        .map(|p| settings::load(&p))
        .ok()
        .and_then(|s| s.mod_root)
        .ok_or_else(|| user_err("lib.modRootNotSet", json!({})))?;

    let root_canon = fs::canonicalize(&root).map_err(|e| user_err("lib.rootInaccessible", json!({ "error": e.to_string() })))?;
    let target_canon = fs::canonicalize(&path).map_err(|e| user_err("lib.targetInaccessible", json!({ "error": e.to_string() })))?;
    if !target_canon.starts_with(&root_canon) {
        return Err(user_err("lib.outsideRoot", json!({})));
    }

    tauri::async_runtime::spawn_blocking(move || scan::dir_stats(&target_canon))
        .await
        .map_err(|e| user_err("lib.statsFailed", json!({ "error": e.to_string() })))?
}

// ---------------- 官网账号与会话 ----------------

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionStatus {
    logged_in: bool,
    cookie_count: usize,
    window_ready: bool,
    /// 登录态的放置位置（WebView2 数据目录 / DPAPI 加密缓存）
    storage: String,
    /// webview | cache；未登录时为 None
    cookie_source: Option<String>,
    error: Option<String>,
}

fn storage_note(source: online::session::SessionSource) -> String {
    match source {
        online::session::SessionSource::Webview => {
            user_err("session.storageWebview", json!({}))
        }
        online::session::SessionSource::Cache => {
            user_err("session.storageCache", json!({}))
        }
    }
}

fn session_status_logged_out(error: Option<String>) -> SessionStatus {
    SessionStatus {
        logged_in: false,
        cookie_count: 0,
        window_ready: false,
        storage: user_err("session.notLoggedIn", json!({})),
        cookie_source: None,
        error,
    }
}

/// 检查登录态。
///
/// 必须是 `async`：Tauri 2 的注释明确写了两件事在 Windows 上只能在非主线程做
/// - `WebviewWindowBuilder::build()`：同步命令里调用会死锁
///   （tauri-2.12.5/src/webview/webview_window.rs:58 "You should use async commands and separate threads when creating windows."）
/// - `WebviewWindow::cookies()`：同样只能在异步命令/独立线程里调用
///   （同文件 :2727 "You should use async commands and separate threads when reading cookies."）
#[tauri::command]
async fn online_session_status(app: tauri::AppHandle, fresh_only: Option<bool>) -> SessionStatus {
    // 窗口创建与 Cookie 读取都必须在非主线程完成（见上方注释），
    // 这里把整个探测（含 DPAPI 缓存回退）都放进阻塞线程。
    // fresh_only=true（手动登录重认证）：禁止 DPAPI 旧缓存回退，只认实时 WebView 候选。
    let allow_cache = fresh_only != Some(true);
    let handle = app.clone();
    let probed = tauri::async_runtime::spawn_blocking(move || {
        online::session::probe_session(&handle, allow_cache)
    })
    .await;

    match probed {
        Ok(Ok(probe)) => {
            let count = probe.header.split(';').count();
            // `probe_session` 返回 Ok 只代表“拿到了候选 header”，不等于登录票据完整：
            // 刚跳回 AoE 站点时可能先出现 .AgeOfEmpiresServices，wordpress_logged_in 稍后才落地。
            // 这里必须按 API 真正可见的完整凭证判定，否则登录轮询会在半截凭证上提前进入
            // /Installed 探针，造成“网页已登录、管理器短暂假已登录、下载仍 401”的竞态。
            // 手动登录 fresh_only 分支放宽到“实时候选存在”（Services 票据即可），是否真登录
            // 仍由 /Installed 服务端结果背书；启动 / 后台校验仍按完整凭证判定。
            let credential_complete = if allow_cache {
                online::session::has_real_credential(&probe.header)
            } else {
                online::session::has_auth_candidate(&probe.header)
            };
            log::info!(
                target: "account",
                "会话探测成功：来源={} Cookie 数={} 完整凭证={}（内容不打印）",
                probe.source.as_str(),
                count,
                credential_complete
            );
            SessionStatus {
                logged_in: credential_complete,
                cookie_count: count,
                window_ready: probe.source == online::session::SessionSource::Webview,
                storage: storage_note(probe.source),
                cookie_source: Some(probe.source.as_str().to_string()),
                error: None,
            }
        }
        Ok(Err(e)) => {
            // v0.4.9：probe_session 失败返回错误码协议字符串，"未登录"是预期分支（无 cookie），不打 error 文案
            if e.contains("account.notLoggedIn") {
                session_status_logged_out(None)
            } else {
                session_status_logged_out(Some(user_err(
                    "session.cookieReadFailed",
                    json!({ "error": e.to_string() }),
                )))
            }
        }
        Err(e) => session_status_logged_out(Some(user_err(
            "session.threadFailed",
            json!({ "error": e.to_string() }),
        ))),
    }
}

/// 启动期会话检查（持久登录默认关闭时的兜底）。
///
/// 顺序：`probe_session`（只读现有 Cookie）→ 未登录且 `remember_login=false`
/// → 后台跑一次 `ensure_session`（隐藏窗口静默 SSO，自带 25s 上限）。
/// 整个流程都在阻塞线程里，命令只把结果交给前端底栏，不阻塞首屏。
#[tauri::command]
async fn online_startup_session(app: tauri::AppHandle) -> SessionStatus {
    let handle = app.clone();
    let checked = tauri::async_runtime::spawn_blocking(move || -> SessionStatus {
        let remember = settings::load_for_app(&handle).remember_login;
        log::info!(target: "startup", "启动会话检查：remember_login={remember}");
        match online::session::probe_session(&handle, true) {
            Ok(probe) => {
                let count = probe.header.split(';').count();
                // 与 online_session_status 同一口径：候选 header ≠ 完整登录凭证。
                // 启动时也不得在半截 Cookie 上让前端进入认证探针，否则会在用户刚登录
                // 完的窗口期误判 authenticated，随后下载又 401。
                let credential_complete = online::session::has_real_credential(&probe.header);
                log::info!(
                    target: "startup",
                    "启动会话检查：已有候选凭证（来源={} Cookie 数={} 完整凭证={}，待 API 探针背书），无需静默重登",
                    probe.source.as_str(),
                    count,
                    credential_complete
                );
                SessionStatus {
                    logged_in: credential_complete,
                    cookie_count: count,
                    window_ready: probe.source == online::session::SessionSource::Webview,
                    storage: storage_note(probe.source),
                    cookie_source: Some(probe.source.as_str().to_string()),
                    error: None,
                }
            }
            Err(e) if remember => {
                // 开关开着却探测不到：持久 Cookie 已失效，交给用户手动登录
                log::info!(
                    target: "startup",
                    "启动会话检查：未探测到可用凭证（remember_login=true，不自动重登）：{e}"
                );
                session_status_logged_out(Some(e))
            }
            Err(e) => {
                log::info!(
                    target: "startup",
                    "启动会话检查：未探测到可用凭证（{e}），开始隐藏窗口静默重登"
                );
                match online::session::ensure_session(&handle) {
                    Ok(header) => {
                        let count = header.split(';').count();
                        log::info!(target: "startup", "启动静默重登成功（Cookie 数={count}）");
                        SessionStatus {
                            logged_in: true,
                            cookie_count: count,
                            window_ready: true,
                            storage: storage_note(online::session::SessionSource::Webview),
                            cookie_source: Some(
                                online::session::SessionSource::Webview.as_str().to_string(),
                            ),
                            error: None,
                        }
                    }
                    Err(e2) => {
                        log::info!(target: "startup", "启动静默重登失败，改为提示手动登录：{e2}");
                        session_status_logged_out(Some(e2))
                    }
                }
            }
        }
    })
    .await;

    match checked {
        Ok(status) => status,
        Err(e) => session_status_logged_out(Some(user_err(
            "session.threadFailed",
            json!({ "error": e.to_string() }),
        ))),
    }
}

/// 打开登录窗口。v3.3 起只保留**微软 / Xbox** 一条入口（用户指令：移除 Steam 与 PlayStation）。
///
/// auth.ageofempires.com 会 302 到 login.microsoftonline.com，这是官方行为，不是 bug。
///
/// `title`：窗口标题，由前端按当前界面语言传入（i18n key `online.loginWindowTitle`）。
/// 这是**可选参数**，旧调用方不传时回落到通用标题，不构成破坏性协议变更。
///
/// `purge`：开窗前是否清理旧 AoE Cookie。前端按当前身份态下发：已 authenticated 时只是
/// 重新显示登录窗口，传 `false`，不得清掉当前有效凭证；未登录 / 过期 / 错误态才传 `true`。
/// 缺省 `true`，保持旧调用方行为。
#[tauri::command]
async fn online_open_login(
    app: tauri::AppHandle,
    title: Option<String>,
    purge: Option<bool>,
) -> Result<(), String> {
    let url = online::session::LOGIN_URL;
    let purge = purge.unwrap_or(true);
    log::info!(target: "account-window", "前端请求打开登录窗口 url={} purge={purge}", crate::log_safe::redact_url(url));
    // v3.2 回归修复：**不再销毁窗口**。旧代码走 invalidate_cached_session（内部 destroy），
    // 而 destroy 是异步派发——紧接着的 ensure_account_window 会命中“正在销毁”的窗口，
    // show/navigate 静默失败，前端永远停在「等待登录」（即用户报的「点登录没反应」）。
    // 现在只清 AoE Cookie，窗口保留复用。
    if purge {
        match online::session::purge_aoe_cookies_for_relogin(&app) {
            Ok(n) => log::info!(target: "account-window", "登录前已清理 AoE Cookie {n} 条"),
            Err(e) => log::warn!(target: "account-window", "登录前清理 AoE Cookie 未完成：{e}"),
        }
    } else {
        log::info!(
            target: "account-window",
            "已登录态重新显示登录窗口：按意图跳过 AoE Cookie 清理，保留当前有效凭证"
        );
    }
    // 诊断计时起点：purge 完成、窗口创建/导航之前记录，供 SSO 链各跳与关窗前快照计算间隔。
    online::session::mark_login_start();
    let window = online::session::ensure_account_window(&app, url, true, title.as_deref(), "manual-login")?;
    // show() 失败必须冒泡：否则前端拿到 Ok(()) 会一直停在 waitingLogin
    window.show().map_err(|e| {
        user_err(
            "session.loginWindowShowFailed",
            json!({ "error": e.to_string() }),
        )
    })?;
    let _ = window.unminimize();
    let _ = window.set_focus();
    log::info!(
        target: "account-window",
        "登录窗口已显示 visible={:?}",
        window.is_visible()
    );
    Ok(())
}

/// 后台静默登录：用**隐藏**窗口打开登录入口，靠平台 SSO 的持久 Cookie 自动跑完
/// login.microsoftonline.com → /Home/CompleteLogin 整条跳转链，因此应用重启后
/// 通常不需要用户再点一次“微软登录”（会话 Cookie 不跨进程存活，但 MS 的会）。
/// 失败也不报错：窗口保持隐藏，用户手动点登录时会被 ensure_account_window 复用并显示。
#[tauri::command]
async fn online_open_login_silent(app: tauri::AppHandle) -> Result<(), String> {
    let url = online::session::LOGIN_URL;
    log::info!(target: "account-window", "后台静默登录 url={}", crate::log_safe::redact_url(url));
    // 注意：不调用 invalidate_cached_session，失败时仍保留 DPAPI 兜底
    let window = online::session::ensure_account_window(&app, url, false, None, "silent-login")?;
    // 已有隐藏窗口时 ensure_account_window 不会导航，这里补一次，保证真的触发 SSO 回跳
    if let Ok(parsed) = tauri::Url::parse(url) {
        if let Err(e) = window.navigate(parsed) {
            log::warn!(target: "account-window", "静默登录导航失败：{e}");
        }
    }
    Ok(())
}

#[tauri::command]
async fn online_close_login_window(app: tauri::AppHandle) {
    log::info!(target: "account-window", "前端请求隐藏登录窗口（online_close_login_window）");
    // 诊断快照：hide 之前抓一次全量 Cookie 元数据（不含值），对照 msacomplete / sign-in 快照。
    online::session::snapshot_before_close(&app);
    online::session::note_programmatic_hide("前端调用 online_close_login_window");
    if let Some(win) = app.get_webview_window(online::session::ACCOUNT_WINDOW) {
        let _ = win.hide();
    }
}

/// 登录/退出后让 WebView 回到普通页面（不接触账号数据）
#[tauri::command]
async fn online_reset_login_view(app: tauri::AppHandle) -> Result<(), String> {
    let win = online::session::ensure_account_window(&app, online::session::HOME_URL, false, None, "reset-view")?;
    if let Ok(url) = tauri::Url::parse(online::session::HOME_URL) {
        let _ = win.navigate(url);
    }
    let _ = win.hide();
    Ok(())
}

/// 诊断用：显式创建隐藏会话窗口并回读 Cookie 数量（不返回任何令牌内容）
#[tauri::command]
async fn online_probe_account_window(app: tauri::AppHandle) -> Result<String, String> {
    let window = online::session::ensure_account_window(
        &app,
        online::session::HOME_URL,
        false,
        None,
        "diagnostic-probe",
    )?;
    let label = window.label().to_string();
    let url = window
        .url()
        .map(|u| u.to_string())
        .unwrap_or_else(|_| "(未知)".to_string());

    let handle = window.clone();
    let header = tauri::async_runtime::spawn_blocking(move || {
        online::session::collect_cookie_header(&handle)
    })
    .await
    .map_err(|e| user_err("session.threadFailed", json!({ "error": e.to_string() })))??;

    let count = if header.is_empty() { 0 } else { header.split(';').count() };
    Ok(user_err(
        "session.probeOk",
        json!({ "label": label, "url": url, "count": count }),
    ))
}

// ---------------- 网络与登录缓存（高级设置） ----------------

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct NetworkSettingsView {
    /// true = 自动跟随系统网络（默认）
    auto: bool,
    proxy_url: Option<String>,
    remember_login: bool,
    /// manual | system | env | direct（实际生效的链路）
    source: String,
    effective_proxy: Option<String>,
    note: Option<String>,
    /// 传给 WebView2 的启动参数（None = 交给 WebView2 自己跟系统）
    webview_args: Option<String>,
    /// 登录态实际存放的数据目录（排查“为什么每次都要登录”用）
    data_dir: Option<String>,
    error: Option<String>,
}

fn network_view(app: &tauri::AppHandle, settings: &models::Settings) -> NetworkSettingsView {
    let data_dir = online::session::webview_data_dir(app)
        .ok()
        .map(|p| p.display().to_string());
    let cfg = net::NetConfig::from_settings(settings);
    match net::resolve(&cfg) {
        Ok(resolved) => NetworkSettingsView {
            auto: settings.proxy_mode != net::MODE_MANUAL,
            proxy_url: settings.proxy_url.clone(),
            remember_login: settings.remember_login,
            source: resolved.source.clone(),
            effective_proxy: resolved.proxy_url.clone(),
            note: resolved.note.clone(),
            webview_args: net::webview_args(&resolved),
            data_dir,
            error: None,
        },
        Err(e) => NetworkSettingsView {
            auto: settings.proxy_mode != net::MODE_MANUAL,
            proxy_url: settings.proxy_url.clone(),
            remember_login: settings.remember_login,
            source: "direct".to_string(),
            effective_proxy: None,
            note: None,
            webview_args: None,
            data_dir,
            error: Some(e),
        },
    }
}

#[tauri::command]
fn get_network_settings(app: tauri::AppHandle) -> NetworkSettingsView {
    let settings = settings::load_for_app(&app);
    network_view(&app, &settings)
}

/// 保存网络设置并让新配置立即生效。
/// WebView2 只在创建 Environment 时读代理参数，所以必须销毁账号窗口，
/// 下次打开（或下次探测）时用新配置重建。
#[tauri::command]
async fn set_network_settings(
    app: tauri::AppHandle,
    auto: bool,
    proxy_url: Option<String>,
    remember_login: bool,
) -> Result<NetworkSettingsView, String> {
    let mut settings = settings::load_for_app(&app);
    if auto {
        settings.proxy_mode = net::MODE_SYSTEM.to_string();
        settings.proxy_url = None;
    } else {
        let url = net::normalize_manual(proxy_url.as_deref().unwrap_or(""))?;
        settings.proxy_mode = net::MODE_MANUAL.to_string();
        settings.proxy_url = Some(url);
    }
    settings.remember_login = remember_login;
    settings::save_for_app(&app, &settings)?;

    if !remember_login {
        // R242：session.bin 在数据根下，删除前先过写入门禁（门禁先于路径解析）
        let _gate = crate::data_dir::write_guard();
        if let Ok(path) = settings::session_cache_for(&app) {
            let _ = secure::clear(&path);
            log::info!(target: "session-cache", "“记住登录”已关闭，已删除本地会话缓存");
        }
    }

    let handle = app.clone();
    let _ = tauri::async_runtime::spawn_blocking(move || {
        online::session::destroy_account_window(&handle, "网络设置变更，下次打开登录窗口时重建");
        std::thread::sleep(std::time::Duration::from_millis(300));
    })
    .await;

    Ok(network_view(&app, &settings))
}

// ---------------- 网络 / 代理诊断（与登录态正交，不改动会话状态机） ----------------

/// 单个连通性探针结果：category 只落粗分类；原始传输错误留在 Rust 日志，不回传敏感 URL。
#[derive(serde::Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct DiagnosisProbe {
    reachable: bool,
    status: Option<u16>,
    latency_ms: u64,
    /// ok | unauthenticated | server | network
    category: String,
    /// 失败形态：dns | timeout | refused | tls | other；成功为 None
    error_kind: Option<String>,
}

#[derive(serde::Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct DiagnosisProxyInfo {
    /// 注册表系统代理开关是否打开（TUN 模式可能为 false）
    enabled: bool,
    /// manual | system | env | direct（Rust API 实际生效链路）
    source: String,
    proxy_url: Option<String>,
    pac_detected: bool,
    has_explicit_server: bool,
    /// WebView2 是否跟随系统代理（未传 --proxy-server 时为 true）
    webview_follows_system: bool,
    webview_args: Option<String>,
    /// 环境变量代理是否存在（只读事实，不代表实际生效链路）
    env_proxy_detected: bool,
    /// Rust API 链路与 WebView2 链路是否存在潜在分叉（env 模式必为 true）
    path_mismatch: bool,
}

#[derive(serde::Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct NetworkDiagnosisView {
    proxy: DiagnosisProxyInfo,
    website: DiagnosisProbe,
    api: DiagnosisProbe,
    note: Option<String>,
}

/// 传输层错误粗分类：只用于日志与前端分级，不回传原始错误文本。
fn classify_transport(msg: &str) -> String {
    let lower = msg.to_lowercase();
    if lower.contains("dns") || lower.contains("lookup") || lower.contains("resolve") {
        "dns".to_string()
    } else if lower.contains("timed out") || lower.contains("timeout") {
        "timeout".to_string()
    } else if lower.contains("refused") || lower.contains("unreachable") {
        "refused".to_string()
    } else if lower.contains("tls") || lower.contains("handshake") || lower.contains("closed") {
        "tls".to_string()
    } else {
        "other".to_string()
    }
}

/// 官网连通性探针（Rust / ureq 路径）。
fn probe_website(proxy: Option<&ureq::Proxy>) -> DiagnosisProbe {
    const WEBSITE_URL: &str = "https://www.ageofempires.com/mods/";
    let start = std::time::Instant::now();
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(8))
        .timeout_read(std::time::Duration::from_secs(10))
        .user_agent("AoE2ModManager/0.1 (diagnostic probe)");
    if let Some(proxy) = proxy {
        builder = builder.proxy(proxy.clone());
    }
    let agent = builder.build();
    let latency = start.elapsed().as_millis() as u64;
    match agent.get(WEBSITE_URL).set("Accept", "text/html,*/*").call() {
        Ok(resp) => {
            let code = resp.status();
            DiagnosisProbe {
                reachable: true,
                status: Some(code),
                latency_ms: latency,
                category: if code >= 500 { "server" } else { "ok" }.to_string(),
                error_kind: None,
            }
        }
        Err(ureq::Error::Status(code, _)) => DiagnosisProbe {
            reachable: code < 500,
            status: Some(code),
            latency_ms: latency,
            category: if code >= 500 { "server" } else { "ok" }.to_string(),
            error_kind: None,
        },
        Err(ureq::Error::Transport(t)) => DiagnosisProbe {
            reachable: false,
            status: None,
            latency_ms: latency,
            category: "network".to_string(),
            error_kind: Some(classify_transport(&t.to_string())),
        },
    }
}

/// API 探针错误细分：从协议码前缀还原 dns / timeout / refused / tls / other，
/// 不再把所有传输层失败都压成 network；401 单独标记，不写成网络失败。
fn api_transport_kind(failure: &ApiFailure) -> Option<String> {
    if failure.kind == "unauthenticated" {
        return Some("unauthenticated".to_string());
    }
    let msg = failure.message.to_lowercase();
    if msg.contains("dnsfailed") {
        return Some("dns".to_string());
    }
    if msg.contains("networktimeout") {
        return Some("timeout".to_string());
    }
    if msg.contains("connectiondropped") {
        return Some("tls".to_string());
    }
    if msg.contains("connectionrefused") {
        return Some("refused".to_string());
    }
    if matches!(failure.kind.as_str(), "network" | "timeout" | "dns" | "offline") {
        return Some("other".to_string());
    }
    None
}

/// API 连通性探针（匿名 Tags）：401=认证问题，5xx=官方服务异常，传输层=网络路径问题。
fn probe_api(proxy: Option<&ureq::Proxy>) -> DiagnosisProbe {
    let start = std::time::Instant::now();
    let client = ApiClient::new("", proxy.cloned());
    let latency = start.elapsed().as_millis() as u64;
    match client.tags() {
        Ok(_) => DiagnosisProbe {
            reachable: true,
            status: Some(200),
            latency_ms: latency,
            category: "ok".to_string(),
            error_kind: None,
        },
        Err(failure) => {
            let category = match failure.kind.as_str() {
                "unauthenticated" => "unauthenticated",
                "network" | "timeout" | "dns" | "offline" => "network",
                "not_found" | "parse" => "other",
                _ => "server",
            };
            DiagnosisProbe {
                reachable: false,
                status: failure.status,
                latency_ms: latency,
                category: category.to_string(),
                error_kind: api_transport_kind(&failure),
            }
        }
    }
}

/// 网络 / 代理诊断：只读探测，不读 Cookie、不触发 OAuth、不改动任何会话状态。
#[tauri::command]
async fn online_network_diagnosis(app: tauri::AppHandle) -> Result<NetworkDiagnosisView, String> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<NetworkDiagnosisView, String> {
        let settings = settings::load_for_app(&handle);
        let resolved = net::resolve(&net::NetConfig::from_settings(&settings))
            .map_err(|e| e.to_string())?;
        let proxy = net::ureq_proxy(&resolved).map_err(|e| e.to_string())?;
        let system = net::system_probe();
        let webview_args = net::webview_args(&resolved);

        let env_proxy_detected = net::detect_env_proxy();
        let path_mismatch = resolved.source == "env";
        let proxy_info = DiagnosisProxyInfo {
            enabled: system.enabled,
            source: resolved.source.clone(),
            proxy_url: resolved.proxy_url.clone(),
            pac_detected: system.pac_url.is_some(),
            has_explicit_server: system.server_url.is_some(),
            webview_follows_system: webview_args.is_none(),
            webview_args,
            env_proxy_detected,
            path_mismatch,
        };

        log::info!(
            target: "diagnosis",
            "network diagnosis start: source={}, systemEnabled={}, pac={}, explicitServer={}, webviewFollowsSystem={}, envProxy={}, pathMismatch={}",
            resolved.source, system.enabled, proxy_info.pac_detected,
            proxy_info.has_explicit_server, proxy_info.webview_follows_system,
            env_proxy_detected, path_mismatch
        );

        let website = probe_website(proxy.as_ref());
        log::info!(
            target: "diagnosis",
            "website probe: category={}, status={:?}, latencyMs={}, errorKind={:?}",
            website.category, website.status, website.latency_ms, website.error_kind
        );

        let api = probe_api(proxy.as_ref());
        log::info!(
            target: "diagnosis",
            "api probe: category={}, status={:?}, latencyMs={}, errorKind={:?}",
            api.category, api.status, api.latency_ms, api.error_kind
        );

        log::info!(
            target: "diagnosis",
            "network diagnosis end: website={}, api={}",
            website.category, api.category
        );

        Ok(NetworkDiagnosisView { proxy: proxy_info, website, api, note: resolved.note.clone() })
    })
    .await
    .map_err(|e| user_err("session.threadFailed", json!({ "error": e.to_string() })))?
}

/// 「记住登录 7 天」开关：**只做存储**，不触发任何 Cookie/登录逻辑。
/// 真正的门控在 `session.rs` 的 `persist_auth_cookies` 调用处读同一个字段。
#[tauri::command]
fn set_remember_login(app: tauri::AppHandle, enabled: bool) -> Result<bool, String> {
    let mut settings = settings::load_for_app(&app);
    if settings.remember_login != enabled {
        settings.remember_login = enabled;
        settings::save_for_app(&app, &settings)?;
        log::info!(
            target: "settings",
            "记住登录开关已写入 settings.json：remember_login={enabled}"
        );
    }
    // 关闭时顺手清掉旧的 DPAPI 会话缓存，避免“开关关了、磁盘上还留着凭证”
    if !enabled {
        // R242：删除的是数据根下的 session.bin，先过写入门禁再解析路径
        let _gate = crate::data_dir::write_guard();
        if let Ok(path) = settings::session_cache_for(&app) {
            if path.exists() {
                match secure::clear(&path) {
                    Ok(()) => log::info!(target: "settings", "记住登录已关闭，旧会话缓存已删除"),
                    Err(e) => log::warn!(target: "settings", "删除旧会话缓存失败：{e}"),
                }
            }
        }
    }
    Ok(enabled)
}

/// 退出登录：只在用户显式点击时执行，清空 WebView2 数据目录与加密会话缓存
#[tauri::command]
async fn online_clear_login_cache(app: tauri::AppHandle) -> Result<String, String> {
    log::info!(target: "account-window", "前端请求退出登录 / 清除登录缓存");
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || online::session::clear_login_cache(&handle))
        .await
        .map_err(|e| format!("清理任务异常：{e}"))?
}

// ---------------- 在线浏览 ----------------

/// 在资源管理器中定位模组文件夹（仅允许模组根目录下的真实目录）
#[tauri::command]
async fn reveal_mod_folder(app: tauri::AppHandle, path: String) -> Result<(), String> {
    let settings = settings::load_for_app(&app);
    let root = settings
        .mod_root
        .ok_or_else(|| user_err("lib.modRootNotSet", json!({})))?;
    let target = std::fs::canonicalize(&path).map_err(|e| user_err("lib.targetInaccessible", json!({ "error": e.to_string() })))?;
    let root_dir =
        std::fs::canonicalize(&root).map_err(|e| user_err("lib.rootInaccessible", json!({ "error": e.to_string() })))?;
    if !target.starts_with(&root_dir) {
        return Err(user_err("lib.outsideRoot", json!({})));
    }
    if !target.is_dir() {
        return Err(user_err("lib.targetNotDir", json!({})));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // explorer.exe 只认命令行原文：显式加引号，兼容含空格的模组路径
        let arg = format!("/select,\"{}\"", target.display());
        std::process::Command::new("explorer.exe")
            .raw_arg(arg)
            .spawn()
            .map_err(|e| user_err("lib.explorerFailed", json!({ "error": e.to_string() })))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err(user_err("lib.windowsOnly", json!({})))
    }
}

#[tauri::command]
async fn online_tags(app: tauri::AppHandle) -> Result<Vec<online::models::ModTag>, ApiFailure> {
    let client = client(&app, true)?;
    tauri::async_runtime::spawn_blocking(move || {
        client.tags().map(|all| {
            all.into_iter()
                .filter(|tag| tag.game_title_id == Some(online::api::GAME_AOE2DE))
                .collect()
        })
    })
    .await
    .map_err(|e| ApiFailure::new("internal", user_err("lib.taskRequestFailed", json!({ "error": e.to_string() })), None))?
}

#[tauri::command]
async fn online_find(
    app: tauri::AppHandle,
    query: String,
    start: i64,
    count: i64,
    sort: String,
    order: String,
    tags: Vec<i64>,
) -> Result<online::models::FindResult, ApiFailure> {
    let client = client(&app, true)?;
    let start = start.max(1);
    let count = count.clamp(1, 50);
    // key 与「读缓存」用的必须是同一份 cache::find_key，否则永远读不到自己写的数据
    let key = cache::find_key(&query, start, count, &sort, &order, &tags);
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let result = client.find(&query, start, count, &sort, &order, &tags)?;
        // 只有成功才写缓存：把 401 / 网络错误写进去会变成「缓存里永远没数据」
        if let Ok(value) = serde_json::to_value(&result) {
            cache::put_for_app(&handle, &key, "find", value);
            log::info!(
                target: "cache",
                "/Find 写入缓存 key={key} start={start} count={count} items={} total={:?} server_code={:?} accepted_with_nonzero_code={} logged_on={} logged_on_known={}",
                result.items.len(),
                result.total_count,
                result.server_code,
                result.data_accepted_despite_code,
                result.is_logged_on,
                result.is_logged_on_known
            );
        } else {
            log::warn!(target: "cache", "/Find 结果无法序列化，未写缓存 key={key}");
        }
        // 索引开关开启时，最新列表数据自动入库；关闭时该函数立即返回，不产生任何写入。
        online_index::ingest_find_page(&handle, &result.items);
        Ok(result)
    })
    .await
    .map_err(|e| ApiFailure::new("internal", user_err("lib.taskQueryFailed", json!({ "error": e.to_string() })), None))?
}

#[tauri::command]
async fn online_installed(
    app: tauri::AppHandle,
    start: i64,
    count: i64,
    fresh_only: Option<bool>,
) -> Result<online::models::FindResult, ApiFailure> {
    // fresh_only=true（手动登录 / 重认证）：探针只认实时 WebView Cookie，禁止回退 DPAPI 旧缓存。
    let client = client(&app, fresh_only != Some(true))?;
    let start = start.max(1);
    let count = count.clamp(1, 50);
    let key = cache::installed_key(start, count);
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let result = client.installed(start, count)?;
        if let Ok(value) = serde_json::to_value(&result) {
            cache::put_for_app(&handle, &key, "installed", value);
        }
        Ok(result)
    })
    .await
    .map_err(|e| ApiFailure::new("internal", user_err("lib.taskQueryFailed", json!({ "error": e.to_string() })), None))?
}

#[tauri::command]
async fn online_detail(
    app: tauri::AppHandle,
    mod_id: i64,
) -> Result<serde_json::Value, ApiFailure> {
    let client = client(&app, true)?;
    let key = cache::detail_key(mod_id);
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut value = client.detail(mod_id)?;
        if !value.is_null() {
            // 注入图集：全部有效图片 URL（首图即封面），供前端轮播组件使用
            if value.is_object() {
                let images = online::models::detail_image_urls(&value, mod_id);
                value["images"] = json!(images);
            }
            cache::put_for_app(&handle, &key, "detail", value.clone());
            // 同一份回包写回本地索引：详情面板下次命索引即可秒开（零网络）
            online_index::remember_detail(&handle, mod_id, &value);
        }
        Ok(value)
    })
    .await
    .map_err(|e| ApiFailure::new("internal", user_err("lib.taskRequestFailed", json!({ "error": e.to_string() })), None))?
}

// ---------------- 在线数据离线缓存（SWR 秒开） ----------------

/// 读缓存：搜索 / 分页。
/// 返回 None = 未命中；命中但 expired=true 表示已超过 24 小时，前端应当直接走网络。
/// 注意：Key 由 Rust 侧 cache::find_key 统一计算，前端只传原始参数，不自己拼。
#[tauri::command]
async fn online_cache_find(
    app: tauri::AppHandle,
    query: String,
    start: i64,
    count: i64,
    sort: String,
    order: String,
    tags: Vec<i64>,
) -> Option<cache::CacheHit> {
    let start = start.max(1);
    let count = count.clamp(1, 50);
    let key = cache::find_key(&query, start, count, &sort, &order, &tags);
    tauri::async_runtime::spawn_blocking(move || cache::get_for_app(&app, &key))
        .await
        .ok()
        .flatten()
}

/// 读缓存：已订阅列表（/Installed，只有分页参数）
#[tauri::command]
async fn online_cache_installed(
    app: tauri::AppHandle,
    start: i64,
    count: i64,
) -> Option<cache::CacheHit> {
    let key = cache::installed_key(start.max(1), count.clamp(1, 50));
    tauri::async_runtime::spawn_blocking(move || cache::get_for_app(&app, &key))
        .await
        .ok()
        .flatten()
}

/// 读缓存：单个模组详情
#[tauri::command]
async fn online_cache_detail(app: tauri::AppHandle, mod_id: i64) -> Option<cache::CacheHit> {
    let key = cache::detail_key(mod_id);
    tauri::async_runtime::spawn_blocking(move || cache::get_for_app(&app, &key))
        .await
        .ok()
        .flatten()
}

/// 一次性读多页缓存（全部在内存里完成）：切分类 / 翻页 / 搜索都只发这一个 invoke，
/// 且**不会触发任何 Loading** —— 有数据就立刻渲染。
#[tauri::command]
async fn online_cache_pages(
    app: tauri::AppHandle,
    query: String,
    start: i64,
    count: i64,
    sort: String,
    order: String,
    tags: Vec<i64>,
    installed: Option<bool>,
    max_pages: Option<u32>,
) -> Vec<cache::CachedPage> {
    let start = start.max(1);
    let count = count.clamp(1, 50);
    let max_pages = max_pages.unwrap_or(8).clamp(1, 30) as usize;
    let installed = installed.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || {
        cache::pages_for_app(
            &app,
            cache::PageQuery {
                query: &query,
                start,
                count,
                sort: &sort,
                order: &order,
                tags: &tags,
                installed,
            },
            max_pages,
        )
    })
    .await
    .unwrap_or_default()
}

/// 缓存里出现过的所有列表项（去重、按订阅数降序）：
/// 「我的收藏」纯本地浏览的数据源，让没加载过的收藏项也能显示。
#[tauri::command]
async fn online_cache_items(app: tauri::AppHandle) -> Vec<serde_json::Value> {
    tauri::async_runtime::spawn_blocking(move || cache::all_items_for_app(&app))
        .await
        .unwrap_or_default()
}

/// 缓存总览：JSON 缓存 + 图片缓存
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct CacheOverview {
    #[serde(flatten)]
    cache: cache::CacheStat,
    image_dir: String,
    image_entries: usize,
    image_bytes: u64,
    image_max_bytes: u64,
}

#[tauri::command]
async fn online_cache_stat(app: tauri::AppHandle) -> CacheOverview {
    tauri::async_runtime::spawn_blocking(move || {
        let stat = cache::stat_for_app(&app);
        let (image_entries, image_bytes) = images::stat(&app);
        CacheOverview {
            cache: stat,
            image_dir: images::dir_for(&app)
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            image_entries,
            image_bytes,
            image_max_bytes: images::MAX_BYTES,
        }
    })
    .await
    .unwrap_or_else(|_| CacheOverview {
        cache: cache::CacheStat {
            path: String::new(),
            entries: 0,
            bytes: 0,
            oldest_ms: None,
            newest_ms: None,
            ttl_ms: cache::TTL_MS,
            max_entries: cache::MAX_ENTRIES,
            max_bytes: cache::MAX_BYTES,
        },
        image_dir: String::new(),
        image_entries: 0,
        image_bytes: 0,
        image_max_bytes: images::MAX_BYTES,
    })
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ClearEverything {
    removed: bool,
    path: String,
    entries_removed: usize,
    images_removed: usize,
    images_bytes: u64,
}

/// 清理在线缓存：online_cache.json + image_cache 整个目录（设置 → 网络）
#[tauri::command]
async fn online_cache_clear(app: tauri::AppHandle) -> Result<ClearEverything, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let report = cache::clear_for_app(&app)?;
        let (images_removed, images_bytes) = images::clear(&app);
        Ok(ClearEverything {
            removed: report.removed,
            path: report.path,
            entries_removed: report.entries_removed,
            images_removed,
            images_bytes,
        })
    })
    .await
    .map_err(|e| format!("清理任务异常：{e}"))?
}

// ---------------- v1.0：在线全量索引（中文搜索的底座） ----------------

/// 索引状态：已收录条数 / 服务端总量 / 是否同步中 / 一行状态文案
#[tauri::command]
async fn online_index_status(app: tauri::AppHandle) -> online_index::IndexStatus {
    tauri::async_runtime::spawn_blocking(move || online_index::status_for_app(&app))
        .await
        .unwrap_or_default()
}

/// 手动 / 登录后补全索引：受单飞 + 限流冷却保护，连点无效。
/// `reason` 只用于日志与底栏“今日 / 手动”标签，必须来自前端明确的触发来源。
#[tauri::command]
async fn online_index_sync(
    app: tauri::AppHandle,
    reason: Option<String>,
) -> Result<online_index::SyncReport, ApiFailure> {
    let reason = match reason.as_deref() {
        Some("startup" | "settings" | "resume" | "login") => reason.unwrap(),
        _ => "manual".to_string(),
    };
    tauri::async_runtime::spawn_blocking(move || online_index::sync_blocking(&app, &reason))
        .await
        .map_err(|e| ApiFailure::new("internal", user_err("index.taskFailed", json!({ "error": e.to_string() })), None))?
}

/// 暂停 / 继续本地索引。
/// `paused=true`：只置暂停标记，同步线程在「当前这一页」完成后收手并保留分区游标；
/// `paused=false`：清标记并立刻丢一个后台线程续爬（**不等它跑完**，否则 invoke 会被
/// 卡住好几分钟），从已落盘的游标接着爬。两者都立即返回最新状态。
#[tauri::command]
async fn online_index_pause(app: tauri::AppHandle, paused: bool) -> online_index::IndexStatus {
    if paused {
        online_index::request_pause();
    } else {
        online_index::clear_pause_request();
        // 后台线程：reason="resume" → scan 里 force=true，强制跳过 24h / 7d 新鲜度闸门
        online_index::spawn_resume(app.clone());
    }
    let probe = app.clone();
    tauri::async_runtime::spawn_blocking(move || online_index::status_for_app(&probe))
        .await
        .unwrap_or_default()
}

/// 本地混合搜索：索引 + 本地译文标题，**一个网络请求都不发**。
/// 中文查询由前端拦截到这里；英文查询仍然走 `online_find`。
#[tauri::command]
async fn online_index_search(
    app: tauri::AppHandle,
    query: String,
    offset: Option<i64>,
    limit: Option<i64>,
    target_lang: Option<String>,
) -> online_index::SearchResult {
    tauri::async_runtime::spawn_blocking(move || {
        // 语言走与「一键翻译」完全相同的解析链，避免设置里换了语言搜索却按旧语言匹配
        let lang = translator::resolve_lang(&app, target_lang.as_deref());
        online_index::search_for_app(&app, &query, offset.unwrap_or(0), limit.unwrap_or(24), &lang)
    })
    .await
    .unwrap_or_default()
}

/// v1.1：**本地搜索**的唯一入口（前端「本地搜索框」专用）。
///
/// 与官方搜索彻底解耦：顶栏官方搜索走 `online_find`（英文 / ID / 作者），
/// 这里只查本地索引 + 本地译文标题，**一个网络请求都不发**。
/// 底层复用 `online_index::search_for_app`（中文标题 > 英文标题 > 作者 > 分类 > `#ID`），
/// 索引本身没有任何改动。
#[tauri::command]
async fn search_local_mods(
    app: tauri::AppHandle,
    keyword: String,
    offset: Option<i64>,
    limit: Option<i64>,
    target_lang: Option<String>,
) -> online_index::SearchResult {
    tauri::async_runtime::spawn_blocking(move || {
        // 语言与「一键翻译」共用同一条解析链，设置里换语言后搜索立刻按新语言匹配
        let lang = translator::resolve_lang(&app, target_lang.as_deref());
        online_index::search_for_app(&app, &keyword, offset.unwrap_or(0), limit.unwrap_or(60), &lang)
    })
    .await
    .unwrap_or_default()
}

/// 最早发布本地列表：只读 `online_index` 的有效 createDate，绝不请求 `/Find`。
#[tauri::command]
async fn online_index_list(
    app: tauri::AppHandle,
    query: Option<String>,
    offset: Option<i64>,
    limit: Option<i64>,
    order: Option<String>,
    tag: Option<i64>,
    target_lang: Option<String>,
) -> online_index::SearchResult {
    tauri::async_runtime::spawn_blocking(move || {
        let lang = translator::resolve_lang(&app, target_lang.as_deref());
        online_index::list_by_create_date_for_app(
            &app,
            query.as_deref().unwrap_or(""),
            offset.unwrap_or(0),
            limit.unwrap_or(24),
            order.as_deref().unwrap_or("ASC"),
            tag,
            &lang,
        )
    })
    .await
    .unwrap_or_default()
}

/// createDate 历史补齐：**必须由用户明确点击触发**，绝不自动启动。
#[tauri::command]
async fn online_index_create_date_backfill_start(
    app: tauri::AppHandle,
) -> Result<online_index::IndexStatus, String> {
    online_index::start_create_date_backfill(&app)
}

/// 一次点击只补齐一页（最多 50 条）：返回本页条目供前端追加到列表。
#[tauri::command]
async fn online_index_create_date_backfill_batch(
    app: tauri::AppHandle,
) -> Result<online_index::CreateDateBatchResult, String> {
    tauri::async_runtime::spawn_blocking(move || online_index::run_create_date_batch(&app))
        .await
        .map_err(|e| {
            user_err(
                "lib.taskRequestFailed",
                serde_json::json!({ "error": e.to_string() }),
            )
        })?
}

/// 读本地索引里已补齐的详情（详情面板秒开）：只读内存，**绝不发网络**。
#[tauri::command]
async fn online_index_detail(
    app: tauri::AppHandle,
    mod_id: i64,
) -> Option<serde_json::Value> {
    tauri::async_runtime::spawn_blocking(move || online_index::detail_for_app(&app, mod_id))
        .await
        .ok()
        .flatten()
}

/// 详情静默补齐：启动时由 Rust 内部自动触发，也可由前端显式调用。
/// 复用既有的「本地中文搜索与自动索引」开关，不新增 UI 开关。
#[tauri::command]
async fn online_index_detail_backfill_start(app: tauri::AppHandle) -> Result<bool, String> {
    online_index::start_detail_backfill(&app, false)
}

/// 请求暂停详情预缓存：当前这一条写完即收手，返回最新状态。
#[tauri::command]
async fn online_index_detail_backfill_pause(
    app: tauri::AppHandle,
) -> online_index::IndexStatus {
    let probe = app.clone();
    tauri::async_runtime::spawn_blocking(move || online_index::pause_detail_backfill(&probe))
        .await
        .unwrap_or_default()
}

/// 显式重试问题 Mod：放行临时失败 / 历史未分类条目并复用既有补齐线程。
#[tauri::command]
async fn online_index_detail_retry(
    app: tauri::AppHandle,
    mod_ids: Vec<i64>,
) -> Result<bool, String> {
    online_index::retry_detail_problems(&app, mod_ids)
}

/// 批量读取本地索引已补齐详情的图集数量（只读内存，零网络）；未命中条目不返回。
/// 仅用于封面多图标志回填，不发起详情请求、不写盘。
#[tauri::command]
async fn online_index_gallery_counts(
    app: tauri::AppHandle,
    mod_ids: Vec<i64>,
) -> std::collections::HashMap<i64, i64> {
    tauri::async_runtime::spawn_blocking(move || {
        online_index::gallery_counts_for_app(&app, &mod_ids)
            .into_iter()
            .map(|(k, v)| (k, v as i64))
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// 暂停 createDate 补齐：当前页完成后保存断点并停止。
#[tauri::command]
async fn online_index_create_date_backfill_pause(
    app: tauri::AppHandle,
) -> online_index::IndexStatus {
    let probe = app.clone();
    tauri::async_runtime::spawn_blocking(move || online_index::pause_create_date_backfill(&probe))
        .await
        .unwrap_or_default()
}

/// v1.2：开关「本地中文搜索与自动索引」（设置 → 通用）。
///
/// 落盘到 settings.json 的 `enable_indexing`：
/// - 开启：立刻在后台补建一次索引（不阻塞命令返回）；
/// - 关闭：本轮同步在下一页之前停下，状态切成「未开启」（指示灯变 ⚪）。
#[tauri::command]
async fn set_enable_indexing(app: tauri::AppHandle, enabled: bool) -> Result<bool, String> {
    let path = settings_path(&app)?;
    let mut current = settings::load(&path);
    current.enable_indexing = enabled;
    settings::save(&path, &current)?;
    if enabled {
        online_index::spawn_now(app.clone());
    } else {
        online_index::mark_disabled(&app);
    }
    Ok(enabled)
}

/// v1.2：开关「在线页的本地搜索框」（设置 → 通用，默认关闭）。
/// 只是界面开关：只落盘 settings.json，不触碰索引数据，也不会发任何请求。
#[tauri::command]
async fn set_enable_local_search(app: tauri::AppHandle, enabled: bool) -> Result<bool, String> {
    let path = settings_path(&app)?;
    let mut current = settings::load(&path);
    current.enable_local_search = enabled;
    settings::save(&path, &current)?;
    Ok(enabled)
}

/// v1.6：本地列表的视图偏好（"grid" 大图 / "list" 紧凑 + 卡片宽度）。
///
/// 只写界面偏好：非法 view_mode 一律当成 grid，card_size 取整到 20 的倍数并夹进 160..=320，
/// 不报错、不动扫描结果、不触发重扫（前端拖滑块时可以放心调用）。
#[tauri::command]
async fn set_view_prefs(
    app: tauri::AppHandle,
    view_mode: String,
    card_size: u32,
) -> Result<models::Settings, String> {
    let path = settings_path(&app)?;
    let mut current = settings::load(&path);
    current.view_mode = if view_mode == models::VIEW_MODE_LIST {
        models::VIEW_MODE_LIST.to_string()
    } else {
        models::VIEW_MODE_GRID.to_string()
    };
    current.card_size = models::clamp_card_size(card_size);
    settings::save(&path, &current)?;
    Ok(current)
}

/// 把界面明暗主题同步到 Windows 原生窗口装饰（标题栏 / 边框明暗）。
/// 方案 A：保留原生窗口装饰，不自绘标题栏；强调色只作用于 WebView 内部，不影响原生外框。
fn apply_native_theme(app: &tauri::AppHandle, theme: &str) {
    let Some(main) = app.get_webview_window("main") else {
        return;
    };
    let native = if theme.trim().eq_ignore_ascii_case(models::THEME_LIGHT) {
        Theme::Light
    } else {
        Theme::Dark
    };
    if let Err(e) = main.set_theme(Some(native)) {
        log::warn!(target: "window-theme", "原生窗口主题同步失败：{e}");
    }
}

/// R274：可编辑区域原生右键菜单白名单。
///
/// WebView2 菜单项的 `Name` 是稳定的非本地化命令标识（不是用户可见文案），
/// 只保留 剪切 / 复制 / 粘贴 / 全选 四项；其余表情、密码管理、书写方向、
/// 拼写检查、检查(Inspect) 等内置项在事件回调里按白名单移除。
fn kept_edit_menu_command(name: &str) -> bool {
    matches!(name, "cut" | "copy" | "paste" | "selectAll")
}

/// R276：普通文本选区（非可编辑目标）右键菜单只保留“复制”。
fn kept_plain_selection_command(name: &str) -> bool {
    name == "copy"
}

/// R274：主窗口右键菜单处理器是否已注册（幂等保护，防止页面重载时叠加）。
static CONTEXT_MENU_FILTER_INSTALLED: AtomicBool = AtomicBool::new(false);

/// R274 / R276：主窗口原生右键菜单过滤（Windows / WebView2）。
///
/// 在 `ContextMenuRequested` 事件回调里按目标分类裁剪菜单：
/// - 可编辑目标：按 [`kept_edit_menu_command`] 白名单逆序删除其余条目与多余分隔线；
/// - 非可编辑但存在非空文本选区（普通选中文字）：按 [`kept_plain_selection_command`]
///   只保留“复制”，刷新 / 另存为 / 打印 / 检查等内置项一并移除；
/// - 其余非可编辑目标（页面、链接、图片、卡片等）完全不动，继续由前端
///   `contextMenuGuard` 与卡片自定义菜单链路处理；
/// - 菜单项自身的可用状态保持原生，不强行启用被禁用的操作（密码框复制受原生安全限制）。
#[cfg(windows)]
fn install_main_context_menu_filter<R: tauri::Runtime>(webview: &tauri::Webview<R>) {
    use webview2_com::ContextMenuRequestedEventHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2, ICoreWebView2_11, ICoreWebView2ContextMenuRequestedEventArgs,
    };
    use windows_core::{Interface, BOOL};

    if CONTEXT_MENU_FILTER_INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }

    let _ = webview.with_webview(|platform| {
        let controller = platform.controller();
        let core = match unsafe { controller.CoreWebView2() } {
            Ok(core) => core,
            Err(e) => {
                log::warn!(target: "context-menu", "获取主窗口 WebView2 失败：{e}");
                return;
            }
        };
        let core11 = match core.cast::<ICoreWebView2_11>() {
            Ok(core11) => core11,
            Err(e) => {
                log::warn!(target: "context-menu", "升级 ICoreWebView2_11 失败：{e}");
                return;
            }
        };

        let handler = ContextMenuRequestedEventHandler::create(Box::new(
            move |_sender: Option<ICoreWebView2>,
                  args: Option<ICoreWebView2ContextMenuRequestedEventArgs>| {
                let Some(args) = args else {
                    return Ok(());
                };
                let target = unsafe { args.ContextMenuTarget() }?;
                let mut editable: BOOL = false.into();
                unsafe { target.IsEditable(&mut editable) }?;

                // 目标分类决定保留谓词：可编辑 → 四项编辑命令；非可编辑且有非空
                // 选区 → 仅复制；其余目标不动菜单。
                let keep: fn(&str) -> bool = if editable.as_bool() {
                    kept_edit_menu_command
                } else {
                    let mut has_selection: BOOL = false.into();
                    unsafe { target.HasSelection(&mut has_selection) }?;
                    if !has_selection.as_bool() {
                        return Ok(());
                    }
                    let mut raw_text = windows_core::PWSTR::null();
                    unsafe { target.SelectionText(&mut raw_text) }?;
                    let selection_text = if !raw_text.is_null() {
                        webview2_com::CoTaskMemPWSTR::from(raw_text).to_string()
                    } else {
                        String::new()
                    };
                    if selection_text.trim().is_empty() {
                        return Ok(());
                    }
                    kept_plain_selection_command
                };

                let items = unsafe { args.MenuItems() }?;
                let mut count = 0u32;
                unsafe { items.Count(&mut count) }?;
                // 逆序删除，避免下标位移
                for index in (0..count).rev() {
                    let item = match unsafe { items.GetValueAtIndex(index) } {
                        Ok(item) => item,
                        Err(_) => continue,
                    };
                    let mut raw_name = windows_core::PWSTR::null();
                    let name = match unsafe { item.Name(&mut raw_name) } {
                        Ok(()) if !raw_name.is_null() => {
                            webview2_com::CoTaskMemPWSTR::from(raw_name).to_string()
                        }
                        _ => String::new(),
                    };
                    if keep(&name) {
                        continue;
                    }
                    let _ = unsafe { items.RemoveValueAtIndex(index) };
                }
                Ok(())
            },
        ));

        let mut token = 0i64;
        if let Err(e) = unsafe { core11.add_ContextMenuRequested(&handler, &mut token) } {
            log::warn!(target: "context-menu", "注册 ContextMenuRequested 失败：{e}");
        }
    });
}

#[cfg(not(windows))]
fn install_main_context_menu_filter<R: tauri::Runtime>(_webview: &tauri::Webview<R>) {}

/// v2.2：界面主题（"dark" 深色羊皮纸 / "light" 明亮米白）。
///
/// 只写界面偏好：非法值一律归一化成 dark，不报错、不动扫描结果、不触发重扫
/// （前端切换后可以立即调用，写盘失败由前端提示，不回滚界面）。
/// 落盘后同步把原生窗口装饰切到对应明暗（方案 A）。
#[tauri::command]
async fn set_theme(app: tauri::AppHandle, theme: String) -> Result<models::Settings, String> {
    let path = settings_path(&app)?;
    let mut current = settings::load(&path);
    current.theme = models::normalize_theme(&theme);
    settings::save(&path, &current)?;
    apply_native_theme(&app, &current.theme);
    Ok(current)
}

/// v3.6：强调色主题（gold 默认 / blue / amber / brick）。
///
/// 只写界面偏好：非法值一律归一化成 gold，不报错、不动扫描结果、不触发重扫。
/// 强调色不影响原生窗口明暗（那是 theme 字段的职责）。
#[tauri::command]
async fn set_accent(app: tauri::AppHandle, accent: String) -> Result<models::Settings, String> {
    let path = settings_path(&app)?;
    let mut current = settings::load(&path);
    current.accent = models::normalize_accent(&accent);
    settings::save(&path, &current)?;
    Ok(current)
}

/// v3.0：批量保存排版偏好 —— 三个层级一次性落盘（界面 / 正文阅读 / 卡片列表）。
///
/// 所有值在这里统一归一化：字体种类只认 hei / youyuan / system（v2.4 旧值静默改写）、
/// 缩放夹进 80..=150、正文 12..=24、卡片 10..=16，行距取最近一档（1.4 / 1.6 / 1.8），
/// 界面与正文字重都以 600 为界归到 400 / 700。
/// 不报错、不动扫描结果、不触发重扫；写盘失败由前端提示，不回滚界面。
#[tauri::command]
async fn save_typography_prefs(
    app: tauri::AppHandle,
    ui_font_family: String,
    ui_font_weight: u32,
    global_font_scale: u32,
    reader_font_size: u32,
    reader_line_height: f32,
    reader_font_weight: u32,
    card_font_size: u32,
    card_font_weight: u32,
    latin_font: bool,
) -> Result<models::Settings, String> {
    let path = settings_path(&app)?;
    let mut current = settings::load(&path);
    // 先排干 v2.3 遗留字段，避免它们在新值之后又被迁移逻辑覆盖
    current.migrate_legacy_typography();
    current.ui_font_family = models::normalize_ui_font_family(&ui_font_family);
    current.ui_font_weight = models::normalize_ui_font_weight(ui_font_weight);
    current.global_font_scale = models::clamp_global_font_scale(global_font_scale);
    current.reader_font_size = models::clamp_reader_font_size(reader_font_size);
    current.reader_line_height = models::normalize_reader_line_height(reader_line_height);
    current.reader_font_weight = models::normalize_reader_font_weight(reader_font_weight);
    current.card_font_size = models::clamp_card_font_size(card_font_size);
    current.card_font_weight = models::normalize_card_font_weight(card_font_weight);
    // v3.5：纯布尔开关，无非法值需要归一化
    current.latin_font = latin_font;
    settings::save(&path, &current)?;
    Ok(current)
}

/// 已安装卡片三种独立视觉装饰开关；全部默认开启，只影响本机真实已安装卡片。
#[tauri::command]
async fn save_installed_card_decor_prefs(
    app: tauri::AppHandle,
    card_bg_enabled: bool,
    side_bar_enabled: bool,
    corner_stripes_enabled: bool,
) -> Result<models::Settings, String> {
    let path = settings_path(&app)?;
    let mut current = settings::load(&path);
    current.installed_card_bg_enabled = card_bg_enabled;
    current.installed_card_bar_enabled = side_bar_enabled;
    current.installed_card_stripes_enabled = corner_stripes_enabled;
    settings::save(&path, &current)?;
    Ok(current)
}

/// 清空索引（设置 → 缓存）。下次启动会在后台自动重建，不会丢用户数据。
#[tauri::command]
async fn online_index_clear(app: tauri::AppHandle) -> Result<online_index::ClearReport, String> {
    tauri::async_runtime::spawn_blocking(move || online_index::clear_for_app(&app))
        .await
        .map_err(|e| format!("清理任务异常：{e}"))?
}

// ---------------- v1.0：批量标题翻译（online_titles_zh.json） ----------------

/// 开始批量翻译标题：后台单线程、**1 req/s**（复用 translator 的全局 FIFO 限速器）。
/// 只能由用户点按钮启动，绝不自动触发；已在跑时返回 `busy`。
#[tauri::command]
fn online_titles_translate_start(
    app: tauri::AppHandle,
    target_lang: Option<String>,
) -> Result<translator::TitleJobStatus, ApiFailure> {
    translator::start_title_job(app, target_lang)
}

/// 请求停止：当前这条请求跑完后退出，不会把在飞的 HTTP 请求掐断。
#[tauri::command]
fn online_titles_translate_stop(app: tauri::AppHandle) -> translator::TitleJobStatus {
    translator::stop_title_job(&app)
}

/// 批量标题翻译进度（含「已翻 / 待翻 / 失败」与一行状态）。
#[tauri::command]
async fn online_titles_translate_status(app: tauri::AppHandle) -> translator::TitleJobStatus {
    tauri::async_runtime::spawn_blocking(move || translator::title_job_status(&app))
        .await
        .unwrap_or_default()
}

/// 批量查询本地是否已有封面：返回 modId → 绝对路径
/// （前端用 @tauri-apps/api 的 convertFileSrc 转成 asset URL 给 <img>）
#[tauri::command]
async fn online_images_local(
    app: tauri::AppHandle,
    mod_ids: Vec<i64>,
) -> Vec<images::LocalImage> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut out = Vec::new();
        for id in mod_ids {
            if let Some((path, url)) = images::local_for(&app, id) {
                out.push(images::LocalImage { mod_id: id, path, url });
            }
        }
        out
    })
    .await
    .unwrap_or_default()
}

/// 后台补齐缺失封面：立即返回排队数量；全部下载完后发 online://images-ready 事件。
#[tauri::command]
async fn online_images_fetch(app: tauri::AppHandle, tasks: Vec<images::FetchTask>) -> usize {
    let queued: Vec<images::FetchTask> = tasks
        .into_iter()
        .filter(|t| t.url.trim().starts_with("https://"))
        .collect();
    if queued.is_empty() {
        return 0;
    }
    let count = queued.len();
    std::thread::spawn(move || images::download_batch(app, queued));
    count
}

/// 批量查询本地是否已有 Gallery 图集图片：返回命中项（modId + url + 绝对路径）。
/// 前端用 url 反查映射，路径经 convertFileSrc 转 asset URL 给 <img>。
#[tauri::command]
async fn online_gallery_images_local(
    app: tauri::AppHandle,
    items: Vec<images::GalleryImageQuery>,
) -> Vec<images::GalleryImageHit> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut out = Vec::new();
        for item in items {
            if let Some(path) = images::local_gallery(&app, item.mod_id, &item.url) {
                out.push(images::GalleryImageHit {
                    mod_id: item.mod_id,
                    url: item.url,
                    path,
                });
            }
        }
        out
    })
    .await
    .unwrap_or_default()
}

/// 后台补齐缺失的 Gallery 图集图片：立即返回排队数量；完成 / 失败分别发
/// `online://gallery-images-ready` / `online://gallery-images-failed` 事件。
#[tauri::command]
async fn online_gallery_images_fetch(app: tauri::AppHandle, tasks: Vec<images::GalleryImageTask>) -> usize {
    let queued: Vec<images::GalleryImageTask> = tasks
        .into_iter()
        .filter(|t| t.url.trim().starts_with("https://"))
        .collect();
    if queued.is_empty() {
        return 0;
    }
    let count = queued.len();
    std::thread::spawn(move || images::download_gallery_batch(app, queued));
    count
}

/// 封面同步结果：缓存复用复制 / 缺失下载并同时写缓存与安装目录
#[derive(serde::Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CoverSyncOutcome {
    /// `copied-from-cache` = 复用有效缓存复制到模组目录；`downloaded` = 缓存缺失/损坏，重新下载并写两处
    pub status: String,
    pub bytes: u64,
    pub cache_path: Option<String>,
    pub install_path: Option<String>,
}

/// 把有效封面同步到已安装模组目录的 `thumbnail.jpg`。
/// 复用现有图片缓存（images）与安装目录缩略图写入（`install::write_thumbnail`），不新建下载系统；
/// 不动 info.json，也不覆盖目录内其他文件。
#[tauri::command]
async fn online_cover_sync(
    app: tauri::AppHandle,
    mod_id: i64,
    kind: String,
    folder_name: String,
    url: Option<String>,
) -> Result<CoverSyncOutcome, String> {
    let root = settings::load_for_app(&app)
        .mod_root
        .filter(|r| !r.trim().is_empty())
        .ok_or_else(|| user_err("lib.modRootNotSet", json!({})))?;
    if kind != "local" && kind != "subscribed" {
        return Err(user_err("modOps.unknownKind", json!({ "kind": kind })));
    }
    let folder = folder_name.trim().to_string();
    if folder.is_empty() || folder.contains('/') || folder.contains('\\') || folder.contains("..") {
        return Err(user_err("modOps.illegalFolder", json!({})));
    }
    let mod_dir = PathBuf::from(&root).join(&kind).join(&folder);
    if !mod_dir.is_dir() {
        return Err(user_err("modOps.dirNotExist", json!({ "path": mod_dir.display().to_string() })));
    }

    let inner = tauri::async_runtime::spawn_blocking(move || {
        // 1. 读现有缓存：存在且魔数有效才复用，否则视为缺失/损坏走下载
        let cache_path = images::file_for(&app, mod_id).ok();
        let cached: Option<Vec<u8>> = cache_path
            .as_ref()
            .filter(|p| p.is_file())
            .and_then(|p| fs::read(p).ok())
            .filter(|b| images::looks_valid_image(b));

        let (bytes, cache_path_out, status): (Vec<u8>, Option<String>, String) = match cached {
            Some(b) => (
                b,
                cache_path.map(|p| p.display().to_string()),
                "copied-from-cache".to_string(),
            ),
            None => {
                let u = url.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                let Some(u) = u else {
                    return Err(user_err("cover.cacheInvalid", json!({ "modId": mod_id })));
                };
                let client = client(&app, true).map_err(|e| {
                    user_err("cover.network", json!({ "kind": e.kind, "message": e.message, "status": e.status }))
                })?;
                let bytes = client
                    .fetch_bytes(&u, images::MAX_IMAGE_BYTES)
                    .map_err(|e| user_err("cover.network", json!({ "kind": e.kind, "message": e.message, "status": e.status })))?;
                // 下载成功：先补应用缓存（与既有图片缓存同一目录/命名），并记入边车 URL
                let cache = images::store_bytes(&app, mod_id, &bytes, &u)?;
                (bytes, Some(cache), "downloaded".to_string())
            }
        };

        // 2. 写入模组安装目录 thumbnail.jpg（复用既有写入函数，不动 info.json 与其他文件）
        let install_path = install::write_thumbnail(&mod_dir, &bytes)?;

        log::info!(
            target: "image-cache",
            "封面同步 modId={} status={} bytes={} install={}",
            mod_id, status, bytes.len(), install_path
        );
        Ok(CoverSyncOutcome {
            status,
            bytes: bytes.len() as u64,
            cache_path: cache_path_out,
            install_path: Some(install_path),
        })
    })
    .await
    .map_err(|e| user_err("cover.syncFailed", json!({ "error": e.to_string() })))?;

    inner
}

static LOCAL_COVER_REFRESH_LOCK: Mutex<Vec<i64>> = Mutex::new(Vec::new());

/// 本地封面独立恢复结果：只写当前 Mod 文件夹，不要求先经过应用图片缓存。
#[derive(serde::Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LocalCoverOutcome {
    pub status: String,
    pub bytes: u64,
    pub install_path: Option<String>,
    pub source_url: Option<String>,
}

/// 本地详情页「重新获取封面」：现有官方 Detail 客户端 → Detail JSON 提取图片地址 →
/// 现有 `fetch_bytes` 下载 → 魔数校验 → 模组目录临时文件原子替换。
/// 不读/写 `image_cache`，不请求列表，不下载 Mod 压缩包。
#[tauri::command]
async fn local_cover_refresh(
    app: tauri::AppHandle,
    mod_id: i64,
    kind: String,
    folder_name: String,
) -> Result<LocalCoverOutcome, String> {
    if mod_id <= 0 {
        return Err(user_err("cover.missingModId", json!({})));
    }
    if kind != "local" && kind != "subscribed" {
        return Err(user_err("modOps.unknownKind", json!({ "kind": kind })));
    }
    let folder = folder_name.trim().to_string();
    if folder.is_empty() || folder.contains('/') || folder.contains('\\') || folder.contains("..") {
        return Err(user_err("modOps.illegalFolder", json!({})));
    }

    let root = settings::load_for_app(&app)
        .mod_root
        .filter(|r| !r.trim().is_empty())
        .ok_or_else(|| user_err("lib.modRootNotSet", json!({})))?;
    let root_canon = fs::canonicalize(&root)
        .map_err(|e| user_err("lib.modRootNotSet", json!({ "error": e.to_string() })))?;
    let kind_dir = root_canon.join(&kind);
    let raw_dir = kind_dir.join(&folder);
    if !raw_dir.is_dir() {
        return Err(user_err("modOps.dirNotExist", json!({ "path": raw_dir.display().to_string() })));
    }
    let mod_dir = fs::canonicalize(&raw_dir)
        .map_err(|e| user_err("modOps.dirNotExist", json!({ "path": raw_dir.display().to_string(), "error": e.to_string() })))?;
    if !mod_dir.starts_with(&kind_dir) {
        return Err(user_err("modOps.illegalFolder", json!({})));
    }

    {
        let mut guard = LOCAL_COVER_REFRESH_LOCK
            .lock()
            .map_err(|_| user_err("cover.busy", json!({ "modId": mod_id })))?;
        if guard.contains(&mod_id) {
            return Err(user_err("cover.busy", json!({ "modId": mod_id })));
        }
        guard.push(mod_id);
    }

    let inner = tauri::async_runtime::spawn_blocking(move || {
        let client = client(&app, true).map_err(|e| {
            user_err(
                "cover.detailFailed",
                json!({ "modId": mod_id, "kind": e.kind, "message": e.message, "status": e.status }),
            )
        })?;

        let detail = client.detail(mod_id).map_err(|e| {
            user_err(
                "cover.detailFailed",
                json!({ "modId": mod_id, "kind": e.kind, "message": e.message, "status": e.status }),
            )
        })?;
        let candidates = online::models::detail_cover_urls(&detail, mod_id);
        if candidates.is_empty() {
            return Err(user_err("cover.noDetailThumbnail", json!({ "modId": mod_id })));
        }

        // 首选 URL 失效（404 / 非图片）时，按提取顺序依次尝试备用候选；首张有效图即落盘。
        let mut last_error: Option<String> = None;
        let mut chosen: Option<(String, Vec<u8>)> = None;
        for url in &candidates {
            match client.fetch_bytes(url, images::MAX_IMAGE_BYTES) {
                Ok(bytes) if images::looks_valid_image(&bytes) => {
                    chosen = Some((url.clone(), bytes));
                    break;
                }
                Ok(bytes) => {
                    last_error = Some(user_err(
                        "cover.imageInvalid",
                        json!({ "modId": mod_id, "bytes": bytes.len() }),
                    ));
                }
                Err(e) => {
                    last_error = Some(user_err(
                        "cover.imageDownloadFailed",
                        json!({ "modId": mod_id, "kind": e.kind, "message": e.message, "status": e.status }),
                    ));
                }
            }
        }
        let (url, bytes) = chosen.ok_or_else(|| {
            last_error.unwrap_or_else(|| {
                user_err("cover.noDetailThumbnail", json!({ "modId": mod_id }))
            })
        })?;

        let install_path = install::write_thumbnail_atomic(&mod_dir, &bytes)?;
        log::info!(
            target: "local-cover-refresh",
            "本地封面恢复 modId={} bytes={} install={} url={}",
            mod_id,
            bytes.len(),
            install_path,
            url
        );
        Ok(LocalCoverOutcome {
            status: "refreshed".to_string(),
            bytes: bytes.len() as u64,
            install_path: Some(install_path),
            source_url: Some(url),
        })
    })
    .await;

    {
        let mut guard = LOCAL_COVER_REFRESH_LOCK
            .lock()
            .map_err(|_| user_err("cover.busy", json!({ "modId": mod_id })))?;
        guard.retain(|id| *id != mod_id);
    }

    inner
        .map_err(|e| user_err("cover.syncFailed", json!({ "error": e.to_string() })))?
}


#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct InstallAssets {
    /// 是否新写了 info.json（原本就有 = false）
    info_json_written: bool,
    info_json_path: Option<String>,
    /// 最终可用的缩略图文件名（jpg / png）；None = 没有缩略图
    thumbnail_name: Option<String>,
    message: String,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct InstallOutcome {
    install: install::InstallReport,
    downloaded_bytes: u64,
    /// info.json / 缩略图的补全结果（游戏识别模组依赖这两个文件）
    assets: InstallAssets,
    /// 是否已成功转入 local（本工具的最终形态）
    localized: bool,
    /// 最终所在目录（local 或 subscribed）
    final_dir: String,
    /// 最终写入 mod-status.json 的 Path（local//… 或 subscribed//…）
    final_path: String,
    /// mod-status.json 的写入结果说明
    status_note: String,
    status_backup_path: Option<String>,
    /// 文件已就位，但状态登记被推迟到游戏退出后（游戏运行中门禁拒绝写入）
    pending_registration: bool,
    /// 安装后本地状态如何被游戏识别，给出明确预期
    note: String,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct StagedOutcome {
    /// 稳定任务键（在线模组为 WorkshopID 字符串），手动安装命令按它精确指定。
    key: String,
    workshop_id: i64,
    title: String,
    /// 载荷所在的独立暂存目录（游戏盘 `.aoe2mm-staging/pending-install/<key>`）。
    staging_dir: String,
    /// 预计的 subscribed 目录名（由 id+标题确定性计算，第二阶段仍以后端计算为准）。
    planned_folder: String,
    /// 面向用户的阶段说明（错误码协议串，由前端翻译）。
    note: String,
}

#[derive(serde::Serialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
enum InstallCommandResponse {
    Completed { outcome: InstallOutcome },
    Paused { download: download::DownloadOutcome },
    /// R280：游戏运行期间只完成下载/校验/信息补全并暂存，等待用户退出游戏后手动安装。
    Staged { staged: StagedOutcome },
}

/// 把最终形态**一次性**写进 mod-status.json：
/// - localized = true  → 写 local//（Path 直接改成最终值，不产生 subscribed// 中间态）
/// - localized = false → 写 subscribed//（转本地失败时的兜底，模组仍然可用）
fn write_final_status(
    status_path: &std::path::Path,
    backup_dir: &std::path::Path,
    mod_id: i64,
    title: &str,
    folder_name: &str,
    localized: bool,
    skip_process_check: bool,
) -> Result<(String, Option<String>), String> {
    if localized {
        let kind = "local";
        let sel = presets::ModSelector {
            workshop_id: u64::try_from(mod_id).ok(),
            path: install::status_rel_path(kind, folder_name),
        };
        let o = presets::localize_record(
            status_path,
            backup_dir,
            &sel,
            folder_name,
            title,
            skip_process_check,
        )?;
        // 覆盖安装后刷新 LastUpdate：工具自己的「批量更新检测」靠它判断是否已是最新，
        // 否则刚更新完的模组会因为本地时间戳仍是旧的而被再次误报为可更新
        let _ = presets::touch_last_update(status_path, backup_dir, &sel, skip_process_check);
        let mut parts: Vec<String> = Vec::new();
        if o.record_added {
            parts.push(user_err("install.recordAdded", json!({})));
        } else if o.path_updated {
            parts.push(user_err("install.recordPathUpdated", json!({})));
        } else {
            parts.push(user_err("install.recordAlreadyLatest", json!({})));
        }
        if o.workshop_id_cleared {
            parts.push(user_err("install.workshopIdCleared", json!({})));
        }
        if o.unsub_cleared {
            parts.push(user_err("install.unsubRemoved", json!({})));
        }
        Ok((parts.join("；"), o.backup_path))
    } else {
        let rec = presets::NewRecord {
            workshop_id: u64::try_from(mod_id).unwrap_or(0),
            title: title.to_string(),
            path: install::status_rel_path("subscribed", folder_name),
            enabled: true,
        };
        let o = presets::register_mod(status_path, backup_dir, &rec, skip_process_check)?;
        Ok((o.message, o.backup_path))
    }
}

// ---------------- 下载与安装 ----------------

static CANCEL_FLAG: AtomicBool = AtomicBool::new(false);

#[derive(Clone)]
struct TaskControl {
    pause: Arc<AtomicBool>,
}

static TASK_CONTROLS: LazyLock<Mutex<HashMap<String, TaskControl>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone)]
struct ResumeRecord {
    work_dir: String,
    zip_path: String,
    expected_total: u64,
}

static RESUME_RECORDS: LazyLock<Mutex<HashMap<String, ResumeRecord>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// R280：同一暂存任务的手动安装串行锁，防止重复点击导致重复移动/登记。
static STAGED_IN_FLIGHT: LazyLock<Mutex<std::collections::HashSet<String>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

#[tauri::command]
fn online_pause_install(task_id: String) {
    if let Some(control) = TASK_CONTROLS.lock().ok().and_then(|map| map.get(&task_id).cloned()) {
        control.pause.store(true, Ordering::SeqCst);
    }
}

#[tauri::command]
fn online_clear_resume(task_id: String) {
    if let Some(record) = RESUME_RECORDS.lock().ok().and_then(|mut map| map.remove(&task_id)) {
        download::cleanup(&record.work_dir);
    }
}

#[tauri::command]
fn online_cancel_install() {
    CANCEL_FLAG.store(true, Ordering::SeqCst);
}

/// 完整流程：取签名下载地址 → 临时目录下载 → 校验 ZIP → 解压到根目录下的暂存区
/// → 结构校验 → 原子改名安装。任何一步失败都会清理暂存文件，不触碰已有模组。
#[tauri::command]
async fn online_install(
    app: tauri::AppHandle,
    task_id: String,
    resume: bool,
    mod_id: i64,
    title: String,
    force: bool,
    tag_ids: Option<Vec<i64>>,
    tag_names: Option<Vec<String>>,
    // 官方 Detail 里的作者（写进 info.json）
    author: Option<String>,
    // 官方 Detail 里的描述（原样 HTML 即可，与游戏自己写的一致）
    description: Option<String>,
    // 官方缩略图地址；解压包里没缩略图时用它兜底
    thumbnail_url: Option<String>,
) -> Result<InstallCommandResponse, ApiFailure> {
    let root = mod_root(&app)?;
    let client = client(&app, true)?;
    CANCEL_FLAG.store(false, Ordering::SeqCst);

    let pause_flag = Arc::new(AtomicBool::new(false));
    TASK_CONTROLS
        .lock()
        .map(|mut map| {
            map.insert(
                task_id.clone(),
                TaskControl { pause: pause_flag.clone() },
            )
        })
        .map_err(|e| ApiFailure::new("install", user_err("install.taskFailed", json!({ "error": e.to_string() })), None))?;
    let remove_control = || {
        if let Ok(mut map) = TASK_CONTROLS.lock() {
            map.remove(&task_id);
        }
    };

    let resume_context = if resume {
        RESUME_RECORDS
            .lock()
            .ok()
            .and_then(|mut map| map.remove(&task_id))
            .map(|record| download::ResumeContext {
                work_dir: std::path::PathBuf::from(record.work_dir),
                zip_path: std::path::PathBuf::from(record.zip_path),
                expected_total: record.expected_total,
            })
    } else {
        None
    };
    if resume && resume_context.is_none() {
        remove_control();
        return Err(ApiFailure::new("invalid", user_err("download.resumeMissing", json!({})), None));
    }
    // 归属判断只看软件自己的元数据：早先装过 = 更新，从未记录 = 外来目录
    let stored_meta = metadata::load_for_app(&app);
    let owned_before = stored_meta.mods.contains_key(&mod_id.to_string());
    // 「更新到最新版」只传 modId / title：分类信息缺失时沿用上次安装记录，
    // 否则会把已有的官方 Tag 覆盖成空，分类与徽章一起丢失
    let stored = stored_meta.mods.get(&mod_id.to_string());
    let title = if title.trim().is_empty() {
        stored.map(|m| m.title.clone()).unwrap_or(title)
    } else {
        title
    };
    let tag_ids = match tag_ids {
        Some(list) if !list.is_empty() => Some(list),
        _ => stored.map(|m| m.tag_ids.clone()).filter(|list| !list.is_empty()),
    };
    let tag_names = match tag_names {
        Some(list) if !list.is_empty() => Some(list),
        _ => stored.map(|m| m.tag_names.clone()).filter(|list| !list.is_empty()),
    };

    let cookie_ok = client;
    let app_for_task = app.clone();
    let root_for_task = root.clone();
    let task_id_for_resume = task_id.clone();

    let spawn_result = tauri::async_runtime::spawn_blocking(move || -> Result<InstallCommandResponse, ApiFailure> {
        let download_url = cookie_ok.download_url(mod_id)?;

        let outcome = download::download_zip(
            &app_for_task,
            mod_id,
            &download_url,
            &CANCEL_FLAG,
            Some(&pause_flag),
            resume_context.as_ref(),
        )?;
        if outcome.status == "paused" {
            if let Ok(mut map) = RESUME_RECORDS.lock() {
                map.insert(
                    task_id_for_resume.clone(),
                    ResumeRecord {
                        work_dir: outcome.work_dir.clone(),
                        zip_path: outcome.zip_path.clone(),
                        expected_total: outcome.total,
                    },
                );
            }
            return Ok(InstallCommandResponse::Paused { download: outcome });
        }
        let staging_base = root_for_task
            .join(".aoe2mm-staging")
            .join(format!("{mod_id}-{}", scan::now_ms()));

        let cleanup_paths = || {
            download::cleanup(&outcome.work_dir);
            let _ = fs::remove_dir_all(&staging_base);
        };

        let extract_dir = staging_base.join("extracted");
        let extract_result = install::extract_zip(
            std::path::Path::new(&outcome.zip_path),
            &extract_dir,
        );
        let (files, extracted_bytes) = match extract_result {
            Ok(v) => v,
            Err(e) => {
                cleanup_paths();
                return Err(ApiFailure::new("invalid", user_err("install.verifyFailed", json!({ "error": e.to_string() })), None));
            }
        };

        let mod_root_dir = install::detect_mod_root(&extract_dir);
        if let Err(e) = install::validate_structure(&mod_root_dir) {
            cleanup_paths();
            return Err(ApiFailure::new("invalid", user_err("install.contentCheckFailed", json!({ "error": e.to_string() })), None));
        }

        // R280：游戏运行期间只做下载/解压/校验/信息补全，然后落入独立暂存目录，
        // 不移动到 local/subscribed、不写 mod-status.json、不做正式元数据登记。
        // 游戏退出后必须由用户显式调用 install_staged_mod，不自动安装。
        if presets::game_process_running().is_some() {
            // 信息补全在移动前对解压根目录执行（与正式安装路径同一组函数，失败仅告警不阻断）。
            let info = install::ensure_info_json(
                &mod_root_dir,
                &title,
                author.as_deref().unwrap_or(""),
                description.as_deref().unwrap_or(""),
            );
            if let Err(e) = info {
                log::warn!(target: "install", "暂存前生成 info.json 失败（不阻断暂存）：{e}");
            }
            if !install::has_thumbnail(&mod_root_dir) {
                if let Some(url) = thumbnail_url.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
                    if let Ok(bytes) = cookie_ok.fetch_bytes(url, 8 * 1024 * 1024) {
                        if let Err(e) = install::write_thumbnail(&mod_root_dir, &bytes) {
                            log::warn!(target: "install", "暂存前写入缩略图失败：{e}");
                        }
                    }
                }
            }
            let _ = install::normalize_thumbnail_extension(&mod_root_dir);

            let key = mod_id.to_string();
            let planned_folder = install::install_dir_name(mod_id, &title);
            let staged_dir = pending_registry::safe_staging_dir(&root_for_task, &key)
                .map_err(|e| ApiFailure::new("install", e, None))?;
            let staging_root = pending_registry::staging_root(&root_for_task);
            fs::create_dir_all(&staging_root).map_err(|e| {
                ApiFailure::new(
                    "install",
                    user_err("install.subscribedCreateFailed", json!({ "error": e.to_string() })),
                    None,
                )
            })?;

            if staged_dir.exists() {
                // 仅当旧暂存载荷确实由本管理器同一任务登记时，才允许用新下载替换；
                // 无法确认归属（无 staged 记录）时绝不删除/覆盖，保留双方并报冲突。
                let owned_staged = pending_registry::list_for_app(&app_for_task)
                    .iter()
                    .any(|e| e.key == key && e.phase == pending_registry::Phase::StagedInstall);
                if !owned_staged {
                    return Err(ApiFailure::new(
                        "install",
                        user_err(
                            "install.targetAlreadyExists",
                            json!({ "path": staged_dir.display().to_string() }),
                        ),
                        None,
                    ));
                }
            }

            // 新载荷此时已在一次性解压目录里完成解压、结构校验与 info/缩略图补全；
            // 替换采用「旧目录改名备份 → 新目录就位」，旧载荷在新载荷就位前始终可用。
            let replaced_backup = pending_registry::replace_staged_payload(&mod_root_dir, &staged_dir)
                .map_err(|e| {
                    cleanup_paths();
                    ApiFailure::new("install", e, None)
                })?;
            // 载荷已移到 pending-install；清理本次下载 ZIP 与一次性解压父目录，不碰暂存目录。
            cleanup_paths();

            if let Err(e) = pending_registry::upsert_staged_for_app(
                &app_for_task,
                mod_id,
                &title,
                &planned_folder,
                "subscribed",
                &staged_dir,
                force,
                tag_ids.clone(),
                tag_names.clone(),
                author.clone(),
                description.clone(),
                thumbnail_url.clone(),
            ) {
                // 记录没写成 → 把载荷还原成替换前的状态，避免磁盘与 JSON 指向不同版本。
                pending_registry::rollback_staged_payload(&mod_root_dir, &staged_dir, &replaced_backup);
                log::error!(target: "install", "暂存任务持久化失败，已回滚载荷：{e}");
                return Err(ApiFailure::new("install", e, None));
            }
            // 持久化成功后才丢弃旧载荷备份。
            pending_registry::discard_replaced_payload(&replaced_backup);

            log::info!(target: "install", "modId={mod_id} 游戏运行中，已暂存等待手动安装：{}", staged_dir.display());
            return Ok(InstallCommandResponse::Staged {
                staged: StagedOutcome {
                    key,
                    workshop_id: mod_id,
                    title,
                    staging_dir: staged_dir.display().to_string(),
                    planned_folder,
                    // 具体用户文案由前端按 phase=staged 提供（本轮后端不新增 i18n key）。
                    note: String::new(),
                },
            });
        }

        let install_result = install::install(&mod_root_dir, &root_for_task, mod_id, &title, force, owned_before);
        let report = match install_result {
            Ok(r) => r,
            Err(e) => {
                cleanup_paths();
                return Err(ApiFailure::new("install", e, None));
            }
        };

        cleanup_paths();
        let _ = files;

        // 补全游戏识别所需的文件（必须在写 mod-status.json 之前）：
        //  ① info.json：自己下载的 zip 里常常没有，游戏靠它拿 Title / Author / Description
        //  ② 缩略图：png 改名为 jpg；都没有就用 API 的缩略图地址下载成 thumbnail.jpg
        let target_dir = std::path::Path::new(&report.target_dir);
        let info = install::ensure_info_json(
            target_dir,
            &title,
            author.as_deref().unwrap_or(""),
            description.as_deref().unwrap_or(""),
        );
        let mut thumbnail_name = install::normalize_thumbnail_extension(target_dir);
        let mut thumb_note = match &thumbnail_name {
            Some(name) => user_err("install.thumbnailPresent", json!({ "name": name })),
            None => user_err("install.thumbnailNone", json!({})),
        };
        if !install::has_thumbnail(target_dir) {
            if let Some(url) = thumbnail_url.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
                match cookie_ok.fetch_bytes(url, 8 * 1024 * 1024) {
                    Ok(bytes) => match install::write_thumbnail(target_dir, &bytes) {
                        Ok(path) => {
                            thumbnail_name = Some("thumbnail.jpg".to_string());
                            thumb_note = user_err("install.thumbnailDownloaded", json!({ "path": path }));
                        }
                        Err(e) => thumb_note = user_err("install.thumbnailWriteFailed", json!({ "error": e })),
                    },
                    Err(e) => thumb_note = user_err("install.thumbnailDownloadFailed", json!({ "error": e.message })),
                }
            }
        }
        let (info_json_written, info_json_path, info_note) = match info {
            Ok(install::InfoAction::Written(path)) => (
                true,
                Some(path.clone()),
                user_err("install.infoJsonWritten", json!({ "path": path })),
            ),
            Ok(install::InfoAction::AlreadyExists) => {
                (false, None, user_err("install.infoJsonExists", json!({})))
            }
            Err(e) => {
                log::warn!(target: "install", "生成 info.json 失败（模组可能不被游戏识别）：{e}");
                (false, None, user_err("install.infoJsonFailed", json!({ "error": e })))
            }
        };
        let assets = InstallAssets {
            info_json_written,
            info_json_path,
            thumbnail_name,
            message: format!("{info_note}；{thumb_note}"),
        };

        let folder_name = std::path::Path::new(&report.target_dir)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();

        // ⑤ 最终形态：移交 local/（失败则保留在 subscribed，照常登记，模组仍然可用）
        let mut localized = false;
        let mut final_dir = report.target_dir.clone();
        let mut final_folder = folder_name.clone();
        let mut final_path = install::status_rel_path("subscribed", &folder_name);
        let mut localize_note = String::new();
        let mut localize_target: Option<install::LocalizeTarget> = None;
        match install::resolve_localize_target(
            &root_for_task,
            mod_id,
            Some(&folder_name),
            owned_before || force,
        ) {
            Ok(target) => match install::move_to_local(&target) {
                Ok(backup) => {
                    localized = true;
                    final_dir = target.to.display().to_string();
                    final_folder = target.folder_name.clone();
                    final_path = install::status_rel_path("local", &final_folder);
                    localize_target = Some(target);
                    if let Some(backup) = backup {
                        localize_note = user_err(
                            "install.localBackupNote",
                            json!({ "path": backup.display().to_string() }),
                        );
                    }
                    log::info!(target: "install", "modId={mod_id} 已转入本地目录：{final_dir}");
                }
                Err(e) => {
                    localize_note = user_err(
                        "install.localizeFailed",
                        json!({ "error": e.to_string() }),
                    );
                    log::warn!(target: "install", "modId={mod_id} {localize_note}");
                }
            },
            Err(e) => {
                localize_note = user_err(
                    "install.localizeFailed",
                    json!({ "error": e.to_string() }),
                );
                log::warn!(target: "install", "modId={mod_id} {localize_note}");
            }
        }

        // ⑥ 写 mod-status.json。游戏运行期间门禁会拒绝写入：此时不回退、不重试，
        //    把「文件已就位、登记待完成」持久化到管理器自己的待登记队列，游戏退出后再合并。
        let status_path = root_for_task.join(presets::STATUS_FILE);
        let backup_dir =
            presets::backups_dir_for(&app_for_task).map_err(|e| ApiFailure::new("install", e, None))?;
        let pending_kind = if localized { "local" } else { "subscribed" };
        let game_running = presets::game_process_running().is_some();

        let (status_note, status_backup_path, pending_registration) = if game_running {
            // 游戏运行中：不写状态文件、不回退目录、不做无意义重试。
            match pending_registry::upsert_for_app(
                &app_for_task,
                mod_id,
                &title,
                &final_folder,
                pending_kind,
                &final_path,
                true,
            ) {
                Ok(()) => (
                    user_err("install.deferredPending", json!({ "path": final_path })),
                    None,
                    true,
                ),
                Err(pe) => {
                    return Err(ApiFailure::new(
                        "install",
                        user_err(
                            "pending.persistFailed",
                            json!({ "path": final_dir, "error": pe }),
                        ),
                        None,
                    ))
                }
            }
        } else {
            match write_final_status(
                &status_path,
                &backup_dir,
                mod_id,
                &title,
                &final_folder,
                localized,
                false,
            ) {
                Ok(v) => (v.0, v.1, false),
                Err(e) => {
                    // 竞态兜底：预检后游戏才启动，被叶子门禁拦截（preset.gameRunning）。
                    // 同样按待登记处理，不走回退 + 重试。
                    if e.starts_with("aoe2mm:err:preset.gameRunning") {
                        match pending_registry::upsert_for_app(
                            &app_for_task,
                            mod_id,
                            &title,
                            &final_folder,
                            pending_kind,
                            &final_path,
                            true,
                        ) {
                            Ok(()) => (
                                user_err("install.deferredPending", json!({ "path": final_path })),
                                None,
                                true,
                            ),
                            Err(pe) => {
                                return Err(ApiFailure::new(
                                    "install",
                                    user_err(
                                        "pending.persistFailed",
                                        json!({ "path": final_dir, "error": pe }),
                                    ),
                                    None,
                                ))
                            }
                        }
                    } else {
                        log::error!(target: "install", "modId={mod_id} 写 mod-status.json 失败：{e}");
                        // 回滚：已 move 就把目录挪回 subscribed，保证“文件位置”与“记录 Path”一致
                        let rollback_note = if let Some(target) = localize_target.as_ref() {
                            match install::revert_localize(target) {
                                Ok(()) => {
                                    localized = false;
                                    final_dir = target.from.display().to_string();
                                    final_folder = folder_name.clone();
                                    final_path = install::status_rel_path("subscribed", &folder_name);
                                    user_err("install.rolledBackToSubscribed", json!({}))
                                }
                                Err(back) => user_err("install.rollbackFailed", json!({ "error": back })),
                            }
                        } else {
                            user_err("install.alreadyInSubscribed", json!({}))
                        };
                        match write_final_status(
                            &status_path,
                            &backup_dir,
                            mod_id,
                            &title,
                            &final_folder,
                            false,
                            false,
                        ) {
                            Ok((note, backup)) => (
                                user_err(
                                    "install.statusRetryNote",
                                    json!({
                                        "note": note,
                                        "error": e,
                                        "rollback": rollback_note,
                                    }),
                                ),
                                backup,
                                false,
                            ),
                            Err(e2) => {
                                return Err(ApiFailure::new(
                                    "install",
                                    user_err(
                                        "install.statusWriteFailed",
                                        json!({
                                            "path": final_dir,
                                            "error": e,
                                            "retryError": e2,
                                            "rollback": rollback_note,
                                        }),
                                    ),
                                    None,
                                ))
                            }
                        }
                    }
                }
            }
        };

        // ⑦ 记录官方分类：下次扫描优先用它，缺失时才走本地特征扫描
        let record = metadata::ModMeta {
            mod_id,
            title: title.clone(),
            tag_ids: tag_ids.unwrap_or_default(),
            tag_names: tag_names.unwrap_or_default(),
            folder_name: if final_folder.is_empty() {
                None
            } else {
                Some(final_folder.clone())
            },
            installed_at_ms: scan::now_ms(),
            source: "api.ageofempires.com".to_string(),
        };
        match metadata::upsert_for_app(&app_for_task, record) {
            Ok(path) => log::info!(
                target: "metadata",
                "已记录模组分类：modId={mod_id} -> {}",
                path.display()
            ),
            Err(e) => log::warn!(
                target: "metadata",
                "写入 mod_metadata.json 失败，该模组的分类将退回本地特征推断：{e}"
            ),
        }

        let mut note_parts = vec![
            user_err(
                "install.extractedSummary",
                json!({ "files": files, "bytes": extracted_bytes }),
            ),
            assets.message.clone(),
        ];
        if localized {
            note_parts.push(user_err(
                "install.localizedNote",
                json!({ "folder": final_folder }),
            ));
            if !localize_note.is_empty() {
                note_parts.push(localize_note.clone());
            }
        } else {
            note_parts.push(localize_note.clone());
        }
        note_parts.push(status_note.clone());
        let note = note_parts.join("；");

        Ok(InstallCommandResponse::Completed {
            outcome: InstallOutcome {
                install: report,
                downloaded_bytes: outcome.bytes,
                assets,
                localized,
                final_dir,
                final_path,
                status_note,
                status_backup_path,
                pending_registration,
                note,
            },
        })
    })
    .await;
    let result = spawn_result.map_err(|e| ApiFailure::new("internal", user_err("install.taskFailed", json!({ "error": e.to_string() })), None));

    remove_control();
    result?
}

// ---------------- 卸载（只做本地清理，不向官方发任何请求） ----------------

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct UninstallReport {
    mod_id: i64,
    folder_name: String,
    removed_dir: String,
    file_count: u64,
    bytes: u64,
    status_record_removed: bool,
    status_backup_path: Option<String>,
    metadata_removed: bool,
    /// 保留的旧版本备份目录（`.bak-*`），仅用于提示
    version_backups: Vec<String>,
    message: String,
}

/// 本地清理（不向官方发任何请求）：
/// ① 游戏运行中直接中止 + 校验目标（失败时本地什么都没动）
/// ② 只删那一个目录 ③ 清 `mod-status.json` 记录与 `Unsub` 残留 ④ 清分类元数据
#[tauri::command]
async fn online_uninstall(
    app: tauri::AppHandle,
    mod_id: i64,
    folder_name: Option<String>,
) -> Result<UninstallReport, ApiFailure> {
    let root = mod_root(&app)?;
    let backup_dir =
        presets::backups_dir_for(&app).map_err(|e| ApiFailure::new("install", e, None))?;
    let handle = app.clone();

    // ① 先做本地校验（不删任何东西）：校验失败就直接拒绝
    let check_root = root.clone();
    let check_folder = folder_name.clone();
    let target =
        tauri::async_runtime::spawn_blocking(move || -> Result<install::UninstallTarget, ApiFailure> {
            presets::ensure_game_closed(false).map_err(|e| ApiFailure::new("install", e, None))?;
            install::resolve_uninstall_target(&check_root, mod_id, check_folder.as_deref())
                .map_err(|e| ApiFailure::new("install", e, None))
        })
        .await
        .map_err(|e| ApiFailure::new("internal", user_err("uninstall.verifyFailed", json!({ "error": e.to_string() })), None))??;

    tauri::async_runtime::spawn_blocking(move || -> Result<UninstallReport, ApiFailure> {
        // ② 只删这一个目录
        let (file_count, bytes) =
            install::uninstall(&target).map_err(|e| ApiFailure::new("install", e, None))?;

        // ③ 清 mod-status.json 记录（开头已确认游戏未运行，这里不必重复检测进程）
        let status_path = root.join(presets::STATUS_FILE);
        let sel = presets::ModSelector {
            workshop_id: u64::try_from(mod_id).ok(),
            path: install::status_rel_path(&target.kind, &target.folder_name),
        };
        let (status_record_removed, status_backup_path, status_note) =
            match presets::remove_record(&status_path, &backup_dir, &sel, true) {
                Ok(r) => (
                    r.removed,
                    r.backup_path,
                    if r.removed {
                        user_err("uninstall.recordRemoved", json!({}))
                    } else {
                        user_err("uninstall.recordNotPresent", json!({}))
                    },
                ),
                Err(e) => {
                    log::warn!(target: "mod-status", "modId={mod_id} 记录清理失败：{e}");
                    (
                        false,
                        None,
                        user_err("uninstall.recordCleanupFailed", json!({ "error": e })),
                    )
                }
            };

        // ④ 清软件自己的分类元数据
        let metadata_removed = match metadata::remove_for_app(&handle, mod_id) {
            Ok(v) => v,
            Err(e) => {
                log::warn!(target: "metadata", "modId={mod_id} 元数据删除失败：{e}");
                false
            }
        };

        let version_backups = install::list_version_backups(&target.parent, &target.folder_name);

        let mut parts = vec![user_err("uninstall.deletedDir", json!({ "dir": target.dir.display().to_string(), "files": file_count, "bytes": bytes }))];
        parts.push(status_note);
        if metadata_removed {
            parts.push(user_err("uninstall.metadataCleaned", json!({})));
        }
        if !version_backups.is_empty() {
            parts.push(user_err("uninstall.keptBackups", json!({ "count": version_backups.len(), "backups": version_backups.join(" / ") })));
        }
        if let Some(backup) = &status_backup_path {
            parts.push(user_err("uninstall.statusBackup", json!({ "path": backup })));
        }
        let message = parts.join("；");
        log::info!(target: "install", "modId={mod_id} 卸载完成：{message}");

        Ok(UninstallReport {
            mod_id,
            folder_name: target.folder_name,
            removed_dir: target.dir.display().to_string(),
            file_count,
            bytes,
            status_record_removed,
            status_backup_path,
            metadata_removed,
            version_backups,
            message,
        })
    })
    .await
    .map_err(|e| ApiFailure::new("internal", user_err("uninstall.taskFailed", json!({ "error": e.to_string() })), None))?
}

// ---------------- 本地页：删除任意来源的模组 + 在线页安装索引 ----------------

/// 删除本地模组文件（不向官方发任何请求）：
/// ① 游戏运行中直接中止 + 校验目标（失败时本地什么都没动）
/// ② 只删那一个目录 ③ 清 `mod-status.json` 记录与 `Unsub` 残留 ④ 清分类元数据（有 WorkshopID 时）
#[tauri::command]
async fn delete_mod_files(
    app: tauri::AppHandle,
    kind: String,
    folder_name: String,
    workshop_id: Option<u64>,
) -> Result<UninstallReport, ApiFailure> {
    let root = mod_root(&app)?;
    let backup_dir =
        presets::backups_dir_for(&app).map_err(|e| ApiFailure::new("install", e, None))?;
    let handle = app.clone();
    let valid_id = workshop_id.filter(|id| *id > 0);
    let mod_id = valid_id.map(|id| id as i64).unwrap_or(0);

    // ① 先做本地校验（不删任何东西）：校验失败就直接拒绝
    let check_root = root.clone();
    let check_kind = kind.clone();
    let check_folder = folder_name.clone();
    let target =
        tauri::async_runtime::spawn_blocking(move || -> Result<install::UninstallTarget, ApiFailure> {
            presets::ensure_game_closed(false).map_err(|e| ApiFailure::new("install", e, None))?;
            install::resolve_delete_target(&check_root, &check_kind, &check_folder)
                .map_err(|e| ApiFailure::new("install", e, None))
        })
        .await
        .map_err(|e| ApiFailure::new("internal", user_err("uninstall.deleteVerifyFailed", json!({ "error": e.to_string() })), None))??;

    tauri::async_runtime::spawn_blocking(move || -> Result<UninstallReport, ApiFailure> {
        // ② 只删这一个目录
        let (file_count, bytes) =
            install::uninstall(&target).map_err(|e| ApiFailure::new("install", e, None))?;

        // ③ 清 mod-status.json 记录（开头已确认游戏未运行）
        let status_path = root.join(presets::STATUS_FILE);
        let sel = presets::ModSelector {
            workshop_id: valid_id,
            path: install::status_rel_path(&target.kind, &target.folder_name),
        };
        let (status_record_removed, status_backup_path, status_note) =
            match presets::remove_record(&status_path, &backup_dir, &sel, true) {
                Ok(r) => (
                    r.removed,
                    r.backup_path,
                    if r.removed {
                        user_err("uninstall.recordRemoved", json!({}))
                    } else {
                        user_err("uninstall.recordNotPresent", json!({}))
                    },
                ),
                Err(e) => {
                    log::warn!(target: "mod-status", "{} 记录清理失败：{e}", target.folder_name);
                    (
                        false,
                        None,
                        user_err("uninstall.recordCleanupFailed", json!({ "error": e })),
                    )
                }
            };

        // ④ 清软件自己的分类元数据
        // 订阅模组：按 mod_id 删除；第三方本地模组：按 folder_name 删除 local:: key
        let metadata_removed = if mod_id > 0 {
            metadata::remove_for_app(&handle, mod_id).unwrap_or_else(|e| {
                log::warn!(target: "metadata", "modId={mod_id} 元数据删除失败：{e}");
                false
            })
        } else if target.kind == "local" {
            metadata::remove_local_for_app(&handle, &target.folder_name).unwrap_or_else(|e| {
                log::warn!(target: "metadata", "local/{} 元数据删除失败：{e}", target.folder_name);
                false
            })
        } else {
            false
        };

        let version_backups = install::list_version_backups(&target.parent, &target.folder_name);

        let mut parts = vec![user_err("uninstall.deletedDir", json!({ "dir": target.dir.display().to_string(), "files": file_count, "bytes": bytes }))];
        parts.push(status_note);
        if metadata_removed {
            parts.push(user_err("uninstall.metadataCleaned", json!({})));
        }
        if !version_backups.is_empty() {
            parts.push(user_err("uninstall.keptBackups", json!({ "count": version_backups.len(), "backups": version_backups.join(" / ") })));
        }
        if let Some(backup) = &status_backup_path {
            parts.push(user_err("uninstall.statusBackup", json!({ "path": backup })));
        }
        let message = parts.join("；");
        log::info!(target: "install", "删除完成：{message}");

        Ok(UninstallReport {
            mod_id,
            folder_name: target.folder_name,
            removed_dir: target.dir.display().to_string(),
            file_count,
            bytes,
            status_record_removed,
            status_backup_path,
            metadata_removed,
            version_backups,
            message,
        })
    })
    .await
    .map_err(|e| ApiFailure::new("internal", user_err("uninstall.deleteTaskFailed", json!({ "error": e.to_string() })), None))?
}

/// 在线页用：本机已安装索引（WorkshopID → 目录/来源）。只读目录名与元数据，不做特征扫描。
#[tauri::command]
async fn installed_local_index(
    app: tauri::AppHandle,
) -> Result<Vec<models::InstalledIndexEntry>, String> {
    let root = settings::load_for_app(&app)
        .mod_root
        .filter(|r| !r.trim().is_empty())
        .ok_or_else(|| user_err("lib.modRootNotSet", json!({})))?;
    let meta = metadata::load_for_app(&app);
    tauri::async_runtime::spawn_blocking(move || {
        scan::installed_index(PathBuf::from(root).as_path(), &meta)
    })
    .await
    .map_err(|e| user_err("index.taskFailed", json!({ "error": e.to_string() })))
}

/// 列出尚未完成状态登记的待办（文件已就位、等待游戏退出后合并）。
#[tauri::command]
async fn list_pending_registrations(
    app: tauri::AppHandle,
) -> Result<Vec<pending_registry::PendingEntry>, String> {
    Ok(pending_registry::list_for_app(&app))
}

/// R280：用户手动完成单条 R278 遗留「待登记」任务。
/// 只处理指定 key 且 phase=status_pending 的记录；游戏运行中由存储层直接拒绝。
#[tauri::command]
async fn complete_pending_registration(
    app: tauri::AppHandle,
    key: String,
) -> Result<pending_registry::ReconcileReport, String> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        pending_registry::complete_status_pending_for_app(&handle, &key)
    })
    .await
    .map_err(|e| user_err("pending.taskFailed", json!({ "error": e.to_string() })))?
}

/// R280：游戏退出后，用户对一条「待安装」暂存任务显式点击安装。
///
/// 事务顺序：阶段/暂存路径校验 → 游戏进程门禁 → 正式目录冲突保护 →
/// 同卷移动到 subscribed → 尝试本地化 local → 写 mod-status.json → 写分类元数据 →
/// 全部成功才删除暂存记录。任一移动后步骤失败，文件保留在正式目录并转回
/// status_pending，绝不回滚删除用户文件，也不谎报成功。
#[tauri::command]
async fn install_staged_mod(
    app: tauri::AppHandle,
    key: String,
) -> Result<InstallOutcome, ApiFailure> {
    {
        let mut in_flight = STAGED_IN_FLIGHT
            .lock()
            .map_err(|e| ApiFailure::new("internal", user_err("install.taskFailed", json!({ "error": e.to_string() })), None))?;
        if !in_flight.insert(key.clone()) {
            return Err(ApiFailure::new(
                "install",
                user_err("install.taskFailed", json!({ "error": "该任务正在安装中，请勿重复点击" })),
                None,
            ));
        }
    }

    let handle = app.clone();
    let key_for_worker = key.clone();
    let join = tauri::async_runtime::spawn_blocking(move || {
        install_staged_blocking(&handle, &key_for_worker)
    })
    .await;

    if let Ok(mut in_flight) = STAGED_IN_FLIGHT.lock() {
        in_flight.remove(&key);
    }

    match join {
        Ok(result) => result,
        Err(e) => Err(ApiFailure::new(
            "internal",
            user_err("install.taskFailed", json!({ "error": e.to_string() })),
            None,
        )),
    }
}

/// `install_staged_mod` 的阻塞实现（运行在 spawn_blocking 线程）。
fn install_staged_blocking(
    app: &tauri::AppHandle,
    key: &str,
) -> Result<InstallOutcome, ApiFailure> {
    // 安装前进程门禁；状态写入叶子门禁还会再检查一次，覆盖检查与移动之间的竞态。
    if presets::game_process_running().is_some() {
        return Err(ApiFailure::new(
            "game_running",
            user_err("preset.gameRunning", json!({})),
            None,
        ));
    }

    let root = mod_root(app)?;
    let entry = pending_registry::get_for_app(app, key).map_err(|e| ApiFailure::new("install", e, None))?;
    if entry.phase != pending_registry::Phase::StagedInstall {
        return Err(ApiFailure::new(
            "install",
            user_err(
                "install.taskFailed",
                json!({ "error": "该任务不是待安装（staged_install）状态，不能执行暂存安装" }),
            ),
            None,
        ));
    }

    let recorded_staging = entry
        .staging_dir
        .as_deref()
        .map(std::path::PathBuf::from)
        .ok_or_else(|| {
            ApiFailure::new(
                "install",
                user_err("install.sourceNotExist", json!({ "path": "" })),
                None,
            )
        })?;

    // 路径边界（R280-L4）：记录只当核对线索，真正交给 install 的路径一律由
    // 当前 mod_root + key 重新算。canonicalize 会带 Windows `\\?\` 前缀，而
    // install::install 用 `strip_prefix(mods_root)` 做词法包含判断，
    // 直接把规范化路径传进去必然被误判成「暂存目录不在模组根内」。
    let staging_dir = pending_registry::resolve_staged_payload(&root, &key, &recorded_staging)
        .map_err(|e| ApiFailure::new("install", e, None))?;

    let mod_id = entry.workshop_id;
    let title = if entry.title.trim().is_empty() {
        format!("mod-{mod_id}")
    } else {
        entry.title.clone()
    };
    let force = entry.force;
    let tag_ids = entry.tag_ids.clone().unwrap_or_default();
    let tag_names = entry.tag_names.clone().unwrap_or_default();

    // 归属判断与直接安装一致：元数据里有记录视为更新。
    let stored_meta = metadata::load_for_app(app);
    let owned_before = stored_meta.mods.contains_key(&mod_id.to_string());

    // ① 移动到 subscribed。目标冲突 / 改名失败时 install 不会移动或删除源目录，
    //    暂存文件与 staged 记录都保留，用户解决冲突后可再次点击安装。
    let report = install::install(&staging_dir, &root, mod_id, &title, force, owned_before)
        .map_err(|e| ApiFailure::new("install", e, None))?;

    let folder_name = std::path::Path::new(&report.target_dir)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();

    // ② 尝试本地化到 local（失败不回滚，保留在 subscribed 继续登记，与直接安装一致）。
    let mut localized = false;
    let mut final_dir = report.target_dir.clone();
    let mut final_folder = folder_name.clone();
    let mut final_path = install::status_rel_path("subscribed", &folder_name);
    if let Ok(target) = install::resolve_localize_target(
        &root,
        mod_id,
        Some(&folder_name),
        owned_before || force,
    ) {
        match install::move_to_local(&target) {
            Ok(_backup) => {
                localized = true;
                final_dir = target.to.display().to_string();
                final_folder = target.folder_name.clone();
                final_path = install::status_rel_path("local", &final_folder);
            }
            Err(e) => {
                log::warn!(target: "install", "暂存安装本地化失败，保留在 subscribed：{e}");
            }
        }
    }

    let status_path = root.join(presets::STATUS_FILE);
    let backup_dir = presets::backups_dir_for(app)
        .map_err(|e| ApiFailure::new("install", user_err("pending.persistFailed", json!({ "error": e })), None))?;

    // ③ 写 mod-status.json。此时文件已在正式目录；任何失败都把任务转为 status_pending，
    //    保留正式文件与目录，由用户之后在界面上手动「完成登记」，不回滚、不删目录。
    let (status_note, status_backup_path) =
        match write_final_status(&status_path, &backup_dir, mod_id, &title, &final_folder, localized, false) {
            Ok(v) => v,
            Err(e) => {
                let kind = if localized { "local" } else { "subscribed" };
                if let Err(pe) = pending_registry::mark_status_pending_for_app(
                    app,
                    key,
                    &final_folder,
                    kind,
                    &final_path,
                    &e,
                    // 状态文件本身还没写成：只欠状态这一步。
                    false,
                ) {
                    log::error!(target: "install", "状态写入失败且转待登记也失败：{pe}；原始错误：{e}");
                }
                log::error!(target: "install", "暂存安装移动成功但状态写入失败，文件保留于 {final_dir}：{e}");
                return Err(ApiFailure::new("install", e, None));
            }
        };

    // ④ 分类元数据。状态已成功写入；若元数据缓存失败，不谎报完整成功：
    //    转为 status_pending，用户手动完成登记时会幂等重放状态写入，元数据缺失仍可由本地扫描兜底。
    let meta = metadata::ModMeta {
        mod_id,
        title: title.clone(),
        tag_ids,
        tag_names,
        folder_name: Some(final_folder.clone()),
        installed_at_ms: scan::now_ms(),
        source: "api.ageofempires.com".to_string(),
    };
    if let Err(e) = metadata::upsert_for_app(app, meta) {
        let msg = e.to_string();
        log::error!(target: "metadata", "暂存安装元数据写入失败，转手动完成登记：{msg}");
        let kind = if localized { "local" } else { "subscribed" };
        let _ = pending_registry::mark_status_pending_for_app(
            app,
            key,
            &final_folder,
            kind,
            &final_path,
            &msg,
            // 状态文件已写成功，只剩分类元数据：手动完成登记时必须补做元数据。
            true,
        );
        return Err(ApiFailure::new(
            "install",
            user_err("pending.taskFailed", json!({ "error": msg })),
            None,
        ));
    }

    // ⑤ 全部成功才清除暂存任务。
    pending_registry::remove_for_app(app, key)
        .map_err(|e| ApiFailure::new("install", e, None))?;

    let thumbnail_name = install::normalize_thumbnail_extension(std::path::Path::new(&final_dir));
    let note = if localized {
        format!(
            "{}；{}",
            user_err("install.localizedNote", json!({ "folder": final_folder })),
            status_note
        )
    } else {
        status_note.clone()
    };

    Ok(InstallOutcome {
        install: report,
        downloaded_bytes: 0,
        assets: InstallAssets {
            info_json_written: false,
            info_json_path: None,
            thumbnail_name,
            message: String::new(),
        },
        localized,
        final_dir,
        final_path,
        status_note,
        status_backup_path,
        pending_registration: false,
        note,
    })
}

// ---------------- 在网站浏览 ----------------

/// 用系统默认浏览器打开官方模组页面。
/// URL 完全由后端拼装，前端只能传一个数字，不存在注入面（也无需新增 shell 插件）。
#[tauri::command]
fn open_mod_webpage(mod_id: i64) -> Result<String, String> {
    if mod_id <= 0 {
        return Err(user_err("webpage.invalidModId", json!({})));
    }
    let url = format!("{}/mods/details/{mod_id}/", online::api::WEBSITE_ORIGIN);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer.exe")
            .raw_arg(&url)
            .spawn()
            .map_err(|e| user_err("webpage.openFailed", json!({ "error": e.to_string() })))?;
        Ok(url)
    }
    #[cfg(not(windows))]
    {
        Err(user_err("webpage.windowsOnly", json!({ "url": url })))
    }
}

/// 在管理器内置 WebView 窗口打开官方模组页面。
/// URL 完全由后端按 `WEBSITE_ORIGIN` 拼装，前端只传数字 ID，不存在注入面。
/// 与登录窗口（`session.rs`）相互独立：不读取 / 不同步登录 Cookie，不参与会话判定。
#[tauri::command]
async fn open_mod_webview_window(
    app: tauri::AppHandle,
    mod_id: i64,
    title: Option<String>,
) -> Result<String, String> {
    if mod_id <= 0 {
        return Err(user_err("webpage.invalidModId", json!({})));
    }
    let url = format!("{}/mods/details/{mod_id}/", online::api::WEBSITE_ORIGIN);
    online::webpage::open_webpage(&app, &url, title.as_deref())?;
    Ok(url)
}

/// 统一官网详情打开结果：`mode` 标明本次实际走的是内置 WebView 还是系统浏览器。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct OpenWebsiteView {
    url: String,
    mode: String,
}

/// 保存官网详情页打开方式（`webview` 内置查看器 | `browser` 系统默认浏览器）。
/// 只写 settings.json，立即生效；非法值由后端归一化为 webview。
#[tauri::command]
fn set_webpage_open_mode(
    app: tauri::AppHandle,
    mode: String,
) -> Result<models::Settings, String> {
    let mut settings = settings::load_for_app(&app);
    settings.webpage_open_mode = models::normalize_webpage_open_mode(&mode);
    settings::save_for_app(&app, &settings)?;
    log::info!(
        target: "webpage-window",
        "官网详情打开方式已更新：{}",
        settings.webpage_open_mode
    );
    Ok(settings)
}

/// 统一官网详情打开入口：按当前设置选择内置 WebView 查看器或系统默认浏览器。
/// URL 完全由后端按 `WEBSITE_ORIGIN` 拼装，前端只传数字 Mod ID，不存在注入面。
/// 所有详情 / 列表 / 收藏入口都必须走本命令，不得各自写死打开方式。
#[tauri::command]
async fn open_mod_website(
    app: tauri::AppHandle,
    mod_id: i64,
    title: Option<String>,
) -> Result<OpenWebsiteView, String> {
    if mod_id <= 0 {
        return Err(user_err("webpage.invalidModId", json!({})));
    }
    let url = format!("{}/mods/details/{mod_id}/", online::api::WEBSITE_ORIGIN);
    let current = settings::load_for_app(&app);
    let mode = models::normalize_webpage_open_mode(&current.webpage_open_mode);
    match mode.as_str() {
        "browser" => online::webpage::open_url_in_browser(&url)?,
        _ => {
            let _ = online::webpage::open_webpage(&app, &url, title.as_deref())?;
        }
    }
    Ok(OpenWebsiteView { url, mode })
}

/// 用系统默认浏览器打开外链（作者主页 / 官网）。
/// 不需要 opener 插件：与 open_mod_webpage 一样走 explorer.exe，但这里接受任意 URL，
/// 因此必须自己把关：强制 https + 主机名白名单，避免前端被注入 file:// / javascript: 之类。
#[tauri::command]
fn open_external(url: String) -> Result<String, String> {
    // 蓝奏云网盘（备用下载）：子域名会变（wwblm / pan / 任意前缀），只能按域名后缀放行（仍是精确后缀，不是任意 https）
    const ALLOWED_HOST_SUFFIXES: [&str; 5] = [
        "lanzouv.com",
        "lanzou.com",
        "lanzoui.com",
        "lanzoux.com",
        "lanzoub.com",
    ];
    const ALLOWED_HOSTS: [&str; 5] = [
        "github.com",
        "www.github.com",
        "ageofempires.com",
        "www.ageofempires.com",
        // v3.3：官方账号中心（登录后绑定 Steam）。实测 302 到 login.microsoftonline.com，
        // 是「微软账号未绑定 Steam」时用户唯一该去的地方。
        "auth.ageofempires.com",
    ];
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("https://") {
        return Err(user_err("external.notHttps", json!({ "url": trimmed })));
    }
    let host = lower
        .trim_start_matches("https://")
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_string();
    if host.is_empty() {
        return Err(user_err("external.hostEmpty", json!({})));
    }
    let allowed = ALLOWED_HOSTS.contains(&host.as_str())
        || ALLOWED_HOST_SUFFIXES
            .iter()
            .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")));
    if !allowed {
        return Err(user_err("external.hostNotAllowed", json!({ "host": host })));
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer.exe")
            .raw_arg(trimmed)
            .spawn()
            .map_err(|e| user_err("webpage.openFailed", json!({ "error": e.to_string() })))?;
        Ok(trimmed.to_string())
    }
    #[cfg(not(windows))]
    {
        Err(user_err("webpage.windowsOnly", json!({ "url": trimmed })))
    }
}

/// 前端把关键判断写进同一份终端日志，便于对照前后端时序
#[tauri::command]
fn ui_log(level: String, message: String) {
    match level.as_str() {
        "warn" => log::warn!(target: "ui", "{message}"),
        "error" => log::error!(target: "ui", "{message}"),
        _ => log::info!(target: "ui", "{message}"),
    }
}

// ---------------- 模组预设与批量恢复（v0.3） ----------------

/// 预设列表（存于 %APPDATA%\com.aoe2.modmanager\presets.json）
#[tauri::command]
fn presets_list(app: tauri::AppHandle) -> Vec<presets::Preset> {
    presets::load_for_app(&app).presets
}

/// 保存当前启用状态为新预设；同名（忽略大小写）则覆盖更新
#[tauri::command]
fn preset_save(
    app: tauri::AppHandle,
    name: String,
    items: Vec<presets::PresetItem>,
) -> Result<presets::Preset, String> {
    presets::upsert_for_app(&app, &name, items)
}

#[tauri::command]
fn preset_delete(app: tauri::AppHandle, id: String) -> Result<Vec<presets::Preset>, String> {
    presets::delete_for_app(&app, &id).map(|store| store.presets)
}

/// 批量恢复：检测游戏进程 → 备份 mod-status.json → 只改 Enabled → 原子替换 → 回读校验
#[tauri::command]
async fn preset_apply(
    app: tauri::AppHandle,
    id: String,
) -> Result<presets::ApplyReport, String> {
    tauri::async_runtime::spawn_blocking(move || presets::apply_for_app(&app, &id))
        .await
        .map_err(|e| user_err("lib.presetThreadFailed", json!({ "error": e.to_string() })))?
}

// ---------------- 需求 1：单条启用 / 禁用 ----------------

/// 切换单个模组的启用状态：检测游戏进程 → 备份 → 只改 Enabled → 原子替换 → 回读校验。
/// `kind` 只能是 local / subscribed，`folder_name` 必须是根目录下真实存在的模组文件夹。
#[tauri::command]
async fn toggle_mod_enabled(
    app: tauri::AppHandle,
    workshop_id: Option<u64>,
    kind: String,
    folder_name: String,
    enabled: bool,
) -> Result<presets::ToggleOutcome, String> {
    let root = settings::load_for_app(&app)
        .mod_root
        .filter(|r| !r.trim().is_empty())
        .ok_or_else(|| user_err("lib.modRootNotSet", json!({})))?;

    if kind != "local" && kind != "subscribed" {
        return Err(user_err("modOps.unknownKind", json!({ "kind": kind })));
    }
    let folder = folder_name.trim();
    if folder.is_empty()
        || folder.contains('/')
        || folder.contains('\\')
        || folder.contains("..")
    {
        return Err(user_err("modOps.illegalFolder", json!({})));
    }

    let root_path = PathBuf::from(&root);
    let mod_dir = root_path.join(&kind).join(folder);
    if !mod_dir.is_dir() {
        return Err(user_err("modOps.dirNotExist", json!({ "path": mod_dir.display().to_string() })));
    }

    let status_path = root_path.join(presets::STATUS_FILE);
    let backup_dir = presets::backups_dir_for(&app)?;
    let sel = presets::ModSelector {
        workshop_id,
        path: install::status_rel_path(&kind, folder),
    };

    tauri::async_runtime::spawn_blocking(move || {
        presets::set_enabled(&status_path, &backup_dir, &sel, enabled, false)
    })
    .await
    .map_err(|e| user_err("modOps.toggleFailed", json!({ "error": e.to_string() })))?
}

// ---------------- 卡片快捷开关 / 工具栏批量启用停用 ----------------

/// 批量启用 / 禁用。`targets` 由前端按当前筛选列表传入（WorkshopID + 来源 + 文件夹名）。
/// 与单条切换同一条安全链路，但**整个批次只写一次盘**：一次进程检测 → 一份备份 →
/// 一次原子替换 → 一次回读校验（失败自动回滚），不会出现部分成功。
#[tauri::command]
async fn batch_toggle_mods(
    app: tauri::AppHandle,
    enable: bool,
    targets: Vec<presets::BatchTarget>,
) -> Result<presets::BatchToggleReport, String> {
    let root = settings::load_for_app(&app)
        .mod_root
        .filter(|r| !r.trim().is_empty())
        .ok_or_else(|| user_err("lib.modRootNotSet", json!({})))?;

    if targets.is_empty() {
        return Err(user_err("modOps.noTargets", json!({})));
    }
    for target in &targets {
        if target.kind != "local" && target.kind != "subscribed" {
            return Err(user_err("modOps.unknownKind", json!({ "kind": target.kind })));
        }
        let folder = target.folder_name.trim();
        if folder.is_empty()
            || folder.contains('/')
            || folder.contains('\\')
            || folder.contains("..")
        {
            return Err(user_err("modOps.illegalFolderNamed", json!({ "name": target.folder_name })));
        }
    }

    let status_path = PathBuf::from(&root).join(presets::STATUS_FILE);
    let backup_dir = presets::backups_dir_for(&app)?;

    tauri::async_runtime::spawn_blocking(move || {
        presets::batch_set_enabled(&status_path, &backup_dir, &targets, enable, false)
    })
    .await
    .map_err(|e| user_err("modOps.batchFailed", json!({ "error": e.to_string() })))?
}

// ---------------- v0.2：手动拖拽排序 ----------------

/// 把拖拽后的顺序写进 mod-status.json 的 Priority（1..n 连续）。
/// `ordered` 是前端 `ModEntry.id` 数组（`local:目录名`），不是 WorkshopID——本地模组的 WorkshopID 常为 0。
/// v1.2：`ordered` 只传**已启用**的模组；它们被物理前置并拿到 1..N，未启用模组接在后面 N+1.. 顺延。
/// 链路与预设完全一致：游戏进程检测 → 备份 → 只改 Priority → 原子替换 → 回读校验（失败自动回滚）。
#[tauri::command]
async fn update_mod_priority(
    app: tauri::AppHandle,
    ordered: Vec<String>,
) -> Result<presets::PriorityOutcome, String> {
    let root = settings::load_for_app(&app)
        .mod_root
        .filter(|r| !r.trim().is_empty())
        .ok_or_else(|| user_err("lib.modRootNotSet", json!({})))?;

    let status_path = PathBuf::from(&root).join(presets::STATUS_FILE);
    let backup_dir = presets::backups_dir_for(&app)?;

    tauri::async_runtime::spawn_blocking(move || {
        presets::reorder_priority(&status_path, &backup_dir, &ordered, false)
    })
    .await
    .map_err(|e| user_err("modOps.reorderFailed", json!({ "error": e.to_string() })))?
}

// ---------------- v0.5：模组收藏与自定义备注（user_data.json） ----------------

/// 读取收藏 / 备注。key 是 WorkshopID，与模组是否安装无关（卸载后保留）。
#[tauri::command]
fn load_user_data(app: tauri::AppHandle) -> user_data::Store {
    user_data::load_for_app(&app)
}

/// 覆盖式保存整份 user_data.json：写前先备份旧文件（backups\user_data-<ms>.json）。
#[tauri::command]
fn save_user_data(
    app: tauri::AppHandle,
    data: user_data::Store,
) -> Result<user_data::SaveReport, String> {
    // R242：门禁先于路径解析（user_data.json 与 backups 都在数据根下）
    let _gate = crate::data_dir::write_guard();
    let path = user_data::path_for(&app)?;
    let backup_dir = presets::backups_dir_for(&app)?;
    user_data::save(&path, &backup_dir, &data)
}

// ---------------- v0.4.3：下载队列持久化（download_queue.json） ----------------
//
// 队列本身是前端状态机（src/online/downloadQueue.ts），Rust 只做“原样存 / 原样取”。
// 每次前端状态变化写一次完整快照：临时文件 → rename 原子替换，不做 .bak 备份
// （队列是易恢复数据，频繁备份会塞满 backups 目录）。

/// 读取上次退出时尚未结束的下载队列快照（文件缺失 / 损坏都返回空表）。
#[tauri::command]
fn load_download_queue(app: tauri::AppHandle) -> download_queue::Snapshot {
    download_queue::load_for_app(&app)
}

/// 覆盖式保存整份下载队列快照，返回最终文件路径。
#[tauri::command]
fn save_download_queue(
    app: tauri::AppHandle,
    data: download_queue::Snapshot,
) -> Result<String, String> {
    let _gate = crate::data_dir::write_guard();
    let path = download_queue::path_for(&app)?;
    download_queue::save(&path, &data)
}

// ---------------- v3.2：三类本地缓存的存放位置（设置 → 缓存与存储） ----------------
//
// 缓存默认都在 AppData 里；图片与译文越攒越大时把 C 盘顶满，所以允许用户把它们
// 指到其它磁盘。三类缓存共用同一个入口 [`get_cache_dir`]：**读配置优先，回退默认**。
// 换目录**不迁移旧数据**（旧文件留在原处，新缓存写入新目录），也不删除任何文件。

/// 缓存种类下标：0 = 图片 / 1 = 模组信息 / 2 = 翻译
const CACHE_KIND_IMAGE: usize = 0;
const CACHE_KIND_MODINFO: usize = 1;
const CACHE_KIND_TRANSLATION: usize = 2;

/// 进程内的「用户自定义缓存目录」快照。
///
/// 为什么需要它：cache.rs / translator.rs 每次读写都要 `path_for()`，如果每次都读一遍
/// settings.json，就把「内存优先的微秒级命中」退化成磁盘 IO。首次访问从配置载入，
/// 之后只读内存；`set_cache_dir` / `reset_cache_dir` 成功后立即刷新这一份。
static CACHE_DIR_OVERRIDES: std::sync::Mutex<Option<[Option<String>; 3]>> =
    std::sync::Mutex::new(None);

/// 前端传来的 kind 归一化：只认 image / modinfo / translation
fn cache_kind_index(kind: &str) -> Result<usize, String> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "image" => Ok(CACHE_KIND_IMAGE),
        "modinfo" => Ok(CACHE_KIND_MODINFO),
        "translation" => Ok(CACHE_KIND_TRANSLATION),
        other => Err(user_err("cache.unknownKind", json!({ "kind": other }))),
    }
}

fn cache_kind_code(index: usize) -> &'static str {
    match index {
        CACHE_KIND_IMAGE => "image",
        CACHE_KIND_MODINFO => "modinfo",
        _ => "translation",
    }
}

fn cache_overrides(app: &tauri::AppHandle) -> [Option<String>; 3] {
    let settings = settings::load_for_app(app);
    [
        settings.image_cache_dir,
        settings.mod_info_cache_dir,
        settings.translation_cache_dir,
    ]
}

fn refresh_cache_overrides(app: &tauri::AppHandle) {
    let fresh = cache_overrides(app);
    let mut guard = CACHE_DIR_OVERRIDES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(fresh);
}

/// 目录「能不能用」：必须真实存在且是文件夹。
/// 配置里写坏的路径、被手动删掉的目录、没插上的移动硬盘，一律当作「没配」。
fn usable_dir(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim().trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    if path.is_dir() {
        Some(path)
    } else {
        None
    }
}

/// 默认位置：图片缓存是 `%APPDATA%\<app>\image_cache`，
/// 模组信息与译文缓存直接落在配置目录下（靠文件名区分）。
fn default_cache_dir(app: &tauri::AppHandle, index: usize) -> Result<PathBuf, String> {
    // v1.x：默认位置 = 「数据与缓存总目录」（没自定义时它就是 %APPDATA%\<bundleId>）
    let base = data_dir::data_root(app)?;
    Ok(if index == CACHE_KIND_IMAGE {
        base.join(images::DIR_NAME)
    } else {
        base
    })
}

/// **缓存目录的唯一入口**：读配置优先，回退默认。
///
/// 1. settings.json 里 `*_cache_dir` 有值、且该目录真实存在 → 用它；
/// 2. 没配 / 空串 / 目录已被删除 → 回退默认 AppData 位置（并打一行 warn）。
///
/// 任何情况下都返回一个可用路径，绝不因为配置坏掉让缓存功能整体失效。
pub fn get_cache_dir(app: &tauri::AppHandle, kind: &str) -> Result<PathBuf, String> {
    let index = cache_kind_index(kind)?;
    // 总目录优先：用户既然设了统一目录，旧的「三类分目录」就不该再抢方向
    if !data_dir::is_configured(app) {
        let configured = {
            let mut guard = CACHE_DIR_OVERRIDES
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.is_none() {
                *guard = Some(cache_overrides(app));
            }
            guard.as_ref().and_then(|all| all[index].clone())
        };
        if let Some(raw) = configured {
            if let Some(path) = usable_dir(&raw) {
                return Ok(path);
            }
            log::warn!(
                target: "cache-dir",
                "配置的 {} 缓存目录不可用（{}），本次回退默认位置",
                cache_kind_code(index),
                raw
            );
        }
    }
    default_cache_dir(app, index)
}

#[derive(serde::Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct CacheDirEntry {
    /// image | modinfo | translation
    kind: String,
    /// 当前实际生效的目录（配置可用就是配置的，否则是默认的）
    path: String,
    /// 默认（AppData）目录，「恢复默认」按钮据此说明会回到哪里
    default_path: String,
    /// true = 用户自定义且正在生效
    is_custom: bool,
    exists: bool,
}

#[derive(serde::Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct CacheDirsView {
    dirs: Vec<CacheDirEntry>,
}

fn build_cache_dirs_view(app: &tauri::AppHandle) -> CacheDirsView {
    let overrides = cache_overrides(app);
    let mut dirs = Vec::with_capacity(3);
    for index in [CACHE_KIND_IMAGE, CACHE_KIND_MODINFO, CACHE_KIND_TRANSLATION] {
        let default_path = default_cache_dir(app, index)
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let custom = overrides[index].as_deref().and_then(usable_dir);
        let (path, is_custom) = match custom {
            Some(dir) => (dir.display().to_string(), true),
            None => (default_path.clone(), false),
        };
        let exists = std::path::Path::new(&path).is_dir();
        dirs.push(CacheDirEntry {
            kind: cache_kind_code(index).to_string(),
            path,
            default_path,
            is_custom,
            exists,
        });
    }
    CacheDirsView { dirs }
}

/// 三类缓存目录的当前状态（设置 → 缓存与存储）
#[tauri::command]
async fn cache_dirs(app: tauri::AppHandle) -> CacheDirsView {
    tauri::async_runtime::spawn_blocking(move || build_cache_dirs_view(&app))
        .await
        .unwrap_or_else(|_| CacheDirsView { dirs: Vec::new() })
}

/// 目标目录体检：能建就建，再用临时文件实测一次可写。
/// 只读盘、exFAT、无权限目录（Program Files 根、系统盘根）都能当场测出来，
/// 不会等用户写了几百条缓存之后才失败。
fn prepare_cache_dir(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim().trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        return Err(user_err("cache.dirEmpty", json!({})));
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err(user_err("cache.dirNotAbsolute", json!({ "path": path.display().to_string() })));
    }
    if path.is_file() {
        return Err(user_err("cache.dirIsFile", json!({ "path": path.display().to_string() })));
    }
    fs::create_dir_all(&path).map_err(|e| user_err("cache.createDirFailed", json!({ "path": path.display().to_string(), "error": e.to_string() })))?;
    let probe = path.join(format!(".aoe2-write-test-{}.tmp", std::process::id()));
    let written = fs::write(&probe, b"ok");
    let _ = fs::remove_file(&probe);
    written.map_err(|e| user_err("cache.dirNotWritable", json!({ "path": path.display().to_string(), "error": e.to_string() })))?;
    Ok(path)
}

/// 设置某一类缓存的存放目录。校验通过才写 settings.json。
/// 已经在旧目录里的缓存**不迁移、不删除**（新缓存写新目录，要搬请用户自己复制）。
#[tauri::command]
async fn set_cache_dir(
    app: tauri::AppHandle,
    kind: String,
    new_path: String,
) -> Result<CacheDirsView, String> {
    let index = cache_kind_index(&kind)?;
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let dir = prepare_cache_dir(&new_path)?;
        let text = dir.display().to_string();
        let mut settings = settings::load_for_app(&handle);
        match index {
            CACHE_KIND_IMAGE => settings.image_cache_dir = Some(text.clone()),
            CACHE_KIND_MODINFO => settings.mod_info_cache_dir = Some(text.clone()),
            _ => settings.translation_cache_dir = Some(text.clone()),
        }
        settings::save_for_app(&handle, &settings)?;
        refresh_cache_overrides(&handle);
        // 图片靠 asset 协议读取：换了目录必须重新放行，否则封面全是空白
        if index == CACHE_KIND_IMAGE {
            images::allow_scope(&handle);
        }
        log::info!(
            target: "cache-dir",
            "{} 缓存目录已切换到：{text}",
            cache_kind_code(index)
        );
        Ok(build_cache_dirs_view(&handle))
    })
    .await
    .map_err(|e| format!("保存缓存目录失败：{e}"))?
}

/// 恢复默认位置：把配置写回 null。同样不迁移、不删除任何文件。
#[tauri::command]
async fn reset_cache_dir(app: tauri::AppHandle, kind: String) -> Result<CacheDirsView, String> {
    let index = cache_kind_index(&kind)?;
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut settings = settings::load_for_app(&handle);
        match index {
            CACHE_KIND_IMAGE => settings.image_cache_dir = None,
            CACHE_KIND_MODINFO => settings.mod_info_cache_dir = None,
            _ => settings.translation_cache_dir = None,
        }
        settings::save_for_app(&handle, &settings)?;
        refresh_cache_overrides(&handle);
        if index == CACHE_KIND_IMAGE {
            images::allow_scope(&handle);
        }
        log::info!(
            target: "cache-dir",
            "{} 缓存目录已恢复默认",
            cache_kind_code(index)
        );
        Ok(build_cache_dirs_view(&handle))
    })
    .await
    .map_err(|e| format!("恢复默认目录失败：{e}"))?
}

/// 在资源管理器中打开当前生效的缓存目录（目录不存在就先建出来）。
#[tauri::command]
async fn open_cache_dir(app: tauri::AppHandle, kind: String) -> Result<String, String> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let dir = get_cache_dir(&handle, &kind)?;
        if !dir.is_dir() {
            fs::create_dir_all(&dir)
                .map_err(|e| format!("无法创建缓存目录 {}：{e}", dir.display()))?;
        }
        let shown = dir.display().to_string();
        #[cfg(windows)]
        {
            std::process::Command::new("explorer.exe")
                .arg(&dir)
                .spawn()
                .map_err(|e| user_err("lib.explorerFailed", json!({ "error": e.to_string() })))?;
            Ok(shown)
        }
        #[cfg(not(windows))]
        {
            let _ = shown;
            Err(user_err("lib.windowsOnly", json!({})))
        }
    })
    .await
    .map_err(|e| format!("打开缓存目录失败：{e}"))?
}

// ---------------- v1.x：数据与缓存总目录（设置 → 缓存与存储） ----------------
//
// 心智模型：图片缓存、在线数据、搜索索引、译文、收藏、预设、下载队列、DPAPI 会话凭证
// 共用一个根目录。路径裁决 / 目标体检 / 迁移 / 回滚全在 data_dir.rs，前端只负责展示。

/// 当前「数据与缓存总目录」的路径 / 占用 / 是否自定义
#[tauri::command]
async fn data_dir_view(app: tauri::AppHandle) -> data_dir::DataDirView {
    tauri::async_runtime::spawn_blocking(move || data_dir::view(&app))
        .await
        .unwrap_or_else(|_| data_dir::empty_view())
}

/// 迁移前的只读预检：目标目录已有哪些同名条目、会搬哪些条目、会不会接管图片缓存。
/// 全程不创建、不移动、不删除任何文件；正式迁移仍会重新判一遍，前端拿到的结论不作为放行依据。
#[tauri::command]
async fn data_dir_precheck(
    app: tauri::AppHandle,
    new_path: String,
) -> Result<data_dir::DataDirPrecheck, String> {
    tauri::async_runtime::spawn_blocking(move || data_dir::precheck(&app, &new_path))
        .await
        .map_err(|e| user_err("dataDir.migrateThreadFailed", json!({ "error": e.to_string() })))?
}

/// 迁移到新目录：体检 → 预检同名 → 物理移动 → 落盘；任何一步失败自动回滚
#[tauri::command]
async fn migrate_data_dir(
    app: tauri::AppHandle,
    new_path: String,
) -> Result<data_dir::DataDirView, String> {
    tauri::async_runtime::spawn_blocking(move || data_dir::migrate(&app, &new_path))
        .await
        .map_err(|e| user_err("dataDir.migrateThreadFailed", json!({ "error": e.to_string() })))?
}

/// 在资源管理器中打开当前数据目录（不存在就先建出来）
#[tauri::command]
async fn open_data_dir(app: tauri::AppHandle) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let dir = data_dir::data_root(&app)?;
        if !dir.is_dir() {
            fs::create_dir_all(&dir).map_err(|e| {
                user_err(
                    "dataDir.createTargetFailed",
                    json!({ "path": dir.display().to_string(), "error": e.to_string() }),
                )
            })?;
        }
        let shown = dir.display().to_string();
        #[cfg(windows)]
        {
            std::process::Command::new("explorer.exe")
                .arg(&dir)
                .spawn()
                .map_err(|e| user_err("lib.explorerFailed", json!({ "error": e.to_string() })))?;
            Ok(shown)
        }
        #[cfg(not(windows))]
        {
            let _ = shown;
            Err(user_err("lib.windowsOnly", json!({})))
        }
    })
    .await
    .map_err(|e| user_err("lib.openDataDirFailed", json!({ "error": e.to_string() })))?
}

// ---------------- v0.4.5：本地日志与「复制诊断信息给 AI」 ----------------

/// 本次运行的日志文件名（不含 `.log` 后缀），形如 `aoe2mm-20261107-175230`。
///
/// 用 `OnceLock` 固定：插件初始化时求值一次，之后清理旧文件、诊断导出都读同一个值，
/// 保证「本次运行」这个语义在整个进程里不会漂移。
static SESSION_LOG_NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// 生成本次运行的日志文件名。取本地时区，取不到就退回 UTC（不让它挡住启动）。
fn session_log_name() -> String {
    SESSION_LOG_NAME
        .get_or_init(|| {
            let now = time::OffsetDateTime::now_local()
                .unwrap_or_else(|_| time::OffsetDateTime::now_utc());
            format!(
                "aoe2mm-{:04}{:02}{:02}-{:02}{:02}{:02}",
                now.year(),
                now.month() as u8,
                now.day(),
                now.hour(),
                now.minute(),
                now.second()
            )
        })
        .clone()
}

/// 每次运行都新建一个日志文件，旧文件不清会无限堆积。
///
/// 只保留最近 19 份历史文件 + 本次运行的文件（共 20 份）；
/// 本次正在写的文件永远不参与删除判定，避免把自己删掉。
fn prune_old_logs(dir: &std::path::Path) {
    const KEEP_OLD: usize = 19;
    let current = format!("{}.log", session_log_name());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("aoe2mm") || !name.ends_with(".log") {
            continue;
        }
        if name == current {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        files.push((mtime, path));
    }
    if files.len() <= KEEP_OLD {
        return;
    }
    // 新的在前，把超出保留数的部分删掉
    files.sort_by(|a, b| b.0.cmp(&a.0));
    let mut removed = 0usize;
    for (_, path) in files.into_iter().skip(KEEP_OLD) {
        if fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    if removed > 0 {
        log::info!(
            target: "diagnostics",
            "清理旧日志：删除 {removed} 份，保留最近 {} 份（含本次运行）",
            KEEP_OLD + 1
        );
    }
}

/// 日志目录：与 tauri-plugin-log 的 `LogDir` 目标完全一致
/// （Windows 下 = `%LOCALAPPDATA%\com.aoe2.modmanager\logs`）。
/// 前端不再让用户自己翻文件夹，统一走这个入口。
fn logs_dir_for(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_log_dir()
        .map_err(|e| user_err("lib.logsDirLocateFailed", json!({ "error": e.to_string() })))
}

/// 取日志目录里最新的 `aoe2mm*.log`。
///
/// 按大小滚动后旧文件会改名成 `aoe2mm_<时间戳>.log`，所以不能只认 `aoe2mm.log`：
/// 当前文件刚滚走、新文件还没写第一行时，只认固定文件名会读到空内容。
fn newest_log_file(dir: &std::path::Path) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("aoe2mm") || !name.ends_with(".log") {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        let better = match &best {
            Some((best_time, _)) => mtime > *best_time,
            None => true,
        };
        if better {
            best = Some((mtime, path));
        }
    }
    best.map(|(_, path)| path)
}

/// 读一个日志文件的最后 `max` 行。
///
/// 用 `from_utf8_lossy`：日志可能被强杀截断在多字节字符中间，
/// 这里宁可出现半个中文也不能直接报错（报错就等于用户拿不到日志）。
fn tail_lines(path: &std::path::Path, max: usize) -> Vec<String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) => {
            log::warn!(target: "diagnostics", "读取日志文件 {} 失败：{e}", path.display());
            return Vec::new();
        }
    };
    let text = String::from_utf8_lossy(&bytes);
    let total = text.lines().count();
    let skip = total.saturating_sub(max);
    text.lines()
        .skip(skip)
        .map(|line| line.trim_end_matches('\r').to_string())
        .collect()
}

/// 「设置 → 关于」→「打开日志所在文件夹」。
///
/// 首次启动时目录可能还没建（插件在第一条日志写入时才创建），这里主动建一次：
/// 让用户点开就能看到文件夹，而不是收到“找不到路径”。
#[tauri::command]
async fn open_logs_dir(app: tauri::AppHandle) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let dir = logs_dir_for(&app)?;
        if !dir.is_dir() {
            fs::create_dir_all(&dir).map_err(|e| {
                user_err(
                    "lib.logsDirCreateFailed",
                    json!({ "path": dir.display().to_string(), "error": e.to_string() }),
                )
            })?;
        }
        log::info!(target: "diagnostics", "用户请求打开日志目录：{}", dir.display());
        #[cfg(windows)]
        {
            let shown = dir.display().to_string();
            std::process::Command::new("explorer.exe")
                .arg(&dir)
                .spawn()
                .map_err(|e| user_err("lib.explorerFailed", json!({ "error": e.to_string() })))?;
            Ok(shown)
        }
        #[cfg(not(windows))]
        {
            let _ = &dir;
            Err(user_err("lib.windowsOnly", json!({})))
        }
    })
    .await
    .map_err(|e| user_err("lib.logsDirOpenFailed", json!({ "error": e.to_string() })))?
}

/// 「复制诊断信息给 AI」的后端数据包：版本 / 系统 / 日志路径 / 最近 100 行日志。
///
/// 只回数据，不拼 Prompt：文案与问题描述都在前端（i18n 默认双语），
/// 后端保持“只读事实”的定位，方便后续单独调整提示词。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct DiagnosticsInfo {
    version: String,
    os: String,
    log_dir: String,
    log_file: String,
    log_lines: Vec<String>,
}

#[tauri::command]
async fn diagnostics_info(app: tauri::AppHandle) -> Result<DiagnosticsInfo, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let dir = logs_dir_for(&app)?;
        let file = newest_log_file(&dir);
        let log_lines = match file.as_deref() {
            Some(path) => tail_lines(path, 100),
            None => {
                log::warn!(target: "diagnostics", "日志目录 {} 里没有 aoe2mm*.log", dir.display());
                Vec::new()
            }
        };
        let log_file = file
            .as_deref()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        log::info!(
            target: "diagnostics",
            "导出诊断信息：{} 行日志（{}）",
            log_lines.len(),
            if log_file.is_empty() { "未找到日志文件" } else { &log_file }
        );
        Ok(DiagnosticsInfo {
            version: update::current_version(),
            os: os_label(),
            log_dir: dir.display().to_string(),
            log_file,
            log_lines,
        })
    })
    .await
    .map_err(|e| user_err("lib.diagnosticsReadFailed", json!({ "error": e.to_string() })))?
}

/// 系统描述串：`windows x86_64 / Windows 10 ...`。
fn os_label() -> String {
    format!(
        "{} {} / {}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::env::var("OS").unwrap_or_else(|_| "unknown".to_string())
    )
}

/// 「复制诊断信息给 AI」的脱敏结果。
///
/// 只回脱敏后的正文与统计，不回原始文本：调用方除了这份 `text` 之外没有任何可写剪贴板的内容。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct DiagCopyText {
    text: String,
    /// safe | warning | blocked
    status: String,
    findings: Vec<diag_export::DiagFinding>,
    total_redactions: usize,
    stats: diag_export::RedactStats,
}

/// 复制诊断文本的体积上限。正常一份 Prompt + 100 行日志远小于这个量级，
/// 超限说明调用方传的不对，直接拒绝而不是截断（截断可能把凭据切成看不见的残片）。
const MAX_COPY_TEXT_BYTES: usize = 2 * 1024 * 1024;

/// R260：复制到剪贴板前的统一脱敏 + 二次扫描。
///
/// 前端把**最终要复制的全文**送进来（版本 / 系统 / 日志路径 / 日志正文 / 用户描述都在里面），
/// 这样系统字段与自述里的敏感内容不会被漏掉，也不会出现第二套脱敏规则。
/// 任何失败都直接返回错误，前端必须放弃复制，不存在“脱敏失败就复制原文”的降级路径。
#[tauri::command]
async fn diagnostics_sanitize_text(
    app: tauri::AppHandle,
    text: String,
) -> Result<DiagCopyText, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if text.len() > MAX_COPY_TEXT_BYTES {
            return Err(user_err(
                "diag.copyTooLarge",
                json!({ "limit": MAX_COPY_TEXT_BYTES / 1024 / 1024 }),
            ));
        }
        let dir = logs_dir_for(&app)?;
        let paths = export_paths(&app, &dir);
        let outcome = diag_export::sanitize_export_text(&text, &paths);
        log::info!(
            target: "diagnostics",
            "复制诊断信息前脱敏：替换 {} 处，扫描 {}",
            outcome.stats.total(),
            outcome.status
        );
        Ok(DiagCopyText {
            text: outcome.text,
            status: outcome.status.to_string(),
            findings: outcome.findings,
            total_redactions: outcome.stats.total(),
            stats: outcome.stats,
        })
    })
    .await
    .map_err(|e| user_err("lib.diagnosticsReadFailed", json!({ "error": e.to_string() })))?
}

// ---------------- R257 / R259：诊断日志安全导出 ----------------

/// 单次运行的日志概况（供预览分别展示本次 / 上次）。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct DiagRunSummary {
    /// 运行实例 ID（`aoe2mm-YYYYMMDD-HHMMSS`）
    id: String,
    file_count: usize,
    files: Vec<String>,
}

/// 预览结果：导出范围、各运行文件数、脱敏统计、二次扫描结论与内容前若干行。
/// 只回统计与类别，绝不把扫描命中的原始值带给前端。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct DiagExportPreview {
    /// current | currentAndPrevious
    scope: String,
    file_count: usize,
    files: Vec<String>,
    bytes_read: u64,
    stats: diag_export::RedactStats,
    total_redactions: usize,
    status: String,
    findings: Vec<diag_export::DiagFinding>,
    preview_lines: Vec<String>,
    suggested_file_name: String,
    log_dir: String,
    current_run: DiagRunSummary,
    previous_run: Option<DiagRunSummary>,
    /// 「本次 + 上次」模式但目录里没有更早运行日志
    previous_missing: bool,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct DiagExportSaved {
    path: String,
    status: String,
    findings: Vec<diag_export::DiagFinding>,
    stats: diag_export::RedactStats,
}

/// 已读取并选定的导出内容。
struct DiagExportPayload {
    files: Vec<(String, String)>,
    file_names: Vec<String>,
    bytes_read: u64,
    meta: diag_export::ExportMeta,
    selection: diag_export::ScopeSelection,
}

fn scope_label(scope: diag_export::ExportScope) -> &'static str {
    match scope {
        diag_export::ExportScope::Current => "仅本次运行日志",
        diag_export::ExportScope::CurrentAndPrevious => "本次 + 上次运行日志",
    }
}

fn run_summary(run: &diag_export::RunFiles) -> DiagRunSummary {
    DiagRunSummary {
        id: run.id.clone(),
        file_count: run.files.len(),
        files: run
            .files
            .iter()
            .filter_map(|path| path.file_name().map(|v| v.to_string_lossy().to_string()))
            .collect(),
    }
}

/// 按范围重新识别运行实例并读取日志。
///
/// 当前运行实例由进程启动时固定下来的 `session_log_name()` 决定，不依赖文件修改时间；
/// 读取失败或总量超限都直接报错，避免静默导出不完整内容。
fn collect_export_payload(
    dir: &std::path::Path,
    scope: diag_export::ExportScope,
    current_id: &str,
) -> Result<DiagExportPayload, String> {
    let selection = diag_export::select_runs(dir, current_id, scope)?;
    let mut files: Vec<(String, String)> = Vec::new();
    let mut file_names: Vec<String> = Vec::new();
    let mut bytes_read = 0u64;
    for path in selection.runs.iter().flat_map(|run| run.files.iter()) {
        if bytes_read >= diag_export::MAX_BYTES_TOTAL {
            return Err(user_err("diag.exportTooLarge", json!({})));
        }
        let (name, text, len) = diag_export::read_log_file(path).map_err(|e| {
            user_err(
                "diag.exportReadFailed",
                json!({
                    "file": path.file_name().map(|v| v.to_string_lossy().to_string()).unwrap_or_default(),
                    "error": e.to_string()
                }),
            )
        })?;
        bytes_read += len;
        file_names.push(name.clone());
        files.push((name, text));
    }
    if files.is_empty() {
        return Err(user_err("diag.exportNoCurrentLog", json!({})));
    }
    let meta = diag_export::ExportMeta {
        version: update::current_version(),
        os: os_label(),
        scope: scope_label(scope).to_string(),
    };
    Ok(DiagExportPayload {
        files,
        file_names,
        bytes_read,
        meta,
        selection,
    })
}

/// 从 AppHandle 与环境变量收集「已知目录」，供诊断导出精确匹配脱敏。
fn export_paths(app: &tauri::AppHandle, log_dir: &std::path::Path) -> diag_export::ExportPaths {
    diag_export::ExportPaths {
        home: std::env::var("USERPROFILE").ok().or_else(|| std::env::var("HOME").ok()),
        local_app_data: std::env::var("LOCALAPPDATA").ok(),
        roaming_app_data: std::env::var("APPDATA").ok(),
        app_config_dir: app.path().app_config_dir().ok().map(|p| p.display().to_string()),
        app_data_dir: app.path().app_data_dir().ok().map(|p| p.display().to_string()),
        data_root: crate::data_root(app).ok().map(|p| p.display().to_string()),
        log_dir: Some(log_dir.display().to_string()),
        user_name: std::env::var("USERNAME")
            .ok()
            .or_else(|| std::env::var("USER").ok()),
    }
}

#[tauri::command]
async fn diag_export_preview(
    app: tauri::AppHandle,
    scope: String,
) -> Result<DiagExportPreview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let scope = diag_export::ExportScope::parse(&scope)
            .ok_or_else(|| user_err("diag.exportScopeInvalid", json!({})))?;
        let dir = logs_dir_for(&app)?;
        let paths = export_paths(&app, &dir);
        let payload = collect_export_payload(&dir, scope, &session_log_name())?;
        let outcome = diag_export::build_export(&payload.files, &payload.meta, &paths);
        let preview_lines: Vec<String> = outcome
            .content
            .lines()
            .take(30)
            .map(|line| line.to_string())
            .collect();
        log::info!(
            target: "diagnostics",
            "脱敏导出预览：范围 {}，{} 份日志，替换 {} 处，扫描 {}",
            scope.as_str(),
            outcome.files.len(),
            outcome.stats.total(),
            outcome.status
        );
        let current_run = run_summary(payload.selection.current());
        let previous_run = payload.selection.previous().map(run_summary);
        Ok(DiagExportPreview {
            scope: scope.as_str().to_string(),
            file_count: outcome.files.len(),
            files: outcome.files,
            bytes_read: payload.bytes_read,
            total_redactions: outcome.stats.total(),
            stats: outcome.stats,
            status: outcome.status.to_string(),
            findings: outcome.findings,
            preview_lines,
            suggested_file_name: diag_export::suggested_file_name(),
            log_dir: dir.display().to_string(),
            current_run,
            previous_run,
            previous_missing: payload.selection.previous_missing,
        })
    })
    .await
    .map_err(|e| user_err("lib.diagnosticsReadFailed", json!({ "error": e.to_string() })))?
}

/// 保存脱敏副本。保存前按同一范围重新识别运行实例、重新读取、重新脱敏并扫描：
/// - 文件集合与预览不一致 → 拒绝（禁止使用过期预览）；
/// - `blocked` → 拒绝落盘，避免用户把凭据发出去。
#[tauri::command]
async fn diag_export_save(
    app: tauri::AppHandle,
    path: String,
    scope: String,
    expected_files: Vec<String>,
) -> Result<DiagExportSaved, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err(user_err("diag.exportPathEmpty", json!({})));
        }
        let scope = diag_export::ExportScope::parse(&scope)
            .ok_or_else(|| user_err("diag.exportScopeInvalid", json!({})))?;
        let dir = logs_dir_for(&app)?;
        let target = std::path::PathBuf::from(trimmed);
        if !target.is_absolute() {
            return Err(user_err("diag.exportPathNotAbsolute", json!({})));
        }
        // 导出文件不得写回日志目录：既是「不覆盖原始日志」的硬闸门，也避免用户误操作。
        let dir_canonical = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        let target_canonical = fs::canonicalize(&target).unwrap_or_else(|_| target.clone());
        // Windows 路径大小写不敏感：canonicalize 对尚不存在的目标会失败，此时再用小写前缀兜底。
        let target_lower = target.to_string_lossy().to_lowercase();
        let dir_lower = dir.to_string_lossy().to_lowercase();
        if target_canonical.starts_with(&dir_canonical)
            || target_lower.starts_with(&dir_lower)
        {
            return Err(user_err("diag.exportInLogDir", json!({})));
        }
        let paths = export_paths(&app, &dir);
        let payload = collect_export_payload(&dir, scope, &session_log_name())?;
        if !diag_export::files_match(&expected_files, &payload.file_names) {
            log::warn!(
                target: "diagnostics",
                "拒绝保存：日志文件集合与预览不一致（范围 {}）",
                scope.as_str()
            );
            return Err(user_err("diag.exportStalePreview", json!({})));
        }
        let outcome = diag_export::build_export(&payload.files, &payload.meta, &paths);
        if outcome.status == "blocked" {
            log::warn!(
                target: "diagnostics",
                "拒绝导出：二次扫描发现未脱敏的高风险凭据（{} 类）",
                outcome.findings.len()
            );
            return Err(user_err("diag.exportBlocked", json!({})));
        }
        if let Some(parent) = target.parent() {
            if !parent.is_dir() {
                return Err(user_err("diag.exportWriteFailed", json!({ "error": "目录不存在" })));
            }
        }
        fs::write(&target, &outcome.content)
            .map_err(|e| user_err("diag.exportWriteFailed", json!({ "error": e.to_string() })))?;
        let saved_name = target
            .file_name()
            .map(|v| v.to_string_lossy().to_string())
            .unwrap_or_default();
        log::info!(
            target: "diagnostics",
            "已导出脱敏诊断日志：{saved_name}（{} 字节，扫描 {}）",
            outcome.content.len(),
            outcome.status
        );
        Ok(DiagExportSaved {
            path: target.display().to_string(),
            status: outcome.status.to_string(),
            findings: outcome.findings,
            stats: outcome.stats,
        })
    })
    .await
    .map_err(|e| user_err("lib.diagnosticsReadFailed", json!({ "error": e.to_string() })))?
}

/// 「启动游戏」的错误码：后端没有配置游戏根目录（game_root_dir 为空）时返回它，
/// 前端据此把用户送到「设置 → 通用」并聚焦「游戏根目录」一行（不再弹选 exe 的文件框）。
pub const GAME_PATH_MISSING: &str = "GAME_PATH_NOT_FOUND";

/// 主程序合法性：必须是文件、扩展名 .exe，且文件名包含 "aoe2de"（大小写不敏感）。
/// 目的：防止用户在文件框里乱选别的 exe，被当成游戏启动。
fn is_game_exe(path: &std::path::Path) -> bool {
    if !path.is_file() {
        return false;
    }
    match path.file_name().map(|v| v.to_string_lossy().to_ascii_lowercase()) {
        Some(name) => name.ends_with(".exe") && name.contains("aoe2de"),
        None => false,
    }
}

// ---------------- v3.3：启动游戏统一走 Steam 协议 ----------------
//
// 为什么不直接 spawn AoE2DE_s.exe：绕过 Steam 会丢掉启动项、不计游玩时长、
// 可能触发不了成就 / 覆盖层。所以这里只把 steam://rungameid/<appid> 交给系统协议处理器，
// 由 Steam 客户端自己拉起游戏；软件不再直接创建游戏进程。

/// AoE2 DE 的 Steam AppID（与 settings.rs 里的 AOE2_STEAM_APP_ID 同值）
const AOE2_STEAM_APP_ID: &str = "813780";

/// Steam 启动协议地址
fn steam_launch_url() -> String {
    format!("steam://rungameid/{AOE2_STEAM_APP_ID}")
}

/// 用系统协议处理器唤起 Steam。
/// Windows 走 `cmd /C start`（CREATE_NO_WINDOW，不闪黑框）；其它平台给等价实现。
/// 只负责「把请求交给系统」，Steam 未安装 / 未登录时由 Steam 自己提示。
#[cfg(windows)]
fn open_steam_protocol(url: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    /// CREATE_NO_WINDOW：cmd 窗口不闪出来
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|e| user_err("game.steamLaunchFailed", json!({ "error": e.to_string() })))
}

#[cfg(target_os = "macos")]
fn open_steam_protocol(url: &str) -> Result<(), String> {
    std::process::Command::new("open")
        .arg(url)
        .spawn()
        .map(|_| ())
        .map_err(|e| user_err("game.steamLaunchFailed", json!({ "error": e.to_string() })))
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn open_steam_protocol(url: &str) -> Result<(), String> {
    std::process::Command::new("xdg-open")
        .arg(url)
        .spawn()
        .map(|_| ())
        .map_err(|e| user_err("game.steamLaunchFailed", json!({ "error": e.to_string() })))
}

/// 启动游戏：校验游戏根目录 → 通过 Steam 协议拉起游戏。
///
/// 参数 `exe_path`：**向后兼容保留**。v3.2 之前前端会传用户手选的 exe，
/// 现在前端恒传 `null`；真传了就用它的父目录反推根目录（仍然要求文件名含 AoE2DE）。
///
/// 返回值：`Ok(String)` 为实际交给系统的 `steam://` 地址，前端只关心「有没有抛错」。
///
/// 错误：
/// - `GAME_PATH_MISSING`：完全没有配置根目录 → 前端跳设置页；
/// - 其它文案：目录配置有误 / 无法唤起 Steam，原样 Toast 给用户。
#[tauri::command]
async fn launch_game(app: tauri::AppHandle, exe_path: Option<String>) -> Result<String, String> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut settings = settings::load_for_app(&handle);
        let mut changed = false;

        // 1) 兼容分支：前端显式传了 exe 就校验它，并用它所在目录当根目录
        let from_frontend = exe_path
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from);
        if let Some(picked) = from_frontend.as_ref() {
            if !is_game_exe(picked) {
                return Err(user_err("settings.gameRootNoExe", json!({ "path": picked.display().to_string() })));
            }
        }

        // 2) 确定游戏根目录：显式 exe 的父目录 > settings.game_root_dir
        let root = match from_frontend.as_ref() {
            Some(exe) => Some(settings::game_root_of_exe(exe)),
            None => settings
                .game_root_dir
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(std::path::PathBuf::from),
        };

        let Some(root) = root else {
            // 3) 完全没配置：前端据此跳「设置 → 通用」并聚焦游戏根目录一行
            return Err(GAME_PATH_MISSING.to_string());
        };

        // 4) 前置校验：目录必须存在且含主程序，配置错了就明确报错，绝不静默启动
        let root = settings::validate_game_root(&root.to_string_lossy())?;
        let root_text = root.to_string_lossy().to_string();
        if settings.game_root_dir.as_deref() != Some(root_text.as_str()) {
            settings.game_root_dir = Some(root_text.clone());
            changed = true;
        }
        if changed {
            if let Err(e) = settings::save_for_app(&handle, &settings) {
                // 落盘失败不影响这次启动，只是下次还要重新推导一次
                log::warn!(target: "launch", "保存游戏根目录失败：{e}");
            }
        }

        // 5) 交给 Steam 启动：启动项 / 游玩时长 / 成就 / 覆盖层都在 Steam 侧生效
        let url = steam_launch_url();
        open_steam_protocol(&url)?;
        log::info!(target: "launch", "已请求 Steam 启动游戏：{}（根目录 {root_text}）", crate::log_safe::redact_url(&url));
        Ok(url)
    })
    .await
    .map_err(|e| user_err("game.launchFailed", json!({ "error": e.to_string() })))?
}

/// 设置「游戏根目录」（设置 → 通用）。`None` / 空串 = 清除配置。
///
/// 保存前统一走 `settings::validate_game_root`（绝对路径 + 目录存在 + 含 `AoE2DE_s.exe`），
/// 避免用户选错层级（选到 `steamapps`、模组目录或别的游戏）后才发现启动失败。
#[tauri::command]
async fn set_game_root_dir(
    app: tauri::AppHandle,
    dir: Option<String>,
) -> Result<models::Settings, String> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut settings = settings::load_for_app(&handle);
        let cleaned = dir.as_deref().map(str::trim).filter(|value| !value.is_empty());
        settings.game_root_dir = match cleaned {
            Some(raw) => Some(settings::validate_game_root(raw)?.to_string_lossy().to_string()),
            None => None,
        };
        settings::save_for_app(&handle, &settings)?;
        log::info!(
            target: "launch",
            "游戏根目录已更新：{:?}",
            settings.game_root_dir
        );
        Ok(settings)
    })
    .await
    .map_err(|e| user_err("settings.gameRootSaveFailed", json!({ "error": e.to_string() })))?
}

/// 自动检测游戏根目录（设置页「自动检测」按钮）：只读探测，**不写配置**。
/// 复用 `settings::detect_game_exe`（Steam 库 → 卸载注册表 → SteamPath → 盘符常见路径）。
#[tauri::command]
async fn detect_game_root() -> Option<String> {
    tauri::async_runtime::spawn_blocking(|| {
        settings::detect_game_exe()
            .map(|exe| settings::game_root_of_exe(&exe).to_string_lossy().to_string())
    })
    .await
    .ok()
    .flatten()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]

/// 退出闸门：已经在 CloseRequested 里请求过退出，避免重复 exit / 重复起看门狗
static EXITING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 硬退出兜底（斩草除根）。
///
/// 后台线程（在线索引、静默重登轮询、封面下载、翻译队列）全都是 `thread::spawn`
/// 或 `spawn_blocking` 的分离线程，Rust 主线程一结束整进程就会被带走，
/// 它们本身不会阻止退出；真正会卡住退出的是「事件循环还在跑」。
/// 所以这里只做一件事：给优雅退出留 1.2 秒，超时就直接 OS 级强杀。
fn spawn_exit_watchdog(delay: std::time::Duration) {
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        log::error!(target: "app-exit", "优雅退出超时，强制终止进程 std::process::exit(0)");
        std::process::exit(0);
    });
}

pub fn run() {
    tauri::Builder::default()
        // ★ 单实例守护：必须是 Builder 上**第一个**注册的插件。
        // 已有一个实例在跑时，再次双击图标 → 这里收到回调（新进程立刻退出），
        // 只负责把已有主窗口从最小化/隐藏状态恢复并抢焦点。
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            log::info!(target: "app-exit", "检测到重复启动：激活已有主窗口");
            match app.get_webview_window("main") {
                Some(win) => {
                    let _ = win.unminimize();
                    let _ = win.show();
                    let _ = win.set_focus();
                }
                None => log::error!(target: "app-exit", "重复启动回调里找不到 label=main 的主窗口"),
            }
        }))
        // 主窗口状态持久化：只记忆 SIZE/POSITION/MAXIMIZED，移动或缩放后 debounce 自动落盘。
        // 不记 VISIBLE，避免异常退出后下次启动主窗口变成隐藏状态。
        // with_filter 只跟踪 main 窗口，账号登录弹窗(ACCOUNT_WINDOW)不参与。
        // skip_initial_state("main")：插件不自动恢复 main，改由 setup 里手动 restore_state + show()，
        // 避免默认位置先显示再跳位置的闪现。
        .plugin(
            tauri_plugin_window_state::Builder::new()
                .with_state_flags(
                    tauri_plugin_window_state::StateFlags::SIZE
                        | tauri_plugin_window_state::StateFlags::POSITION
                        | tauri_plugin_window_state::StateFlags::MAXIMIZED,
                )
                .with_filter(|label| label == "main")
                .skip_initial_state("main")
                .build(),
        )
        // 日志插件紧随其后：Stdout + 落盘双路输出。
        // v3.2：release 构建的 GUI 没有终端可看，只写 Stdout 等于没有日志；
        // 现在同时写 %LOCALAPPDATA%\<bundleId>\logs\ 下的 aoe2mm-<启动时间>.log，
        // 用户报障时直接要这个文件即可（本次回归排查就是被这一点卡住的）。
        //
        // v0.4.7：改成**每次运行一个独立文件**（文件名带启动时的本地时间）。
        // 单一文件滚动会把几次运行混在一起，贴日志时很难区分哪段属于哪次复现；
        // 分开后「本次运行」=「本次启动的那个文件」，定位问题不会有歧义。
        .plugin(
            tauri_plugin_log::Builder::new()
                .targets([
                    tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::Stdout),
                    tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::LogDir {
                        file_name: Some(session_log_name()),
                    }),
                ])
                // 单个文件仍保留 5MB 上限并按大小滚动（改名成
                // aoe2mm-<启动时间>.<时间戳>.log），长期挂机不会把硬盘写满。
                // 注意：该策略只约束**单个运行文件**，跨运行的文件清理由
                // prune_old_logs() 负责（见 setup）。
                .max_file_size(5 * 1024 * 1024)
                .rotation_strategy(tauri_plugin_log::RotationStrategy::KeepSome(5))
                // 时间戳用本地时区（默认 UTC，用户对照“几点点的登录按钮”时会差 8 小时）
                .timezone_strategy(tauri_plugin_log::TimezoneStrategy::UseLocal)
                .level(log::LevelFilter::Info)
                .level_for("tao", log::LevelFilter::Warn)
                .level_for("wry", log::LevelFilter::Warn)
                .build(),
        )
        .plugin(tauri_plugin_dialog::init())
        // ★ 应用内更新插件（R187 仅注册，不调用 check/download/install）。
        // 注册位置放在 dialog 之后、setup 之前：它不影响前面几个插件的初始化顺序，
        // 单实例互斥量仍然是最先建立的。
        // 本轮不配置 plugins.updater.pubkey，所以：
        //   - 初始化不需要任何密钥（Builder::new() 只读配置默认值，缺 pubkey 不 panic）；
        //   - 将来未配公钥就调用 check() 会返回错误，而不是静默放行 —— 这正是我们要的失败方向。
        // 前端未申请 updater 命令权限（capabilities 未加 updater:*），JS 侧无法直接调用；
        // 后续轮次全部走 Rust 侧自定义命令。
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(import::ImportTaskRegistry::default())
        // R189：更新任务状态位（进程内单例，不落盘）。本轮只有结构，R190 起由下载/验签/安装流程写入。
        .manage(update_backend::UpdateTaskState::default())
        // 封面图缓存在 %APPDATA% 下的 image_cache 目录；
        // tauri.conf.json 的 assetProtocol.scope 是空的，必须在运行时显式放行，
        // 否则前端 asset: URL 读本地 jpg 会被拒绝。
        // R274：主页面加载完成后注册 WebView2 原生右键菜单过滤；只作用于 label=main，
        // 账号登录弹窗等其他 WebView 不受影响。处理器注册幂等，重复进入不会叠加。
        .on_page_load(|webview, _payload| {
            if webview.label() == "main" {
                install_main_context_menu_filter(webview);
            }
        })
        .setup(|app| {
            images::allow_scope(app.handle());
            // R225：不再在启动时扫描 update_pending/ 并恢复待安装状态。
            // 用户明确要求取消「自动检测本地安装包 + 自动弹提示」；盘上已有的安装包
            // 原样保留，用户可自行运行，应用不在启动阶段碰它。
            // 启动时清理上次崩溃/取消遗留的 import-* 暂存目录（>1 小时）
            if let Ok(root) = mod_root(app.handle()) {
                import::cleanup_stale_staging(&root);
            }
            // R280：已彻底取消启动时自动补登记。
            // status_pending 与 staged_install 都只能由用户在界面上显式操作：
            //  - 遗留待登记 → complete_pending_registration(key)
            //  - 暂存待安装 → install_staged_mod(key)
            // 启动阶段不扫描、不移动、不写 mod-status.json，避免用户未确认时改变正式目录状态。
            // （import-* 过期暂存清理与上述业务任务无关，保持不变。）
            // v0.4.7：每次运行一个日志文件，这里清理超出的历史文件（保留 20 份）。
            // 放在 setup 而不是插件构建期：那时 AppHandle 可用，能拿到准确的日志目录。
            match logs_dir_for(app.handle()) {
                Ok(dir) => prune_old_logs(&dir),
                Err(e) => log::warn!(target: "diagnostics", "清理旧日志跳过：{e}"),
            }
            // ★ 关闭即退出：右上角 X 必须真正结束进程。
            // 病灶：会话探测 / 静默重登会在后台常驻一个**隐藏**的账号 WebView2 窗口
            // （session::ensure_account_window(…, visible=false)，见 online/session.rs:492），
            // tauri 只要窗口表里还有窗口，就永远不认为"窗口全关"，
            // RunEvent::ExitRequested 因此从不触发 → 主窗口关了、进程还活着，
            // 反复开关就会堆出一串僵尸 aoe2-mod-manager.exe。
            match app.get_webview_window("main") {
                Some(main) => {
                    // 启动闪现消除：tauri.conf.json 里 visible=false，窗口创建后先不显示。
                    // 这里手动恢复位置/尺寸/最大化，完成后再 show()，避免默认位置先闪现。
                    // restore_state 失败（无状态文件/文件损坏）不阻断显示，兜底 show()。
                    let restore_flags = tauri_plugin_window_state::StateFlags::SIZE
                        | tauri_plugin_window_state::StateFlags::POSITION
                        | tauri_plugin_window_state::StateFlags::MAXIMIZED;
                    match main.restore_state(restore_flags) {
                        Ok(()) => log::info!(target: "window-state", "启动时主窗口状态已恢复"),
                        Err(e) => log::warn!(target: "window-state", "启动时主窗口状态恢复失败，按默认尺寸显示：{e}"),
                    }
                    // 方案 A：显示前先按持久化明暗主题同步原生窗口装饰，避免标题栏先闪默认深色再切浅色。
                    let persisted_theme = settings::load_for_app(app.handle()).theme;
                    apply_native_theme(app.handle(), &persisted_theme);
                    let _ = main.show();
                    let _ = main.set_focus();

                    let handle = app.handle().clone();
                    main.on_window_event(move |event| {
                        if matches!(event, tauri::WindowEvent::CloseRequested { .. }) {
                            if EXITING.swap(true, Ordering::SeqCst) {
                                return;
                            }
                            log::info!(target: "app-exit", "收到关闭请求：优雅退出 + 强杀兜底");
                            // 主动同步保存主窗口状态：不依赖 RunEvent::Exit 钩子，
                            // 避免 1.2s watchdog 强杀时插件还没来得及写 .window-state.json。
                            let flags = tauri_plugin_window_state::StateFlags::SIZE
                                | tauri_plugin_window_state::StateFlags::POSITION
                                | tauri_plugin_window_state::StateFlags::MAXIMIZED;
                            match handle.save_window_state(flags) {
                                Ok(()) => log::info!(target: "window-state", "关闭时主窗口状态已写入磁盘"),
                                Err(e) => log::warn!(target: "window-state", "关闭时主窗口状态保存失败：{e}"),
                            }
                            // 先走正常退出：让 RunEvent::Exit / 插件清理有机会执行
                            handle.exit(0);
                            // 再挂 OS 级强杀：1.2 秒内没退干净就直接终结进程
                            spawn_exit_watchdog(std::time::Duration::from_millis(1200));
                        }
                    });
                }
                None => log::error!(target: "app-exit", "未找到 label=main 的主窗口，关闭事件未挂载"),
            }
            // v1.0：后台静默建立在线模组索引（中文搜索底座）。
            // 8 秒后才开始，绝不和首屏、登录校验、更新检查抢带宽。
            online_index::spawn_background(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            ui_log,
            get_settings,
            set_locale,
            app_version,
            install_status,
            update_flow::update_check,
            update_flow::update_download,
            update_flow::update_install_pending,
            update_flow::update_reveal_pending,
            update_flow::update_cancel,
            update_flow::update_state,
            check_update,
            check_update_auto,
            fetch_github_releases,
            check_mod_updates,
            candidate_roots,
            detect_root_candidates,
            scan_mods,
            set_mod_root,
            mod_stats,
            online_session_status,
            online_startup_session,
            online_open_login,
            online_open_login_silent,
            online_close_login_window,
            online_reset_login_view,
            online_probe_account_window,
            online_network_diagnosis,
            get_network_settings,
            set_network_settings,
            set_remember_login,
            online_clear_login_cache,
            online_find,
            online_tags,
            reveal_mod_folder,
            online_installed,
            online_detail,
            online_cache_find,
            online_cache_installed,
            online_cache_detail,
            online_cache_pages,
            online_cache_items,
            online_cache_clear,
            online_cache_stat,
            cache_dirs,
            set_cache_dir,
            reset_cache_dir,
            open_cache_dir,
            data_dir_view,
            data_dir_precheck,
            migrate_data_dir,
            open_data_dir,
            open_logs_dir,
            diagnostics_info,
            diagnostics_sanitize_text,
            diag_export_preview,
            diag_export_save,
            online_index_status,
            online_index_sync,
            online_index_pause,
            online_index_search,
            online_index_list,
            online_index_create_date_backfill_start,
            online_index_create_date_backfill_batch,
            online_index_create_date_backfill_pause,
            online_index_detail,
            online_index_detail_backfill_start,
            online_index_detail_backfill_pause,
            online_index_detail_retry,
            online_index_gallery_counts,
    search_local_mods,
    set_enable_indexing,
    set_enable_local_search,
    set_view_prefs,
    set_theme,
    set_accent,
    save_typography_prefs,
    save_installed_card_decor_prefs,
            online_index_clear,
            online_titles_translate_start,
            online_titles_translate_stop,
            online_titles_translate_status,
            translator::translate_mod_text,
            translator::translation_cached,
            translator::translations_cached,
            translator::get_translate_settings,
            translator::set_translate_settings,
            translator::translation_cache_stat,
            translator::translation_cache_clear,
            online_images_local,
            online_images_fetch,
            online_gallery_images_local,
            online_gallery_images_fetch,
            online_cover_sync,
            local_cover_refresh,
            online_install,
            online_pause_install,
            online_clear_resume,
            online_cancel_install,
            online_uninstall,
            delete_mod_files,
            import::analyze_local_zip,
            import::install_local_zip,
            import::cancel_import_task,
            installed_local_index,
            list_pending_registrations,
            complete_pending_registration,
            install_staged_mod,
            open_mod_webpage,
            open_mod_webview_window,
            open_mod_website,
            set_webpage_open_mode,
            presets_list,
            preset_save,
            preset_delete,
            preset_apply,
            toggle_mod_enabled,
            batch_toggle_mods,
            update_mod_priority,
            load_user_data,
            save_user_data,
            load_download_queue,
            save_download_queue,
            open_external,
            launch_game,
            set_game_root_dir,
            detect_game_root
        ])
        .run(tauri::generate_context!())
        .expect("启动 Tauri 应用失败");
}

#[cfg(test)]
mod diagnostics_tests {
    use super::*;

    /// 临时目录：每次用不同名字，避免并行测试互相干扰
    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aoe2mm-diag-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn tail_lines_keeps_the_last_hundred_only() {
        let dir = temp_dir("tail");
        let path = dir.join("aoe2mm.log");
        let body: String = (1..=150).map(|i| format!("line{i}\n")).collect();
        fs::write(&path, body).unwrap();
        let lines = tail_lines(&path, 100);
        assert_eq!(lines.len(), 100);
        assert_eq!(lines.first().map(|s| s.as_str()), Some("line51"));
        assert_eq!(lines.last().map(|s| s.as_str()), Some("line150"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn newest_log_file_ignores_unrelated_files_and_picks_latest() {
        let dir = temp_dir("newest");
        fs::write(dir.join("aoe2mm.log"), "current\n").unwrap();
        fs::write(dir.join("aoe2mm_2026-11-06.log"), "rotated\n").unwrap();
        // 干扰项：同目录的其他文件不应被当成日志
        fs::write(dir.join("readme.txt"), "x").unwrap();
        let picked = newest_log_file(&dir).expect("应该找到一个日志文件");
        let name = picked.file_name().unwrap().to_string_lossy().to_string();
        assert!(name.starts_with("aoe2mm") && name.ends_with(".log"));
        assert!(!tail_lines(&picked, 10).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tail_lines_on_missing_file_returns_empty_instead_of_panicking() {
        let dir = temp_dir("missing");
        assert!(tail_lines(&dir.join("nope.log"), 100).is_empty());
        assert!(newest_log_file(&dir).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn kept_edit_menu_command_keeps_only_four_edit_commands() {
        for name in ["cut", "copy", "paste", "selectAll"] {
            assert!(kept_edit_menu_command(name), "应保留内置命令 {name}");
        }
        for name in [
            "undo",
            "redo",
            "delete",
            "insertEmoji",
            "showPasswordManager",
            "spellCheck",
            "writingDirectionLtr",
            "inspect",
            "viewSource",
            "saveImageAs",
            "copyImage",
        ] {
            assert!(!kept_edit_menu_command(name), "应剔除内置命令 {name}");
        }
    }

    #[test]
    fn kept_edit_menu_command_is_case_sensitive_on_webview_names() {
        // WebView2 内置 Name 为小写标识；意外改写成大写别名不应命中白名单
        assert!(!kept_edit_menu_command("Cut"));
        assert!(!kept_edit_menu_command("SELECTALL"));
        assert!(!kept_edit_menu_command(""));
    }

    #[test]
    fn kept_plain_selection_command_keeps_only_copy() {
        assert!(kept_plain_selection_command("copy"));
        for name in [
            "cut",
            "paste",
            "selectAll",
            "undo",
            "redo",
            "insertEmoji",
            "showPasswordManager",
            "spellCheck",
            "writingDirectionLtr",
            "inspect",
            "viewSource",
            "saveImageAs",
            "copyImage",
            "reload",
            "print",
            "savePageAs",
        ] {
            assert!(!kept_plain_selection_command(name), "普通选区不应保留命令 {name}");
        }
    }

    #[test]
    fn kept_plain_selection_command_is_case_sensitive() {
        assert!(!kept_plain_selection_command("Copy"));
        assert!(!kept_plain_selection_command("COPY"));
        assert!(!kept_plain_selection_command(""));
    }
}
