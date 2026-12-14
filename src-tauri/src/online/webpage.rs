//! 普通官网浏览用的内置 WebView 窗口。
//!
//! 本模块与登录流程（`session.rs`）**刻意保持边界**：
//! - 只负责把官方 Mod 详情页原样渲染在管理器内部窗口里；
//! - **不读取、不抓取、不同步任何登录 Cookie / Session**，不参与“已登录 / 未登录 / 网络异常”判定；
//! - 不向 `SessionController` 广播任何关闭 / 失效事件；
//! - 不复用登录窗口的程序侧隐藏原因、Cookie 快照、SSO 诊断计时等登录专用状态。
//!
//! 底层 WebView 代理参数、导航日志与登录窗口同源复用；按方案 A，官网窗口与登录窗口
//! 共用同一个 `webview2` UserDataFolder（默认 Profile 共享 Cookie / 登录身份），
//! 但窗口 label、页面生命周期相互独立；本模块仍不主动读取、抓取或同步任何登录 Cookie。

use std::path::PathBuf;

use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use tauri::webview::{NewWindowFeatures, NewWindowResponse, PageLoadEvent};

use crate::net;
use crate::settings;
use crate::user_err;
use serde_json::json;

/// 普通官网浏览窗口的 label（与登录窗口 `aoe-account` 严格区分）。
pub const WEBPAGE_WINDOW: &str = "aoe-webpage";

/// 日志 URL 脱敏：剥掉 userinfo / query / fragment，只保留 scheme://host/path。
/// R256：规则集中在 [`crate::log_safe::redact_url`]，与登录窗口共用同一实现。
fn redact_url(raw: &str) -> String {
    crate::log_safe::redact_url(raw)
}

/// 内置查看器允许停留的域名：官网本体 + 官网登录 / 授权跳转链路上的微软 SSO 域。
///
/// 与 `session.rs` 的 SSO 主机判定保持同一口径；除此之外的外部站点一律不在
/// 内置 WebView 内持续导航，转交系统默认浏览器。
fn host_allowed(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty() {
        return false;
    }
    // 官网本体（www / auth / api 等子域）
    if h == "ageofempires.com" || h.ends_with(".ageofempires.com") {
        return true;
    }
    // 微软 / Xbox 账号授权跳转（实测链路：auth.ageofempires.com → login.microsoftonline.com
    // → login.live.com → 回跳 auth.ageofempires.com）
    if h == "login.microsoftonline.com" || h.ends_with(".microsoftonline.com") {
        return true;
    }
    if h == "login.live.com" || h.ends_with(".live.com") || h == "account.live.com" {
        return true;
    }
    false
}

/// 用系统默认浏览器打开一个 https 链接（外部链接兜底出口）。
/// 只强制 https，不做官网域名白名单——内置查看器里点到的无关外链都应交给系统浏览器。
fn open_in_browser(url: &Url) -> Result<(), String> {
    if url.scheme() != "https" {
        return Err(user_err("external.notHttps", json!({ "url": url.as_str() })));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer.exe")
            .raw_arg(url.as_str())
            .spawn()
            .map_err(|e| user_err("webpage.openFailed", json!({ "error": e.to_string() })))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err(user_err("webpage.windowsOnly", json!({ "url": url.as_str() })))
    }
}

/// 公开出口：按字符串 URL 用系统默认浏览器打开（统一打开命令的浏览器分支复用）。
pub fn open_url_in_browser(url: &str) -> Result<(), String> {
    let parsed = Url::parse(url)
        .map_err(|e| user_err("webpage.windowFailed", json!({ "error": e.to_string() })))?;
    open_in_browser(&parsed)
}

/// 官网浏览窗口使用的 WebView2 用户数据目录。
///
/// 按方案 A 与管理器登录窗口共用同一个 `webview2` UDF（默认 Profile 共享 Cookie），
/// 目录构造直接复用 `session::webview_data_dir`，保证两窗解析出的路径完全一致。
/// 两窗仍各自创建独立 Environment，不共享 Environment 实例。
pub fn webpage_data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    crate::online::session::webview_data_dir(app)
}

/// 解析当前网络配置（系统 / 手动 / 环境代理）；失败兜底直连，与登录窗口同一口径。
fn resolve_net(app: &AppHandle) -> net::NetResolution {
    let settings = settings::load_for_app(app);
    match net::resolve(&net::NetConfig::from_settings(&settings)) {
        Ok(resolved) => resolved,
        Err(e) => {
            log::warn!(target: "webpage-window", "网络配置解析失败（{e}），本次按直连处理");
            net::NetResolution::direct(Some(user_err(
                "net.configInvalid",
                json!({ "error": e.to_string() }),
            )))
        }
    }
}

/// 打开（或复用）官网浏览窗口并导航到指定 URL。
///
/// 复用已有窗口时只做 show / unminimize / focus / navigate，不重建、不清空数据目录。
/// 本函数不接触任何登录凭证，也不发出会话相关事件。
pub fn open_webpage(
    app: &AppHandle,
    url: &str,
    title: Option<&str>,
) -> Result<WebviewWindow, String> {
    if let Some(existing) = app.get_webview_window(WEBPAGE_WINDOW) {
        log::info!(
            target: "webpage-window",
            "复用已有官网窗口 label={} 请求地址={}",
            existing.label(),
            redact_url(url)
        );
        let _ = existing.show();
        let _ = existing.unminimize();
        let _ = existing.set_focus();
        if let Ok(parsed) = Url::parse(url) {
            if let Err(e) = existing.navigate(parsed) {
                log::warn!(target: "webpage-window", "官网窗口导航失败：{e}");
            }
        }
        return Ok(existing);
    }

    let parsed = Url::parse(url).map_err(|e| {
        user_err("webpage.windowFailed", json!({ "error": e.to_string() }))
    })?;
    let data_dir = webpage_data_dir(app)?;
    let resolved = resolve_net(app);
    let browser_args = net::webview_args(&resolved);

    // R256：URL 统一脱敏；代理只记 scheme://host:port（userinfo 不落盘）。
    let safe_proxy = match resolved.proxy_url.as_deref() {
        Some(raw) => crate::log_safe::redact_proxy(raw),
        None => "None".to_string(),
    };
    log::info!(
        target: "webpage-window",
        "创建官网窗口 url={} 数据目录={} 代理={}",
        redact_url(url),
        data_dir.display(),
        safe_proxy
    );

    let app_new = app.clone();
    let mut builder = WebviewWindowBuilder::new(app, WEBPAGE_WINDOW, WebviewUrl::External(parsed))
        .title(title.unwrap_or("Age of Empires"))
        .inner_size(960.0, 720.0)
        .min_inner_size(560.0, 420.0)
        // 显式保留原生标题栏 / 关闭按钮 / 可调整尺寸：不使用无边框，也不拦截关闭。
        .decorations(true)
        .closable(true)
        .resizable(true)
        .visible(true)
        // 与登录窗口共用同一个持久 UDF（方案 A）：共享默认 Profile Cookie / 登录身份
        .data_directory(data_dir)
        .on_navigation(move |target| {
            let allowed = target.host_str().map(host_allowed).unwrap_or(false);
            let safe = redact_url(target.as_str());
            if allowed {
                log::info!(target: "webpage-window", "官网页面导航：{safe}");
                return true;
            }
            // 外部站点不在内置查看器内持续导航：拦截本次跳转，转交系统默认浏览器
            log::warn!(target: "webpage-window", "拦截外部站点导航，转交系统浏览器：{safe}");
            let url = target.clone();
            tauri::async_runtime::spawn_blocking(move || {
                if let Err(e) = open_in_browser(&url) {
                    log::warn!(target: "webpage-window", "系统浏览器打开失败：{e}");
                }
            });
            false
        })
        .on_new_window(move |url, _features: NewWindowFeatures| {
            let allowed = host_allowed(url.host_str().unwrap_or(""));
            let safe = redact_url(url.as_str());
            if allowed {
                // 受控复用：官网内部授权 / 跳转不开第二个 WebView 窗口，复用既有查看窗口导航过去
                log::info!(target: "webpage-window", "内部新窗口请求，复用既有官网窗口：{safe}");
                if let Some(win) = app_new.get_webview_window(WEBPAGE_WINDOW) {
                    let _ = win.navigate(url.clone());
                }
            } else {
                // 普通外部网站的弹窗 / target=_blank：转交系统默认浏览器，不在内置查看器内开窗
                log::warn!(target: "webpage-window", "外部新窗口请求，转交系统浏览器：{safe}");
                let target_url = url.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    if let Err(e) = open_in_browser(&target_url) {
                        log::warn!(target: "webpage-window", "系统浏览器打开失败：{e}");
                    }
                });
            }
            NewWindowResponse::Deny
        })
        .on_page_load(|_window, payload| {
            let safe = redact_url(payload.url().as_str());
            match payload.event() {
                PageLoadEvent::Started => {
                    log::info!(target: "webpage-window", "官网页面开始加载：{safe}");
                }
                PageLoadEvent::Finished => {
                    // wry/WebView2 不区分 HTTP 加载失败与正常完成，这里只记录加载完成信号；
                    // 真实导航错误以 on_navigation 拦截与创建/可见性日志为准。
                    log::info!(target: "webpage-window", "官网页面加载完成：{safe}");
                }
            }
        });

    if let Some(args) = browser_args.as_deref() {
        log::info!(
            target: "webpage-window",
            "WebView2 启动参数：{}",
            crate::log_safe::redact_text(args)
        );
        builder = builder.additional_browser_args(args);
    } else {
        log::info!(
            target: "webpage-window",
            "未传 --proxy-server：WebView2 将自行跟随 Windows 系统代理"
        );
    }

    let window = builder.build().map_err(|e| {
        log::error!(
            target: "webpage-window",
            "创建官网窗口失败 label={} url={}：{e}（debug: {}）",
            WEBPAGE_WINDOW,
            redact_url(url),
            crate::log_safe::redact_mixed_text(&format!("{e:?}"))
        );
        user_err("webpage.windowFailed", json!({ "error": e.to_string() }))
    })?;

    attach_webpage_logging(&window);

    // 构建后显式恢复 / 聚焦并复核可见性：避免窗口创建后停留在隐藏或失焦状态。
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
    let visible = window.is_visible().unwrap_or(false);
    log::info!(
        target: "webpage-window",
        "官网窗口创建成功 label={} visible={visible} url={}",
        window.label(),
        redact_url(url)
    );
    Ok(window)
}

/// 给官网窗口挂载生命周期诊断日志：只记录，不阻止关闭、不复制任何会话凭证。
fn attach_webpage_logging(window: &WebviewWindow) {
    let handle = window.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::CloseRequested { .. } => {
            let url = handle
                .url()
                .map(|u| redact_url(u.as_str()))
                .unwrap_or_else(|e| format!("<读取 URL 失败：{e}>"));
            log::warn!(
                target: "webpage-window",
                "官网窗口被请求关闭（CloseRequested）：label={} url={url}",
                handle.label()
            );
        }
        WindowEvent::Destroyed => {
            log::warn!(
                target: "webpage-window",
                "官网窗口已销毁（Destroyed）：label={}",
                handle.label()
            );
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_allowed_covers_official_and_sso_domains() {
        // 官网本体与子域放行
        assert!(host_allowed("www.ageofempires.com"));
        assert!(host_allowed("auth.ageofempires.com"));
        assert!(host_allowed("ageofempires.com"));
        // 微软 / Xbox SSO 授权跳转放行
        assert!(host_allowed("login.microsoftonline.com"));
        assert!(host_allowed("login.live.com"));
        assert!(host_allowed("account.live.com"));
        // 无关外部站点不放行
        assert!(!host_allowed("example.com"));
        assert!(!host_allowed("malicious.net"));
        assert!(!host_allowed(""));
    }

    #[test]
    fn redact_url_strips_query_and_fragment() {
        let out = redact_url("https://www.ageofempires.com/mods/details/790/?foo=bar#frag");
        assert_eq!(out, "https://www.ageofempires.com/mods/details/790/[redacted]");
        assert_eq!(redact_url("not-a-url"), "[redacted-url]");
    }
}
