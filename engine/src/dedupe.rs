//! 三级去重。
//!
//! 云盘上算哈希等于重新下载（docs/03 §2），所以必须分级：
//! tier 1 只比大小（0 字节读取），tier 2 采样哈希，tier 3 全量哈希。

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rayon::prelude::*;
use serde::Serialize;

use crate::error::{env_err, Result};
use crate::meta;

type Entry = (PathBuf, Option<SystemTime>);

/// 组内一个候选：(路径, 修改时间, 哈希值)。
type Hashed = (PathBuf, Option<SystemTime>, String);
/// 同大小的一组：(大小, 成员)。
type SizeGroup = (u64, Vec<Entry>);
/// 采样后仍可能重复的一组：(大小, 采样哈希, 成员)。
type Tier2Group = (u64, String, Vec<Entry>);

/// 采样哈希每段的字节数。
pub const SAMPLE_BYTES: u64 = 64 * 1024;
pub const SAMPLE_SEGMENTS: u64 = 3;

#[derive(Debug, Clone, Serialize)]
pub struct DupFile {
    pub path: String,
    pub bytes: u64,
    pub w: Option<u32>,
    pub h: Option<u32>,
    pub created: Option<String>,
    pub mtime: i64,
    // 对外保持秒级时间戳，内部保留文件系统精度，避免同一秒内替换同等大小的照片漏检。
    #[serde(skip)]
    modified: Option<SystemTime>,
    /// 建议保留。
    pub keep: bool,
    /// 名字是否带 `(1)` / `_1` 这类复制后缀。
    pub has_copy_suffix: bool,
}

fn epoch_seconds(modified: Option<SystemTime>) -> i64 {
    modified
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

impl DupFile {
    pub(crate) fn check_unchanged(&self) -> Result<()> {
        let path = &self.path;
        let role = if self.keep { "保留项" } else { "候选项" };
        let metadata = std::fs::symlink_metadata(path)
            .map_err(|e| env_err(format!("{role}已不可读取，请重新扫描: {path}: {e}")))?;
        if !metadata.is_file()
            || metadata.len() != self.bytes
            || self.modified.is_none()
            || metadata.modified().ok() != self.modified
        {
            return Err(env_err(format!("{role}在去重后已变化，请重新扫描: {path}")));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DupGroup {
    pub group_id: u64,
    pub files: Vec<DupFile>,
    pub reclaimable: u64,
    /// 判定为重复的依据：`size` / `sample_hash` / `full_hash` / `dhash`。
    pub tier: u8,
    /// 相似组的最大汉明距离。`tier == 4` 时才有意义。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_distance: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DedupeStats {
    pub groups: u64,
    /// 哈希读取失败的文件数。它们不参与任何分组。
    pub read_failures: u64,
    pub files_scanned: u64,
    /// 当前阶段的重复候选数，相似文件由 similar_files 单列。
    pub duplicate_files: u64,
    /// 已确认（tier3 全量哈希）可回收的字节数。这是唯一可以直接依据的数字。
    pub reclaimable_bytes: u64,
    /// 当前阶段候选估算上限，排除相似图。tier1/2 未做完整内容校验。
    pub potential_bytes: u64,
    pub bytes_read: u64,
    /// 分级记录哈希读取量，EXIF 和可选 dHash 解码不计入。
    pub tier2_bytes_read: u64,
    pub tier3_bytes_read: u64,
    pub tier1_groups: u64,
    pub tier2_groups: u64,
    pub tier3_groups: u64,
    pub duration_ms: u64,
    /// 相似图检测（dHash）的统计。未开启时全为 0。
    pub similar_groups: u64,
    pub similar_files: u64,
    pub similar_reclaimable_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct DedupeReport {
    pub v: u32,
    pub stats: DedupeStats,
    pub groups: Vec<DupGroup>,
}

impl DedupeReport {
    /// 清理成功后从本次结果中移除已移动的文件，避免同一路径被重复提交。
    pub fn remove_paths(&mut self, paths: &std::collections::HashSet<String>) {
        for group in &mut self.groups {
            group
                .files
                .retain(|f| !paths.contains(&f.path.to_lowercase()));
            if !group.files.iter().any(|f| f.keep) {
                choose_keeper(&mut group.files);
            }
            group.reclaimable = group
                .files
                .iter()
                .filter(|f| !f.keep)
                .map(|f| f.bytes)
                .sum();
        }
        self.groups.retain(|g| g.files.len() > 1);
        refresh_stats(&mut self.stats, &self.groups);
    }
}

pub struct DedupeOptions {
    pub min_bytes: u64,
    /// 最高执行到哪一级：1=只比大小，2=+采样哈希，3=+全量哈希。
    pub max_tier: u8,
    /// 是否做相似图片检测（dHash）。
    pub similarity: bool,
    /// 相似度汉明距离阈值。
    pub similarity_threshold: u32,
    pub concurrency: usize,
}

impl Default for DedupeOptions {
    fn default() -> Self {
        Self {
            min_bytes: 1,
            max_tier: 3,
            similarity: false,
            similarity_threshold: 10,
            concurrency: 8,
        }
    }
}

/// 输入：已枚举的文件列表。
pub fn dedupe(files: &[PathBuf], opts: &DedupeOptions) -> Result<DedupeReport> {
    let started = std::time::Instant::now();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(opts.concurrency.max(1))
        .build()
        .map_err(|e| crate::error::env_err(format!("线程池创建失败: {e}")))?;

    // 收集 (path, size, mtime)，不读内容。
    // 同一路径可能被枚举两次（重叠的 source 目录、或源里同时给了父目录和子目录）。
    // 不去重会把同一份文件当成「两份重复」，用户按建议清理就删掉唯一副本。
    let mut seen_paths = HashSet::new();
    let entries: Vec<_> = files
        .iter()
        .filter_map(|p| {
            if !seen_paths.insert(crate::config::path_key(p)) {
                return None;
            }
            let m = std::fs::metadata(p).ok()?;
            if !m.is_file() || m.len() < opts.min_bytes {
                return None;
            }
            Some((p.clone(), m.len(), m.modified().ok()))
        })
        .collect();

    drop(seen_paths);

    let mut stats = DedupeStats {
        files_scanned: entries.len() as u64,
        ..Default::default()
    };

    // ---- tier 1: 按大小分组 ----
    let mut by_size: HashMap<u64, Vec<Entry>> = HashMap::new();
    let mut images = HashMap::new();
    for (p, size, modified) in entries {
        // dHash 必须复用同一份已去重、已过滤的输入和时间快照，不能从原列表中重新枚举。
        if opts.similarity && opts.max_tier >= 3 {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or_default();
            if matches!(
                ext.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "bmp" | "tif" | "tiff" | "webp"
            ) {
                images.insert(p.display().to_string(), (size, modified));
            }
        }
        by_size.entry(size).or_default().push((p, modified));
    }
    let size_groups: Vec<SizeGroup> = by_size.into_iter().filter(|(_, v)| v.len() > 1).collect();
    stats.tier1_groups = size_groups.len() as u64;

    if opts.max_tier == 1 {
        let mut groups = Vec::new();
        for (gid, (size, v)) in size_groups.into_iter().enumerate() {
            groups.push(build_group(gid as u64 + 1, size, v, 1));
        }
        finish(&mut stats, &groups, started);
        return Ok(DedupeReport {
            v: 1,
            stats,
            groups,
        });
    }

    // ---- tier 2: 采样哈希 ----
    let sampled: Vec<(u64, Vec<Hashed>)> = pool.install(|| {
        size_groups
            .par_iter()
            .map(|(size, v)| {
                let hashed: Vec<Hashed> = v
                    .par_iter()
                    // 读失败不能退化成空串：那会让所有读不出来的文件
                    // 神奇地「采样哈希相同」，进而被判成完全重复。
                    .filter_map(|(p, mtime)| {
                        let h = sample_hash(p, *size).ok()?;
                        Some((p.clone(), *mtime, h))
                    })
                    .collect();
                (*size, hashed)
            })
            .collect()
    });

    for ((size, original), (_, hashed)) in size_groups.iter().zip(&sampled) {
        stats.read_failures += (original.len() - hashed.len()) as u64;
        stats.tier2_bytes_read += sample_len(*size) * hashed.len() as u64;
    }
    stats.bytes_read = stats.tier2_bytes_read;
    drop(size_groups);

    // 按 (size, sample_hash) 再分一次组
    let mut tier2: HashMap<(u64, String), Vec<Entry>> = HashMap::new();
    for (size, v) in sampled {
        for (p, mtime, h) in v {
            tier2.entry((size, h)).or_default().push((p, mtime));
        }
    }
    let t2_groups: Vec<Tier2Group> = tier2
        .into_iter()
        .filter(|(_, v)| v.len() > 1)
        .map(|((s, h), v)| (s, h, v))
        .collect();
    stats.tier2_groups = t2_groups.len() as u64;

    // ---- tier 3: 全量哈希 ----
    let mut groups = Vec::new();
    let mut gid = 1u64;

    for (size, _sample, v) in t2_groups {
        if opts.max_tier >= 3 {
            let full: Vec<Hashed> = pool.install(|| {
                v.par_iter()
                    .filter_map(|(p, mtime)| {
                        let h = full_hash(p).ok()?;
                        Some((p.clone(), *mtime, h))
                    })
                    .collect()
            });
            let read_bytes = size * full.len() as u64;
            stats.bytes_read += read_bytes;
            stats.tier3_bytes_read += read_bytes;

            let full_ok = full.len() as u64;
            let mut by_hash: HashMap<String, Vec<Entry>> = HashMap::new();
            for (p, mtime, h) in full {
                by_hash.entry(h).or_default().push((p, mtime));
            }
            for (_, files) in by_hash.into_iter().filter(|(_, v)| v.len() > 1) {
                let g = build_group(gid, size, files, 3);
                gid += 1;
                groups.push(g);
            }
            // 读取失败的文件数单列：UI 要能告诉用户「有 N 个没读成，未计入」。
            stats.read_failures += (v.len() as u64).saturating_sub(full_ok);
        } else {
            let g = build_group(gid, size, v, 2);
            gid += 1;
            groups.push(g);
        }
    }

    // ---- 相似图检测（可选）----
    //
    // 放在最后：只有用户明确要求时才跑。它要解码每张图，
    // 云盘上是真实成本，不能默认开启。
    if !images.is_empty() {
        // 完全重复项（含保留项）不得在相似组中再次出现，否则同一路径可能既保留又被清理。
        for file in groups.iter().flat_map(|g| &g.files) {
            images.remove(&file.path);
        }
        let mut inputs: Vec<_> = images
            .iter()
            .map(|(path, &(size, _))| (path.clone(), size))
            .collect();
        // 同像素数的代表图按路径稳定选择，不随 HashMap 的遍历顺序变化。
        inputs.sort_unstable();
        let similar = pool.install(|| crate::phash::cluster(&inputs, opts.similarity_threshold));
        for sg in similar {
            let dup_files: Vec<DupFile> = sg
                .files
                .iter()
                .enumerate()
                .map(|(i, f)| DupFile {
                    path: f.path.clone(),
                    bytes: f.bytes,
                    w: f.w,
                    h: f.h,
                    created: None,
                    mtime: epoch_seconds(images[&f.path].1),
                    modified: images[&f.path].1,
                    keep: i == sg.keep_index,
                    has_copy_suffix: false,
                })
                .collect();

            // 相似组也走一遍保留决策，但保留项已由 cluster 按像素数定好
            let reclaimable = crate::phash::reclaimable(&sg);

            groups.push(DupGroup {
                group_id: gid,
                files: dup_files,
                reclaimable,
                tier: 4,
                max_distance: Some(sg.max_distance),
            });
            gid += 1;
        }
    }

    finish(&mut stats, &groups, started);
    Ok(DedupeReport {
        v: 1,
        stats,
        groups,
    })
}

fn finish(stats: &mut DedupeStats, groups: &[DupGroup], started: std::time::Instant) {
    refresh_stats(stats, groups);
    stats.duration_ms = started.elapsed().as_millis() as u64;
}

fn refresh_stats(stats: &mut DedupeStats, groups: &[DupGroup]) {
    stats.groups = groups.len() as u64;
    stats.tier3_groups = groups.iter().filter(|g| g.tier == 3).count() as u64;
    stats.duplicate_files = groups
        .iter()
        .filter(|g| g.tier != 4)
        .map(|g| g.files.len() as u64 - 1)
        .sum();
    // 只有跑完全量哈希的组才算「确认可回收」。tier1/2 的数字放到 potential，
    // 否则 360 个仅大小相同的组会被报成 27 GiB 可删 —— 实测那 360 组里真重复是 0 组。
    // 只算 tier 3（全量哈希确认的完全重复）。tier 4 是「相似」，
    // 不是同一份文件，删哪张要人来判断，不能计入可回收。
    stats.reclaimable_bytes = groups
        .iter()
        .filter(|g| g.tier == 3)
        .map(|g| g.reclaimable)
        .sum();
    stats.potential_bytes = groups
        .iter()
        .filter(|g| g.tier != 4)
        .map(|g| g.reclaimable)
        .sum();
    // 相似组单独统计，不与「完全重复」混在一起 —— 两者的清理风险不同。
    let similar: Vec<&DupGroup> = groups.iter().filter(|g| g.tier == 4).collect();
    stats.similar_groups = similar.len() as u64;
    stats.similar_files = similar.iter().map(|g| g.files.len() as u64 - 1).sum();
    stats.similar_reclaimable_bytes = similar.iter().map(|g| g.reclaimable).sum();
}

/// 按策略挑出要保留的那个，其余标记为可删。
fn build_group(gid: u64, size: u64, mut files: Vec<Entry>, tier: u8) -> DupGroup {
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));

    // 低级别只允许读目录元数据或采样片段；全量哈希一致的文件共用一次 EXIF 读取。
    let m = if tier == 3 {
        meta::read(&files[0].0)
    } else {
        meta::PhotoMeta::default()
    };
    let mut dup: Vec<DupFile> = files
        .into_iter()
        .map(|(p, modified)| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            DupFile {
                path: p.display().to_string(),
                bytes: size,
                w: m.width,
                h: m.height,
                created: m
                    .captured
                    .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
                mtime: epoch_seconds(modified),
                modified,
                keep: false,
                has_copy_suffix: has_copy_suffix(name),
            }
        })
        .collect();

    choose_keeper(&mut dup);

    let reclaimable = size * (dup.len() as u64 - 1);
    DupGroup {
        group_id: gid,
        files: dup,
        reclaimable,
        tier,
        max_distance: None,
    }
}

/// 保留决策，对应 docs/01 E 模块的优先级：
/// 1. 无复制后缀优先
/// 2. 像素数更大优先
/// 3. 文件更早创建优先
/// 4. 路径字典序（保证确定性）
pub fn choose_keeper(files: &mut [DupFile]) {
    if files.is_empty() {
        return;
    }
    let best = (0..files.len())
        .min_by(|&a, &b| {
            let fa = &files[a];
            let fb = &files[b];
            let key = |f: &DupFile| {
                (
                    f.has_copy_suffix,
                    std::cmp::Reverse(f.w.unwrap_or(0) as u64 * f.h.unwrap_or(0) as u64),
                    f.created.clone().unwrap_or_default(),
                    f.path.clone(),
                )
            };
            key(fa).cmp(&key(fb))
        })
        .unwrap_or(0);
    files[best].keep = true;
}

/// `IMG_1234 (1).jpg` / `IMG_1234_1.jpg` / `IMG_1234-1.jpg` 都算复制后缀。
///
/// 关键约束：分隔符后的数字最多两位。相机的原始文件名 `IMG_1234` / `P1020443`
/// 也有尾随数字，但它们不是复制产生的，误判会把整批照片改名。
pub fn has_copy_suffix(name: &str) -> bool {
    let stem = match name.rsplit_once('.') {
        Some((s, _)) => s,
        None => name,
    };
    let chars: Vec<char> = stem.trim_end().chars().collect();
    if chars.is_empty() {
        return false;
    }

    // `(...)` 形式，括号里必须是纯数字
    if chars.last() == Some(&')') {
        if let Some(i) = chars.iter().rposition(|&c| c == '(') {
            let inner: String = chars[i + 1..chars.len() - 1].iter().collect();
            return !inner.is_empty()
                && inner.len() <= 2
                && inner.chars().all(|c| c.is_ascii_digit());
        }
        return false;
    }

    // `_N` / `-N` / ` N` 形式，右侧数字不超过两位
    let mut i = chars.len();
    while i > 0 && chars[i - 1].is_ascii_digit() {
        i -= 1;
    }
    let digits = chars.len() - i;
    if digits == 0 || digits > 2 || i == 0 {
        return false;
    }
    matches!(chars[i - 1], '_' | '-' | ' ')
}

fn sample_len(size: u64) -> u64 {
    size.min(SAMPLE_BYTES * SAMPLE_SEGMENTS)
}

fn sample_hash(p: &Path, size: u64) -> std::io::Result<String> {
    let mut f = File::open(p)?;
    let mut h = blake3::Hasher::new();
    h.update(&size.to_le_bytes());

    // 短文件的三段会重叠，改为一次连续读取，既减少往返也让统计符合实际。
    // 若枚举后文件变短，read_exact 会报错，以免残缺样本进入后续分组。
    if size <= SAMPLE_BYTES * SAMPLE_SEGMENTS {
        let mut buf = vec![0u8; size as usize];
        f.read_exact(&mut buf)?;
        h.update(&buf);
    } else {
        let mut buf = vec![0u8; SAMPLE_BYTES as usize];
        for pos in [0, (size - SAMPLE_BYTES) / 2, size - SAMPLE_BYTES] {
            f.seek(SeekFrom::Start(pos))?;
            f.read_exact(&mut buf)?;
            h.update(&buf);
        }
    }
    Ok(h.finalize().to_hex().to_string())
}

pub fn full_hash(p: &Path) -> std::io::Result<String> {
    let mut f = File::open(p)?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; 512 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().to_hex().to_string())
}

/// 估算去重到某一级的读取量，用于 report 与 UI 的成本提示。
pub fn estimate_reads(files: &[(u64, u64)], max_tier: u8) -> u64 {
    // files: (size, 同大小组里的文件数 >= 2 的成员数)
    let mut total = 0u64;
    for (size, count) in files {
        if max_tier >= 2 {
            total += sample_len(*size) * count;
        }
        if max_tier >= 3 {
            total += size * count;
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn write(p: &Path, data: &[u8]) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, data).unwrap();
    }

    #[test]
    fn copy_suffix_detection() {
        assert!(has_copy_suffix("IMG_1 (1).jpg"));
        assert!(has_copy_suffix("IMG_1_1.jpg"));
        assert!(has_copy_suffix("IMG_1-1.jpg"));
        assert!(has_copy_suffix("IMG_1 1.jpg"));
        assert!(!has_copy_suffix("IMG_1234.jpg"));
        assert!(!has_copy_suffix("1.jpg"));
        assert!(!has_copy_suffix("photo_2025.jpg"));
    }

    #[test]
    fn tier1_finds_size_duplicates() {
        let d = tmp();
        let a = d.path().join("a.jpg");
        let b = d.path().join("b.jpg");
        let c = d.path().join("c.jpg");
        write(&a, b"1234567890");
        write(&b, b"abcdefghij");
        write(&c, b"short");

        let r = dedupe(
            &[a, b, c],
            &DedupeOptions {
                max_tier: 1,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r.stats.groups, 1);
        assert_eq!(r.stats.duplicate_files, 1);
        assert_eq!(r.stats.bytes_read, 0, "tier1 不应读取内容");
    }

    #[test]
    fn size_and_sample_tiers_do_not_open_files_for_exif() {
        let d = tmp();
        let paths = ["one.tiff", "two.tiff"].map(|name| d.path().join(name));
        image::GrayImage::new(12, 8).save(&paths[0]).unwrap();
        std::fs::copy(&paths[0], &paths[1]).unwrap();
        assert_eq!(meta::read(&paths[0]).width, Some(12));
        for max_tier in [1, 2] {
            let report = dedupe(
                &paths,
                &DedupeOptions {
                    max_tier,
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(report.groups[0]
                .files
                .iter()
                .all(|f| f.w.is_none() && f.h.is_none()));
            assert_eq!(report.stats.reclaimable_bytes, 0);
        }
    }

    #[test]
    fn sample_and_full_bytes_accumulate_without_rereading_short_files() {
        let d = tmp();
        let mut paths = Vec::new();
        let mut payload = 0;
        let mut samples = 0;
        for size in [42, 160_000, 220_000] {
            for i in 0..2 {
                let path = d.path().join(format!("{size}_{i}.jpg"));
                write(&path, &vec![1; size as usize]);
                paths.push(path);
                payload += size;
                samples += size.min(SAMPLE_BYTES * SAMPLE_SEGMENTS);
            }
        }
        let r = dedupe(&paths, &DedupeOptions::default()).unwrap();
        assert_eq!(r.stats.tier3_groups, 3);
        assert_eq!(r.stats.tier2_bytes_read, samples);
        assert_eq!(r.stats.tier3_bytes_read, payload);
        assert_eq!(r.stats.bytes_read, samples + payload);
    }

    #[test]
    fn tier3_rejects_same_size_different_content() {
        let d = tmp();
        let a = d.path().join("a.jpg");
        let b = d.path().join("b.jpg");
        // 同大小、不同内容
        write(&a, b"AAAAAAAAAA");
        write(&b, b"BBBBBBBBBB");

        let r = dedupe(
            &[a, b],
            &DedupeOptions {
                max_tier: 3,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r.stats.groups, 0, "内容不同不应判为重复");
    }

    #[test]
    fn overlapping_paths_are_not_reported_as_duplicates() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("only.jpg");
        std::fs::write(&f, b"unique content").unwrap();
        // 同一个文件被列两次（重叠 source 目录时会发生）
        let files = vec![f.clone(), f.clone()];
        let rep = dedupe(&files, &DedupeOptions::default()).unwrap();
        assert_eq!(rep.groups.len(), 0, "同一路径不能当成两份重复");
        assert_eq!(rep.stats.files_scanned, 1);
    }

    #[test]
    fn unreadable_files_are_not_grouped_as_identical() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.bin");
        std::fs::write(&a, b"same size aa").unwrap();
        // 不存在但同样大小的路径：读失败不能退化成空哈希
        let b = d.path().join("b.bin");
        std::fs::write(&b, b"same size bb").unwrap();
        let files = vec![a, b, d.path().join("missing.bin")];
        let rep = dedupe(&files, &DedupeOptions::default()).unwrap();
        // 两个真实文件的采样哈希不同，本就不该成组；缺失文件更不能参与。
        assert!(rep.groups.iter().all(|g| g.tier != 3));
    }

    #[test]
    fn tier3_confirms_true_duplicates() {
        let d = tmp();
        let a = d.path().join("a.jpg");
        let b = d.path().join("b.jpg");
        write(&a, b"identical-content");
        write(&b, b"identical-content");

        let r = dedupe(
            &[a, b],
            &DedupeOptions {
                max_tier: 3,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r.stats.groups, 1);
        assert_eq!(r.groups[0].files.len(), 2);
        assert_eq!(r.groups[0].reclaimable, 17);
    }

    #[test]
    fn keeper_prefers_no_copy_suffix() {
        let mut files = vec![
            DupFile {
                path: "b/IMG_1 (1).jpg".into(),
                bytes: 10,
                w: Some(100),
                h: Some(100),
                created: None,
                mtime: 0,
                modified: None,
                keep: false,
                has_copy_suffix: true,
            },
            DupFile {
                path: "a/IMG_1.jpg".into(),
                bytes: 10,
                w: None,
                h: None,
                created: None,
                mtime: 0,
                modified: None,
                keep: false,
                has_copy_suffix: false,
            },
        ];
        choose_keeper(&mut files);
        assert!(files[1].keep, "无复制后缀的应保留，即使分辨率未知");
        assert!(!files[0].keep);
    }

    #[test]
    fn keeper_prefers_higher_resolution() {
        let mut files = vec![
            DupFile {
                path: "a.jpg".into(),
                bytes: 10,
                w: Some(1000),
                h: Some(1000),
                created: None,
                mtime: 0,
                modified: None,
                keep: false,
                has_copy_suffix: false,
            },
            DupFile {
                path: "b.jpg".into(),
                bytes: 10,
                w: Some(4000),
                h: Some(3000),
                created: None,
                mtime: 0,
                modified: None,
                keep: false,
                has_copy_suffix: false,
            },
        ];
        choose_keeper(&mut files);
        assert!(files[1].keep);
    }

    #[test]
    fn reclaimable_only_counts_confirmed() {
        let d = tmp();
        let a = d.path().join("a.jpg");
        let b = d.path().join("b.jpg");
        // 同大小、不同内容
        write(&a, b"AAAAAAAAAA");
        write(&b, b"BBBBBBBBBB");

        // tier1：只比大小，报为潜在而非确认
        let r1 = dedupe(
            &[a.clone(), b.clone()],
            &DedupeOptions {
                max_tier: 1,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r1.stats.groups, 1);
        assert_eq!(r1.stats.reclaimable_bytes, 0, "tier1 不能报确认可回收");
        assert_eq!(r1.stats.potential_bytes, 10);

        // tier3：全量哈希证明不同，什么都不该报
        let r3 = dedupe(
            &[a, b],
            &DedupeOptions {
                max_tier: 3,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r3.stats.groups, 0);
        assert_eq!(r3.stats.reclaimable_bytes, 0);
        assert_eq!(r3.stats.potential_bytes, 0);
    }

    #[test]
    fn tier3_duplicates_are_confirmed_reclaimable() {
        let d = tmp();
        let a = d.path().join("a.jpg");
        let b = d.path().join("b.jpg");
        write(&a, b"same-content");
        write(&b, b"same-content");
        let r = dedupe(
            &[a, b],
            &DedupeOptions {
                max_tier: 3,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r.stats.reclaimable_bytes, 12);
        assert_eq!(r.stats.potential_bytes, 12);
    }

    #[test]
    fn empty_input_is_fine() {
        let r = dedupe(&[], &DedupeOptions::default()).unwrap();
        assert_eq!(r.stats.groups, 0);
    }

    #[test]
    fn min_bytes_filters_small_files() {
        let d = tmp();
        let a = d.path().join("a.jpg");
        let b = d.path().join("b.jpg");
        write(&a, b"xx");
        write(&b, b"yy");
        let r = dedupe(
            &[a, b],
            &DedupeOptions {
                min_bytes: 100,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r.stats.files_scanned, 0);
    }

    #[test]
    fn similarity_honors_unique_paths_and_size_filter() {
        let d = tmp();
        let a = d.path().join("only.png");
        let b = d.path().join("too-small.png");
        image::GrayImage::new(160, 160).save(&a).unwrap();
        image::GrayImage::new(8, 8).save(&b).unwrap();
        let min_bytes = b.metadata().unwrap().len() + 1;
        let r = dedupe(
            &[a.clone(), a, b],
            &DedupeOptions {
                similarity: true,
                min_bytes,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r.stats.files_scanned, 1);
        assert!(r.groups.is_empty(), "相同路径的唯一副本不能和自己成组");
    }

    #[test]
    fn exact_and_similar_groups_are_disjoint_and_counted_separately() {
        let d = tmp();
        let paths = ["a.png", "b.png", "c.png", "d.png"].map(|name| d.path().join(name));
        for (path, size) in paths.iter().zip([16, 16, 32, 64]) {
            image::GrayImage::new(size, size).save(path).unwrap();
        }
        let mut r = dedupe(
            &paths,
            &DedupeOptions {
                similarity: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r.stats.groups, 2);
        assert_eq!(r.stats.tier3_groups, 1);
        assert_eq!(r.stats.similar_groups, 1);
        assert_eq!(r.stats.duplicate_files, 1);
        assert_eq!(r.stats.similar_files, 1);
        assert_eq!(r.stats.potential_bytes, paths[0].metadata().unwrap().len());
        assert_eq!(r.stats.reclaimable_bytes, r.stats.potential_bytes);
        assert_eq!(
            r.stats.similar_reclaimable_bytes,
            paths[2].metadata().unwrap().len()
        );
        let mut seen = HashSet::new();
        for f in r.groups.iter().flat_map(|g| &g.files) {
            assert!(seen.insert(&f.path), "同一路径不能在多组中出现");
        }
        assert_eq!(seen.len(), paths.len());
        r.remove_paths(&HashSet::from([paths[1]
            .display()
            .to_string()
            .to_lowercase()]));
        assert_eq!(r.stats.tier3_groups, 0);
        assert_eq!(r.stats.similar_groups, 1);
        assert_eq!(r.stats.reclaimable_bytes, 0);
        assert_eq!(r.stats.potential_bytes, 0);
    }

    #[test]
    fn similarity_detects_resized_duplicates() {
        let d = tmp();
        let a = d.path().join("a.png");
        let b = d.path().join("b.png");
        let c = d.path().join("c.png");

        // a 与 b 是同构图不同尺寸（字节完全不同），c 是明暗相反
        for (p, w, flip) in [(&a, 64u32, false), (&b, 128u32, false), (&c, 64u32, true)] {
            let mut img = image::GrayImage::new(w, w);
            for y in 0..w {
                for x in 0..w {
                    let v = if flip {
                        ((w - x) * 255 / w) as u8
                    } else {
                        (x * 255 / w) as u8
                    };
                    img.put_pixel(x, y, image::Luma([v]));
                }
            }
            img.save(p).unwrap();
        }

        let rep = dedupe(
            &[a, b, c],
            &DedupeOptions {
                similarity: true,
                similarity_threshold: 8,
                max_tier: 3,
                ..Default::default()
            },
        )
        .unwrap();

        let similar: Vec<_> = rep.groups.iter().filter(|g| g.tier == 4).collect();
        assert_eq!(similar.len(), 1, "应只检出一组相似图");
        assert_eq!(similar[0].files.len(), 2, "a 与 b 相似");
        assert!(similar[0].max_distance.is_some());
        assert!(rep.stats.similar_groups >= 1);
        assert!(rep.stats.similar_reclaimable_bytes > 0);
        // 相似组不能混进「确认可回收」（那个只算 tier3 完全重复）
        assert_eq!(rep.stats.reclaimable_bytes, 0, "相似不等于完全重复");
    }

    #[test]
    fn exact_duplicates_not_reported_as_similar() {
        // 字节完全相同的文件先被 tier3 认出，就不该再作为「相似」出现一次。
        let d = tmp();
        let a = d.path().join("a.png");
        let b = d.path().join("b.png");
        let mut img = image::GrayImage::new(64, 64);
        for y in 0..64 {
            for x in 0..64 {
                img.put_pixel(x, y, image::Luma([((x * 7 + y * 3) % 256) as u8]));
            }
        }
        img.save(&a).unwrap();
        std::fs::copy(&a, &b).unwrap();

        let rep = dedupe(
            &[a, b],
            &DedupeOptions {
                similarity: true,
                similarity_threshold: 8,
                max_tier: 3,
                ..Default::default()
            },
        )
        .unwrap();

        assert!(rep.groups.iter().any(|g| g.tier == 3), "应有一条完全重复");
        assert!(
            !rep.groups.iter().any(|g| g.tier == 4),
            "同一对文件不应同时出现在相似组里"
        );
        assert_eq!(rep.stats.similar_groups, 0);
    }

    #[test]
    fn similarity_off_produces_no_tier4() {
        let d = tmp();
        let a = d.path().join("a.png");
        let b = d.path().join("b.png");
        for p in [&a, &b] {
            let mut img = image::GrayImage::new(64, 64);
            for y in 0..64 {
                for x in 0..64 {
                    img.put_pixel(x, y, image::Luma([(x * 255 / 64) as u8]));
                }
            }
            img.save(p).unwrap();
        }
        let rep = dedupe(
            &[a, b],
            &DedupeOptions {
                similarity: false,
                max_tier: 3,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!rep.groups.iter().any(|g| g.tier == 4));
        assert_eq!(rep.stats.similar_groups, 0);
    }

    #[test]
    fn estimate_reads_grows_with_tier() {
        let files = vec![(1000u64, 4u64)];
        let t1 = estimate_reads(&files, 1);
        let t2 = estimate_reads(&files, 2);
        let t3 = estimate_reads(&files, 3);
        assert_eq!(t1, 0);
        assert!(t2 > t1);
        assert!(t3 > t2);
    }
}
