//! 感知哈希（dHash）与相似图片检测。
//!
//! 用于找出「肉眼看起来一样但字节不同」的照片 —— 重新压缩、轻微裁剪、
//! 不同尺寸导出的同一张图。全量哈希对这类情况无能为力。
//!
//! 算法：缩到 9×8 灰度图，逐行比较相邻像素，得到 64 位指纹。
//! 两张图的汉明距离 ≤ 阈值即判为相似。

use std::path::Path;

use rayon::prelude::*;

/// dHash 指纹：64 位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DHash(pub u64);

impl DHash {
    /// 两张图的汉明距离（0 = 完全一致，64 = 完全不同）。
    pub fn distance(self, other: Self) -> u32 {
        (self.0 ^ other.0).count_ones()
    }
}

/// 计算一张图的 dHash。只解 JPEG / PNG / BMP / TIFF / WebP。
///
/// 解码失败返回 `None` —— RAW、HEIC、视频都不支持，调用方应跳过而不是报错。
pub fn dhash(path: &Path) -> Option<DHash> {
    fingerprint(path).map(|(hash, _, _)| hash)
}

// 云盘上重新打开一次文件就要多一次往返，尺寸应与指纹来自同一次解码。
fn fingerprint(path: &Path) -> Option<(DHash, u32, u32)> {
    let img = image::ImageReader::open(path).ok()?.decode().ok()?;

    // 缩到 9×8：9 列产生 8 个相邻比较 × 8 行 = 64 位。
    // 用 Triangle 滤波，比最近邻更抗锯齿。
    let small = img
        .resize_exact(9, 8, image::imageops::FilterType::Triangle)
        .to_luma8();

    let mut bits: u64 = 0;
    let mut idx = 0;
    for y in 0..8u32 {
        for x in 0..8u32 {
            let left = small.get_pixel(x, y)[0];
            let right = small.get_pixel(x + 1, y)[0];
            if left > right {
                bits |= 1 << idx;
            }
            idx += 1;
        }
    }
    Some((DHash(bits), img.width(), img.height()))
}

/// 一组相似图片：任一成员与「代表图」的距离都在阈值内。
#[derive(Debug, Clone)]
pub struct SimilarGroup {
    pub files: Vec<SimilarFile>,
    /// 建议保留的那个。
    pub keep_index: usize,
    /// 组内最大汉明距离（用于解释「有多像」）。
    pub max_distance: u32,
}

#[derive(Debug, Clone)]
pub struct SimilarFile {
    pub path: String,
    pub bytes: u64,
    pub w: Option<u32>,
    pub h: Option<u32>,
    pub hash: DHash,
}

/// 对一批图做相似分组。
///
/// 用贪心聚类：按像素数降序处理（大图优先当代表），
/// 每张图与已有代表比较，距离 ≤ 阈值就并入该组。
///
/// 复杂度 O(n·k)，k 是组的数量。对照片库这种规模够用；
/// 真要处理几十万张需要 BK-tree，留作后续优化。
pub fn cluster(paths: &[(String, u64)], threshold: u32) -> Vec<SimilarGroup> {
    // 全尺寸解码比哈希读取更吃内存，最多同时解两张，避免云盘的高读并发引起内存暴涨。
    let mut items: Vec<SimilarFile> = paths
        .par_chunks(paths.len().div_ceil(2).max(1))
        .flat_map_iter(|chunk| chunk.iter())
        .filter_map(|(p, bytes)| {
            let (hash, w, h) = fingerprint(Path::new(p))?;
            Some(SimilarFile {
                path: p.clone(),
                bytes: *bytes,
                w: Some(w),
                h: Some(h),
                hash,
            })
        })
        .collect();

    // 大图优先当代表
    items.sort_by_key(|f| std::cmp::Reverse(f.w.unwrap_or(0) as u64 * f.h.unwrap_or(0) as u64));

    let mut groups: Vec<SimilarGroup> = Vec::new();
    for item in items {
        // 先算出该并入哪一组（不可变借用），再决定是推入还是新建。
        let target = groups.iter().enumerate().find_map(|(i, g)| {
            let d = g.files[0].hash.distance(item.hash);
            (d <= threshold).then_some((i, d))
        });

        match target {
            Some((i, d)) => {
                groups[i].max_distance = groups[i].max_distance.max(d);
                groups[i].files.push(item);
            }
            None => groups.push(SimilarGroup {
                files: vec![item],
                keep_index: 0,
                max_distance: 0,
            }),
        }
    }

    // 只保留真正的组（至少 2 张），并按可回收空间降序排
    groups.retain(|g| g.files.len() > 1);
    for g in groups.iter_mut() {
        // 建议保留第 0 个（已按像素数降序），其余可回收
        g.keep_index = 0;
    }
    groups.sort_by_key(|g| std::cmp::Reverse(g.files[1..].iter().map(|f| f.bytes).sum::<u64>()));
    groups
}

/// 可回收字节数（组内除保留项之外的总大小）。
pub fn reclaimable(g: &SimilarGroup) -> u64 {
    g.files
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != g.keep_index)
        .map(|(_, f)| f.bytes)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    /// 生成一张有明确明暗渐变的图，resize 后 dHash 仍稳定。
    fn write_gradient(p: &Path, w: u32, h: u32, flip: bool) {
        let mut img = image::GrayImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let v = if flip {
                    ((w - x) * 255 / w.max(1)) as u8
                } else {
                    (x * 255 / w.max(1)) as u8
                };
                img.put_pixel(x, y, image::Luma([v]));
            }
        }
        img.save(p).unwrap();
    }

    #[test]
    fn monotonic_gradient_yields_zero_bits() {
        // 单调递增的横向渐变：每一行都是 左 < 右，所以 64 位全为 0。
        // 这正是 dHash 的正确行为，不是 bug。
        let d = tmp();
        let p = d.path().join("a.png");
        write_gradient(&p, 64, 64, false);
        let h = dhash(&p).expect("应能算出 dHash");
        assert_eq!(h.0, 0, "单调渐变应全 0");
    }

    #[test]
    fn hash_has_64_bits_of_information() {
        // 棋盘图能让 64 位都有分布，验证指纹宽度。
        let d = tmp();
        let p = d.path().join("checker.png");
        let mut img = image::GrayImage::new(64, 64);
        for y in 0..64 {
            for x in 0..64 {
                let v = if (x / 8 + y / 8) % 2 == 0 { 255 } else { 0 };
                img.put_pixel(x, y, image::Luma([v]));
            }
        }
        img.save(&p).unwrap();
        let h = dhash(&p).unwrap();
        assert!(
            h.0 != 0 && h.0 != u64::MAX,
            "棋盘图应有混合位，实际 {:#x}",
            h.0
        );
        assert!(h.0.count_ones() > 8, "应有相当数量的位被设置");
    }

    #[test]
    fn identical_images_have_zero_distance() {
        let d = tmp();
        let a = d.path().join("a.png");
        write_gradient(&a, 64, 64, false);
        let ha = dhash(&a).unwrap();
        let hb = dhash(&a).unwrap();
        assert_eq!(ha.distance(hb), 0);
    }

    #[test]
    fn same_image_different_size_is_similar() {
        let d = tmp();
        let a = d.path().join("a.png");
        let b = d.path().join("b.png");
        write_gradient(&a, 64, 64, false);
        write_gradient(&b, 128, 128, false);
        let dist = dhash(&a).unwrap().distance(dhash(&b).unwrap());
        assert!(dist <= 4, "同构图不同尺寸应几乎一致，实际距离 {dist}");
    }

    #[test]
    fn flipped_gradient_is_different() {
        let d = tmp();
        let a = d.path().join("a.png");
        let b = d.path().join("b.png");
        write_gradient(&a, 64, 64, false);
        write_gradient(&b, 64, 64, true);
        let dist = dhash(&a).unwrap().distance(dhash(&b).unwrap());
        assert!(dist > 8, "明暗相反的图应不相似，实际距离 {dist}");
    }

    #[test]
    fn unsupported_format_returns_none() {
        let d = tmp();
        let p = d.path().join("not-an-image.bin");
        std::fs::write(&p, b"hello").unwrap();
        assert!(dhash(&p).is_none());
    }

    #[test]
    fn missing_file_returns_none() {
        let d = tmp();
        assert!(dhash(&d.path().join("nope.jpg")).is_none());
    }

    #[test]
    fn cluster_groups_similar_images() {
        let d = tmp();
        let a = d.path().join("a.png");
        let b = d.path().join("b.png");
        let c = d.path().join("c.png");
        write_gradient(&a, 64, 64, false);
        write_gradient(&b, 128, 128, false); // 同构，不同尺寸
        write_gradient(&c, 64, 64, true); // 明暗相反，应单独

        let paths = vec![
            (a.display().to_string(), 100u64),
            (b.display().to_string(), 200u64),
            (c.display().to_string(), 300u64),
        ];
        let groups = cluster(&paths, 8);
        assert_eq!(groups.len(), 1, "应只有一组");
        assert_eq!(groups[0].files.len(), 2, "a 与 b 一组");
        // 大图优先当代表
        let keeper = &groups[0].files[0];
        assert_eq!(Path::new(&keeper.path), b, "128x128 应排在前面");
        assert_eq!((keeper.w, keeper.h), (Some(128), Some(128)));
    }

    #[test]
    fn cluster_returns_empty_for_all_distinct() {
        let d = tmp();
        let a = d.path().join("a.png");
        let b = d.path().join("b.png");
        write_gradient(&a, 64, 64, false);
        write_gradient(&b, 64, 64, true);
        let paths = vec![
            (a.display().to_string(), 10u64),
            (b.display().to_string(), 20u64),
        ];
        assert!(cluster(&paths, 4).is_empty(), "两张不同的图不应成组");
    }

    #[test]
    fn reclaimable_excludes_keeper() {
        let g = SimilarGroup {
            files: vec![
                SimilarFile {
                    path: "keep.png".into(),
                    bytes: 100,
                    w: Some(100),
                    h: Some(100),
                    hash: DHash(0),
                },
                SimilarFile {
                    path: "dup.png".into(),
                    bytes: 50,
                    w: Some(50),
                    h: Some(50),
                    hash: DHash(0),
                },
            ],
            keep_index: 0,
            max_distance: 2,
        };
        assert_eq!(reclaimable(&g), 50);
    }

    #[test]
    fn distance_is_symmetric() {
        let a = DHash(0b1010);
        let b = DHash(0b0011);
        assert_eq!(a.distance(b), b.distance(a));
    }
}
