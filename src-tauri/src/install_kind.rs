//! 安装类型识别（R189）：判断当前进程是 NSIS 安装版、Portable 版，还是无法判定。
//!
//! 设计目的：后续的应用内自动更新只允许在 **NSIS 安装版** 上启用；
//! Portable 与未知类型必须走「手动下载 ZIP / 打开 Release 页」的传统路径，
//! 绝不能对一个解压运行的副本调用安装器。
//!
//! ## 判断依据只来自两处事实
//! 1. 注册表卸载项（以 `src-tauri/nsis/installer.nsi` 的当前实现为准）：
//!    - 键名 `Software\Microsoft\Windows\CurrentVersion\Uninstall\<产品名>`（`UNINSTKEY`，installer.nsi:81）；
//!    - `installMode = "both"` 时安装器用 `SHCTX` 决定写 HKCU 还是 HKLM（installer.nsi:758）；
//!    - 本项目安装器**没有调用 SetRegView**，是 32 位进程：写 HKLM 时落在
//!      `WOW6432Node`（32 位视图），64 位视图下读不到 ⇒ 两个视图都必须查；
//!    - `InstallLocation` 写入时**带引号**（installer.nsi:776），`UninstallString` 同理；
//!    - 卸载程序固定为 `$INSTDIR\uninstall.exe`（`WriteUninstaller`，installer.nsi:750），
//!      而 Portable ZIP 永不含该文件。
//! 2. 当前运行 EXE 的真实目录（`std::env::current_exe()`），运行期无法伪造。
//!
//! ## 刻意不作为证据的东西
//! - `MANUPRODUCTKEY`（`Software\<厂商>\<产品名>` 默认值 = 上次安装目录）：卸载后可能残留
//!   （installer.nsi:944 只在「删除应用数据」勾选且非升级时清理），拿它当证据会把
//!   「卸载后原地放一份 Portable」误判成安装版。
//! - 模板里 `FindWixInstall` 对 `Uninstall` 全键枚举的逻辑：那是给旧 WiX/MSI 卸载用的，
//!   本项目从未发布过 MSI；且 MSI 条目通常没有 `InstallLocation`，纳入枚举只会凭空制造 unknown。
//! - 任何固定盘符、用户名、历史安装路径。
//!
//! ## 无法消除的边界（必须承认）
//! 若用户把 Portable EXE 放进一个「有效安装目录」（目录里有 uninstall.exe、注册表也指向它），
//! 仅靠注册表 + 目录结构**在物理上无法**区分这个 EXE 是自己解压进去的还是安装器放的。
//! 本模块不声称能解决这种不可区分情况。
//!
//! ## 缓存策略
//! 不做任何持久化缓存。注册表与目录可能在两次运行之间被用户改动，缓存只会引入过期判断；
//! 前端在一次运行内只请求一次（见 `useLocalUpdate`），Rust 侧每次调用都现读。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 产品名，必须与 `tauri.conf.json` 的 `productName` / 安装器的 `${PRODUCTNAME}` 一致。
/// 单测 `product_name_matches_tauri_config` 会比对配置文件，改名时测试会立刻失败。
pub const PRODUCT_NAME: &str = "AoE2 Mod Manager";

/// 卸载项里记录的卸载程序文件名（安装器 `WriteUninstaller "$INSTDIR\uninstall.exe"`）
const UNINSTALLER_FILE: &str = "uninstall.exe";

/// 安装类型。序列化值是稳定契约（前端 `src/types.ts` 同名联合类型）：
/// `"installed"` / `"portable"` / `"unknown"`。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum InstallKind {
    /// 确认当前程序来自有效的 NSIS 安装目录
    Installed,
    /// 确认当前程序不属于任何有效 NSIS 安装目录
    Portable,
    /// 证据不足或互相矛盾，无法可靠判断
    Unknown,
}

impl InstallKind {
    /// 自动更新安全策略的**唯一**判定点：只有确认的 NSIS 安装版允许，
    /// `portable` 与 `unknown` 一律降级为手动更新（打开 Release 页 / 下载 ZIP）。
    pub fn supports_auto_update(self) -> bool {
        matches!(self, InstallKind::Installed)
    }
}

/// 命令返回结构。刻意只暴露判定结论与稳定原因码：
/// 不回传注册表原文、安装路径、用户名等，避免 IPC 层泄露本机信息，
/// 也避免前端拿着原始数据自行二次判断。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InstallStatus {
    pub kind: InstallKind,
    /// 稳定机器码（写日志、断言用；不直接展示给用户）
    pub reason: String,
    /// 是否允许应用内自动更新。只有 `installed` 为 true；
    /// `portable` / `unknown` 一律 false（安全降级到手动更新）。
    pub auto_update: bool,
}

impl InstallStatus {
    fn new(kind: InstallKind, reason: &str) -> Self {
        Self {
            kind,
            reason: reason.to_string(),
            // 安全开关只由 kind 推导，任何调用方都无法单独把它置 true
            auto_update: kind.supports_auto_update(),
        }
    }
}

fn unknown(reason: &str) -> InstallStatus {
    InstallStatus::new(InstallKind::Unknown, reason)
}

/// 一个注册表位置上读到的字段快照（已 trim，未做路径规范化）
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EntryFields {
    pub display_name: Option<String>,
    pub install_location: Option<String>,
    pub uninstall_string: Option<String>,
}

/// 单个注册表位置的探测结论。
/// **`Absent` 与 `Failed` 必须严格区分**：前者是「明确读到没有」，
/// 后者是「读失败（权限 / 其他错误）」，把读失败当成不存在就会把安装版误判成 Portable。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotProbe {
    Absent,
    Present(EntryFields),
    Failed(String),
}

/// 三个注册表位置的探测汇总（HKCU / HKLM 64 位视图 / HKLM 32 位视图）
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Probe {
    pub slots: Vec<SlotProbe>,
}

/// 读注册表 + 判定当前安装类型。
///
/// 只有「连自己在哪都拿不到」（`current_exe` 失败）才返回 `Err`——那是真错误；
/// 证据不足一律返回 `Ok(kind = Unknown)`，两者在 IPC 层可区分。
pub fn detect(product_name: &str) -> Result<InstallStatus, String> {
    let exe = std::env::current_exe()
        .map_err(|e| crate::user_err("lib.installStatusFailed", serde_json::json!({ "error": e.to_string() })))?;
    let dir = match exe.parent() {
        Some(dir) => dir.to_path_buf(),
        None => return Ok(unknown("exePathUnavailable")),
    };

    #[cfg(windows)]
    {
        let probe = probe_registry(product_name);
        Ok(classify(&dir, product_name, &probe))
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        Ok(unknown("unsupportedOs"))
    }
}

/// 纯判定逻辑：不碰注册表、不碰文件系统写操作，只依赖传入的探测快照 + 目录事实，
/// 因此可以用模拟数据做单元测试（不需要改真实注册表）。
pub fn classify(exe_dir: &Path, product_name: &str, probe: &Probe) -> InstallStatus {
    let exe_norm = match normalize_dir(&exe_dir.to_string_lossy()) {
        Some(value) => value,
        None => return unknown("exePathUnavailable"),
    };

    let mut failures: Vec<String> = Vec::new();
    let mut conflicts: Vec<&'static str> = Vec::new();
    let mut stale: Vec<&'static str> = Vec::new();
    let mut valid_other = false;
    let mut matched = false;

    for slot in &probe.slots {
        let fields = match slot {
            SlotProbe::Failed(message) => {
                failures.push(message.clone());
                continue;
            }
            SlotProbe::Absent => continue,
            SlotProbe::Present(fields) => fields,
        };

        // 我们的键名本身就带产品名，所以「键存在」已是疑似记录；再核 DisplayName
        match fields.display_name.as_deref() {
            None => {
                conflicts.push("displayNameMissing");
                continue;
            }
            Some(name) if !same_product(name, product_name) => {
                conflicts.push("displayNameMismatch");
                continue;
            }
            Some(_) => {}
        }

        let raw = match fields.install_location.as_deref() {
            Some(value) if !value.trim().is_empty() => value,
            _ => {
                conflicts.push("installLocationMissing");
                continue;
            }
        };
        let dir = match normalize_dir(raw) {
            Some(value) => PathBuf::from(value),
            None => {
                conflicts.push("installLocationUnresolved");
                continue;
            }
        };
        if !dir.is_dir() {
            stale.push("installDirMissing");
            continue;
        }
        if !dir.join(UNINSTALLER_FILE).is_file() {
            stale.push("uninstallerMissing");
            continue;
        }
        if normalize_dir(&dir.to_string_lossy()).as_deref() == Some(exe_norm.as_str())
            || dirs_equal(&dir, exe_dir)
        {
            matched = true;
        } else {
            valid_other = true;
        }
    }

    // 正向证据（当前 EXE 目录就是某个有效安装目录）优先于其它噪音：
    // 即便另一处注册表读取失败或留着旧记录，也不该否认眼前这份有效安装。
    if matched {
        return InstallStatus::new(InstallKind::Installed, "registryMatch");
    }
    if !failures.is_empty() {
        return unknown("readFailed");
    }
    // 存在另一份完好安装，但不是当前 EXE 所在目录（复制目录运行 / 同时装了 Portable）：
    // 无法确认当前实例归属，按 unknown 处理，绝不判定为 installed。
    if valid_other {
        return unknown("locationMismatch");
    }
    if let Some(reason) = stale.first() {
        return unknown(reason);
    }
    if let Some(reason) = conflicts.first() {
        return unknown(reason);
    }
    InstallStatus::new(InstallKind::Portable, "noRegistryEntry")
}

/// 产品名比较：trim + 忽略大小写（Windows 上显示名大小写不保证稳定）
fn same_product(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// 两个目录是否同一位置：优先 `canonicalize`（能同时消掉 8.3 短名、符号链接、
/// 大小写差异），任一侧失败才退回字符串规范化比较。
fn dirs_equal(a: &Path, b: &Path) -> bool {
    if let (Ok(x), Ok(y)) = (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        return normalize_dir(&x.to_string_lossy()) == normalize_dir(&y.to_string_lossy());
    }
    match (normalize_dir(&a.to_string_lossy()), normalize_dir(&b.to_string_lossy())) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

/// 把路径规范成可比较的形式：
/// 去空白 → 去包裹引号 → 展开 `%VAR%` → `/` 归一成 `\` → 词法消解 `.` / `..` /
/// 重复分隔符 → 去末尾分隔符 → 统一小写。
///
/// 返回 `None` 表示「无法可靠规范化」（相对路径、盘符缺失、环境变量展开失败），
/// 调用方必须按 unknown 处理，不能猜。
pub fn normalize_dir(raw: &str) -> Option<String> {
    let mut text = raw.trim().to_string();
    text = strip_quotes(&text);
    if text.is_empty() {
        return None;
    }
    text = expand_env(&text)?;
    let text = text.replace('/', "\\");

    let (prefix, rest) = if let Some(rest) = text.strip_prefix("\\\\") {
        // UNC：\\server\share\...
        (String::from("\\\\"), rest.to_string())
    } else {
        let bytes = text.as_bytes();
        if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
            // 必须是 "C:\..."；"C:foo" 是盘符相对路径（相对该盘当前目录），无法可靠解析
            if bytes.len() < 3 || (bytes[2] != b'\\' && bytes[2] != b'/') {
                return None;
            }
            (
                format!("{}:", (bytes[0] as char).to_ascii_uppercase()),
                text[2..].to_string(),
            )
        } else {
            // 相对路径（含 ".\x"、"x\y"）：不猜基准目录
            return None;
        }
    };

    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split('\\') {
        match part {
            "" | "." => continue,
            ".." => {
                if parts.pop().is_none() {
                    return None;
                }
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        if prefix == "\\\\" {
            return None;
        }
        return Some(prefix.to_lowercase());
    }
    // 盘符形式必须补回分隔符（"C:" + "Foo" 会拼成 "C:Foo" 这种盘符相对路径）
    let joined = if prefix == "\\\\" {
        format!("\\\\{}", parts.join("\\"))
    } else {
        format!("{}\\{}", prefix, parts.join("\\"))
    };
    Some(joined.to_lowercase())
}

/// 去掉一层或两层包裹引号（安装器写入的是 `"C:\..."`，注册表编辑器里可能再套一层）
fn strip_quotes(text: &str) -> String {
    let mut value = text.trim().to_string();
    for _ in 0..2 {
        if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
            value = value[1..value.len() - 1].trim().to_string();
        } else {
            break;
        }
    }
    value
}

/// 展开 `%NAME%`。遇到未知变量返回 `None`：展开不了就不能比较。
fn expand_env(text: &str) -> Option<String> {
    if !text.contains('%') {
        return Some(text.to_string());
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let end = match after.find('%') {
            Some(index) => index,
            None => return None,
        };
        let name = &after[..end];
        if name.is_empty() {
            return None;
        }
        let value = std::env::var(name).ok()?;
        out.push_str(&value);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

// ---------------- 注册表读取（仅 Windows） ----------------

#[cfg(windows)]
fn probe_registry(product_name: &str) -> Probe {
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
    };

    let sub = format!(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{}",
        product_name
    );
    // 顺序固定：HKCU（per-user 安装）→ HKLM 64 位视图 → HKLM 32 位视图（WOW6432Node）
    let targets = [
        (HKEY_CURRENT_USER, 0u32),
        (HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY),
        (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY),
    ];
    Probe {
        slots: targets
            .iter()
            .map(|(root, wow)| probe_slot(*root, &sub, *wow))
            .collect(),
    }
}

#[cfg(not(windows))]
fn probe_registry(_product_name: &str) -> Probe {
    Probe::default()
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn probe_slot(root: windows_sys::Win32::System::Registry::HKEY, sub: &str, wow: u32) -> SlotProbe {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
    use windows_sys::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, KEY_READ};

    let sub_w = wide(sub);
    let mut hkey: windows_sys::Win32::System::Registry::HKEY = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ | wow, &mut hkey) };
    if rc != 0 {
        // 键不存在 ≠ 读取失败：前者是证据，后者只能算「不知道」
        return if rc == ERROR_FILE_NOT_FOUND || rc == ERROR_PATH_NOT_FOUND {
            SlotProbe::Absent
        } else {
            SlotProbe::Failed(format!("open:0x{rc:08X}"))
        };
    }

    let fields = EntryFields {
        display_name: read_string(hkey, "DisplayName"),
        install_location: read_string(hkey, "InstallLocation"),
        uninstall_string: read_string(hkey, "UninstallString"),
    };
    unsafe { RegCloseKey(hkey) };
    SlotProbe::Present(fields)
}

#[cfg(windows)]
fn read_string(hkey: windows_sys::Win32::System::Registry::HKEY, name: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{RegQueryValueExW, REG_EXPAND_SZ, REG_SZ};

    let name_w = wide(name);
    let mut kind: u32 = 0;
    let mut size: u32 = 0;
    // 先问长度（数据指针传空）
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            name_w.as_ptr(),
            std::ptr::null(),
            &mut kind,
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if rc != 0 || size == 0 || (kind != REG_SZ && kind != REG_EXPAND_SZ) {
        return None;
    }
    let mut buf = vec![0u16; size as usize / 2 + 1];
    let mut size = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            name_w.as_ptr(),
            std::ptr::null(),
            &mut kind,
            buf.as_mut_ptr() as *mut u8,
            &mut size,
        )
    };
    if rc != 0 {
        return None;
    }
    let chars = (size as usize / 2).saturating_sub(1).min(buf.len());
    let text = String::from_utf16_lossy(&buf[..chars]).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

// ---------------- 单元测试：全部使用模拟数据，不读写真实注册表 ----------------

#[cfg(test)]
mod tests {
    use super::*;

    fn present(display: Option<&str>, location: Option<&str>) -> SlotProbe {
        SlotProbe::Present(EntryFields {
            display_name: display.map(str::to_string),
            install_location: location.map(str::to_string),
            uninstall_string: None,
        })
    }

    /// 造一个真实存在的临时目录（可选带上 uninstall.exe），返回路径
    fn fake_dir(tag: &str, with_uninstaller: bool) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "aoe2mm-install-kind-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        if with_uninstaller {
            std::fs::write(path.join(UNINSTALLER_FILE), b"stub").expect("write uninstaller stub");
        }
        path
    }

    fn probe(slots: Vec<SlotProbe>) -> Probe {
        Probe { slots }
    }

    #[test]
    fn product_name_matches_tauri_config() {
        let raw = include_str!("../tauri.conf.json");
        let conf: serde_json::Value = serde_json::from_str(raw).expect("tauri.conf.json 解析");
        assert_eq!(conf["productName"].as_str(), Some(PRODUCT_NAME));
    }

    #[test]
    fn only_installed_supports_auto_update() {
        assert!(InstallKind::Installed.supports_auto_update());
        assert!(!InstallKind::Portable.supports_auto_update());
        // unknown 必须与 portable 同等保守，绝不因为「可能是安装版」就放行
        assert!(!InstallKind::Unknown.supports_auto_update());
    }

    #[test]
    fn installed_when_registry_matches_exe_dir() {
        let dir = fake_dir("match", true);
        let status = classify(&dir, PRODUCT_NAME, &probe(vec![present(Some(PRODUCT_NAME), Some(&dir.to_string_lossy()))]));
        assert_eq!(status.kind, InstallKind::Installed);
        assert_eq!(status.reason, "registryMatch");
        assert!(status.auto_update);
    }

    #[test]
    fn installed_tolerates_case_quotes_and_trailing_separator() {
        let dir = fake_dir("norm", true);
        let raw = dir.to_string_lossy().to_uppercase();
        // 带引号 + 末尾分隔符 + 正斜杠：安装器写入的就是 "C:\Path\" 形式
        let quoted = format!("\"{}\\\\\"", raw.replace('\\', "/"));
        let status = classify(&dir, PRODUCT_NAME, &probe(vec![present(Some(PRODUCT_NAME), Some(&quoted))]));
        assert_eq!(status.kind, InstallKind::Installed, "reason={}", status.reason);
    }

    #[test]
    fn portable_when_no_registry_entry() {
        let dir = fake_dir("clean", false);
        let status = classify(&dir, PRODUCT_NAME, &probe(vec![SlotProbe::Absent; 3]));
        assert_eq!(status.kind, InstallKind::Portable);
        assert_eq!(status.reason, "noRegistryEntry");
        assert!(!status.auto_update);
    }

    #[test]
    fn unknown_when_registry_read_failed() {
        let dir = fake_dir("denied", false);
        let status = classify(&dir, PRODUCT_NAME, &probe(vec![SlotProbe::Failed("open:0x00000005".into())]));
        assert_eq!(status.kind, InstallKind::Unknown);
        assert_eq!(status.reason, "readFailed");
        assert!(!status.auto_update);
    }

    #[test]
    fn registry_failure_does_not_mask_positive_match() {
        let dir = fake_dir("mixed", true);
        let status = classify(
            &dir,
            PRODUCT_NAME,
            &probe(vec![
                SlotProbe::Failed("open:0x00000005".into()),
                present(Some(PRODUCT_NAME), Some(&dir.to_string_lossy())),
            ]),
        );
        assert_eq!(status.kind, InstallKind::Installed);
    }

    #[test]
    fn unknown_when_install_dir_missing() {
        let dir = fake_dir("stale", false);
        let gone = dir.join("not-there");
        let status = classify(&dir, PRODUCT_NAME, &probe(vec![present(Some(PRODUCT_NAME), Some(&gone.to_string_lossy()))]));
        assert_eq!(status.kind, InstallKind::Unknown);
        assert_eq!(status.reason, "installDirMissing");
    }

    #[test]
    fn unknown_when_uninstaller_missing() {
        let dir = fake_dir("no-uninst", false);
        let status = classify(&dir, PRODUCT_NAME, &probe(vec![present(Some(PRODUCT_NAME), Some(&dir.to_string_lossy()))]));
        assert_eq!(status.kind, InstallKind::Unknown);
        assert_eq!(status.reason, "uninstallerMissing");
    }

    #[test]
    fn unknown_when_display_name_differs() {
        let dir = fake_dir("display", true);
        let status = classify(&dir, PRODUCT_NAME, &probe(vec![present(Some("Some Other App"), Some(&dir.to_string_lossy()))]));
        assert_eq!(status.kind, InstallKind::Unknown);
        assert_eq!(status.reason, "displayNameMismatch");
    }

    #[test]
    fn unknown_when_display_name_missing() {
        let dir = fake_dir("display-none", true);
        let status = classify(&dir, PRODUCT_NAME, &probe(vec![present(None, Some(&dir.to_string_lossy()))]));
        assert_eq!(status.kind, InstallKind::Unknown);
        assert_eq!(status.reason, "displayNameMissing");
    }

    #[test]
    fn unknown_when_install_location_missing() {
        let dir = fake_dir("no-loc", true);
        let status = classify(&dir, PRODUCT_NAME, &probe(vec![present(Some(PRODUCT_NAME), None)]));
        assert_eq!(status.kind, InstallKind::Unknown);
        assert_eq!(status.reason, "installLocationMissing");
    }

    #[test]
    fn unknown_when_install_location_is_relative() {
        let dir = fake_dir("relative", true);
        let status = classify(&dir, PRODUCT_NAME, &probe(vec![present(Some(PRODUCT_NAME), Some("AoE2 Mod Manager"))]));
        assert_eq!(status.kind, InstallKind::Unknown);
        assert_eq!(status.reason, "installLocationUnresolved");
    }

    #[test]
    fn unknown_when_exe_runs_from_copied_install_dir() {
        // 注册表指向原始安装目录（有效），当前 EXE 却在另一份拷贝里
        let original = fake_dir("original", true);
        let copy = fake_dir("copy", true);
        let status = classify(&copy, PRODUCT_NAME, &probe(vec![present(Some(PRODUCT_NAME), Some(&original.to_string_lossy()))]));
        assert_eq!(status.kind, InstallKind::Unknown);
        assert_eq!(status.reason, "locationMismatch");
    }

    #[test]
    fn unknown_when_two_views_conflict() {
        let a = fake_dir("conflict-a", true);
        let b = fake_dir("conflict-b", true);
        let exe = fake_dir("conflict-exe", false);
        let status = classify(
            &exe,
            PRODUCT_NAME,
            &probe(vec![
                present(Some(PRODUCT_NAME), Some(&a.to_string_lossy())),
                present(Some(PRODUCT_NAME), Some(&b.to_string_lossy())),
            ]),
        );
        assert_eq!(status.kind, InstallKind::Unknown);
        assert_eq!(status.reason, "locationMismatch");
    }

    #[test]
    fn installed_when_both_install_and_portable_exist_and_exe_is_installed() {
        let install_dir = fake_dir("coexist-install", true);
        let portable_dir = fake_dir("coexist-portable", true);
        let status = classify(
            &install_dir,
            PRODUCT_NAME,
            &probe(vec![
                present(Some(PRODUCT_NAME), Some(&install_dir.to_string_lossy())),
                SlotProbe::Absent,
                SlotProbe::Absent,
            ]),
        );
        assert_eq!(status.kind, InstallKind::Installed);
        // 反向：exe 在 Portable 目录，注册表仍指向安装目录 → 不得判成 installed
        let status = classify(
            &portable_dir,
            PRODUCT_NAME,
            &probe(vec![present(Some(PRODUCT_NAME), Some(&install_dir.to_string_lossy()))]),
        );
        assert_ne!(status.kind, InstallKind::Installed);
        assert_eq!(status.kind, InstallKind::Unknown);
    }

    #[test]
    fn portable_after_uninstall_leftover_manuproductkey_is_not_evidence() {
        // 卸载后 UNINSTKEY 已删除（三个位置都 Absent），只剩 MANUPRODUCTKEY 残留：
        // 本模块不读 MANUPRODUCTKEY，因此当前 Portable 应判成 portable
        let portable_dir = fake_dir("after-uninstall", false);
        let status = classify(&portable_dir, PRODUCT_NAME, &probe(vec![SlotProbe::Absent; 3]));
        assert_eq!(status.kind, InstallKind::Portable);
    }

    #[test]
    fn normalize_dir_rules() {
        assert_eq!(normalize_dir(r#""C:\Foo\Bar\\""#).as_deref(), Some(r"c:\foo\bar"));
        assert_eq!(normalize_dir("C:/Foo/./Bar/").as_deref(), Some(r"c:\foo\bar"));
        assert_eq!(normalize_dir(r"C:\Foo\..\Bar").as_deref(), Some(r"c:\bar"));
        assert_eq!(normalize_dir(r"\\server\share\dir").as_deref(), Some(r"\\server\share\dir"));
        assert_eq!(normalize_dir(r"relative\path"), None);
        assert_eq!(normalize_dir(r"C:foo"), None);
        assert_eq!(normalize_dir(r"C:\Foo\..\..\..\Bar"), None);
        assert_eq!(normalize_dir("   "), None);
        assert_eq!(normalize_dir(r"%AOE2MM_NOT_A_REAL_VAR%\x"), None);
    }
}
