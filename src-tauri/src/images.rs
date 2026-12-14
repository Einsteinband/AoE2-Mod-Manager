//! 在线模组封面图本地缓存（图文双缓存的“图”）。
//!
//! 目录：`%APPDATA%\com.aoe2.modmanager\image_cache\<modId>.jpg`
//! 上限：500 MB，超了按“最久未访问”删除（LRU 依据文件的 mtime）。
//!
//! 为什么不用网络 URL 直接渲染：官网 CDN 在离线 / 弱网下几乎不可用，
//! 而且每次进在线页都会重新拉几十张图，既慢又费流量。存到本地后由
//! asset 协议（`http://asset.localhost/...`）读取，属于本机文件读取，零网络。

use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use tauri::Manager;

use crate::user_err;

pub const DIR_NAME: &str = "image_cache";
pub const MAX_BYTES: u64 = 500 * 1024 * 1024;
/// 单张封面体积上限，防止异常响应把磁盘写满
pub const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
/// 读命中后，隔多久才刷新一次 mtime（避免每次渲染都写盘）
const TOUCH_INTERVAL: Duration = Duration::from_secs(3600);
/// 后台下载并发数
const WORKERS: usize = 3;

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LocalImage {
    pub mod_id: i64,
    pub path: String,
    /// 缓存落地时记录的原始封面 URL；旧缓存无边车元数据时为 None（按命中保留，不强制重下）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// 单张封面下载失败的回执（成功走 `online://images-ready`，失败走 `online://images-failed`）
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FailedImage {
    pub mod_id: i64,
    pub kind: String,
    pub message: String,
    pub status: Option<u16>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FetchTask {
    pub mod_id: i64,
    pub url: String,
    /// 手动「重新加载封面」时为 true：先删除既有（可能损坏的）本地缓存再下载；
    /// 普通批量缩略图下载保持 false，文件存在即跳过。默认 false 以兼容旧调用。
    #[serde(default)]
    pub force: bool,
}

/// Gallery 图集图片的本地缓存查询项（与封面缓存同目录、同容量 / LRU / 原子写策略）。
#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct GalleryImageQuery {
    pub mod_id: i64,
    pub url: String,
}

/// Gallery 图集图片本地命中回执：前端用 `url` 反查映射，`path` 转 asset URL。
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct GalleryImageHit {
    pub mod_id: i64,
    pub url: String,
    pub path: String,
}

/// Gallery 图集图片后台下载任务；按 `(mod_id, url)` 去重，同一 URL 不重复缓存。
#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct GalleryImageTask {
    pub mod_id: i64,
    pub url: String,
    /// 强制刷新：先删旧缓存再下载；普通批量保持 false（文件存在即跳过）。
    #[serde(default)]
    pub force: bool,
}

/// Gallery 图集图片下载失败回执（与封面失败回执分开，避免污染封面重试流程）。
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct GalleryImageFailed {
    pub mod_id: i64,
    pub url: String,
    pub kind: String,
    pub message: String,
    pub status: Option<u16>,
}

pub fn dir_for(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    // v3.2：目录可由用户在「设置 → 缓存与存储」里改到其它磁盘，
    // 统一走 crate::get_cache_dir（读配置优先、目录不可用则回退默认 AppData 位置）
    crate::get_cache_dir(app, "image")
}

pub fn file_for(app: &tauri::AppHandle, mod_id: i64) -> Result<PathBuf, String> {
    Ok(dir_for(app)?.join(format!("{mod_id}.jpg")))
}

/// 把 image_cache 目录加进 asset 协议白名单。
/// tauri.conf.json 里 `assetProtocol.scope` 是空的，必须在运行时显式放行，
/// 否则前端用 asset: URL 读本地图片会被直接拒绝（404 / 空白）。
pub fn allow_scope(app: &tauri::AppHandle) {
    if let Ok(dir) = dir_for(app) {
        let _ = fs::create_dir_all(&dir);
        let _ = app.asset_protocol_scope().allow_directory(&dir, true);
        log::info!(target: "image-cache", "asset 协议已放行图片目录：{}", dir.display());
    }
}

/// 刷新访问时间（LRU 依据）。文件系统时间不可写时静默忽略。
fn touch(path: &Path) {
    let Ok(meta) = fs::metadata(path) else { return };
    let Ok(modified) = meta.modified() else { return };
    let Ok(age) = SystemTime::now().duration_since(modified) else { return };
    if age < TOUCH_INTERVAL {
        return;
    }
    if let Ok(file) = fs::OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

/// 读取文件头（最多 12 字节），用于魔数校验；避免为每张缩略图整文件读盘。
fn read_header(path: &Path) -> Option<Vec<u8>> {
    let mut file = fs::File::open(path).ok()?;
    let mut head = [0u8; 12];
    let n = file.read(&mut head).ok()?;
    Some(head[..n].to_vec())
}

/// 封面缓存边车元数据：记录落地时对应的原始封面 URL，用于判断旧缓存是否还对应当前封面。
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct CoverMeta {
    url: Option<String>,
}

/// 封面缓存边车文件路径：`<modId>.json`，与 `<modId>.jpg` 同目录。
fn meta_path(app: &tauri::AppHandle, mod_id: i64) -> Result<PathBuf, String> {
    Ok(dir_for(app)?.join(format!("{mod_id}.json")))
}

/// 读取边车记录的原始封面 URL；文件缺失 / 损坏 / 旧缓存无记录时返回 None（按命中兼容）。
fn read_cover_meta(app: &tauri::AppHandle, mod_id: i64) -> Option<String> {
    let path = meta_path(app, mod_id).ok()?;
    let raw = fs::read_to_string(&path).ok()?;
    let meta: CoverMeta = serde_json::from_str(&raw).ok()?;
    meta.url.and_then(|u| {
        let trimmed = u.trim().to_string();
        (!trimmed.is_empty()).then_some(trimmed)
    })
}

/// 写入封面边车元数据（图片原子替换成功后调用）；写盘失败不影响已有图片文件。
fn write_cover_meta(app: &tauri::AppHandle, mod_id: i64, source_url: &str) {
    let Ok(path) = meta_path(app, mod_id) else { return };
    let meta = CoverMeta { url: Some(source_url.to_string()) };
    if let Ok(raw) = serde_json::to_string(&meta) {
        let _ = fs::write(&path, raw);
    }
}

/// 本地是否已有这张封面；命中就顺手 touch 一下（写 mtime 也要节流）。
/// 只有文件存在且头部魔数有效才算命中：0 字节 / HTML 错误页 / 半截文件都视为缺失，
/// 交给下载逻辑原子覆盖；已有有效缓存不会因为一次失败下载被删除。
/// 返回 `(图片绝对路径, 边车记录的原始 URL)`；URL 为 None 表示旧缓存无元数据。
pub fn local_for(app: &tauri::AppHandle, mod_id: i64) -> Option<(String, Option<String>)> {
    // R242：命中时会 touch（写 mtime），按写入路径过门禁；
    // 迁移期间这里等待，避免拿旧目录路径去改时间戳。
    let _gate = crate::data_dir::write_guard();
    let path = file_for(app, mod_id).ok()?;
    if !path.is_file() {
        return None;
    }
    let head = read_header(&path)?;
    if !looks_valid_image(&head) {
        log::warn!(target: "image-cache", "封面缓存损坏，按缺失处理 modId={} path={}", mod_id, path.display());
        return None;
    }
    touch(&path);
    let url = read_cover_meta(app, mod_id);
    Some((path.display().to_string(), url))
}

/// 删除指定 Mod 的本地封面缓存（含边车元数据）；返回是否确实删掉了一个已存在图片文件。
pub fn remove_for(app: &tauri::AppHandle, mod_id: i64) -> bool {
    let _gate = crate::data_dir::write_guard();
    let Ok(path) = file_for(app, mod_id) else { return false };
    let removed = match fs::remove_file(&path) {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            log::warn!(target: "image-cache", "删除旧封面缓存失败 {mod_id}：{e}");
            false
        }
    };
    if let Ok(meta) = meta_path(app, mod_id) {
        let _ = fs::remove_file(meta);
    }
    removed
}

/// 最小图片有效性校验：非空且头部像 JPEG / PNG / WEBP 视为有效；其余按损坏缓存处理。
/// 只做头部魔数判断，不做完整解码（与现有缓存策略一致，不引入新依赖）。
pub fn looks_valid_image(bytes: &[u8]) -> bool {
    if bytes.len() < 4 {
        return false;
    }
    if bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return true; // JPEG
    }
    if bytes[0] == 0x89 && bytes[1] == 0x50 && bytes[2] == 0x4E && bytes[3] == 0x47 {
        return true; // PNG
    }
    if bytes[0] == b'R' && bytes[1] == b'I' && bytes[2] == b'F' && bytes[3] == b'F'
        && bytes.len() >= 12
        && &bytes[8..12] == b"WEBP"
    {
        return true; // WEBP
    }
    false
}

/// 写入图片（原子替换）。返回最终路径。`source_url` 记入边车元数据，供 URL 一致性比对。
pub fn store_bytes(app: &tauri::AppHandle, mod_id: i64, bytes: &[u8], source_url: &str) -> Result<String, String> {
    if bytes.is_empty() {
        return Err(user_err("image.empty", json!({})));
    }
    // R242：门禁先于路径解析，迁移期间不写旧目录
    let _gate = crate::data_dir::write_guard();
    let dir = dir_for(app)?;
    fs::create_dir_all(&dir).map_err(|e| user_err("image.createDirFailed", json!({ "error": e.to_string() })))?;
    let final_path = dir.join(format!("{mod_id}.jpg"));
    let tmp = dir.join(format!("{mod_id}.jpg.tmp"));
    fs::write(&tmp, bytes).map_err(|e| user_err("image.writeFailed", json!({ "error": e.to_string() })))?;
    fs::rename(&tmp, &final_path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        user_err("image.replaceFailed", json!({ "error": e.to_string() }))
    })?;
    write_cover_meta(app, mod_id, source_url);
    Ok(final_path.display().to_string())
}

/// FNV-1a 64 位非加密哈希（纯 std，无新依赖），十六进制 16 位。
/// 同一 URL 稳定得到同一 key；URL 变化即换 key，不会错误复用旧图片。
fn gallery_hash(url: &str) -> String {
    const FNV_OFFSET: u64 = 14695981039346656037;
    const FNV_PRIME: u64 = 1099511628211;
    let mut hash: u64 = FNV_OFFSET;
    for b in url.trim().as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    format!("{hash:016x}")
}

/// Gallery 图片缓存路径：`<modId>_<url hash>.jpg`。
/// 与封面 `<modId>.jpg` 同目录但文件名不冲突；同一 Mod 的多张图片按 URL hash 区分，互不覆盖。
pub fn gallery_file(app: &tauri::AppHandle, mod_id: i64, url: &str) -> Result<PathBuf, String> {
    Ok(dir_for(app)?.join(format!("{}_{}.jpg", mod_id, gallery_hash(url))))
}

/// 本地是否已有这张 Gallery 图片；头部魔数无效（0 字节 / HTML 错误页 / 半截文件）按 miss 并清除坏缓存。
pub fn local_gallery(app: &tauri::AppHandle, mod_id: i64, url: &str) -> Option<String> {
    // R242：坏缓存会就地删除，属于写入路径
    let _gate = crate::data_dir::write_guard();
    let path = gallery_file(app, mod_id, url).ok()?;
    if !path.is_file() {
        return None;
    }
    let head = read_header(&path)?;
    if !looks_valid_image(&head) {
        let _ = fs::remove_file(&path);
        log::warn!(target: "image-cache", "Gallery 缓存损坏，按 miss 清除 modId={} url={}", mod_id, crate::log_safe::redact_url(url));
        return None;
    }
    touch(&path);
    Some(path.display().to_string())
}

/// 写入一张 Gallery 图片（原子替换，与封面缓存同一套临时文件 + rename 机制）。
pub fn store_gallery(app: &tauri::AppHandle, mod_id: i64, url: &str, bytes: &[u8]) -> Result<String, String> {
    if bytes.is_empty() {
        return Err(user_err("image.empty", json!({})));
    }
    // R242：与 store_bytes 同一顺序（门禁先于路径解析）
    let _gate = crate::data_dir::write_guard();
    let dir = dir_for(app)?;
    fs::create_dir_all(&dir).map_err(|e| user_err("image.createDirFailed", json!({ "error": e.to_string() })))?;
    let hash = gallery_hash(url);
    let final_path = dir.join(format!("{mod_id}_{hash}.jpg"));
    let tmp = dir.join(format!("{mod_id}_{hash}.jpg.tmp"));
    fs::write(&tmp, bytes).map_err(|e| user_err("image.writeFailed", json!({ "error": e.to_string() })))?;
    fs::rename(&tmp, &final_path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        user_err("image.replaceFailed", json!({ "error": e.to_string() }))
    })?;
    Ok(final_path.display().to_string())
}

fn scan_dir(dir: &Path) -> Vec<(SystemTime, u64, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_file() {
                return None;
            }
            let name = path.file_name()?.to_string_lossy().to_string();
            if !name.ends_with(".jpg") {
                return None;
            }
            let meta = entry.metadata().ok()?;
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            Some((modified, meta.len(), path))
        })
        .collect()
}

/// LRU 淘汰：按 mtime 从旧到新删，直到总量降到上限以下
pub fn evict(app: &tauri::AppHandle) -> (usize, u64) {
    let _gate = crate::data_dir::write_guard();
    let Ok(dir) = dir_for(app) else { return (0, 0) };
    let mut files = scan_dir(&dir);
    let mut total: u64 = files.iter().map(|(_, size, _)| *size).sum();
    if total <= MAX_BYTES {
        return (0, 0);
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut removed = 0usize;
    let mut freed = 0u64;
    for (_, size, path) in files {
        if total <= MAX_BYTES {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(size);
            freed += size;
            removed += 1;
        }
    }
    if removed > 0 {
        log::info!(target: "image-cache", "图片缓存超过上限，按 LRU 删除 {removed} 张，释放 {freed} 字节");
    }
    (removed, freed)
}

/// 统计：张数 + 体积
pub fn stat(app: &tauri::AppHandle) -> (usize, u64) {
    let Ok(dir) = dir_for(app) else { return (0, 0) };
    let files = scan_dir(&dir);
    (files.len(), files.iter().map(|(_, size, _)| *size).sum())
}

/// 清空图片缓存（设置页「清理在线缓存」会连这里一起清）
pub fn clear(app: &tauri::AppHandle) -> (usize, u64) {
    let _gate = crate::data_dir::write_guard();
    let Ok(dir) = dir_for(app) else { return (0, 0) };
    let files = scan_dir(&dir);
    let mut removed = 0usize;
    let mut freed = 0u64;
    for (_, size, path) in files {
        if fs::remove_file(&path).is_ok() {
            removed += 1;
            freed += size;
        }
    }
    log::info!(target: "image-cache", "图片缓存已清理：{removed} 张，释放 {freed} 字节");
    (removed, freed)
}

/// 同一批任务按 modId 去重：前端滚动/重挂载可能在极短时间内重复提交同一张封面，
/// 后端不能把它排成两个网络请求。保留首次出现的任务（手动 force 优先原样保留）。
fn dedup_tasks(tasks: Vec<FetchTask>) -> Vec<FetchTask> {
    let mut seen = HashSet::new();
    tasks
        .into_iter()
        .filter(|task| seen.insert(task.mod_id))
        .collect()
}

/// 后台批量下载缺失的封面。
///
/// 设计要点：
/// - 在**独立后台线程**里跑（命令立即返回），绝不占用 UI / 命令线程；
/// - 每个 worker 自己建 ApiClient（复用项目的代理链路），不跨线程共享；
/// - 全部结束后统一做一次 LRU 淘汰，并通过事件把新落地的图片推给前端。
pub fn download_batch(app: tauri::AppHandle, tasks: Vec<FetchTask>) {
    use tauri::Emitter;

    if tasks.is_empty() {
        return;
    }
    let tasks = dedup_tasks(tasks);
    let queue = Arc::new(Mutex::new(tasks));
    let finished: Arc<Mutex<Vec<LocalImage>>> = Arc::new(Mutex::new(Vec::new()));
    let failed: Arc<Mutex<Vec<FailedImage>>> = Arc::new(Mutex::new(Vec::new()));

    let mut handles = Vec::new();
    for _ in 0..WORKERS {
        let app = app.clone();
        let queue = queue.clone();
        let finished = finished.clone();
        let failed = failed.clone();
        handles.push(std::thread::spawn(move || {
            let Ok(client) = crate::client(&app, true) else {
                // 未登录 / 网络配置无效：整批放弃，下次进在线页会重试；登记失败便于前端诊断
                if let Ok(mut list) = failed.lock() {
                    for task in queue.lock().map_err(|p| p.into_inner()).unwrap().iter() {
                        list.push(FailedImage {
                            mod_id: task.mod_id,
                            kind: "client".to_string(),
                            message: "client unavailable".to_string(),
                            status: None,
                        });
                    }
                }
                return;
            };
            loop {
                let next = {
                    let mut guard = match queue.lock() {
                        Ok(g) => g,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    guard.pop()
                };
                let Some(task) = next else { break };
                let cached = local_for(&app, task.mod_id);
                let exists = cached.is_some();
                let cached_url = cached.as_ref().and_then(|(_, u)| u.clone());
                let url_matches = cached_url.as_deref() == Some(task.url.as_str());
                log::info!(
                    target: "image-cache",
                    "封面下载开始 modId={} force={} exists={} url={} cachedUrl={:?}",
                    task.mod_id, task.force, exists, task.url, cached_url
                );
                // 手动强制刷新：先删除既有（可能损坏的）本地缓存，再重新下载；
                // 普通批量下载：旧缓存无边车元数据（legacy）或记录的 URL 与当前一致才跳过；
                // URL 已变化时按 miss 重新下载，旧文件保留到新图原子替换成功后才覆盖。
                if task.force && exists {
                    let removed = remove_for(&app, task.mod_id);
                    log::info!(target: "image-cache", "强制刷新删除旧缓存 modId={} removed={}", task.mod_id, removed);
                } else if exists && (cached_url.is_none() || url_matches) {
                    log::info!(target: "image-cache", "封面缓存命中，跳过下载 modId={}", task.mod_id);
                    continue;
                }
                match client.fetch_bytes(&task.url, MAX_IMAGE_BYTES) {
                    Ok(bytes) => match store_bytes(&app, task.mod_id, &bytes, &task.url) {
                        Ok(path) => {
                            log::info!(
                                target: "image-cache",
                                "封面下载成功 modId={} 响应大小={} 写入={}",
                                task.mod_id, bytes.len(), path
                            );
                            if let Ok(mut list) = finished.lock() {
                                list.push(LocalImage { mod_id: task.mod_id, path, url: Some(task.url.clone()) });
                            }
                        }
                        Err(e) => {
                            log::warn!(target: "image-cache", "封面写入失败 modId={}：{e}", task.mod_id);
                            if let Ok(mut list) = failed.lock() {
                                list.push(FailedImage {
                                    mod_id: task.mod_id,
                                    kind: "store".to_string(),
                                    message: e,
                                    status: None,
                                });
                            }
                        }
                    },
                    Err(e) => {
                        log::info!(
                            target: "image-cache",
                            "封面下载失败 modId={} kind={} status={:?} message={}",
                            task.mod_id, e.kind, e.status, e.message
                        );
                        if let Ok(mut list) = failed.lock() {
                            list.push(FailedImage {
                                mod_id: task.mod_id,
                                kind: e.kind,
                                message: e.message,
                                status: e.status,
                            });
                        }
                    }
                }
            }
        }));
    }
    for handle in handles {
        let _ = handle.join();
    }

    let done = Arc::try_unwrap(finished)
        .map(|mutex| mutex.into_inner().unwrap_or_default())
        .unwrap_or_default();
    let failed_list = Arc::try_unwrap(failed)
        .map(|mutex| mutex.into_inner().unwrap_or_default())
        .unwrap_or_default();
    evict(&app);
    if !done.is_empty() {
        log::info!(target: "image-cache", "本次新增封面 {} 张", done.len());
        let _ = app.emit("online://images-ready", &done);
    }
    if !failed_list.is_empty() {
        log::info!(target: "image-cache", "本次封面下载失败 {} 张", failed_list.len());
        let _ = app.emit("online://images-failed", &failed_list);
    }
}

/// 后台批量补齐 Gallery 图集图片。
///
/// 复用封面缓存的目录、LRU 容量上限、单张体积上限、3 个后台 worker 与原子写入：
/// - 按 `(mod_id, url)` 去重，同一 URL 不重复排队 / 重复缓存；
/// - 本地命中（魔数有效）直接跳过下载；损坏缓存按 miss 清除后重建；
/// - 下载失败不阻塞 UI，也不影响已命中的本地图片；完成 / 失败分别发独立事件；
/// - 不生成独立缩略图，主图与缩略图栏引用同一份原图。
pub fn download_gallery_batch(app: tauri::AppHandle, tasks: Vec<GalleryImageTask>) {
    use tauri::Emitter;

    if tasks.is_empty() {
        return;
    }
    let mut seen = HashSet::new();
    let tasks: Vec<GalleryImageTask> = tasks
        .into_iter()
        .filter(|task| seen.insert((task.mod_id, task.url.clone())))
        .collect();
    let queue = Arc::new(Mutex::new(tasks));
    let finished: Arc<Mutex<Vec<GalleryImageHit>>> = Arc::new(Mutex::new(Vec::new()));
    let failed: Arc<Mutex<Vec<GalleryImageFailed>>> = Arc::new(Mutex::new(Vec::new()));

    let mut handles = Vec::new();
    for _ in 0..WORKERS {
        let app = app.clone();
        let queue = queue.clone();
        let finished = finished.clone();
        let failed = failed.clone();
        handles.push(std::thread::spawn(move || {
            let Ok(client) = crate::client(&app, true) else {
                if let Ok(mut list) = failed.lock() {
                    for task in queue.lock().map_err(|p| p.into_inner()).unwrap().iter() {
                        list.push(GalleryImageFailed {
                            mod_id: task.mod_id,
                            url: task.url.clone(),
                            kind: "client".to_string(),
                            message: "client unavailable".to_string(),
                            status: None,
                        });
                    }
                }
                return;
            };
            loop {
                let next = {
                    let mut guard = match queue.lock() {
                        Ok(g) => g,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    guard.pop()
                };
                let Some(task) = next else { break };
                let exists = local_gallery(&app, task.mod_id, &task.url).is_some();
                log::info!(
                    target: "image-cache",
                    "Gallery 图片下载开始 modId={} force={} exists={} url={}",
                    task.mod_id, task.force, exists, task.url
                );
                if task.force && exists {
                    let path = gallery_file(&app, task.mod_id, &task.url).ok();
                    if let Some(p) = path {
                        let _ = fs::remove_file(p);
                    }
                } else if exists {
                    log::info!(target: "image-cache", "Gallery 缓存命中，跳过下载 modId={} url={}", task.mod_id, crate::log_safe::redact_url(&task.url));
                    continue;
                }
                match client.fetch_bytes(&task.url, MAX_IMAGE_BYTES) {
                    Ok(bytes) => match store_gallery(&app, task.mod_id, &task.url, &bytes) {
                        Ok(path) => {
                            log::info!(
                                target: "image-cache",
                                "Gallery 图片下载成功 modId={} 响应大小={} 写入={}",
                                task.mod_id, bytes.len(), path
                            );
                            if let Ok(mut list) = finished.lock() {
                                list.push(GalleryImageHit {
                                    mod_id: task.mod_id,
                                    url: task.url.clone(),
                                    path,
                                });
                            }
                        }
                        Err(e) => {
                            log::warn!(target: "image-cache", "Gallery 图片写入失败 modId={} url={}：{e}", task.mod_id, crate::log_safe::redact_url(&task.url));
                            if let Ok(mut list) = failed.lock() {
                                list.push(GalleryImageFailed {
                                    mod_id: task.mod_id,
                                    url: task.url.clone(),
                                    kind: "store".to_string(),
                                    message: e,
                                    status: None,
                                });
                            }
                        }
                    },
                    Err(e) => {
                        log::info!(
                            target: "image-cache",
                            "Gallery 图片下载失败 modId={} kind={} status={:?} message={}",
                            task.mod_id, e.kind, e.status, e.message
                        );
                        if let Ok(mut list) = failed.lock() {
                            list.push(GalleryImageFailed {
                                mod_id: task.mod_id,
                                url: task.url.clone(),
                                kind: e.kind,
                                message: e.message,
                                status: e.status,
                            });
                        }
                    }
                }
            }
        }));
    }
    for handle in handles {
        let _ = handle.join();
    }

    let done = Arc::try_unwrap(finished)
        .map(|mutex| mutex.into_inner().unwrap_or_default())
        .unwrap_or_default();
    let failed_list = Arc::try_unwrap(failed)
        .map(|mutex| mutex.into_inner().unwrap_or_default())
        .unwrap_or_default();
    evict(&app);
    if !done.is_empty() {
        log::info!(target: "image-cache", "本次新增 Gallery 图片 {} 张", done.len());
        let _ = app.emit("online://gallery-images-ready", &done);
    }
    if !failed_list.is_empty() {
        log::info!(target: "image-cache", "本次 Gallery 图片下载失败 {} 张", failed_list.len());
        let _ = app.emit("online://gallery-images-failed", &failed_list);
    }
}

#[cfg(test)]
mod tests {
    use super::FetchTask;

    #[test]
    fn image_magic_detects_valid_and_rejects_garbage() {
        assert!(super::looks_valid_image(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00]));
        assert!(super::looks_valid_image(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]));
        assert!(super::looks_valid_image(b"RIFF\x00\x00\x00\x00WEBPVP8 "));
        assert!(!super::looks_valid_image(b""));
        assert!(!super::looks_valid_image(b"not-an-image"));
    }

    #[test]
    fn force_defaults_false_for_legacy_tasks() {
        // 旧批量调用不传 force：默认 false，保持「文件存在即跳过」
        let legacy: FetchTask =
            serde_json::from_str(r#"{"modId":1,"url":"https://cdn.example/a.jpg"}"#).unwrap();
        assert!(!legacy.force);
        // 手动刷新显式带 force=true
        let forced: FetchTask =
            serde_json::from_str(r#"{"modId":1,"url":"https://cdn.example/a.jpg","force":true}"#).unwrap();
        assert!(forced.force);
    }

    #[test]
    fn duplicate_cover_tasks_are_collapsed_by_mod_id() {
        // 同一批里重复的 modId 只能保留一次，避免并发重复请求同一封面
        let tasks = vec![
            FetchTask { mod_id: 7, url: "https://cdn.example/7a.jpg".into(), force: false },
            FetchTask { mod_id: 8, url: "https://cdn.example/8.jpg".into(), force: false },
            FetchTask { mod_id: 7, url: "https://cdn.example/7b.jpg".into(), force: false },
        ];
        let unique = super::dedup_tasks(tasks);
        assert_eq!(unique.len(), 2);
        assert_eq!(unique[0].mod_id, 7);
        assert_eq!(unique[1].mod_id, 8);
    }

    #[test]
    fn corrupt_cache_header_is_not_a_hit() {
        // 0 字节 / HTML 错误页 / 半截文本都不能当作有效缓存命中
        assert!(!super::looks_valid_image(b""));
        assert!(!super::looks_valid_image(b"<html>"));
        assert!(super::looks_valid_image(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00]));
    }

    #[test]
    fn gallery_hash_is_stable_and_url_sensitive() {
        let url_a = "https://cdn.ageofempires.com/aoe-mods/2/311654/a.jpg";
        let url_b = "https://cdn.ageofempires.com/aoe-mods/2/311654/b.jpg";
        // 同一 URL 多次哈希一致
        assert_eq!(super::gallery_hash(url_a), super::gallery_hash(url_a));
        // 不同 URL 哈希不同，不会互相覆盖
        assert_ne!(super::gallery_hash(url_a), super::gallery_hash(url_b));
        // URL 变化后旧 key 不复用
        let url_a_new = "https://cdn.ageofempires.com/aoe-mods/2/311654/a-v2.jpg";
        assert_ne!(super::gallery_hash(url_a), super::gallery_hash(url_a_new));
        // 哈希为 16 位小写十六进制
        assert!(super::gallery_hash(url_a).chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(super::gallery_hash(url_a).len(), 16);
    }
}
