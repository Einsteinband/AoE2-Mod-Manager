//! 应用内更新的后端状态机（R189 建立，R190 扩展）。
//!
//! 职责边界（刻意分开，不混成一个枚举）：
//! - 应用版本信息 → [`crate::update::current_version`]
//! - 安装类型     → [`crate::install_kind`]
//! - 版本检查结果（GitHub Release 文案）→ [`crate::update::UpdateInfo`]
//! - 更新任务阶段 / 进度 → 本模块 [`UpdateStage`] + [`UpdateSnapshot`]
//!
//! 设计要点：
//! 1. **状态位不落盘**：进程退出即丢弃，避免「上次崩溃留下 downloading」被下次启动当真。
//! 2. **同一时刻只有一个任务**：`begin()` 用「是否 busy」做闸门，重复点击直接拒绝，
//!    不存在两个下载并行。
//! 3. **锁只在极短时间内持有**：所有方法都是「进锁-改-出锁」，绝不跨 `await` 持锁，
//!    因此不会出现跨 await 的死锁；`await` 前后各取一次 `State` 引用即可。
//! 4. **Update 对象不进入本模块**：插件返回的 `Update` 只在单条命令的异步函数内部存活，
//!    本模块只保存可跨线程的普通数据（阶段、字节数、版本号字符串）。
//! 5. **取消是协作式的**：插件的 `download` 没有中断钩子（`on_chunk` 返回 `()`），
//!    所以取消只能做到「不再进入安装阶段」，不能假装传输被中断。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// 更新流程阶段。序列化值为稳定契约（camelCase）：
/// `idle` / `checking` / `available` / `downloading` / `verifying` /
/// `readyToInstall` / `installing` / `completed` / `cancelled` / `failed`。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum UpdateStage {
    /// 空闲：没有进行中的更新动作
    #[default]
    Idle,
    /// 正在向更新源查询清单
    Checking,
    /// 已确认有可用版本（未下载）
    Available,
    /// 正在下载安装包
    Downloading,
    /// 正在验签
    Verifying,
    /// 已下载并验签通过，等待用户确认安装
    ///
    /// R190 的实际流程是「验签通过即安装」，不在此处停留；该状态保留给将来需要
    /// 「下载完成后让用户点确认」的形态，避免届时再改序列化契约。
    ReadyToInstall,
    /// 正在交给安装器
    Installing,
    /// 已完成。
    ///
    /// **Windows 上不可达**：插件的 `install` 启动安装器后会直接 `std::process::exit(0)`，
    /// 进程内的「完成」永远观察不到；保留该值只为契约完整与将来的非 Windows 目标。
    Completed,
    /// 用户取消（安装被拦下）
    Cancelled,
    /// 失败
    Failed,
}

impl UpdateStage {
    /// 是否处于「有动作正在进行」的阶段（用于重复操作保护）
    pub fn is_busy(self) -> bool {
        matches!(
            self,
            UpdateStage::Checking
                | UpdateStage::Downloading
                | UpdateStage::Verifying
                | UpdateStage::Installing
        )
    }
}

/// 本次运行中「已下载 + 验签通过」的更新包（R220 引入，R225 取消跨重启恢复）。
///
/// 落盘位置：`<data_root>\update_pending\` 下的版本化安装包文件。
/// R225 起不再写 `pending.json`，也不再在启动时恢复：这份结构只描述**本次运行**
/// 刚刚下载完成的那一个包，用于「立即安装 / 打开文件所在目录 / 展示完整路径」。
/// 进程退出后它消失，但磁盘上的安装包文件保留，用户可以自行运行。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PendingUpdate {
    /// 待安装版本（已去 v 前缀）
    pub version: String,
    /// 安装包文件名（位于 `update_pending` 目录下）
    pub file_name: String,
    /// 安装包绝对路径：UI 必须显示真实保存位置，不能由前端拼装或猜测
    pub path: String,
    /// 安装包字节数（安装前必须与磁盘实际大小一致，否则视为不可信）
    pub size_bytes: u64,
    /// 下载完成时间（unix 毫秒，仅用于展示 / 排查）
    pub downloaded_at: u64,
}

/// 更新任务快照（一次性读出整份状态，前端不会读到中间态）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSnapshot {
    pub stage: UpdateStage,
    /// 已下载字节数
    pub received_bytes: u64,
    /// 总字节数；服务端未给 Content-Length 时为 None（前端**不得**把它当 0% 或已完成）
    pub total_bytes: Option<u64>,
    /// 目标版本（已去 v 前缀）
    pub version: Option<String>,
    /// 失败原因（结构化错误字符串，前端复用同一套翻译）；正常阶段为 None
    pub message: Option<String>,
    /// 已下载并验签通过、等待用户确认的更新包；没有待安装包时为 None
    pub pending: Option<PendingUpdate>,
}

impl Default for UpdateSnapshot {
    fn default() -> Self {
        Self {
            stage: UpdateStage::Idle,
            received_bytes: 0,
            total_bytes: None,
            version: None,
            message: None,
            pending: None,
        }
    }
}

#[allow(dead_code)]
impl UpdateSnapshot {
    /// 是否处于「有动作正在进行」的阶段
    pub fn is_busy(&self) -> bool {
        self.stage.is_busy()
    }
}

/// Tauri 托管的更新任务状态（进程内单例）
pub struct UpdateTaskState {
    snapshot: Mutex<UpdateSnapshot>,
    /// 待安装包（R220）：唯一「下载已完成」的事实来源，与 stage 分开存放。
    ///
    /// 为什么不塞进 snapshot：普通检查会把 stage 改成 checking / available，
    /// 若待安装包只存在于 stage 里，一次检查就会把「已下载待确认」冲掉。
    pending: Mutex<Option<PendingUpdate>>,
    /// 下载时那份清单的原始 JSON（`Update::raw_json`）。
    ///
    /// R227：安装不再重新请求 `latest.json`，而是用这份副本 `Updater::restore_update()`
    /// 离线还原 `Update`（版本、下载地址、签名都来自下载时的那一版清单），
    /// 再对磁盘字节重新验签。它只活在本次运行，进程退出即消失。
    pending_manifest: Mutex<Option<serde_json::Value>>,
    /// 取消请求：协作式，由流程在阶段边界检查
    cancel: AtomicBool,
}

impl Default for UpdateTaskState {
    fn default() -> Self {
        Self {
            snapshot: Mutex::new(UpdateSnapshot::default()),
            pending: Mutex::new(None),
            pending_manifest: Mutex::new(None),
            cancel: AtomicBool::new(false),
        }
    }
}

impl UpdateTaskState {
    /// 取锁只做一次极短操作，绝不跨 `await` 持有
    fn lock(&self) -> std::sync::MutexGuard<'_, UpdateSnapshot> {
        // 写临界区不会 panic，中毒只可能来自线程被杀：取回内部值继续用
        self.snapshot.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn pending_lock(&self) -> std::sync::MutexGuard<'_, Option<PendingUpdate>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn manifest_lock(&self) -> std::sync::MutexGuard<'_, Option<serde_json::Value>> {
        self.pending_manifest.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 读出快照：`pending` 始终取自独立存储，避免 stage 推进时丢失「刚下载完」的事实
    pub fn snapshot(&self) -> UpdateSnapshot {
        let mut snapshot = self.lock().clone();
        snapshot.pending = self.pending_lock().clone();
        snapshot
    }

    /// 当前待安装包（存在即表示「本次运行已下载 + 验签完成」）
    pub fn pending(&self) -> Option<PendingUpdate> {
        self.pending_lock().clone()
    }

    /// 记录 / 清除待安装包（清除时同时丢弃它的清单副本，避免和下一次下载串味）
    pub fn set_pending(&self, pending: Option<PendingUpdate>) {
        if pending.is_none() {
            *self.manifest_lock() = None;
        }
        *self.pending_lock() = pending;
    }

    /// 记录下载时那份清单的原始 JSON（与 `set_pending` 成对写入）
    pub fn set_pending_manifest(&self, raw: Option<serde_json::Value>) {
        *self.manifest_lock() = raw;
    }

    /// 待安装包对应的清单副本；安装时用它离线还原 `Update`，不再请求清单
    pub fn pending_manifest(&self) -> Option<serde_json::Value> {
        self.manifest_lock().clone()
    }

    /// 是否正在执行检查 / 下载 / 验签 / 安装
    pub fn is_busy(&self) -> bool {
        self.snapshot().stage.is_busy()
    }

    /// 尝试开始一个任务：已经在忙就返回 `false`（重复点击 / 并发调用的闸门）
    pub fn begin(&self, stage: UpdateStage, version: Option<String>) -> bool {
        let mut snapshot = self.lock();
        if snapshot.stage.is_busy() {
            return false;
        }
        snapshot.stage = stage;
        snapshot.received_bytes = 0;
        snapshot.total_bytes = None;
        snapshot.version = version;
        snapshot.message = None;
        true
    }

    /// 进入某个阶段并清空上一轮的进度与错误（只用于已经持有任务的流程内部）
    pub fn enter(&self, stage: UpdateStage, version: Option<String>) {
        let mut snapshot = self.lock();
        snapshot.stage = stage;
        snapshot.received_bytes = 0;
        snapshot.total_bytes = None;
        snapshot.version = version;
        snapshot.message = None;
    }

    /// 推进下载进度
    pub fn set_progress(&self, received_bytes: u64, total_bytes: Option<u64>) {
        let mut snapshot = self.lock();
        snapshot.received_bytes = received_bytes;
        snapshot.total_bytes = total_bytes;
    }

    /// 收尾为某个非忙阶段（available / cancelled / completed / idle）
    pub fn finish(&self, stage: UpdateStage) {
        let mut snapshot = self.lock();
        snapshot.stage = stage;
        snapshot.message = None;
        if !matches!(stage, UpdateStage::Available) {
            snapshot.received_bytes = 0;
            snapshot.total_bytes = None;
        }
    }

    /// 标记失败（`message` 存结构化错误字符串，前端复用同一套翻译）
    pub fn fail(&self, message: String) {
        let mut snapshot = self.lock();
        snapshot.stage = UpdateStage::Failed;
        snapshot.message = Some(message);
    }

    // ---------------- 取消（协作式） ----------------

    /// 请求取消：只在有任务进行时有效
    pub fn request_cancel(&self) -> bool {
        if !self.is_busy() {
            return false;
        }
        self.cancel.store(true, Ordering::SeqCst);
        true
    }

    /// 流程开始时清掉上一次的取消请求
    pub fn clear_cancel(&self) {
        self.cancel.store(false, Ordering::SeqCst);
    }

    /// 流程在阶段边界检查是否被要求取消
    pub fn is_cancel_requested(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_defaults_to_idle() {
        let state = UpdateTaskState::default();
        let snapshot = state.snapshot();
        assert_eq!(snapshot.stage, UpdateStage::Idle);
        assert!(!snapshot.is_busy());
        assert_eq!(snapshot.total_bytes, None);
    }

    #[test]
    fn begin_guards_against_duplicate_tasks() {
        let state = UpdateTaskState::default();
        assert!(state.begin(UpdateStage::Downloading, Some("0.6.3".into())));
        // 第二次进入被拒绝（重复点击 / 并发调用）
        assert!(!state.begin(UpdateStage::Downloading, Some("0.6.3".into())));
        assert!(!state.begin(UpdateStage::Checking, None));
        // 收尾后可以重新开始
        state.fail("aoe2mm:err:update.downloadFailed".into());
        assert!(state.begin(UpdateStage::Downloading, Some("0.6.4".into())));
    }

    #[test]
    fn checking_is_busy_but_available_is_not() {
        let state = UpdateTaskState::default();
        assert!(state.begin(UpdateStage::Checking, None));
        assert!(state.is_busy());
        state.finish(UpdateStage::Available);
        assert!(!state.is_busy());
    }

    #[test]
    fn enter_clears_previous_progress_and_message() {
        let state = UpdateTaskState::default();
        assert!(state.begin(UpdateStage::Downloading, Some("0.6.3".into())));
        state.set_progress(2048, Some(4096));
        state.fail("aoe2mm:err:update.downloadFailed".into());
        assert!(!state.snapshot().is_busy()); // failed 不属于忙
        state.enter(UpdateStage::Verifying, Some("0.6.3".into()));
        let snapshot = state.snapshot();
        assert_eq!(snapshot.stage, UpdateStage::Verifying);
        assert_eq!(snapshot.received_bytes, 0);
        assert_eq!(snapshot.total_bytes, None);
        assert_eq!(snapshot.message, None);
    }

    #[test]
    fn fail_records_structured_message() {
        let state = UpdateTaskState::default();
        assert!(state.begin(UpdateStage::Downloading, Some("0.6.3".into())));
        state.fail("aoe2mm:err:update.signatureInvalid".into());
        let snapshot = state.snapshot();
        assert_eq!(snapshot.stage, UpdateStage::Failed);
        assert!(!snapshot.is_busy());
        assert_eq!(snapshot.message.as_deref(), Some("aoe2mm:err:update.signatureInvalid"));
    }

    #[test]
    fn cancel_only_applies_while_busy_and_survives_until_cleared() {
        let state = UpdateTaskState::default();
        // 空闲时取消请求无效
        assert!(!state.request_cancel());
        assert!(!state.is_cancel_requested());

        assert!(state.begin(UpdateStage::Downloading, Some("0.6.3".into())));
        assert!(state.request_cancel());
        assert!(state.is_cancel_requested());

        state.finish(UpdateStage::Cancelled);
        // 状态收尾不会自动清标志：由下一条流程在 begin 后 clear_cancel()
        assert!(state.is_cancel_requested());
        state.clear_cancel();
        assert!(!state.is_cancel_requested());
    }

    #[test]
    fn available_stage_keeps_version_but_resets_bytes() {
        let state = UpdateTaskState::default();
        assert!(state.begin(UpdateStage::Checking, None));
        state.enter(UpdateStage::Available, Some("0.6.3".into()));
        let snapshot = state.snapshot();
        assert_eq!(snapshot.stage, UpdateStage::Available);
        assert_eq!(snapshot.version.as_deref(), Some("0.6.3"));
        assert_eq!(snapshot.received_bytes, 0);
    }

    #[test]
    fn pending_survives_an_ordinary_check_and_does_not_block_progress() {
        // R220：普通检查会把 stage 改成 checking，但「已有待安装包」这一事实必须保留，
        // 否则用户点一次「检查更新」就会丢掉刚下载好的包。
        let state = UpdateTaskState::default();
        state.set_pending(Some(PendingUpdate {
            version: "0.6.5".into(),
            file_name: "aoe2mm-update-0.6.5-setup.exe".into(),
            path: "C:\\data\\update_pending\\aoe2mm-update-0.6.5-setup.exe".into(),
            size_bytes: 32,
            downloaded_at: 1,
        }));
        state.enter(UpdateStage::ReadyToInstall, Some("0.6.5".into()));
        // readyToInstall 不是「忙」：允许用户随时下单安装，也允许重新检查
        assert!(!state.is_busy());

        assert!(state.begin(UpdateStage::Checking, None));
        let snapshot = state.snapshot();
        assert_eq!(snapshot.stage, UpdateStage::Checking);
        assert_eq!(snapshot.pending.map(|p| p.version), Some("0.6.5".to_string()));

        // 收尾（成功 / 失败 / 取消）不清 pending：包在盘上，必须能重试
        state.finish(UpdateStage::Failed);
        assert!(state.pending().is_some());
    }

    /// R227：清单副本跟着待安装包一起生灭，且**不进入快照**（前端拿不到签名原文）。
    #[test]
    fn cached_manifest_lives_and_dies_with_the_pending_package() {
        let state = UpdateTaskState::default();
        state.set_pending(Some(PendingUpdate {
            version: "0.6.5".into(),
            file_name: "aoe2mm-update-0.6.5-setup.exe".into(),
            path: "C:\\data\\update_pending\\aoe2mm-update-0.6.5-setup.exe".into(),
            size_bytes: 32,
            downloaded_at: 1,
        }));
        state.set_pending_manifest(Some(
            serde_json::json!({ "marker": "RAW_MANIFEST_SHOULD_NOT_APPEAR" }),
        ));
        assert!(state.pending_manifest().is_some());

        // 快照序列化结果里不得出现清单原文（只有前端需要的字段）
        let json = serde_json::to_string(&state.snapshot()).unwrap();
        assert!(!json.contains("RAW_MANIFEST_SHOULD_NOT_APPEAR"));
        assert!(!json.contains("marker"));

        // 普通检查不清清单副本（安装仍要能离线还原）
        assert!(state.begin(UpdateStage::Checking, None));
        state.finish(UpdateStage::Idle);
        assert!(state.pending_manifest().is_some());

        // 清掉待安装包时副本一起丢弃，避免下一次下载串味
        state.set_pending(None);
        assert!(state.pending_manifest().is_none());
    }

    #[test]
    fn stage_serialization_is_stable() {
        // 契约：前端 `src/update/updateFlow.ts` 的 UpdatePhase 依赖这些字面量
        for (stage, expected) in [
            (UpdateStage::Idle, "\"idle\""),
            (UpdateStage::Checking, "\"checking\""),
            (UpdateStage::Available, "\"available\""),
            (UpdateStage::Downloading, "\"downloading\""),
            (UpdateStage::Verifying, "\"verifying\""),
            (UpdateStage::ReadyToInstall, "\"readyToInstall\""),
            (UpdateStage::Installing, "\"installing\""),
            (UpdateStage::Completed, "\"completed\""),
            (UpdateStage::Cancelled, "\"cancelled\""),
            (UpdateStage::Failed, "\"failed\""),
        ] {
            assert_eq!(serde_json::to_string(&stage).unwrap(), expected);
        }
    }
}
