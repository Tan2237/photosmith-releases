//! 隔离区。云盘挂载盘没有 `$Recycle.Bin`（docs/03 §1.5 实测），
//! 所以删除一律先进隔离区，保留期到了再真删。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

static TRASH_LOCK: Mutex<()> = Mutex::new(());

fn trash_lock() -> Result<MutexGuard<'static, ()>> {
    TRASH_LOCK
        .lock()
        .map_err(|_| crate::error::env_err("隔离区锁已损坏"))
}

use serde::{Deserialize, Serialize};

use crate::error::Result;

/// 隔离区里的一条记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrashEntry {
    /// 原绝对路径，恢复时用。
    pub original: String,
    /// 隔离区里的实际路径。
    pub stored: String,
    pub bytes: u64,
    pub moved_at: String,
    /// 相对原始时间的过期时间（unix 秒）。
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TrashManifest {
    pub v: u32,
    pub entries: Vec<TrashEntry>,
}

impl TrashManifest {
    pub fn load(root: &Path) -> Result<Self> {
        let p = manifest_path(root);
        let raw = match fs::read_to_string(&p) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(TrashManifest {
                    v: 1,
                    entries: Vec::new(),
                });
            }
            Err(err) => {
                return Err(crate::error::env_err(format!(
                    "无法读取隔离区清单 {}: {err}",
                    p.display()
                )));
            }
        };
        // 损坏不是空清单：继续写入会抹掉所有既有恢复记录。
        serde_json::from_str(&raw)
            .map_err(|err| crate::error::env_err(format!("隔离区清单损坏 {}: {err}", p.display())))
    }

    pub fn save(&self, root: &Path) -> std::io::Result<()> {
        fs::create_dir_all(root)?;
        let p = manifest_path(root);
        let tmp = p.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        fs::rename(&tmp, p)
    }
}

fn manifest_path(root: &Path) -> PathBuf {
    root.join("manifest.json")
}

fn claim_stored(dir: &Path, tag: &str, name: &str) -> std::io::Result<PathBuf> {
    for n in 0..=9999u32 {
        let stored = if n == 0 {
            dir.join(format!("{tag}_{name}"))
        } else {
            dir.join(format!("{tag}_{n}_{name}"))
        };
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&stored)
        {
            Ok(file) => {
                drop(file);
                return Ok(stored);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "隔离区可用名称已耗尽",
    ))
}

/// 清单保存失败后的回滚仍需防止外部进程抢名，不能为恢复原路径而覆盖新文件。
fn rollback_move(source: &Path, destination: &Path) -> std::io::Result<()> {
    let claimed = crate::apply::claim_target(destination, crate::config::SameName::Skip)?;
    crate::apply::move_into(source, &claimed)
}

/// 把文件移入隔离区。原路径只用于提高可读性，实际占位必须原子且唯一。
pub fn put(path: &Path, root: &Path, retain_days: u32) -> Result<TrashEntry> {
    let _guard = trash_lock()?;
    // 先确认清单可读写，再动文件；读取失败时源文件必须留在原位。
    let mut m = TrashManifest::load(root)?;
    let meta = fs::metadata(path)?;
    let day = chrono::Utc::now().format("%Y%m%d").to_string();
    let dir = root.join(&day);
    fs::create_dir_all(&dir)?;

    // 用原路径的哈希做前戳，避免不同目录同名文件冲突。
    let original = path.display().to_string();
    let tag = blake3::hash(original.as_bytes()).to_hex().to_string();
    let tag = &tag[..8];
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let stored = claim_stored(&dir, tag, name)?;

    // 与 apply 共用 CloudDrive 安全移动；直接 rename 到空占位会丢内容。
    crate::apply::move_into(path, &stored)?;

    let now = chrono::Utc::now();
    let entry = TrashEntry {
        original,
        stored: stored.display().to_string(),
        bytes: meta.len(),
        moved_at: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        expires_at: (now + chrono::Duration::days(retain_days as i64)).timestamp(),
    };

    if m.v == 0 {
        m.v = 1;
    }
    m.entries.push(entry.clone());
    if let Err(save_err) = m.save(root) {
        let rollback = rollback_move(Path::new(&entry.stored), Path::new(&entry.original));
        return Err(match rollback {
            Ok(()) => {
                crate::error::env_err(format!("隔离区清单保存失败，已恢复原文件: {save_err}"))
            }
            Err(rollback_err) => crate::error::env_err(format!(
                "隔离区清单保存失败: {save_err}；回滚失败: {rollback_err}；请核查隔离区路径 {}",
                entry.stored
            )),
        });
    }

    Ok(entry)
}

/// `stored` 是否真的在隔离区根下。
///
/// 只按字符串相等去 manifest 里找是不够的：manifest 是磁盘上的 JSON，
/// 用户可以改，HTTP 请求也可以直接传任意路径。`purge` 曾经因此能删掉
/// 隔离区外的任何文件。
fn ensure_inside_root(stored: &str, root: &Path) -> Result<()> {
    let root = root
        .canonicalize()
        .map_err(|_| crate::error::env_err("隔离区目录不存在"))?;
    let p = Path::new(stored)
        .canonicalize()
        .map_err(|_| crate::error::env_err("隔离区路径无效"))?;
    if !p.starts_with(&root) {
        return Err(crate::error::env_err(format!(
            "路径不在隔离区内: {}",
            p.display()
        )));
    }
    Ok(())
}

/// 恢复一个条目到原路径。原路径已存在时加序号。
pub fn restore(stored: &str, root: &Path) -> Result<PathBuf> {
    let _guard = trash_lock()?;
    ensure_inside_root(stored, root)?;
    let mut m = TrashManifest::load(root)?;
    let idx = m
        .entries
        .iter()
        .position(|e| e.stored == stored)
        .ok_or_else(|| crate::error::env_err("隔离区无此条目"))?;
    let e = m.entries.remove(idx);

    let src = Path::new(&e.stored);
    if let Some(parent) = Path::new(&e.original).parent() {
        fs::create_dir_all(parent)?;
    }
    // 其他进程可能同时创建原文件名；复用 apply 的占位与跨卷移动，
    // 避免覆盖新文件，也避免隔离区和原路径不在同一卷时无法恢复。
    let target =
        crate::apply::claim_target(Path::new(&e.original), crate::config::SameName::AutoRename)?;
    crate::apply::move_into(src, &target)?;
    if let Err(save_err) = m.save(root) {
        let rollback = rollback_move(&target, Path::new(&e.stored));
        return Err(match rollback {
            Ok(()) => {
                crate::error::env_err(format!("隔离区清单保存失败，已恢复隔离区条目: {save_err}"))
            }
            Err(rollback_err) => crate::error::env_err(format!(
                "隔离区清单保存失败: {save_err}；回滚失败: {rollback_err}；请核查恢复路径 {}",
                target.display()
            )),
        });
    }
    Ok(target)
}

/// 彻底删除一个条目。
/// 必须是 manifest 里的条目且位于隔离区根下 —— 否则删的是用户的其他文件。
pub fn purge(stored: &str, root: &Path) -> Result<()> {
    let _guard = trash_lock()?;
    ensure_inside_root(stored, root)?;
    let mut m = TrashManifest::load(root)?;
    if !m.entries.iter().any(|e| e.stored == stored) {
        return Err(crate::error::env_err(format!(
            "隔离区清单里没有这个条目: {stored}"
        )));
    }
    m.entries.retain(|e| e.stored != stored);
    fs::remove_file(stored)?;
    m.save(root)?;
    Ok(())
}

/// 清理过期条目，返回 (删除数, 释放字节)。
pub fn purge_expired(root: &Path, dry_run: bool) -> Result<(u64, u64)> {
    let _guard = trash_lock()?;
    let mut m = TrashManifest::load(root)?;
    let now = chrono::Utc::now().timestamp();
    let expired: Vec<_> = m.entries.iter().filter(|e| e.expires_at <= now).collect();

    // 清单可以被手工修改，批量清理必须与单项 purge 一样限制在隔离区内。
    // 先检查整批，发现越界路径时不删除任何文件；已经不存在的条目允许随清单清理。
    for e in &expired {
        match fs::symlink_metadata(&e.stored) {
            Ok(_) => ensure_inside_root(&e.stored, root)?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
    }
    if dry_run {
        return Ok((expired.len() as u64, expired.iter().map(|e| e.bytes).sum()));
    }

    let mut n = 0u64;
    let mut bytes = 0u64;
    let mut keep = Vec::new();
    let mut failures = Vec::new();
    for e in m.entries.iter() {
        if e.expires_at > now {
            keep.push(e.clone());
            continue;
        }
        match fs::remove_file(&e.stored) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                failures.push(format!("{}: {err}", e.stored));
                keep.push(e.clone());
                continue;
            }
        }
        n += 1;
        bytes += e.bytes;
        if let Some(p) = Path::new(&e.stored).parent() {
            let _ = fs::remove_dir(p);
        }
    }

    // 删除失败的文件必须继续留在清单里，否则用户会失去唯一的恢复入口。
    m.entries = keep;
    m.save(root)?;
    if failures.is_empty() {
        Ok((n, bytes))
    } else {
        Err(crate::error::env_err(format!(
            "部分过期条目删除失败: {}",
            failures.join("; ")
        )))
    }
}

/// 隔离区占用统计。
pub fn usage(root: &Path) -> Result<(u64, u64)> {
    let m = TrashManifest::load(root)?;
    Ok((
        m.entries.len() as u64,
        m.entries.iter().map(|e| e.bytes).sum(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn write(p: &Path, d: &[u8]) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, d).unwrap();
    }

    #[test]
    fn put_and_restore() {
        let d = tmp();
        let root = d.path().join("trash");
        let f = d.path().join("in/photo.jpg");
        write(&f, b"data");

        let e = put(&f, &root, 30).unwrap();
        assert!(!f.exists());
        assert!(Path::new(&e.stored).exists());
        assert_eq!(e.bytes, 4);

        let restored = restore(&e.stored, &root).unwrap();
        assert_eq!(restored, f);
        assert!(f.exists());
        assert!(!Path::new(&e.stored).exists());
    }

    #[test]
    fn same_name_in_different_dirs_does_not_collide() {
        let d = tmp();
        let root = d.path().join("trash");
        let a = d.path().join("a/photo.jpg");
        let b = d.path().join("b/photo.jpg");
        write(&a, b"aaa");
        write(&b, b"bbb");

        let ea = put(&a, &root, 30).unwrap();
        let eb = put(&b, &root, 30).unwrap();
        assert_ne!(ea.stored, eb.stored);
        assert!(Path::new(&ea.stored).exists());
        assert!(Path::new(&eb.stored).exists());
    }

    #[test]
    fn restore_renames_when_original_occupied() {
        let d = tmp();
        let root = d.path().join("trash");
        let f = d.path().join("photo.jpg");
        write(&f, b"old");

        let e = put(&f, &root, 30).unwrap();
        write(&f, b"new"); // 原路径被新文件占用

        let restored = restore(&e.stored, &root).unwrap();
        assert_ne!(restored, f);
        assert!(restored.exists());
        assert_eq!(fs::read(&f).unwrap(), b"new");
        assert_eq!(fs::read(&restored).unwrap(), b"old");
    }

    #[test]
    fn purge_expired_removes_old_entries() {
        let d = tmp();
        let root = d.path().join("trash");
        let f = d.path().join("x.jpg");
        write(&f, b"x");

        let e = put(&f, &root, 0).unwrap(); // 立即过期
                                            // 手动把过期时间调到过去
        let mut m = TrashManifest::load(&root).unwrap();
        m.entries[0].expires_at = chrono::Utc::now().timestamp() - 100;
        m.save(&root).unwrap();

        let (n, bytes) = purge_expired(&root, false).unwrap();
        assert_eq!(n, 1);
        assert_eq!(bytes, 1);
        assert!(!Path::new(&e.stored).exists());
        assert!(TrashManifest::load(&root).unwrap().entries.is_empty());
    }

    #[test]
    fn purge_expired_dry_run_keeps_files() {
        let d = tmp();
        let root = d.path().join("trash");
        let f = d.path().join("x.jpg");
        write(&f, b"x");
        let e = put(&f, &root, 0).unwrap();

        let mut m = TrashManifest::load(&root).unwrap();
        m.entries[0].expires_at = chrono::Utc::now().timestamp() - 100;
        m.save(&root).unwrap();

        let (n, _) = purge_expired(&root, true).unwrap();
        assert_eq!(n, 1);
        assert!(Path::new(&e.stored).exists(), "干跑不应删文件");
    }

    #[test]
    fn usage_counts() {
        let d = tmp();
        let root = d.path().join("trash");
        for i in 0..3 {
            let f = d.path().join(format!("f{i}.jpg"));
            write(&f, &[0u8; 10]);
            put(&f, &root, 30).unwrap();
        }
        let (count, bytes) = usage(&root).unwrap();
        assert_eq!(count, 3);
        assert_eq!(bytes, 30);
    }

    #[test]
    fn purge_rejects_path_outside_root() {
        let d = tmp();
        let root = d.path().join("trash");
        std::fs::create_dir_all(&root).unwrap();
        let outside = d.path().join("outside.txt");
        write(&outside, b"keep me");

        let err = purge(outside.to_str().unwrap(), &root).unwrap_err();
        assert!(outside.exists(), "隔离区外的文件不能被删: {err}");
    }

    #[test]
    fn purge_rejects_entry_not_in_manifest() {
        let d = tmp();
        let root = d.path().join("trash");
        std::fs::create_dir_all(root.join("20260101")).unwrap();
        let orphan = root.join("20260101/orphan.jpg");
        write(&orphan, b"x");

        let err = purge(orphan.to_str().unwrap(), &root).unwrap_err();
        assert!(orphan.exists(), "不在清单里的文件不能被删: {err}");
    }

    #[test]
    fn restore_rejects_path_outside_root() {
        let d = tmp();
        let root = d.path().join("trash");
        std::fs::create_dir_all(&root).unwrap();
        let outside = d.path().join("outside.txt");
        write(&outside, b"keep");
        let err = restore(outside.to_str().unwrap(), &root).unwrap_err();
        assert!(outside.exists(), "外部文件不能被移走: {err}");
    }

    #[test]
    fn purge_single_entry() {
        let d = tmp();
        let root = d.path().join("trash");
        let f = d.path().join("y.jpg");
        write(&f, b"y");
        let e = put(&f, &root, 30).unwrap();

        purge(&e.stored, &root).unwrap();
        assert!(!Path::new(&e.stored).exists());
        assert!(TrashManifest::load(&root).unwrap().entries.is_empty());
    }

    #[test]
    fn same_original_path_twice_preserves_both_copies() {
        let d = tmp();
        let root = d.path().join("trash");
        let f = d.path().join("photo.jpg");
        write(&f, b"old");
        let first = put(&f, &root, 30).unwrap();
        write(&f, b"new");
        let second = put(&f, &root, 30).unwrap();

        assert_ne!(first.stored, second.stored);
        assert_eq!(fs::read(&first.stored).unwrap(), b"old");
        assert_eq!(fs::read(&second.stored).unwrap(), b"new");
        let manifest = TrashManifest::load(&root).unwrap();
        assert_eq!(manifest.entries.len(), 2);
        assert!(manifest
            .entries
            .iter()
            .all(|e| Path::new(&e.stored).exists()));
    }

    #[test]
    fn restoring_same_original_twice_preserves_all_copies() {
        let d = tmp();
        let root = d.path().join("trash");
        let f = d.path().join("photo.jpg");
        write(&f, b"old");
        let first = put(&f, &root, 30).unwrap();
        write(&f, b"new");
        let second = put(&f, &root, 30).unwrap();

        let first_restored = restore(&first.stored, &root).unwrap();
        let second_restored = restore(&second.stored, &root).unwrap();
        assert_ne!(first_restored, second_restored);
        assert_eq!(fs::read(first_restored).unwrap(), b"old");
        assert_eq!(fs::read(second_restored).unwrap(), b"new");
        assert!(TrashManifest::load(&root).unwrap().entries.is_empty());
    }

    #[test]
    fn purge_expired_rejects_outside_entry_before_deleting() {
        let d = tmp();
        let root = d.path().join("trash");
        let inside = d.path().join("inside.jpg");
        write(&inside, b"inside");
        let entry = put(&inside, &root, 30).unwrap();
        let outside = d.path().join("outside.jpg");
        write(&outside, b"outside");

        let mut m = TrashManifest::load(&root).unwrap();
        m.entries[0].expires_at = chrono::Utc::now().timestamp() - 100;
        m.entries.push(TrashEntry {
            original: outside.display().to_string(),
            stored: outside.display().to_string(),
            bytes: 7,
            moved_at: String::new(),
            expires_at: chrono::Utc::now().timestamp() - 100,
        });
        m.save(&root).unwrap();

        let err = purge_expired(&root, false).unwrap_err();
        assert!(err.to_string().contains("路径不在隔离区内"));
        assert_eq!(fs::read(&outside).unwrap(), b"outside");
        assert!(Path::new(&entry.stored).exists(), "越界条目应阻断整批删除");
        assert_eq!(TrashManifest::load(&root).unwrap().entries.len(), 2);
    }

    #[test]
    fn purge_expired_keeps_failed_entry_in_manifest() {
        let d = tmp();
        let root = d.path().join("trash");
        let blocked = root.join("20260101/blocked");
        std::fs::create_dir_all(&blocked).unwrap();
        let m = TrashManifest {
            v: 1,
            entries: vec![TrashEntry {
                original: d.path().join("original.jpg").display().to_string(),
                stored: blocked.display().to_string(),
                bytes: 1,
                moved_at: String::new(),
                expires_at: chrono::Utc::now().timestamp() - 100,
            }],
        };
        m.save(&root).unwrap();

        let err = purge_expired(&root, false).unwrap_err();
        assert!(err.to_string().contains("部分过期条目删除失败"));
        assert!(blocked.exists());
        assert_eq!(TrashManifest::load(&root).unwrap().entries.len(), 1);
    }

    #[test]
    fn corrupt_manifest_blocks_put_without_moving_source() {
        let d = tmp();
        let root = d.path().join("trash");
        let existing = d.path().join("existing.jpg");
        write(&existing, b"existing");
        let entry = put(&existing, &root, 30).unwrap();
        fs::write(root.join("manifest.json"), b"{not-json").unwrap();
        let pending = d.path().join("pending.jpg");
        write(&pending, b"pending");

        let err = put(&pending, &root, 30).unwrap_err();
        assert!(err.to_string().contains("隔离区清单损坏"));
        assert_eq!(fs::read(&pending).unwrap(), b"pending");
        assert!(Path::new(&entry.stored).exists());
        assert!(usage(&root).is_err());
    }

    #[test]
    fn put_manifest_failure_rolls_back_file() {
        let d = tmp();
        let root = d.path().join("trash");
        std::fs::create_dir_all(root.join("manifest.tmp")).unwrap();
        let f = d.path().join("photo.jpg");
        write(&f, b"data");

        let err = put(&f, &root, 30).unwrap_err();
        assert_eq!(fs::read(&f).unwrap(), b"data", "清单失败时原文件必须恢复");
        assert!(err.to_string().contains("已恢复原文件"));
    }

    #[test]
    fn restore_manifest_failure_rolls_back_file() {
        let d = tmp();
        let root = d.path().join("trash");
        let f = d.path().join("photo.jpg");
        write(&f, b"data");
        let entry = put(&f, &root, 30).unwrap();
        std::fs::create_dir_all(root.join("manifest.tmp")).unwrap();

        let err = restore(&entry.stored, &root).unwrap_err();
        assert_eq!(fs::read(&entry.stored).unwrap(), b"data");
        assert!(!f.exists(), "回滚后应恢复进入隔离区前的状态");
        assert_eq!(TrashManifest::load(&root).unwrap().entries.len(), 1);
        assert!(err.to_string().contains("已恢复隔离区条目"));
    }
}
