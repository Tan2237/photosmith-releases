//! 文件改名与撤销。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::meta;

/// 改名规则。
#[derive(Debug, Clone)]
pub struct RenameOptions {
    /// 按拍摄时间重命名，模板同 layout 的文件名模板。
    pub by_time_template: Option<String>,
    /// 清理 `(1)` `_1` 这类复制后缀。
    pub strip_copy_suffix: bool,
    /// 批量替换（原串, 新串）。
    pub replacements: Vec<(String, String)>,
    /// 干跑。
    pub dry_run: bool,
}

impl Default for RenameOptions {
    fn default() -> Self {
        Self {
            by_time_template: None,
            strip_copy_suffix: true,
            replacements: Vec::new(),
            dry_run: false,
        }
    }
}

/// 失败列表：(路径, 错误描述)。
pub type Errors = Vec<(String, String)>;

/// 一条改名的预览。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenamePlanItem {
    pub id: u64,
    pub from: String,
    pub to: String,
    /// 这条为什么改 / 不改。
    pub reason: String,
    pub changed: bool,
    /// 该条目是否被勾选执行。
    #[serde(default = "default_true")]
    pub selected: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenamePlan {
    pub v: u32,
    pub created_at: String,
    pub items: Vec<RenamePlanItem>,
}

/// 生成改名计划。不落盘。
pub fn plan(files: &[PathBuf], opts: &RenameOptions) -> RenamePlan {
    let mut items = Vec::with_capacity(files.len());
    // 记录本次计划里已经占用的目标名，避免自己和自己撞车。
    let mut taken: HashSet<String> = HashSet::new();

    for (idx, p) in files.iter().enumerate() {
        let id = idx as u64 + 1;
        let original = match p.file_name().and_then(|n| n.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };

        let mut name = original.clone();
        let mut reasons = Vec::new();

        // 1) 按拍摄时间重命名
        if let Some(tpl) = &opts.by_time_template {
            let m = meta::read(p);
            let when = m
                .captured
                .or_else(|| meta::parse_date_from_filename(&original));
            if let Some(when) = when {
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
                let ctx = crate::layout::Ctx {
                    meta: &m,
                    when,
                    ext,
                    place: None,
                    fallback: crate::config::FallbackViz::KeepOriginal,
                };
                let new = crate::layout::render_filename(tpl, &original, &ctx);
                if new != name {
                    reasons.push(format!("by_time:{}", when.format("%Y%m%d_%H%M%S")));
                    name = new;
                }
            }
        }

        // 2) 清理复制后缀
        if opts.strip_copy_suffix {
            let stem = name
                .rsplit_once('.')
                .map(|(s, _)| s)
                .unwrap_or(&name)
                .to_string();
            let ext = name
                .rsplit_once('.')
                .map(|(_, e)| format!(".{e}"))
                .unwrap_or_default();
            if crate::dedupe::has_copy_suffix(&stem) {
                if let Some(stripped) = strip_suffix(&stem) {
                    name = format!("{stripped}{ext}");
                    reasons.push("strip_copy_suffix".to_string());
                }
            }
        }

        // 3) 批量替换
        for (from, to) in &opts.replacements {
            if !from.is_empty() && name.contains(from) {
                name = name.replace(from, to);
                reasons.push(format!("replace:{from}->{to}"));
            }
        }

        // 4) 与已有文件/本计划冲突则加序号
        let parent = p.parent().unwrap_or(Path::new("."));
        let mut candidate = parent.join(&name);
        if name != original {
            let mut n = 1u32;
            while (candidate.exists() && candidate != *p) || taken.contains(&key(&candidate)) {
                let stem = name
                    .rsplit_once('.')
                    .map(|(s, _)| s)
                    .unwrap_or(&name)
                    .to_string();
                let ext = name
                    .rsplit_once('.')
                    .map(|(_, e)| format!(".{e}"))
                    .unwrap_or_default();
                name = format!("{stem} ({n}){ext}");
                candidate = parent.join(&name);
                n += 1;
                if n > 9999 {
                    break;
                }
            }
            taken.insert(key(&candidate));
        }

        let changed = name != original;
        items.push(RenamePlanItem {
            id,
            from: p.display().to_string(),
            to: candidate.display().to_string(),
            reason: if reasons.is_empty() {
                "unchanged".to_string()
            } else {
                reasons.join("; ")
            },
            changed,
            selected: changed,
        });
    }

    RenamePlan {
        v: 1,
        created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        items,
    }
}

fn key(p: &Path) -> String {
    p.display().to_string().to_lowercase()
}

/// Windows 的 rename 会替换已有文件；先原子占位，避免计划生成后的新文件被覆盖。
fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    if !from.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("无法确认改名源文件: {}", from.display()),
        ));
    }
    let claim = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    drop(claim);
    crate::apply::move_into(from, to)
}

/// `IMG_1 (1)` → `IMG_1`，`IMG_1_2` → `IMG_1`。
///
/// 与 `dedupe::has_copy_suffix` 共用同一套判定：尾随数字不超过两位，
/// 否则 `IMG_1234` 会被误改成 `IMG`。
pub fn strip_suffix(stem: &str) -> Option<String> {
    if !crate::dedupe::has_copy_suffix(stem) {
        return None;
    }
    let t = stem.trim_end();
    let chars: Vec<char> = t.chars().collect();

    if chars.last() == Some(&')') {
        let i = chars.iter().rposition(|&c| c == '(')?;
        let out: String = chars[..i].iter().collect();
        let out = out.trim_end().to_string();
        return (!out.is_empty()).then_some(out);
    }

    let mut i = chars.len();
    while i > 0 && chars[i - 1].is_ascii_digit() {
        i -= 1;
    }
    if i == 0 {
        return None;
    }
    let out: String = chars[..i - 1].iter().collect();
    let out = out.trim_end().to_string();
    (!out.is_empty()).then_some(out)
}

/// 改动记录，用于撤销。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UndoEntry {
    pub from: String,
    pub to: String,
    pub at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UndoLog {
    pub v: u32,
    pub entries: Vec<UndoEntry>,
}

impl UndoLog {
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(UndoLog {
                v: 1,
                entries: Vec::new(),
            })
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        fs::rename(&tmp, path)
    }
}

/// 执行改名，返回 (成功数, 失败列表, 需要回滚的记录)。
pub fn execute(
    plan: &RenamePlan,
    undo_path: &Path,
    dry_run: bool,
) -> Result<(u64, Errors, UndoLog)> {
    let mut undo = UndoLog::load(undo_path);
    let mut ok = 0u64;
    let mut errors = Vec::new();

    for item in &plan.items {
        if !item.selected || !item.changed {
            continue;
        }
        if dry_run {
            ok += 1;
            continue;
        }
        let from = Path::new(&item.from);
        let to = Path::new(&item.to);

        // 重试 3 次：云盘上偶发占用。
        let mut done = false;
        for attempt in 0..3 {
            match rename_no_replace(from, to) {
                Ok(()) => {
                    done = true;
                    break;
                }
                Err(e) => {
                    // 目标可能是仅存副本，重试只会用「已存在」掩盖含真实路径的错误。
                    if attempt == 2 || e.kind() == std::io::ErrorKind::InvalidData {
                        errors.push((item.from.clone(), e.to_string()));
                        break;
                    } else {
                        std::thread::sleep(std::time::Duration::from_millis(
                            100 * (attempt + 1) as u64,
                        ));
                    }
                }
            }
        }

        if done {
            ok += 1;
            undo.entries.push(UndoEntry {
                from: item.from.clone(),
                to: item.to.clone(),
                at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            });
            let _ = undo.save(undo_path);
        }
    }

    undo.v = 1;
    Ok((ok, errors, undo))
}

/// 撤销最近 `count` 条记录。返回 (成功数, 失败列表)。
pub fn undo_last(
    undo_path: &Path,
    count: usize,
    dry_run: bool,
) -> Result<(u64, Vec<(String, String)>)> {
    let mut log = UndoLog::load(undo_path);
    if log.entries.is_empty() {
        return Ok((0, Vec::new()));
    }

    let take = count.min(log.entries.len());
    if dry_run {
        return Ok((take as u64, Vec::new()));
    }

    let mut ok = 0u64;
    let mut errors = Vec::new();
    let mut remaining = log.entries.split_off(log.entries.len() - take);
    let mut failed = Vec::new();

    // 从最近一条往回撤；失败项留在日志里，修复占用后还能再次撤销。
    while let Some(e) = remaining.pop() {
        let from = Path::new(&e.to);
        let to = Path::new(&e.from);
        if !from.exists() {
            errors.push((e.to.clone(), "文件已不存在".to_string()));
            failed.push(e);
            continue;
        }
        if to.exists() {
            errors.push((e.to.clone(), "原文件名已被占用，未覆盖现有文件".to_string()));
            failed.push(e);
            continue;
        }
        if let Some(parent) = to.parent() {
            if let Err(err) = fs::create_dir_all(parent) {
                errors.push((e.to.clone(), err.to_string()));
                failed.push(e);
                continue;
            }
        }
        match rename_no_replace(from, to) {
            Ok(()) => ok += 1,
            Err(err) => {
                errors.push((e.to.clone(), err.to_string()));
                failed.push(e);
            }
        }
    }

    failed.reverse();
    log.entries.extend(failed);
    log.save(undo_path)?;

    Ok((ok, errors))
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
    fn strip_variants() {
        assert_eq!(strip_suffix("IMG_1 (1)").as_deref(), Some("IMG_1"));
        assert_eq!(strip_suffix("IMG_1_2").as_deref(), Some("IMG_1"));
        assert_eq!(strip_suffix("IMG_1-2").as_deref(), Some("IMG_1"));
        assert_eq!(strip_suffix("IMG_1 2").as_deref(), Some("IMG_1"));
        assert_eq!(strip_suffix("IMG_1234"), None);
        assert_eq!(strip_suffix("(1)"), None);
    }

    #[test]
    fn plan_strips_copy_suffix() {
        let d = tmp();
        let p = d.path().join("IMG_1 (1).jpg");
        write(&p, b"x");
        let pl = plan(std::slice::from_ref(&p), &RenameOptions::default());
        assert_eq!(pl.items.len(), 1);
        assert_eq!(
            pl.items[0].to,
            d.path().join("IMG_1.jpg").display().to_string()
        );
        assert!(pl.items[0].changed);
        assert!(pl.items[0].reason.contains("strip_copy_suffix"));
    }

    #[test]
    fn plan_skips_unchanged() {
        let d = tmp();
        let p = d.path().join("IMG_1234.jpg");
        write(&p, b"x");
        let pl = plan(&[p], &RenameOptions::default());
        assert!(!pl.items[0].changed);
        assert_eq!(pl.items[0].reason, "unchanged");
    }

    #[test]
    fn plan_avoids_collision_with_existing() {
        let d = tmp();
        let a = d.path().join("IMG_1 (1).jpg");
        let b = d.path().join("IMG_1.jpg"); // 已占用
        write(&a, b"x");
        write(&b, b"y");
        let pl = plan(&[a], &RenameOptions::default());
        assert!(pl.items[0].to.ends_with("IMG_1 (1).jpg") || pl.items[0].to.contains("IMG_1 ("));
        // 目标不能是已存在的 IMG_1.jpg
        assert_ne!(pl.items[0].to, b.display().to_string());
    }

    #[test]
    fn replacements_applied() {
        let d = tmp();
        let p = d.path().join("DSC_0001.JPG");
        write(&p, b"x");
        let pl = plan(
            &[p],
            &RenameOptions {
                strip_copy_suffix: false,
                replacements: vec![("DSC_".into(), "photo_".into())],
                ..Default::default()
            },
        );
        assert!(pl.items[0].to.ends_with("photo_0001.JPG"));
    }

    #[test]
    fn execute_renames_and_logs_undo() {
        let d = tmp();
        let p = d.path().join("IMG_1 (1).jpg");
        write(&p, b"x");
        let pl = plan(std::slice::from_ref(&p), &RenameOptions::default());
        let undo = d.path().join("undo.json");

        let (ok, errs, _) = execute(&pl, &undo, false).unwrap();
        assert_eq!(ok, 1);
        assert!(errs.is_empty());

        let new = d.path().join("IMG_1.jpg");
        assert!(new.exists());
        assert!(!p.exists());

        let log = UndoLog::load(&undo);
        assert_eq!(log.entries.len(), 1);
    }

    #[test]
    fn undo_restores_name() {
        let d = tmp();
        let p = d.path().join("IMG_1 (1).jpg");
        write(&p, b"x");
        let pl = plan(std::slice::from_ref(&p), &RenameOptions::default());
        let undo = d.path().join("undo.json");
        execute(&pl, &undo, false).unwrap();

        let (ok, errs) = undo_last(&undo, 1, false).unwrap();
        assert_eq!(ok, 1);
        assert!(errs.is_empty());
        assert!(p.exists(), "撤销后应回到原名");
        assert!(!d.path().join("IMG_1.jpg").exists());
    }

    #[test]
    fn undo_on_empty_log_is_noop() {
        let d = tmp();
        let undo = d.path().join("undo.json");
        let (ok, errs) = undo_last(&undo, 5, false).unwrap();
        assert_eq!(ok, 0);
        assert!(errs.is_empty());
    }

    #[test]
    fn dry_run_does_not_rename() {
        let d = tmp();
        let p = d.path().join("IMG_1 (1).jpg");
        write(&p, b"x");
        let pl = plan(std::slice::from_ref(&p), &RenameOptions::default());
        let undo = d.path().join("undo.json");
        let (ok, _, _) = execute(&pl, &undo, true).unwrap();
        assert_eq!(ok, 1);
        assert!(p.exists(), "干跑不应改盘");
    }

    #[test]
    fn by_time_template_uses_filename_date() {
        let d = tmp();
        let p = d.path().join("IMG_20251224_150311_junk.jpg");
        write(&p, b"x");
        let pl = plan(
            &[p],
            &RenameOptions {
                by_time_template: Some("{yyyyMMdd}_{HHmmss}.jpg".into()),
                strip_copy_suffix: false,
                ..Default::default()
            },
        );
        assert!(
            pl.items[0].to.ends_with("20251224_150311.jpg"),
            "实际: {}",
            pl.items[0].to
        );
    }

    #[test]
    fn execute_does_not_overwrite_target_created_after_planning() {
        let d = tmp();
        let p = d.path().join("IMG_1 (1).jpg");
        write(&p, b"old");
        let pl = plan(std::slice::from_ref(&p), &RenameOptions::default());
        let target = PathBuf::from(&pl.items[0].to);
        write(&target, b"newer");
        let undo = d.path().join("undo.json");

        let (ok, errors, _) = execute(&pl, &undo, false).unwrap();
        assert_eq!(ok, 0);
        assert_eq!(errors.len(), 1);
        assert_eq!(fs::read(&target).unwrap(), b"newer");
        assert_eq!(fs::read(&p).unwrap(), b"old");
    }

    #[test]
    fn undo_occupied_original_preserves_new_file_and_retry_record() {
        let d = tmp();
        let p = d.path().join("IMG_1 (1).jpg");
        write(&p, b"old");
        let pl = plan(std::slice::from_ref(&p), &RenameOptions::default());
        let undo = d.path().join("undo.json");
        execute(&pl, &undo, false).unwrap();
        let renamed = d.path().join("IMG_1.jpg");
        write(&p, b"newer");

        let (ok, errors) = undo_last(&undo, 1, false).unwrap();
        assert_eq!(ok, 0);
        assert_eq!(errors.len(), 1);
        assert_eq!(fs::read(&p).unwrap(), b"newer");
        assert_eq!(fs::read(&renamed).unwrap(), b"old");
        assert_eq!(UndoLog::load(&undo).entries.len(), 1);

        fs::remove_file(&p).unwrap();
        let (ok, errors) = undo_last(&undo, 1, false).unwrap();
        assert_eq!(ok, 1);
        assert!(errors.is_empty());
        assert_eq!(fs::read(&p).unwrap(), b"old");
        assert!(UndoLog::load(&undo).entries.is_empty());
    }

    #[test]
    fn undo_dry_run_does_not_consume_log() {
        let d = tmp();
        let p = d.path().join("IMG_1 (1).jpg");
        write(&p, b"old");
        let pl = plan(std::slice::from_ref(&p), &RenameOptions::default());
        let undo = d.path().join("undo.json");
        execute(&pl, &undo, false).unwrap();

        let (ok, errors) = undo_last(&undo, 1, true).unwrap();
        assert_eq!(ok, 1);
        assert!(errors.is_empty());
        assert_eq!(UndoLog::load(&undo).entries.len(), 1);
        assert!(d.path().join("IMG_1.jpg").exists());
        assert!(!p.exists());
    }
}
