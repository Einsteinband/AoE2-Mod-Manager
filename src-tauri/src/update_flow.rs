//! 应用内更新核心链路（R190）：检查 → 下载 → 验签 → 安装。
//!
//! ## 调用链
//! 前端 `updateCheck()` / `updateInstall()` / `updateCancel()` / `updateState()`
//! → 本模块的 Tauri 命令 → `tauri_plugin_updater`（v2）：
//! `app.updater_builder().build()` → `Updater::check()` → `Update::download(on_chunk, on_finish)`
//! → `Update::verify(&bytes)` → `Update::install(&bytes)`。
//!
//! ## 为什么不在全局状态里保存 `Update`
//! `Update` 不是普通数据：它持有 `reqwest::ClientBuilder` 闭包、`HeaderMap`、代理与超时配置，
//! 是插件为「一次检查-下载-安装」准备的临时对象。把它塞进 Tauri 的全局托管状态意味着
//! 假设它 `Clone`/`Send`/长期有效，而这些都不是插件承诺的语义。因此本模块的做法是：
//! **每条命令内部现取 `Update`，用完即丢**；跨命令只保存阶段、字节数、版本号这类纯数据。
//! 代价是安装前会多查一次清单（一个小 JSON），换来的是没有跨命令生命周期与线程安全的猜谜。
//!
//! ## 取消的诚实边界
//! 插件的 `download` 没有中断钩子（`on_chunk` 返回 `()`，只能观察不能打断），所以：
//! - 传输过程**不可中断**；
//! - `update_cancel` 的效果是「不再进入验签/安装阶段」，即把安装拦下；
//! - 前端不得把取消显示成「已停止下载」，只能显示「已取消安装」。
//!
//! ## 安装参数契约（与 `src-tauri/nsis/installer.nsi` 对齐）
//! 插件在 Windows 上按 `install_mode` 拼参数：默认 `passive` → `/P`，随后追加 `/UPDATE`；
//! 若 `restart_after_install`（默认 true）还会追加 `/R /ARGS <原参数>`。
//! `installer.nsi:537/547/815-825` 正好解析 `/P`、`/UPDATE`、`/R`、`/ARGS`，所以保持默认行为，
//! 不自定义任何安装参数，也不另起一套 NSIS 更新流程。
//! 启动安装器后插件自身会 `std::process::exit(0)`，退出/安装/重启都由插件与安装器负责，
//! 这里不重复实现退出逻辑（也因此 `Completed` 在 Windows 上永远观察不到）。

use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Error as UpdaterError, Updater, UpdaterExt};

use crate::install_kind::{self, InstallKind};
use crate::update_backend::{UpdateSnapshot, UpdateStage, UpdateTaskState};
use crate::user_err;

/// 状态事件名（前端 `src/api.ts#onUpdateState` 监听）
pub const EVENT_UPDATE_STATE: &str = "update:state";
/// 进度事件的节流粒度：每 128 KiB 最多发一次，避免小分块把 IPC 打满
const PROGRESS_EMIT_STEP: u64 = 128 * 1024;

/// 一次「检查是否有可安装的新版本」的结论
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckOutcome {
    /// 是否存在比当前版本新的清单条目
    pub available: bool,
    /// 可安装版本（无更新时为 None）
    pub version: Option<String>,
    /// 当前运行版本（编译期常量）
    pub current_version: String,
    /// 清单里的更新说明（可能就是 Release Notes 原文，前端不强制使用）
    pub notes: Option<String>,
    /// 清单里的发布时间（RFC3339，可能为空）
    pub published_at: Option<String>,
}

/// 安装流程的最终结果。`Installed` 在 Windows 上不可达（插件装完直接退出进程），
/// 保留它是为了类型完整与将来非 Windows 目标。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum UpdateRunOutcome {
    Installed,
    Cancelled,
}

fn kind_label(kind: InstallKind) -> &'static str {
    match kind {
        InstallKind::Installed => "installed",
        InstallKind::Portable => "portable",
        InstallKind::Unknown => "unknown",
    }
}

/// 安装类型闸门：Rust 侧独立再判一次，不信任前端传入或前端按钮状态。
/// 只有确认的 NSIS 安装版才放行；portable / unknown 一律拒绝，
/// 从而保证 Portable ZIP 永远不会被交给 NSIS 安装流程。
pub fn ensure_auto_update_allowed(kind: InstallKind) -> Result<(), String> {
    if kind.supports_auto_update() {
        Ok(())
    } else {
        Err(user_err(
            "update.installKindBlocked",
            json!({ "kind": kind_label(kind) }),
        ))
    }
}

/// 把状态快照推给前端。事件发不出去（窗口已关）只记日志，不影响流程。
fn emit_state(app: &AppHandle) {
    let snapshot = app.state::<UpdateTaskState>().snapshot();
    if let Err(e) = app.emit(EVENT_UPDATE_STATE, snapshot) {
        log::debug!(target: "update", "更新状态事件未能送达前端（窗口可能已关闭）：{e}");
    }
}

/// 标记失败 + 推送状态，返回同一个错误串给调用方
fn fail(app: &AppHandle, code: String) -> String {
    app.state::<UpdateTaskState>().fail(code.clone());
    emit_state(app);
    code
}

/// 构造 updater：复用与 `check_update` 一致的手动代理解析，
/// 未设手动代理时交给插件的 `system-proxy` feature 走系统代理。
fn build_updater(app: &AppHandle) -> Result<Updater, String> {
    let mut builder = app.updater_builder();
    let settings = crate::settings::load_for_app(app);
    match crate::net::resolve(&crate::net::NetConfig::from_settings(&settings)) {
        Ok(resolved) => {
            if let Some(url) = resolved.proxy_url.as_deref() {
                match tauri::Url::parse(url) {
                    Ok(parsed) => builder = builder.proxy(parsed),
                    Err(e) => log::warn!(
                        target: "update",
                        "代理地址无法用于更新请求（{url}），回退系统代理/直连：{e}"
                    ),
                }
            }
        }
        // 代理解析失败不阻断更新：退回插件的默认（系统代理）行为，失败会以网络错误呈现
        Err(e) => log::warn!(target: "update", "代理解析失败，使用系统代理/直连：{e}"),
    }
    builder.build().map_err(|e| map_check_error(&e))
}

/// 检查阶段的错误分类：区分「没有配置清单地址」「清单不存在/不可用」「清单格式不对」
/// 「清单缺当前平台」「签名相关」以及兜底。
pub fn map_check_error(error: &UpdaterError) -> String {
    match error {
        UpdaterError::EmptyEndpoints => user_err("update.endpointsMissing", json!({})),
        // 端点返回非 2xx（例如 GitHub 上 latest.json 尚未发布 → 404）都归到这里
        UpdaterError::ReleaseNotFound => user_err("update.manifestUnavailable", json!({})),
        UpdaterError::Serialization(e) => {
            user_err("update.manifestInvalid", json!({ "error": e.to_string() }))
        }
        UpdaterError::TargetNotFound(target) => {
            user_err("update.manifestTargetMissing", json!({ "target": target }))
        }
        UpdaterError::TargetsNotFound(targets) => user_err(
            "update.manifestTargetMissing",
            json!({ "target": targets.join(", ") }),
        ),
        UpdaterError::Minisign(e) => {
            user_err("update.signatureInvalid", json!({ "error": e.to_string() }))
        }
        UpdaterError::Base64(e) => {
            user_err("update.signatureInvalid", json!({ "error": e.to_string() }))
        }
        UpdaterError::SignatureUtf8(e) => {
            user_err("update.signatureInvalid", json!({ "error": e.to_string() }))
        }
        UpdaterError::UnsupportedOs | UpdaterError::UnsupportedArch => {
            user_err("update.unsupportedPlatform", json!({}))
        }
        other => user_err("update.sourceUnavailable", json!({ "error": other.to_string() })),
    }
}

/// 是否是「验签链」上的错误（minisign 校验失败 / 签名 base64 解码失败 / 签名不是 UTF-8）。
/// 下载与安装两个阶段共用同一判定，避免两端对同一错误给出不同错误码。
pub fn is_signature_error(error: &UpdaterError) -> bool {
    matches!(
        error,
        UpdaterError::Minisign(_) | UpdaterError::Base64(_) | UpdaterError::SignatureUtf8(_)
    )
}

/// 下载阶段的错误分类：验签类错误必须与传输错误分开报，避免用户把「签名不对」
/// 误读成「网络不好」而反复重试。
pub fn map_download_error(error: &UpdaterError) -> String {
    if is_signature_error(error) {
        return user_err("update.signatureInvalid", json!({ "error": error.to_string() }));
    }
    user_err("update.downloadFailed", json!({ "error": error.to_string() }))
}

/// 安装阶段的错误：`install()` 内部会再验一次签，验签类错误同样要单独归类。
pub fn map_install_error(error: &UpdaterError) -> String {
    if is_signature_error(error) {
        return user_err("update.signatureInvalid", json!({ "error": error.to_string() }));
    }
    user_err("update.installFailed", json!({ "error": error.to_string() }))
}

/// 检查是否存在可安装的新版本（只查清单，不下载）。
///
/// 与既有 `check_update`（GitHub Releases API）的分工：
/// - `check_update`：版本与文案的唯一展示来源（右下角通知、更新历史、Release 链接）；
/// - `update_check`：**可安装性探测**，只在安装类型为 installed 时被调用一次，
///   决定「是否显示应用内更新按钮」。两者互不覆盖。
#[tauri::command]
pub async fn update_check(app: AppHandle) -> Result<UpdateCheckOutcome, String> {
    // ① 安装类型闸门（Rust 侧独立判断）
    let kind = install_kind::detect(install_kind::PRODUCT_NAME)?.kind;
    ensure_auto_update_allowed(kind)?;

    // ② 重复操作保护：下载/安装进行中不允许再起一个检查
    {
        let state = app.state::<UpdateTaskState>();
        if !state.begin(UpdateStage::Checking, None) {
            return Err(user_err("update.busy", json!({})));
        }
        state.clear_cancel();
    }
    emit_state(&app);

    // ③ 查清单
    let updater = match build_updater(&app) {
        Ok(updater) => updater,
        Err(code) => return Err(fail(&app, code)),
    };
    match updater.check().await {
        Ok(Some(update)) => {
            let version = update.version.clone();
            let outcome = UpdateCheckOutcome {
                available: true,
                version: Some(version.clone()),
                current_version: update.current_version.clone(),
                notes: update.body.clone(),
                published_at: update.date.map(|d| d.to_string()),
            };
            app.state::<UpdateTaskState>()
                .enter(UpdateStage::Available, Some(version));
            emit_state(&app);
            Ok(outcome)
        }
        Ok(None) => {
            app.state::<UpdateTaskState>().finish(UpdateStage::Idle);
            emit_state(&app);
            Ok(UpdateCheckOutcome {
                available: false,
                version: None,
                current_version: crate::update::current_version(),
                notes: None,
                published_at: None,
            })
        }
        Err(e) => Err(fail(&app, map_check_error(&e))),
    }
}

/// 执行一次完整的应用内更新：检查 → 下载 → 验签 → 安装。
///
/// 返回：
/// - `Ok(Installed)`：仅非 Windows 可达（Windows 上 `install` 会直接退出进程）；
/// - `Ok(Cancelled)`：用户在阶段边界取消了安装；
/// - `Err(code)`：任一阶段失败，错误码同时写进状态快照的 `message`。
#[tauri::command]
pub async fn update_install(app: AppHandle) -> Result<UpdateRunOutcome, String> {
    // ① 安装类型闸门：即使前端按钮被伪造也无法跨越
    let kind = install_kind::detect(install_kind::PRODUCT_NAME)?.kind;
    ensure_auto_update_allowed(kind)?;

    // ② 同一时刻只允许一个更新任务
    {
        let state = app.state::<UpdateTaskState>();
        if !state.begin(UpdateStage::Checking, None) {
            return Err(user_err("update.busy", json!({})));
        }
        state.clear_cancel();
    }
    emit_state(&app);

    // ③ 重新确认清单：不在全局状态里缓存 Update 对象（见模块文档）
    let updater = match build_updater(&app) {
        Ok(updater) => updater,
        Err(code) => return Err(fail(&app, code)),
    };
    let update = match updater.check().await {
        Ok(Some(update)) => update,
        Ok(None) => return Err(fail(&app, user_err("update.notAvailable", json!({})))),
        Err(e) => return Err(fail(&app, map_check_error(&e))),
    };
    let version = update.version.clone();

    // ④ 下载：进度回传 + 节流推送
    app.state::<UpdateTaskState>()
        .enter(UpdateStage::Downloading, Some(version.clone()));
    emit_state(&app);

    let handle = app.clone();
    let mut received: u64 = 0;
    let mut emitted_at: u64 = 0;
    let downloaded = update
        .download(
            move |chunk_len: usize, total: Option<u64>| {
                received += chunk_len as u64;
                let state = handle.state::<UpdateTaskState>();
                // total 为 None（服务端没给 Content-Length）时保留 None，前端据此显示已下载量而不是假百分比
                state.set_progress(received, total);
                if received.saturating_sub(emitted_at) >= PROGRESS_EMIT_STEP {
                    emitted_at = received;
                    emit_state(&handle);
                }
            },
            || {},
        )
        .await;

    let bytes = match downloaded {
        Ok(bytes) => bytes,
        Err(e) => return Err(fail(&app, map_download_error(&e))),
    };
    // 把最终字节数推给前端（最后一段可能不到节流阈值）
    emit_state(&app);

    // ⑤ 取消检查点一：传输无法中断，但安装可以被拦下
    if app.state::<UpdateTaskState>().is_cancel_requested() {
        app.state::<UpdateTaskState>().finish(UpdateStage::Cancelled);
        emit_state(&app);
        return Ok(UpdateRunOutcome::Cancelled);
    }

    // ⑥ 显式验签：`download` 内部已验过一次，这里再验一次，让「验签成功」成为安装的显式前置条件，
    //    同时给 UI 一个真实的 verifying 阶段。失败绝不进入安装。
    app.state::<UpdateTaskState>()
        .enter(UpdateStage::Verifying, Some(version.clone()));
    emit_state(&app);
    if let Err(e) = update.verify(&bytes) {
        return Err(fail(&app, map_download_error(&e)));
    }

    // ⑦ 取消检查点二：验签通过但用户已请求取消
    if app.state::<UpdateTaskState>().is_cancel_requested() {
        app.state::<UpdateTaskState>().finish(UpdateStage::Cancelled);
        emit_state(&app);
        return Ok(UpdateRunOutcome::Cancelled);
    }

    // ⑧ 安装：插件负责启动 NSIS 安装器并在成功后退出进程
    app.state::<UpdateTaskState>()
        .enter(UpdateStage::Installing, Some(version));
    emit_state(&app);
    match update.install(&bytes) {
        Ok(()) => {
            app.state::<UpdateTaskState>().finish(UpdateStage::Completed);
            emit_state(&app);
            Ok(UpdateRunOutcome::Installed)
        }
        Err(e) => Err(fail(&app, map_install_error(&e))),
    }
}

/// 请求取消当前更新任务：只有任务在进行时才生效。
/// 插件的下载无法中断，取消的真实语义是「不再进入安装阶段」。
///
/// 返回 `Result` 而不是裸 bool：非 Result 返回的命令在 `generate_handler!` 展开时会触发
/// `dependency_on_unit_never_type_fallback`（rust_2024_compatibility 默认 deny），
/// 且这类命令没有真正的失败路径，用 `Ok(...)` 表达最直接。
#[tauri::command]
pub fn update_cancel(app: AppHandle) -> Result<bool, String> {
    Ok(app.state::<UpdateTaskState>().request_cancel())
}

/// 读取当前更新状态快照。
/// 窗口重载 / 组件重新挂载后用它对齐状态，避免继续显示上一轮残留的进度。
#[tauri::command]
pub fn update_state(app: AppHandle) -> Result<UpdateSnapshot, String> {
    Ok(app.state::<UpdateTaskState>().snapshot())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code_of(result: Result<(), String>) -> String {
        result.expect_err("应当拒绝")
    }

    #[test]
    fn auto_update_only_for_installed() {
        assert!(ensure_auto_update_allowed(InstallKind::Installed).is_ok());

        let portable = code_of(ensure_auto_update_allowed(InstallKind::Portable));
        assert!(portable.starts_with("aoe2mm:err:update.installKindBlocked"));
        assert!(portable.contains("\"portable\""));

        // unknown 与 portable 同等保守：绝不因为「可能是安装版」放行
        let unknown = code_of(ensure_auto_update_allowed(InstallKind::Unknown));
        assert!(unknown.starts_with("aoe2mm:err:update.installKindBlocked"));
        assert!(unknown.contains("\"unknown\""));
    }

    #[test]
    fn check_errors_are_classified() {
        assert!(map_check_error(&UpdaterError::EmptyEndpoints)
            .starts_with("aoe2mm:err:update.endpointsMissing"));
        assert!(map_check_error(&UpdaterError::ReleaseNotFound)
            .starts_with("aoe2mm:err:update.manifestUnavailable"));
        assert!(map_check_error(&UpdaterError::TargetNotFound("windows-x86_64".into()))
            .starts_with("aoe2mm:err:update.manifestTargetMissing"));
        assert!(map_check_error(&UpdaterError::UnsupportedOs)
            .starts_with("aoe2mm:err:update.unsupportedPlatform"));
        assert!(map_check_error(&UpdaterError::Network("boom".into()))
            .starts_with("aoe2mm:err:update.sourceUnavailable"));
    }

    #[test]
    fn signature_errors_are_never_reported_as_transport_errors() {
        // 验签失败必须与网络失败分开，否则用户会反复重试下载
        let code = map_download_error(&UpdaterError::SignatureUtf8("bad".into()));
        assert!(code.starts_with("aoe2mm:err:update.signatureInvalid"));
        assert!(!code.starts_with("aoe2mm:err:update.downloadFailed"));

        let code = map_install_error(&UpdaterError::SignatureUtf8("bad".into()));
        assert!(code.starts_with("aoe2mm:err:update.signatureInvalid"));
    }

    #[test]
    fn download_and_install_errors_have_distinct_codes() {
        assert!(map_download_error(&UpdaterError::Network("reset".into()))
            .starts_with("aoe2mm:err:update.downloadFailed"));
        assert!(map_install_error(&UpdaterError::PreviousAppNotRestored(
            std::path::PathBuf::from(r"C:\App")
        ))
        .starts_with("aoe2mm:err:update.installFailed"));
    }

    #[test]
    fn kind_labels_match_serialized_contract() {
        // 错误参数里的 kind 与 `InstallKind` 的序列化值必须一致，前端才能复用同一套文案
        for kind in [InstallKind::Installed, InstallKind::Portable, InstallKind::Unknown] {
            let serialized = serde_json::to_value(kind).unwrap();
            assert_eq!(serialized.as_str(), Some(kind_label(kind)));
        }
    }
}
