//! 模组预设与批量恢复（v0.3）。
//!
//! 设计约束（已实测确认）：
//! 1. 预设只存软件自己的配置目录（`%APPDATA%\com.aoe2.modmanager\presets.json`），绝不写游戏目录。
//! 2. 恢复时**只**把 `mod-status.json` 里匹配记录的 `Enabled` 改成 `true`：
//!    `CheckSum` / `LastUpdate` / `Priority` / `Unsub` 以及任何未知字段一律原样透传。
//!    `CheckSum` 是游戏对本地内容的指纹，我们不动文件也不动它，因此不存在“校验和不匹配”。
//! 3. 写前必须：检测游戏进程 → 备份原文件 → 原子替换 → 回读校验；校验失败自动回滚。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::atomic::{self, Stage};
use crate::user_err;

use crate::scan::{detect_data_mod, now_ms, normalize_key};

pub const FILE_NAME: &str = "presets.json";
const BACKUP_DIR: &str = "backups";
const MAX_NAME_LEN: usize = 40;
pub const STATUS_FILE: &str = "mod-status.json";

/// 串行化 presets.json 的「读 → 改 → 写」。
///
/// 保存预设与删除预设都是整份载入再整份写回，两个入口并发时后写者会覆盖前写者。
/// 锁只覆盖本模块的写入路径，不跨模块、不覆盖迁移与状态写入，避免变成全局锁。
static PRESETS_IO_LOCK: Mutex<()> = Mutex::new(());

// ---------------- 测试用的备份损坏注入 ----------------
//
// 用 thread-local：只影响当前测试线程与它自己的临时目录，
// 不会碰到真实 presets.json 或真实备份。

#[cfg(test)]
thread_local! {
    static CORRUPT_BACKUP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 让下一次备份在校验前被篡改成「同长度不同内容」
#[cfg(test)]
fn corrupt_backup_for_tests() {
    CORRUPT_BACKUP.with(|flag| flag.set(true));
}

#[cfg(test)]
fn take_corrupt_backup_for_tests() -> bool {
    CORRUPT_BACKUP.with(|flag| flag.replace(false))
}

#[cfg(not(test))]
fn take_corrupt_backup_for_tests() -> bool {
    false
}

// ---------------- 数据结构 ----------------

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PresetItem {
    /// 文件夹名里的 Workshop ID（本地模组可能没有）
    #[serde(default)]
    pub workshop_id: Option<u64>,
    /// mod-status.json 的 Path（形如 `subscribed//20505_xxx`）。
    /// WorkshopID 缺失或为 0 时用它精确匹配，避免按名字猜。
    pub path: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub priority: Option<i64>,
    /// "local" | "subscribed"
    #[serde(default)]
    pub kind: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub items: Vec<PresetItem>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Store {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub presets: Vec<Preset>,
}

fn default_version() -> u32 {
    1
}

impl Default for Store {
    fn default() -> Self {
        Self { version: default_version(), presets: Vec::new() }
    }
}

/// 应用预设后的真实结果（前端据此逐项汇报，绝不四舍五入成“全部成功”）
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ApplyReport {
    pub status_path: String,
    pub backup_path: Option<String>,
    /// 预设里记录的模组数
    pub requested: usize,
    /// 本次真正由 false 改成 true 的模组数
    pub restored: usize,
    /// 本次被覆盖式禁用（true → false，且不在预设中）的模组数
    pub disabled: usize,
    /// 预设里本来就已经启用的模组数
    pub already_enabled: usize,
    /// 回读校验后整个 mod-status.json 里 Enabled=true 的总数
    pub total_enabled_after: usize,
    /// 预设里有、但 mod-status.json 里找不到对应记录的条目
    pub not_in_status: Vec<PresetItem>,
    /// 预设里有多个数据模组时，被强制跳过的数量（游戏同一时间只能加载一个 .dat）
    pub skipped_data_mods: usize,
    /// 被跳过的数据模组标题（给用户看清楚跳过了谁）
    pub skipped_data_mod_titles: Vec<String>,
    /// 是否真的写了文件（全部已启用时不会写）
    pub wrote: bool,
    pub message: String,
}

// ---------------- 路径 ----------------

pub fn path_for(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    // v1.x：跟随「数据与缓存总目录」（未自定义时即 %APPDATA%\<bundleId>）
    crate::data_root(app).map(|dir| dir.join(FILE_NAME))
}

pub fn backups_dir_for(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    crate::data_root(app).map(|dir| dir.join(BACKUP_DIR))
}

// ---------------- 预设读写 ----------------

pub fn load(path: &Path) -> Store {
    let Ok(bytes) = fs::read(path) else { return Store::default() };
    let stripped = strip_bom(&bytes);
    match serde_json::from_slice::<Store>(stripped) {
        Ok(store) => store,
        Err(e) => {
            // 读取侧保持宽容（界面先按空列表显示），但写入侧会拒绝覆盖损坏文件
            log::warn!(
                target: "presets",
                "presets.json 解析失败（{}）：{e}；读取按空列表处理，保存时会拒绝覆盖",
                path.display()
            );
            Store::default()
        }
    }
}

pub fn load_for_app(app: &tauri::AppHandle) -> Store {
    match path_for(app) {
        Ok(path) => load(&path),
        Err(e) => {
            log::warn!(target: "presets", "{e}");
            Store::default()
        }
    }
}

/// 预设备份目录：与 `presets.json` 同根（`<数据根>/backups`）。
/// 直接从文件路径推导而不再查一次 AppHandle，保证「保存」与「预检」永远指向同一处。
fn backup_dir_of(path: &Path) -> PathBuf {
    match path.parent() {
        Some(dir) => dir.join(BACKUP_DIR),
        None => PathBuf::from(BACKUP_DIR),
    }
}

/// 写前读一次：区分「文件不存在 / 空文件（首次创建）」与「文件存在但解析不了（损坏）」。
///
/// 损坏时返回 Err：绝不允许把损坏文件当成空 Store 再整份覆盖——
/// 那样用户原有的全部预设会在一次普通保存里静默消失。
fn load_before_write(path: &Path) -> Result<Store, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Store::default()),
        Err(e) => {
            return Err(user_err(
                "preset.corrupt",
                json!({ "path": path.display().to_string(), "error": e.to_string() }),
            ))
        }
    };
    let stripped = strip_bom(&bytes);
    if stripped.iter().all(|b| b.is_ascii_whitespace()) {
        // 0 字节 / 纯空白：没有任何内容会丢，按空 Store 继续
        return Ok(Store::default());
    }
    serde_json::from_slice::<Store>(stripped).map_err(|e| {
        user_err(
            "preset.corrupt",
            json!({ "path": path.display().to_string(), "error": e.to_string() }),
        )
    })
}

/// 写前备份：完整复制原始字节（不解析、不重新序列化），失败即中止本次保存。
///
/// 命名 `presets-<ms>.json`（同毫秒重复时追加 `-<n>`）：
/// - 与 `user_data-*.json`、`mod-status-*.json` 前缀都不同，
///   不会被 `user_data` 的 20 份清理规则误删；
/// - 只新建，绝不删除或覆盖已有备份。
///
/// 完整性：先读出原始字节 → 原样落盘 → **再读回逐字节比对**。
/// 只比长度不够——同长度不同内容（截断后又补齐、磁盘坏块、被其他进程改写）
/// 都会被长度校验放过，等于拿一份坏备份去换掉好文件。
fn backup_before_write(path: &Path, backup_dir: &Path) -> Result<Option<PathBuf>, String> {
    if !path.is_file() {
        // 首次创建：没有原文件，不伪造备份
        return Ok(None);
    }
    // R242：备份写进数据根 backups\；调用方（save）已持门禁时靠 thread-local 重入
    let _gate = crate::data_dir::write_guard();
    fs::create_dir_all(backup_dir).map_err(|e| {
        user_err(
            "preset.backupDirCreateFailed",
            json!({ "path": backup_dir.display().to_string(), "error": e.to_string() }),
        )
    })?;

    // 只读一次：备份内容 = 本次校验基准，避免「复制时读一份、校验时再读另一份」
    let original = fs::read(path).map_err(|e| {
        user_err(
            "preset.corrupt",
            json!({ "path": path.display().to_string(), "error": e.to_string() }),
        )
    })?;

    let ms = now_ms();
    let mut target = backup_dir.join(format!("presets-{ms}.json"));
    let mut suffix = 1;
    while target.exists() {
        target = backup_dir.join(format!("presets-{ms}-{suffix}.json"));
        suffix += 1;
    }
    if let Err(e) = fs::write(&target, &original) {
        let _ = fs::remove_file(&target);
        return Err(user_err(
            "preset.backupWriteFailed",
            json!({ "path": target.display().to_string(), "error": e.to_string() }),
        ));
    }

    let mut written = match fs::read(&target) {
        Ok(bytes) => bytes,
        Err(e) => {
            let _ = fs::remove_file(&target);
            return Err(user_err(
                "preset.backupWriteFailed",
                json!({ "path": target.display().to_string(), "error": e.to_string() }),
            ));
        }
    };
    if take_corrupt_backup_for_tests() && !written.is_empty() {
        // 测试注入：模拟「长度相同、内容不同」的坏备份
        written[0] ^= 0xFF;
    }
    if written != original {
        let _ = fs::remove_file(&target);
        return Err(user_err(
            "preset.backupVerifyFailed",
            json!({
                "path": target.display().to_string(),
                "expected": original.len(),
                "actual": written.len(),
            }),
        ));
    }
    Ok(Some(target))
}

/// 保存 presets.json：**损坏拒绝 → 写前备份 → 原子替换**（R239）。
///
/// 顺序刻意如此：
/// 1. 原文件不可解析直接报错，一个字节都不动（保护迁移后目标目录里已有的预设）；
/// 2. 原文件存在则先把原始字节复制进 `backups/presets-*.json`，备份失败即中止；
/// 3. 最后才是「临时文件 → fsync → rename」，失败时原文件与备份都保留。
pub fn save(path: &Path, store: &Store) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| user_err("preset.createDirFailed", json!({ "path": parent.display().to_string(), "error": e.to_string() })))?;
    }

    load_before_write(path)?;

    let backup_dir = backup_dir_of(path);
    let backup = backup_before_write(path, &backup_dir)?;

    let text = serde_json::to_string_pretty(store)
        .map_err(|e| user_err("preset.serializeFailed", json!({ "error": e.to_string() })))?;

    atomic::write_bytes(path, text.as_bytes(), "aoe2mm").map_err(|e| match e.stage {
        Stage::Rename => user_err(
            "preset.saveReplaceFailed",
            json!({
                "path": path.display().to_string(),
                "backup": backup
                    .as_ref()
                    .map(|b| b.display().to_string())
                    .unwrap_or_else(|| "-".to_string()),
                "error": e.to_string(),
            }),
        ),
        _ => user_err(
            "preset.saveTmpFailed",
            json!({ "path": path.display().to_string(), "error": e.to_string() }),
        ),
    })?;

    match &backup {
        Some(backup) => log::info!(
            target: "presets",
            "已写入 {}（写前备份：{}）",
            path.display(),
            backup.display()
        ),
        None => log::info!(target: "presets", "已创建 {}", path.display()),
    }
    Ok(())
}

/// 按 Path 去重（同名路径只保留第一条），并丢掉连 Path 都没有的条目
fn clean_items(items: Vec<PresetItem>) -> Vec<PresetItem> {
    let mut out: Vec<PresetItem> = Vec::new();
    for mut item in items {
        // WorkshopID=0 代表本地模组，归一化为 None，避免下游误匹配
        if item.workshop_id == Some(0) {
            item.workshop_id = None;
        }
        if item.path.trim().is_empty() && item.workshop_id.is_none() {
            continue;
        }
        let key = normalize_key(&item.path);
        if out.iter().any(|existing| normalize_key(&existing.path) == key) {
            continue;
        }
        out.push(item);
    }
    out
}

/// 保存 / 覆盖同名预设（纯函数，便于测试）
pub fn upsert(store: &mut Store, name: &str, items: Vec<PresetItem>) -> Result<Preset, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(user_err("preset.nameEmpty", json!({})));
    }
    if name.chars().count() > MAX_NAME_LEN {
        return Err(user_err("preset.nameTooLong", json!({ "max": MAX_NAME_LEN })));
    }
    let items = clean_items(items);
    if items.is_empty() {
        return Err(user_err("preset.noItemsToSave", json!({})));
    }

    let ms = now_ms();
    let preset = match store
        .presets
        .iter()
        .position(|p| p.name.eq_ignore_ascii_case(name))
    {
        Some(index) => {
            let preset = &mut store.presets[index];
            preset.name = name.to_string();
            preset.items = items;
            preset.updated_at_ms = ms;
            preset.clone()
        }
        None => {
            let mut id = format!("p{ms}");
            while store.presets.iter().any(|p| p.id == id) {
                id.push('x');
            }
            let preset = Preset {
                id,
                name: name.to_string(),
                created_at_ms: ms,
                updated_at_ms: ms,
                items,
            };
            store.presets.push(preset.clone());
            preset
        }
    };
    store.presets.sort_by_key(|p| p.created_at_ms);
    Ok(preset)
}

pub fn delete(store: &mut Store, id: &str) -> Result<(), String> {
    let before = store.presets.len();
    store.presets.retain(|p| p.id != id);
    if store.presets.len() == before {
        return Err(user_err("preset.notFound", json!({})));
    }
    Ok(())
}

pub fn upsert_for_app(
    app: &tauri::AppHandle,
    name: &str,
    items: Vec<PresetItem>,
) -> Result<Preset, String> {
    // R242：门禁先于路径解析与 PRESETS_IO_LOCK（顺序：门禁 → 模块锁）
    let _gate = crate::data_dir::write_guard();
    let path = path_for(app)?;
    let _guard = PRESETS_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load(&path);
    let preset = upsert(&mut store, name, items)?;
    save(&path, &store)?;
    log::info!(target: "presets", "已保存预设 {}（{} 个模组）-> {}", preset.name, preset.items.len(), path.display());
    Ok(preset)
}

pub fn delete_for_app(app: &tauri::AppHandle, id: &str) -> Result<Store, String> {
    let _gate = crate::data_dir::write_guard();
    let path = path_for(app)?;
    let _guard = PRESETS_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load(&path);
    delete(&mut store, id)?;
    save(&path, &store)?;
    log::info!(target: "presets", "已删除预设 {id}");
    Ok(store)
}

/// 应用预设：读设置里的根目录 → 定位 mod-status.json → 安全写入
pub fn apply_for_app(app: &tauri::AppHandle, id: &str) -> Result<ApplyReport, String> {
    let store = load_for_app(app);
    let preset = store
        .presets
        .iter()
        .find(|p| p.id == id)
        .ok_or_else(|| user_err("preset.notFound", json!({})))?;
    let root = crate::settings::load_for_app(app)
        .mod_root
        .filter(|r| !r.trim().is_empty())
        .ok_or_else(|| user_err("preset.modRootNotSet", json!({})))?;

    let status_path = PathBuf::from(&root).join(STATUS_FILE);
    let backup_dir = backups_dir_for(app)?;
    let report = apply_items(&status_path, &backup_dir, &preset.items, false)?;
    log::info!(
        target: "presets",
        "应用预设 {}：请求 {} / 恢复 {} / 原本已启用 {} / 备份 {:?}",
        preset.name,
        report.requested,
        report.restored,
        report.already_enabled,
        report.backup_path
    );
    Ok(report)
}

fn as_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_i64().and_then(|i| u64::try_from(i).ok()))
        .or_else(|| value.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
}

// ---------------- mod-status.json 安全写入（公共层：预设 / 单条勾选 / 安装登记共用） ----------------

/// 记录选择器：WorkshopID 优先，Path 兜底（本地模组的 WorkshopID 常为 0）
pub struct ModSelector {
    pub workshop_id: Option<u64>,
    pub path: String,
}

/// 一条记录是否命中（双路匹配：Path 归一化后相等 优先，其次 WorkshopID 相等）。
///
/// Path 优先：local 模组的 WorkshopID 为 0，而旧记录可能仍带着真实 ID，
/// 先比 Path 才不会误碰其它记录。
fn matches_parts(record: &Value, workshop_id: Option<u64>, path: &str) -> bool {
    let record_path = record
        .get("Path")
        .and_then(|p| p.as_str())
        .map(normalize_key)
        .unwrap_or_default();
    if !path.trim().is_empty() && !record_path.is_empty() && normalize_key(path) == record_path {
        return true;
    }
    // WorkshopID=0 代表本地模组，禁止用 ID 匹配（否则会批量命中所有本地模组）
    if let (Some(a), Some(b)) = (workshop_id, record.get("WorkshopID").and_then(as_u64)) {
        if a != 0 && a == b {
            return true;
        }
    }
    false
}

fn matches(record: &Value, sel: &ModSelector) -> bool {
    matches_parts(record, sel.workshop_id, &sel.path)
}

fn mods_array_mut(root: &mut Value) -> Result<&mut Vec<Value>, String> {
    root.get_mut("Mods")
        .and_then(|m| m.as_array_mut())
        .ok_or_else(|| {
            "mod-status.json 缺少 Mods 数组，结构无法识别，已中止（未修改任何内容）".to_string()
        })
}

/// 一次安全写入的结果（不含业务字段）
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct StatusOutcome {
    pub status_path: String,
    pub backup_path: Option<String>,
    pub total_enabled_after: usize,
    pub wrote: bool,
}

pub(crate) fn ensure_game_closed(skip_process_check: bool) -> Result<(), String> {
    if skip_process_check {
        return Ok(());
    }
    if let Some(exe) = game_process_running() {
        return Err(user_err("preset.gameRunning", json!({ "exe": exe })));
    }
    Ok(())
}

fn read_status(status_path: &Path) -> Result<(Vec<u8>, Value), String> {
    let raw = match fs::read(status_path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(user_err(
                "preset.statusNotFound",
                json!({ "path": status_path.display().to_string() }),
            ))
        }
        Err(e) => return Err(user_err(
            "preset.statusReadFailed",
            json!({ "path": status_path.display().to_string(), "error": e.to_string() }),
        )),
    };
    let root: Value = serde_json::from_slice(strip_bom(&raw))
        .map_err(|e| user_err("preset.statusInvalidJson", json!({ "error": e.to_string() })))?;
    Ok((raw, root))
}

/// 备份原始字节 → 原子替换 → 回读并与内存中的值全等比对，不一致自动回滚
fn commit_status(
    status_path: &Path,
    backup_dir: &Path,
    raw: &[u8],
    root: &Value,
) -> Result<PathBuf, String> {
    // R242：备份落在数据根的 backups\ 下，属于数据根写入。
    // 这里是所有 mod-status 备份的唯一落点，门禁放在叶子层可以一次覆盖
    // set_enabled / batch / reorder / apply / register 等全部调用方。
    let _gate = crate::data_dir::write_guard();
    fs::create_dir_all(backup_dir).map_err(|e| {
        user_err(
            "preset.backupDirCreateFailed",
            json!({ "path": backup_dir.display().to_string(), "error": e.to_string() }),
        )
    })?;
    let ms = now_ms();
    let mut backup_path = backup_dir.join(format!("mod-status-{ms}.json"));
    let mut suffix = 1;
    while backup_path.exists() {
        backup_path = backup_dir.join(format!("mod-status-{ms}-{suffix}.json"));
        suffix += 1;
    }
    fs::write(&backup_path, raw).map_err(|e| {
        user_err(
            "preset.backupWriteFailed",
            json!({ "path": backup_path.display().to_string(), "error": e.to_string() }),
        )
    })?;
    let backup_len = fs::metadata(&backup_path).map(|m| m.len()).unwrap_or(0);
    if backup_len != raw.len() as u64 {
        return Err(user_err(
            "preset.backupSizeMismatch",
            json!({ "expected": raw.len(), "actual": backup_len }),
        ));
    }

    let text =
        serde_json::to_string(root).map_err(|e| user_err("preset.statusSerializeFailed", json!({ "error": e.to_string() })))?;
    let tmp_path = status_path.with_file_name(format!("{STATUS_FILE}.aoe2mm-{ms}.tmp"));
    if let Err(e) = fs::write(&tmp_path, text.as_bytes()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(user_err(
            "preset.tmpWriteFailed",
            json!({ "backup": backup_path.display().to_string(), "error": e.to_string() }),
        ));
    }
    if let Err(e) = fs::rename(&tmp_path, status_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(user_err(
            "preset.renameFailed",
            json!({ "backup": backup_path.display().to_string(), "error": e.to_string() }),
        ));
    }

    let verified = fs::read(status_path)
        .map_err(|e| {
            user_err(
                "preset.rereadFailed",
                json!({ "backup": backup_path.display().to_string(), "error": e.to_string() }),
            )
        })
        .and_then(|bytes| {
            serde_json::from_slice::<Value>(strip_bom(&bytes))
                .map_err(|e| user_err("preset.rereadParseFailed", json!({ "error": e.to_string() })))
        });

    match verified {
        // 全等校验：追加记录、修正 Path 这类结构性改动同样能被覆盖
        Ok(after) if after == *root => Ok(backup_path),
        Ok(_) => {
            let _ = fs::write(status_path, raw);
            Err(user_err(
                "preset.verifyFailed",
                json!({ "backup": backup_path.display().to_string() }),
            ))
        }
        Err(e) => {
            let _ = fs::write(status_path, raw);
            Err(user_err(
                "preset.verifyErrorRolledBack",
                json!({ "error": e, "backup": backup_path.display().to_string() }),
            ))
        }
    }
}

/// 唯一写入入口：进程检查 → 读取解析 → 业务改动 →（有变化才）备份 + 原子替换 + 回读校验。
///
/// `edit` 返回 `(结果, 是否真的改了)`：`changed == false` 时不写文件、不产生备份。
pub fn update_status<T>(
    status_path: &Path,
    backup_dir: &Path,
    skip_process_check: bool,
    edit: impl FnOnce(&mut Value) -> Result<(T, bool), String>,
) -> Result<(StatusOutcome, T), String> {
    ensure_game_closed(skip_process_check)?;
    let (raw, mut root) = read_status(status_path)?;
    let (value, changed) = edit(&mut root)?;
    let total_enabled_after = count_enabled(&root);

    if !changed {
        return Ok((
            StatusOutcome {
                status_path: status_path.display().to_string(),
                backup_path: None,
                total_enabled_after,
                wrote: false,
            },
            value,
        ));
    }

    let backup_path = commit_status(status_path, backup_dir, &raw, &root)?;
    log::info!(
        target: "mod-status",
        "已安全写入 {}（回读校验通过，备份 {}）",
        status_path.display(),
        backup_path.display()
    );
    Ok((
        StatusOutcome {
            status_path: status_path.display().to_string(),
            backup_path: Some(backup_path.display().to_string()),
            total_enabled_after,
            wrote: true,
        },
        value,
    ))
}

// ---------------- 需求 1：单条启用 / 禁用 ----------------

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ToggleOutcome {
    pub enabled: bool,
    pub previous_enabled: Option<bool>,
    pub changed: bool,
    pub total_enabled_after: usize,
    pub status_path: String,
    pub backup_path: Option<String>,
}

/// 把某一条记录的 `Enabled` 设为指定值。找不到记录 = 明确报错，绝不静默新建。
pub fn set_enabled(
    status_path: &Path,
    backup_dir: &Path,
    sel: &ModSelector,
    enabled: bool,
    skip_process_check: bool,
) -> Result<ToggleOutcome, String> {
    let mut found = false;
    let mut previous_enabled: Option<bool> = None;
    let mut changed = false;

    let (outcome, ()) = update_status(status_path, backup_dir, skip_process_check, |root| {
        let mods = mods_array_mut(root)?;
        for record in mods.iter_mut() {
            if !matches(record, sel) {
                continue;
            }
            found = true;
            previous_enabled = record.get("Enabled").and_then(|v| v.as_bool());
            if previous_enabled == Some(enabled) {
                break;
            }
            if let Some(obj) = record.as_object_mut() {
                obj.insert("Enabled".to_string(), Value::Bool(enabled));
                changed = true;
            }
            break;
        }
        if !found {
            return Err(user_err("preset.modNotInStatus", json!({})));
        }
        Ok(((), changed))
    })?;

    Ok(ToggleOutcome {
        enabled,
        previous_enabled,
        changed,
        total_enabled_after: outcome.total_enabled_after,
        status_path: outcome.status_path,
        backup_path: outcome.backup_path,
    })
}

// ---------------- 批量启用 / 禁用（整个批次只写一次盘） ----------------

/// 批量操作目标。与 `ModSelector` 一一对应，另带来源信息供前端回填。
///
/// 为什么不用裸 `Vec<u64>`：本工具安装的 local 记录 `WorkshopID` 会被置 0，
/// 多个本地模组共用 0，只能靠 `Path`（`<kind>//<folder>`）区分。
#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BatchTarget {
    /// 0 或缺失一律视为“没有数字 ID”，改走 Path 匹配
    #[serde(default)]
    pub workshop_id: Option<u64>,
    /// "local" | "subscribed"
    pub kind: String,
    pub folder_name: String,
}

impl BatchTarget {
    fn selector(&self) -> ModSelector {
        ModSelector {
            workshop_id: self.workshop_id.filter(|id| *id > 0),
            path: crate::install::status_rel_path(&self.kind, self.folder_name.trim()),
        }
    }
}

/// 批量结果：未登记 / 已是目标状态 / 真正被改写，三者分开计数，绝不四舍五入成“全部成功”
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BatchToggleReport {
    /// 目标状态
    pub enabled: bool,
    /// 前端提交的模组数
    pub requested: usize,
    /// 本次真正被改写的记录数
    pub updated: usize,
    /// 本来就是目标状态、无需改写的记录数
    pub already: usize,
    /// mod-status.json 里找不到记录的条目数（游戏还没登记）
    pub not_in_status: usize,
    pub total_enabled_after: usize,
    pub status_path: String,
    pub backup_path: Option<String>,
    /// 是否真的写了文件（全部已一致时不写盘、不产生备份）
    pub wrote: bool,
    pub message: String,
}

/// 批量把多条记录的 `Enabled` 设为同一目标值。
///
/// **整个批次只走一次 `update_status`**：一次进程检测 → 一次读盘 → 一次业务改动 →
/// 一份备份 → 一次原子替换 → 一次回读校验。逐条调用 `set_enabled` 会产生 N 份备份，
/// 且在第 k 条失败时留下「前面已改、后面没改」的部分成功状态。
///
/// 与 `set_enabled` 的差异：找不到记录的条目**只计数不报错**（批量里混入未登记模组是常态），
/// 结果通过 `not_in_status` / `message` 汇报给用户。
pub fn batch_set_enabled(
    status_path: &Path,
    backup_dir: &Path,
    targets: &[BatchTarget],
    enabled: bool,
    skip_process_check: bool,
) -> Result<BatchToggleReport, String> {
    if targets.is_empty() {
        return Err(user_err("preset.noTargets", json!({})));
    }

    let selectors: Vec<ModSelector> = targets.iter().map(BatchTarget::selector).collect();
    let mut hits = vec![false; selectors.len()];
    let mut updated = 0usize;
    let mut already = 0usize;

    let (outcome, ()) = update_status(status_path, backup_dir, skip_process_check, |root| {
        let mods = mods_array_mut(root)?;
        for record in mods.iter_mut() {
            if record.as_object().is_none() {
                continue;
            }
            let index = match selectors.iter().position(|sel| matches(record, sel)) {
                Some(index) => index,
                None => continue,
            };
            hits[index] = true;
            let current = record.get("Enabled").and_then(|v| v.as_bool());
            if current == Some(enabled) {
                already += 1;
                continue;
            }
            // 字段缺失等价于禁用：目标也是禁用时不必写字
            if !enabled && current.is_none() {
                continue;
            }
            if let Some(obj) = record.as_object_mut() {
                obj.insert("Enabled".to_string(), Value::Bool(enabled));
                updated += 1;
            }
        }
        Ok(((), updated > 0))
    })?;

    let not_in_status = hits.iter().filter(|hit| !**hit).count();
    let action = if enabled { "启用" } else { "禁用" };
    let message = if not_in_status == selectors.len() {
        format!(
            "{not_in_status} 个模组还没有在 mod-status.json 里登记，请先启动一次游戏让它们登记后再试。"
        )
    } else if !outcome.wrote {
        format!("当前列表已经是目标状态（{already} 个模组无需改动），未修改文件。")
    } else if not_in_status > 0 {
        format!(
            "已{action} {updated} 个模组（{already} 个原本已是目标状态），跳过 {not_in_status} 个未登记模组。现在共 {} 个模组处于启用状态，请启动游戏确认。",
            outcome.total_enabled_after
        )
    } else {
        format!(
            "已{action} {updated} 个模组（{already} 个原本已是目标状态）。现在共 {} 个模组处于启用状态，请启动游戏确认。",
            outcome.total_enabled_after
        )
    };

    log::info!(
        target: "mod-status",
        "批量{action}完成：提交 {} 个，改写 {} 个，已一致 {} 个，未登记 {} 个（wrote={}）",
        selectors.len(),
        updated,
        already,
        not_in_status,
        outcome.wrote
    );

    Ok(BatchToggleReport {
        enabled,
        requested: selectors.len(),
        updated,
        already,
        not_in_status,
        total_enabled_after: outcome.total_enabled_after,
        status_path: outcome.status_path,
        backup_path: outcome.backup_path,
        wrote: outcome.wrote,
        message,
    })
}

// ---------------- 需求 3：卸载时删除记录 ----------------

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RemoveOutcome {
    pub status_path: String,
    pub backup_path: Option<String>,
    /// 是否真的删掉了一条记录（false = 本来就没有，属于正常）
    pub removed: bool,
    /// `Unsub` 里是否有该 WorkshopID 被清掉
    pub unsub_cleared: bool,
    pub total_enabled_after: usize,
}

/// 删除匹配的那一条记录（找不到 → `removed=false`，不写文件、不产生备份）。
/// 同时清掉 `Unsub` 里该 WorkshopID 的残留（与 `remove_record` 同一次原子写入、只产生一个备份）。
pub fn remove_record(
    status_path: &Path,
    backup_dir: &Path,
    sel: &ModSelector,
    skip_process_check: bool,
) -> Result<RemoveOutcome, String> {
    let mut removed = false;
    let mut unsub_cleared = false;

    let (outcome, ()) = update_status(status_path, backup_dir, skip_process_check, |root| {
        let mods = mods_array_mut(root)?;
        let before = mods.len();
        mods.retain(|record| !matches(record, sel));
        removed = mods.len() != before;

        // Unsub 残留：模组已被完全移除，这个 ID 再留在 Unsub 里就是指向不存在记录的脏数据
        if let Some(id) = sel.workshop_id {
            if let Some(unsub) = root.get_mut("Unsub").and_then(|v| v.as_array_mut()) {
                let before = unsub.len();
                unsub.retain(|entry| as_u64(entry) != Some(id));
                unsub_cleared = unsub.len() != before;
            }
        }

        Ok(((), removed || unsub_cleared))
    })?;

    Ok(RemoveOutcome {
        status_path: outcome.status_path,
        backup_path: outcome.backup_path,
        removed,
        unsub_cleared,
        total_enabled_after: outcome.total_enabled_after,
    })
}

// ---------------- 兜底：把记录改成 local//（并清 Unsub 残留） ----------------

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LocalizeOutcome {
    pub status_path: String,
    pub backup_path: Option<String>,
    /// 是否把已有记录的 Path 改成了 local//
    pub path_updated: bool,
    /// 原来没有记录、本次新建了一条
    pub record_added: bool,
    /// 是否把 WorkshopID 置为 0（local 模组必须为 0）
    pub workshop_id_cleared: bool,
    /// Unsub 里是否有该 WorkshopID 被清掉
    pub unsub_cleared: bool,
    pub total_enabled_after: usize,
}

/// 覆盖安装成功后刷新某条记录的 `LastUpdate`（毫秒字符串）。
///
/// 为什么不揉进 `localize_record`：那个函数的“已就位就不动文件”行为已经被测试固定下来，
/// 这里单独做一次事务性写入，工具自己的更新检测靠它判断“已经是最新”，
/// 否则刚更新完的模组会被再次误报为可更新。
pub fn touch_last_update(
    status_path: &Path,
    backup_dir: &Path,
    sel: &ModSelector,
    skip_process_check: bool,
) -> Result<bool, String> {
    let (_, changed) = update_status(status_path, backup_dir, skip_process_check, |root| {
        let mods = mods_array_mut(root)?;
        let Some(index) = mods.iter().position(|record| matches(record, sel)) else {
            return Ok((false, false));
        };
        let Some(obj) = mods[index].as_object_mut() else {
            return Ok((false, false));
        };
        let now = now_ms().to_string();
        if obj.get("LastUpdate").and_then(|v| v.as_str()) == Some(now.as_str()) {
            return Ok((false, false));
        }
        obj.insert("LastUpdate".to_string(), Value::String(now));
        Ok((true, true))
    })?;
    Ok(changed)
}

/// 把某条记录的 Path 改成 `local//<folder>`（并置为启用），同时清掉 `Unsub` 里的残留 WorkshopID。
/// 记录不存在时按游戏格式新建一条（CheckSum 写 "0"，游戏启动后自行补齐）。
///
/// **local 记录的 WorkshopID 一律写 0**：带着真实 ID 的 local 记录会被游戏当成
/// workshop 模组，在启动时反向同步成“已订阅”。
pub fn localize_record(
    status_path: &Path,
    backup_dir: &Path,
    sel: &ModSelector,
    folder_name: &str,
    title: &str,
    skip_process_check: bool,
) -> Result<LocalizeOutcome, String> {
    let new_path = format!("local//{}", folder_name.trim());
    let mut path_updated = false;
    let mut record_added = false;
    let mut workshop_id_cleared = false;
    let mut unsub_cleared = false;

    let (outcome, ()) = update_status(status_path, backup_dir, skip_process_check, |root| {
        {
            let mods = mods_array_mut(root)?;
            match mods.iter().position(|record| matches(record, sel)) {
                Some(index) => {
                    let record = &mut mods[index];
                    let same_path =
                        record.get("Path").and_then(|p| p.as_str()) == Some(new_path.as_str());
                    let enabled =
                        record.get("Enabled").and_then(|v| v.as_bool()) == Some(true);
                    let id_zeroed = record.get("WorkshopID").and_then(as_u64) == Some(0);
                    if !same_path || !enabled || !id_zeroed {
                        if let Some(obj) = record.as_object_mut() {
                            if !same_path {
                                obj.insert("Path".to_string(), Value::String(new_path.clone()));
                                path_updated = true;
                            }
                            if !enabled {
                                obj.insert("Enabled".to_string(), Value::Bool(true));
                            }
                            if !id_zeroed {
                                obj.insert("WorkshopID".to_string(), Value::from(0));
                                workshop_id_cleared = true;
                            }
                        }
                    }
                }
                None => {
                    record_added = true;
                    mods.push(serde_json::json!({
                        "CheckSum": "0",
                        "Enabled": true,
                        "LastUpdate": now_ms().to_string(),
                        "Path": new_path.clone(),
                        "Priority": 1,
                        "PublishID": 0,
                        "Title": title.trim(),
                        "WorkshopID": 0,
                    }));
                }
            }
        }

        // 还在 Unsub 里的 ID 会被游戏当成“已退订”，必须清掉
        if let Some(id) = sel.workshop_id {
            if let Some(unsub) = root.get_mut("Unsub").and_then(|v| v.as_array_mut()) {
                let before = unsub.len();
                unsub.retain(|entry| as_u64(entry) != Some(id));
                unsub_cleared = unsub.len() != before;
            }
        }

        Ok((
            (),
            path_updated || record_added || workshop_id_cleared || unsub_cleared,
        ))
    })?;

    Ok(LocalizeOutcome {
        status_path: outcome.status_path,
        backup_path: outcome.backup_path,
        path_updated,
        record_added,
        workshop_id_cleared,
        unsub_cleared,
        total_enabled_after: outcome.total_enabled_after,
    })
}

// ---------------- 需求 2：安装后登记 ----------------

/// 新装模组要写进 mod-status.json 的记录（Path 形如 `subscribed//20505_xxx`，双斜杠原样保留）
pub struct NewRecord {
    pub workshop_id: u64,
    pub title: String,
    pub path: String,
    /// 新注册记录的初始 Enabled 状态（订阅安装 = true，第三方导入 = false）
    pub enabled: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RegisterOutcome {
    pub added: bool,
    pub already_present: bool,
    pub path_fixed: Option<String>,
    pub status_path: String,
    pub backup_path: Option<String>,
    pub message: String,
}

/// 安装完成后登记：不存在则追加一条（默认启用）；已存在则只在 Path/Title 与本次安装目录不一致时修正。
/// `CheckSum` / `LastUpdate` / `Priority` / `PublishID` 等既有字段一律不动。
pub fn register_mod(
    status_path: &Path,
    backup_dir: &Path,
    rec: &NewRecord,
    skip_process_check: bool,
) -> Result<RegisterOutcome, String> {
    let mut added = false;
    let mut already_present = false;
    let mut path_fixed: Option<String> = None;

    let (outcome, ()) = update_status(status_path, backup_dir, skip_process_check, |root| {
        let mods = mods_array_mut(root)?;
        let existing = mods.iter().position(|record| {
            if rec.workshop_id != 0
                && record.get("WorkshopID").and_then(as_u64) == Some(rec.workshop_id)
            {
                return true;
            }
            matches_parts(record, Some(rec.workshop_id), &rec.path)
        });

        if let Some(index) = existing {
            already_present = true;
            let record = &mut mods[index];
            let record_path = record
                .get("Path")
                .and_then(|p| p.as_str())
                .unwrap_or("")
                .to_string();
            let same_path = normalize_key(&record_path) == normalize_key(&rec.path);
            let same_title =
                record.get("Title").and_then(|t| t.as_str()) == Some(rec.title.as_str());
            if same_path && same_title {
                return Ok(((), false));
            }
            if !same_path {
                path_fixed = Some(rec.path.clone());
            }
            if let Some(obj) = record.as_object_mut() {
                // 目录名是 `{id}_{清洗后标题}`，标题变了目录就变了，路径必须跟着修
                if !same_path {
                    obj.insert("Path".to_string(), Value::String(rec.path.clone()));
                }
                if !same_title {
                    obj.insert("Title".to_string(), Value::String(rec.title.clone()));
                }
            }
            return Ok(((), true));
        }

        added = true;
        mods.push(serde_json::json!({
            "CheckSum": "0",
            "Enabled": rec.enabled,
            "LastUpdate": now_ms().to_string(),
            "Path": rec.path.clone(),
            "Priority": 1,
            "PublishID": 0,
            "Title": rec.title.clone(),
            "WorkshopID": rec.workshop_id,
        }));
        Ok(((), true))
    })?;

    let message = if added {
        user_err("preset.registerAdded", json!({ "path": rec.path }))
    } else if path_fixed.is_some() {
        user_err("preset.registerPathFixed", json!({ "path": rec.path }))
    } else if already_present {
        user_err("preset.registerAlreadyPresent", json!({}))
    } else {
        user_err("preset.registerNotWritten", json!({}))
    };

    Ok(RegisterOutcome {
        added,
        already_present,
        path_fixed,
        status_path: outcome.status_path,
        backup_path: outcome.backup_path,
        message,
    })
}

// ---------------- 预设批量应用（覆盖式，薄封装） ----------------

/// 预设条目 → 磁盘上的模组目录。
///
/// `mod-status.json` 的父目录就是模组根目录，`Path` 形如 `subscribed//20505_xxx`，
/// 因此可以直接拼出 `<root>/<kind>/<文件夹名>`，不需要再读取游戏配置。
fn item_mod_dir(status_path: &Path, item: &PresetItem) -> Option<PathBuf> {
    let root = status_path.parent()?;
    let raw = item.path.replace('\\', "/");
    let mut parts = raw.split('/').filter(|s| !s.is_empty());
    let kind = parts.next()?;
    let folder = parts.next()?;
    if kind != "local" && kind != "subscribed" {
        return None;
    }
    if folder.is_empty() || folder == "." || folder == ".." {
        return None;
    }
    Some(root.join(kind).join(folder))
}

/// 数据模组互斥：预设里如果有多个数据模组，只允许**加载顺序最前**（Priority 最小）
/// 的那一个被启用，其余一律剔除。
///
/// 返回 `(每个条目是否允许启用, 被跳过的条目)`；`items` 内没有重复条目，
/// 所以用下标做标记最直接。Priority 缺失视为最靠后（与拖拽排序的“缺省排末尾”一致）。
fn resolve_data_mod_allowance(
    status_path: &Path,
    items: &[PresetItem],
) -> (Vec<bool>, Vec<PresetItem>) {
    let mut allowed = vec![true; items.len()];
    let mut skipped: Vec<PresetItem> = Vec::new();

    // 先找出所有数据模组条目：(下标, 排序键)
    let mut data_mods: Vec<(usize, i64)> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let Some(dir) = item_mod_dir(status_path, item) else { continue };
        if !detect_data_mod(&dir) {
            continue;
        }
        data_mods.push((index, item.priority.unwrap_or(i64::MAX)));
    }
    if data_mods.len() <= 1 {
        return (allowed, skipped);
    }

    // 胜出者 = Priority 最小的那一个；并列时保留预设里靠前的条目（sort_by 稳定）
    data_mods.sort_by(|a, b| a.1.cmp(&b.1));
    let winner = data_mods[0].0;
    for (index, _) in data_mods.iter().skip(1) {
        allowed[*index] = false;
        skipped.push(items[*index].clone());
    }
    debug_assert!(!skipped.is_empty() && allowed[winner]);
    (allowed, skipped)
}

/// 应用预设：**覆盖式**。所有记录先视为禁用，只有预设内的记录置为启用。
/// `CheckSum` / `LastUpdate` / `Priority` / `Unsub` 与未知字段一律原样透传。
/// `skip_process_check` 只给单元测试用。
///
/// 数据模组互斥：游戏同一时间只加载一份 `.dat`，预设里多个数据模组时
/// 只保留加载顺序最前的那一个，其余强制跳过（在 ApplyReport 里上报数量）。
pub fn apply_items(
    status_path: &Path,
    backup_dir: &Path,
    items: &[PresetItem],
    skip_process_check: bool,
) -> Result<ApplyReport, String> {
    if items.is_empty() {
        return Err(user_err("preset.empty", json!({})));
    }

    // 数据模组裁决必须在写盘前完成：同一时间只允许一个 .dat
    let (allowed, skipped_data_mod_items) = resolve_data_mod_allowance(status_path, items);

    let mut hits = vec![false; items.len()];
    // 预设内且原本就是启用状态
    let mut enabled_now = 0usize;
    let mut to_enable = 0usize;
    let mut to_disable = 0usize;

    let (outcome, ()) = update_status(status_path, backup_dir, skip_process_check, |root| {
        let mods = mods_array_mut(root)?;
        for record in mods.iter_mut() {
            if record.as_object().is_none() {
                continue;
            }
            let matched = items
                .iter()
                .position(|item| matches_parts(record, item.workshop_id, &item.path));
            if let Some(index) = matched {
                hits[index] = true;
            }
            // 覆盖式：命中预设 = true，其余 = false。
            // 数据模组互斥：被判为“跳过”的条目即使命中也不得启用（保持禁用）。
            let target = matched.map(|index| allowed[index]).unwrap_or(false);
            let current = record.get("Enabled").and_then(|v| v.as_bool());

            if current == Some(target) {
                if target {
                    enabled_now += 1;
                }
                continue;
            }
            // 字段缺失等价于禁用：目标也是禁用时不必写字
            if !target && current.is_none() {
                continue;
            }
            if let Some(obj) = record.as_object_mut() {
                obj.insert("Enabled".to_string(), Value::Bool(target));
                if target {
                    to_enable += 1;
                } else {
                    to_disable += 1;
                }
            }
        }
        Ok(((), to_enable + to_disable > 0))
    })?;

    let not_in_status: Vec<PresetItem> = items
        .iter()
        .enumerate()
        .filter(|(index, _)| !hits[*index])
        .map(|(_, item)| item.clone())
        .collect();

    // 被跳过的数据模组标题（标题为空时回退到 Path，绝不输出空串）
    let skipped_data_mod_titles: Vec<String> = skipped_data_mod_items
        .iter()
        .map(|item| {
            if item.title.trim().is_empty() {
                item.path.clone()
            } else {
                item.title.clone()
            }
        })
        .collect();
    let data_mod_note = if skipped_data_mod_titles.is_empty() {
        String::new()
    } else {
        format!(
            "；游戏同一时间只能加载一个数据模组，已跳过 {} 个（{}）",
            skipped_data_mod_titles.len(),
            skipped_data_mod_titles.join("、")
        )
    };

    // 现状已与该预设完全一致：不写文件，也就不产生备份
    if !outcome.wrote {
        return Ok(ApplyReport {
            status_path: outcome.status_path,
            backup_path: None,
            requested: items.len(),
            restored: 0,
            disabled: 0,
            already_enabled: enabled_now,
            total_enabled_after: outcome.total_enabled_after,
            not_in_status,
            skipped_data_mods: skipped_data_mod_titles.len(),
            skipped_data_mod_titles,
            wrote: false,
            message: format!(
                "当前配置已与该预设一致（预设内 {} 个模组已启用，其余均已禁用），未修改文件。{}",
                enabled_now, data_mod_note
            ),
        });
    }

    let message = format!(
        "已按预设覆盖配置：启用 {} 个（其中原本已启用 {} 个），禁用 {} 个不在预设中的模组，未找到记录 {} 个{}。现在共 {} 个模组处于启用状态，请启动游戏确认。",
        to_enable,
        enabled_now,
        to_disable,
        not_in_status.len(),
        data_mod_note,
        outcome.total_enabled_after
    );
    Ok(ApplyReport {
        status_path: outcome.status_path,
        backup_path: outcome.backup_path,
        requested: items.len(),
        restored: to_enable,
        disabled: to_disable,
        already_enabled: enabled_now,
        total_enabled_after: outcome.total_enabled_after,
        not_in_status,
        skipped_data_mods: skipped_data_mod_titles.len(),
        skipped_data_mod_titles,
        wrote: true,
        message,
    })
}

// ---------------- v0.2：手动拖拽排序（Priority 1..n） ----------------

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PriorityOutcome {
    pub status_path: String,
    pub backup_path: Option<String>,
    /// 本次真正被改写 Priority 的记录数
    pub updated: usize,
    /// 参与排序的记录总数（= 写入后 Priority 的最大值）
    pub total: usize,
    /// mod-status.json 里有、但前端列表里没有的记录（磁盘上已不存在），统一排在末尾
    pub unlisted: Vec<String>,
    pub wrote: bool,
}

/// `ModEntry.id`（`local:目录名` / `subscribed:目录名`）→ mod-status.json 的 Path 归一化键。
///
/// 故意**不**接受 WorkshopID：本地模组的 WorkshopID 常为 0、手动放入的根本没有，
/// 用来源+目录名才是唯一且稳定的。
fn priority_key(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    let (kind, folder) = raw.split_once(':').ok_or_else(|| {
        user_err("preset.invalidSelector", json!({ "raw": raw }))
    })?;
    if kind != "local" && kind != "subscribed" {
        return Err(user_err("preset.invalidSelectorKind", json!({ "raw": raw })));
    }
    if folder.is_empty() || folder.contains('/') || folder.contains('\\') || folder.contains("..") {
        return Err(user_err("preset.invalidFolderName", json!({ "raw": raw })));
    }
    Ok(normalize_key(&crate::install::status_rel_path(kind, folder)))
}

/// 把前端拖拽后的顺序写进 `mod-status.json` 的 `Priority`：1, 2, 3… 连续且不重复。
///
/// v1.2 起 `ordered` **只包含已启用的模组**（未启用模组不参与加载优先级）：
/// 提交的这些记录按新顺序拿到 Priority 1..N，并被物理移动到 `Mods` 数组最前面；
/// 其余记录（= 未启用模组）统一接在后面，Priority 从 N+1 顺延。
/// 数组顺序与 Priority 保持严格一致，游戏侧读到哪一份都得到同一个加载顺序。
///
/// 校验：数组非空 → 每个 ID 合法 → 数组内不重复 → 每条都能在 mod-status.json 找到记录。
/// 任一项不通过就直接报错，此时 `update_status` 保证**完全没有写盘**。
/// 列表之外的记录不丢弃：按原有 Priority 升序（缺省视为最大）稳定地排在末尾，
/// 这样 Priority 永远是 1..n 的连续整数，游戏不会遇到空档或并列。
/// 其余字段（CheckSum / Enabled / LastUpdate / Unsub…）一律原样透传。
pub fn reorder_priority(
    status_path: &Path,
    backup_dir: &Path,
    ordered: &[String],
    skip_process_check: bool,
) -> Result<PriorityOutcome, String> {
    if ordered.is_empty() {
        return Err(user_err("preset.reorderEmpty", json!({})));
    }

    let mut wanted: Vec<String> = Vec::with_capacity(ordered.len());
    for raw in ordered {
        let key = priority_key(raw)?;
        if wanted.contains(&key) {
            return Err(user_err("preset.reorderDuplicate", json!({ "raw": raw })));
        }
        wanted.push(key);
    }

    let mut updated = 0usize;
    let mut total = 0usize;
    let mut unlisted: Vec<String> = Vec::new();

    let (outcome, ()) = update_status(status_path, backup_dir, skip_process_check, |root| {
        let mods = mods_array_mut(root)?;

        let mut by_key: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for (index, record) in mods.iter().enumerate() {
            if let Some(path) = record.get("Path").and_then(|p| p.as_str()) {
                if !path.trim().is_empty() {
                    by_key.entry(normalize_key(path)).or_insert(index);
                }
            }
        }

        // 数量一致性：前端传来的每一个 ID 都必须能在文件里定位到
        let missing: Vec<String> = ordered
            .iter()
            .zip(wanted.iter())
            .filter(|(_, key)| !by_key.contains_key(*key))
            .map(|(raw, _)| raw.clone())
            .collect();
        if !missing.is_empty() {
            return Err(user_err(
                "preset.reorderMissing",
                json!({ "missing": missing.join("、") }),
            ));
        }

        let mut final_order: Vec<usize> = Vec::with_capacity(mods.len());
        let mut in_list: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for key in &wanted {
            if let Some(index) = by_key.get(key).copied() {
                final_order.push(index);
                in_list.insert(index);
            }
        }
        // 未参与本次提交的记录（= 未启用模组）：按原有 Priority 升序稳定地接在后面，
        // 保证「启用在前、未启用在后」两段顺序都是确定的，每次保存结果可复现。
        let mut rest: Vec<(i64, usize)> = Vec::new();
        for index in 0..mods.len() {
            if in_list.contains(&index) {
                continue;
            }
            let priority = mods[index]
                .get("Priority")
                .and_then(|v| v.as_i64())
                .unwrap_or(i64::MAX);
            rest.push((priority, index));
        }
        rest.sort_by_key(|(priority, index)| (*priority, *index));
        for (_, index) in rest {
            let path = mods[index]
                .get("Path")
                .and_then(|p| p.as_str())
                .map(|p| p.to_string())
                .unwrap_or_default();
            if !path.is_empty() {
                unlisted.push(path);
            }
            final_order.push(index);
        }

        total = final_order.len();
        let mut changed = false;
        // 物理重排 Mods 数组 + 逐条写 Priority：数组顺序与 Priority 永远一致
        let mut reordered: Vec<Value> = Vec::with_capacity(final_order.len());
        for (slot, index) in final_order.iter().enumerate() {
            let target = (slot + 1) as i64;
            let mut record = mods[*index].clone();
            if record.get("Priority").and_then(|v| v.as_i64()) != Some(target) {
                if let Some(obj) = record.as_object_mut() {
                    obj.insert("Priority".to_string(), Value::from(target));
                    changed = true;
                    if slot < wanted.len() {
                        updated += 1;
                    }
                }
            }
            reordered.push(record);
        }
        // 数组顺序本身变了（启用项被提到前面）也算改动，必须落盘
        if final_order
            .iter()
            .enumerate()
            .any(|(slot, index)| slot != *index)
        {
            changed = true;
        }
        *mods = reordered;
        Ok(((), changed))
    })?;

    log::info!(
        target: "mod-status",
        "已写入 {} 条优先级（共 {} 条记录，未列出 {} 条）",
        updated,
        total,
        unlisted.len()
    );

    Ok(PriorityOutcome {
        status_path: outcome.status_path,
        backup_path: outcome.backup_path,
        updated,
        total,
        unlisted,
        wrote: outcome.wrote,
    })
}

fn strip_bom(bytes: &[u8]) -> &[u8] {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) { &bytes[3..] } else { bytes }
}

fn count_enabled(root: &Value) -> usize {
    root.get("Mods")
        .and_then(|m| m.as_array())
        .map(|list| {
            list.iter()
                .filter(|record| record.get("Enabled").and_then(|v| v.as_bool()).unwrap_or(false))
                .count()
        })
        .unwrap_or(0)
}

/// 游戏进程检测：tasklist 只看映像名，无需额外依赖（CREATE_NO_WINDOW 避免弹窗）
#[cfg(windows)]
pub(crate) fn game_process_running() -> Option<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    for exe in ["AoE2DE_s.exe", "AoE2DE.exe"] {
        let output = std::process::Command::new("tasklist")
            .args(["/FI", &format!("IMAGENAME eq {exe}"), "/FO", "CSV", "/NH"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        if let Ok(output) = output {
            let text = String::from_utf8_lossy(&output.stdout).to_lowercase();
            if text.contains(&exe.to_lowercase()) {
                return Some(exe.to_string());
            }
        }
    }
    None
}

#[cfg(not(windows))]
pub(crate) fn game_process_running() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"Mods":[{"CheckSum":"3591523155","Enabled":false,"Extra":{"Keep":1},"LastUpdate":"1611403388028","Path":"subscribed//20505_A","Priority":1,"PublishID":0,"Title":"A","WorkshopID":20505},{"CheckSum":"823057912","Enabled":false,"LastUpdate":"1627160648473","Path":"subscribed//38825_B","Priority":2,"PublishID":0,"Title":"B","WorkshopID":38825},{"CheckSum":"1","Enabled":true,"LastUpdate":"1","Path":"local//9_Local","Priority":3,"PublishID":0,"Title":"L","WorkshopID":0}],"Unsub":["999"]}"#;

    fn fixture(tag: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("aoe2mm-presets-{tag}-{}", now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let status = dir.join(STATUS_FILE);
        fs::write(&status, SAMPLE).unwrap();
        (dir, status)
    }

    // ---------------- WorkshopID=0 匹配隔离回归测试 ----------------

    #[test]
    fn matches_parts_local_mods_not_matched_by_zero_workshop_id() {
        // 两个本地模组，WorkshopID 都为 0，Path 不同
        let rec_a: Value = serde_json::json!({"Path": "local//ModA", "WorkshopID": 0});
        let rec_b: Value = serde_json::json!({"Path": "local//ModB", "WorkshopID": 0});

        // 预设项指定 ModA 的路径 + Some(0)：只能命中 ModA，不能命中 ModB
        assert!(matches_parts(&rec_a, Some(0), "local//ModA"));
        assert!(!matches_parts(&rec_b, Some(0), "local//ModA"), "WorkshopID=0 不应匹配其他本地模组");
    }

    #[test]
    fn matches_parts_some_zero_with_empty_path_matches_nothing() {
        // Some(0) + 空路径：不能匹配任何本地模组
        let rec: Value = serde_json::json!({"Path": "local//Any", "WorkshopID": 0});
        assert!(!matches_parts(&rec, Some(0), ""), "Some(0) + 空路径不应匹配");
    }

    #[test]
    fn matches_parts_none_workshop_id_uses_path_only() {
        // None + 指定路径：只匹配指定路径
        let rec_a: Value = serde_json::json!({"Path": "local//ModA", "WorkshopID": 0});
        let rec_b: Value = serde_json::json!({"Path": "local//ModB", "WorkshopID": 0});
        assert!(matches_parts(&rec_a, None, "local//ModA"));
        assert!(!matches_parts(&rec_b, None, "local//ModA"));
    }

    #[test]
    fn matches_parts_subscribed_mod_still_matches_by_id() {
        // 订阅模组 WorkshopID=20505：仍然可以按 ID 匹配
        let rec: Value = serde_json::json!({"Path": "subscribed//20505_A", "WorkshopID": 20505});
        assert!(matches_parts(&rec, Some(20505), ""));
        assert!(matches_parts(&rec, Some(20505), "subscribed//20505_A"));
    }

    #[test]
    fn matches_parts_local_and_subscribed_do_not_cross_match() {
        // 本地模组与订阅模组混合：不能相互误匹配
        let local: Value = serde_json::json!({"Path": "local//ModA", "WorkshopID": 0});
        let sub: Value = serde_json::json!({"Path": "subscribed//20505_A", "WorkshopID": 20505});

        // 用订阅 ID 匹配本地模组 → 不命中
        assert!(!matches_parts(&local, Some(20505), ""));
        // 用 Some(0) 匹配订阅模组 → 不命中
        assert!(!matches_parts(&sub, Some(0), ""));
    }

    #[test]
    fn clean_items_normalizes_zero_workshop_id_to_none() {
        // clean_items 应把 Some(0) 归一化为 None
        let items = vec![
            PresetItem { workshop_id: Some(0), path: "local//A".into(), title: "".into(), priority: None, kind: "local".into() },
            PresetItem { workshop_id: Some(20505), path: "subscribed//20505_A".into(), title: "".into(), priority: None, kind: "subscribed".into() },
        ];
        let cleaned = clean_items(items);
        assert_eq!(cleaned[0].workshop_id, None, "Some(0) 应归一化为 None");
        assert_eq!(cleaned[1].workshop_id, Some(20505), "非零 ID 应保留");
    }

    #[test]
    fn apply_preset_with_zero_workshop_id_only_matches_by_path() {
        // 端到端：预设带 Some(0) + 指定路径，应用时只匹配该路径的模组
        let (dir, status) = fixture("zero-id");
        let items = vec![PresetItem {
            workshop_id: Some(0),
            path: "local//9_Local".to_string(),
            title: "L".to_string(),
            priority: None,
            kind: "local".to_string(),
        }];
        let report = apply_items(&status, &dir.join("backups"), &items, true).unwrap();
        // local//9_Local 原本已启用 → restored=0, already_enabled=1
        assert_eq!(report.requested, 1);
        assert_eq!(report.restored, 0);
        assert_eq!(report.already_enabled, 1);
        // 两个订阅模组原本就是 disabled → disabled=0
        assert_eq!(report.disabled, 0);
        assert_eq!(report.not_in_status.len(), 0);
        // 关键：启用总数 = 1（只有 local//9_Local），没有因为 WorkshopID=0 多出匹配
        assert_eq!(report.total_enabled_after, 1, "WorkshopID=0 不应额外匹配其他模组");
    }

    #[test]
    fn only_enabled_flips_and_everything_else_is_preserved() {
        let (dir, status) = fixture("apply");
        let items = vec![PresetItem {
            workshop_id: Some(20505),
            path: "subscribed//20505_A".to_string(),
            title: "A".to_string(),
            priority: Some(1),
            kind: "subscribed".to_string(),
        }];
        let report = apply_items(&status, &dir.join("backups"), &items, true).unwrap();

        assert_eq!(report.restored, 1);
        assert_eq!(report.disabled, 1, "不在预设中的旧启用项必须被禁用");
        assert_eq!(report.already_enabled, 0);
        assert!(report.wrote);
        assert_eq!(report.total_enabled_after, 1, "覆盖式：只应剩下预设中的一条");

        let text = fs::read_to_string(&status).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        let mods = value["Mods"].as_array().unwrap();
        assert_eq!(mods[0]["Enabled"], Value::Bool(true));
        assert_eq!(mods[1]["Enabled"], Value::Bool(false));
        assert_eq!(mods[2]["Enabled"], Value::Bool(false), "原本启用的 local 模组被覆盖禁用");
        // 其它字段一律原样
        assert_eq!(mods[0]["CheckSum"], Value::String("3591523155".to_string()));
        assert_eq!(mods[0]["LastUpdate"], Value::String("1611403388028".to_string()));
        assert_eq!(mods[0]["Priority"], serde_json::json!(1));
        assert_eq!(mods[0]["Extra"], serde_json::json!({"Keep": 1}));
        assert_eq!(value["Unsub"], serde_json::json!(["999"]));
        // 键序与游戏写出的一致（字母序），不会打乱游戏格式
        assert!(text.contains(r#"{"CheckSum":"3591523155","Enabled":true,"Extra":{"Keep":1},"LastUpdate":"1611403388028","Path":"subscribed//20505_A","Priority":1,"PublishID":0,"Title":"A","WorkshopID":20505}"#));

        // 备份必须是原始字节
        let backup = report.backup_path.expect("应生成备份");
        assert_eq!(fs::read_to_string(&backup).unwrap(), SAMPLE);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_overwrites_previous_enabled_set() {
        let (dir, status) = fixture("overwrite");
        // 先把三条全部启用，模拟“玩家自己攒了一套配置”
        for (id, path) in [
            (Some(20505u64), "subscribed//20505_A"),
            (Some(38825), "subscribed//38825_B"),
            (Some(0), "local//9_Local"),
        ] {
            let sel = ModSelector {
                workshop_id: id,
                path: path.to_string(),
            };
            set_enabled(&status, &dir.join("backups"), &sel, true, true).unwrap();
        }

        // 只应用 B：A 与 local 必须被覆盖禁用
        let items = vec![PresetItem {
            workshop_id: Some(38825),
            path: "subscribed//38825_B".to_string(),
            title: "B".to_string(),
            priority: Some(2),
            kind: "subscribed".to_string(),
        }];
        let report = apply_items(&status, &dir.join("backups"), &items, true).unwrap();
        assert_eq!(report.restored, 0, "B 已经是启用状态");
        assert_eq!(report.already_enabled, 1);
        assert_eq!(report.disabled, 2, "A 与 local 必须被覆盖禁用");
        assert_eq!(report.total_enabled_after, 1);
        assert!(report.wrote);
        assert!(report.backup_path.is_some());

        let value: Value = serde_json::from_str(&fs::read_to_string(&status).unwrap()).unwrap();
        let mods = value["Mods"].as_array().unwrap();
        assert_eq!(mods[0]["Enabled"], Value::Bool(false));
        assert_eq!(mods[1]["Enabled"], Value::Bool(true));
        assert_eq!(mods[2]["Enabled"], Value::Bool(false));
        // 覆盖写入不得动其它字段
        assert_eq!(mods[0]["CheckSum"], Value::String("3591523155".to_string()));
        assert_eq!(mods[2]["Priority"], serde_json::json!(3));
        assert_eq!(value["Unsub"], serde_json::json!(["999"]));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn matches_local_mod_by_path_and_reports_missing_records() {
        let (dir, status) = fixture("local");
        let items = vec![
            PresetItem {
                workshop_id: Some(0),
                path: "local//9_Local".to_string(),
                title: "L".to_string(),
                priority: Some(3),
                kind: "local".to_string(),
            },
            PresetItem {
                workshop_id: Some(777),
                path: "subscribed//777_Gone".to_string(),
                title: "Gone".to_string(),
                priority: None,
                kind: "subscribed".to_string(),
            },
        ];
        let report = apply_items(&status, &dir.join("backups"), &items, true).unwrap();
        assert_eq!(report.requested, 2);
        assert_eq!(report.restored, 0); // local 那条本来就是启用状态
        assert_eq!(report.disabled, 0, "另外两条本来就已禁用，无需改动");
        assert_eq!(report.already_enabled, 1);
        assert_eq!(report.not_in_status.len(), 1);
        assert_eq!(report.not_in_status[0].workshop_id, Some(777));
        assert_eq!(report.total_enabled_after, 1);
        assert!(!report.wrote, "现状已与预设一致时不得写文件");
        assert!(report.backup_path.is_none());

        // 第二次应用：依旧不写文件
        let again = apply_items(&status, &dir.join("backups"), &items, true).unwrap();
        assert!(!again.wrote);
        assert_eq!(again.restored, 0);
        assert_eq!(again.disabled, 0);
        assert_eq!(again.already_enabled, 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn upsert_overwrites_same_name_and_keeps_created_at() {
        let mut store = Store::default();
        let item = PresetItem {
            workshop_id: Some(1),
            path: "subscribed//1_A".to_string(),
            title: "A".to_string(),
            priority: None,
            kind: "subscribed".to_string(),
        };
        let first = upsert(&mut store, "  日常  ", vec![item.clone()]).unwrap();
        assert_eq!(first.name, "日常");
        let created = first.created_at_ms;
        assert_eq!(store.presets.len(), 1);

        let second = upsert(&mut store, "日常", vec![item.clone(), item.clone()]).unwrap();
        assert_eq!(second.id, first.id);
        assert_eq!(second.created_at_ms, created);
        assert_eq!(second.items.len(), 1, "重复路径应去重");
        assert_eq!(store.presets.len(), 1);

        assert!(upsert(&mut store, "   ", vec![item.clone()]).is_err());
        assert!(upsert(&mut store, "空", vec![]).is_err());
    }

    #[test]
    fn store_round_trips_and_delete_works() {
        let dir = std::env::temp_dir().join(format!("aoe2mm-presets-store-{}", now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);

        let mut store = Store::default();
        let item = PresetItem {
            workshop_id: Some(20505),
            path: "subscribed//20505_A".to_string(),
            title: "A".to_string(),
            priority: Some(1),
            kind: "subscribed".to_string(),
        };
        let preset = upsert(&mut store, "日常配置", vec![item]).unwrap();
        save(&path, &store).unwrap();

        let loaded = load(&path);
        assert_eq!(loaded.presets.len(), 1);
        assert_eq!(loaded.presets[0].items[0].workshop_id, Some(20505));

        let mut loaded = loaded;
        delete(&mut loaded, &preset.id).unwrap();
        assert!(loaded.presets.is_empty());
        assert!(delete(&mut loaded, &preset.id).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_bad_status_file_without_writing() {
        let dir = std::env::temp_dir().join(format!("aoe2mm-presets-bad-{}", now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let status = dir.join(STATUS_FILE);
        fs::write(&status, "{not json").unwrap();
        let items = vec![PresetItem {
            workshop_id: Some(1),
            path: String::new(),
            title: "x".to_string(),
            priority: None,
            kind: String::new(),
        }];
        let err = apply_items(&status, &dir.join("backups"), &items, true).unwrap_err();
        assert!(err.starts_with("aoe2mm:err:preset.statusInvalidJson"), "实际错误：{err}");
        assert_eq!(fs::read_to_string(&status).unwrap(), "{not json");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_status_file_is_reported_clearly() {
        let dir = std::env::temp_dir().join(format!("aoe2mm-presets-nofile-{}", now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let items = vec![PresetItem {
            workshop_id: Some(1),
            path: "subscribed//1_A".to_string(),
            title: "A".to_string(),
            priority: None,
            kind: "subscribed".to_string(),
        }];
        let err = apply_items(&dir.join(STATUS_FILE), &dir.join("backups"), &items, true).unwrap_err();
        assert!(err.starts_with("aoe2mm:err:preset.statusNotFound"), "实际错误：{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_enabled_only_touches_the_target_record() {
        let (dir, status) = fixture("toggle");
        let sel = ModSelector {
            workshop_id: Some(38825),
            path: "subscribed//38825_B".to_string(),
        };

        let out = set_enabled(&status, &dir.join("backups"), &sel, true, true).unwrap();
        assert!(out.changed);
        assert_eq!(out.previous_enabled, Some(false));
        assert_eq!(out.total_enabled_after, 2);

        let value: Value = serde_json::from_str(&fs::read_to_string(&status).unwrap()).unwrap();
        let mods = value["Mods"].as_array().unwrap();
        assert_eq!(mods[0]["Enabled"], Value::Bool(false), "不得动其它记录");
        assert_eq!(mods[1]["Enabled"], Value::Bool(true));
        assert_eq!(mods[1]["Priority"], serde_json::json!(2));
        assert_eq!(value["Unsub"], serde_json::json!(["999"]));

        // 备份必须是原始字节
        assert_eq!(fs::read_to_string(out.backup_path.unwrap()).unwrap(), SAMPLE);

        // 再设一次 true：不改文件、不产生备份
        let again = set_enabled(&status, &dir.join("backups"), &sel, true, true).unwrap();
        assert!(!again.changed);
        assert_eq!(again.previous_enabled, Some(true));
        assert!(again.backup_path.is_none());

        // 反向切回停用
        let off = set_enabled(&status, &dir.join("backups"), &sel, false, true).unwrap();
        assert!(off.changed);
        assert_eq!(off.total_enabled_after, 1);

        // 找不到记录：明确报错，且不改文件
        let before = fs::read_to_string(&status).unwrap();
        let missing = ModSelector {
            workshop_id: Some(777),
            path: "subscribed//777_X".to_string(),
        };
        let err = set_enabled(&status, &dir.join("backups"), &missing, true, true).unwrap_err();
        assert!(err.starts_with("aoe2mm:err:preset.modNotInStatus"), "实际错误：{err}");
        assert_eq!(fs::read_to_string(&status).unwrap(), before);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_record_drops_only_that_entry() {
        let (dir, status) = fixture("remove");
        let sel = ModSelector {
            workshop_id: Some(38825),
            path: "subscribed//38825_B".to_string(),
        };

        let out = remove_record(&status, &dir.join("backups"), &sel, true).unwrap();
        assert!(out.removed);
        assert!(!out.unsub_cleared, "Unsub 里没有该 ID 时不得报成已清理");
        assert!(out.backup_path.is_some());

        let value: Value = serde_json::from_str(&fs::read_to_string(&status).unwrap()).unwrap();
        let mods = value["Mods"].as_array().unwrap();
        assert_eq!(mods.len(), 2, "只应少一条");
        assert!(
            mods.iter().all(|r| r["WorkshopID"] != serde_json::json!(38825)),
            "目标记录必须消失"
        );
        assert_eq!(mods[0]["WorkshopID"], serde_json::json!(20505), "其它记录按原顺序保留");
        assert_eq!(mods[1]["WorkshopID"], serde_json::json!(0));
        assert_eq!(value["Unsub"], serde_json::json!(["999"]));

        // 再删一次：本来就没有 → removed=false，不写文件
        let before = fs::read_to_string(&status).unwrap();
        let again = remove_record(&status, &dir.join("backups"), &sel, true).unwrap();
        assert!(!again.removed);
        assert!(again.backup_path.is_none());
        assert_eq!(fs::read_to_string(&status).unwrap(), before);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_record_clears_unsub_residue() {
        let (dir, status) = fixture("remove-unsub");
        // 手工把该 ID 塞进 Unsub，模拟“游戏自己记过的残留”
        let mut value: Value = serde_json::from_str(&fs::read_to_string(&status).unwrap()).unwrap();
        value["Unsub"] = serde_json::json!(["38825", "999"]);
        fs::write(&status, serde_json::to_vec(&value).unwrap()).unwrap();

        let sel = ModSelector {
            workshop_id: Some(38825),
            path: "subscribed//38825_B".to_string(),
        };
        let out = remove_record(&status, &dir.join("backups"), &sel, true).unwrap();
        assert!(out.removed);
        assert!(out.unsub_cleared, "Unsub 里的该 ID 必须被清掉");

        let after: Value = serde_json::from_str(&fs::read_to_string(&status).unwrap()).unwrap();
        assert_eq!(after["Unsub"], serde_json::json!(["999"]), "只清自己的 ID");
        assert_eq!(after["Mods"].as_array().unwrap().len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn localize_record_rewrites_path_and_clears_unsub() {
        let dir = std::env::temp_dir().join(format!("aoe2mm-presets-localize-{}", now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let status = dir.join(STATUS_FILE);
        const RAW: &str = r#"{"Mods":[{"CheckSum":"12","Enabled":false,"LastUpdate":"1","Path":"subscribed//20505_A","Priority":1,"PublishID":0,"Title":"A","WorkshopID":20505}],"Unsub":["20505","999"]}"#;
        fs::write(&status, RAW).unwrap();

        let sel = ModSelector {
            workshop_id: Some(20505),
            path: "local//A".to_string(),
        };
        let out = localize_record(&status, &dir.join("backups"), &sel, "A", "A", true).unwrap();
        assert!(out.path_updated);
        assert!(!out.record_added);
        assert!(out.workshop_id_cleared, "local 记录的 WorkshopID 必须置 0");
        assert!(out.unsub_cleared);

        let value: Value = serde_json::from_str(&fs::read_to_string(&status).unwrap()).unwrap();
        let mods = value["Mods"].as_array().unwrap();
        assert_eq!(mods.len(), 1);
        assert_eq!(mods[0]["Path"], Value::String("local//A".to_string()));
        assert_eq!(mods[0]["Enabled"], Value::Bool(true));
        assert_eq!(
            mods[0]["WorkshopID"],
            serde_json::json!(0),
            "local 记录的 WorkshopID 必须为 0（否则游戏会反向同步为订阅）"
        );
        assert_eq!(
            mods[0]["CheckSum"],
            Value::String("12".to_string()),
            "CheckSum 不得改写"
        );
        assert_eq!(value["Unsub"], serde_json::json!(["999"]), "只清掉自己的 ID");

        // 已就位后再跑：不动文件
        let again = localize_record(&status, &dir.join("backups"), &sel, "A", "A", true).unwrap();
        assert!(
            !again.path_updated && !again.record_added && !again.workshop_id_cleared && !again.unsub_cleared
        );
        assert!(again.backup_path.is_none());

        // 记录不存在（游戏把它清了）：按游戏格式新建一条，WorkshopID 写 0
        let sel2 = ModSelector {
            workshop_id: Some(4242),
            path: "local//B".to_string(),
        };
        let added = localize_record(&status, &dir.join("backups"), &sel2, "B", "B", true).unwrap();
        assert!(added.record_added);
        let value: Value = serde_json::from_str(&fs::read_to_string(&status).unwrap()).unwrap();
        let hit = value["Mods"].as_array().unwrap()
            .iter()
            .find(|r| r["Path"] == serde_json::json!("local//B"))
            .unwrap();
        assert_eq!(hit["WorkshopID"], serde_json::json!(0));
        assert_eq!(hit["Enabled"], Value::Bool(true));
        assert_eq!(hit["CheckSum"], Value::String("0".to_string()));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn register_mod_appends_once_and_is_idempotent() {
        let (dir, status) = fixture("register");
        let rec = NewRecord {
            workshop_id: 424242,
            title: "New Mod".to_string(),
            path: "subscribed//424242_New Mod".to_string(),
            enabled: true,
        };

        let first = register_mod(&status, &dir.join("backups"), &rec, true).unwrap();
        assert!(first.added);
        assert!(!first.already_present);
        assert!(first.path_fixed.is_none());
        assert!(first.backup_path.is_some());

        let value: Value = serde_json::from_str(&fs::read_to_string(&status).unwrap()).unwrap();
        let mods = value["Mods"].as_array().unwrap();
        assert_eq!(mods.len(), 4, "只追加一条");
        let added = mods.last().unwrap();
        assert_eq!(added["CheckSum"], Value::String("0".to_string()));
        assert_eq!(added["Enabled"], Value::Bool(true), "新装模组默认启用");
        assert_eq!(
            added["Path"],
            Value::String("subscribed//424242_New Mod".to_string())
        );
        assert_eq!(added["Priority"], serde_json::json!(1));
        assert_eq!(added["PublishID"], serde_json::json!(0));
        assert_eq!(added["Title"], Value::String("New Mod".to_string()));
        assert_eq!(added["WorkshopID"], serde_json::json!(424242));
        let last_update = added["LastUpdate"].as_str().expect("LastUpdate 必须是字符串");
        assert!(last_update.parse::<i64>().unwrap() > 0);
        assert_eq!(value["Unsub"], serde_json::json!(["999"]));

        // 幂等：第二次不写文件、不备份
        let before = fs::read_to_string(&status).unwrap();
        let second = register_mod(&status, &dir.join("backups"), &rec, true).unwrap();
        assert!(!second.added);
        assert!(second.already_present);
        assert!(second.backup_path.is_none());
        assert_eq!(fs::read_to_string(&status).unwrap(), before);

        // 标题变了 → 目录名变了 → 只修 Path/Title，CheckSum 等字段一律不动
        let renamed = NewRecord {
            workshop_id: 424242,
            title: "New Mod v2".to_string(),
            path: "subscribed//424242_New Mod v2".to_string(),
            enabled: true,
        };
        let third = register_mod(&status, &dir.join("backups"), &renamed, true).unwrap();
        assert_eq!(
            third.path_fixed.as_deref(),
            Some("subscribed//424242_New Mod v2")
        );
        let value: Value = serde_json::from_str(&fs::read_to_string(&status).unwrap()).unwrap();
        let mods = value["Mods"].as_array().unwrap();
        assert_eq!(mods.len(), 4);
        let hit = mods
            .iter()
            .find(|r| r["WorkshopID"] == serde_json::json!(424242))
            .unwrap();
        assert_eq!(
            hit["Path"],
            Value::String("subscribed//424242_New Mod v2".to_string())
        );
        assert_eq!(hit["Title"], Value::String("New Mod v2".to_string()));
        assert_eq!(hit["CheckSum"], Value::String("0".to_string()));
        assert_eq!(hit["Enabled"], Value::Bool(true));

        let _ = fs::remove_dir_all(&dir);
    }

    /// 真实 mod-status.json 上验证「安装登记」：只在临时副本上操作，绝不触碰游戏目录
    #[test]
    fn real_status_file_register_on_copy() {
        let real = PathBuf::from(r"F:\Games\AoE2DE\mod-status.json");
        let Ok(raw) = fs::read(&real) else {
            eprintln!("跳过：本机没有 {}", real.display());
            return;
        };
        let dir = std::env::temp_dir().join(format!("aoe2mm-presets-real-reg-{}", now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let status = dir.join(STATUS_FILE);
        fs::write(&status, &raw).unwrap();

        let before: Value = serde_json::from_slice(strip_bom(&raw)).unwrap();
        let before_mods = before["Mods"].as_array().unwrap().clone();

        let rec = NewRecord {
            workshop_id: 999_999_991,
            title: "Aoe2MM Register Probe".to_string(),
            path: "subscribed//999999991_Aoe2MM Register Probe".to_string(),
            enabled: true,
        };
        let out = register_mod(&status, &dir.join("backups"), &rec, true).unwrap();
        assert!(out.added, "真实文件上应新增一条记录");
        assert!(out.backup_path.is_some());

        let after: Value = serde_json::from_slice(strip_bom(&fs::read(&status).unwrap())).unwrap();
        let after_mods = after["Mods"].as_array().unwrap();
        assert_eq!(after_mods.len(), before_mods.len() + 1, "只能多一条");
        assert_eq!(after["Unsub"], before["Unsub"], "Unsub 必须原样保留");

        // 原有记录必须逐条一致（不得重写、不得丢掉未知字段）
        for (index, old) in before_mods.iter().enumerate() {
            assert_eq!(&after_mods[index], old, "第 {index} 条记录被意外修改");
        }

        let added = after_mods.last().unwrap();
        assert_eq!(added["WorkshopID"], serde_json::json!(999_999_991));
        assert_eq!(
            added["Path"],
            Value::String("subscribed//999999991_Aoe2MM Register Probe".to_string())
        );
        assert_eq!(added["Enabled"], Value::Bool(true));
        assert_eq!(added["CheckSum"], Value::String("0".to_string()));
        assert_eq!(added["Priority"], serde_json::json!(1));
        assert_eq!(added["PublishID"], serde_json::json!(0));

        // 重复登记：不写文件
        let again = register_mod(&status, &dir.join("backups"), &rec, true).unwrap();
        assert!(!again.added);
        assert!(again.backup_path.is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    /// 真实 mod-status.json 回归：只在临时副本上操作，绝不触碰游戏目录
    #[test]
    fn real_status_file_round_trip_on_copy() {
        let real = PathBuf::from(r"F:\Games\AoE2DE\mod-status.json");
        let Ok(raw) = fs::read(&real) else {
            eprintln!("跳过：本机没有 {}", real.display());
            return;
        };
        let dir = std::env::temp_dir().join(format!("aoe2mm-presets-real-{}", now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let status = dir.join(STATUS_FILE);
        fs::write(&status, &raw).unwrap();

        let before: Value = serde_json::from_slice(strip_bom(&raw)).unwrap();
        let records = before
            .get("Mods")
            .and_then(|m| m.as_array())
            .cloned()
            .unwrap_or_default();
        assert!(!records.is_empty(), "真实文件里应有模组记录");
        let target = records
            .iter()
            .find(|r| r.get("Enabled").and_then(|v| v.as_bool()) == Some(false))
            .expect("真实文件里应当有被禁用的模组");
        let workshop_id = target.get("WorkshopID").and_then(as_u64).unwrap();
        let path = target.get("Path").and_then(|p| p.as_str()).unwrap().to_string();
        let checksum = target.get("CheckSum").cloned().unwrap();
        let last_update = target.get("LastUpdate").cloned().unwrap();
        let priority = target.get("Priority").cloned().unwrap();

        let items = vec![PresetItem {
            workshop_id: Some(workshop_id),
            path: path.clone(),
            title: target.get("Title").and_then(|t| t.as_str()).unwrap_or("").to_string(),
            priority: None,
            kind: "subscribed".to_string(),
        }];
        let report = apply_items(&status, &dir.join("backups"), &items, true).unwrap();
        assert_eq!(report.restored, 1);
        assert_eq!(report.already_enabled, 0);
        assert!(report.not_in_status.is_empty());

        let after_raw = fs::read(&status).unwrap();
        // 覆盖式：写入后整个文件里只有预设那一条是启用的
        assert_eq!(report.total_enabled_after, 1, "覆盖式应用后只应剩下预设中的模组启用");
        let before_enabled = records
            .iter()
            .filter(|r| r.get("Enabled").and_then(|v| v.as_bool()) == Some(true))
            .count();
        assert_eq!(report.disabled, before_enabled, "原有启用项（不含目标）应全部被禁用");
        let after: Value = serde_json::from_slice(&after_raw).unwrap();
        let after_mods = after.get("Mods").and_then(|m| m.as_array()).unwrap();
        assert_eq!(after_mods.len(), records.len(), "记录条数不得变化");
        assert_eq!(after.get("Unsub"), before.get("Unsub"), "Unsub 必须原样保留");
        let hit = after_mods
            .iter()
            .find(|r| r.get("Path").and_then(|p| p.as_str()) == Some(path.as_str()))
            .unwrap();
        assert_eq!(hit.get("Enabled"), Some(&Value::Bool(true)));
        assert_eq!(hit.get("CheckSum"), Some(&checksum));
        assert_eq!(hit.get("LastUpdate"), Some(&last_update));
        assert_eq!(hit.get("Priority"), Some(&priority));

        let backup = report.backup_path.unwrap();
        assert_eq!(fs::read(&backup).unwrap(), raw, "备份必须是原始字节");

        let _ = fs::remove_dir_all(&dir);
    }

    // ---------------- v0.2：拖拽排序 ----------------

    #[test]
    fn reorder_writes_contiguous_priority_and_keeps_other_fields() {
        let (dir, status) = fixture("order");
        // 只提交两条（模拟另有一条没被前端列出），它必须被挪到末尾而不是丢失
        let ordered = vec![
            "local:9_Local".to_string(),
            "subscribed:20505_A".to_string(),
        ];
        let out = reorder_priority(&status, &dir.join("backups"), &ordered, true).unwrap();
        assert!(out.wrote);
        assert_eq!(out.updated, 2);
        assert_eq!(out.total, 3);
        assert_eq!(out.unlisted, vec!["subscribed//38825_B".to_string()]);
        assert!(out.backup_path.is_some());

        let value: Value = serde_json::from_str(&fs::read_to_string(&status).unwrap()).unwrap();
        let mods = value["Mods"].as_array().unwrap();
        // v1.2：数组本身也按新顺序重排，启用项物理前置
        assert_eq!(
            mods[0]["Path"],
            Value::String("local//9_Local".to_string()),
            "local 被拖到第一位"
        );
        assert_eq!(mods[0]["Priority"], serde_json::json!(1));
        assert_eq!(mods[1]["Priority"], serde_json::json!(2));
        assert_eq!(
            mods[2]["Path"],
            Value::String("subscribed//38825_B".to_string()),
            "未提交的记录排在末尾"
        );
        assert_eq!(mods[2]["Priority"], serde_json::json!(3));
        // Priority 之外一切原样透传
        assert_eq!(mods[1]["Enabled"], Value::Bool(false));
        assert_eq!(mods[1]["CheckSum"], Value::String("3591523155".to_string()));
        assert_eq!(mods[1]["Extra"], serde_json::json!({"Keep": 1}));
        assert_eq!(mods[0]["Enabled"], Value::Bool(true));
        assert_eq!(value["Unsub"], serde_json::json!(["999"]));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reorder_is_noop_when_order_already_matches() {
        let (dir, status) = fixture("noop");
        let ordered = vec![
            "subscribed:20505_A".to_string(),
            "subscribed:38825_B".to_string(),
            "local:9_Local".to_string(),
        ];
        let out = reorder_priority(&status, &dir.join("backups"), &ordered, true).unwrap();
        assert!(!out.wrote, "顺序没变就不该写盘");
        assert!(out.backup_path.is_none());
        assert_eq!(out.updated, 0);
        assert_eq!(fs::read_to_string(&status).unwrap(), SAMPLE);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reorder_rejects_invalid_ids_without_writing() {
        let (dir, status) = fixture("reject");
        let backups = dir.join("backups");

        let err = reorder_priority(&status, &backups, &["local:不存在".to_string()], true)
            .unwrap_err();
        assert!(err.starts_with("aoe2mm:err:preset.reorderMissing"), "{err}");

        let err = reorder_priority(
            &status,
            &backups,
            &["local:9_Local".to_string(), "local:9_Local".to_string()],
            true,
        )
        .unwrap_err();
        assert!(err.starts_with("aoe2mm:err:preset.reorderDuplicate"), "{err}");

        let err = reorder_priority(&status, &backups, &["../evil:9_Local".to_string()], true)
            .unwrap_err();
        assert!(err.starts_with("aoe2mm:err:preset.invalidSelectorKind"), "{err}");

        assert_eq!(fs::read_to_string(&status).unwrap(), SAMPLE, "报错时不得写盘");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 预设里有两个数据模组 + 一个普通模组：
    /// 只允许加载顺序最前（Priority 最小）的那个数据模组被启用，其余强制跳过。
    #[test]
    fn preset_keeps_only_first_data_mod() {
        let dir = std::env::temp_dir().join(format!("aoe2mm-presets-datamod-{}", now_ms()));
        let _ = fs::remove_dir_all(&dir);
        // 真实模组目录形状：<root>/<kind>/<folder>/_common/dat/empires2_x2_p1.dat
        let data_a = dir.join("subscribed").join("100_DataA");
        let data_b = dir.join("subscribed").join("200_DataB");
        let normal = dir.join("local").join("LocalUI");
        fs::create_dir_all(data_a.join("_common/dat")).unwrap();
        fs::create_dir_all(data_b.join("_common/dat")).unwrap();
        fs::create_dir_all(normal.join("widgetui")).unwrap();
        fs::write(data_a.join("_common/dat/empires2_x2_p1.dat"), b"x").unwrap();
        fs::write(data_b.join("_common/dat/empires2_x2_p1.dat"), b"x").unwrap();
        fs::write(normal.join("widgetui/a.json"), "{}").unwrap();

        let status = dir.join(STATUS_FILE);
        let sample = r#"{"Mods":[{"Enabled":false,"Path":"subscribed//100_DataA","Priority":2,"Title":"DataA","WorkshopID":100},{"Enabled":false,"Path":"subscribed//200_DataB","Priority":1,"Title":"DataB","WorkshopID":200},{"Enabled":false,"Path":"local//LocalUI","Priority":3,"Title":"LocalUI","WorkshopID":0}]}"#;
        fs::write(&status, sample).unwrap();

        // items 故意把 DataA 放前面：裁决必须看 Priority，而不是预设列表顺序
        let items = vec![
            PresetItem {
                workshop_id: Some(100),
                path: "subscribed//100_DataA".to_string(),
                title: "DataA".to_string(),
                priority: Some(2),
                kind: "subscribed".to_string(),
            },
            PresetItem {
                workshop_id: Some(200),
                path: "subscribed//200_DataB".to_string(),
                title: "DataB".to_string(),
                priority: Some(1),
                kind: "subscribed".to_string(),
            },
            PresetItem {
                workshop_id: Some(0),
                path: "local//LocalUI".to_string(),
                title: "LocalUI".to_string(),
                priority: Some(3),
                kind: "local".to_string(),
            },
        ];

        let report = apply_items(&status, &dir.join("backups"), &items, true).unwrap();
        assert_eq!(report.skipped_data_mods, 1, "两个数据模组只允许一个");
        assert_eq!(report.skipped_data_mod_titles, vec!["DataA".to_string()]);
        assert_eq!(report.restored, 2, "只启用 DataB + LocalUI");
        assert!(report.not_in_status.is_empty(), "被跳过的条目仍是“找到了记录”");

        let value: Value = serde_json::from_str(&fs::read_to_string(&status).unwrap()).unwrap();
        let mods = value["Mods"].as_array().unwrap();
        let enabled_of = |path: &str| {
            mods.iter()
                .find(|record| record["Path"] == serde_json::json!(path))
                .and_then(|record| record["Enabled"].as_bool())
                .unwrap_or(false)
        };
        assert!(enabled_of("subscribed//200_DataB"), "Priority 最小的数据模组必须保留");
        assert!(!enabled_of("subscribed//100_DataA"), "第二个数据模组必须被跳过");
        assert!(enabled_of("local//LocalUI"), "非数据模组不受影响，照常启用");
        assert_eq!(report.total_enabled_after, 2);

        // 再应用一次（已一致）：不写盘，但跳过数量必须如实上报
        let again = apply_items(&status, &dir.join("backups"), &items, true).unwrap();
        assert!(!again.wrote, "已一致时不应写盘");
        assert_eq!(again.skipped_data_mods, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    // ---------------- R239 presets.json 写入安全 ----------------

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aoe2mm-presets-save-{tag}-{}", now_ms()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn store_with(name: &str) -> Store {
        let mut store = Store::default();
        store.presets.push(Preset {
            id: format!("id-{name}"),
            name: name.to_string(),
            created_at_ms: 1,
            updated_at_ms: 2,
            items: vec![PresetItem {
                workshop_id: Some(20505),
                path: "subscribed//20505_A".to_string(),
                title: "A".to_string(),
                priority: Some(1),
                kind: "subscribed".to_string(),
            }],
        });
        store
    }

    fn backup_files(dir: &Path) -> Vec<String> {
        let backups = dir.join(BACKUP_DIR);
        if !backups.exists() {
            return Vec::new();
        }
        let mut names: Vec<String> = fs::read_dir(&backups)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        names
    }

    fn tmp_leftovers(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|n| n.ends_with(".tmp"))
            .collect()
    }

    #[test]
    fn save_backs_up_original_bytes_before_overwrite() {
        let dir = tmp_dir("backup");
        let path = dir.join(FILE_NAME);
        let original = serde_json::to_string_pretty(&store_with("old")).unwrap();
        fs::write(&path, &original).unwrap();

        save(&path, &store_with("new")).unwrap();

        let names = backup_files(&dir);
        assert_eq!(names.len(), 1, "应恰好生成一份预设备份：{names:?}");
        assert!(names[0].starts_with("presets-"), "备份命名必须能区分预设备份：{names:?}");
        let backup_bytes = fs::read(dir.join(BACKUP_DIR).join(&names[0])).unwrap();
        assert_eq!(backup_bytes, original.as_bytes(), "备份必须是原文件的原始字节");

        let saved = load(&path);
        assert_eq!(saved.presets.len(), 1);
        assert_eq!(saved.presets[0].name, "new", "正式文件应写入新内容");
        assert!(tmp_leftovers(&dir).is_empty(), "成功路径不留临时文件");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_aborts_and_keeps_file_when_backup_cannot_be_created() {
        let dir = tmp_dir("backup-fail");
        let path = dir.join(FILE_NAME);
        let original = serde_json::to_string_pretty(&store_with("old")).unwrap();
        fs::write(&path, &original).unwrap();
        // 用同名文件占住 backups 目录 → create_dir_all 必然失败
        fs::write(dir.join(BACKUP_DIR), b"not a dir").unwrap();

        let err = save(&path, &store_with("new")).unwrap_err();

        assert!(err.contains("preset.backupDirCreateFailed"), "应是备份目录创建失败：{err}");
        assert_eq!(fs::read(&path).unwrap(), original.as_bytes(), "备份失败必须中止，原文件不变");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn first_save_without_existing_file_creates_no_fake_backup() {
        let dir = tmp_dir("first");
        let path = dir.join(FILE_NAME);

        save(&path, &store_with("first")).unwrap();

        assert!(backup_files(&dir).is_empty(), "首次创建不应伪造备份");
        assert_eq!(load(&path).presets[0].name, "first");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_refuses_to_overwrite_corrupt_file() {
        let dir = tmp_dir("corrupt");
        let path = dir.join(FILE_NAME);
        let broken = b"{ this is not json";
        fs::write(&path, broken).unwrap();

        let err = save(&path, &store_with("new")).unwrap_err();

        assert!(err.contains("preset.corrupt"), "损坏文件必须报 preset.corrupt：{err}");
        assert_eq!(fs::read(&path).unwrap(), broken, "损坏文件不得被整份覆盖");
        assert!(backup_files(&dir).is_empty(), "拒绝写入时不必产出备份");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tmp_write_failure_keeps_original_untouched() {
        let dir = tmp_dir("tmp-fail");
        let path = dir.join(FILE_NAME);
        let original = serde_json::to_string_pretty(&store_with("old")).unwrap();
        fs::write(&path, &original).unwrap();

        crate::atomic::fail_next_for_tests(Stage::WriteTmp);
        let err = save(&path, &store_with("new")).unwrap_err();

        assert!(err.contains("preset.saveTmpFailed"), "临时文件失败应报 saveTmpFailed：{err}");
        assert_eq!(fs::read(&path).unwrap(), original.as_bytes(), "原文件必须保持不变");
        assert!(tmp_leftovers(&dir).is_empty(), "失败路径必须清掉临时文件");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn replace_failure_keeps_original_and_backup() {
        let dir = tmp_dir("rename-fail");
        let path = dir.join(FILE_NAME);
        let original = serde_json::to_string_pretty(&store_with("old")).unwrap();
        fs::write(&path, &original).unwrap();

        crate::atomic::fail_next_for_tests(Stage::Rename);
        let err = save(&path, &store_with("new")).unwrap_err();

        assert!(err.contains("preset.saveReplaceFailed"), "替换失败应报 saveReplaceFailed：{err}");
        assert_eq!(fs::read(&path).unwrap(), original.as_bytes(), "原文件必须保持不变");
        let names = backup_files(&dir);
        assert_eq!(names.len(), 1, "替换失败后备份仍须保留：{names:?}");
        assert_eq!(
            fs::read(dir.join(BACKUP_DIR).join(&names[0])).unwrap(),
            original.as_bytes()
        );
        assert!(tmp_leftovers(&dir).is_empty(), "失败路径必须清掉临时文件");
        let _ = fs::remove_dir_all(&dir);
    }

    // ---------------- R239-A 备份完整性补充核查 ----------------

    #[test]
    fn backup_verify_rejects_same_length_different_content() {
        let dir = tmp_dir("verify");
        let path = dir.join(FILE_NAME);
        let original = serde_json::to_string_pretty(&store_with("old")).unwrap();
        fs::write(&path, &original).unwrap();

        // 注入：备份落盘后在内存里改一个字节，长度完全不变
        corrupt_backup_for_tests();
        let err = save(&path, &store_with("new")).unwrap_err();

        assert!(err.contains("preset.backupVerifyFailed"), "同长度不同内容必须被识别：{err}");
        assert_eq!(fs::read(&path).unwrap(), original.as_bytes(), "校验失败时正式文件必须保持不变");
        assert!(
            backup_files(&dir).is_empty(),
            "校验失败的坏备份应被清理，不能留下冒充有效备份：{:?}",
            backup_files(&dir)
        );
        assert!(tmp_leftovers(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn existing_backups_are_never_overwritten() {
        let dir = tmp_dir("no-clobber");
        let path = dir.join(FILE_NAME);
        let original = serde_json::to_string_pretty(&store_with("old")).unwrap();
        fs::write(&path, &original).unwrap();
        let backups = dir.join(BACKUP_DIR);
        fs::create_dir_all(&backups).unwrap();
        let decoy = backups.join("presets-1.json");
        fs::write(&decoy, b"{\"keep\":true}").unwrap();

        save(&path, &store_with("new")).unwrap();

        assert_eq!(fs::read(&decoy).unwrap(), b"{\"keep\":true}", "已有备份不得被覆盖");
        assert_eq!(backup_files(&dir).len(), 2, "新备份应另起名字");
        let _ = fs::remove_dir_all(&dir);
    }
}
