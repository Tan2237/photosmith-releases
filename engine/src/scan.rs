//! 扫描与计划生成。
//!
//! 两阶段：先并行枚举得到 `(path, size, mtime)`，再并行读 EXIF 并渲染目标路径。
//! 云盘上第二阶段的并发度是关键（docs/05：串行 0.9 文件/秒，16 并发 8.7 文件/秒）。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, TimeZone, Utc};
use rayon::prelude::*;
use serde::Serialize;

use crate::config::{Config, ConfigError, Mode, NoExifTime, SameName};
use crate::device::{DeviceClassifier, DeviceDecision};
use crate::error::{env_err, Result};
use crate::index::{CachedFile, Index};
use crate::layout::{self, Ctx, Place};
use crate::meta::{self, GeoPoint, PhotoMeta};
use crate::place::Resolver;

/// 扫描阶段发现的原始条目。
#[derive(Debug, Clone)]
pub struct RawEntry {
    pub path: PathBuf,
    pub size: u64,
    pub mtime: i64,
    pub created: Option<i64>,
}

/// 扫描过程中的进度快照。
///
/// 枚举阶段只知道已经扫过多少目录、找到多少文件，`dirs_total` 无从得知，
/// 所以它是 `Option`。之前协议里定义了 `scan.progress` 却从不发射，
/// 调用方在云盘上扫几千个文件时全程没有反馈。
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct ScanProgress {
    pub dirs_done: u64,
    pub dirs_total: Option<u64>,
    pub files_found: u64,
    pub bytes_found: u64,
    pub files_per_sec: f64,
    pub eta_sec: Option<u64>,
}

/// 枚举阶段的回调。默认实现是空操作，CLI 淡出时用它。
pub trait ScanObserver: Send + Sync {
    fn progress(&self, p: ScanProgress);
}

impl ScanObserver for () {
    fn progress(&self, _: ScanProgress) {}
}

#[derive(Debug, Default, Serialize)]
pub struct ScanStats {
    pub dirs: u64,
    pub files: u64,
    pub bytes: u64,
    pub skipped_filtered: u64,
    pub skipped_size: u64,
    pub skipped_keyword: u64,
    pub from_cache: u64,
    pub exif_reads: u64,
    pub exif_failures: u64,
    pub duration_ms: u64,
}

/// 一个计划条目。
#[derive(Debug, Clone, Serialize)]
pub struct PlanItem {
    pub id: u64,
    pub source: String,
    pub target: String,
    pub bytes: u64,
    pub action: &'static str,
    /// 本项的同名策略；`None` 继承执行配置。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_same_name: Option<SameName>,
    pub reason: String,
    pub conflict: Option<String>,
    /// 用户取消的项。必须序列化：UI 与 `plan.json` 都靠它区分
    /// 「计划里有但不会执行」和普通条目，schema 里也是必带字段。
    pub skip: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gps: Option<GeoPoint>,
    /// 反查到的地名。`None` 表示没开地点命名、没有 GPS 或没查到。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceDecision>,
    #[serde(skip_serializing)]
    pub meta: PhotoMeta,
    pub mtime: i64,
    /// 布局预览必须复用扫描时的时间决策，不能从旧目标路径反猜。
    #[serde(skip_serializing)]
    pub when: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanConflict {
    pub path: String,
    pub kind: String,
    pub count: u64,
    pub resolution: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanWarning {
    pub code: String,
    pub count: u64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanSummary {
    pub items: u64,
    pub bytes: u64,
    pub conflicts: u64,
    pub warnings: u64,
    pub skipped: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub v: u32,
    pub created_at: String,
    pub config_digest: String,
    pub source_digest: String,
    pub summary: PlanSummary,
    pub items: Vec<PlanItem>,
    pub conflicts: Vec<PlanConflict>,
    pub warnings: Vec<PlanWarning>,
}

pub struct ScanOptions {
    /// 是否复用既有索引。
    pub use_index: bool,
    /// EXIF 读取并发度。0 表示自动。
    pub concurrency: usize,
    /// 是否真的读 EXIF（`--no-exif` 时跳过，仅按文件时间归档）。
    pub read_exif: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            use_index: true,
            concurrency: 0,
            read_exif: true,
        }
    }
}

/// 枚举文件。这一步不做任何 EXIF 读取。
pub fn enumerate(cfg: &Config) -> Result<(Vec<RawEntry>, ScanStats)> {
    enumerate_with(cfg, &())
}

/// 带进度的枚举。云盘上扫几千个文件要几十秒，调用方需要知道「还在动」。
pub fn enumerate_with(
    cfg: &Config,
    observer: &dyn ScanObserver,
) -> Result<(Vec<RawEntry>, ScanStats)> {
    enumerate_sources(cfg, &cfg.source_keys(), observer)
}

fn enumerate_sources(
    cfg: &Config,
    sources: &[PathBuf],
    observer: &dyn ScanObserver,
) -> Result<(Vec<RawEntry>, ScanStats)> {
    let allowed: HashSet<String> = if cfg.filters.extensions.is_empty() {
        crate::meta::RAW_EXTS
            .iter()
            .chain(
                [
                    "jpg", "jpeg", "png", "heic", "heif", "webp", "tif", "tiff", "gif", "bmp",
                    "avif",
                ]
                .iter(),
            )
            .chain(crate::meta::VIDEO_EXTS.iter())
            .map(|s| s.to_string())
            .collect()
    } else {
        cfg.filters
            .extensions
            .iter()
            .map(|s| s.trim_start_matches('.').to_lowercase())
            .collect()
    };

    let keywords: Vec<String> = cfg
        .filters
        .exclude_keywords
        .iter()
        .map(|k| k.to_lowercase())
        .filter(|k| !k.is_empty())
        .collect();

    let mut stats = ScanStats::default();
    let mut entries = Vec::new();
    let started = std::time::Instant::now();
    // 每 250 ms 最多发一帧：目录遍历本身很快，发得太密只是刷屏。
    let mut last_emit = started;

    // 自身产物目录必须跳过，否则「目标在源内」的旧配置会把 .photosmith
    // 里的索引/隔离区当成照片再整理一遍。目标已在源外时这只是保险。
    let meta_dir = Path::new(&cfg.destination).join(".photosmith");

    let mut visited = HashSet::new();
    for (src, key) in cfg.source.iter().zip(sources) {
        let root = Path::new(src);
        if !root.exists() {
            return Err(env_err(format!("源目录不存在: {src}")));
        }
        walk(
            root,
            key,
            &mut visited,
            cfg.recursive,
            &allowed,
            cfg.pair_raw_jpeg,
            &keywords,
            cfg.filters.min_bytes,
            &meta_dir,
            &mut entries,
            &mut stats,
            observer,
            started,
            &mut last_emit,
        )?;
    }

    if cfg.pair_raw_jpeg && !cfg.filters.extensions.is_empty() {
        let removed = retain_raw_jpeg_pairs(&mut entries, &allowed);
        stats.skipped_filtered += removed as u64;
        stats.files = entries.len() as u64;
        stats.bytes = entries.iter().map(|entry| entry.size).sum();
    }

    Ok((entries, stats))
}

#[allow(clippy::too_many_arguments)]
fn walk(
    dir: &Path,
    key: &Path,
    visited: &mut HashSet<PathBuf>,
    recursive: bool,
    allowed: &HashSet<String>,
    pair_candidates: bool,
    keywords: &[String],
    min_bytes: u64,
    skip_dir: &Path,
    out: &mut Vec<RawEntry>,
    stats: &mut ScanStats,
    observer: &dyn ScanObserver,
    started: std::time::Instant,
    last_emit: &mut std::time::Instant,
) -> Result<()> {
    // 父子目录可能按任意顺序被选中，不能把一张照片变成两项计划或两个去重候选。
    if !visited.insert(key.to_owned()) {
        return Ok(());
    }
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        // 权限不足、挂载点抖动：跳过该目录，不中断整体扫描。
        Err(_) => return Ok(()),
    };
    stats.dirs += 1;

    if last_emit.elapsed() >= std::time::Duration::from_millis(250) {
        let secs = started.elapsed().as_secs_f64().max(1e-6);
        observer.progress(ScanProgress {
            dirs_done: stats.dirs,
            dirs_total: None,
            files_found: stats.files,
            bytes_found: stats.bytes,
            files_per_sec: stats.files as f64 / secs,
            eta_sec: None,
        });
        *last_emit = std::time::Instant::now();
    }

    for entry in rd.flatten() {
        let path = entry.path();
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };

        if meta.is_dir() {
            // 跳过自身产物目录与常见系统目录：它们不是用户的照片。
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if path == skip_dir
                || name == ".photosmith"
                || name == "$RECYCLE.BIN"
                || name == "System Volume Information"
            {
                continue;
            }
            if recursive {
                // 普通子目录继承已解析过的父目录，只在遇到 Windows 联接点时重查挂载盘。
                #[cfg(windows)]
                let child_key = {
                    use std::os::windows::fs::MetadataExt;
                    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
                    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                        crate::config::path_key(&path)
                    } else {
                        key.join(name.to_lowercase())
                    }
                };
                #[cfg(not(windows))]
                let child_key = key.join(entry.file_name());
                walk(
                    &path,
                    &child_key,
                    visited,
                    recursive,
                    allowed,
                    pair_candidates,
                    keywords,
                    min_bytes,
                    skip_dir,
                    out,
                    stats,
                    observer,
                    started,
                    last_emit,
                )?;
            }
            continue;
        }

        let ext = match path.extension().and_then(|e| e.to_str()) {
            Some(e) => e.to_lowercase(),
            None => {
                stats.skipped_filtered += 1;
                continue;
            }
        };
        let pair_candidate = pair_candidates
            && (matches!(ext.as_str(), "jpg" | "jpeg")
                || crate::meta::RAW_EXTS.iter().any(|raw| *raw == ext));
        if !allowed.contains(&ext) && !pair_candidate {
            stats.skipped_filtered += 1;
            continue;
        }

        let size = meta.len();
        if size < min_bytes {
            stats.skipped_size += 1;
            continue;
        }

        let lower = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_lowercase();
        if keywords.iter().any(|k| lower.contains(k)) {
            stats.skipped_keyword += 1;
            continue;
        }

        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let created = meta
            .created()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);

        out.push(RawEntry {
            path,
            size,
            mtime,
            created,
        });
        stats.files += 1;
        stats.bytes += size;
    }

    Ok(())
}

/// 扩展名过滤不能拆散同目录、同主文件名的 RAW+JPEG；大小与关键词过滤仍先执行。
fn retain_raw_jpeg_pairs(entries: &mut Vec<RawEntry>, allowed: &HashSet<String>) -> usize {
    let mut pairs: HashMap<(PathBuf, String), (bool, bool)> = HashMap::new();
    for entry in entries.iter() {
        let ext = entry
            .path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_lowercase();
        let is_jpeg = matches!(ext.as_str(), "jpg" | "jpeg");
        let is_raw = crate::meta::RAW_EXTS.iter().any(|raw| *raw == ext);
        if !is_jpeg && !is_raw {
            continue;
        }
        let key = (
            entry.path.parent().unwrap_or(Path::new("")).to_path_buf(),
            entry
                .path
                .file_stem()
                .and_then(|value| value.to_str())
                .unwrap_or_default()
                .to_lowercase(),
        );
        let seen = pairs.entry(key).or_default();
        if is_raw {
            seen.0 = true;
        } else {
            seen.1 = true;
        }
    }

    let before = entries.len();
    entries.retain(|entry| {
        let ext = entry
            .path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_lowercase();
        if allowed.contains(&ext) {
            return true;
        }
        let key = (
            entry.path.parent().unwrap_or(Path::new("")).to_path_buf(),
            entry
                .path
                .file_stem()
                .and_then(|value| value.to_str())
                .unwrap_or_default()
                .to_lowercase(),
        );
        pairs.get(&key).is_some_and(|seen| seen.0 && seen.1)
    });
    before - entries.len()
}

/// 解析拍摄时间。顺序：EXIF → 文件名 → 创建时间 → 修改时间 → 跳过。
fn resolve_time(e: &RawEntry, m: &PhotoMeta, cfg: &Config) -> Option<(DateTime<Utc>, String)> {
    if let Some(dt) = m.captured {
        return Some((
            dt,
            format!("exif:DateTimeOriginal={}", dt.format("%Y-%m-%dT%H:%M:%SZ")),
        ));
    }

    if cfg.try_parse_date_from_filename {
        let name = e.path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if let Some(dt) = meta::parse_date_from_filename(name) {
            return Some((dt, format!("filename:date={}", dt.format("%Y-%m-%d"))));
        }
    }

    match cfg.on_no_exif_time {
        NoExifTime::UseCreated => e
            .created
            .and_then(|t| Utc.timestamp_opt(t, 0).single())
            .map(|d| (d, "created_time".to_string())),
        NoExifTime::UseModified => Utc
            .timestamp_opt(e.mtime, 0)
            .single()
            .map(|d| (d, "mtime".to_string())),
        NoExifTime::Skip => None,
    }
}

pub struct ScanOutcome {
    pub plan: Plan,
    pub stats: ScanStats,
}

/// 执行完整扫描并生成计划。
pub fn scan(cfg: &Config, index: Option<&Index>, opts: &ScanOptions) -> Result<ScanOutcome> {
    scan_with(cfg, index, opts, &())
}

/// 带进度的完整扫描。事件在枚举阶段实时发，EXIF 阶段结束才发完成帧。
pub fn scan_with(
    cfg: &Config,
    index: Option<&Index>,
    opts: &ScanOptions,
    observer: &dyn ScanObserver,
) -> Result<ScanOutcome> {
    let sources = cfg.validated_sources()?;

    let started = std::time::Instant::now();
    let (entries, mut stats) = enumerate_sources(cfg, &sources.resolved, observer)?;

    let threads = if opts.concurrency > 0 {
        opts.concurrency
    } else {
        num_cpus::get().max(4)
    };
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .map_err(|e| env_err(format!("线程池创建失败: {e}")))?;

    let exif_reads = AtomicU64::new(0);
    let cache_hits = AtomicU64::new(0);

    // SQLite 的 Connection 不是 Sync，所以拆成两段：
    // 1) 并行段只做纯文件 IO（EXIF 读取），不碰索引；
    // 2) 串行段把结果写回索引 —— 索引写入本身极快，不是瓶颈。
    let read_exif = opts.read_exif;

    // 三阶段：先查缓存（串行、极快），再只为未命中的文件并行读 EXIF，最后回写索引。
    //
    // 顺序很关键。早期实现是先并行读完所有 EXIF 再查缓存，导致缓存命中也要先
    // 付一次云端往返 —— 云盘上 407 个文件的目录因此稳定在 36 秒，缓存等于没用。
    let mut cached: Vec<Option<PhotoMeta>> = vec![None; entries.len()];
    let mut pending: Vec<usize> = Vec::new();

    if opts.use_index {
        if let Some(idx) = index {
            for (i, e) in entries.iter().enumerate() {
                let key = e.path.display().to_string();
                match idx.get(&key, e.size, e.mtime) {
                    Ok(Some(hit)) if hit.exif_checked => {
                        cached[i] = Some(hit.meta);
                        cache_hits.fetch_add(1, Ordering::Relaxed);
                    }
                    // 未命中、或旧记录没标过 exif_checked：需要重读。
                    _ => pending.push(i),
                }
            }
        } else {
            pending.extend(0..entries.len());
        }
    } else {
        pending.extend(0..entries.len());
    }

    if read_exif {
        exif_reads.fetch_add(pending.len() as u64, Ordering::Relaxed);
        let fresh: Vec<(usize, PhotoMeta)> = pool.install(|| {
            pending
                .par_iter()
                .map(|&i| (i, meta::read(&entries[i].path)))
                .collect()
        });

        // 回写索引（串行，SQLite 不能跨线程共享）。
        for (i, m) in fresh {
            if let Some(idx) = index {
                let e = &entries[i];
                let _ = idx.put(&CachedFile {
                    path: e.path.display().to_string(),
                    size: e.size,
                    mtime: e.mtime,
                    meta: m.clone(),
                    content_hash: None,
                    exif_checked: true,
                });
            }
            cached[i] = Some(m);
        }
    }

    let metas: Vec<(PhotoMeta, bool)> = cached
        .into_iter()
        .enumerate()
        .map(|(i, c)| match c {
            Some(m) => (m, true),
            None => {
                // 未读 EXIF（--no-exif 或读失败）：用空元数据，后续按文件时间归档。
                let _ = i;
                (PhotoMeta::default(), false)
            }
        })
        .collect();

    stats.from_cache = cache_hits.load(Ordering::Relaxed);
    stats.exif_reads = exif_reads.load(Ordering::Relaxed);

    let mut items: Vec<PlanItem> = Vec::with_capacity(entries.len());
    let mut skip_no_time = 0u64;
    let mut next_id = 1u64;
    let mut no_gps = 0u64;

    // 地名反查放在串行段：SQLite 连接不是 Sync，在线请求本来也要排队。
    let mut resolver = Resolver::new(cfg);
    let classifier = DeviceClassifier::new(&cfg.device_rules)
        .map_err(|e| env_err(format!("设备规则编译失败: {e}")))?;
    let volumes: Vec<(PathBuf, String)> = cfg
        .source
        .iter()
        .map(|s| {
            (
                PathBuf::from(s),
                crate::driver::probe(s).volume_label.unwrap_or_default(),
            )
        })
        .collect();

    for (e, (m, _)) in entries.iter().zip(metas.iter()) {
        let Some((when, reason)) = resolve_time(e, m, cfg) else {
            skip_no_time += 1;
            continue;
        };

        let ext = e
            .path
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("")
            .to_lowercase();
        let original = e.path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let volume = volumes
            .iter()
            .find(|(root, _)| e.path.starts_with(root))
            .map(|(_, label)| label.as_str())
            .unwrap_or("");
        let device = classifier.classify(m, &ext, &e.path, volume);

        let place = if cfg.location_naming.enabled {
            match m.gps {
                Some(gps) => resolver.resolve(gps, index),
                None => {
                    no_gps += 1;
                    None
                }
            }
        } else {
            None
        };

        let ctx = Ctx {
            meta: m,
            when,
            ext: &ext,
            place: place.as_ref(),
            fallback: cfg.layout.fallback.viz,
        };
        let rel = layout::render_path_with_class(
            &cfg.layout.directories,
            &cfg.layout.filename,
            original,
            &ctx,
            device.class,
        );
        // 路由只改目标根，布局相对路径与主目标完全一致；未命中时用 destination。
        let (root, routed) = cfg.route_for_ext(&ext);
        let target = Path::new(root).join(rel);

        // 地名也要写进 reason：用户看计划时才知道这个目录是按哪个地名分的。
        // 分流命中同样标出文件类型，避免看到不同目标根却不知道依据。
        let reason = match place.as_ref().and_then(Place::finest) {
            Some(name) => format!("{reason}; place:{name}"),
            None => reason,
        };
        let reason = match routed {
            Some(file_type) => format!("{reason}; route:{}", file_type.as_str()),
            None => reason,
        };

        items.push(PlanItem {
            id: next_id,
            source: e.path.display().to_string(),
            target: target.display().to_string(),
            bytes: e.size,
            action: match cfg.mode {
                Mode::Move => "move",
                Mode::Copy => "copy",
            },
            on_same_name: None,
            reason,
            conflict: None,
            skip: false,
            gps: m.gps,
            place: place.clone(),
            device: Some(device),
            meta: m.clone(),
            mtime: e.mtime,
            when,
        });
        next_id += 1;
    }

    // 冲突检测：计划内重名 + 目标已存在。
    let mut conflicts = Vec::new();
    let mut seen_targets = HashSet::new();
    let mut checked_dirs = HashMap::new();
    let mut in_plan_dup = 0u64;
    let mut exists_dup = 0u64;

    for item in items.iter_mut() {
        // 目标根可以是源的父目录，但模板可能把文件重新放回源目录，甚至覆盖它自己。
        // 对每个目标目录只解析一次，避免同一相册逐文件探测云盘上级目录。
        let target = Path::new(&item.target);
        let parent = target.parent().unwrap_or_else(|| Path::new("."));
        let dir = checked_dirs
            .entry(parent)
            .or_insert_with(|| sources.target_key(parent))
            .as_ref()
            .ok_or_else(|| ConfigError::TargetInsideSource(item.target.clone()))?;
        let key = dir.join(
            target
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase(),
        );
        if !seen_targets.insert(key) {
            item.conflict = Some("duplicate_name_in_plan".into());
            item.on_same_name = Some(cfg.on_same_name);
            in_plan_dup += 1;
            continue;
        }
        if let Ok(meta) = target.symlink_metadata() {
            if (meta.is_dir() || meta.is_symlink()) && sources.target_key(target).is_none() {
                return Err(ConfigError::TargetInsideSource(item.target.clone()).into());
            }
            item.conflict = Some("target_exists".into());
            item.on_same_name = Some(cfg.on_same_name);
            exists_dup += 1;
        }
    }

    if in_plan_dup > 0 {
        conflicts.push(PlanConflict {
            path: "(计划内重名)".into(),
            kind: "duplicate_name_in_plan".into(),
            count: in_plan_dup,
            resolution: resolution_name(cfg.on_same_name).into(),
        });
    }
    if exists_dup > 0 {
        conflicts.push(PlanConflict {
            path: "(目标已存在)".into(),
            kind: "target_exists".into(),
            count: exists_dup,
            resolution: resolution_name(cfg.on_same_name).into(),
        });
    }

    // 冲突项按策略决定是否跳过。
    if cfg.on_same_name == SameName::Skip {
        for item in items.iter_mut() {
            if item.conflict.is_some() {
                item.skip = true;
            }
        }
    }
    // auto_rename 只决定落盘时如何处理，不能把冲突从计划和 UI 中隐藏。

    let mut warnings = Vec::new();
    let exif_missing = items
        .iter()
        .filter(|i| !i.reason.starts_with("exif:"))
        .count() as u64;
    if exif_missing > 0 {
        warnings.push(PlanWarning {
            code: "no_exif".into(),
            count: exif_missing,
            message: format!("{exif_missing} 个文件无 EXIF 拍摄时间，已回退到其他时间来源"),
        });
    }
    if no_gps > 0 && cfg.location_naming.enabled {
        warnings.push(PlanWarning {
            code: "no_gps".into(),
            count: no_gps,
            message: format!("{no_gps} 个文件没有 GPS 坐标，地点层已省略"),
        });
    }
    if resolver.budget_exhausted() {
        warnings.push(PlanWarning {
            code: "geocode_budget".into(),
            count: cfg.location_naming.online.max_requests as u64,
            message: format!(
                "在线反查已达本次上限 {} 次，其余照片未查地名",
                cfg.location_naming.online.max_requests
            ),
        });
    }
    if skip_no_time > 0 {
        warnings.push(PlanWarning {
            code: "date_unparsed".into(),
            count: skip_no_time,
            message: format!("{skip_no_time} 个文件无法确定时间，已跳过"),
        });
    }

    stats.duration_ms = started.elapsed().as_millis() as u64;

    let summary = PlanSummary {
        items: items.len() as u64,
        bytes: items.iter().map(|i| i.bytes).sum(),
        conflicts: conflicts.iter().map(|c| c.count).sum(),
        warnings: warnings.len() as u64,
        skipped: items.iter().filter(|i| i.skip).count() as u64,
    };

    let plan = Plan {
        v: 1,
        created_at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        config_digest: cfg.digest(),
        source_digest: source_digest(&items),
        summary,
        items,
        conflicts,
        warnings,
    };

    Ok(ScanOutcome { plan, stats })
}

fn resolution_name(m: SameName) -> &'static str {
    match m {
        SameName::Skip => "skip",
        SameName::AutoRename => "auto_rename",
        SameName::Overwrite => "overwrite",
    }
}

fn update_source_digest(h: &mut blake3::Hasher, source: &str, bytes: u64, mtime: i64) {
    h.update(source.as_bytes());
    h.update(&bytes.to_le_bytes());
    h.update(&mtime.to_le_bytes());
}

/// 源侧内容的聚合哈希，用于检测扫描后源文件是否被改动。
pub fn source_digest(items: &[PlanItem]) -> String {
    let mut h = blake3::Hasher::new();
    for i in items {
        update_source_digest(&mut h, &i.source, i.bytes, i.mtime);
    }
    format!("blake3:{}", h.finalize().to_hex())
}

/// 只读取计划项的文件元数据，不重新枚举源目录或读取 EXIF。
/// 旧计划没有 mtime 时无法重算，返回 `None` 保持兼容。
pub fn current_source_digest(items: &[PlanFileItem], completed: &HashSet<u64>) -> Option<String> {
    if items.iter().any(|i| i.mtime.is_none()) {
        return None;
    }
    let mut h = blake3::Hasher::new();
    for i in items {
        let (bytes, mtime) = if completed.contains(&i.id) {
            // 续跑时已完成项的源可能已按 move 移走，使用扫描期记录重建原摘要。
            (i.bytes, i.mtime.unwrap_or(0))
        } else {
            std::fs::metadata(&i.source)
                .ok()
                .filter(|m| m.is_file())
                .map(|m| {
                    let mtime = m
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0);
                    (m.len(), mtime)
                })
                .unwrap_or((u64::MAX, i64::MIN))
        };
        update_source_digest(&mut h, &i.source, bytes, mtime);
    }
    Some(format!("blake3:{}", h.finalize().to_hex()))
}

/// 计划的可编辑形式：用于 `apply` 反序列化。
#[derive(Debug, Clone, serde::Deserialize)]
pub struct PlanFile {
    pub v: u32,
    #[serde(default)]
    pub config_digest: String,
    #[serde(default)]
    pub source_digest: String,
    pub items: Vec<PlanFileItem>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct PlanFileItem {
    pub id: u64,
    pub source: String,
    pub target: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub mtime: Option<i64>,
    #[serde(default = "default_action")]
    pub action: String,
    #[serde(default)]
    pub on_same_name: Option<SameName>,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub skip: bool,
    /// 手改计划时可以带上地名；`apply` 不重新扫描，所以必须从文件里读。
    #[serde(default)]
    pub place: Option<Place>,
}

fn default_action() -> String {
    "move".into()
}

/// 令牌列表 → 可读字符串，用于事件与日志。
pub fn tokens_repr<T: AsRef<str>>(tokens: &[T]) -> String {
    tokens
        .iter()
        .map(|t| t.as_ref())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::*;
    use crate::layout::Token;

    fn cfg_for(dir: &Path) -> Config {
        Config {
            v: 1,
            source: vec![dir.display().to_string()],
            destination: dir
                .parent()
                .unwrap_or(dir)
                .join("photosmith-out")
                .display()
                .to_string(),
            recursive: true,
            layout: LayoutCfg::default(),
            mode: Mode::Copy,
            on_same_name: SameName::AutoRename,
            on_no_exif_time: NoExifTime::UseModified,
            try_parse_date_from_filename: true,
            pair_raw_jpeg: true,
            routes: Vec::new(),
            filters: Filters::default(),
            device_rules: Vec::new(),
            concurrency: Concurrency::default(),
            retry: Retry::default(),
            verify: Verify::default(),
            trash: Trash::default(),
            location_naming: LocationNaming::default(),
        }
    }

    fn touch(p: &Path, bytes: usize) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, vec![0u8; bytes]).unwrap();
    }

    #[test]
    fn enumerates_only_allowed_exts() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("a.jpg"), 10);
        touch(&tmp.path().join("b.RW2"), 20);
        touch(&tmp.path().join("c.txt"), 30);
        touch(&tmp.path().join("sub").join("d.dng"), 40);

        let cfg = cfg_for(tmp.path());
        let (entries, stats) = enumerate(&cfg).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(stats.skipped_filtered, 1);
    }

    #[test]
    fn pairing_preserves_raw_and_jpeg_under_extension_filter() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("a.jpg"), 10);
        touch(&tmp.path().join("a.RW2"), 20);
        touch(&tmp.path().join("single.RW2"), 20);
        touch(&tmp.path().join("notes.txt"), 20);

        let mut cfg = cfg_for(tmp.path());
        cfg.filters.extensions = vec!["jpg".into()];
        let (entries, stats) = enumerate(&cfg).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().any(|entry| entry.path.ends_with("a.jpg")));
        assert!(entries.iter().any(|entry| entry.path.ends_with("a.RW2")));
        assert_eq!(stats.skipped_filtered, 2);
        assert_eq!(stats.files, 2);
    }

    #[test]
    fn pairing_can_be_disabled() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("a.jpg"), 10);
        touch(&tmp.path().join("a.RW2"), 20);

        let mut cfg = cfg_for(tmp.path());
        cfg.filters.extensions = vec!["jpg".into()];
        cfg.pair_raw_jpeg = false;
        let (entries, _) = enumerate(&cfg).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].path.ends_with("a.jpg"));
    }

    #[test]
    fn pairing_does_not_override_size_filter() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("a.jpg"), 20);
        touch(&tmp.path().join("a.RW2"), 10);

        let mut cfg = cfg_for(tmp.path());
        cfg.filters.extensions = vec!["jpg".into()];
        cfg.filters.min_bytes = 15;
        let (entries, stats) = enumerate(&cfg).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].path.ends_with("a.jpg"));
        assert_eq!(stats.skipped_size, 1);
    }

    #[test]
    fn recursive_false_skips_subdirs() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("a.jpg"), 10);
        touch(&tmp.path().join("sub").join("b.jpg"), 10);

        let mut cfg = cfg_for(tmp.path());
        cfg.recursive = false;
        let (entries, _) = enumerate(&cfg).unwrap();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn overlapping_sources_are_enumerated_once_in_either_order() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("in");
        let sub = root.join("SUB");
        touch(&root.join("a.jpg"), 10);
        touch(&sub.join("b.jpg"), 20);
        let mut cfg = cfg_for(&root);
        cfg.source.push(sub.display().to_string());
        cfg.source.push(sub.join("..").display().to_string());
        for recursive in [true, false] {
            cfg.recursive = recursive;
            for _ in 0..2 {
                let (entries, stats) = enumerate(&cfg).unwrap();
                assert_eq!(entries.len(), 2);
                assert_eq!((stats.files, stats.bytes, stats.dirs), (2, 30, 2));
                cfg.source.swap(0, 1);
            }
        }
    }

    #[test]
    fn parent_destination_checks_rendered_targets_before_overwrite() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("2024");
        let file = src.join("IMG_20240601_134123.jpg");
        touch(&file, 10);
        let mut cfg = cfg_for(&src);
        cfg.destination = tmp.path().display().to_string();
        cfg.layout.directories = vec!["{yyyy}".into()];
        cfg.on_same_name = SameName::Overwrite;
        let opts = ScanOptions {
            concurrency: 1,
            read_exif: false,
            ..ScanOptions::default()
        };
        assert!(matches!(
            scan(&cfg, None, &opts),
            Err(crate::error::Error::Config(ConfigError::TargetInsideSource(target)))
                if Path::new(&target) == file
        ));
        assert_eq!(std::fs::read(&file).unwrap(), vec![0; 10]);

        cfg.layout.directories = vec!["archive-{yyyy}".into()];
        let out = scan(&cfg, None, &opts).unwrap();
        let target = Path::new(&out.plan.items[0].target);
        assert!(target.starts_with(tmp.path().join("archive-2024")));
    }

    #[test]
    fn route_cannot_render_into_a_different_source() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("in");
        let other = tmp.path().join("2024");
        std::fs::create_dir(&other).unwrap();
        touch(&src.join("IMG_20240601_134123.dng"), 10);
        let mut cfg = cfg_for(&src);
        cfg.source.push(other.display().to_string());
        cfg.layout.directories = vec!["{yyyy}".into()];
        cfg.routes.push(Route {
            file_type: crate::layout::FileKind::Raw,
            destination: tmp.path().display().to_string(),
        });
        assert!(matches!(
            scan(&cfg, None, &ScanOptions::default()),
            Err(crate::error::Error::Config(ConfigError::TargetInsideSource(target)))
                if Path::new(&target).starts_with(other)
        ));
    }

    #[test]
    fn min_bytes_filters() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("small.jpg"), 10);
        touch(&tmp.path().join("big.jpg"), 1000);

        let mut cfg = cfg_for(tmp.path());
        cfg.filters.min_bytes = 500;
        let (entries, stats) = enumerate(&cfg).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(stats.skipped_size, 1);
    }

    #[test]
    fn skips_own_metadata_and_system_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("real.jpg"), 10);
        touch(&tmp.path().join(".photosmith/trash/leak.jpg"), 10);
        touch(&tmp.path().join("$RECYCLE.BIN/junk.jpg"), 10);
        touch(&tmp.path().join("System Volume Information/x.jpg"), 10);

        let mut cfg = cfg_for(tmp.path());
        cfg.destination = tmp.path().join("out").display().to_string();
        let (entries, _) = enumerate(&cfg).unwrap();
        assert_eq!(entries.len(), 1, "自身产物与系统目录不能进计划");
        assert!(entries[0].path.ends_with("real.jpg"));
    }

    #[test]
    fn exclude_keywords_filter() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("Screenshot_1.jpg"), 10);
        touch(&tmp.path().join("real.jpg"), 10);

        let mut cfg = cfg_for(tmp.path());
        cfg.filters.exclude_keywords = vec!["screenshot".into()];
        let (entries, stats) = enumerate(&cfg).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(stats.skipped_keyword, 1);
    }

    #[test]
    fn plan_marks_in_plan_duplicates() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("a.jpg"), 10);
        touch(&tmp.path().join("b.jpg"), 10);

        let mut cfg = cfg_for(tmp.path());
        // 固定文件名模板，制造重名
        cfg.layout.filename = "same_{yyyy}.jpg".into();
        cfg.on_same_name = SameName::Skip;

        let out = scan(
            &cfg,
            None,
            &ScanOptions {
                use_index: false,
                concurrency: 1,
                read_exif: false,
            },
        )
        .unwrap();
        assert_eq!(out.plan.items.len(), 2);
        let dup = out
            .plan
            .items
            .iter()
            .filter(|i| i.conflict.as_deref() == Some("duplicate_name_in_plan"))
            .count();
        assert_eq!(dup, 1);
        // Skip 策略下冲突项应被标记 skip
        assert!(out.plan.items.iter().any(|i| i.skip));
    }

    #[test]
    fn plan_skips_files_without_any_time_source() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("x.jpg"), 10);

        let mut cfg = cfg_for(tmp.path());
        cfg.on_no_exif_time = NoExifTime::Skip;
        cfg.try_parse_date_from_filename = false;

        let out = scan(
            &cfg,
            None,
            &ScanOptions {
                use_index: false,
                concurrency: 1,
                read_exif: false,
            },
        )
        .unwrap();
        assert_eq!(out.plan.items.len(), 0);
        assert!(out.plan.warnings.iter().any(|w| w.code == "date_unparsed"));
    }

    #[test]
    fn plan_serializes_skip_flag() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.jpg"), b"x").unwrap();

        let mut cfg = cfg_for(tmp.path());
        cfg.on_no_exif_time = NoExifTime::UseModified;
        let out = scan(
            &cfg,
            None,
            &ScanOptions {
                use_index: false,
                concurrency: 1,
                read_exif: false,
            },
        )
        .unwrap();

        let json = serde_json::to_value(&out.plan).unwrap();
        let item = &json["items"][0];
        assert_eq!(
            item["skip"],
            serde_json::json!(false),
            "skip 必须出现在计划里"
        );
    }

    #[test]
    fn tokens_repr_joins_with_slash() {
        let s = tokens_repr(&[Token::Device, Token::Year, Token::MonthDay]);
        assert_eq!(s, "{device}/{yyyy}/{MMdd}");
    }

    #[test]
    fn auto_rename_keeps_existing_target_conflict_and_item_policy() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("a.jpg"), 10);
        let cfg = cfg_for(tmp.path());
        let opts = ScanOptions {
            use_index: false,
            concurrency: 1,
            read_exif: false,
        };
        let first = scan(&cfg, None, &opts).unwrap();
        let target = PathBuf::from(&first.plan.items[0].target);
        touch(&target, 1);

        let out = scan(&cfg, None, &opts).unwrap();
        let item = &out.plan.items[0];
        assert_eq!(item.conflict.as_deref(), Some("target_exists"));
        assert_eq!(item.on_same_name, Some(SameName::AutoRename));
        assert!(!item.skip);
        let json = serde_json::to_value(&out.plan).unwrap();
        assert_eq!(json["items"][0]["on_same_name"], "auto_rename");
        assert!(json["items"][0]["mtime"].is_i64());
    }

    #[test]
    fn routes_split_paired_raw_and_jpeg_into_separate_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("in");
        touch(&src.join("a.jpg"), 10);
        touch(&src.join("a.RW2"), 20);
        touch(&src.join("video.mp4"), 30);

        let mut cfg = cfg_for(&src);
        cfg.filters.extensions = vec!["jpg".into()];
        cfg.routes = vec![crate::config::Route {
            file_type: crate::layout::FileKind::Raw,
            destination: tmp.path().join("raw-root").display().to_string(),
        }];

        let out = scan(
            &cfg,
            None,
            &ScanOptions {
                use_index: false,
                concurrency: 1,
                read_exif: false,
            },
        )
        .unwrap();
        // .jpg 被扩展名允许，.RW2 由配对保留，.mp4 既不在白名单也无 RAW+JPEG 配对。
        assert_eq!(out.plan.items.len(), 2);

        let raw_root = tmp.path().join("raw-root");
        let main_root = Path::new(&cfg.destination);
        let raw = out
            .plan
            .items
            .iter()
            .find(|item| item.source.ends_with(".RW2"))
            .unwrap();
        let jpeg = out
            .plan
            .items
            .iter()
            .find(|item| item.source.ends_with(".jpg"))
            .unwrap();
        assert!(Path::new(&raw.target).starts_with(&raw_root));
        assert!(Path::new(&jpeg.target).starts_with(main_root));
        assert_ne!(
            Path::new(&raw.target).parent(),
            Path::new(&jpeg.target).parent()
        );
        assert!(raw.reason.contains("route:raw"));
        assert!(!jpeg.reason.contains("route:"));
    }

    #[test]
    fn routes_can_send_video_and_image_while_other_falls_back() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("in");
        touch(&src.join("clip.mp4"), 10);
        touch(&src.join("still.jpg"), 20);

        let mut cfg = cfg_for(&src);
        let video_root = tmp.path().join("video-root").display().to_string();
        let image_root = tmp.path().join("image-root").display().to_string();
        cfg.routes = vec![
            crate::config::Route {
                file_type: crate::layout::FileKind::Video,
                destination: video_root.clone(),
            },
            crate::config::Route {
                file_type: crate::layout::FileKind::Image,
                destination: image_root.clone(),
            },
        ];

        let out = scan(
            &cfg,
            None,
            &ScanOptions {
                use_index: false,
                concurrency: 1,
                read_exif: false,
            },
        )
        .unwrap();
        let video = out
            .plan
            .items
            .iter()
            .find(|item| item.source.ends_with(".mp4"))
            .unwrap();
        let image = out
            .plan
            .items
            .iter()
            .find(|item| item.source.ends_with(".jpg"))
            .unwrap();
        assert!(Path::new(&video.target).starts_with(&video_root));
        assert!(Path::new(&image.target).starts_with(&image_root));
        assert!(video.reason.contains("route:video"));
        assert!(image.reason.contains("route:image"));
    }
}
