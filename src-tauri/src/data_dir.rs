//! v1.x：统一「数据与缓存总目录」+ 一键安全迁移。
//!
//! 心智模型：整个应用的持久化数据（图片缓存、在线缓存、索引、译文、收藏、预设、
//! 下载队列、DPAPI 会话凭证）共用一个根目录。默认是 `%APPDATA%\com.aoe2.modmanager`，
//! 用户可以把它整个搬到别的磁盘来释放 C 盘空间。
//!
//! 两条硬约束：
//! 1. `settings.json` **永远留在默认位置**——它就是"总目录在哪"的锚点，
//!    跟着搬会变成「要读配置才知道配置在哪」的死循环。
//! 2. 迁移必须「先校验 → 再移动 → 失败全量回滚」，任何一步失败都不能留下半套数据
//!    （半套 = 图片在新盘、索引在旧盘，用户看到的是空列表 + 全部重新下载）。
//!
//! 关于 session.bin（Windows DPAPI）：blob 里不含文件路径，密钥由当前用户 SID 派生，
//! 所以搬迁**不需要**重新加解密。但跨卷不能 rename，且复制必须「临时名 → 校验 → 原子改名」，
//! 否则半截 blob 会让 `secure::load` 判定损坏并当场删文件（用户表现为静默掉登录）。

use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};

use tauri::Manager;

use crate::user_err;

/// 目标目录已有条目的分类：迁移完成后这些条目会被新数据目录接管，
/// 分类决定迁移确认弹窗里给它配哪一条风险说明。
///
/// 只描述**真实调用链**里的行为，不描述想象中的风险：
/// - `Cache`：可重建，可能被容量上限淘汰 / 被「清理在线缓存」删除 / 被同名文件覆盖；
/// - `UserData`：用户主动产生的数据，保存时可能整份覆盖（`presets.json` 保存前会先备份）；
/// - `RunState`：运行状态，启动时会被规范化（下载队列的「下载中 / 暂停」→「已中断」）；
/// - `Backup`：备份数据，软件会继续往里写，且清理机制会删旧备份；
/// - `Config`：配置与元数据，行为各异（`mod_metadata.json` 整份重写，
///   `translate_config.json` 只读，`session.bin` 目前既不读也不写）。
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TargetOnlyKind {
    Cache,
    UserData,
    RunState,
    Backup,
    Config,
}

/// 迁移白名单：只搬这些顶层条目（目录 / 文件混排）。
/// 新增持久化文件时必须显式加进来——白名单制，绝不遍历整个配置目录
/// （用户可能往配置目录里丢过自己的杂物，不能一起搬走）。
///
/// 分类与白名单**同一张表**：新增/删除条目时不可能出现「名字有、分类没有」
/// 或前端另立一份映射导致漂移。
const MOVABLE: &[(&str, TargetOnlyKind)] = &[
    ("image_cache", TargetOnlyKind::Cache), // images::DIR_NAME
    ("backups", TargetOnlyKind::Backup),    // presets::BACKUP_DIR
    ("online_cache.json", TargetOnlyKind::Cache), // cache::FILE_NAME
    ("online_index.json", TargetOnlyKind::Cache), // online_index::FILE_NAME
    ("translation_cache.json", TargetOnlyKind::Cache), // translator::FILE_NAME
    ("online_titles_zh.json", TargetOnlyKind::Cache), // translator::TITLE_FILE_NAME
    ("translate_config.json", TargetOnlyKind::Config), // translator::CONFIG_FILE（只读）
    ("mod_metadata.json", TargetOnlyKind::Config), // metadata::FILE_NAME（原子替换 + 损坏拒绝）
    ("user_data.json", TargetOnlyKind::UserData), // user_data::FILE_NAME（写前备份 + 原子替换）
    ("presets.json", TargetOnlyKind::UserData), // presets::FILE_NAME（写前备份 + 逐字节校验 + 原子替换）
    ("download_queue.json", TargetOnlyKind::RunState), // download_queue::FILE_NAME
    ("pending_registrations.json", TargetOnlyKind::UserData), // pending_registry::FILE_NAME（跨重启保留的待登记任务）
    ("session.bin", TargetOnlyKind::Config), // settings::session_cache_for（DPAPI，当前无读写方）
];

/// 进程内的「总目录」快照。
/// 外层 `None` = 还没从 settings.json 载入过；内层 `None` = 用户没自定义（用默认）。
/// 为什么要快照：cache.rs 的命中是微秒级内存查找，每次读写都读一遍 settings.json
/// 会把「内存优先」退化成磁盘 IO。
static DATA_DIR_OVERRIDE: Mutex<Option<Option<String>>> = Mutex::new(None);

/// 迁移进行中的标记：为 true 时缓存写入不落盘（内存态照常），
/// 避免「文件已经搬到新盘、写入又落回旧盘」产生双写脏数据。
///
/// R242 起这不再是主要防线——所有数据根写入都必须先过 [`write_guard`]，
/// 迁移持独占门禁期间它们会**阻塞**而不是静默跳过；此标记只保留给
/// 来不及接入门禁的缓存落盘路径做兜底日志。
static MIGRATING: Mutex<bool> = Mutex::new(false);

/// 迁移是否正在进行（cache.rs / translator.rs 等写入方可以据此跳过落盘）
pub fn is_migrating() -> bool {
    *MIGRATING.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn set_migrating(flag: bool) {
    let mut guard = MIGRATING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = flag;
}

// ---------------- 统一存储写入门禁（R242） ----------------
//
// 语义：普通业务写入取**共享**，数据目录迁移取**独占**。
// - 迁移开始前，已经在写的业务操作必须先跑完（独占等待 shared == 0）；
// - 迁移期间，新的业务写入在门禁上等待，不会落到旧目录；
// - 迁移成功、失败、回滚失败，都由 RAII 释放，不会永久锁死写入。
//
// 为什么不用 `RwLock`：std 的 `RwLock` 在 Windows（SRWLock）上不保证写优先，
// 持续的读/写请求可能让迁移长时间拿不到独占；这里用 Mutex + Condvar 显式实现，
// 迁移一旦开始等待，新的共享请求就会被 `migrating` 挡住。

struct GateState {
    /// 迁移是否已申请独占（申请后新写入必须等待）
    migrating: bool,
    /// 当前持有共享保护的线程数
    writers: usize,
}

static GATE: Mutex<GateState> = Mutex::new(GateState { migrating: false, writers: 0 });
static GATE_CV: Condvar = Condvar::new();

thread_local! {
    /// 同一线程内可重入：外层已经拿到共享保护时，内层只加计数不再排队
    /// （例如 `translator::put` → `ensure_loaded`，`flush_titles` → `write_title_store`）。
    static WRITE_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn gate_lock() -> std::sync::MutexGuard<'static, GateState> {
    GATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 业务写入的共享保护。持有期间迁移不会开始；Drop 时（含错误返回）自动释放。
///
/// **获取顺序**：先取本门禁，再取各模块自己的 `*_IO_LOCK` / `MEM`。
/// 反向（先拿模块锁再等门禁）会与迁移线程形成等待环，禁止。
///
/// **线程亲和**：`WRITE_DEPTH` 是 thread-local，所以本 guard 必须绑在获取它的
/// 那个线程上释放。`PhantomData<*const ()>`（裸指针不是 `Send`/`Sync`）让它在
/// 类型层面就**不能被移进别的线程**：否则原线程的深度会永远停在 1，之后该线程
/// 的写入会走「重入」快路径、不再计入 `writers`，等于静默绕过门禁。
/// 这条约束同时挡住「在异步任务里取到 guard 再跨 `.await`」——含 `WriteGuard`
/// 的 future 不再是 `Send`，`#[tauri::command] async fn` 会当场编译失败。
pub struct WriteGuard {
    /// true = 本 guard 是外层，持有 `writers` 计数；false = 同线程内层重入
    owns: bool,
    /// 只用于把 guard 钉在获取线程上（见类型注释），不携带数据
    _thread_bound: std::marker::PhantomData<*const ()>,
}

/// 进入业务写入保护区（可重入）
pub fn write_guard() -> WriteGuard {
    if WRITE_DEPTH.with(|depth| depth.get()) > 0 {
        WRITE_DEPTH.with(|depth| depth.set(depth.get() + 1));
        return WriteGuard {
            owns: false,
            _thread_bound: std::marker::PhantomData,
        };
    }
    let mut state = gate_lock();
    while state.migrating {
        state = GATE_CV
            .wait(state)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }
    state.writers += 1;
    drop(state);
    WRITE_DEPTH.with(|depth| depth.set(1));
    WriteGuard {
        owns: true,
        _thread_bound: std::marker::PhantomData,
    }
}

impl Drop for WriteGuard {
    fn drop(&mut self) {
        let depth = WRITE_DEPTH.with(|cell| {
            let value = cell.get();
            cell.set(value.saturating_sub(1));
            value
        });
        if !self.owns {
            return;
        }
        debug_assert!(depth <= 1, "外层 guard 必须在所有内层 guard 之后释放");
        let mut state = gate_lock();
        state.writers = state.writers.saturating_sub(1);
        if state.writers == 0 {
            GATE_CV.notify_all();
        }
    }
}

/// 迁移的独占保护：申请后新的写入会等待，已开始的写入先跑完。
///
/// **迁移线程自己绝不能持有 [`WriteGuard`]**（会自锁）；迁移路径上调用的
/// 函数也不得进入写入保护区——迁移内部的 `refresh` / `view` / asset 白名单
/// 都刻意不加门禁。
pub struct MigrateGuard;

/// 取得迁移独占保护（RAII：成功、失败、回滚失败都由 Drop 释放）
///
/// 迁移线程若自己还持着 [`WriteGuard`]，等 `writers == 0` 就是等自己，必然自锁。
/// 这里用**运行时**断言（不是 `debug_assert`）：release 构建下同样生效，
/// 把「静默卡死」变成一条带原因的明确失败。
pub fn migrate_guard() -> MigrateGuard {
    assert_eq!(
        WRITE_DEPTH.with(|depth| depth.get()),
        0,
        "迁移线程不得在持有写入保护时申请独占（会等自己而自锁）"
    );
    let mut state = gate_lock();
    while state.migrating {
        state = GATE_CV
            .wait(state)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }
    state.migrating = true;
    while state.writers > 0 {
        state = GATE_CV
            .wait(state)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }
    MigrateGuard
}

impl Drop for MigrateGuard {
    fn drop(&mut self) {
        let mut state = gate_lock();
        state.migrating = false;
        GATE_CV.notify_all();
    }
}

/// 门禁当前状态：`(migrating, writers)`。只给测试用。
#[cfg(test)]
fn gate_snapshot() -> (bool, usize) {
    let state = gate_lock();
    (state.migrating, state.writers)
}


/// 目录「能不能用」：必须真实存在且是文件夹。
/// 配置里写坏的路径、被手动删掉的目录、没插上的移动硬盘，一律当作「没配」。
fn usable(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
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

fn path_text(path: &Path) -> String {
    let mut text = path.display().to_string().replace('/', "\\");
    // 保留盘符根的 "D:\"，只去掉多余的分隔符
    while text.len() > 3 && text.ends_with('\\') {
        text.pop();
    }
    text
}

fn same_path(a: &Path, b: &Path) -> bool {
    path_text(a).eq_ignore_ascii_case(&path_text(b))
}

/// child 是否是 parent 的真子目录（防「迁到自己里面」导致无限复制）
fn is_inside(child: &Path, parent: &Path) -> bool {
    let child = path_text(child).to_ascii_lowercase();
    let parent = path_text(parent).to_ascii_lowercase();
    if child == parent {
        return false;
    }
    let prefix = if parent.ends_with('\\') {
        parent
    } else {
        format!("{parent}\\")
    };
    child.starts_with(&prefix)
}

/// 目标与当前目录的关系是否根本不允许迁移（同目录 / 互为上下级）。
/// `None` = 关系没问题。预检与正式迁移共用，避免两边判定漂移。
fn relation_error(old_root: &Path, new_root: &Path) -> Option<String> {
    if same_path(old_root, new_root) {
        return Some(user_err("dataDir.sameAsCurrent", serde_json::json!({})));
    }
    if is_inside(new_root, old_root) || is_inside(old_root, new_root) {
        return Some(user_err("dataDir.nestedWithCurrent", serde_json::json!({})));
    }
    None
}

/// 默认位置：`%APPDATA%\<bundleId>`（Tauri 的 app_config_dir）
pub fn default_root(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_config_dir()
        .map_err(|e| user_err("dataDir.locateDefaultFailed", serde_json::json!({ "error": e.to_string() })))
}

fn configured(app: &tauri::AppHandle) -> Option<String> {
    let mut guard = DATA_DIR_OVERRIDE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.is_none() {
        *guard = Some(crate::settings::load_for_app(app).data_dir);
    }
    guard.clone().flatten()
}

/// 从 settings.json 重新载入快照（迁移成功后 / 设置变更后调用）
pub fn refresh(app: &tauri::AppHandle) {
    let fresh = crate::settings::load_for_app(app).data_dir;
    let mut guard = DATA_DIR_OVERRIDE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(fresh);
}

/// 用户是否真的设了可用总目录（配了但目录不存在 = false）
pub fn is_configured(app: &tauri::AppHandle) -> bool {
    configured(app).and_then(|raw| usable(&raw)).is_some()
}

/// **数据目录的唯一入口**：读配置优先，回退默认。
/// 所有持久化路径都必须经过这里，禁止再直接调 `app_config_dir()`
/// （`settings.json` 本身是唯一例外，它就是锚点）。
pub fn data_root(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    if let Some(raw) = configured(app) {
        if let Some(dir) = usable(&raw) {
            return Ok(dir);
        }
        log::warn!(
            target: "data-dir",
            "配置的数据目录不可用（{raw}），本次回退默认位置"
        );
    }
    default_root(app)
}

// ---------------- 体积统计 ----------------

fn size_of(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return 0; // 不跟链接，避免目录环
    }
    if meta.is_file() {
        return meta.len();
    }
    let mut total = 0u64;
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            total = total.saturating_add(size_of(&entry.path()));
        }
    }
    total
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DataDirView {
    /// 当前实际生效的目录（配置可用就是配置的，否则是默认的）
    pub path: String,
    /// 默认目录（`%APPDATA%\<bundleId>`）
    pub default_path: String,
    /// true = 用户自定义且正在生效
    pub is_custom: bool,
    pub exists: bool,
    /// 总占用（白名单条目合计）
    pub total_bytes: u64,
    /// 其中图片缓存占用
    pub images_bytes: u64,
    /// true = settings.json 里还留着旧版「三类分目录」配置（迁移后会被清空）
    pub legacy: bool,
}

pub fn empty_view() -> DataDirView {
    DataDirView {
        path: String::new(),
        default_path: String::new(),
        is_custom: false,
        exists: false,
        total_bytes: 0,
        images_bytes: 0,
        legacy: false,
    }
}

pub fn view(app: &tauri::AppHandle) -> DataDirView {
    let default_path = default_root(app).map(|p| path_text(&p)).unwrap_or_default();
    let root = data_root(app).unwrap_or_else(|_| PathBuf::from(&default_path));
    let is_custom = is_configured(app);
    let exists = root.is_dir();

    let mut total = 0u64;
    if exists {
        for (name, _) in MOVABLE {
            total = total.saturating_add(size_of(&root.join(name)));
        }
    }
    let settings = crate::settings::load_for_app(app);
    let legacy = settings.image_cache_dir.is_some()
        || settings.mod_info_cache_dir.is_some()
        || settings.translation_cache_dir.is_some();

    DataDirView {
        path: path_text(&root),
        default_path,
        is_custom,
        exists,
        total_bytes: total,
        images_bytes: size_of(&root.join("image_cache")),
        legacy,
    }
}

// ---------------- 迁移 ----------------

/// 目标路径的**只读**体检：空串 / 非绝对路径 / 指向文件。
/// 预检和正式迁移共用同一套判定，避免「预检说能迁、真迁又说不行」的规则漂移。
fn inspect_raw_target(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(user_err("dataDir.targetEmpty", serde_json::json!({})));
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err(user_err("dataDir.notAbsolute", serde_json::json!({ "path": trimmed })));
    }
    if path.is_file() {
        return Err(user_err("dataDir.targetIsFile", serde_json::json!({ "path": trimmed })));
    }
    Ok(path)
}

/// 目标目录体检：绝对路径、不是文件、能建、实测可写。
/// 只读盘、exFAT 只读挂载、无权限目录（Program Files 根、系统盘根）都能当场测出来，
/// 不会等用户写了几百条缓存之后才失败。
///
/// 注意：这里有 `create_dir_all` 与探针文件写入，**不能**用于预检。
fn prepare_target(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    let path = inspect_raw_target(raw)?;
    fs::create_dir_all(&path).map_err(|e| {
        user_err("dataDir.createTargetFailed", serde_json::json!({ "path": trimmed, "error": e.to_string() }))
    })?;

    let probe = path.join(format!(".aoe2mm-write-test-{}.tmp", std::process::id()));
    let written = fs::write(&probe, b"ok");
    let _ = fs::remove_file(&probe);
    written.map_err(|e| {
        user_err("dataDir.targetNotWritable", serde_json::json!({ "path": trimmed, "error": e.to_string() }))
    })?;
    Ok(path)
}

fn tmp_path_for(to: &Path) -> Result<PathBuf, String> {
    let name = to
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| {
            user_err("dataDir.missingFileName", serde_json::json!({ "path": to.display().to_string() }))
        })?;
    Ok(to.with_file_name(format!(".{name}.aoe2mm-migrating")))
}

fn remove_any(path: &Path) -> Result<(), String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    if meta.is_dir() {
        fs::remove_dir_all(path).map_err(|e| e.to_string())
    } else {
        fs::remove_file(path).map_err(|e| e.to_string())
    }
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| {
        user_err("dataDir.copyCreateDirFailed", serde_json::json!({ "path": to.display().to_string(), "error": e.to_string() }))
    })?;
    let entries = fs::read_dir(from).map_err(|e| {
        user_err("dataDir.copyReadDirFailed", serde_json::json!({ "path": from.display().to_string(), "error": e.to_string() }))
    })?;
    for entry in entries {
        let entry = entry.map_err(|e| {
            user_err("dataDir.copyListFailed", serde_json::json!({ "path": from.display().to_string(), "error": e.to_string() }))
        })?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        let meta =
            fs::symlink_metadata(&src).map_err(|e| {
                user_err("dataDir.copyStatFailed", serde_json::json!({ "path": src.display().to_string(), "error": e.to_string() }))
            })?;
        if meta.file_type().is_symlink() {
            // 缓存目录里不该有符号链接；遇到就跳过，绝不跟随（否则可能递归成环）
            log::warn!(target: "data-dir", "跳过符号链接：{}", src.display());
            continue;
        }
        if meta.is_dir() {
            copy_dir(&src, &dst)?;
        } else {
            fs::copy(&src, &dst).map_err(|e| {
                user_err("dataDir.copyFileFailed", serde_json::json!({ "path": src.display().to_string(), "error": e.to_string() }))
            })?;
        }
    }
    Ok(())
}

/// (文件数, 总字节)：跨卷复制后的完整性核对依据
fn tree_stat(path: &Path) -> (u64, u64) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return (0, 0);
    };
    if meta.file_type().is_symlink() {
        return (0, 0);
    }
    if meta.is_file() {
        return (1, meta.len());
    }
    let mut files = 0u64;
    let mut bytes = 0u64;
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            let (f, b) = tree_stat(&entry.path());
            files += f;
            bytes = bytes.saturating_add(b);
        }
    }
    (files, bytes)
}

/// 移动一个顶层条目。
///
/// 同卷：`rename` 是原子操作，一步到位，不产生第二份数据。
/// 跨卷：Windows 的 `rename` 会以 `ERROR_NOT_SAME_DEVICE(17)` 失败，只能
/// `copy → 校验 → 原子改名 → 删旧`。**绝不能直接 copy 到正式文件名**：
/// 中途失败（磁盘满 / 拔盘）会在目标留下半截文件，对 session.bin 是致命的
/// （半截 DPAPI blob 解不开，`secure::load` 会当场把文件删掉）。
fn move_entry(from: &Path, to: &Path) -> Result<(), String> {
    if !from.exists() {
        return Ok(());
    }
    // 快路径：同一个卷
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    move_entry_by_copy(from, to)
}

/// 跨卷搬运：`copy → 校验 → 原子改名 → 删旧`。
///
/// 单独成函数是为了能直接单测这条分支（单卷机器上没法制造
/// `ERROR_NOT_SAME_DEVICE`，但又必须验证残留清理与完整性核对）。
fn move_entry_by_copy(from: &Path, to: &Path) -> Result<(), String> {
    let tmp = tmp_path_for(to)?;
    // 上一次迁移崩在复制中途留下的 `.name.aoe2mm-migrating` 必须清掉，
    // 否则 copy_dir 会把新内容叠在旧半成品上，完整性核对永远对不上。
    let _ = remove_any(&tmp);

    if from.is_dir() {
        copy_dir(from, &tmp)?;
        let src = tree_stat(from);
        let dst = tree_stat(&tmp);
        if src != dst {
            let _ = remove_any(&tmp);
            return Err(user_err(
                "dataDir.verifyDirMismatch",
                serde_json::json!({
                    "srcFiles": src.0, "srcBytes": src.1,
                    "dstFiles": dst.0, "dstBytes": dst.1,
                }),
            ));
        }
    } else {
        fs::copy(from, &tmp).map_err(|e| {
            user_err("dataDir.copyFileToTmpFailed", serde_json::json!({ "error": e.to_string() }))
        })?;
        let src = fs::metadata(from)
            .map_err(|e| user_err("dataDir.statSourceFailed", serde_json::json!({ "error": e.to_string() })))?
            .len();
        let dst = fs::metadata(&tmp)
            .map_err(|e| user_err("dataDir.statTargetFailed", serde_json::json!({ "error": e.to_string() })))?
            .len();
        if src != dst {
            let _ = remove_any(&tmp);
            return Err(user_err(
                "dataDir.verifySizeMismatch",
                serde_json::json!({ "src": src, "dst": dst }),
            ));
        }
    }

    fs::rename(&tmp, to).map_err(|e| {
        let _ = remove_any(&tmp);
        user_err("dataDir.renameTargetFailed", serde_json::json!({ "error": e.to_string() }))
    })?;

    // 旧副本删不掉不算迁移失败：数据已经完整落在新目录，只是多占一份空间。
    if let Err(e) = remove_any(from) {
        log::warn!(
            target: "data-dir",
            "旧副本删除失败（{}）：{e}，可手动删除",
            from.display()
        );
    }
    Ok(())
}

/// 反向把已移动的条目搬回去；返回回滚失败的条目名（空 = 全部回滚成功）
///
/// `backward` 收 (现在的位置, 要搬回的位置)。生产路径就是 `move_entry`；
/// 测试用它模拟「回滚本身也失败」。
fn rollback_with(
    moved: &[(PathBuf, PathBuf)],
    backward: &mut dyn FnMut(&Path, &Path) -> Result<(), String>,
) -> Vec<String> {
    let mut failed = Vec::new();
    for (from, to) in moved.iter().rev() {
        if let Err(e) = backward(to, from) {
            log::error!(
                target: "data-dir",
                "回滚失败：{} → {}：{e}",
                to.display(),
                from.display()
            );
            let name = to
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| to.display().to_string());
            failed.push(format!("{name}（{e}）"));
        }
    }
    failed
}

fn migration_error(step: &str, err: &str, rollback_failed: &[String]) -> String {
    if rollback_failed.is_empty() {
        user_err(
            "dataDir.migrateRolledBack",
            serde_json::json!({ "step": step, "error": err }),
        )
    } else {
        user_err(
            "dataDir.migratePartialRollback",
            serde_json::json!({
                "step": step,
                "error": err,
                "failed": rollback_failed.join("、"),
            }),
        )
    }
}

/// 把新的图片目录加进 asset 协议白名单。
///
/// 病灶：tauri.conf.json 的 `assetProtocol.scope` 是空的，白名单只能在运行时放行；
/// 迁移换了目录后如果还指着旧的 image_cache，前端所有 `asset:` 封面图会全部裂开。
/// 这里显式补一次（`images::allow_scope` 内部也会做，双保险）。
fn allow_images_scope(app: &tauri::AppHandle, dir: &Path) {
    let _ = fs::create_dir_all(dir);
    match app.asset_protocol_scope().allow_directory(dir, true) {
        Ok(()) => log::info!(
            target: "image-cache",
            "asset 协议已放行新图片目录：{}",
            dir.display()
        ),
        Err(e) => log::warn!(
            target: "image-cache",
            "放行新图片目录失败（{}）：{e}",
            dir.display()
        ),
    }
}

/// 迁移计划：只装「源目录真的有」的条目。
#[derive(Debug)]
struct MigrationPlan {
    items: Vec<(&'static str, PathBuf, PathBuf)>,
}

/// 计划 + 同名预检（**只读**）：目标已存在同名白名单条目 → 整体拒绝。
/// 与 `inspect` 共用 `MOVABLE` 与同一套判定，绝不另立一份清单。
fn plan_migration(old_root: &Path, new_root: &Path) -> Result<MigrationPlan, String> {
    let mut items = Vec::new();
    for (name, _) in MOVABLE {
        let from = old_root.join(name);
        if !from.exists() {
            continue;
        }
        let to = new_root.join(name);
        if to.exists() {
            return Err(user_err(
                "dataDir.targetHasExisting",
                serde_json::json!({ "name": name }),
            ));
        }
        items.push((*name, from, to));
    }
    Ok(MigrationPlan { items })
}

/// 执行计划：逐条搬运 → 写配置；任何一步失败都反向搬回已移动的条目。
///
/// `forward` / `backward` / `commit` 是三个注入点：生产路径分别是
/// `move_entry`、`move_entry`、settings 写盘；测试用它们模拟
/// 「跨卷移动」「settings 写失败」「回滚失败」，无需在真实磁盘上制造故障。
fn run_plan(
    plan: &MigrationPlan,
    forward: &mut dyn FnMut(&Path, &Path) -> Result<(), String>,
    backward: &mut dyn FnMut(&Path, &Path) -> Result<(), String>,
    commit: &mut dyn FnMut() -> Result<(), String>,
) -> Result<(), String> {
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    set_migrating(true);
    for (name, from, to) in &plan.items {
        if let Err(e) = forward(from, to) {
            let failed = rollback_with(&moved, backward);
            set_migrating(false);
            return Err(migration_error(name, &e, &failed));
        }
        moved.push((from.clone(), to.clone()));
    }
    if let Err(e) = commit() {
        let failed = rollback_with(&moved, backward);
        set_migrating(false);
        return Err(migration_error("写入 settings.json", &e, &failed));
    }
    set_migrating(false);
    Ok(())
}

/// 迁移到新目录：校验 → 移动 → 落盘配置 → 刷新内存与 asset 白名单。
/// 任何一步失败都回滚已移动的条目，并返回可直接展示给用户的中文原因。
pub fn migrate(app: &tauri::AppHandle, new_path: &str) -> Result<DataDirView, String> {
    // R242：从取旧路径开始就持独占——已有的业务写入先跑完，新的写入在此期间等待。
    // 成功、失败、回滚失败都由 RAII 释放；回滚仍在门禁内完成，避免「刚回滚一半又被写入」。
    let _gate = migrate_guard();
    let old_root = data_root(app)?;
    let new_root = prepare_target(new_path)?;

    if let Some(problem) = relation_error(&old_root, &new_root) {
        return Err(problem);
    }

    // 目标目录在预检之后可能被别的程序改过，这里必须再判一次（不信前端结论）
    let plan = plan_migration(&old_root, &new_root)?;

    run_plan(
        &plan,
        &mut |from, to| move_entry(from, to),
        &mut |from, to| move_entry(from, to),
        &mut || {
            let mut settings = crate::settings::load_for_app(app);
            settings.data_dir = Some(path_text(&new_root));
            // 旧的三类分目录会抢优先级，必须一起清掉，
            // 否则会出现「总目录显示 D 盘、图片其实还写在旧盘」的鬼状态
            settings.image_cache_dir = None;
            settings.mod_info_cache_dir = None;
            settings.translation_cache_dir = None;
            crate::settings::save_for_app(app, &settings)
        },
    )?;

    // ---- 生效：内存快照 + asset 协议白名单 ----
    refresh(app);
    // 必须是新的图片目录：迁移后白名单还指着旧目录的话，封面会整片裂开
    let new_images_dir = new_root.join(crate::images::DIR_NAME);
    allow_images_scope(app, &new_images_dir);
    crate::images::allow_scope(app);

    log::info!(
        target: "data-dir",
        "数据目录已迁移：{} → {}",
        old_root.display(),
        new_root.display()
    );
    Ok(view(app))
}

// ---------------- 迁移前预检（只读） ----------------

/// 目标目录已有条目（带分类）：迁移确认弹窗按分类分组展示，
/// 让用户先知道「这些文件迁移后会被本软件直接使用」。
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TargetOnlyEntry {
    pub name: String,
    pub kind: TargetOnlyKind,
}

/// 迁移预检结果：让用户在点「确定迁移」之前就看到「会搬什么」「搬不了什么」。
///
/// 全部字段都来自 `exists()` / 字符串比较，**不建目录、不写探针、不动任何文件**。
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DataDirPrecheck {
    /// 当前生效的数据目录
    pub source_path: String,
    /// 用户选中的目标目录（规范化后的展示形式）
    pub target_path: String,
    /// 源目录存在、可以正常迁移的条目
    pub movable: Vec<String>,
    /// 源和目标都存在的同名条目：不解决就无法迁移
    pub conflicts: Vec<String>,
    /// 目标已有、源没有的条目（仅名字）：不会被搬走、不会被删，迁移后留在新目录
    pub target_only: Vec<String>,
    /// `target_only` 的带分类镜像，顺序一致；前端用它分组展示风险说明
    pub target_only_items: Vec<TargetOnlyEntry>,
    /// true = 源没有 image_cache、目标有：迁移后目标图片会被本应用接管
    pub adopt_images: bool,
    /// false = 当前不能迁移（见 `problem` / `conflicts`）
    pub ready: bool,
    /// 路径级问题（空串 / 非绝对路径 / 指向文件 / 同目录 / 嵌套），已是 user_err 协议串
    pub problem: Option<String>,
}

/// 纯路径预检（无 AppHandle，便于单测）：组合 `MOVABLE` 的三种状态。
fn inspect(old_root: &Path, target: &Path) -> DataDirPrecheck {
    let mut movable = Vec::new();
    let mut conflicts = Vec::new();
    let mut target_only = Vec::new();
    let mut target_only_items = Vec::new();
    let mut source_has_images = false;
    let mut target_has_images = false;

    for (name, kind) in MOVABLE {
        let from_exists = old_root.join(name).exists();
        let to = target.join(name);
        let to_exists = to.exists();
        if *name == "image_cache" {
            source_has_images = from_exists;
            target_has_images = to.is_dir();
        }
        match (from_exists, to_exists) {
            (true, true) => conflicts.push((*name).to_string()),
            (true, false) => movable.push((*name).to_string()),
            (false, true) => {
                target_only.push((*name).to_string());
                target_only_items.push(TargetOnlyEntry {
                    name: (*name).to_string(),
                    kind: *kind,
                });
            }
            (false, false) => {}
        }
    }

    let problem = relation_error(old_root, target);
    DataDirPrecheck {
        source_path: path_text(old_root),
        target_path: path_text(target),
        movable,
        conflicts: conflicts.clone(),
        target_only,
        target_only_items,
        // 只有「源真的没有图片缓存、目标真的有目录」才谈得上接管；
        // 两边都有的情况属于同名冲突，走拒绝流程，不给接管提示。
        adopt_images: !source_has_images && target_has_images,
        ready: problem.is_none() && conflicts.is_empty(),
        problem,
    }
}

/// 源目录里真实存在的可迁移条目（预检与计划共用同一份 `MOVABLE`）
fn movable_names(old_root: &Path) -> Vec<String> {
    MOVABLE
        .iter()
        .filter(|(name, _)| old_root.join(*name).exists())
        .map(|(name, _)| (*name).to_string())
        .collect()
}

/// 迁移前只读预检。路径本身不合法时也返回结构体（`problem` 非空、`ready=false`），
/// 让前端明确告诉用户「为什么不能迁」，而不是把失败当成「没有冲突」。
pub fn precheck(app: &tauri::AppHandle, new_path: &str) -> Result<DataDirPrecheck, String> {
    let old_root = data_root(app)?;
    match inspect_raw_target(new_path) {
        Ok(target) => Ok(inspect(&old_root, &target)),
        Err(problem) => Ok(DataDirPrecheck {
            source_path: path_text(&old_root),
            target_path: new_path.trim().to_string(),
            movable: movable_names(&old_root),
            conflicts: Vec::new(),
            target_only: Vec::new(),
            target_only_items: Vec::new(),
            adopt_images: false,
            ready: false,
            problem: Some(problem),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aoe2mm-data-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn path_compare_normalizes_case_and_separator() {
        let a = Path::new(r"D:\AoE2\Cache\");
        let b = Path::new(r"d:/aoe2/cache");
        assert!(same_path(a, b));
        assert!(!same_path(Path::new(r"D:\AoE2"), Path::new(r"D:\AoE2Cache")));
        assert!(is_inside(Path::new(r"D:\AoE2\sub"), Path::new(r"D:\AoE2")));
        assert!(!is_inside(Path::new(r"D:\AoE2Cache"), Path::new(r"D:\AoE2")));
    }

    #[test]
    fn move_entry_moves_file_and_directory() {
        let root = temp_dir("move");
        let src = root.join("src");
        let dst = root.join("dst");
        fs::create_dir_all(src.join("image_cache")).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("session.bin"), b"dpapi-blob").unwrap();
        fs::write(src.join("image_cache").join("1.jpg"), b"jpg").unwrap();

        move_entry(&src.join("session.bin"), &dst.join("session.bin")).unwrap();
        assert!(!src.join("session.bin").exists());
        assert_eq!(fs::read(dst.join("session.bin")).unwrap(), b"dpapi-blob");

        move_entry(&src.join("image_cache"), &dst.join("image_cache")).unwrap();
        assert!(!src.join("image_cache").exists());
        assert_eq!(tree_stat(&dst.join("image_cache")), (1, 3));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rollback_puts_everything_back() {
        let root = temp_dir("rollback");
        let src = root.join("src");
        let dst = root.join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("a.json"), b"1").unwrap();
        fs::write(src.join("b.bin"), b"2").unwrap();

        let mut moved = Vec::new();
        for name in ["a.json", "b.bin"] {
            move_entry(&src.join(name), &dst.join(name)).unwrap();
            moved.push((src.join(name), dst.join(name)));
        }
        assert!(rollback_with(&moved, &mut |from, to| move_entry(from, to)).is_empty());
        assert!(src.join("a.json").exists());
        assert!(src.join("b.bin").exists());
        assert!(!dst.join("a.json").exists());

        let _ = fs::remove_dir_all(&root);
    }

    // ---------------- R238：迁移前预检 / 目标数据保护 ----------------

    /// 造一份「典型」源目录：图片缓存目录 + 一个 JSON + 一个敏感文件
    fn seed_source(src: &Path) {
        fs::create_dir_all(src.join("image_cache")).unwrap();
        fs::write(src.join("image_cache").join("1.jpg"), b"jpg").unwrap();
        fs::write(src.join("online_cache.json"), b"src-cache").unwrap();
        fs::write(src.join("user_data.json"), b"{\"fav\":1}").unwrap();
        fs::write(src.join("session.bin"), b"dpapi").unwrap();
    }

    fn dir_names(path: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(path)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn precheck_lists_movable_entries_and_blocks_on_same_name_conflict() {
        let base = temp_dir("pre-conflict");
        let src = base.join("src");
        let dst = base.join("dst");
        seed_source(&src);
        fs::create_dir_all(&dst).unwrap();
        fs::write(dst.join("presets.json"), b"dst-presets").unwrap();
        // 目标同时也有一个源里没有的条目
        fs::write(dst.join("translation_cache.json"), b"dst-translation").unwrap();
        // 让 presets.json 成为真正的冲突
        fs::write(src.join("presets.json"), b"src-presets").unwrap();

        let report = inspect(&src, &dst);
        assert!(!report.ready, "同名冲突必须让预检判为不可迁移");
        assert_eq!(report.conflicts, vec!["presets.json".to_string()]);
        assert!(report.movable.contains(&"image_cache".to_string()));
        assert!(!report.movable.contains(&"presets.json".to_string()));
        assert_eq!(report.target_only, vec!["translation_cache.json".to_string()]);
        assert!(!report.adopt_images, "源里本来就有 image_cache，谈不上接管");
        assert!(report.problem.is_none(), "这是条目冲突，不是路径问题");

        // 真正的迁移计划同样整体拒绝，且两边一个字节都不动
        let err = plan_migration(&src, &dst).unwrap_err();
        assert!(err.contains("dataDir.targetHasExisting"), "{err}");
        assert!(err.contains("presets.json"), "{err}");
        assert_eq!(fs::read(src.join("presets.json")).unwrap(), b"src-presets");
        assert_eq!(fs::read(dst.join("presets.json")).unwrap(), b"dst-presets");
        assert_eq!(fs::read(src.join("online_cache.json")).unwrap(), b"src-cache");
        assert!(src.join("image_cache").join("1.jpg").exists());
        assert!(!dst.join("online_cache.json").exists(), "被拒时不允许发生任何移动");
        assert!(!dst.join("image_cache").exists(), "被拒时不允许发生任何移动");
        assert!(
            !dir_names(&dst).iter().any(|n| n.contains("aoe2mm-migrating")),
            "被拒时不允许留下临时目录"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn precheck_flags_image_cache_takeover_only_when_source_has_none() {
        let base = temp_dir("pre-adopt");
        let src = base.join("src");
        let dst = base.join("dst");
        // 源：只有 JSON，没有 image_cache（全新安装 / 清过缓存的形态）
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("online_cache.json"), b"src-cache").unwrap();
        // 目标：已有一批图片
        fs::create_dir_all(dst.join("image_cache")).unwrap();
        fs::write(dst.join("image_cache").join("old-1.jpg"), b"old").unwrap();

        let report = inspect(&src, &dst);
        assert!(report.ready, "没有同名条目就该能迁");
        assert!(report.adopt_images, "源无、目标有 → 必须提示接管风险");
        assert_eq!(report.target_only, vec!["image_cache".to_string()]);
        assert!(report.movable.contains(&"online_cache.json".to_string()));

        // 源里也有 image_cache 时：属于冲突，不是接管
        fs::create_dir_all(src.join("image_cache")).unwrap();
        let conflict = inspect(&src, &dst);
        assert!(!conflict.ready);
        assert!(!conflict.adopt_images);
        assert_eq!(conflict.conflicts, vec!["image_cache".to_string()]);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn precheck_never_writes_or_creates_anything() {
        let base = temp_dir("pre-readonly");
        let src = base.join("src");
        seed_source(&src);
        let missing = base.join("missing-target");
        let existing = base.join("existing-target");
        fs::create_dir_all(&existing).unwrap();
        fs::write(existing.join("keep.txt"), b"keep me").unwrap();

        // 目标不存在：预检绝不能把它建出来
        let report = inspect(&src, &missing);
        assert!(report.ready);
        assert!(!missing.exists(), "预检不得创建目标目录");

        // 目标已存在：预检不能写入任何文件（包括可写性探针）
        let report = inspect(&src, &existing);
        assert!(report.ready);
        assert_eq!(dir_names(&existing), vec!["keep.txt".to_string()]);

        // 路径层面的非法输入必须显式报问题，不能当成「没有冲突」
        assert_eq!(
            inspect_raw_target("   ").unwrap_err(),
            "aoe2mm:err:dataDir.targetEmpty"
        );
        assert!(inspect_raw_target("relative\\path")
            .unwrap_err()
            .contains("dataDir.notAbsolute"));
        let as_file = existing.join("keep.txt");
        assert!(inspect_raw_target(&as_file.display().to_string())
            .unwrap_err()
            .contains("dataDir.targetIsFile"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn precheck_blocks_same_and_nested_paths() {
        let base = temp_dir("pre-relation");
        let src = base.join("src");
        seed_source(&src);

        let same = inspect(&src, &src);
        assert!(!same.ready);
        assert!(same
            .problem
            .as_deref()
            .unwrap()
            .contains("dataDir.sameAsCurrent"));

        let inside = inspect(&src, &src.join("nested"));
        assert!(!inside.ready);
        assert!(inside
            .problem
            .as_deref()
            .unwrap()
            .contains("dataDir.nestedWithCurrent"));

        let outer = inspect(&src.join("nested"), &src);
        assert!(!outer.ready);
        assert!(outer
            .problem
            .as_deref()
            .unwrap()
            .contains("dataDir.nestedWithCurrent"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn unrelated_target_data_survives_a_full_migration() {
        let base = temp_dir("unrelated");
        let src = base.join("src");
        let dst = base.join("dst");
        seed_source(&src);
        fs::create_dir_all(dst.join("my-notes")).unwrap();
        fs::write(dst.join("my-notes").join("todo.txt"), b"todo").unwrap();
        fs::write(dst.join("readme.txt"), b"mine").unwrap();

        let plan = plan_migration(&src, &dst).unwrap();
        run_plan(
            &plan,
            &mut |from, to| move_entry(from, to),
            &mut |from, to| move_entry(from, to),
            &mut || Ok(()),
        )
        .unwrap();

        // 迁移成功的条目确实到了新目录、源目录确实清空
        assert_eq!(tree_stat(&dst.join("image_cache")), (1, 3));
        assert_eq!(fs::read(dst.join("online_cache.json")).unwrap(), b"src-cache");
        assert!(!src.join("online_cache.json").exists());
        assert!(!src.join("image_cache").exists());
        // 目标原有无关数据一个都不能少
        assert_eq!(fs::read(dst.join("readme.txt")).unwrap(), b"mine");
        assert_eq!(fs::read(dst.join("my-notes").join("todo.txt")).unwrap(), b"todo");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn settings_save_failure_rolls_back_and_keeps_target_data() {
        let base = temp_dir("settings-fail");
        let src = base.join("src");
        let dst = base.join("dst");
        seed_source(&src);
        fs::create_dir_all(&dst).unwrap();
        fs::write(dst.join("readme.txt"), b"mine").unwrap();

        let plan = plan_migration(&src, &dst).unwrap();
        let err = run_plan(
            &plan,
            &mut |from, to| move_entry(from, to),
            &mut |from, to| move_entry(from, to),
            // 模拟 settings 写盘失败（真实路径的失败点，但不碰用户配置）
            &mut || Err("aoe2mm:err:dataDir.createTargetFailed:{}".to_string()),
        )
        .unwrap_err();

        assert!(err.contains("dataDir.migrateRolledBack"), "{err}");
        assert!(!err.contains("dataDir.migratePartialRollback"), "{err}");
        // 源目录恢复原状
        assert_eq!(fs::read(src.join("online_cache.json")).unwrap(), b"src-cache");
        assert_eq!(fs::read(src.join("session.bin")).unwrap(), b"dpapi");
        assert_eq!(tree_stat(&src.join("image_cache")), (1, 3));
        // 本次迁移产生的目标条目已被撤走
        assert!(!dst.join("online_cache.json").exists());
        assert!(!dst.join("image_cache").exists());
        assert!(!dst.join("session.bin").exists());
        // 目标原来的无关数据完好
        assert_eq!(fs::read(dst.join("readme.txt")).unwrap(), b"mine");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rollback_failure_is_reported_truthfully() {
        let base = temp_dir("rollback-fail");
        let src = base.join("src");
        let dst = base.join("dst");
        seed_source(&src);

        let plan = plan_migration(&src, &dst).unwrap();
        let err = run_plan(
            &plan,
            &mut |from, to| move_entry(from, to),
            // 模拟「回滚 image_cache 时磁盘/权限出问题」
            &mut |now_at, back_to| {
                if now_at.file_name().and_then(|n| n.to_str()) == Some("image_cache") {
                    Err("locked".to_string())
                } else {
                    move_entry(now_at, back_to)
                }
            },
            &mut || Err("save failed".to_string()),
        )
        .unwrap_err();

        // 不能谎报「已回滚」：必须走部分回滚的错误码，并点出仍留在新目录的条目
        assert!(err.contains("dataDir.migratePartialRollback"), "{err}");
        assert!(err.contains("image_cache"), "{err}");
        assert!(
            dst.join("image_cache").join("1.jpg").exists(),
            "报告说还留在新目录，就必须真的还在"
        );
        // 其它条目已经搬回去了
        assert_eq!(fs::read(src.join("online_cache.json")).unwrap(), b"src-cache");
        assert_eq!(fs::read(src.join("session.bin")).unwrap(), b"dpapi");

        let _ = fs::remove_dir_all(&base);
    }

    /// 单卷机器造不出 `ERROR_NOT_SAME_DEVICE`，所以直接测跨卷分支函数本身
    /// （`move_entry` 的 rename 失败分支调用的就是它）。
    #[test]
    fn copy_path_cleans_only_its_own_residue() {
        let base = temp_dir("residue");
        let src = base.join("src");
        let dst = base.join("dst");
        fs::create_dir_all(src.join("image_cache")).unwrap();
        fs::write(src.join("image_cache").join("1.jpg"), b"jjj").unwrap();
        fs::create_dir_all(&dst).unwrap();
        // 上次迁移崩在复制中途留下的半成品
        let stale = dst.join(".image_cache.aoe2mm-migrating");
        fs::create_dir_all(&stale).unwrap();
        fs::write(stale.join("half.jpg"), b"half").unwrap();
        // 只差一个前导点：这是用户的目录，绝不能被当成残留删掉
        let lookalike = dst.join("image_cache.aoe2mm-migrating");
        fs::create_dir_all(&lookalike).unwrap();
        fs::write(lookalike.join("keep.txt"), b"keep").unwrap();

        move_entry_by_copy(&src.join("image_cache"), &dst.join("image_cache")).unwrap();

        assert_eq!(tree_stat(&dst.join("image_cache")), (1, 3));
        assert_eq!(
            fs::read(dst.join("image_cache").join("1.jpg")).unwrap(),
            b"jjj"
        );
        assert!(!stale.exists(), "本次迁移机制的残留必须被清掉");
        assert!(lookalike.is_dir(), "正式名之外的目录不得被删");
        assert_eq!(fs::read(lookalike.join("keep.txt")).unwrap(), b"keep");
        assert!(!src.join("image_cache").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn empty_source_plans_nothing_and_still_succeeds() {
        let base = temp_dir("empty-src");
        let src = base.join("src");
        let dst = base.join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();

        let plan = plan_migration(&src, &dst).unwrap();
        assert!(plan.items.is_empty());
        run_plan(
            &plan,
            &mut |from, to| move_entry(from, to),
            &mut |from, to| move_entry(from, to),
            &mut || Ok(()),
        )
        .unwrap();
        assert!(dir_names(&dst).is_empty());

        let _ = fs::remove_dir_all(&base);
    }

    // ---------------- R238-C：目标已有条目的分类（迁移后会被接管） ----------------

    /// 分类必须与白名单同表、名字不重复、每项都显式给了类别。
    /// 这是「新增/删除白名单条目后分类漂移」的守门测试：
    /// 改表就得同步改这张期望表，改不动就说明有人漏了分类。
    #[test]
    fn movable_table_names_are_unique_and_fully_classified() {
        let mut names: Vec<&str> = MOVABLE.iter().map(|(name, _)| *name).collect();
        let count = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), count, "白名单里不能有重名条目");

        let expected: Vec<(&str, TargetOnlyKind)> = vec![
            ("image_cache", TargetOnlyKind::Cache),
            ("backups", TargetOnlyKind::Backup),
            ("online_cache.json", TargetOnlyKind::Cache),
            ("online_index.json", TargetOnlyKind::Cache),
            ("translation_cache.json", TargetOnlyKind::Cache),
            ("online_titles_zh.json", TargetOnlyKind::Cache),
            ("translate_config.json", TargetOnlyKind::Config),
            ("mod_metadata.json", TargetOnlyKind::Config),
            ("user_data.json", TargetOnlyKind::UserData),
            ("presets.json", TargetOnlyKind::UserData),
            ("download_queue.json", TargetOnlyKind::RunState),
            ("session.bin", TargetOnlyKind::Config),
        ];
        assert_eq!(
            MOVABLE,
            expected.as_slice(),
            "白名单与分类表必须一处定义、一处核对"
        );
        // 12 项一个都不能少：漏项会让迁移静默丢数据
        assert_eq!(MOVABLE.len(), 12);
    }

    /// 目标已有条目必须带上分类返回，且与 `target_only` 名字顺序一致。
    #[test]
    fn precheck_classifies_every_target_only_entry() {
        let base = temp_dir("pre-kinds");
        let src = base.join("src");
        let dst = base.join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("session.bin"), b"dpapi").unwrap(); // 源有 → 迁移，不进 target_only
        fs::create_dir_all(dst.join("image_cache")).unwrap();
        fs::create_dir_all(dst.join("backups")).unwrap();
        fs::write(dst.join("user_data.json"), b"{\"fav\":1}").unwrap();
        fs::write(dst.join("presets.json"), b"[]").unwrap();
        fs::write(dst.join("download_queue.json"), b"{}").unwrap();
        fs::write(dst.join("online_cache.json"), b"{}").unwrap();
        fs::write(dst.join("mod_metadata.json"), b"{}").unwrap();

        let report = inspect(&src, &dst);
        assert!(report.ready, "没有同名条目，必须可迁");
        assert_eq!(
            report.target_only,
            vec![
                "image_cache".to_string(),
                "backups".to_string(),
                "online_cache.json".to_string(),
                "mod_metadata.json".to_string(),
                "user_data.json".to_string(),
                "presets.json".to_string(),
                "download_queue.json".to_string(),
            ],
            "target_only 必须保持白名单顺序"
        );
        // 带分类镜像：名字顺序一致，类别来自同一张表
        assert_eq!(report.target_only_items.len(), report.target_only.len());
        for (item, name) in report.target_only_items.iter().zip(&report.target_only) {
            assert_eq!(&item.name, name, "两个字段必须是同一批条目的两种视图");
        }
        let kind_of = |name: &str| {
            report
                .target_only_items
                .iter()
                .find(|i| i.name == name)
                .map(|i| i.kind)
                .unwrap_or_else(|| panic!("{name} 缺少分类"))
        };
        assert_eq!(kind_of("image_cache"), TargetOnlyKind::Cache);
        assert_eq!(kind_of("backups"), TargetOnlyKind::Backup);
        assert_eq!(kind_of("online_cache.json"), TargetOnlyKind::Cache);
        assert_eq!(kind_of("user_data.json"), TargetOnlyKind::UserData);
        assert_eq!(kind_of("presets.json"), TargetOnlyKind::UserData);
        assert_eq!(kind_of("download_queue.json"), TargetOnlyKind::RunState);
        assert_eq!(kind_of("mod_metadata.json"), TargetOnlyKind::Config);
        // 源里也有的条目属于迁移计划，绝不能同时出现在 target_only 里
        assert!(report.movable.contains(&"session.bin".to_string()));
        assert!(!report.target_only.contains(&"session.bin".to_string()));
        assert!(report.adopt_images, "源无 image_cache、目标有 → 必须提示接管");

        let _ = fs::remove_dir_all(&base);
    }

    /// 分类只影响展示，绝不能反过来影响迁移判定：
    /// 目标有一堆「用户数据」类文件，只要源里没有同名条目，迁移照旧允许。
    #[test]
    fn classification_does_not_change_migration_decisions() {
        let base = temp_dir("kind-no-effect");
        let src = base.join("src");
        let dst = base.join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("online_cache.json"), b"src-cache").unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(dst.join("presets.json"), b"[\"dst-preset\"]").unwrap();
        fs::write(dst.join("user_data.json"), b"{\"fav\":\"dst\"}").unwrap();

        let report = inspect(&src, &dst);
        assert!(report.ready, "没有同名冲突就不能因为分类而拒绝");
        assert!(report.conflicts.is_empty());

        let plan = plan_migration(&src, &dst).unwrap();
        run_plan(
            &plan,
            &mut |from, to| move_entry(from, to),
            &mut |from, to| move_entry(from, to),
            &mut || Ok(()),
        )
        .unwrap();
        // 迁移成功，且目标原有的用户数据一个字节都没动
        assert_eq!(fs::read(dst.join("online_cache.json")).unwrap(), b"src-cache");
        assert_eq!(fs::read(dst.join("presets.json")).unwrap(), b"[\"dst-preset\"]");
        assert_eq!(fs::read(dst.join("user_data.json")).unwrap(), b"{\"fav\":\"dst\"}");

        let _ = fs::remove_dir_all(&base);
    }

    // ---------------- R242：统一写入门禁 ----------------

    /// 确定性等待：轮询共享状态直到满足条件。不使用 sleep 排序，
    /// 只等「对端已经把自己的状态写进门禁」这个可观测事实。
    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..20_000 {
            if done() {
                return;
            }
            std::thread::yield_now();
        }
        panic!("等待超时：{what}");
    }

    /// 迁移等已有写入：业务写入持共享保护时，迁移不得进入文件搬运阶段。
    #[test]
    fn migration_waits_for_writers_already_inside() {
        let writer = write_guard();
        assert_eq!(gate_snapshot(), (false, 1));

        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (granted_tx, granted_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            let _gate = migrate_guard();
            granted_tx.send(()).unwrap();
        });

        started_rx.recv().unwrap();
        // 迁移线程已申请独占（migrating = true），但必须卡在 writers > 0
        wait_until("迁移申请独占", || gate_snapshot().0);
        assert_eq!(gate_snapshot(), (true, 1), "迁移不得在写入未结束时拿到独占");
        assert!(granted_rx.try_recv().is_err(), "写入没结束，迁移不该已经拿到门禁");

        drop(writer);
        granted_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("写入释放后迁移必须立刻拿到独占");
        handle.join().unwrap();
        wait_until("迁移释放门禁", || gate_snapshot() == (false, 0));
    }

    /// 迁移期间阻止新写入；迁移成功释放后写入恢复。
    #[test]
    fn migration_blocks_new_writers_until_released() {
        let gate = migrate_guard();
        assert_eq!(gate_snapshot(), (true, 0));

        let (attempt_tx, attempt_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            attempt_tx.send(()).unwrap();
            let _gate = write_guard();
            // 拿到共享保护时迁移必须已经退出
            assert!(!gate_snapshot().0, "迁移期间写入不得进入保护区");
            done_tx.send(()).unwrap();
        });

        attempt_rx.recv().unwrap();
        assert!(
            done_rx.recv_timeout(std::time::Duration::from_millis(200)).is_err(),
            "迁移持独占期间，新写入必须被挡住"
        );
        assert_eq!(gate_snapshot(), (true, 0));

        drop(gate);
        done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("迁移释放后写入必须恢复");
        handle.join().unwrap();
        wait_until("写入释放", || gate_snapshot() == (false, 0));
    }

    /// 迁移失败（回滚完成后）也要释放门禁：用 panic 模拟最坏的提前返回。
    #[test]
    fn failed_migration_still_releases_the_gate() {
        let outcome = std::panic::catch_unwind(|| {
            let _gate = migrate_guard();
            panic!("模拟迁移中途失败");
        });
        assert!(outcome.is_err(), "测试自身的 panic 必须被捕获");
        assert_eq!(gate_snapshot(), (false, 0), "失败路径不得把门禁永久锁死");

        let _gate = write_guard();
        assert_eq!(gate_snapshot(), (false, 1), "失败后写入必须恢复正常");
    }

    /// 回滚失败也如实返回错误，且门禁不残留。
    #[test]
    fn rollback_failure_keeps_gate_reusable() {
        let base = temp_dir("gate-rollback-failed");
        let src = base.join("src");
        fs::create_dir_all(&src).unwrap();
        // 两个条目：第一个搬成功、第二个失败 → 才会真的进入回滚
        fs::write(src.join("online_cache.json"), b"cache").unwrap();
        fs::write(src.join("download_queue.json"), b"queue").unwrap();
        let dst = base.join("dst");
        fs::create_dir_all(&dst).unwrap();
        let plan = plan_migration(&src, &dst).unwrap();
        assert_eq!(plan.items.len(), 2);

        let _gate = migrate_guard();
        let mut calls = 0;
        let err = run_plan(
            &plan,
            &mut |from, to| {
                calls += 1;
                if calls == 1 {
                    move_entry(from, to)
                } else {
                    Err("第二条移动失败".to_string())
                }
            },
            &mut |_, _| Err("回滚也失败".to_string()),
            &mut || Ok(()),
        )
        .expect_err("必须如实返回失败");
        assert!(err.contains("回滚也失败"), "回滚失败必须出现在错误里：{err}");
        drop(_gate);

        assert_eq!(gate_snapshot(), (false, 0));
        let _writer = write_guard();
        assert_eq!(gate_snapshot(), (false, 1));
        let _ = fs::remove_dir_all(&base);
    }

    /// 同一线程可重入：嵌套不会重复计数，也不会自锁。
    #[test]
    fn write_guard_is_reentrant_in_one_thread() {
        let outer = write_guard();
        assert_eq!(gate_snapshot(), (false, 1));
        {
            let _inner = write_guard();
            assert_eq!(gate_snapshot(), (false, 1), "嵌套只算一次共享保护");
        }
        assert_eq!(gate_snapshot(), (false, 1), "内层释放后外层仍然持有");
        drop(outer);
        assert_eq!(gate_snapshot(), (false, 0));
    }

    /// 迁移线程自己持着写入保护时申请独占：必须**立刻失败**（panic），
    /// 不能变成「等自己」的静默卡死；release 构建同样生效（用 `assert!` 不是 `debug_assert!`）。
    #[test]
    fn migrate_guard_refuses_to_wait_for_itself() {
        let writer = write_guard();
        let outcome = std::panic::catch_unwind(|| {
            let _gate = migrate_guard();
        });
        assert!(outcome.is_err(), "持有写入保护时申请独占必须被拒绝");
        drop(writer);
        assert_eq!(gate_snapshot(), (false, 0), "被拒绝后门禁不能被弄脏");
        // 拒绝之后迁移仍然可以用（拒绝路径没有留下 migrating）
        let gate = migrate_guard();
        assert_eq!(gate_snapshot(), (true, 0));
        drop(gate);
        assert_eq!(gate_snapshot(), (false, 0));
    }

    /// 并发：多写入线程与迁移线程竞争，任何时刻都不会出现「写入与迁移同时在保护区」。
    #[test]
    fn concurrent_writers_and_migration_never_overlap() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;

        let overlap = Arc::new(AtomicBool::new(false));
        // 「迁移正在独占区内」：由迁移线程在拿到独占后置位、释放前置回。
        // 注意不能用 `migrating` 判断重叠——它表示「已申请」，允许短暂地与
        // 已在保护区内的写入共存（迁移正在等它们跑完）。
        let in_migration = Arc::new(AtomicBool::new(false));
        let writer_loops = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();

        for _ in 0..4 {
            let overlap = Arc::clone(&overlap);
            let in_migration = Arc::clone(&in_migration);
            let writer_loops = Arc::clone(&writer_loops);
            handles.push(std::thread::spawn(move || {
                for _ in 0..200 {
                    let _gate = write_guard();
                    // 能拿到共享保护 ⇒ 迁移此刻不可能在独占区内
                    if in_migration.load(Ordering::SeqCst) {
                        overlap.store(true, Ordering::SeqCst);
                    }
                    writer_loops.fetch_add(1, Ordering::SeqCst);
                }
            }));
        }

        let migrator = std::thread::spawn({
            let in_migration = Arc::clone(&in_migration);
            move || {
                for _ in 0..40 {
                    let gate = migrate_guard();
                    assert_eq!(gate_snapshot().1, 0, "独占期间共享计数必须为 0");
                    in_migration.store(true, Ordering::SeqCst);
                    in_migration.store(false, Ordering::SeqCst);
                    drop(gate);
                }
            }
        });

        for handle in handles {
            handle.join().unwrap();
        }
        migrator.join().unwrap();

        assert!(!overlap.load(Ordering::SeqCst), "写入不得与迁移同时进入保护区");
        assert_eq!(writer_loops.load(Ordering::SeqCst), 800);
        assert_eq!(gate_snapshot(), (false, 0));
    }

    /// 锁顺序：先门禁后模块锁（模拟 PRESETS_IO_LOCK / METADATA_IO_LOCK）不会自锁。
    #[test]
    fn gate_then_module_lock_does_not_deadlock() {
        use std::sync::{Arc, Mutex};

        let module_lock = Arc::new(Mutex::new(0usize));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let module_lock = Arc::clone(&module_lock);
            handles.push(std::thread::spawn(move || {
                for _ in 0..100 {
                    let _gate = write_guard();
                    let mut value = module_lock.lock().unwrap();
                    *value += 1;
                }
            }));
        }
        for handle in handles {
            handle.join().expect("门禁 → 模块锁的顺序不得死锁");
        }
        assert_eq!(*module_lock.lock().unwrap(), 400);
        assert_eq!(gate_snapshot(), (false, 0));
    }
}
