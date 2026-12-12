//! 单文件「临时文件 → 写入 → fsync → 原子改名」写入（R239）。
//!
//! 只提供机制，不带业务错误码：调用方拿 [`WriteError::stage`] 映射成自己的
//! `user_err` 文案。这样 `presets.json`、`mod_metadata.json` 等文件共用同一套
//! 替换流程，不会出现「每个模块各写一份、行为还不一致」的情况。
//!
//! 三条保证：
//! 1. 临时文件与目标文件同目录 → rename 不会跨卷，天然是同一文件系统内的原子替换；
//! 2. 写入后 `sync_all()` 再改名 → 改名成功即代表数据已交给文件系统，
//!    不会出现「改名成功但内容还在缓存里、断电后变空文件」；
//! 3. 任何一步失败都删除临时文件，**绝不删除、绝不截断原文件**。
//!
//! 关于目录级同步：Windows 不支持对目录句柄做 fsync，本项目也没有跨平台目录同步
//! 的既有实现，所以这里只同步文件本体（与 `settings::save` 的做法一致）。

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// 失败发生在哪一步（调用方据此选错误码 / 文案）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// 创建临时文件
    CreateTmp,
    /// 往临时文件里写字节
    WriteTmp,
    /// fsync 临时文件
    SyncTmp,
    /// 临时文件改名替换正式文件
    Rename,
}

impl Stage {
    /// 诊断用的中文阶段名（写进错误详情，方便用户反馈时定位）
    pub fn label(self) -> &'static str {
        match self {
            Stage::CreateTmp => "创建临时文件",
            Stage::WriteTmp => "写入临时文件",
            Stage::SyncTmp => "同步临时文件",
            Stage::Rename => "替换正式文件",
        }
    }
}

/// 原子写入失败：阶段 + 临时文件路径 + 底层错误
#[derive(Debug, Clone)]
pub struct WriteError {
    pub stage: Stage,
    pub tmp: PathBuf,
    pub error: String,
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}失败（{}）：{}",
            self.stage.label(),
            self.tmp.display(),
            self.error
        )
    }
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 同目录临时文件名：`<文件名>.<tag>-<pid>-<seq>.tmp`
///
/// 带上 pid 与进程内自增序号，避免同一毫秒内两次写入抢同一个临时文件名。
fn tmp_path_for(path: &Path, tag: &str) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "data".to_string());
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    path.with_file_name(format!("{name}.{tag}-{}-{seq}.tmp", std::process::id()))
}

/// 把 `bytes` 原子写入 `path`：写临时文件 → fsync → rename 覆盖。
///
/// 调用方需自行保证父目录存在（各模块有自己的「建目录失败」错误文案）。
pub fn write_bytes(path: &Path, bytes: &[u8], tag: &str) -> Result<(), WriteError> {
    let tmp = tmp_path_for(path, tag);
    let fail = |stage: Stage, error: String| WriteError {
        stage,
        tmp: tmp.clone(),
        error,
    };

    if test_fail(Stage::CreateTmp) {
        return Err(fail(Stage::CreateTmp, "测试注入的失败".to_string()));
    }
    let mut file = File::create(&tmp).map_err(|e| fail(Stage::CreateTmp, e.to_string()))?;

    if test_fail(Stage::WriteTmp) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(fail(Stage::WriteTmp, "测试注入的失败".to_string()));
    }
    if let Err(e) = file.write_all(bytes) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(fail(Stage::WriteTmp, e.to_string()));
    }

    if test_fail(Stage::SyncTmp) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(fail(Stage::SyncTmp, "测试注入的失败".to_string()));
    }
    if let Err(e) = file.sync_all() {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(fail(Stage::SyncTmp, e.to_string()));
    }
    drop(file);

    if test_fail(Stage::Rename) {
        let _ = fs::remove_file(&tmp);
        return Err(fail(Stage::Rename, "测试注入的失败".to_string()));
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(fail(Stage::Rename, e.to_string()));
    }
    Ok(())
}

// ---------------- 测试用的单线程失败注入 ----------------
//
// 用 thread-local 而不是全局状态：每个 #[test] 在自己的线程里跑，
// 注入只影响本测试的调用，不会让并行执行的其他测试随机失败。

#[cfg(test)]
thread_local! {
    static FAIL_NEXT: std::cell::RefCell<Option<Stage>> = const { std::cell::RefCell::new(None) };
}

/// 让本线程下一次原子写入在指定阶段失败（只消费一次）
#[cfg(test)]
pub fn fail_next_for_tests(stage: Stage) {
    FAIL_NEXT.with(|slot| *slot.borrow_mut() = Some(stage));
}

#[cfg(test)]
fn test_fail(stage: Stage) -> bool {
    FAIL_NEXT.with(|slot| {
        let mut slot = slot.borrow_mut();
        if *slot == Some(stage) {
            *slot = None;
            true
        } else {
            false
        }
    })
}

#[cfg(not(test))]
fn test_fail(_stage: Stage) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aoe2mm-atomic-{tag}-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn writes_content_and_leaves_no_tmp() {
        let dir = temp_dir("ok");
        let path = dir.join("a.json");
        fs::write(&path, b"old").unwrap();

        write_bytes(&path, b"new", "aoe2mm").unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"new");
        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["a.json".to_string()], "不许留下临时文件");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_failure_stage_keeps_the_original_and_cleans_tmp() {
        for stage in [Stage::CreateTmp, Stage::WriteTmp, Stage::SyncTmp, Stage::Rename] {
            let dir = temp_dir("fail");
            let path = dir.join("a.json");
            fs::write(&path, b"original").unwrap();

            fail_next_for_tests(stage);
            let err = write_bytes(&path, b"replacement", "aoe2mm").unwrap_err();

            assert_eq!(err.stage, stage);
            assert_eq!(fs::read(&path).unwrap(), b"original", "{stage:?} 失败后原文件必须不变");
            let names: Vec<String> = fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
                .collect();
            assert_eq!(names, vec!["a.json".to_string()], "{stage:?} 失败后必须清掉临时文件");
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn rename_onto_a_directory_fails_without_touching_it() {
        let dir = temp_dir("rename");
        let target = dir.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("keep.txt"), b"keep").unwrap();

        let err = write_bytes(&target, b"x", "aoe2mm").unwrap_err();
        assert_eq!(err.stage, Stage::Rename);
        assert_eq!(fs::read(target.join("keep.txt")).unwrap(), b"keep");
        let leaked: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|n| n.contains(".tmp"))
            .collect();
        assert!(leaked.is_empty(), "失败后不许留下临时文件：{leaked:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    // ---------------- R239-A Windows 替换行为补充 ----------------

    #[test]
    fn replaces_an_existing_file_and_keeps_only_the_target() {
        let dir = temp_dir("replace");
        let path = dir.join("a.json");
        fs::write(&path, b"v1").unwrap();

        for round in 0..3 {
            write_bytes(&path, format!("v{round}").as_bytes(), "aoe2mm").unwrap();
            assert_eq!(
                fs::read(&path).unwrap(),
                format!("v{round}").into_bytes(),
                "第 {round} 次替换必须生效"
            );
        }

        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["a.json".to_string()], "多次写入后只剩正式文件：{names:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn consecutive_writes_never_reuse_a_tmp_name() {
        let path = PathBuf::from("/tmp/like/aoe2mm-presets.json");
        let a = tmp_path_for(&path, "aoe2mm");
        let b = tmp_path_for(&path, "aoe2mm");
        assert_ne!(a, b, "同一路径连续两次写入不得抢同一个临时文件名");
        assert_eq!(a.parent(), path.parent(), "临时文件必须与正式文件同目录");
        assert_eq!(b.parent(), path.parent(), "临时文件必须与正式文件同目录");
        assert!(a.to_string_lossy().ends_with(".tmp"));
    }
}
