//! 待完成的 `mod-status.json` 登记任务（`pending_registrations.json`）。
//!
//! 背景：游戏（`AoE2DE_s.exe` / `AoE2DE.exe`）运行期间，`mod-status.json` 可能被游戏
//! 重写，因此状态文件写入在叶子层有进程门禁（见 `presets::ensure_game_closed`）。
//! 安装流程里模组文件已经移动到 `subscribed/` 或 `local/`，但状态登记被门禁拒绝时，
//! 不能再依赖同一个被禁止的写入做回退/重试，否则会留下「文件已就位、状态未知」的不一致。
//!
//! 本模块是管理器**自己的数据**（落在数据根，不写游戏目录）：把「文件已就位、登记待完成」
//! 的任务持久化下来；游戏退出后由 `reconcile` 重新读取最新状态文件合并登记，成功才清除任务，
//! 失败保留待下一轮重试。
//!
//! 幂等约定：
//! - 同一模组按 `key` 去重（WorkshopID>0 用 ID，本地模组用 `local:<folder>`）；
//! - 登记复用 `presets::register_mod` / `localize_record`，二者本身按 Path/ID 命中且不重复追加；
//! - 登记只删本队列里的记录，**绝不删除或移动任何模组目录**；目录已不存在时只丢弃孤儿记录。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::atomic;
use crate::presets;
use crate::scan::now_ms;
use crate::user_err;

pub const FILE_NAME: &str = "pending_registrations.json";

/// 与 `metadata.rs` 同一思路：整份载入再整份写回，锁只覆盖本模块写入口。
static IO_LOCK: Mutex<()> = Mutex::new(());

/// 快照结构版本号：结构大改时递增，便于将来迁移。
const SCHEMA_VERSION: u32 = 1;

/// 一条待处理任务。
///
/// 两个生命周期阶段严格区分（R280）：
/// - [`Phase::StatusPending`]：R278 语义，文件**已经在** `local/` 或 `subscribed/`，
///   只差游戏退出后把记录合并进 `mod-status.json`；不允许重新移动或下载。
/// - [`Phase::StagedInstall`]：R280 语义，游戏运行期间只下载并解压到独立暂存目录，
///   **尚未进入正式目录、未写状态**，等待用户在游戏退出后手动点击安装。
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PendingEntry {
    /// 去重键：WorkshopID 字符串；本地模组（WorkshopID=0）用 `local:<folder_name>`
    pub key: String,
    /// 生命周期阶段；旧版记录（无此字段）反序列化默认为 `status_pending`
    #[serde(default)]
    pub phase: Phase,
    pub workshop_id: i64,
    pub title: String,
    /// 磁盘实际落点目录名（`local/` 或 `subscribed/` 下的单层文件夹名）。
    /// `staged_install` 阶段尚未移动，可能为空。
    #[serde(default)]
    pub folder_name: String,
    /// `"local"` | `"subscribed"`，登记时的实际落点；`staged_install` 阶段可能为空。
    #[serde(default)]
    pub kind: String,
    /// `mod-status.json` 的 Path 形态，如 `subscribed//615519_Fate Joan of Arc`；
    /// `staged_install` 阶段为空。
    #[serde(default)]
    pub path: String,
    pub enabled: bool,
    pub created_at_ms: i64,
    /// 已尝试处理次数（仅用于排查，不做上限熔断）
    #[serde(default)]
    pub attempts: u32,
    /// 最近一次处理失败的错误信封（原始协议串，界面展示时再翻译）
    #[serde(default)]
    pub last_error: Option<String>,
    /// `staged_install`：解压并补全 info/缩略图后的暂存模组根目录（绝对路径）。
    #[serde(default)]
    pub staging_dir: Option<String>,
    /// `staged_install`：安装时是否允许覆盖已有目录（用户当次勾选）。
    #[serde(default)]
    pub force: bool,
    /// `staged_install`：安装成功后写分类元数据所需的官方标签。
    #[serde(default)]
    pub tag_ids: Option<Vec<i64>>,
    #[serde(default)]
    pub tag_names: Option<Vec<String>>,
    /// `staged_install`：info.json 补全所需作者 / 描述 / 缩略图地址。
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub thumbnail_url: Option<String>,
    /// `status_pending`：文件已在正式目录且 `mod-status.json` 已写入成功，
    /// 但随后写分类元数据失败。为真时手动「完成登记」必须补做元数据登记，
    /// 不能只重放状态文件就宣布恢复完成。
    #[serde(default)]
    pub metadata_pending: bool,
}

/// 待处理任务阶段（序列化为 snake_case 字符串，落盘后不轻易改名）。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// 文件已在正式目录，等待合并 `mod-status.json`（R278 遗留）。
    StatusPending,
    /// 仅下载解压到暂存目录，等待用户手动安装（R280）。
    StagedInstall,
}

impl Default for Phase {
    fn default() -> Self {
        // 旧版 pending_registrations.json 全部是「文件已就位、待登记」语义。
        Phase::StatusPending
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Store {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub entries: Vec<PendingEntry>,
}

fn default_version() -> u32 {
    SCHEMA_VERSION
}

/// 登记结果：成功 / 游戏运行中跳过 / 失败保留 / 孤儿记录丢弃。
#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileReport {
    /// 本轮成功登记并已清除的任务 key
    pub registered: Vec<String>,
    /// 游戏仍在运行、本轮跳过的任务 key
    pub skipped_game_running: Vec<String>,
    /// 登记失败、保留待下一轮的任务
    pub failed: Vec<PendingFailure>,
    /// 目录已不存在而丢弃的孤儿记录 key（未触碰任何目录）
    pub dropped_orphan: Vec<String>,
    /// 本轮结束后仍挂在队列里的任务
    pub pending: Vec<PendingEntry>,
    /// 检测到游戏仍在运行（全部跳过）
    pub game_running: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PendingFailure {
    pub key: String,
    pub error: String,
}

/// 去重键：WorkshopID>0 用 ID；本地模组用 `local:<folder>`，避免 ID=0 互相覆盖。
pub fn entry_key(workshop_id: i64, folder_name: &str) -> String {
    if workshop_id > 0 {
        workshop_id.to_string()
    } else {
        format!("local:{folder_name}")
    }
}

pub fn path_for(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    crate::data_root(app).map(|dir| dir.join(FILE_NAME))
}

/// R280 暂存目录名：`<mod_root>/.aoe2mm-staging/pending-install/`。
/// 与在线安装的一次性 `<id>-<ts>` 解压目录、本地导入的 `import-*` 平级；
/// 启动清理（`import::cleanup_stale_staging`）只删 `import-*`，不会清理本目录。
pub const STAGING_DIR_NAME: &str = "pending-install";

/// 暂存根目录：必须与 `subscribed/` / `local/` 同在游戏模组根下，
/// `install::install` 的同卷原子改名与 `strip_prefix(mods_root)` 才成立。
pub fn staging_root(mod_root: &Path) -> PathBuf {
    mod_root.join(".aoe2mm-staging").join(STAGING_DIR_NAME)
}

/// 校验任务键只含安全文件名字符，并返回 `<staging_root>/<key>`。
///
/// 在线暂存任务键恒为数字 WorkshopID；同时放行 `_` / `-` 以兼容将来的稳定 ID。
/// 拒绝路径分隔符、`.` / `..` 与空白，避免路径穿越和任意目录写入。
pub fn safe_staging_dir(mod_root: &Path, key: &str) -> Result<PathBuf, String> {
    let key = key.trim();
    let safe = !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !safe || key == "." || key == ".." {
        // 复用既有暂存越界错误码（五语已登记），本轮不新增 i18n key。
        return Err(user_err("install.stagingOutsideRoot", json!({})));
    }
    let root = staging_root(mod_root);
    let candidate = root.join(key);

    // 目录已存在时，再要求规范化路径仍在暂存根内（防御符号链接等边界）。
    if let (Ok(root_canon), Ok(dir_canon)) = (root.canonicalize(), candidate.canonicalize()) {
        if !dir_canon.starts_with(&root_canon) {
            return Err(user_err("install.stagingOutsideRoot", json!({})));
        }
    }
    Ok(candidate)
}

/// 两个已规范化路径是否指向同一目录。
///
/// Windows 上 `canonicalize` 返回 `\\?\` 扩展路径，且盘符 / 目录大小写与分隔符写法
/// 可能与配置字符串不同；这里按「统一分隔符 + 去掉尾部分隔符 + 忽略大小写」比较，
/// 避免把同一目录误判成两个。
fn same_canonical_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    let norm = |p: &Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_string()
    };
    let (a, b) = (norm(a), norm(b));
    if cfg!(windows) {
        a.eq_ignore_ascii_case(&b)
    } else {
        a == b
    }
}

/// 计算手动安装（第二阶段）应当使用的暂存载荷路径，并核对持久化记录（R280-L4）。
///
/// 为什么不能直接把记录里的 `staging_dir` 交给 `install::install`：
/// 那条路径经过 `canonicalize` 会带 Windows `\\?\` 扩展前缀，而 `install::install`
/// 用 `strip_prefix(mods_root)` 做**词法**包含判断（`Prefix::VerbatimDisk` 与
/// `Prefix::Disk` 不相等），必然报「暂存目录必须位于模组根目录内」。
///
/// 因此本函数固定返回 **由当前 `mod_root` + `key` 重新计算** 的路径：
///   - 它一定词法上位于 `mod_root` 之内，`strip_prefix` 与同卷原子改名前提成立；
///   - `recorded` 只作为**核对线索**：规范化后必须与应然路径是同一目录，
///     否则说明配置变化或记录被改过，返回不兼容错误并保留记录与文件，不做任何搬迁。
pub fn resolve_staged_payload(
    mod_root: &Path,
    key: &str,
    recorded: &Path,
) -> Result<PathBuf, String> {
    // 键字符合法与暂存根归属由 safe_staging_dir 统一把关（不放松任何校验）。
    let expected = safe_staging_dir(mod_root, key)?;
    let expected_canon = expected.canonicalize().map_err(|_| {
        user_err(
            "install.sourceNotExist",
            json!({ "path": expected.display().to_string() }),
        )
    })?;
    if !expected_canon.is_dir() {
        return Err(user_err(
            "install.sourceNotExist",
            json!({ "path": expected.display().to_string() }),
        ));
    }
    if recorded.as_os_str().is_empty() {
        return Err(user_err(
            "pending.stagingPathIncompatible",
            json!({ "path": "", "expected": expected.display().to_string() }),
        ));
    }
    let recorded_canon = recorded.canonicalize().map_err(|_| {
        user_err(
            "pending.stagingPathIncompatible",
            json!({
                "path": recorded.display().to_string(),
                "expected": expected.display().to_string(),
            }),
        )
    })?;
    if !same_canonical_path(&recorded_canon, &expected_canon) {
        return Err(user_err(
            "pending.stagingPathIncompatible",
            json!({
                "path": recorded.display().to_string(),
                "expected": expected.display().to_string(),
            }),
        ));
    }
    Ok(expected)
}

/// 用「已下载、已解压、已校验」的新载荷替换同一任务的旧暂存载荷（R280-L3）。
///
/// 顺序固定为：**旧目录先改名为备份 → 新载荷改名就位 → 返回备份路径**。
/// 绝不先删除旧目录；任一步失败都把旧载荷恢复原位，保证任何时刻磁盘上都有一份可用载荷。
/// 备份由调用方在持久化成功后用 [`discard_replaced_payload`] 清理；
/// 若持久化失败，调用方用 [`rollback_staged_payload`] 还原到替换前的状态。
pub fn replace_staged_payload(
    new_payload: &Path,
    staged_dir: &Path,
) -> Result<Option<PathBuf>, String> {
    if !new_payload.is_dir() {
        return Err(user_err(
            "install.sourceNotExist",
            json!({ "path": new_payload.display().to_string() }),
        ));
    }
    // 暂存根可能尚未创建（首次暂存）；只创建缺失的父目录，不清空、不覆盖。
    if let Some(parent) = staged_dir.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            user_err(
                "pending.createDirFailed",
                json!({ "path": parent.display().to_string(), "error": e.to_string() }),
            )
        })?;
    }

    let mut backup: Option<PathBuf> = None;
    if staged_dir.exists() {
        let name = staged_dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "staged".to_string());
        let bak = staged_dir.with_file_name(format!("{name}.bak-{}", now_ms()));
        fs::rename(staged_dir, &bak).map_err(|e| {
            user_err(
                "install.renameFailed",
                json!({ "path": bak.display().to_string(), "error": e.to_string() }),
            )
        })?;
        backup = Some(bak);
    }

    if let Err(e) = fs::rename(new_payload, staged_dir) {
        // 新载荷就位失败：把旧载荷搬回原位，绝不留下「旧的不在、新的也没到」的空档。
        if let Some(bak) = backup.as_ref() {
            if let Err(restore) = fs::rename(bak, staged_dir) {
                log::error!(
                    target: "pending-registry",
                    "暂存载荷替换失败且旧载荷恢复失败：{} -> {}：{restore}",
                    bak.display(),
                    staged_dir.display()
                );
            }
        }
        return Err(user_err(
            "install.renameFailed",
            json!({ "path": staged_dir.display().to_string(), "error": e.to_string() }),
        ));
    }
    Ok(backup)
}

/// 替换并持久化都成功后，删除旧载荷备份（失败只记日志，不影响安装状态）。
pub fn discard_replaced_payload(backup: &Option<PathBuf>) {
    if let Some(bak) = backup {
        if let Err(e) = fs::remove_dir_all(bak) {
            log::warn!(
                target: "pending-registry",
                "清理旧暂存载荷备份失败（可手动删除）：{}：{e}",
                bak.display()
            );
        }
    }
}

/// 替换成功但持久化失败时回滚：新载荷退回原处，旧载荷恢复为正式暂存载荷。
pub fn rollback_staged_payload(new_payload: &Path, staged_dir: &Path, backup: &Option<PathBuf>) {
    if staged_dir.is_dir() && !new_payload.exists() {
        let _ = fs::rename(staged_dir, new_payload);
    }
    if let Some(bak) = backup {
        if bak.is_dir() && !staged_dir.exists() {
            if let Err(e) = fs::rename(bak, staged_dir) {
                log::error!(
                    target: "pending-registry",
                    "回滚旧暂存载荷失败（旧载荷仍在备份目录，未丢失）：{}：{e}",
                    bak.display()
                );
            }
        }
    }
}

/// 读取指定任务（任意阶段）；不存在返回错误。
pub fn get_for_app(app: &tauri::AppHandle, key: &str) -> Result<PendingEntry, String> {
    let path = path_for(app)?;
    load(&path)
        .entries
        .into_iter()
        .find(|e| e.key == key)
        .ok_or_else(|| {
            user_err(
                "pending.taskFailed",
                json!({ "error": format!("pending task not found: {key}") }),
            )
        })
}

/// 手动命令的纯选择逻辑：只接受指定 key 且阶段匹配的记录，
/// 不顺带处理其他记录；便于无 AppHandle 单测，也供后续命令层复用。
#[allow(dead_code)]
pub fn select_manual<'a>(
    entries: &'a [PendingEntry],
    key: &str,
    phase: Phase,
) -> Option<&'a PendingEntry> {
    entries
        .iter()
        .find(|e| e.key == key && e.phase == phase)
}

/// 读：文件不存在 / 损坏 / 带 BOM / 空白都退回空队列，绝不让界面因为一个坏文件打不开。
fn load(path: &Path) -> Store {
    let Ok(bytes) = fs::read(path) else { return Store::default() };
    let stripped =
        if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) { &bytes[3..] } else { &bytes[..] };
    if stripped.iter().all(|b| b.is_ascii_whitespace()) {
        return Store::default();
    }
    match serde_json::from_slice::<Store>(stripped) {
        Ok(mut store) => {
            store.version = SCHEMA_VERSION;
            store
        }
        Err(e) => {
            log::warn!(
                target: "pending-registry",
                "pending_registrations.json 解析失败，已按空队列处理：{e}"
            );
            Store::default()
        }
    }
}

/// 写前严格读一次：损坏文件拒绝整份覆盖（避免一次 upsert 吞掉其他待办）；
/// 文件尚不存在则按空队列处理（首次写入）。
fn load_before_write(path: &Path) -> Result<Store, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Store::default()),
        Err(e) => {
            return Err(user_err(
                "pending.readFailed",
                json!({ "path": path.display().to_string(), "error": e.to_string() }),
            ))
        }
    };
    let stripped =
        if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) { &bytes[3..] } else { &bytes[..] };
    if stripped.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(Store::default());
    }
    serde_json::from_slice::<Store>(stripped).map_err(|e| {
        user_err(
            "pending.corrupt",
            json!({ "path": path.display().to_string(), "error": e.to_string() }),
        )
    })
}

/// 原子写入整份队列：临时文件 → fsync → rename，失败不动原文件。
/// 写前严格读一次：损坏文件拒绝整份覆盖（同 metadata.rs）。
fn save(path: &Path, store: &Store) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            user_err(
                "pending.createDirFailed",
                json!({ "path": parent.display().to_string(), "error": e.to_string() }),
            )
        })?;
    }
    load_before_write(path)?;
    let mut clean = store.clone();
    clean.version = SCHEMA_VERSION;
    let text = serde_json::to_string_pretty(&clean)
        .map_err(|e| user_err("pending.serializeFailed", json!({ "error": e.to_string() })))?;
    atomic::write_bytes(path, text.as_bytes(), "aoe2mm").map_err(|e| {
        user_err(
            "pending.writeFailed",
            json!({ "path": path.display().to_string(), "error": e.to_string() }),
        )
    })
}

/// 登记一条待办：同 key 覆盖更新（标题/目录/落点以本次安装为准），重试计数与错误清空。
pub fn upsert_for_app(
    app: &tauri::AppHandle,
    workshop_id: i64,
    title: &str,
    folder_name: &str,
    kind: &str,
    path: &str,
    enabled: bool,
) -> Result<(), String> {
    let _gate = crate::data_dir::write_guard();
    let file_path = path_for(app)?;
    let _guard = IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load(&file_path);

    let key = entry_key(workshop_id, folder_name);
    let entry = PendingEntry {
        key: key.clone(),
        phase: Phase::StatusPending,
        workshop_id,
        title: title.to_string(),
        folder_name: folder_name.to_string(),
        kind: kind.to_string(),
        path: path.to_string(),
        enabled,
        created_at_ms: now_ms(),
        attempts: 0,
        last_error: None,
        staging_dir: None,
        force: false,
        tag_ids: None,
        tag_names: None,
        author: None,
        description: None,
        thumbnail_url: None,
        // 状态登记阶段（文件已就位、状态未写）：只需补状态，不涉及分类元数据。
        metadata_pending: false,
    };
    match store.entries.iter_mut().find(|e| e.key == key) {
        Some(existing) => *existing = entry,
        None => store.entries.push(entry),
    }
    save(&file_path, &store)?;
    log::info!(
        target: "pending-registry",
        "已登记待完成状态登记：key={key} kind={kind} folder={folder_name}"
    );
    Ok(())
}

/// R280：登记一条「已下载解压、等待用户手动安装」的暂存任务。
///
/// 与 [`upsert_for_app`] 的关键区别：`staging_dir` 指向独立暂存目录，
/// `kind/path/folder_name` 等正式目录字段留空，且持久化第二阶段所需的全部安装参数，
/// 保证管理器重启后用户仍可点击安装而无需重新下载。
#[allow(clippy::too_many_arguments)]
pub fn upsert_staged_for_app(
    app: &tauri::AppHandle,
    workshop_id: i64,
    title: &str,
    planned_folder: &str,
    initial_kind: &str,
    staging_dir: &Path,
    force: bool,
    tag_ids: Option<Vec<i64>>,
    tag_names: Option<Vec<String>>,
    author: Option<String>,
    description: Option<String>,
    thumbnail_url: Option<String>,
) -> Result<(), String> {
    let _gate = crate::data_dir::write_guard();
    let file_path = path_for(app)?;
    let _guard = IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load(&file_path);

    // 暂存阶段 key 用 mod_id（在线模组恒 >0）。
    let key = entry_key(workshop_id, "");
    // 重新下载覆盖同一暂存任务时保留首次创建时间，便于排序与排查。
    let created_at_ms = store
        .entries
        .iter()
        .find(|e| e.key == key)
        .map(|e| e.created_at_ms)
        .unwrap_or_else(now_ms);
    let entry = PendingEntry {
        key: key.clone(),
        phase: Phase::StagedInstall,
        workshop_id,
        title: title.to_string(),
        // 计划的 subscribed 目录名 / 初始落点类型（在线流程先入 subscribed，
        // 第二阶段再按既有规则尝试本地化到 local）；此时文件尚未进入正式目录。
        folder_name: planned_folder.to_string(),
        kind: initial_kind.to_string(),
        path: String::new(),
        enabled: true,
        created_at_ms,
        attempts: 0,
        last_error: None,
        staging_dir: Some(staging_dir.display().to_string()),
        force,
        tag_ids,
        tag_names,
        author,
        description,
        thumbnail_url,
        // 暂存任务尚未进入正式目录，与「待登记」的元数据补做无关。
        metadata_pending: false,
    };
    match store.entries.iter_mut().find(|e| e.key == key) {
        Some(existing) => *existing = entry,
        None => store.entries.push(entry),
    }
    save(&file_path, &store)?;
    log::info!(
        target: "pending-registry",
        "已登记待手动安装的暂存任务：key={key} staging={}",
        staging_dir.display()
    );
    Ok(())
}

/// 安装 / 登记成功后按 key 清除任务（幂等：不存在视为成功）。
pub fn remove_for_app(app: &tauri::AppHandle, key: &str) -> Result<(), String> {
    let _gate = crate::data_dir::write_guard();
    let file_path = path_for(app)?;
    let _guard = IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load(&file_path);
    let before = store.entries.len();
    store.entries.retain(|e| e.key != key);
    if store.entries.len() != before {
        save(&file_path, &store)?;
    }
    Ok(())
}

/// 第二阶段文件已移动到正式目录、但状态登记仍失败时，把暂存任务安全转为
/// 「待登记」（R278 语义），保留正式落点，不回滚文件、不丢失任务。
#[allow(clippy::too_many_arguments)]
pub fn mark_status_pending_for_app(
    app: &tauri::AppHandle,
    key: &str,
    folder_name: &str,
    kind: &str,
    path: &str,
    error: &str,
    metadata_pending: bool,
) -> Result<(), String> {
    let _gate = crate::data_dir::write_guard();
    let file_path = path_for(app)?;
    let _guard = IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load(&file_path);
    let Some(entry) = store.entries.iter_mut().find(|e| e.key == key) else {
        return Ok(());
    };
    entry.phase = Phase::StatusPending;
    entry.folder_name = folder_name.to_string();
    entry.kind = kind.to_string();
    entry.path = path.to_string();
    entry.staging_dir = None;
    entry.attempts += 1;
    entry.last_error = Some(error.to_string());
    entry.metadata_pending = metadata_pending;
    save(&file_path, &store)?;
    Ok(())
}

/// 用户手动完成单条「待登记」任务（R278 遗留或 R280 第二阶段）。
///
/// 与自动 reconcile 的区别：只处理指定 key 且阶段为 `status_pending` 的记录；
/// 游戏仍在运行时直接拒绝，不做任何写入；全部必要步骤成功才清除。
///
/// 恢复语义（R280-L3 修正）：
/// - 目录缺失 / 不是目录 / 所在卷不可用 → **保留记录**并返回明确错误，
///   不再像批量模式那样把孤儿记录静默丢弃（避免毫无提示地丢掉待办）。
/// - `metadata_pending=true` 时，状态写入成功之后必须补做分类元数据登记，
///   元数据仍失败则保留记录并报错，绝不只重放状态文件就宣称恢复完成。
/// - 已成功的步骤（状态文件写入、元数据写入）本身按 Path/ID 幂等，可安全重放；
///   全程不移动、不删除、不重新下载任何模组文件。
pub fn complete_status_pending_for_app(
    app: &tauri::AppHandle,
    key: &str,
) -> Result<ReconcileReport, String> {
    if presets::game_process_running().is_some() {
        return Err(user_err("preset.gameRunning", json!({})));
    }

    let root = crate::settings::load_for_app(app)
        .mod_root
        .filter(|r| !r.trim().is_empty())
        .ok_or_else(|| user_err("pending.modRootNotSet", json!({})))?;
    let root = PathBuf::from(root);
    let status_path = root.join(presets::STATUS_FILE);
    let backup_dir = presets::backups_dir_for(app)?;

    let file_path = path_for(app)?;

    // 阶段一：在锁内完成目录诊断与状态登记（不调用会拿数据目录锁的元数据写入，避免锁序反转）。
    let target;
    let report;
    {
        let _guard = IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut store = load(&file_path);

        let Some(pos) = store
            .entries
            .iter()
            .position(|e| e.key == key && e.phase == Phase::StatusPending)
        else {
            // 已被处理 / 不存在：幂等返回空报告，不报错。
            return Ok(ReconcileReport::default());
        };
        target = store.entries[pos].clone();

        // 目录诊断：无法确认目录就在正确位置时保留记录并报错，不做任何登记。
        if let Err(e) = diagnose_status_pending_dir(&root, &target) {
            let mut kept = target.clone();
            kept.attempts += 1;
            kept.last_error = Some(e.clone());
            store.entries[pos] = kept;
            save(&file_path, &store)?;
            return Err(e);
        }

        let (r, kept) = reconcile_core(
            &root,
            &status_path,
            &backup_dir,
            vec![target.clone()],
            false,
            false,
            // 手动入口：目录异常已在上面拦截，这里也不允许静默丢记录。
            false,
        )?;
        report = r;

        if let Some(updated) = kept.into_iter().next() {
            // 状态登记仍失败：保留（含更新后的 attempts/last_error）。
            store.entries[pos] = updated;
            save(&file_path, &store)?;
            return Ok(report);
        }

        if !target.metadata_pending {
            // 只有状态这一步需要完成：已成功，直接清除记录。
            store.entries.remove(pos);
            save(&file_path, &store)?;
            return Ok(report);
        }
    }

    // 阶段二：状态已写入成功但元数据当初失败，必须补做元数据登记。
    if let Err(e) = replay_metadata(app, &target) {
        let _guard = IO_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let mut store = load(&file_path);
        if let Some(pos) = store
            .entries
            .iter()
            .position(|x| x.key == key && x.phase == Phase::StatusPending)
        {
            let mut kept = store.entries[pos].clone();
            kept.attempts += 1;
            kept.last_error = Some(e.clone());
            kept.metadata_pending = true;
            store.entries[pos] = kept;
            save(&file_path, &store)?;
        }
        return Err(e);
    }

    // 阶段三：元数据也已成功，全部必要步骤完成，清除记录。
    {
        let _guard = IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut store = load(&file_path);
        let before = store.entries.len();
        store
            .entries
            .retain(|x| !(x.key == key && x.phase == Phase::StatusPending));
        if store.entries.len() != before {
            save(&file_path, &store)?;
        }
    }
    Ok(report)
}

/// 检查「待登记」记录对应的正式目录是否可用；不可用时给出明确原因。
///
/// 只做只读判断，绝不创建、移动、删除或重新下载任何文件。
fn diagnose_status_pending_dir(root: &Path, entry: &PendingEntry) -> Result<PathBuf, String> {
    if entry.kind != "local" && entry.kind != "subscribed" {
        return Err(user_err(
            "pending.taskFailed",
            json!({ "error": format!("unknown kind: {}", entry.kind) }),
        ));
    }
    if entry.folder_name.trim().is_empty() {
        return Err(user_err(
            "pending.taskFailed",
            json!({ "error": format!("missing folder name for {}", entry.key) }),
        ));
    }
    // 模组根目录本身不可用（配置变化 / 盘符未挂载）。
    if !root.is_dir() {
        return Err(user_err(
            "pending.modRootNotSet",
            json!({ "path": root.display().to_string() }),
        ));
    }
    let dir = root.join(&entry.kind).join(&entry.folder_name);
    if dir.is_dir() {
        return Ok(dir);
    }
    if dir.exists() {
        // 同名路径存在但不是目录（被替换成文件 / 配置错位），不能登记。
        return Err(user_err(
            "install.contentCheckFailed",
            json!({ "error": format!("{} 不是目录", dir.display()) }),
        ));
    }
    Err(user_err(
        "install.sourceNotExist",
        json!({ "path": dir.display().to_string() }),
    ))
}

/// 按记录里保存的分类信息重新写 `mod_metadata.json`（幂等）。
fn replay_metadata(app: &tauri::AppHandle, entry: &PendingEntry) -> Result<(), String> {
    let meta = crate::metadata::ModMeta {
        mod_id: entry.workshop_id,
        title: entry.title.clone(),
        tag_ids: entry.tag_ids.clone().unwrap_or_default(),
        tag_names: entry.tag_names.clone().unwrap_or_default(),
        folder_name: if entry.folder_name.trim().is_empty() {
            None
        } else {
            Some(entry.folder_name.clone())
        },
        installed_at_ms: now_ms(),
        source: "api.ageofempires.com".to_string(),
    };
    crate::metadata::upsert_for_app(app, meta).map(|_| ())
}

/// 读取当前全部待办（只读，不触发登记）。
pub fn list_for_app(app: &tauri::AppHandle) -> Vec<PendingEntry> {
    match path_for(app) {
        Ok(path) => load(&path).entries,
        Err(e) => {
            log::warn!(target: "pending-registry", "无法定位待登记队列文件：{e}");
            Vec::new()
        }
    }
}

/// 纯核心：便于单测用临时目录 + 手写状态文件覆盖各分支。
///
/// `skip_process_check` 只给测试用：真实入口已先做进程检测，叶子门禁仍会兜底。
/// `drop_orphans`：批量模式允许把「目录确实不存在」的记录当作孤儿丢弃；
/// 手动单条入口传 `false`，任何异常都保留记录，交由用户判断。
#[allow(clippy::too_many_arguments)]
fn reconcile_core(
    root: &Path,
    status_path: &Path,
    backup_dir: &Path,
    entries: Vec<PendingEntry>,
    game_running: bool,
    skip_process_check: bool,
    drop_orphans: bool,
) -> Result<(ReconcileReport, Vec<PendingEntry>), String> {
    let mut report = ReconcileReport::default();
    report.game_running = game_running;

    if game_running {
        report.skipped_game_running = entries.iter().map(|e| e.key.clone()).collect();
        report.pending = entries.clone();
        return Ok((report, entries));
    }

    let mut kept: Vec<PendingEntry> = Vec::new();
    for entry in entries {
        // R280：批量登记只处理「文件已在正式目录」的遗留待登记；
        // 「待安装」暂存任务必须由用户手动安装命令处理，绝不自动移动。
        if entry.phase != Phase::StatusPending {
            kept.push(entry);
            continue;
        }
        // 目录已不存在：批量模式只丢弃孤儿记录，绝不删除/重建任何目录；
        // 手动模式保留记录并记下原因，由用户确认。
        let dir = root.join(&entry.kind).join(&entry.folder_name);
        if !dir.is_dir() {
            if drop_orphans {
                report.dropped_orphan.push(entry.key.clone());
                log::warn!(
                    target: "pending-registry",
                    "待登记任务对应目录已不存在，丢弃记录：key={} dir={}",
                    entry.key,
                    dir.display()
                );
                continue;
            }
            let mut failed = entry.clone();
            failed.attempts += 1;
            let e = user_err(
                "install.sourceNotExist",
                json!({ "path": dir.display().to_string() }),
            );
            failed.last_error = Some(e.clone());
            report.failed.push(PendingFailure {
                key: entry.key.clone(),
                error: e,
            });
            kept.push(failed);
            continue;
        }

        let result = if entry.kind == "local" {
            let sel = presets::ModSelector {
                workshop_id: u64::try_from(entry.workshop_id).ok().filter(|id| *id > 0),
                path: entry.path.clone(),
            };
            presets::localize_record(
                status_path,
                backup_dir,
                &sel,
                &entry.folder_name,
                &entry.title,
                skip_process_check,
            )
            .map(|_| ())
        } else {
            let rec = presets::NewRecord {
                workshop_id: u64::try_from(entry.workshop_id).unwrap_or(0),
                title: entry.title.clone(),
                path: entry.path.clone(),
                enabled: entry.enabled,
            };
            presets::register_mod(status_path, backup_dir, &rec, skip_process_check).map(|_| ())
        };

        match result {
            Ok(()) => {
                report.registered.push(entry.key.clone());
                log::info!(
                    target: "pending-registry",
                    "待登记任务已补登记：key={} path={}",
                    entry.key,
                    entry.path
                );
            }
            Err(e) => {
                let mut failed = entry.clone();
                failed.attempts += 1;
                failed.last_error = Some(e.clone());
                report.failed.push(PendingFailure {
                    key: entry.key.clone(),
                    error: e,
                });
                kept.push(failed);
            }
        }
    }

    report.pending = kept.clone();
    Ok((report, kept))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install;
    use crate::scan::now_ms;
    use serde_json::Value;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aoe2mm-pending-{tag}-{}", now_ms()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn entry(workshop_id: i64, folder: &str, kind: &str) -> PendingEntry {
        PendingEntry {
            key: entry_key(workshop_id, folder),
            phase: Phase::StatusPending,
            workshop_id,
            title: "Test Mod".to_string(),
            folder_name: folder.to_string(),
            kind: kind.to_string(),
            path: install::status_rel_path(kind, folder),
            enabled: true,
            created_at_ms: now_ms(),
            attempts: 0,
            last_error: None,
            staging_dir: None,
            force: false,
            tag_ids: None,
            tag_names: None,
            author: None,
            description: None,
            thumbnail_url: None,
            metadata_pending: false,
        }
    }

    #[test]
    fn key_distinguishes_workshop_id_and_local_folder() {
        assert_eq!(entry_key(615519, "615519_Fate"), "615519");
        assert_eq!(entry_key(0, "My Local"), "local:My Local");
    }

    #[test]
    fn save_then_load_roundtrip_keeps_entries() {
        let dir = tmp_dir("roundtrip");
        let path = dir.join(FILE_NAME);
        let mut store = Store::default();
        store.entries.push(entry(615519, "615519_Fate", "subscribed"));
        save(&path, &store).unwrap();

        let loaded = load(&path);
        assert_eq!(loaded.entries.len(), 1);
        assert_eq!(loaded.entries[0].key, "615519");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_entries_without_phase_default_to_status_pending() {
        let legacy = r#"{
            "version": 1,
            "entries": [{
                "key": "572364",
                "workshopId": 572364,
                "title": "Blue Archive Menu",
                "folderName": "Blue Archive Menu",
                "kind": "local",
                "path": "local//Blue Archive Menu",
                "enabled": true,
                "createdAtMs": 1797000000000,
                "attempts": 0,
                "lastError": null
            }]
        }"#;
        let store: Store = serde_json::from_str(legacy).unwrap();
        assert_eq!(store.entries.len(), 1);
        assert_eq!(store.entries[0].phase, Phase::StatusPending);
        assert_eq!(store.entries[0].staging_dir, None);
    }

    #[test]
    fn staged_entry_roundtrips_phase_and_install_params() {
        let dir = tmp_dir("staged");
        let path = dir.join(FILE_NAME);
        let mut e = entry(615519, "", "");
        e.phase = Phase::StagedInstall;
        e.folder_name = String::new();
        e.kind = String::new();
        e.path = String::new();
        e.staging_dir = Some("F:/staging/615519/payload".to_string());
        e.force = true;
        e.tag_ids = Some(vec![12, 34]);
        e.author = Some("Tester".to_string());
        save(&path, &Store { version: SCHEMA_VERSION, entries: vec![e] }).unwrap();

        let loaded = load(&path);
        assert_eq!(loaded.entries[0].phase, Phase::StagedInstall);
        assert_eq!(loaded.entries[0].staging_dir.as_deref(), Some("F:/staging/615519/payload"));
        assert_eq!(loaded.entries[0].tag_ids, Some(vec![12, 34]));
        assert_eq!(loaded.entries[0].author.as_deref(), Some("Tester"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_file_falls_back_to_empty_on_read() {
        let dir = tmp_dir("corrupt");
        let path = dir.join(FILE_NAME);
        fs::write(&path, b"{ not json").unwrap();
        assert!(load(&path).entries.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_file_is_never_silently_replaced() {
        let dir = tmp_dir("save-corrupt");
        let path = dir.join(FILE_NAME);
        let broken = b"{\"entries\": { truncated";
        fs::write(&path, broken).unwrap();

        let err = save(&path, &Store::default()).unwrap_err();

        assert!(err.contains("pending.corrupt"), "损坏文件必须报 pending.corrupt：{err}");
        assert_eq!(fs::read(&path).unwrap(), broken, "损坏文件不得被整份覆盖");
        assert!(load(&path).entries.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn upsert_same_key_does_not_duplicate() {
        let dir = tmp_dir("upsert");
        let path = dir.join(FILE_NAME);
        let first = entry(615519, "615519_Fate", "subscribed");
        save(&path, &Store { version: SCHEMA_VERSION, entries: vec![first] }).unwrap();

        // 模拟第二次安装：同 key 覆盖标题/目录，不产生第二条
        let second = entry(615519, "615519_Fate Joan of Arc", "subscribed");
        let mut store = load(&path);
        store.entries.retain(|e| e.key != second.key);
        store.entries.push(second);
        save(&path, &store).unwrap();

        let loaded = load(&path);
        assert_eq!(loaded.entries.len(), 1, "同 key 不得重复");
        assert_eq!(loaded.entries[0].folder_name, "615519_Fate Joan of Arc");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconcile_registers_subscribed_entry_and_clears_task() {
        let dir = tmp_dir("ok-sub");
        let root = dir.join("root");
        let subscribed = root.join("subscribed");
        fs::create_dir_all(&subscribed).unwrap();
        let folder = "615519_Fate Joan of Arc";
        fs::create_dir_all(subscribed.join(folder)).unwrap();
        let status = root.join(presets::STATUS_FILE);
        fs::write(&status, r#"{"Mods":[],"Unsub":[]}"#).unwrap();

        let pending = entry(615519, folder, "subscribed");
        let (report, kept) = reconcile_core(
            &root,
            &status,
            &dir.join("backups"),
            vec![pending],
            false,
            true,
            true,
        )
        .unwrap();

        assert_eq!(report.registered, vec!["615519"]);
        assert!(report.failed.is_empty());
        assert!(kept.is_empty());

        let after: Value = serde_json::from_slice(&fs::read(&status).unwrap()).unwrap();
        let mods = after["Mods"].as_array().unwrap();
        assert_eq!(mods.len(), 1, "只能追加一条");
        assert_eq!(mods[0]["Path"], Value::String(format!("subscribed//{folder}")));
        assert_eq!(mods[0]["WorkshopID"], json!(615519));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconcile_is_idempotent_and_does_not_duplicate() {
        let dir = tmp_dir("idempotent");
        let root = dir.join("root");
        let subscribed = root.join("subscribed");
        fs::create_dir_all(&subscribed).unwrap();
        let folder = "615519_Idem";
        fs::create_dir_all(subscribed.join(folder)).unwrap();
        let status = root.join(presets::STATUS_FILE);
        fs::write(&status, r#"{"Mods":[],"Unsub":[]}"#).unwrap();

        let pending = entry(615519, folder, "subscribed");
        // 第一轮：登记成功
        let (_, kept1) = reconcile_core(
            &root,
            &status,
            &dir.join("backups"),
            vec![pending.clone()],
            false,
            true,
            true,
        )
        .unwrap();
        assert!(kept1.is_empty());

        // 第二轮：任务已清，但模拟重复执行同一条，不应重复追加
        let (report2, kept2) = reconcile_core(
            &root,
            &status,
            &dir.join("backups"),
            vec![pending],
            false,
            true,
            true,
        )
        .unwrap();
        assert!(report2.registered.contains(&"615519".to_string()));
        assert!(kept2.is_empty());
        let after: Value = serde_json::from_slice(&fs::read(&status).unwrap()).unwrap();
        assert_eq!(after["Mods"].as_array().unwrap().len(), 1, "重复执行不得产生重复条目");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconcile_skips_all_when_game_running() {
        let dir = tmp_dir("running");
        let root = dir.join("root");
        fs::create_dir_all(&root).unwrap();
        let pending = entry(615519, "615519_Fate", "subscribed");
        let (report, kept) = reconcile_core(
            &root,
            &root.join(presets::STATUS_FILE),
            &dir.join("backups"),
            vec![pending.clone()],
            true,
            true,
            true,
        )
        .unwrap();

        assert!(report.game_running);
        assert_eq!(report.skipped_game_running, vec!["615519"]);
        assert!(report.registered.is_empty());
        assert_eq!(kept.len(), 1, "游戏运行中必须保留任务");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconcile_never_auto_processes_staged_entries() {
        let dir = tmp_dir("staged-skip");
        let root = dir.join("root");
        fs::create_dir_all(&root).unwrap();
        let mut staged = entry(615519, "", "");
        staged.phase = Phase::StagedInstall;
        staged.staging_dir = Some(dir.join("payload").display().to_string());

        let (report, kept) = reconcile_core(
            &root,
            &root.join(presets::STATUS_FILE),
            &dir.join("backups"),
            vec![staged],
            false,
            true,
            true,
        )
        .unwrap();

        assert!(report.registered.is_empty(), "暂存任务不得被自动登记");
        assert_eq!(kept.len(), 1, "暂存任务必须原样保留");
        assert_eq!(kept[0].phase, Phase::StagedInstall);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconcile_drops_orphan_record_without_touching_dir() {
        let dir = tmp_dir("orphan");
        let root = dir.join("root");
        fs::create_dir_all(&root.join("subscribed")).unwrap();
        // 目录刻意不存在
        let pending = entry(615519, "615519_Gone", "subscribed");
        let (report, kept) = reconcile_core(
            &root,
            &root.join(presets::STATUS_FILE),
            &dir.join("backups"),
            vec![pending],
            false,
            true,
            true,
        )
        .unwrap();

        assert_eq!(report.dropped_orphan, vec!["615519"]);
        assert!(kept.is_empty());
        assert!(root.join("subscribed").join("615519_Gone").exists() == false);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconcile_keeps_task_on_failure_and_records_error() {
        let dir = tmp_dir("fail");
        let root = dir.join("root");
        let subscribed = root.join("subscribed");
        fs::create_dir_all(&subscribed).unwrap();
        let folder = "615519_NoStatus";
        fs::create_dir_all(subscribed.join(folder)).unwrap();
        // 状态文件缺失：登记应失败并保留任务
        let status = root.join(presets::STATUS_FILE);

        let pending = entry(615519, folder, "subscribed");
        let (report, kept) = reconcile_core(
            &root,
            &status,
            &dir.join("backups"),
            vec![pending],
            false,
            true,
            true,
        )
        .unwrap();

        assert!(report.failed.len() == 1);
        assert_eq!(kept.len(), 1, "失败必须保留待办");
        assert_eq!(kept[0].attempts, 1);
        assert!(kept[0].last_error.is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn staging_dir_rejects_traversal_and_accepts_numeric_key() {
        let root = PathBuf::from("F:/Games/AoE2DE");
        assert!(safe_staging_dir(&root, "615519").is_ok());
        assert!(safe_staging_dir(&root, "../evil").is_err());
        assert!(safe_staging_dir(&root, "a/b").is_err());
        assert!(safe_staging_dir(&root, "..").is_err());
        assert!(safe_staging_dir(&root, "").is_err());
        let ok = safe_staging_dir(&root, "572364").unwrap();
        assert_eq!(
            ok,
            root.join(".aoe2mm-staging")
                .join("pending-install")
                .join("572364")
        );
    }

    #[test]
    fn select_manual_requires_exact_key_and_phase() {
        let mut legacy = entry(572364, "Blue Archive Menu", "local");
        legacy.phase = Phase::StatusPending;
        let mut staged = entry(615519, "Fate", "subscribed");
        staged.phase = Phase::StagedInstall;
        let entries = vec![legacy.clone(), staged.clone()];

        // 指定遗留 key + status_pending 才能选中
        let picked = select_manual(&entries, "572364", Phase::StatusPending);
        assert!(picked.is_some());
        assert_eq!(picked.unwrap().folder_name, "Blue Archive Menu");

        // 同一 key 但阶段不符（遗留记录不会被当成暂存安装）
        assert!(select_manual(&entries, "572364", Phase::StagedInstall).is_none());
        // 暂存任务不能走遗留完成登记
        assert!(select_manual(&entries, "615519", Phase::StatusPending).is_none());
        // 未知 key 不得顺带处理
        assert!(select_manual(&entries, "1", Phase::StatusPending).is_none());
    }

    // ---------------- R280-L3 前置风险回归 ----------------

    #[test]
    fn replace_staged_payload_keeps_old_when_new_payload_missing() {
        let dir = tmp_dir("replace-missing-new");
        let staged = dir.join("pending-install").join("615519");
        fs::create_dir_all(staged.join("resources")).unwrap();
        fs::write(staged.join("resources").join("old.txt"), b"old").unwrap();
        let missing_new = dir.join("pending-install").join("615519-new-missing");

        let result = replace_staged_payload(&missing_new, &staged);
        assert!(result.is_err(), "新载荷不存在必须报错");
        assert!(staged.join("resources").join("old.txt").exists(), "旧载荷必须原样保留");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn replace_staged_payload_swaps_atomically_and_keeps_backup() {
        let dir = tmp_dir("replace-swap");
        let root = dir.join("pending-install");
        let staged = root.join("615519");
        let new_payload = dir.join("extracted").join("615519_New");
        fs::create_dir_all(staged.join("resources")).unwrap();
        fs::write(staged.join("resources").join("old.txt"), b"old").unwrap();
        fs::create_dir_all(new_payload.join("resources")).unwrap();
        fs::write(new_payload.join("resources").join("new.txt"), b"new").unwrap();

        let backup = replace_staged_payload(&new_payload, &staged).unwrap();

        assert!(staged.join("resources").join("new.txt").exists(), "新载荷必须就位");
        assert!(!staged.join("resources").join("old.txt").exists());
        let bak = backup.expect("旧载荷应改名为备份");
        assert!(bak.join("resources").join("old.txt").exists(), "旧载荷必须仍在备份里");

        discard_replaced_payload(&Some(bak.clone()));
        assert!(!bak.exists(), "持久化成功后应清理备份");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn replace_staged_payload_without_old_returns_no_backup() {
        let dir = tmp_dir("replace-fresh");
        let staged = dir.join("pending-install").join("615519");
        let new_payload = dir.join("extracted").join("Mod");
        fs::create_dir_all(&new_payload).unwrap();
        fs::write(new_payload.join("a.txt"), b"a").unwrap();

        let backup = replace_staged_payload(&new_payload, &staged).unwrap();
        assert!(backup.is_none());
        assert!(staged.join("a.txt").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rollback_restores_previous_staged_payload() {
        let dir = tmp_dir("replace-rollback");
        let root = dir.join("pending-install");
        let staged = root.join("615519");
        let new_payload = dir.join("extracted").join("615519_New");
        fs::create_dir_all(staged.join("resources")).unwrap();
        fs::write(staged.join("resources").join("old.txt"), b"old").unwrap();
        fs::create_dir_all(new_payload.join("resources")).unwrap();
        fs::write(new_payload.join("resources").join("new.txt"), b"new").unwrap();

        let backup = replace_staged_payload(&new_payload, &staged).unwrap();
        // 模拟「替换后持久化失败」
        rollback_staged_payload(&new_payload, &staged, &backup);

        assert!(staged.join("resources").join("old.txt").exists(), "旧载荷必须恢复并可用");
        assert!(new_payload.join("resources").join("new.txt").exists(), "新载荷应退回原处");
        assert!(!backup.as_ref().unwrap().exists(), "备份已搬回原位");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn manual_mode_keeps_orphan_record_instead_of_dropping() {
        let dir = tmp_dir("orphan-manual");
        let root = dir.join("root");
        fs::create_dir_all(root.join("subscribed")).unwrap();
        let pending = entry(615519, "615519_Gone", "subscribed");
        let (report, kept) = reconcile_core(
            &root,
            &root.join(presets::STATUS_FILE),
            &dir.join("backups"),
            vec![pending],
            false,
            true,
            // 手动单条入口：不丢记录
            false,
        )
        .unwrap();

        assert!(report.dropped_orphan.is_empty(), "手动入口不得静默丢弃");
        assert_eq!(report.failed.len(), 1);
        assert_eq!(kept.len(), 1, "必须保留记录");
        assert!(kept[0].last_error.is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn diagnose_reports_missing_dir_path_and_root() {
        let dir = tmp_dir("diagnose");
        let root = dir.join("root");
        fs::create_dir_all(root.join("local")).unwrap();
        fs::create_dir_all(root.join("local").join("Blue Archive Menu")).unwrap();
        // 文件占了目录位置：属于配置变化/被替换
        fs::write(root.join("local").join("not-a-dir"), b"x").unwrap();

        let ok = entry(572364, "Blue Archive Menu", "local");
        assert!(diagnose_status_pending_dir(&root, &ok).is_ok());

        let mut not_dir = entry(1, "not-a-dir", "local");
        not_dir.key = "1".to_string();
        let err = diagnose_status_pending_dir(&root, &not_dir).unwrap_err();
        assert!(err.contains("install.contentCheckFailed"), "应区分「存在但不是目录」");

        let gone = entry(2, "gone", "local");
        let err = diagnose_status_pending_dir(&root, &gone).unwrap_err();
        assert!(err.contains("install.sourceNotExist"), "应指出目录不存在");

        let missing_root = dir.join("no-root");
        let err = diagnose_status_pending_dir(&missing_root, &ok).unwrap_err();
        assert!(err.contains("pending.modRootNotSet"), "根目录不可用应单独报错");
        let _ = fs::remove_dir_all(&dir);
    }

    // ---------------- R280-L4：暂存路径校验 ----------------

    /// 造一个真实存在的暂存载荷：`<root>/.aoe2mm-staging/pending-install/<key>/`
    fn make_staged(root: &Path, key: &str) -> PathBuf {
        let dir = staging_root(root).join(key);
        fs::create_dir_all(dir.join("resources").join("_common")).unwrap();
        fs::write(dir.join("info.json"), br#"{"Title":"T"}"#).unwrap();
        fs::write(dir.join("resources").join("_common").join("a.txt"), b"a").unwrap();
        dir
    }

    #[test]
    fn resolve_staged_payload_returns_path_usable_by_install() {
        let dir = tmp_dir("resolve-ok");
        let root = dir.join("AoE2DE");
        fs::create_dir_all(&root).unwrap();
        let staged = make_staged(&root, "615519");

        let resolved = resolve_staged_payload(&root, "615519", &staged).unwrap();

        // 返回路径必须词法上位于 mod_root 之内：这是 install::install 里
        // strip_prefix(mods_root) 成功、进而同卷原子改名成立的前提。
        assert_eq!(resolved, staged);
        assert!(
            resolved.strip_prefix(&root).is_ok(),
            "返回路径必须能 strip_prefix(mod_root)"
        );
        assert!(resolved.join("info.json").exists(), "载荷必须原地未动");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn canonicalized_path_breaks_strip_prefix_but_resolved_one_does_not() {
        let dir = tmp_dir("resolve-verbatim");
        let root = dir.join("AoE2DE");
        fs::create_dir_all(&root).unwrap();
        let staged = make_staged(&root, "615519");

        let resolved = resolve_staged_payload(&root, "615519", &staged).unwrap();
        // 修复点：不再把 canonicalize() 的结果交给 install::install。
        let canon = staged.canonicalize().unwrap();
        if cfg!(windows) {
            assert!(
                canon.strip_prefix(&root).is_err(),
                "Windows canonicalize 带 \\\\?\\ 前缀，strip_prefix 必失配（原缺陷）"
            );
        }
        assert!(
            resolved.strip_prefix(&root).is_ok(),
            "交回 install 的路径必须是非规范化、可 strip_prefix 的形式"
        );
        // 规范化前后仍是同一目录，安全校验并未被放松。
        assert!(same_canonical_path(&canon, &resolved.canonicalize().unwrap()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_staged_payload_accepts_case_and_separator_variants() {
        let dir = tmp_dir("resolve-case");
        let root = dir.join("AoE2DE");
        fs::create_dir_all(&root).unwrap();
        let staged = make_staged(&root, "615519");

        // 记录里写成大写字盘符 + 正斜杠 + 尾部分隔符，不应被误拒。
        let weird = if cfg!(windows) {
            staged.to_string_lossy().to_uppercase().replace('\\', "/") + "/"
        } else {
            staged.to_string_lossy().replace('\\', "/") + "/"
        };
        let resolved = resolve_staged_payload(&root, "615519", Path::new(&weird)).unwrap();
        assert_eq!(resolved, staged);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_staged_payload_rejects_record_outside_staging_root() {
        let dir = tmp_dir("resolve-outside");
        let root = dir.join("AoE2DE");
        fs::create_dir_all(&root).unwrap();
        make_staged(&root, "615519");
        let outside = dir.join("elsewhere").join("615519");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("payload.txt"), b"x").unwrap();

        let err = resolve_staged_payload(&root, "615519", &outside).unwrap_err();
        assert!(err.contains("pending.stagingPathIncompatible"), "越界路径必须被拒绝");
        assert!(outside.join("payload.txt").exists(), "不得删除或搬迁越界载荷");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_staged_payload_rejects_unsafe_key() {
        let dir = tmp_dir("resolve-key");
        let root = dir.join("AoE2DE");
        fs::create_dir_all(&root).unwrap();
        let staged = make_staged(&root, "615519");
        for bad in ["../evil", "a/b", "..", "", "572364/../../x"] {
            let err = resolve_staged_payload(&root, bad, &staged).unwrap_err();
            assert!(err.starts_with("aoe2mm:err:"), "非法 key 必须被拒: {bad}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_staged_payload_keeps_record_when_payload_missing() {
        let dir = tmp_dir("resolve-missing");
        let root = dir.join("AoE2DE");
        fs::create_dir_all(&root).unwrap();
        let staged = staging_root(&root).join("615519");

        let err = resolve_staged_payload(&root, "615519", &staged).unwrap_err();
        assert!(err.contains("install.sourceNotExist"), "载荷缺失应报文件不存在");
        assert!(!staged.exists(), "不得凭空创建目录");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_staged_payload_keeps_files_when_mod_root_changed() {
        let dir = tmp_dir("resolve-root-changed");
        let root = dir.join("NewRoot");
        fs::create_dir_all(root.join(".aoe2mm-staging").join(STAGING_DIR_NAME)).unwrap();
        // 新根下另有一份同 key 的载荷：说明这是「配置换了根目录」而不是「文件丢了」。
        make_staged(&root, "615519");
        let old_root = dir.join("OldRoot");
        let old_staged = make_staged(&old_root, "615519");

        // 配置换了根目录：旧暂存路径与应然路径不是同一目录 → 明确报不兼容，
        // 且不移动、不复制、不删除旧载荷（旧任务保留，交给用户处理）。
        let err = resolve_staged_payload(&root, "615519", &old_staged).unwrap_err();
        assert!(err.contains("pending.stagingPathIncompatible"));
        assert!(old_staged.join("info.json").exists(), "旧载荷必须原样保留");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_staged_payload_keeps_backup_and_created_metadata_untouched() {
        let dir = tmp_dir("resolve-after-replace");
        let root = dir.join("AoE2DE");
        fs::create_dir_all(&root).unwrap();
        let staged = make_staged(&root, "615519");

        // 重新下载替换后，暂存目录仍是可校验的同一位置，替换机制不受本轮影响。
        let new_payload = dir.join("extract").join("615519_New");
        fs::create_dir_all(new_payload.join("resources")).unwrap();
        fs::write(new_payload.join("info.json"), br#"{"Title":"N"}"#).unwrap();
        let backup = replace_staged_payload(&new_payload, &staged).unwrap();
        let bak = backup.clone().expect("旧载荷应改名为备份");

        let resolved = resolve_staged_payload(&root, "615519", &staged).unwrap();
        assert_eq!(resolved, staged);
        assert!(staged.join("info.json").exists());
        assert!(bak.exists(), "备份在持久化成功前不得被清理");

        discard_replaced_payload(&backup);
        assert!(!bak.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_572364_record_stays_status_pending_without_metadata_replay() {
        let legacy = r#"{
            "version": 1,
            "entries": [{
                "key": "572364",
                "workshopId": 572364,
                "title": "Blue Archive Menu",
                "folderName": "Blue Archive Menu",
                "kind": "local",
                "path": "local//Blue Archive Menu",
                "enabled": true,
                "createdAtMs": 1797000000000,
                "attempts": 0,
                "lastError": null
            }]
        }"#;
        let store: Store = serde_json::from_str(legacy).unwrap();
        let e = &store.entries[0];
        assert_eq!(e.phase, Phase::StatusPending);
        assert!(!e.metadata_pending, "旧记录不欠元数据，只补状态");
        assert_eq!(e.kind, "local");
        assert!(e.staging_dir.is_none());
    }
}
