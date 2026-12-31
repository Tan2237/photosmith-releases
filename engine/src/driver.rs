use serde::{Deserialize, Serialize};

/// 挂载点类型。对应 `event.schema.json` 的 `driver.detected.kind`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriverKind {
    Local,
    CloudMount,
    Removable,
    NetworkShare,
    Unknown,
}

impl DriverKind {
    /// 建议的并发度。云盘受每文件握手延迟主导，提高读取并发收益最大。
    pub fn suggested_concurrency(self) -> (u32, u32) {
        match self {
            Self::CloudMount => (16, 4),
            Self::NetworkShare => (8, 2),
            Self::Removable => (4, 2),
            Self::Local | Self::Unknown => (8, 4),
        }
    }
}

/// 多个目标根共存时取各项最小值，避免把任意一种盘的并发建议套到更保守的盘上。
pub fn suggested_concurrency_for<'a>(paths: impl IntoIterator<Item = &'a str>) -> (u32, u32) {
    let mut best: Option<(u32, u32)> = None;
    for path in paths {
        let current = probe(path).kind.suggested_concurrency();
        best = Some(match best {
            Some((read, write)) => (read.min(current.0), write.min(current.1)),
            None => current,
        });
    }
    best.unwrap_or((8, 4))
}

/// 探测结果。`unc` 仅在盘符背后有网络提供者时存在。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub kind: DriverKind,
    pub unc: Option<String>,
    pub volume_label: Option<String>,
}

/// 判断路径的挂载类型。
///
/// 云盘经 CloudDrive 这类工具挂载后，盘符本身看起来和本地盘无异，
/// 必须查 `WNetGetConnection` 拿到背后的 UNC 才能分辨。实测：
///
/// ```text
/// DeviceID DriveType ProviderName            FileSystem VolumeName
/// H:       4         \\CloudDrive\CloudDrive CloudFS    CloudDrive
/// ```
pub fn probe(path: &str) -> Probe {
    let root = root_of(path);

    if root.starts_with("\\\\") {
        let kind = if is_clouddrive_unc(&root) {
            DriverKind::CloudMount
        } else {
            DriverKind::NetworkShare
        };
        return Probe {
            kind,
            unc: Some(root),
            volume_label: None,
        };
    }

    platform::probe_drive(&root)
}

/// 取路径的根：`H:\a\b` → `H:\`，`\\srv\share\a` → `\\srv\share`。
pub(crate) fn root_of(path: &str) -> String {
    let p = path.trim();
    if p.starts_with("\\\\") {
        let mut parts = p.trim_start_matches("\\\\").splitn(3, '\\');
        let host = parts.next().unwrap_or_default();
        let share = parts.next().unwrap_or_default();
        return format!("\\\\{host}\\{share}");
    }
    if p.len() >= 2 && p.as_bytes()[1] == b':' {
        return format!("{}:\\", p[..1].to_ascii_uppercase());
    }
    p.to_string()
}

fn is_clouddrive_unc(unc: &str) -> bool {
    unc.to_ascii_lowercase().starts_with("\\\\clouddrive")
}

#[cfg(windows)]
mod platform {
    use super::{is_clouddrive_unc, DriverKind, Probe};
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    const DRIVE_REMOTE: u32 = 4;
    const DRIVE_CDROM: u32 = 5;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
        fn GetVolumeInformationW(
            root: *const u16,
            volume_name: *mut u16,
            volume_name_size: u32,
            serial: *mut u32,
            max_component: *mut u32,
            flags: *mut u32,
            fs_name: *mut u16,
            fs_name_size: u32,
        ) -> i32;
    }

    #[link(name = "mpr")]
    extern "system" {
        fn WNetGetConnectionW(
            lp_local_name: *const u16,
            lp_remote_name: *mut u16,
            lp_length: *mut u32,
        ) -> u32;
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// 取盘符的网络提供者 UNC。非网络盘返回 None。
    fn net_provider(root: &str) -> Option<String> {
        // 盘符名不带尾部分隔符：`H:` 而非 `H:\`
        let drive = root.trim_end_matches(['\\', '/']);
        let drive_w = wide(drive);
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;

        // SAFETY: 两个指针都指向本函数拥有的、以 NUL 结尾/有长度上限的缓冲区。
        let rc = unsafe { WNetGetConnectionW(drive_w.as_ptr(), buf.as_mut_ptr(), &mut len) };
        if rc != 0 {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    fn volume_label(root: &str) -> Option<String> {
        let root_w = wide(root);
        let mut buf = vec![0u16; 261];
        // SAFETY: 所有可选出参传空指针，卷标缓冲区由本函数持有且长度正确。
        let ok = unsafe {
            GetVolumeInformationW(
                root_w.as_ptr(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        };
        if ok == 0 {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    pub fn probe_drive(root: &str) -> Probe {
        let root_w = wide(root);
        // SAFETY: 指针指向以 NUL 结尾的宽字符串，生命周期覆盖调用。
        let dtype = unsafe { GetDriveTypeW(root_w.as_ptr()) };

        let unc = net_provider(root);
        let kind = match dtype {
            DRIVE_REMOTE => match &unc {
                Some(u) if is_clouddrive_unc(u) => DriverKind::CloudMount,
                _ => DriverKind::NetworkShare,
            },
            DRIVE_REMOVABLE | DRIVE_CDROM => DriverKind::Removable,
            DRIVE_FIXED => DriverKind::Local,
            // 无法识别的类型若有网络提供者，仍按网络盘处理。
            _ if unc.is_some() => DriverKind::NetworkShare,
            _ => DriverKind::Unknown,
        };

        Probe {
            kind,
            unc,
            volume_label: volume_label(root),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn fixed_drive_is_local() {
            let p = probe_drive("C:\\");
            assert_eq!(p.kind, DriverKind::Local);
        }

        #[test]
        fn nonexistent_drive_is_not_local() {
            let p = probe_drive("Z:\\");
            assert_ne!(p.kind, DriverKind::Local);
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{DriverKind, Probe};

    pub fn probe_drive(_root: &str) -> Probe {
        Probe {
            kind: DriverKind::Unknown,
            unc: None,
            volume_label: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_of_drive_path() {
        assert_eq!(root_of("H:\\123云盘"), "H:\\");
        assert_eq!(root_of("h:/x"), "H:\\");
    }

    #[test]
    fn root_of_unc_path() {
        assert_eq!(
            root_of("\\\\CloudDrive\\CloudDrive\\a\\b"),
            "\\\\CloudDrive\\CloudDrive"
        );
        assert_eq!(root_of("\\\\nas\\photos"), "\\\\nas\\photos");
    }

    #[test]
    fn clouddrive_unc_is_cloud_mount() {
        assert_eq!(
            probe("\\\\CloudDrive\\CloudDrive").kind,
            DriverKind::CloudMount
        );
    }

    #[test]
    fn generic_unc_is_network_share() {
        assert_eq!(probe("\\\\nas\\photos\\x").kind, DriverKind::NetworkShare);
    }

    #[test]
    fn cloud_mount_read_concurrency_exceeds_write() {
        let (read, write) = DriverKind::CloudMount.suggested_concurrency();
        assert_eq!(read, 16);
        assert_eq!(write, 4);
    }

    #[test]
    fn multiple_roots_take_conservative_concurrency() {
        // 空迭代回落到本地默认，不 panic。
        assert_eq!(
            suggested_concurrency_for(std::iter::empty::<&str>()),
            (8, 4)
        );
        // 同一路径重复不改变结果；具体盘符类型取决于运行环境，但至少不为 0。
        let (read, write) = suggested_concurrency_for(["C:\\", "C:\\"]);
        assert!(read >= 4 && write >= 2);
    }
}
