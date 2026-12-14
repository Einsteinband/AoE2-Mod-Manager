use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use cookie::Expiration;
use tauri::{AppHandle, Emitter, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

use crate::models::Settings;
use crate::net;
use crate::secure;
use crate::settings;
use crate::user_err;
use serde_json::json;

/// 专门用于维持官网登录态的独立窗口。
/// 登录过程完全发生在 WebView2 内，本应用不接触账号密码。
pub const ACCOUNT_WINDOW: &str = "aoe-account";
/// 官网登录入口：实测该地址会 302 到 login.microsoftonline.com（官方行为，不是 bug）
pub const LOGIN_URL: &str = "https://auth.ageofempires.com/";
pub const HOME_URL: &str = "https://www.ageofempires.com/mods/";
/// 判断“是否已登录”时以 API 目标域为准（避免把 www 域上的 WordPress 会话 Cookie 误当成登录态）
pub const API_COOKIE_URL: &str = "https://api.ageofempires.com/";
/// 账号窗口被关闭 / 销毁时广播给前端 SessionController 的事件
pub const ACCOUNT_WINDOW_CLOSED_EVENT: &str = "online://account-window-closed";
/// 会话凭证被真正清除（退出登录）时广播：前端据此复位身份态。
/// 与 `online_index::CANCEL_EVENT` 彻底分离：后者只表示索引同步中止，不承担登出语义。
pub const SESSION_INVALIDATED_EVENT: &str = "online://session-invalidated";

/// 日志 URL 脱敏：剥掉 query 与 fragment（OAuth `code` / `state` / `nonce` 只出现在这里）。
/// 日志只保留 scheme://host/path，绝不打印敏感参数。
fn redact_url(raw: &str) -> String {
    // R256：与 webpage 共用同一套 URL 脱敏规则，避免两处实现漂移。
    crate::log_safe::redact_url(raw)
}
/// WebView2 用户数据目录名。固定放在 LocalAppData，不随 exe 位置变化，
/// 这样 dev / release / 换构建目录都不会丢会话。
const WEBVIEW_DIR: &str = "webview2";

/// 记录最近一次由我们主动隐藏窗口的原因，用于在 CloseRequested 日志里标注来源
static LAST_PROGRAMMATIC_REASON: Mutex<String> = Mutex::new(String::new());

/// Cookie header 内存缓存：前端每 2.5 秒轮询一次会话状态，
/// 没有变化时不该每次都全量遍历 WebView2 Cookie + 重复打诊断日志。
/// TTL 5 秒；登录成功（cookie 变持久）或退出登录（cookie 被清空）时主动失效。
static COOKIE_HEADER_CACHE: Mutex<Option<(Instant, String)>> = Mutex::new(None);
const COOKIE_HEADER_TTL: Duration = Duration::from_secs(5);

/// DPAPI 写盘节流：登录成功瞬间并发请求会导致同一秒内重复加密 + 写盘 3 次。
/// 1 秒内只写一次，其余调用直接跳过（下次 probe 会自然补写）。
static LAST_COOKIE_SAVE: Mutex<Option<Instant>> = Mutex::new(None);
const COOKIE_SAVE_THROTTLE: Duration = Duration::from_secs(1);

/// SSO 回调链诊断计时：只服务于日志时序（上一跳间隔 / 距开窗毫秒数），
/// 不参与任何认证判定。None = 本轮尚未打开手动登录窗口。
#[derive(Clone, Copy)]
struct SsoDebugClock {
    login_start: Instant,
    last_nav: Option<Instant>,
}

static SSO_DEBUG: Mutex<Option<SsoDebugClock>> = Mutex::new(None);

/// 手动登录开窗时记录本轮起点（purge 之后、导航之前调用）。
pub fn mark_login_start() {
    let now = Instant::now();
    if let Ok(mut slot) = SSO_DEBUG.lock() {
        *slot = Some(SsoDebugClock {
            login_start: now,
            last_nav: None,
        });
    }
}

/// 读取当前时序：(距上一跳导航毫秒, 距开窗毫秒)，不更新时钟。
fn nav_timing() -> (Option<u128>, Option<u128>) {
    let now = Instant::now();
    let Ok(guard) = SSO_DEBUG.lock() else {
        return (None, None);
    };
    let Some(clock) = guard.as_ref() else {
        return (None, None);
    };
    (
        clock.last_nav.map(|p| now.duration_since(p).as_millis()),
        Some(now.duration_since(clock.login_start).as_millis()),
    )
}

/// 记录本跳导航时刻，供下一跳计算间隔。
fn touch_nav() {
    if let Ok(mut slot) = SSO_DEBUG.lock() {
        if let Some(clock) = slot.as_mut() {
            clock.last_nav = Some(Instant::now());
        }
    }
}

/// 快照触发点归类：只按路径关键词匹配，不拦截导航、不改判定。
fn snapshot_reason_for_url(url: &str) -> Option<&'static str> {
    let path = url.to_ascii_lowercase();
    if path.contains("/home/msacomplete") {
        Some("msacomplete")
    } else if path.contains("/sign-in/") {
        Some("sign-in")
    } else {
        None
    }
}

/// 主动失效 cookie header 缓存（退出登录、cookie 被清空或改成持久型后调用）。
pub fn invalidate_cookie_header_cache() {
    if let Ok(mut slot) = COOKIE_HEADER_CACHE.lock() {
        if slot.is_some() {
            *slot = None;
            log::debug!(target: "account", "Cookie 头内存缓存已主动失效");
        }
    }
}

pub fn note_programmatic_hide(reason: &str) {
    if let Ok(mut slot) = LAST_PROGRAMMATIC_REASON.lock() {
        *slot = reason.to_string();
    }
    log::info!(target: "account-window", "程序主动隐藏/销毁窗口：{reason}");
}

/// 清空程序侧关闭原因。原因只对「紧接着发生的这一次」窗口关闭有效，
/// 消费一次后必须清空，避免上一轮退出登录的旧原因污染下一次普通关窗的归类。
pub fn clear_programmatic_reason() {
    if let Ok(mut slot) = LAST_PROGRAMMATIC_REASON.lock() {
        slot.clear();
    }
}

fn last_programmatic_reason() -> String {
    LAST_PROGRAMMATIC_REASON
        .lock()
        .map(|v| v.clone())
        .unwrap_or_default()
}

fn describe_cookies(cookies: &[cookie::Cookie<'static>]) -> String {
    if cookies.is_empty() {
        return "(无)".to_string();
    }
    cookies
        .iter()
        .map(|c| format!("{}(domain={})", c.name(), c.domain().unwrap_or("<host-only>")))
        .collect::<Vec<_>>()
        .join(", ")
}

/// 全量 Cookie 的元数据快照：只打印 name/domain/path/secure/httpOnly/sameSite/是否会话 Cookie，
/// **绝不打印 value**。用来区分“抓取太早”与“会话 Cookie 根本不落盘”这两个病因。
fn describe_full(cookies: &[cookie::Cookie<'static>]) -> String {
    if cookies.is_empty() {
        return "(无)".to_string();
    }
    cookies
        .iter()
        .map(|c| {
            let secure = if c.secure().unwrap_or(false) { "secure" } else { "insecure" };
            let http_only = if c.http_only().unwrap_or(false) { "httpOnly" } else { "jsVisible" };
            let same_site = c
                .same_site()
                .map(|s| format!("sameSite={:?}", s))
                .unwrap_or_else(|| "sameSite=default".to_string());
            let expiry = match c.expires() {
                Some(Expiration::DateTime(dt)) => format!("expires={}", dt.unix_timestamp()),
                _ => "expires=session".to_string(),
            };
            format!(
                "{}[domain={},path={},{},{},{},{},{}]",
                c.name(),
                c.domain().unwrap_or("<host-only>"),
                c.path().unwrap_or("/"),
                if is_session_cookie(c) { "session" } else { "persistent" },
                secure,
                http_only,
                same_site,
                expiry
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// 诊断关注的身份 Cookie 名（子串匹配，只记录“是否出现”，不记值）。
/// 顺序对应快照行 identity 字段，新增键请同步补测试。
fn identity_presence(all: &[cookie::Cookie<'static>]) -> String {
    let has = |key: &str| {
        all.iter()
            .any(|c| c.name().to_ascii_lowercase().contains(key))
    };
    format!(
        "wp={} services={} authSession={} phpsessid={} azureMsa={} correlation={} wpSec={} ageUser={}",
        has("wordpress_logged_in"),
        has("ageofempiresservices"),
        has("ageauthsession"),
        has("phpsessid"),
        has("azuremsa.cookie"),
        has("correlation"),
        has("wordpress_sec"),
        has("age-user"),
    )
}

/// 全量 Cookie 元数据快照：**只记 name/domain/path/属性/过期时间，绝不记 value**。
/// 用于区分“服务端没下发”“落到其他子域”“落地延迟”“读取/过滤链漏读”四种病因。
/// `prev_ms`/`login_ms` 由调用方按当前导航时刻传入（见 nav_timing）。
pub fn log_cookie_snapshot(
    webview: &WebviewWindow,
    reason: &str,
    url: &str,
    prev_ms: Option<u128>,
    login_ms: Option<u128>,
) {
    let safe = redact_url(url);
    let all = match webview.cookies() {
        Ok(list) => list,
        Err(e) => {
            log::warn!(
                target: "account",
                "[SessionCookieSnapshot] reason={reason} url={safe} 读取 Cookie 失败：{e}"
            );
            return;
        }
    };
    let count = all.len();
    let prev = prev_ms.map(|v| v.to_string()).unwrap_or_else(|| "-".to_string());
    let login = login_ms.map(|v| v.to_string()).unwrap_or_else(|| "-".to_string());
    log::info!(
        target: "account",
        "[SessionCookieSnapshot] reason={reason} url={safe} cookies={count} elapsed_since_prev_nav_ms={prev} elapsed_since_login_start_ms={login} identity={} items={}",
        identity_presence(&all),
        describe_full(&all),
    );
}

/// 关窗前快照入口：供 `online_close_login_window`（hide 路径）与关闭事件共用。
pub fn snapshot_before_close(app: &AppHandle) {
    let Some(win) = app.get_webview_window(ACCOUNT_WINDOW) else {
        return;
    };
    let url = win
        .url()
        .map(|u| u.as_str().to_string())
        .unwrap_or_default();
    let (prev_ms, login_ms) = nav_timing();
    tauri::async_runtime::spawn_blocking(move || {
        log_cookie_snapshot(&win, "before-close", &url, prev_ms, login_ms);
    });
}

/// 全量 Cookie 诊断只打一次：`collect_cookie_header` 每次请求前都会调，
/// 翻页 50 页就是 50 行日志，这里用一次性开关兑掉。
static ALL_COOKIES_LOGGED: AtomicBool = AtomicBool::new(false);

/// 打印全量 Cookie 的元数据（name/domain/path/session|persistent），**全进程只打一次**。
/// 内容与旧版 `collect_cookie_header` 里的全量诊断行完全一致。
pub fn log_all_cookies_once(webview: &WebviewWindow) {
    // swap 成功 = 本进程第一次进来；失败直接返回，不读 Cookie 也不写日志
    if ALL_COOKIES_LOGGED.swap(true, Ordering::Relaxed) {
        return;
    }
    match webview.cookies() {
        Ok(all) => log::info!(
            target: "account",
            "全量 Cookie {} 条：{}",
            all.len(),
            describe_full(&all)
        ),
        Err(e) => {
            // 读失败不算“已打印过”，放开开关下次再试
            ALL_COOKIES_LOGGED.store(false, Ordering::Relaxed);
            log::warn!(target: "account", "读取全量 Cookie 失败：{e}");
        }
    }
}

/// 给账号窗口挂上关闭/销毁事件日志，并把窗口关闭广播给前端 SessionController。
/// 前端据此结束当前登录尝试（waitingBrowser → cancelled/idle），不再靠固定轮询猜测窗口状态。
fn attach_window_logging(window: &WebviewWindow, app: &AppHandle) {
    let handle = window.clone();
    let app_clone = app.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::CloseRequested { .. } => {
            let url = handle
                .url()
                .map(|u| redact_url(u.as_str()))
                .unwrap_or_else(|e| format!("<读取 URL 失败：{e}>"));
            let reason = last_programmatic_reason();
            // 原因已被本次关闭事件消费，立即清空：旧 logout 原因不能污染下一次关窗归类
            clear_programmatic_reason();
            let user_closed = reason.is_empty();
            // 诊断快照：窗口即将关闭前抓一次全量 Cookie 元数据（不含值）。
            // 用于判断身份 Cookie 是否在关窗前才异步落地（对照 msacomplete / sign-in 快照）。
            let raw_url = handle
                .url()
                .map(|u| u.as_str().to_string())
                .unwrap_or_default();
            let (prev_ms, login_ms) = nav_timing();
            let snap_handle = handle.clone();
            tauri::async_runtime::spawn_blocking(move || {
                log_cookie_snapshot(&snap_handle, "before-close", &raw_url, prev_ms, login_ms);
            });
            log::warn!(
                target: "account-window",
                "窗口被请求关闭（CloseRequested）：label={} url={} 最近一次程序侧原因={}",
                handle.label(),
                url,
                if user_closed { "（无，可能是用户点了关闭按钮）" } else { reason.as_str() }
            );
            let emit_reason = if user_closed { "user" } else { "programmatic" };
            if let Err(e) = app_clone.emit(
                ACCOUNT_WINDOW_CLOSED_EVENT,
                json!({ "reason": emit_reason }),
            ) {
                log::debug!(target: "account-window", "窗口关闭事件发送失败：{e}");
            }
        }
        WindowEvent::Destroyed => {
            log::warn!(target: "account-window", "窗口已销毁（Destroyed）：label={}", handle.label());
            if let Err(e) = app_clone.emit(
                ACCOUNT_WINDOW_CLOSED_EVENT,
                json!({ "reason": "destroyed" }),
            ) {
                log::debug!(target: "account-window", "窗口销毁事件发送失败：{e}");
            }
        }
        _ => {}
    });
}

/// 持久化的 WebView2 数据目录（登录态就存在这里，应用启动时绝不清空）
pub fn webview_data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let base = app
        .path()
        .app_local_data_dir()
        .map_err(|e| user_err("session.dataDirLocateFailed", json!({ "error": e.to_string() })))?;
    let dir = base.join(WEBVIEW_DIR);
    std::fs::create_dir_all(&dir).map_err(|e| {
        user_err(
            "session.dataDirCreateFailed",
            json!({ "path": dir.display().to_string(), "error": e.to_string() }),
        )
    })?;
    Ok(dir)
}

fn resolve_net(app: &AppHandle) -> net::NetResolution {
    let settings = settings::load_for_app(app);
    match net::resolve(&net::NetConfig::from_settings(&settings)) {
        Ok(resolved) => resolved,
        Err(e) => {
            log::warn!(target: "account-window", "网络配置解析失败（{e}），本次按直连处理");
            net::NetResolution::direct(Some(user_err(
                "net.configInvalid",
                json!({ "error": e.to_string() }),
            )))
        }
    }
}

pub fn ensure_account_window(
    app: &AppHandle,
    url: &str,
    visible: bool,
    title: Option<&str>,
    reason: &str,
) -> Result<WebviewWindow, String> {
    // 新一轮开窗：清掉上一轮退出/隐藏残留的程序侧原因，避免普通关窗被误记为主动 logout
    clear_programmatic_reason();
    if let Some(existing) = app.get_webview_window(ACCOUNT_WINDOW) {
        log::info!(
            target: "account-window",
            "复用已有窗口 label={} reason={reason} visible={} 请求地址={}",
            existing.label(),
            visible,
            url
        );
        if visible {
            let _ = existing.show();
            let _ = existing.unminimize();
            let _ = existing.set_focus();
            if let Ok(parsed) = Url::parse(url) {
                if let Err(e) = existing.navigate(parsed) {
                    log::warn!(target: "account-window", "导航失败：{e}");
                }
            }
        }
        return Ok(existing);
    }

    let parsed = Url::parse(url).map_err(|e| user_err("session.loginUrlInvalid", json!({ "error": e.to_string() })))?;
    let data_dir = webview_data_dir(app)?;
    let resolved = resolve_net(app);
    let browser_args = net::webview_args(&resolved);

    // R256：url 走统一脱敏（去掉 userinfo/query/fragment），代理只保留 scheme://host:port。
    let safe_proxy = match resolved.proxy_url.as_deref() {
        Some(raw) => crate::log_safe::redact_proxy(raw),
        None => "None".to_string(),
    };
    log::info!(
        target: "account-window",
        "创建账号窗口 reason={reason} url={} visible={} 数据目录={} 代理={}",
        redact_url(url),
        visible,
        data_dir.display(),
        safe_proxy
    );

    let app_clone = app.clone();
    let mut builder = WebviewWindowBuilder::new(app, ACCOUNT_WINDOW, WebviewUrl::External(parsed))
        // 标题由前端按当前界面语言传入（i18n key：online.loginWindowTitle）；
        // 静默登录窗口不可见，调用方传 None，沿用下面的通用默认标题。
        .title(title.unwrap_or("Age of Empires"))
        .inner_size(520.0, 780.0)
        .min_inner_size(420.0, 600.0)
        .visible(visible)
        // 关键：固定且持久的数据目录，登录 Cookie 才会留下来（“记住我”的前提）
        .data_directory(data_dir)
        .on_navigation(move |target| {
            // 只记录不拦截：硬白名单会打断 Xbox Live / Steam 授权的中间跳转
            let raw = target.as_str().to_string();
            let safe = redact_url(&raw);
            let (prev_ms, login_ms) = nav_timing();
            touch_nav();
            let prev = prev_ms.map(|v| v.to_string()).unwrap_or_else(|| "-".to_string());
            let login = login_ms.map(|v| v.to_string()).unwrap_or_else(|| "-".to_string());
            if raw.contains("/signin-steam") || raw.contains("/Home/CompleteLogin") {
                log::info!(
                    target: "account-window",
                    "授权回跳（凭据已提交）：{safe} elapsed_since_prev_nav_ms={prev} elapsed_since_login_start_ms={login}"
                );
            } else {
                log::info!(
                    target: "account-window",
                    "页面导航：{safe} elapsed_since_prev_nav_ms={prev} elapsed_since_login_start_ms={login}"
                );
            }
            // 诊断快照：msacomplete / sign-in 两个节点各抓一次全量 Cookie 元数据（不含值）。
            // 放到阻塞线程读 Cookie，避免在导航回调里阻塞主线程。
            if let Some(reason) = snapshot_reason_for_url(&raw) {
                let app_h = app_clone.clone();
                let raw_owned = raw.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    if let Some(win) = app_h.get_webview_window(ACCOUNT_WINDOW) {
                        log_cookie_snapshot(&win, reason, &raw_owned, prev_ms, login_ms);
                    }
                });
            }
            true
        });

    if let Some(args) = browser_args.as_deref() {
        // 启动参数里可能内嵌 `--proxy-server=http://user:pass@host`，统一掩掉 userinfo。
        log::info!(
            target: "account-window",
            "WebView2 启动参数：{}",
            crate::log_safe::redact_text(args)
        );
        // 注意：这会整体替换 wry 的默认参数，net::webview_args 已把默认串带上
        builder = builder.additional_browser_args(args);
    } else {
        log::info!(
            target: "account-window",
            "未传 --proxy-server：WebView2 将自行跟随 Windows 系统代理"
        );
    }

    let window = builder.build().map_err(|e| {
        // 用户报「点击登录没反应」时最先要看的就是这一条：
        // 带上 label / 可见性 / 目标地址 + Debug（含底层 WebView2 HRESULT）；
        // R256：URL 与 Debug 串都先过脱敏，避免错误链里带入 userinfo。
        log::error!(
            target: "account-window",
            "创建账号窗口失败 label={} visible={} url={}：{e}（debug: {}）",
            ACCOUNT_WINDOW,
            visible,
            redact_url(url),
            crate::log_safe::redact_mixed_text(&format!("{e:?}"))
        );
        user_err("session.loginWindowFailed", json!({ "error": e.to_string() }))
    })?;

    attach_window_logging(&window, app);
    log::info!(target: "account-window", "账号窗口创建成功 label={}", window.label());
    Ok(window)
}

/// 销毁账号窗口（切换网络设置、退出登录时使用）
pub fn destroy_account_window(app: &AppHandle, reason: &str) {
    if let Some(win) = app.get_webview_window(ACCOUNT_WINDOW) {
        note_programmatic_hide(reason);
        if let Err(e) = win.destroy() {
            log::warn!(target: "account-window", "销毁账号窗口失败：{e}");
        }
    }
}

/// 清除登录缓存（退出登录唯一入口）：阻断账号窗口重载 → 清 AoE Cookie
/// → 删 DPAPI 会话缓存 → 删 WebView2 数据目录。
/// **任何一步失败都必须返回 Err**：前端据此显示“退出登录失败”，绝不谎报成功。
/// **必须在阻塞线程里调用。**
pub fn clear_login_cache(app: &AppHandle) -> Result<String, String> {
    log::info!(
        target: "account-window",
        "开始退出登录：阻断窗口重载 → 清 AoE Cookie → 删数据目录"
    );
    let mut failures: Vec<String> = Vec::new();

    // ① 窗口还活着时：先断掉页面重载、清 AoE Cookie（清理需要活窗口），再销毁窗口
    if let Err(e) = invalidate_cached_session(app) {
        failures.push(e);
    }

    // ② DPAPI 加密会话缓存：存在才删，删不掉也算失败
    if let Ok(cache_path) = settings::session_cache_for(app) {
        if cache_path.exists() {
            if let Err(e) = secure::clear(&cache_path) {
                log::error!(target: "session-cache", "删除加密会话缓存失败：{e}");
                failures.push(user_err(
                    "session.cacheClearFailed",
                    json!({ "error": e.to_string() }),
                ));
            }
        }
    }

    let dir = webview_data_dir(app)?;
    // 窗口刚销毁，WebView2 可能还持有数据库/缓存文件句柄，先等 1 秒再删。
    std::thread::sleep(Duration::from_millis(1000));
    let mut removed = false;
    let mut last_err = String::new();
    for attempt in 0..3 {
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => {
                removed = true;
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                removed = true;
                break;
            }
            Err(e) => {
                last_err = e.to_string();
                log::warn!(
                    target: "account-window",
                    "第 {} 次删除 WebView2 数据目录失败：{e}",
                    attempt + 1
                );
                if attempt < 2 {
                    std::thread::sleep(Duration::from_millis(1000));
                }
            }
        }
    }
    if !removed {
        // 3 次都失败：只记 WARN，不阻塞退出登录主流程。
        // 文件句柄可能被其他进程占用（杀软索引、资源管理器预览窗格等），下次启动再清即可。
        log::warn!(
            target: "account-window",
            "WebView2 数据目录清理未完成（不阻塞退出登录，下次启动将重试）：{}（{last_err}）",
            dir.display()
        );
    }

    if !failures.is_empty() {
        log::error!(
            target: "account-window",
            "退出登录未完成：{}",
            failures.join("；")
        );
        // detail 里可能又是一串 aoe2mm:err 子错误（同样用「；」拼接），
        // 前端 translateBackendMessage 会逐段翻译，不会把协议串甩给用户。
        return Err(user_err(
            "session.logoutFailed",
            json!({ "detail": failures.join("；") }),
        ));
    }
    let _ = std::fs::create_dir_all(&dir);

    Ok(user_err(
        "session.logoutDone",
        json!({ "path": dir.display().to_string() }),
    ))
}

/// 读取“将要发送给 api.ageofempires.com 的 Cookie”。
/// 先用 cookies_for_url(api) 精确匹配目标域，避免把 www.ageofempires.com 上的
/// WordPress/Analytics Cookie 误判成登录态（这正是之前登录窗口“秒关”的原因）。
pub fn collect_cookie_header(webview: &WebviewWindow) -> Result<String, String> {
    collect_cookie_header_inner(webview, true)
}

/// 认证探针专用：跳过 5 秒内存缓存，保证登录窗口刚落下的 Cookie 立刻参与探针。
/// 普通业务请求仍走缓存，避免每页 /Find 都全量遍历 WebView2 Cookie。
pub fn collect_cookie_header_fresh(webview: &WebviewWindow) -> Result<String, String> {
    collect_cookie_header_inner(webview, false)
}

fn collect_cookie_header_inner(webview: &WebviewWindow, use_cache: bool) -> Result<String, String> {
    // 缓存命中：5 秒内复用上次拼装结果，避免轮询时重复全量遍历 WebView2 Cookie。
    // 登录成功 / 退出登录时会主动调 invalidate_cookie_header_cache() 失效。
    // 认证探针必须传 use_cache=false：登录跳转完成与 Cookie 落盘之间没有可靠的失效点，
    // 5 秒缓存会让刚登录后的第一次探针继续拿登录前的旧 header。
    if use_cache {
        if let Ok(slot) = COOKIE_HEADER_CACHE.lock() {
            if let Some((at, header)) = slot.as_ref() {
                if at.elapsed() < COOKIE_HEADER_TTL {
                    log::debug!(
                        target: "account",
                        "Cookie 头缓存命中（{} 秒前拼，{} 字节）",
                        at.elapsed().as_secs(),
                        header.len()
                    );
                    return Ok(header.clone());
                }
            }
        }
    }

    let targeted = match Url::parse(API_COOKIE_URL) {
        Ok(parsed) => match webview.cookies_for_url(parsed) {
            Ok(list) => {
                log::info!(
                    target: "account",
                    "cookies_for_url({}) 返回 {} 条：{}",
                    API_COOKIE_URL,
                    list.len(),
                    describe_cookies(&list)
                );
                list
            }
            Err(e) => {
                log::warn!(target: "account", "cookies_for_url 失败：{e}");
                Vec::new()
            }
        },
        Err(e) => {
            log::warn!(target: "account", "API_COOKIE_URL 解析失败：{e}");
            Vec::new()
        }
    };

    // 诊断：记录本次 header 的来源（只看不改）
    let mut header_source = "cookies_for_url(api)";
    let mut chosen = targeted;
    if chosen.is_empty() {
        // 退回全量后仍必须按目标 URL 的 scheme/host/path/过期时间逐条过滤。
        // 不能用“域名以 ageofempires.com 结尾”一把抓：那会把 auth / www 子域上的
        // AgeAuthSession、PHPSESSID 塞进 api 请求，浏览器绝不会这样发。
        let all = webview.cookies().unwrap_or_default();
        let now = time::OffsetDateTime::now_utc();
        let filtered: Vec<_> = all
            .into_iter()
            .filter(|c| cookie_applies_to_target(c, "https", "api.ageofempires.com", "/", now))
            .collect();
        log::info!(
            target: "account",
            "api 目标域无 Cookie，按目标域过滤后得到 {} 条：{}",
            filtered.len(),
            describe_cookies(&filtered)
        );
        header_source = "全量 fallback(target-scope)";
        chosen = filtered;
    }

    let mut jar: Vec<(String, String)> = Vec::new();
    for cookie in chosen.iter() {
        let value = cookie.value().to_string();
        if value.is_empty() {
            continue;
        }
        let name = cookie.name().to_string();
        if let Some(slot) = jar.iter_mut().find(|(n, _)| n == &name) {
            // 同名只保留一条；cookies_for_url 已按作用域过滤，这里按最后出现的
            // 新值覆盖旧值。绝不跨域补入，避免旧域凭证覆盖新登录。
            slot.1 = value;
        } else {
            jar.push((name, value));
        }
    }

    // 诊断：这个 header 实际装了哪些 name，以及它是从哪个渠道来的
    {
        let names: Vec<&str> = jar.iter().map(|(n, _)| n.as_str()).collect();
        log::info!(
            target: "account",
            "Cookie 头来源={} 共 {} 条：{}",
            header_source,
            names.len(),
            if names.is_empty() { "(空)".to_string() } else { names.join(", ") }
        );
    }

    let header = jar
        .into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ");

    // 写入内存缓存，供 5 秒内的轮询复用
    if let Ok(mut slot) = COOKIE_HEADER_CACHE.lock() {
        *slot = Some((Instant::now(), header.clone()));
    }

    Ok(header)
}

/// 判断一条 Cookie 是否真的会随浏览器请求发往目标 URL。
/// 规则对齐 RFC 6265：Domain 必须匹配目标 host（含子域），Path 必须前缀匹配，
/// 已过期的持久 Cookie 不再发送。用于全量 fallback，避免跨子域注入凭证。
fn cookie_applies_to_target(
    cookie: &cookie::Cookie<'static>,
    scheme: &str,
    host: &str,
    request_path: &str,
    now: time::OffsetDateTime,
) -> bool {
    let target_host = host.trim_start_matches('.').to_ascii_lowercase();
    let Some(cookie_domain) = cookie.domain().map(|d| d.trim_start_matches('.').to_ascii_lowercase())
    else {
        // host-only Cookie 的原始 host 无法从 cookie crate 恢复；fallback 宁可漏发，
        // 也不能把 auth/www 子域的 host-only Cookie 注入 api 请求。
        return false;
    };
    let domain_ok = target_host == cookie_domain
        || target_host.ends_with(&format!(".{cookie_domain}"));
    if !domain_ok {
        return false;
    }

    let cookie_path = cookie.path().unwrap_or("/");
    let path_ok = if cookie_path == "/" || request_path == cookie_path {
        true
    } else {
        request_path.starts_with(cookie_path)
            && request_path[cookie_path.len()..].starts_with('/')
    };
    if !path_ok {
        return false;
    }

    if cookie.secure().unwrap_or(false) && scheme != "https" {
        return false;
    }

    match cookie.expires() {
        Some(Expiration::DateTime(expires)) => expires > now,
        _ => true,
    }
}

/// 会话来源：webview = WebView2 内实时 Cookie；cache = DPAPI 加密缓存
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionSource {
    Webview,
    Cache,
}

impl SessionSource {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionSource::Webview => "webview",
            SessionSource::Cache => "cache",
        }
    }
}

pub struct SessionProbe {
    pub header: String,
    pub source: SessionSource,
}

fn remember_login_enabled(app: &AppHandle) -> bool {
    settings::load_for_app(app).remember_login
}

/// 一次性日志：本进程第一次读到开关值时记一条（target=settings）
fn log_remember_login_once(enabled: bool) {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if LOGGED.swap(true, Ordering::Relaxed) {
        return;
    }
    log::info!(target: "settings", "读取持久登录开关 remember_login={enabled}");
}

/// 一次性日志：避免每次会话探测都刷一条“跳过持久化”
fn log_skip_persist_once() {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if LOGGED.swap(true, Ordering::Relaxed) {
        return;
    }
    log::info!(target: "session-cookie", "持久登录开关关闭，跳过 Cookie 持久化");
}

/// 全局“会话已结束”取消信号：索引同步每页开始前检查它（见 `online_index`）。
/// 退出登录时置位，登录成功后复位。
static SYNC_CANCELLED: AtomicBool = AtomicBool::new(false);

/// 置位取消标记并广播「索引同步中止」事件。
/// 仅中止索引同步流程，**不承担登出语义**：登录前清 Cookie（purge）也会调用本函数，
/// 此时不能让前端复位身份态。真正的会话失效由 `invalidate_cached_session` 发独立事件。
pub fn cancel_sync(app: &AppHandle) {
    SYNC_CANCELLED.store(true, Ordering::SeqCst);
    log::warn!(
        target: "index",
        "索引同步取消标记已置位，本轮同步会在下一页之前中断（不表示登出）"
    );
    if let Err(e) = app.emit(crate::online_index::CANCEL_EVENT, "index-aborted") {
        log::debug!(target: "index", "索引中止事件发送失败：{e}");
    }
}

/// 真正清除会话凭证后广播：前端 SessionController 据此复位身份态。
/// 与索引中止事件分开，避免 purge（登录前清 Cookie）被误判成退出登录。
fn broadcast_session_invalidated(app: &AppHandle) {
    if let Err(e) = app.emit(SESSION_INVALIDATED_EVENT, "invalidated") {
        log::debug!(target: "session", "会话失效事件发送失败：{e}");
    }
}

/// 索引同步每页开始前调用：true = 会话已结束，必须立刻停手
pub fn is_sync_cancelled() -> bool {
    SYNC_CANCELLED.load(Ordering::SeqCst)
}

/// 会话恢复（探到有效凭证）后复位取消标记
pub fn clear_sync_cancel() {
    SYNC_CANCELLED.store(false, Ordering::SeqCst);
}

/// 取会话：优先 WebView2 实时 Cookie（并顺手刷新加密缓存），
/// 实时 Cookie 为空时若开启“记住登录”则回退到加密缓存。
pub fn probe_session(app: &AppHandle, allow_cache: bool) -> Result<SessionProbe, String> {
    let settings: Settings = settings::load_for_app(app);
    log_remember_login_once(settings.remember_login);
    let window = ensure_account_window(app, HOME_URL, false, None, "session-probe")?;
    let header = collect_cookie_header_fresh(&window)?;
    let live_candidate = !header.is_empty() && has_auth_candidate(&header);

    // 节流的 DPAPI 头持久化：仅在实时 WebView 候选出现 API 域票据（.AgeOfEmpiresServices）时写入，
    // 不无条件保存游客 / 纯辅助 Cookie。缓存是否有效仍由启动期 `has_real_credential` 把关。
    let persist_live_header = |header: &str| {
        if !settings.remember_login {
            return;
        }
        if let Ok(path) = settings::session_cache_for(app) {
            // 节流：1 秒内只写一次盘，避免登录成功瞬间并发请求重复 DPAPI 加密
            let should_save = match LAST_COOKIE_SAVE.lock() {
                Ok(slot) => match slot.as_ref() {
                    Some(at) => at.elapsed() >= COOKIE_SAVE_THROTTLE,
                    None => true,
                },
                Err(_) => true,
            };
            if should_save {
                match secure::save(&path, header) {
                    Ok(()) => {
                        if let Ok(mut slot) = LAST_COOKIE_SAVE.lock() {
                            *slot = Some(Instant::now());
                        }
                        log::info!(
                            target: "session-cache",
                            "已用 DPAPI 加密保存会话 Cookie（{} 字节，内容不打印）",
                            header.len()
                        );
                    }
                    Err(e) => log::warn!(target: "session-cache", "保存会话缓存失败：{e}"),
                }
            } else {
                log::debug!(
                    target: "session-cache",
                    "DPAPI 保存节流：距上次不足 1 秒，跳过写盘（{} 字节 header）",
                    header.len()
                );
            }
        }
    };

    if !header.is_empty() && has_real_credential(&header) {
        // 诊断：先回答“这份 header 里到底有没有真凭证”
        log_key_credentials(&header);
        persist_live_header(&header);
        // 门控：开关关闭时只用本次进程内的会话，绝不把 AoE 凭证写进磁盘
        if settings.remember_login {
            match persist_auth_cookies(&window) {
                Ok(n) if n > 0 => {
                    log::info!(
                        target: "session-cookie",
                        "已把 {n} 条会话 Cookie 改成 7 天持久 Cookie（下次启动无需重新登录）"
                    );
                    // cookie 属性变更后，下一次轮询重新拼 header（缓存里的是 session 态的旧值）
                    invalidate_cookie_header_cache();
                }
                Ok(_) => {}
                Err(e) => log::warn!(target: "session-cookie", "持久化会话 Cookie 失败：{e}"),
            }
        } else {
            log_skip_persist_once();
        }
        // 拿到有效会话：之前的“已退出登录”取消标记作废，索引可以重新跑
        clear_sync_cancel();
        // 登录成功后的第一次探测：把全量 Cookie 快照打一次（全进程仅一次）
        log_all_cookies_once(&window);
        log::info!(target: "account", "credential-candidate：取到 WebView2 Cookie 头，长度={} 字节（内容不打印；仍非 authenticated，待 API 探针背书）", header.len());
        let probe = SessionProbe { header, source: SessionSource::Webview };
        log_probe_source(&probe);
        return Ok(probe);
    }

    // 实时 header 有 WordPress / 官方票据，但缺 API 域票据：仍然必须使用实时值，
    // 不能回退 DPAPI 旧缓存。旧缓存会覆盖用户刚刚完成的网页登录，是“官网已登录、
    // 管理器仍用旧凭证”的另一条路径。是否真登录交给 API 探针，不在这里伪造。
    if live_candidate {
        log::info!(
            target: "account",
            "credential-candidate：WebView2 有实时登录候选（{} 字节），但缺 API 域完整票据；使用实时 header，不回退旧缓存",
            header.len()
        );
        log_key_credentials(&header);
        // Services-only 实时会话：API 域票据已落地时也允许写入 DPAPI 缓存，避免新鲜会话
        // 退出重开后被旧缓存覆盖；纯辅助 Cookie（AgeAuthSession / PHPSESSID）不写盘。
        if has_services_ticket(&header) {
            persist_live_header(&header);
        }
        let probe = SessionProbe { header, source: SessionSource::Webview };
        log_probe_source(&probe);
        return Ok(probe);
    }

    // 诊断（v3.2，只记录不改判定）：有 Cookie 却没有被认作真凭证时，把名字清单打全。
    // 「登录成功却仍显示未登录」时，这一行能直接回答缺的是 wordpress_logged_in
    // 还是 PHPSESSID，不用再靠猜。
    // 分层语义：cookie-present（header 非空）≠ credential-candidate（含真凭证）≠
    // credential-restored（从加密缓存恢复）≠ session-validated（API 探针 200）≠ authenticated。
    // 这里只回答「本机有没有候选凭证」，是否真登录必须由前端 /Installed 探针背书。
    if !header.is_empty() {
        log::info!(
            target: "account",
            "cookie-present：WebView2 有 {} 段 Cookie，但未识别到真凭证（credential-candidate 不成立）",
            header.split(';').count()
        );
        log_cookie_names_diagnostic(&header);
    }

    // DPAPI 旧缓存回退只在启动 / 后台校验场景允许（remember-login 恢复）。
    // 手动登录 / 重认证流程（allow_cache=false）期间禁止回退：WebView 暂时没 Cookie 时，
    // 必须继续等待新 SSO 落地，绝不能拿旧缓存的 /Installed 结果冒充本次手动登录成功。
    if allow_cache {
        if settings.remember_login {
            if let Ok(path) = settings::session_cache_for(app) {
                if let Some(cached) = secure::load(&path) {
                    log::info!(
                        target: "session-cache",
                        "WebView2 无可用 cookie-present，从加密缓存恢复候选凭证（credential-restored，{} 字节）",
                        cached.len()
                    );
                    log_key_credentials(&cached);
                    if has_real_credential(&cached) {
                        let probe = SessionProbe { header: cached, source: SessionSource::Cache };
                        log_probe_source(&probe);
                        return Ok(probe);
                    }
                    log::info!(
                        target: "session-cache",
                        "加密缓存里也没有真凭证（多为旧版本写入的游客 Cookie），不当作已登录"
                    );
                }
            }
        }
    } else {
        log::info!(
            target: "account",
            "manual login：WebView 暂无新认证候选；已抑制 DPAPI 旧缓存回退，继续等待 SSO 落地"
        );
    }

    log::info!(
        target: "account",
        "未探测到可用凭证：WebView2 无有效 Cookie、加密缓存也无真凭证；此结论只代表 cookie-present 缺失，不代表服务端会话状态，最终以 API 探针为准"
    );
    Err(user_err("account.notLoggedIn", json!({})))
}

/// 是否已具备可用会话（Cookie 头非空）
pub fn current_cookie_header(app: &AppHandle) -> Result<String, String> {
    probe_session(app, true).map(|probe| probe.header)
}

/// 退出登录 / 主动重新登录前的清理：**阻断窗口重载 → 清 AoE Cookie → 销毁窗口**。
/// 失败一律返回 Err（调用方必须如实告诉用户），绝不静默吞掉。
pub fn invalidate_cached_session(app: &AppHandle) -> Result<(), String> {
    // 诊断开关重置：下次登录成功后还能再打一次 Cookie 快照
    ALL_COOKIES_LOGGED.store(false, Ordering::Relaxed);
    // cookie 即将被清空，立刻失效内存缓存，避免后续轮询拿到旧 header
    invalidate_cookie_header_cache();
    // ① 立刻中止索引同步：退出登录后不该再有任何在线请求
    cancel_sync(app);
    // ①-bis 真正的会话失效：单独事件，前端据此把身份态归零
    broadcast_session_invalidated(app);

    let mut failures: Vec<String> = Vec::new();
    match app.get_webview_window(ACCOUNT_WINDOW) {
        Some(window) => {
            // ② 阻断重新导航：页面立刻换成 about:blank，
            //    官方页面来不及再下发 PHPSESSID / AgeAuthSession
            note_programmatic_hide("用户退出登录：阻断账号窗口重载");
            match Url::parse("about:blank") {
                Ok(blank) => {
                    if let Err(e) = window.navigate(blank) {
                        log::error!(target: "session-cookie", "阻断账号窗口重载失败：{e}");
                        failures.push(user_err(
                            "session.reloadBlockFailed",
                            json!({ "error": e.to_string() }),
                        ));
                    }
                }
                Err(e) => failures.push(user_err(
                    "session.blankUrlInvalid",
                    json!({ "error": e.to_string() }),
                )),
            }

            // ③ 清 AoE Cookie（需要活窗口才拿得到 CookieManager），失败必须冒泡
            match purge_webview_cookies(app) {
                Ok(n) => log::info!(target: "session-cookie", "已清空 AoE Cookie {n} 条"),
                Err(e) => failures.push(e),
            }

            // ④ 销毁窗口且不重建：销毁后网页不可能再回来下发凭证
            if let Err(e) = window.destroy() {
                log::error!(target: "account-window", "销毁账号窗口失败：{e}");
                failures.push(user_err(
                    "session.windowDestroyFailed",
                    json!({ "error": e.to_string() }),
                ));
            }
        }
        None => log::info!(target: "session-cookie", "没有账号窗口，跳过 Cookie 清理"),
    }

    // ⑤ DPAPI 加密缓存：存在才删，删不掉也算失败
    if let Ok(path) = settings::session_cache_for(app) {
        if path.exists() {
            if let Err(e) = secure::clear(&path) {
                log::error!(target: "session-cache", "删除加密会话缓存失败：{e}");
                failures.push(user_err(
                    "session.cacheClearFailed",
                    json!({ "error": e.to_string() }),
                ));
            }
        }
    }

    if failures.is_empty() {
        log::info!(target: "session-cookie", "退出登录清理完成：AoE Cookie 与加密缓存均已清空");
        Ok(())
    } else {
        Err(failures.join("；"))
    }
}

// ---------------- 会话 Cookie 强行续命（session → 持久化） ----------------

/// 续命后的本地有效期（天）。
/// 这只决定 Chromium 把 Cookie 落盘时的到期时间；服务端若自行判票据失效仍会 401，
/// 那种情况由 [`ensure_session`] 静默重登兜底。
const PERSIST_DAYS: f64 = 7.0;
/// 两次续命的最小间隔：避免每次会话探测都碰一遍 COM + 磁盘
const PERSIST_THROTTLE_MS: u64 = 10 * 60 * 1000;
/// 等待 WebView2 回调的上限（本进程内查询，正常只要几毫秒）
const PERSIST_TIMEOUT: Duration = Duration::from_secs(5);
/// 自动重登的总等待上限（含微软 SSO 整条跳转链）
const SILENT_LOGIN_TIMEOUT: Duration = Duration::from_secs(25);
/// 自动重登的轮询间隔
const SILENT_LOGIN_POLL: Duration = Duration::from_millis(500);
/// 轮询期间的日志降噪间隔：SSO 跳转中 / 集合变了但无凭证，这两类日志每 5 秒最多一条
const SSO_LOG_SECS: u64 = 5;

/// 最近一次成功续命的时间戳（毫秒），0 = 从未续命
static LAST_PERSIST_MS: Mutex<u64> = Mutex::new(0);

/// Cookie 头里的 name 列表（不包含值）
fn header_names(header: &str) -> Vec<String> {
    header
        .split(';')
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .map(|p| p.split('=').next().unwrap_or("").to_string())
        .collect()
}

/// 诊断：Cookie 头里是否包含关键凭证（只打 bool，不打印任何值）
fn log_key_credentials(header: &str) {
    let names = header_names(header);
    let has = |key: &str| names.iter().any(|n| n.contains(key));
    log::info!(
        target: "account",
        "关键凭证存在性：AgeAuthSession={} wordpress_logged_in={} PHPSESSID={}",
        has("AgeAuthSession"),
        has("wordpress_logged_in"),
        has("PHPSESSID")
    );
}

/// 诊断（v3.2）：把 Cookie 名字清单完整打一次，并列出三个关键键的命中情况。
/// **只记录，不参与任何判定**：[`has_real_credential`] 的逻辑一个字都没动。
fn log_cookie_names_diagnostic(header: &str) {
    let names = header_names(header);
    let has = |key: &str| names.iter().any(|n| n.contains(key));
    log::info!(
        target: "account",
        "Cookie 名字清单（有 Cookie 但未被认作登录凭证）：共 {} 条 → {}",
        names.len(),
        if names.is_empty() {
            "(空)".to_string()
        } else {
            names.join(", ")
        }
    );
    log::info!(
        target: "account",
        "凭证判定明细：wordpress_logged_in={} AgeOfEmpiresServices={} AgeAuthSession={} PHPSESSID={}",
        has(WP_LOGIN_KEY),
        has(AGE_SERVICES_KEY),
        has(AGE_AUTH_KEY),
        has(PHP_SESSID_KEY)
    );
}

/// 诊断：从 header 名字清单提取 Services / WP / wpSec 存在性布尔（只判 name，不读值）。
fn credential_presence(header: &str) -> (bool, bool, bool) {
    let names = header_names(header);
    let has = |key: &str| names.iter().any(|n| n.contains(key));
    (
        has(AGE_SERVICES_KEY),
        has(WP_LOGIN_KEY),
        has("wordpress_sec"),
    )
}

/// 诊断：把本次 probe 的来源与关键 Cookie 存在性打成单行结构化标记。
/// 只记 source / 布尔 / 条数；不记 Cookie 值、token、Authorization 或完整头。
/// source 取值：`webview`（实时 Cookie，即 live-cookie）/ `cache`（DPAPI 缓存，即 dpapi-cache）。
fn log_probe_source(probe: &SessionProbe) {
    let (services, wp, wp_sec) = credential_presence(&probe.header);
    let count = probe
        .header
        .split(';')
        .filter(|p| !p.trim().is_empty())
        .count();
    log::info!(
        target: "account",
        "[SessionProbe] source={} services={} wp={} wpSec={} cookie_count={}",
        probe.source.as_str(),
        services,
        wp,
        wp_sec,
        count
    );
}

/// 一等凭证：WordPress 登录 Cookie（真实名字带 hash 后缀，用子串匹配）
const WP_LOGIN_KEY: &str = "wordpress_logged_in";
/// API 域上的官方认证票据（ASP.NET Cookie，名字本身以点开头）。
/// 这是浏览器访问 `api.ageofempires.com` 时**真正会带上的**凭证；
/// `AgeAuthSession` 作用域是 `.auth.ageofempires.com`，浏览器不会把它发给 api。
const AGE_SERVICES_KEY: &str = "AgeOfEmpiresServices";
/// 登录站辅助标记（仅用于诊断 / 登录完成判定，不进入 api Cookie 头）
const AGE_AUTH_KEY: &str = "AgeAuthSession";
const PHP_SESSID_KEY: &str = "PHPSESSID";

/// 这份 Cookie 头里是否含“登录已完成”的候选凭证（只判 name）。
pub fn has_real_credential(header: &str) -> bool {
    let names = header_names(header);
    let has = |key: &str| names.iter().any(|n| n.contains(key));
    has(WP_LOGIN_KEY) && has(AGE_SERVICES_KEY)
}

/// 是否出现了任一登录候选（用于决定“用 WebView 实时 header”还是“回退 DPAPI 缓存”）。
/// 只要实时 header 里有 WordPress 登录态或官方票据，就必须用实时值；绝不能拿旧缓存覆盖新登录。
pub fn has_auth_candidate(header: &str) -> bool {
    let names = header_names(header);
    let has = |key: &str| names.iter().any(|n| n.contains(key));
    has(WP_LOGIN_KEY) || has(AGE_SERVICES_KEY) || has(AGE_AUTH_KEY)
}

/// 实时 header 是否带 API 域票据 `.AgeOfEmpiresServices`。
/// 这是当前 API 认证链中最重要的 WebView 候选；WP 可能稍后才落地，不能以 WP 缺席否决候选。
pub fn has_services_ticket(header: &str) -> bool {
    let names = header_names(header);
    names.iter().any(|n| n.contains(AGE_SERVICES_KEY))
}

/// 把 cookie crate 去掉前导点的 domain 还原成 WebView2 `CreateCookie` 需要的域级形式。
/// 空串原样返回（host-only），已有点的也原样返回。
fn ensure_dot_prefix(d: &str) -> String {
    if d.is_empty() || d.starts_with('.') {
        d.to_string()
    } else {
        format!(".{d}")
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Cookie 头归一成可排序集合：服务端返回顺序不固定，直接比字符串会误判成“已换新”
fn cookie_signature(header: &str) -> Vec<String> {
    let mut parts: Vec<String> = header
        .split(';')
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    parts.sort();
    parts
}

/// 把内存里的**会话**鉴权 Cookie 强行改成持久 Cookie（Expires = 现在 + 7 天）。
///
/// 为什么必须这么做：实测 `.AgeOfEmpiresServices` / `wordpress_logged_in_*` 都是
/// `Expires=0` 的会话 Cookie，Chromium 从不写盘（落盘的只有
/// `_clck / _clsk / _ga / age_login_expire / MSCC` 这几条），进程一退出登录态就没了。
/// 改写后 WebView2 会把它写进 `Network\Cookies`，下次启动直接可用，不必再跑 SSO。
///
/// **必须在非主线程调用**：`with_webview` 会阻塞到主线程把闭包跑完；
/// 若从主线程调用，WebView2 的回调永远排不上队（自锁）。
pub fn persist_auth_cookies(window: &WebviewWindow) -> Result<usize, String> {
    let last = LAST_PERSIST_MS.lock().map(|v| *v).unwrap_or(0);
    if now_ms().saturating_sub(last) < PERSIST_THROTTLE_MS {
        return Ok(0);
    }

    // 在调用线程读全量 Cookie（cookies() 只能在非主线程调用，见会话探测处的说明），
    // 再把目标列表搬进 WebView2 线程写回；WebView2 线程上只做同步 COM 调用，绝不等异步回调。
    let all = window
        .cookies()
        .map_err(|e| format!("读取 WebView2 Cookie 失败：{e}"))?;
    let targets: Vec<cookie::Cookie<'static>> =
        all.into_iter().filter(is_persist_target).collect();
    if targets.is_empty() {
        log::info!(target: "session-cookie", "没有需要续命的会话 Cookie（未登录或已持久化）");
        return Ok(0);
    }
    log::info!(target: "session-cookie", "准备续命：{} 条会话 Cookie", targets.len());

    let (tx, rx) = std::sync::mpsc::channel::<Result<usize, String>>();
    window
        .with_webview(move |webview| {
            let _ = tx.send(persist_in_window(webview, targets));
        })
        .map_err(|e| format!("无法访问 WebView2：{e}"))?;

    let outcome = rx
        .recv_timeout(PERSIST_TIMEOUT)
        .map_err(|_| user_err("session.persistTimeout", json!({})))?;

    if let Ok(count) = &outcome {
        if *count > 0 {
            if let Ok(mut slot) = LAST_PERSIST_MS.lock() {
                *slot = now_ms();
            }
        }
    }
    outcome
}

/// 是否会话 Cookie（Expires 缺失，或显式标记为 Session）
fn is_session_cookie(c: &cookie::Cookie<'static>) -> bool {
    match c.expires() {
        None => true,
        // wry 把服务端的 Expires=0 / IsSession 映射成 Expiration::Session
        Some(exp) => matches!(exp, cookie::Expiration::Session),
    }
}

/// 续命目标：ageofempires 域的**会话** Cookie。
/// 已经是持久 Cookie 的不碰（不做无谓写盘），微软 SSO / 分析统计等其它域也不碰。
fn is_persist_target(c: &cookie::Cookie<'static>) -> bool {
    let domain = match c.domain() {
        Some(d) => d.trim_start_matches('.').to_lowercase(),
        None => return false,
    };
    domain.ends_with("ageofempires.com") && is_session_cookie(c)
}

/// 在 WebView2 线程上把会话 Cookie 重建为持久 Cookie（Expires = 现在 + 7 天）。
/// 全部是同步 COM 调用（CreateCookie / AddOrUpdateCookie），不需要消息泵，
/// 所以既不会卡住主线程，也不存在“等回调等不到”的死锁。
#[cfg(windows)]
fn persist_in_window(
    webview: tauri::webview::PlatformWebview,
    targets: Vec<cookie::Cookie<'static>>,
) -> Result<usize, String> {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_2, COREWEBVIEW2_COOKIE_SAME_SITE_KIND_LAX,
        COREWEBVIEW2_COOKIE_SAME_SITE_KIND_NONE, COREWEBVIEW2_COOKIE_SAME_SITE_KIND_STRICT,
    };
    use windows_core::{Interface, HSTRING};

    let controller = webview.controller();
    let core = unsafe { controller.CoreWebView2() }
        .map_err(|e| user_err("session.coreFailed", json!({ "error": e.to_string() })))?;
    // CookieManager 在 ICoreWebView2_2 上（与 wry 内部做法一致，ICoreWebView2 本身没有）
    let core = core.cast::<ICoreWebView2_2>().map_err(|e| {
        user_err(
            "session.interfaceUpgradeFailed",
            json!({ "error": e.to_string() }),
        )
    })?;
    let manager = unsafe { core.CookieManager() }
        .map_err(|e| user_err("session.cookieManagerFailed", json!({ "error": e.to_string() })))?;

    let deadline = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
        + PERSIST_DAYS * 86_400.0;

    let mut persisted = 0usize;
    for cookie in targets {
        let name = cookie.name().to_string();
        // domain 必须带前导点，否则重建出来是 host-only，api 子域收不到
        let raw_domain = cookie.domain().unwrap_or_default().to_string();
        let h_domain_str = ensure_dot_prefix(&raw_domain);
        let h_name = HSTRING::from(cookie.name());
        let h_value = HSTRING::from(cookie.value());
        let h_domain = HSTRING::from(h_domain_str.as_str());
        let h_path = HSTRING::from(cookie.path().unwrap_or("/"));

        let created = match unsafe { manager.CreateCookie(&h_name, &h_value, &h_domain, &h_path) } {
            Ok(created) => created,
            Err(e) => {
                log::warn!(target: "session-cookie", "重建 Cookie {name} 失败：{e}");
                continue;
            }
        };

        // 属性逐项照抄原 Cookie，别把 HttpOnly / Secure / SameSite 丢掉
        let _ = unsafe { created.SetIsHttpOnly(cookie.http_only().unwrap_or(false)) };
        let _ = unsafe { created.SetIsSecure(cookie.secure().unwrap_or(false)) };
        let same_site = match cookie.same_site() {
            Some(cookie::SameSite::Strict) => COREWEBVIEW2_COOKIE_SAME_SITE_KIND_STRICT,
            Some(cookie::SameSite::None) => COREWEBVIEW2_COOKIE_SAME_SITE_KIND_NONE,
            _ => COREWEBVIEW2_COOKIE_SAME_SITE_KIND_LAX,
        };
        let _ = unsafe { created.SetSameSite(same_site) };
        if let Err(e) = unsafe { created.SetExpires(deadline) } {
            log::warn!(target: "session-cookie", "设置 {name} 过期时间失败：{e}");
            continue;
        }
        match unsafe { manager.AddOrUpdateCookie(&created) } {
            Ok(()) => {
                persisted += 1;
                log::info!(
                    target: "session-cookie",
                    "会话 Cookie 已改为持久：{name}（domain={raw_domain}，{PERSIST_DAYS} 天）"
                );
                log::info!(
                    target: "session-cookie",
                    "写回 {name} domain={h_domain_str} (原始={raw_domain} 前导点={})",
                    h_domain_str.starts_with('.')
                );
            }
            Err(e) => log::warn!(target: "session-cookie", "写回 {name} 失败：{e}"),
        }
    }
    Ok(persisted)
}

#[cfg(not(windows))]
fn persist_in_window(
    _webview: tauri::webview::PlatformWebview,
    _targets: Vec<cookie::Cookie<'static>>,
) -> Result<usize, String> {
    Ok(0)
}

/// 只清 AoE 自己的 Cookie，绝不动微软 SSO 的（MSPAuth / MSPProf / __Host-MSAAUTHP）。
///
/// 为什么要显式删：WebView2 会把持久 Cookie 同步写进数据目录的 `Network\Cookies`，
/// 只删 DPAPI 缓存或只销毁窗口都留不下“已退出”的事实。窗口不存在时直接跳过
/// （那种情况由 `clear_login_cache` 把整个数据目录删掉）。
///
/// GetCookies 是**异步回调**：闭包里只负责注册、立刻返回；等结果放在非主线程上
/// 用 recv_timeout，主线程照常跑消息循环，所以既不卡 UI 也不会自锁。超时/失败只 warn。
fn purge_webview_cookies(app: &AppHandle) -> Result<usize, String> {
    let Some(window) = app.get_webview_window(ACCOUNT_WINDOW) else {
        let msg = user_err("session.windowNotExist", json!({}));
        log::error!(target: "session-cookie", "{msg}");
        return Err(msg);
    };
    let (tx, rx) = std::sync::mpsc::channel::<Result<usize, String>>();
    if let Err(e) = window.with_webview(move |webview| {
        delete_aoe_cookies_in_window(webview, tx);
    }) {
        let msg = user_err(
            "session.cookiesClearFailed",
            json!({ "error": e.to_string() }),
        );
        log::error!(target: "session-cookie", "{msg}");
        return Err(msg);
    }

    // 每个查询 URL 回一条结果，整体共用 PERSIST_TIMEOUT（5s）上限
    let deadline = Instant::now() + PERSIST_TIMEOUT;
    let mut replies = 0usize;
    let mut deleted = 0usize;
    let mut last_err: Option<String> = None;
    while replies < AOE_COOKIE_URLS.len() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match rx.recv_timeout(left) {
            Ok(Ok(n)) => {
                deleted += n;
                replies += 1;
            }
            Ok(Err(e)) => {
                last_err = Some(e);
                replies += 1;
            }
            Err(_) => break,
        }
    }

    if replies < AOE_COOKIE_URLS.len() {
        let msg = user_err(
            "session.cookieClearTimeout",
            json!({
                "replies": replies,
                "total": AOE_COOKIE_URLS.len(),
                "deleted": deleted,
            }),
        );
        log::error!(target: "session-cookie", "{msg}");
        return Err(msg);
    }
    if let Some(e) = last_err {
        let msg = user_err(
            "session.cookieClearFailed",
            json!({ "error": e, "deleted": deleted }),
        );
        log::error!(target: "session-cookie", "{msg}");
        return Err(msg);
    }
    // purge 已删除 WebView2 内的 AoE Cookie：5 秒 TTL 的内存头缓存必须立刻失效，
    // 否则紧接着的首次重探会复用旧 header，把旧会话误判成仍有凭证。
    invalidate_cookie_header_cache();
    log::info!(
        target: "session-cookie",
        "已按域清理 AoE Cookie {deleted} 条（微软 SSO Cookie 未触碰），Cookie 头缓存已失效"
    );
    Ok(deleted)
}

/// 主动登录前的清理（v3.2 新增，替代 `online_open_login` 里的整段 `invalidate_cached_session`）。
///
/// 为什么要单独一个入口：`invalidate_cached_session` 会 `window.destroy()`，而 Tauri 的
/// destroy 只是把消息派发给主线程，函数返回时窗口仍挂在窗口表里。紧接着
/// `ensure_account_window` 的 `get_webview_window` 会命中这个“正在销毁”的窗口，
/// 走复用分支后 `show()` / `navigate()` 全部失败（错误被吞掉，函数仍返回 Ok），
/// 前端就一直停在「等待登录」——这就是 v0.4.0 之后「点登录没反应」的根因。
///
/// 这里只清 Cookie、**保留窗口**：用户重新登录后新 Cookie 会覆盖旧的，不需要销毁重建。
/// 真正需要销毁的场景是**退出登录**，仍走 `clear_login_cache`。
pub fn purge_aoe_cookies_for_relogin(app: &AppHandle) -> Result<usize, String> {
    // 即将换掉登录态：先把可能还在跑的索引同步停掉，旧会话的请求没有意义
    cancel_sync(app);
    if app.get_webview_window(ACCOUNT_WINDOW).is_none() {
        // 没有活窗口就没有“活 Cookie”可清（持久 Cookie 会被新登录覆盖），
        // 这不是错误——首次登录就是这个状态。
        log::info!(
            target: "session-cookie",
            "登录前清理：账号窗口尚未创建，跳过 Cookie 清理"
        );
        // 无活窗口时旧内存头同样可能是上一轮残留，一并清掉。
        invalidate_cookie_header_cache();
        return Ok(0);
    }
    purge_webview_cookies(app)
}

/// 需要逐域查询的三个 AoE 入口。
/// GetCookies 按 URI 返回“会发给该地址的 Cookie”，所以天然拿不到 login.live.com
/// 或 login.microsoftonline.com 下的任何内容。
const AOE_COOKIE_URLS: [&str; 3] = [HOME_URL, LOGIN_URL, API_COOKIE_URL];

/// 是否 AoE 域：去掉前导点、转小写后必须以 ageofempires.com 结尾
/// （带标签边界判断，避免 `notageofempires.com` 这种后缀巧合被误删）。
#[cfg(windows)]
fn is_aoe_cookie_domain(domain: &str) -> bool {
    let host = domain.trim_start_matches('.').to_ascii_lowercase();
    host == "ageofempires.com" || host.ends_with(".ageofempires.com")
}

/// 在 WebView2 线程上注册 GetCookies（每个 AoE URL 一次），命中 AoE 域的逐条 DeleteCookie。
/// 回调由 WebView2 派发在 UI 线程上，删除动作（DeleteCookie）是同步 COM，安全。
#[cfg(windows)]
fn delete_aoe_cookies_in_window(
    webview: tauri::webview::PlatformWebview,
    tx: std::sync::mpsc::Sender<Result<usize, String>>,
) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_2;
    use webview2_com::GetCookiesCompletedHandler;
    use windows_core::{Interface, HSTRING};

    let controller = webview.controller();
    let core = match unsafe { controller.CoreWebView2() } {
        Ok(core) => core,
        Err(e) => {
            let _ = tx.send(Err(user_err("session.coreFailed", json!({ "error": e.to_string() }))));
            return;
        }
    };
    let core = match core.cast::<ICoreWebView2_2>() {
        Ok(core) => core,
        Err(e) => {
            let _ = tx.send(Err(user_err("session.interfaceUpgradeFailed", json!({ "error": e.to_string() }))));
            return;
        }
    };
    let manager = match unsafe { core.CookieManager() } {
        Ok(manager) => manager,
        Err(e) => {
            let _ = tx.send(Err(user_err("session.cookieManagerFailed", json!({ "error": e.to_string() }))));
            return;
        }
    };

    for url in AOE_COOKIE_URLS {
        let manager_in_handler = manager.clone();
        let tx_reply = tx.clone();
        // 只注册，立刻返回；结果由外层线程 recv_timeout 收
        let handler = GetCookiesCompletedHandler::create(Box::new(move |hr, list| {
            // 第一个参数已被 webview2-com 包装成 Result：Err 表示这次查询失败
            let outcome = match hr {
                Err(e) => Err(user_err("session.getCookiesFailed", json!({ "url": url, "error": e.to_string() }))),
                Ok(()) => delete_aoe_cookies_from_list(&manager_in_handler, list, url),
            };
            let _ = tx_reply.send(outcome);
            Ok(())
        }));
        let uri = HSTRING::from(url);
        if let Err(e) = unsafe { manager.GetCookies(&uri, &handler) } {
            let _ = tx.send(Err(user_err("session.getCookiesCallFailed", json!({ "url": url, "error": e.to_string() }))));
        }
    }
}

/// 遍历一次 GetCookies 的结果，只删 AoE 域，返回删除条数
#[cfg(windows)]
fn delete_aoe_cookies_from_list(
    manager: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2CookieManager,
    list: Option<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2CookieList>,
    url: &str,
) -> Result<usize, String> {
    let Some(list) = list else {
        return Ok(0);
    };
    let mut total = 0u32;
    unsafe { list.Count(&mut total) }
        .map_err(|e| user_err("session.cookieCountFailed", json!({ "error": e.to_string() })))?;

    let mut deleted = 0usize;
    let mut failed = 0usize;
    for index in 0..total {
        let cookie = match unsafe { list.GetValueAtIndex(index) } {
            Ok(cookie) => cookie,
            Err(e) => {
                log::warn!(target: "session-cookie", "读取第 {index} 条 Cookie 失败：{e}");
                continue;
            }
        };
        let mut raw_domain = windows_core::PWSTR::null();
        if unsafe { cookie.Domain(&mut raw_domain) }.is_err() {
            continue;
        }
        // CoTaskMemPWSTR 会在 Drop 时 CoTaskMemFree，避免每次查询都漏一块 CoTaskMem
        let domain = webview2_com::CoTaskMemPWSTR::from(raw_domain).to_string();
        if !is_aoe_cookie_domain(&domain) {
            continue;
        }
        match unsafe { manager.DeleteCookie(&cookie) } {
            Ok(()) => deleted += 1,
            Err(e) => {
                failed += 1;
                log::error!(
                    target: "session-cookie",
                    "删除 Cookie 失败（domain={domain}）：{e}"
                );
            }
        }
    }
    log::info!(
        target: "session-cookie",
        "GetCookies({url}) 命中 {total} 条，其中 AoE 域已删 {deleted} 条"
    );
    if failed > 0 {
        return Err(format!(
            "GetCookies({url}) 有 {failed} 条 AoE Cookie 删除失败（已删 {deleted} 条）"
        ));
    }
    Ok(deleted)
}

#[cfg(not(windows))]
fn delete_aoe_cookies_in_window(
    _webview: tauri::webview::PlatformWebview,
    tx: std::sync::mpsc::Sender<Result<usize, String>>,
) {
    // 非 Windows 平台没有 WebView2：立刻回 0，避免外层白等 5s
    for _ in AOE_COOKIE_URLS {
        let _ = tx.send(Ok(0));
    }
}


/// 当前 WebView 停在哪一步（只取主机名，小写）。
/// 读不到就返回空串：读失败**不**当作 SSO，继续按 Cookie 判定（不改变原有行为）。
fn current_host(window: &WebviewWindow) -> String {
    match window.url() {
        Ok(url) => url.host_str().unwrap_or("").to_ascii_lowercase(),
        Err(_) => String::new(),
    }
}

/// 是否正处在微软 SSO 跳转域名下。
/// 这些域名里 Cookie 还没落地（PHPSESSID / wordpress_logged_in 都拿不到），
/// 所以此时无论 Cookie 长什么样都**不能**判定失败，只能继续等。
fn is_sso_host(host: &str) -> bool {
    if host.is_empty() {
        return false;
    }
    host == "login.microsoftonline.com"
        || host.ends_with(".microsoftonline.com")
        || host == "login.live.com"
        || host.ends_with(".live.com")
        || host == "account.live.com"
}

/// 是否已经跳回 AoE 站点（auth.ageofempires.com / www.ageofempires.com …）
fn is_aoe_host(host: &str) -> bool {
    host == "ageofempires.com" || host.ends_with(".ageofempires.com")
}

/// 401 之后的自动兜底：隐藏窗口跑一遍微软 / Steam SSO，等 Cookie **真的换新**才返回。
///
/// 与 [`current_cookie_header`] 的区别：那个只看“有没有”，这里看“有没有变”，
/// 否则拿着刚被 401 的旧 Cookie 直接返回，重试必然再 401。
/// **必须在非主线程调用**（内部会创建/复用 WebView2 窗口）。
pub fn ensure_session(app: &AppHandle) -> Result<String, String> {
    let before = match ensure_account_window(app, HOME_URL, false, None, "startup-session") {
        Ok(win) => collect_cookie_header_fresh(&win).unwrap_or_default(),
        Err(e) => {
            log::warn!(target: "account", "自动重登前读取旧 Cookie 失败：{e}");
            String::new()
        }
    };
    let before_sig = cookie_signature(&before);

    log::info!(
        target: "account",
        "自动重登：旧 Cookie 共 {} 条，开始隐藏窗口跑 SSO",
        before_sig.len()
    );
    let window = ensure_account_window(app, LOGIN_URL, false, None, "startup-session")?;
    if let Ok(parsed) = Url::parse(LOGIN_URL) {
        window
            .navigate(parsed)
            .map_err(|e| {
                user_err(
                    "session.reloginNavigateFailed",
                    json!({ "error": e.to_string() }),
                )
            })?;
    }

    let started = Instant::now();
    let mut last_count = before_sig.len();
    // 降噪用的时间戳：SSO 跳转提示 / “集合变了但无凭证”提示，各自每 5 秒最多一条
    let mut last_sso_log: Option<Instant> = None;
    let mut last_wait_log: Option<Instant> = None;
    // 本轮是否真的进过微软 SSO（进过才允许“签名没变也算成功”，见 ④）
    let mut sso_seen = false;

    while started.elapsed() < SILENT_LOGIN_TIMEOUT {
        std::thread::sleep(SILENT_LOGIN_POLL);

        // 取消边界：logout / 新一轮登录置位 SYNC_CANCELLED 后，旧流程必须立刻收手，
        // 不能继续跑满超时再把旧 Cookie / 旧结果带回新会话。
        if is_sync_cancelled() {
            log::warn!(
                target: "account",
                "自动重登被取消（会话已结束），停止等待，不再回写旧凭证"
            );
            return Err(user_err("session.loginCancelled", json!({})));
        }

        // ① 先看窗口停在哪一步：微软 SSO 跳转期间 Cookie 尚未落地，
        //    此时绝不能按“没有真凭证”提前结束（这正是 25s 超时的根因）
        let host = current_host(&window);
        if is_sso_host(&host) {
            sso_seen = true;
            // 这一轮完全不读 Cookie：省掉两次 COM 全量读取，也避免误判
            if last_sso_log.map(|t| t.elapsed().as_secs() >= SSO_LOG_SECS).unwrap_or(true) {
                last_sso_log = Some(Instant::now());
                log::info!(
                    target: "account",
                    "静默重登：微软SSO跳转中...（{host}，已等 {}s）",
                    started.elapsed().as_secs()
                );
            }
            continue;
        }

        // ② 已离开 SSO 域名：按 Cookie 判定
        let header = match collect_cookie_header_fresh(&window) {
            Ok(h) => h,
            Err(_) => continue,
        };
        if header.is_empty() {
            continue;
        }
        let sig = cookie_signature(&header);
        last_count = sig.len();

        // ③ 签名没变 = 还是旧会话（防死锁用）。
        //    例外：真的进过 SSO 且已经跳回 AoE 站点时，不再因签名未变而干等。
        if sig == before_sig && !(sso_seen && is_aoe_host(&host)) {
            continue;
        }

        // ④ 病灶C：集合变了还不够，必须真的出现登录凭证
        // （否则新增一条 .AspNetCore.Correlation.* 临时 Cookie 就会被误判为“重登成功”）
        if !has_real_credential(&header) {
            if last_wait_log.map(|t| t.elapsed().as_secs() >= SSO_LOG_SECS).unwrap_or(true) {
                last_wait_log = Some(Instant::now());
                log::info!(
                    target: "account",
                    "自动重登判定：Cookie集合已变但无真凭证，继续等（host={host}，已等 {}ms）",
                    started.elapsed().as_millis()
                );
            }
            continue;
        }

        // 诊断：这次“判定成功”靠的是哪些 Cookie（新增项），不参与判定
        {
            let added: Vec<String> = sig
                .iter()
                .filter(|pair| !before_sig.contains(*pair))
                .map(|pair| pair.split('=').next().unwrap_or("").to_string())
                .collect();
            log::info!(
                target: "account",
                "自动重登判定：新 Cookie 数量={} 新增了={}",
                sig.len(),
                if added.is_empty() { "(无)".to_string() } else { added.join(", ") }
            );
        }

        // 拿到新会话：开关开启才续命；关闭时只在本次进程内有效
        if remember_login_enabled(app) {
            match persist_auth_cookies(&window) {
                Ok(n) if n > 0 => log::info!(
                    target: "session-cookie",
                    "自动重登后已持久化 {n} 条会话 Cookie"
                ),
                Ok(_) => log::info!(target: "session-cookie", "自动重登成功，暂无可续命的会话 Cookie"),
                Err(e) => log::warn!(target: "session-cookie", "自动重登后持久化失败：{e}"),
            }
        } else {
            log_skip_persist_once();
        }
        log::info!(
            target: "account",
            "自动重登成功：Cookie {} 条 → {} 条（host={host}，SSO={}）",
            before_sig.len(),
            sig.len(),
            if sso_seen { "经过" } else { "未经过" }
        );
        clear_sync_cancel();
        log_all_cookies_once(&window);
        return Ok(header);
    }

    let stalled_at = current_host(&window);
    log::warn!(
        target: "account",
        "自动重登超时（{}s）：Cookie 仍为 {last_count} 条，当前页面={}，进过SSO={sso_seen}；隐藏窗口可能停在需要手动操作的页面",
        SILENT_LOGIN_TIMEOUT.as_secs(),
        if stalled_at.is_empty() { "<未知>".to_string() } else { stalled_at }
    );
    Err(user_err("session.autoReloginIncomplete", json!({})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_domain_filter_accepts_api_scope_only() {
        let now = time::OffsetDateTime::now_utc();
        let make = |domain: &str, path: &str, expires: Option<time::OffsetDateTime>| {
            let mut builder = cookie::Cookie::build(("k", "v"))
                .domain(domain.to_string())
                .path(path.to_string())
                .secure(true);
            if let Some(expires) = expires {
                builder = builder.expires(expires);
            }
            builder.build()
        };

        // api.ageofempires.com 会收到父域 .ageofempires.com 的 Cookie
        assert!(cookie_applies_to_target(
            &make(".ageofempires.com", "/", None),
            "https",
            "api.ageofempires.com",
            "/",
            now
        ));
        // 浏览器绝不会把 auth/www 子域 Cookie 发给 api
        assert!(!cookie_applies_to_target(
            &make(".auth.ageofempires.com", "/", None),
            "https",
            "api.ageofempires.com",
            "/",
            now
        ));
        assert!(!cookie_applies_to_target(
            &make(".www.ageofempires.com", "/", None),
            "https",
            "api.ageofempires.com",
            "/",
            now
        ));
        // Path 不匹配 / 已过期也不能带
        assert!(!cookie_applies_to_target(
            &make(".ageofempires.com", "/wp-admin", None),
            "https",
            "api.ageofempires.com",
            "/",
            now
        ));
        assert!(!cookie_applies_to_target(
            &make(".ageofempires.com", "/", Some(now - time::Duration::seconds(1))),
            "https",
            "api.ageofempires.com",
            "/",
            now
        ));
    }

    #[test]
    fn api_credential_requires_wordpress_and_api_domain_ticket() {
        // API 域真实可见的组合：WP + .AgeOfEmpiresServices
        assert!(has_real_credential(
            "wordpress_logged_in_x=1; .AgeOfEmpiresServices=ticket"
        ));
        // 只有跨域 AgeAuthSession 不算 API 凭证
        assert!(!has_real_credential(
            "wordpress_logged_in_x=1; AgeAuthSession=old"
        ));
        assert!(!has_real_credential(".AgeOfEmpiresServices=ticket"));
        assert!(!has_real_credential("PHPSESSID=guest"));
        // 但实时 header 出现 WP 时仍应阻止回退旧缓存
        assert!(has_auth_candidate("wordpress_logged_in_x=1; PHPSESSID=guest"));
    }

    /// 登录入口只剩微软 / Xbox 一条（v3.3 用户指令：移除 Steam 与 PlayStation）。
    /// 改动前请重新实测：该地址实测 302 到 login.microsoftonline.com。
    #[test]
    fn single_login_entry_is_stable() {
        assert_eq!(LOGIN_URL, "https://auth.ageofempires.com/");
        assert_eq!(SessionSource::Cache.as_str(), "cache");
    }

    fn diag_cookie(name: &str, value: &str, domain: Option<&str>, path: &str) -> cookie::Cookie<'static> {
        let mut builder = cookie::Cookie::build((name.to_string(), value.to_string()))
            .path(path.to_string())
            .secure(true);
        if let Some(d) = domain {
            builder = builder.domain(d.to_string());
        }
        builder.build()
    }

    #[test]
    fn snapshot_reason_classifies_callback_hops() {
        assert_eq!(
            snapshot_reason_for_url("https://auth.ageofempires.com/Home/msacomplete?code=abc"),
            Some("msacomplete")
        );
        assert_eq!(
            snapshot_reason_for_url("https://www.ageofempires.com/sign-in/?return=/mods/"),
            Some("sign-in")
        );
        // 其他 SSO 跳转点不触发快照
        assert_eq!(snapshot_reason_for_url("https://auth.ageofempires.com/Home/CompleteLogin"), None);
        assert_eq!(snapshot_reason_for_url("https://auth.ageofempires.com/LoginContinue"), None);
        assert_eq!(snapshot_reason_for_url("https://auth.ageofempires.com/msacontinue"), None);
        // 路径大小写不敏感
        assert_eq!(
            snapshot_reason_for_url("https://www.ageofempires.com/Sign-In/"),
            Some("sign-in")
        );
    }

    #[test]
    fn describe_full_never_emits_cookie_value() {
        let secret = "SECRET_TICKET_xyz987_TOKEN";
        let jar = vec![
            diag_cookie(".AgeOfEmpiresServices", secret, Some("ageofempires.com"), "/"),
            diag_cookie("wordpress_logged_in_x", secret, Some("ageofempires.com"), "/"),
        ];
        let out = describe_full(&jar);
        // 值与 token 片段绝不进入日志
        assert!(!out.contains(secret));
        assert!(!out.contains("TOKEN"));
        // name / domain / path 等元数据可以正常输出
        assert!(out.contains(".AgeOfEmpiresServices"));
        assert!(out.contains("wordpress_logged_in_x"));
        assert!(out.contains("ageofempires.com"));
    }

    #[test]
    fn describe_full_empty_jar_records_marker() {
        assert_eq!(describe_full(&[]), "(无)");
    }

    #[test]
    fn describe_full_preserves_multi_domain_cookies() {
        let jar = vec![
            diag_cookie(".AgeOfEmpiresServices", "v1", Some("ageofempires.com"), "/"),
            diag_cookie("PHPSESSID", "v2", Some("www.ageofempires.com"), "/"),
            diag_cookie("AgeAuthSession", "v3", Some("auth.ageofempires.com"), "/"),
        ];
        let out = describe_full(&jar);
        assert!(out.contains("ageofempires.com"));
        assert!(out.contains("www.ageofempires.com"));
        assert!(out.contains("auth.ageofempires.com"));
        assert!(out.contains("PHPSESSID"));
        assert!(out.contains("AgeAuthSession"));
    }

    #[test]
    fn identity_presence_flags_separate_watched_names() {
        let jar = vec![
            diag_cookie("wordpress_logged_in_1", "v", Some("ageofempires.com"), "/"),
            diag_cookie(".AgeOfEmpiresServices", "v", Some("ageofempires.com"), "/"),
            diag_cookie(".AspNetCore.Correlation.abc", "v", Some("auth.ageofempires.com"), "/"),
        ];
        let flags = identity_presence(&jar);
        assert!(flags.contains("wp=true"));
        assert!(flags.contains("services=true"));
        assert!(flags.contains("correlation=true"));
        assert!(flags.contains("authSession=false"));
        assert!(flags.contains("phpsessid=false"));
        assert!(flags.contains("wpSec=false"));
    }

    #[test]
    fn credential_presence_classifies_services_only_and_full() {
        // Services-only 实时头：services 命中，WP / wpSec 不命中
        assert_eq!(
            credential_presence(".AgeOfEmpiresServices=ticket"),
            (true, false, false)
        );
        // 完整头：三者均命中
        assert_eq!(
            credential_presence(
                "wordpress_logged_in_x=1; .AgeOfEmpiresServices=t; wordpress_sec_x=2"
            ),
            (true, true, true)
        );
        // 空头：全部 false
        assert_eq!(credential_presence(""), (false, false, false));
    }

    #[test]
    fn services_ticket_gates_cache_persistence_without_requiring_wp() {
        // Services-only：带 API 域票据，可作为实时候选并允许写 DPAPI 缓存；
        // 但仍不满足旧的完整凭证口径（WP 缺席）。
        let services_only = ".AgeOfEmpiresServices=ticket";
        assert!(has_services_ticket(services_only));
        assert!(has_auth_candidate(services_only));
        assert!(!has_real_credential(services_only));
        // 纯 WP 候选：无 Services 票据，不允许按 Services 会话写盘
        let wp_only = "wordpress_logged_in_x=1; PHPSESSID=guest";
        assert!(!has_services_ticket(wp_only));
        assert!(has_auth_candidate(wp_only));
        // 辅助票据 AgeAuthSession / PHPSESSID 都不算 Services 票据
        assert!(!has_services_ticket("AgeAuthSession=old; PHPSESSID=guest"));
    }
}
