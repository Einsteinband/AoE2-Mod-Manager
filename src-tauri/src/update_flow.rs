//! 应用内更新核心链路（R190 建链，R220 拆成「下载」与「安装」两条命令）。
//!
//! ## 调用链
//! 前端 `updateCheck()` / `updateInstall()` / `updateInstallPending()` / `updateCancel()` / `updateState()`
//! → 本模块的 Tauri 命令 → `tauri_plugin_updater`（v2）：
//! `app.updater_builder().build()` → `Updater::check()` → `Update::download(on_chunk, on_finish)`
//! → `Update::verify(&bytes)` → （落盘待安装）→ 用户确认后 `Update::install(&bytes)`。
//!
//! ## R220：为什么必须拆成两条命令
//! `Update::install()` 在 Windows 上启动 NSIS 后会 `std::process::exit(0)`。只要下载和安装在同一条
//! 命令里，用户就永远看不到下载过程，也永远没有机会说「先不装」。因此：
//! - `update_download`：检查 → 下载 → 验签 → 落盘 → `readyToInstall`，**绝不调用 install()**；
//! - `update_install_pending`：重新核对「包在盘上 + 大小一致 + 清单同版本 + 签名仍然有效」后才安装；
//! - 安装包与记录写在数据目录 `update_pending/`，重启后 `restore_pending()` 只恢复「可核对」的那份。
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
use crate::update_backend::{PendingUpdate, UpdateSnapshot, UpdateStage, UpdateTaskState};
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
    //
    // R223：检查前先记住「有没有待安装包」。检查只该刷新「清单里有什么」，
    // 不该把「本地已有验签通过的包、等用户点安装」这个事实冲掉——否则一次检查
    // 就会把 stage 从 readyToInstall 改成 available，两个界面随后都不再给安装入口。
    let pending_before = app.state::<UpdateTaskState>().pending();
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
            match pending_before {
                // 有包待装：阶段保持 readyToInstall（版本号用待安装版本），检查结论照常返回
                Some(pending) => app
                    .state::<UpdateTaskState>()
                    .enter(UpdateStage::ReadyToInstall, Some(pending.version)),
                None => app
                    .state::<UpdateTaskState>()
                    .enter(UpdateStage::Available, Some(version)),
            }
            emit_state(&app);
            Ok(outcome)
        }
        Ok(None) => {
            match pending_before {
                // 清单说没有更新，但本地仍有待安装包：同样不能降级成 idle
                Some(pending) => app
                    .state::<UpdateTaskState>()
                    .enter(UpdateStage::ReadyToInstall, Some(pending.version)),
                None => app.state::<UpdateTaskState>().finish(UpdateStage::Idle),
            }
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

// ---------------- 待安装包（R220） ----------------

/// 待安装包目录（相对数据总目录）：用户迁移数据目录后自动跟着走
const PENDING_DIR: &str = "update_pending";
/// 待安装包的记录文件（JSON）
const PENDING_RECORD: &str = "pending.json";
/// 待安装包的固定文件名（版本号写在记录里，不写进文件名，避免非法字符）
const PENDING_PAYLOAD: &str = "pending-setup.exe";
/// 写入过程中使用的临时文件名
const PENDING_TMP: &str = "pending-setup.exe.tmp";

/// 落盘记录：只存文件名不存绝对路径（数据总目录可迁移）
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct PendingRecord {
    /// 结构版本：将来改字段时据此拒绝旧记录，而不是猜着读
    schema: u32,
    version: String,
    file_name: String,
    size_bytes: u64,
    downloaded_at: u64,
}

fn pending_dir(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    Ok(crate::data_dir::data_root(app)?.join(PENDING_DIR))
}

/// 版本号归一化：去掉 v 前缀与空白，仅用于「是否同一版本」比较
fn normalize_version(raw: &str) -> String {
    raw.trim().trim_start_matches(['v', 'V']).trim().to_string()
}

fn same_version(a: &str, b: &str) -> bool {
    let left = normalize_version(a);
    !left.is_empty() && left == normalize_version(b)
}

/// 删除待安装包（记录 + 载荷 + 临时文件），并清空内存状态。
/// 删除失败只记日志：留下孤立文件不影响正确性，启动恢复时会再校验一次。
fn clear_pending(app: &AppHandle) {
    app.state::<UpdateTaskState>().set_pending(None);
    let Ok(dir) = pending_dir(app) else { return };
    for name in [PENDING_RECORD, PENDING_PAYLOAD, PENDING_TMP] {
        if let Err(e) = std::fs::remove_file(dir.join(name)) {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!(target: "update", "清理待安装包失败（{name}）：{e}");
            }
        }
    }
}

/// 把验签通过的字节写进待安装目录，并返回可跨会话恢复的记录。
/// 先写 `.tmp` 再 `rename`：断在半路也不会让半个文件被当成有效安装包。
fn save_pending(app: &AppHandle, bytes: &[u8], version: &str) -> Result<PendingUpdate, String> {
    let dir = pending_dir(app)?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| user_err("update.pendingSaveFailed", json!({ "error": e.to_string() })))?;

    let tmp = dir.join(PENDING_TMP);
    let payload = dir.join(PENDING_PAYLOAD);
    std::fs::write(&tmp, bytes)
        .and_then(|_| std::fs::rename(&tmp, &payload))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            user_err("update.pendingSaveFailed", json!({ "error": e.to_string() }))
        })?;

    let downloaded_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let record = PendingRecord {
        schema: 1,
        version: normalize_version(version),
        file_name: PENDING_PAYLOAD.to_string(),
        size_bytes: bytes.len() as u64,
        downloaded_at,
    };
    let record_json = serde_json::to_string_pretty(&record)
        .map_err(|e| user_err("update.pendingSaveFailed", json!({ "error": e.to_string() })))?;
    let record_tmp = dir.join(format!("{PENDING_RECORD}.tmp"));
    std::fs::write(&record_tmp, record_json)
        .and_then(|_| std::fs::rename(&record_tmp, dir.join(PENDING_RECORD)))
        .map_err(|e| {
            let _ = std::fs::remove_file(&record_tmp);
            user_err("update.pendingSaveFailed", json!({ "error": e.to_string() }))
        })?;

    Ok(PendingUpdate {
        version: record.version,
        file_name: record.file_name,
        size_bytes: record.size_bytes,
        downloaded_at: record.downloaded_at,
    })
}

/// 启动时恢复待安装状态（R220，R223 加版本闸门）。
///
/// 只信任「记录能解析 + 文件存在 + 字节数与记录一致 + 版本高于当前运行版本」的记录；
/// 任何一项不成立就清掉记录与文件 —— 宁可让用户重新下载，也不拿半个包去装。
///
/// **签名验证的范围（不要误读）**：本函数**不做**磁盘字节的重新验签，只做上述结构核对。
/// 记录只会在 `update_download` 里 `update.verify()` 通过之后才写入，所以「记录存在」
/// 代表「下载当时用正式公钥验签通过」；真正的权威复核发生在
/// `update_install_pending`（重新查清单 + 对磁盘字节再次验签）之后，才可能启动安装器。
/// 因此恢复出来的包只用于「提示用户有包待装」，绝不等于「已经在本进程验证过」。
pub fn restore_pending(app: &AppHandle) {
    let Ok(dir) = pending_dir(app) else { return };
    let record_path = dir.join(PENDING_RECORD);
    let Ok(text) = std::fs::read_to_string(&record_path) else { return }; // 没有记录 = 没有待安装包
    let record = match serde_json::from_str::<PendingRecord>(&text) {
        Ok(record) if record.schema == 1 => record,
        _ => {
            log::warn!(target: "update", "待安装包记录无法解析，已清理");
            clear_pending(app);
            return;
        }
    };
    let payload = dir.join(&record.file_name);
    let usable = std::fs::metadata(&payload)
        .map(|m| m.is_file() && m.len() == record.size_bytes)
        .unwrap_or(false);
    if !usable {
        log::warn!(target: "update", "待安装包缺失或大小不一致，已清理");
        clear_pending(app);
        return;
    }
    // 版本闸门（R223）：只有「严格高于当前运行版本」才值得提示安装。
    // 等于 = 这个包已经装上了（陈旧记录）；低于 = 旧包，绝不降级 —— 两种都清掉记录，
    // 让「下载」入口重新可用，而不是把一个不能装的入口摆在那里。
    let current = crate::update::current_version();
    if !crate::update::is_newer(&record.version, &current) {
        log::warn!(
            target: "update",
            "待安装包版本 {} 不高于当前版本 {}，已清理",
            record.version,
            current
        );
        clear_pending(app);
        return;
    }

    let state = app.state::<UpdateTaskState>();
    state.set_pending(Some(PendingUpdate {
        version: record.version.clone(),
        file_name: record.file_name,
        size_bytes: record.size_bytes,
        downloaded_at: record.downloaded_at,
    }));
    // 只把「有包待装」这一事实摆到 stage 上；这一步不启动任何安装程序
    state.enter(UpdateStage::ReadyToInstall, Some(record.version));
    log::info!(
        target: "update",
        "已恢复待安装更新包（{} 字节，仅做结构与版本核对；签名在下载时已验证，安装前会再次验签）",
        record.size_bytes
    );
}

/// 下载阶段的结论：`Downloaded` = 已下载 + 验签通过，停在待安装；`Cancelled` = 用户取消。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum UpdateDownloadOutcome {
    Downloaded,
    Cancelled,
}

/// 下载并验签一次更新包，**不安装**（R220 的阶段拆分）。
///
/// 与原 `update_install` 的区别只有一处，但正是关键：验签通过后写盘、置
/// `readyToInstall`，然后返回。不调用 `Update::install()`，因此不会启动 NSIS、
/// 不会退出进程 —— 安装必须由用户点「立即安装」后走 `update_install_pending`。
#[tauri::command]
pub async fn update_download(app: AppHandle) -> Result<UpdateDownloadOutcome, String> {
    // ① 安装类型闸门：即使前端按钮被伪造也无法跨越
    let kind = install_kind::detect(install_kind::PRODUCT_NAME)?.kind;
    ensure_auto_update_allowed(kind)?;

    // ② 同一时刻只允许一个更新任务
    {
        let state = app.state::<UpdateTaskState>();
        if !state.begin(UpdateStage::Downloading, None) {
            return Err(user_err("update.busy", json!({})));
        }
        state.clear_cancel();
    }
    // 重新下载 = 旧包作废（避免两个版本同时躺在待安装目录里）
    clear_pending(&app);
    emit_state(&app);
    // R221：C 级验收必须能在日志里区分「只下载」与「真安装」
    log::info!(target: "update", "download-only start（不会启动安装程序）");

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

    // ⑤ 取消检查点：传输无法中断，取消后不再进入验签 / 待安装
    if app.state::<UpdateTaskState>().is_cancel_requested() {
        app.state::<UpdateTaskState>().finish(UpdateStage::Cancelled);
        emit_state(&app);
        return Ok(UpdateDownloadOutcome::Cancelled);
    }

    // ⑥ 显式验签：验证的是**实际下载到的字节**，不是清单里的签名文本
    app.state::<UpdateTaskState>()
        .enter(UpdateStage::Verifying, Some(version.clone()));
    emit_state(&app);
    if let Err(e) = update.verify(&bytes) {
        return Err(fail(&app, map_download_error(&e)));
    }

    // ⑦ 验签通过：落盘并停在待安装，等用户确认；这里绝不调用 install()
    let pending = match save_pending(&app, &bytes, &version) {
        Ok(pending) => pending,
        Err(code) => return Err(fail(&app, code)),
    };
    app.state::<UpdateTaskState>().set_pending(Some(pending));
    app.state::<UpdateTaskState>()
        .enter(UpdateStage::ReadyToInstall, Some(version));
    emit_state(&app);
    log::info!(
        target: "update",
        "download-only done: {} bytes, signature ok, waiting for user confirmation",
        bytes.len()
    );
    Ok(UpdateDownloadOutcome::Downloaded)
}

/// 安装已下载并验签通过的更新包（R220：唯一会启动安装器的命令）。
///
/// 前置条件全部重新核对一遍：待安装记录存在、文件存在且大小一致、清单仍给出同一版本、
/// 签名对**磁盘上的字节**仍然成立。任何一项不成立都拒绝安装并清掉不可信的待安装包。
#[tauri::command]
pub async fn update_install_pending(app: AppHandle) -> Result<UpdateRunOutcome, String> {
    // ① 安装类型闸门：即使前端按钮被伪造也无法跨越
    let kind = install_kind::detect(install_kind::PRODUCT_NAME)?.kind;
    ensure_auto_update_allowed(kind)?;

    // ② 必须有待安装包
    let Some(pending) = app.state::<UpdateTaskState>().pending() else {
        return Err(user_err("update.pendingMissing", json!({})));
    };

    // ③ 重复点击 / 其他任务进行中：begin 是唯一闸门
    {
        let state = app.state::<UpdateTaskState>();
        if !state.begin(UpdateStage::Installing, Some(pending.version.clone())) {
            return Err(user_err("update.busy", json!({})));
        }
        state.clear_cancel();
    }
    emit_state(&app);

    // ④ 文件事实：不存在 / 大小不符一律视为不可信
    let dir = match pending_dir(&app) {
        Ok(dir) => dir,
        Err(code) => return Err(fail(&app, code)),
    };
    let bytes = match std::fs::read(dir.join(&pending.file_name)) {
        Ok(bytes) => bytes,
        Err(_) => {
            clear_pending(&app);
            return Err(fail(&app, user_err("update.pendingMissing", json!({}))));
        }
    };
    if bytes.len() as u64 != pending.size_bytes {
        clear_pending(&app);
        return Err(fail(&app, user_err("update.pendingCorrupted", json!({}))));
    }

    // ⑤ 重新确认清单：版本仍是同一个，且签名对磁盘字节成立
    let updater = match build_updater(&app) {
        Ok(updater) => updater,
        Err(code) => return Err(fail(&app, code)),
    };
    let update = match updater.check().await {
        Ok(Some(update)) => update,
        Ok(None) => {
            clear_pending(&app);
            return Err(fail(&app, user_err("update.notAvailable", json!({}))));
        }
        Err(e) => return Err(fail(&app, map_check_error(&e))),
    };
    if !same_version(&update.version, &pending.version) {
        // 清单已经指向另一个版本：待安装包过期，清掉并让用户重新下载
        clear_pending(&app);
        return Err(fail(&app, user_err("update.pendingStale", json!({}))));
    }
    if let Err(e) = update.verify(&bytes) {
        // 文件被替换 / 签名不匹配：绝不放行，也不保留这个包
        clear_pending(&app);
        return Err(fail(&app, map_download_error(&e)));
    }

    // ⑥ 安装：插件负责启动 NSIS 安装器并在成功后退出进程
    app.state::<UpdateTaskState>()
        .enter(UpdateStage::Installing, Some(pending.version.clone()));
    emit_state(&app);
    log::info!(
        target: "update",
        "user confirmed install: launching installer for {}",
        pending.version
    );
    match update.install(&bytes) {
        Ok(()) => {
            app.state::<UpdateTaskState>().finish(UpdateStage::Completed);
            clear_pending(&app);
            emit_state(&app);
            Ok(UpdateRunOutcome::Installed)
        }
        // 安装失败保留待安装包：允许用户重试，不必重新下载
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
    fn pending_version_comparison_ignores_prefix_and_bad_input() {
        // 清单可能写 `v0.6.5`，本地记录统一去前缀后比较；空串一律不相等
        assert!(same_version("0.6.5", "v0.6.5"));
        assert!(same_version(" 0.6.5 ", "V0.6.5"));
        assert!(!same_version("0.6.5", "0.6.4"));
        assert!(!same_version("", ""));
        assert_eq!(normalize_version("v0.6.5"), "0.6.5");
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
