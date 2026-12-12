use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::atomic;
use crate::user_err;

/// 软件自己的元数据文件，和 settings.json 放在同一个配置目录。
/// 绝不写入游戏目录（local / subscribed），避免游戏扫描到未知文件。
pub const FILE_NAME: &str = "mod_metadata.json";

/// 串行化 mod_metadata.json 的「读 → 改 → 写」。
///
/// upsert 来自安装任务的后台线程，remove 来自卸载命令线程，两者都是整份载入再整份写回，
/// 并发时后写者会吞掉前者的记录。锁只覆盖本模块写入口，不跨模块。
static METADATA_IO_LOCK: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ModMeta {
    pub mod_id: i64,
    pub title: String,
    /// 官方分类 id（/api/v4/mods/Tags 的 modTypeId）
    #[serde(default)]
    pub tag_ids: Vec<i64>,
    /// 官方分类名（原始英文，仅作留档）
    #[serde(default)]
    pub tag_names: Vec<String>,
    /// 安装时的目标文件夹名，目录被改名后仍能按名字匹配
    #[serde(default)]
    pub folder_name: Option<String>,
    pub installed_at_ms: i64,
    pub source: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Store {
    #[serde(default = "default_version")]
    pub version: u32,
    /// key = WorkshopID 的字符串形式
    #[serde(default)]
    pub mods: BTreeMap<String, ModMeta>,
}

fn default_version() -> u32 {
    1
}

impl Default for Store {
    fn default() -> Self {
        Self { version: default_version(), mods: BTreeMap::new() }
    }
}

/// 官方分类 id → 中文展示名（与前端 online/types.ts 的 TAG_ZH 一致）
const TAG_ZH: &[(i64, &str)] = &[
    (9, "人工智能"),
    (10, "战役"),
    (11, "数据模组"),
    (12, "图像"),
    (13, "影片"),
    (14, "音乐"),
    (15, "随机地图"),
    (16, "场景"),
    (17, "音效"),
    (18, "语音"),
    (19, "嘲讽音"),
    (20, "地形"),
    (21, "菜单背景"),
    (22, "用户界面"),
    (23, "文本"),
    (26, "其他"),
    (30, "罗马复兴"),
];

/// 官方分类 id → 四个筛选项之一：ui | audio | map | data
fn category_of_tag(id: i64) -> &'static str {
    match id {
        // 图像 / UI
        12 | 13 | 20 | 21 | 22 => "ui",
        // 音效 / 音乐
        14 | 17 | 18 | 19 => "audio",
        // 地图 / 战役
        10 | 15 | 16 => "map",
        // 数据 / 其他
        _ => "data",
    }
}

/// 接口偶尔只给名字不给 id，这里按关键词兜底识别
fn category_of_name(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    let has = |keys: &[&str]| keys.iter().any(|k| lower.contains(k));
    if has(&["sound", "music", "speech", "taunt", "audio", "音"]) {
        "audio"
    } else if has(&["campaign", "map", "scenario", "战役", "地图", "场景"]) {
        "map"
    } else if has(&["interface", "graphic", "visual", "terrain", "menu", "movie", "界面", "图像", "美术"]) {
        "ui"
    } else {
        "data"
    }
}

/// 官方 Tag → 去重后的筛选项（至少返回一项）
pub fn categories_for_tags(tag_ids: &[i64], tag_names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let push = |cat: &str, out: &mut Vec<String>| {
        if !out.iter().any(|c| c == cat) {
            out.push(cat.to_string());
        }
    };
    for id in tag_ids {
        push(category_of_tag(*id), &mut out);
    }
    if tag_ids.is_empty() {
        for name in tag_names {
            push(category_of_name(name), &mut out);
        }
    }
    if out.is_empty() {
        out.push("data".to_string());
    }
    out
}

/// 官方 Tag → 中文展示名（详情页徽章用）
pub fn display_tags(meta: &ModMeta) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (index, id) in meta.tag_ids.iter().enumerate() {
        let zh = TAG_ZH.iter().find(|(tid, _)| tid == id).map(|(_, name)| *name);
        let name = zh
            .map(|s| s.to_string())
            .or_else(|| meta.tag_names.get(index).cloned());
        if let Some(name) = name {
            if !out.iter().any(|t| *t == name) {
                out.push(name);
            }
        }
    }
    if out.is_empty() {
        for name in &meta.tag_names {
            if !out.iter().any(|t| t == name) {
                out.push(name.clone());
            }
        }
    }
    out
}

pub fn path_for(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    // v1.x：跟随「数据与缓存总目录」（未自定义时即 %APPDATA%\<bundleId>）
    crate::data_root(app).map(|dir| dir.join(FILE_NAME))
}

pub fn load(path: &Path) -> Store {
    match read_store(path) {
        Ok(store) => store,
        Err(e) => {
            // 读取侧保持宽容（扫描/详情先按无元数据显示），但写入侧会拒绝覆盖损坏文件
            log::warn!(
                target: "metadata",
                "mod_metadata.json 无法解析（{}）：{e}；读取按空数据处理，保存时会拒绝覆盖",
                path.display()
            );
            Store::default()
        }
    }
}

/// 读取并解析；文件不存在 → 空 Store，空文件 → 空 Store，解析失败 → Err（带原始错误）。
fn read_store(path: &Path) -> Result<Store, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Store::default()),
        Err(e) => return Err(format!("读取失败：{e}")),
    };
    // 容忍 BOM，避免手工编辑后整份元数据失效
    let stripped = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) { &bytes[3..] } else { &bytes[..] };
    if stripped.iter().all(|b| b.is_ascii_whitespace()) {
        // 0 字节 / 纯空白：没有任何内容会丢
        return Ok(Store::default());
    }
    serde_json::from_slice::<Store>(stripped).map_err(|e| format!("JSON 解析失败：{e}"))
}

/// 写前读一次：文件不存在 / 空文件 → 空 Store；存在但读不出或解析不了 → Err。
///
/// 关键点：绝不把「解析失败」当成「没有数据」再整份覆盖回去——
/// 一次普通 upsert 就会把用户原有的全部元数据换成单条记录。
fn load_before_write(path: &Path) -> Result<Store, String> {
    read_store(path).map_err(|e| {
        user_err(
            "metadata.corrupt",
            json!({ "path": path.display().to_string(), "error": e }),
        )
    })
}

pub fn load_for_app(app: &tauri::AppHandle) -> Store {
    match path_for(app) {
        Ok(path) => load(&path),
        Err(e) => {
            log::warn!(target: "metadata", "{e}");
            Store::default()
        }
    }
}

/// 保存 mod_metadata.json：**损坏拒绝 → 原子替换**（R239）。
///
/// 临时文件写在同目录，写完 `sync_all` 后 rename 覆盖；
/// 任何一步失败都只清理临时文件，原文件一个字节都不动。
pub fn save(path: &Path, store: &Store) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| user_err("metadata.createDirFailed", json!({ "path": parent.display().to_string(), "error": e.to_string() })))?;
    }
    load_before_write(path)?;
    let text = serde_json::to_string_pretty(store).map_err(|e| user_err("metadata.serializeFailed", json!({ "error": e.to_string() })))?;
    atomic::write_bytes(path, text.as_bytes(), "aoe2mm").map_err(|e| {
        user_err(
            "metadata.writeFailed",
            json!({
                "path": path.display().to_string(),
                "error": format!("{}（阶段：{}）", e.error, e.stage.label()),
            }),
        )
    })
}

/// 记录一次成功安装（合并写入，不覆盖其他模组的条目）
pub fn upsert_for_app(app: &tauri::AppHandle, meta: ModMeta) -> Result<PathBuf, String> {
    // R242：门禁必须在路径解析与 METADATA_IO_LOCK 之前（顺序：门禁 → 模块锁）
    let _gate = crate::data_dir::write_guard();
    let path = path_for(app)?;
    let _guard = METADATA_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load(&path);
    store.version = default_version();
    store.mods.insert(meta.mod_id.to_string(), meta);
    save(&path, &store)?;
    Ok(path)
}

/// 卸载后删除该模组的元数据条目；返回是否真的删掉了（本来就没有 = false）
pub fn remove_for_app(app: &tauri::AppHandle, mod_id: i64) -> Result<bool, String> {
    let _gate = crate::data_dir::write_guard();
    let path = path_for(app)?;
    let _guard = METADATA_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load(&path);
    if store.mods.remove(&mod_id.to_string()).is_none() {
        return Ok(false);
    }
    store.version = default_version();
    save(&path, &store)?;
    log::info!(target: "metadata", "已删除模组元数据：modId={mod_id}");
    Ok(true)
}

/// 本地模组 key 前缀：区分 WorkshopID=0 的多条本地记录，避免互相覆盖
pub fn local_key(folder_name: &str) -> String {
    format!("local::{}", folder_name)
}

/// 记录第三方导入的本地模组（按文件夹名唯一，不与订阅模组的 mod_id key 冲突）
pub fn upsert_local_for_app(
    app: &tauri::AppHandle,
    folder_name: &str,
    title: &str,
    source: &str,
) -> Result<PathBuf, String> {
    let _gate = crate::data_dir::write_guard();
    let path = path_for(app)?;
    let _guard = METADATA_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load(&path);
    store.version = default_version();
    let key = local_key(folder_name);
    store.mods.insert(
        key,
        ModMeta {
            mod_id: 0,
            title: title.to_string(),
            tag_ids: vec![],
            tag_names: vec![],
            folder_name: Some(folder_name.to_string()),
            installed_at_ms: crate::scan::now_ms(),
            source: source.to_string(),
        },
    );
    save(&path, &store)?;
    Ok(path)
}

/// 卸载本地模组后按文件夹名删除元数据（覆盖 local:: key）
pub fn remove_local_for_app(app: &tauri::AppHandle, folder_name: &str) -> Result<bool, String> {
    let _gate = crate::data_dir::write_guard();
    let path = path_for(app)?;
    let _guard = METADATA_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load(&path);
    let key = local_key(folder_name);
    if store.mods.remove(&key).is_none() {
        return Ok(false);
    }
    store.version = default_version();
    save(&path, &store)?;
    log::info!(target: "metadata", "已删除本地模组元数据：folder={folder_name}");
    Ok(true)
}

/// 扫描时按 WorkshopID 查，查不到再按文件夹名兜底
pub fn lookup<'a>(store: &'a Store, workshop_id: Option<u64>, folder_name: &str) -> Option<&'a ModMeta> {
    if let Some(id) = workshop_id {
        if let Some(hit) = store.mods.get(&id.to_string()) {
            return Some(hit);
        }
    }
    store.mods.values().find(|m| {
        m.folder_name
            .as_deref()
            .map(|f| f.eq_ignore_ascii_case(folder_name))
            .unwrap_or(false)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_official_tags_to_four_categories() {
        assert_eq!(categories_for_tags(&[22], &[]), vec!["ui".to_string()]);
        assert_eq!(categories_for_tags(&[14, 17], &[]), vec!["audio".to_string()]);
        assert_eq!(categories_for_tags(&[15, 10], &[]), vec!["map".to_string()]);
        assert_eq!(categories_for_tags(&[11], &[]), vec!["data".to_string()]);
        assert_eq!(categories_for_tags(&[], &[]), vec!["data".to_string()]);
    }

    #[test]
    fn falls_back_to_names_when_ids_missing() {
        assert_eq!(categories_for_tags(&[], &["Sounds".to_string()]), vec!["audio".to_string()]);
    }

    #[test]
    fn lookup_prefers_workshop_id_then_folder() {
        let mut store = Store::default();
        store.mods.insert(
            "42".to_string(),
            ModMeta {
                mod_id: 42,
                title: "T".to_string(),
                tag_ids: vec![22],
                tag_names: vec!["User Interface".to_string()],
                folder_name: Some("42_Renamed".to_string()),
                installed_at_ms: 0,
                source: "api.ageofempires.com".to_string(),
            },
        );
        assert!(lookup(&store, Some(42), "whatever").is_some());
        assert!(lookup(&store, None, "42_renamed").is_some());
        assert!(lookup(&store, Some(7), "nope").is_none());
    }

    #[test]
    fn store_round_trips_on_disk() {
        let dir = std::env::temp_dir().join(format!("aoe2mm-meta-{}", crate::scan::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        let mut store = Store::default();
        store.mods.insert(
            "900".to_string(),
            ModMeta {
                mod_id: 900,
                title: "Hero".to_string(),
                tag_ids: vec![22, 14],
                tag_names: vec!["User Interface".to_string(), "Music".to_string()],
                folder_name: None,
                installed_at_ms: 1,
                source: "api.ageofempires.com".to_string(),
            },
        );
        save(&path, &store).unwrap();
        let loaded = load(&path);
        let hit = lookup(&loaded, Some(900), "x").expect("应能按 WorkshopID 找到记录");
        assert_eq!(hit.title, "Hero");
        assert_eq!(categories_for_tags(&hit.tag_ids, &hit.tag_names), vec!["ui".to_string(), "audio".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn display_tags_are_chinese() {
        let meta = ModMeta {
            mod_id: 1,
            title: "T".to_string(),
            tag_ids: vec![22, 17, 999],
            tag_names: vec!["User Interface".to_string(), "Sounds".to_string(), "Custom".to_string()],
            folder_name: None,
            installed_at_ms: 0,
            source: String::new(),
        };
        assert_eq!(display_tags(&meta), vec!["用户界面".to_string(), "音效".to_string(), "Custom".to_string()]);
    }

    // ---------------- R239 mod_metadata.json 写入安全 ----------------

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aoe2mm-meta-{tag}-{}", crate::scan::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn meta(id: i64, title: &str) -> ModMeta {
        ModMeta {
            mod_id: id,
            title: title.to_string(),
            tag_ids: vec![22],
            tag_names: vec!["User Interface".to_string()],
            folder_name: None,
            installed_at_ms: 1,
            source: "api.ageofempires.com".to_string(),
        }
    }

    fn store_with(id: i64, title: &str) -> Store {
        let mut store = Store::default();
        store.mods.insert(id.to_string(), meta(id, title));
        store
    }

    fn tmp_leftovers(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|n| n.ends_with(".tmp"))
            .collect()
    }

    #[test]
    fn upsert_writes_new_entry_and_keeps_others() {
        let dir = tmp_dir("upsert");
        let path = dir.join(FILE_NAME);
        save(&path, &store_with(1, "One")).unwrap();

        let mut store = load_before_write(&path).unwrap();
        store.mods.insert("2".to_string(), meta(2, "Two"));
        save(&path, &store).unwrap();

        let loaded = load(&path);
        assert_eq!(loaded.mods.len(), 2, "合并写入不能丢掉已有条目");
        assert_eq!(loaded.mods.get("1").unwrap().title, "One");
        assert_eq!(loaded.mods.get("2").unwrap().title, "Two");
        assert!(tmp_leftovers(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn first_write_without_existing_file_succeeds() {
        let dir = tmp_dir("first");
        let path = dir.join(FILE_NAME);

        save(&path, &store_with(7, "Fresh")).unwrap();

        let loaded = load(&path);
        assert_eq!(loaded.version, 1);
        assert_eq!(loaded.mods.get("7").unwrap().title, "Fresh");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_file_is_never_silently_replaced() {
        let dir = tmp_dir("corrupt");
        let path = dir.join(FILE_NAME);
        let broken = b"{\"mods\": { truncated";
        std::fs::write(&path, broken).unwrap();

        let err = save(&path, &store_with(9, "New")).unwrap_err();

        assert!(err.contains("metadata.corrupt"), "损坏文件必须报 metadata.corrupt：{err}");
        assert_eq!(std::fs::read(&path).unwrap(), broken, "损坏文件不得被单条记录整份覆盖");
        // 读取侧仍保持宽容：扫描流程不会因为一个坏文件彻底失效
        assert!(load(&path).mods.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tmp_write_failure_keeps_original_file() {
        let dir = tmp_dir("tmp-fail");
        let path = dir.join(FILE_NAME);
        let original = serde_json::to_string_pretty(&store_with(1, "Old")).unwrap();
        std::fs::write(&path, &original).unwrap();

        crate::atomic::fail_next_for_tests(crate::atomic::Stage::WriteTmp);
        let err = save(&path, &store_with(2, "New")).unwrap_err();

        assert!(err.contains("metadata.writeFailed"), "写临时文件失败应报 writeFailed：{err}");
        assert_eq!(std::fs::read(&path).unwrap(), original.as_bytes(), "原文件必须保持不变");
        assert!(tmp_leftovers(&dir).is_empty(), "失败路径必须清掉临时文件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replace_failure_keeps_original_file() {
        let dir = tmp_dir("rename-fail");
        let path = dir.join(FILE_NAME);
        let original = serde_json::to_string_pretty(&store_with(1, "Old")).unwrap();
        std::fs::write(&path, &original).unwrap();

        crate::atomic::fail_next_for_tests(crate::atomic::Stage::Rename);
        let err = save(&path, &store_with(2, "New")).unwrap_err();

        assert!(err.contains("metadata.writeFailed"), "替换失败应报 writeFailed：{err}");
        assert_eq!(std::fs::read(&path).unwrap(), original.as_bytes(), "原文件必须保持不变");
        assert!(tmp_leftovers(&dir).is_empty(), "失败路径必须清掉临时文件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn json_shape_stays_compatible() {
        let dir = tmp_dir("shape");
        let path = dir.join(FILE_NAME);
        save(&path, &store_with(1, "Shape")).unwrap();

        let raw: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["version"], serde_json::json!(1));
        let record = &raw["mods"]["1"];
        assert_eq!(record["modId"], serde_json::json!(1), "字段名保持 camelCase");
        assert_eq!(record["installedAtMs"], serde_json::json!(1));
        assert_eq!(record["tagIds"], serde_json::json!([22]));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
