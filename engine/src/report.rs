//! 成本估算报告。云盘有流量与配额成本，用户应先在计划阶段看到代价。

use serde::Serialize;

use crate::config::{Config, VerifyMode};
use crate::dedupe::{SAMPLE_BYTES, SAMPLE_SEGMENTS};
use crate::driver::{self, DriverKind};
use crate::scan::Plan;

#[derive(Debug, Clone, Serialize)]
pub struct CostTier {
    pub tier: u8,
    pub label: String,
    /// 这一级要读多少字节。
    pub bytes_to_read: u64,
    /// 说明为什么要读。
    pub why: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CostReport {
    pub v: u32,
    /// 计划规模。
    pub items: u64,
    pub payload_bytes: u64,
    /// EXIF 读取：每个文件只读头块。
    pub exif: CostTier,
    /// 校验读取（复制/移动后读回首块）。
    pub verify: CostTier,
    /// 去重三级的读取量。
    pub dedupe: Vec<CostTier>,
    /// 写入量（copy 模式 = 全量，move 同卷 = 0）。
    pub bytes_to_write: u64,
    /// 磁盘操作次数估算。
    pub operations: u64,
    /// 预计耗时（按实测吞吐推算，单位秒）。
    pub eta_sec: Option<u64>,
    /// 基于的吞吐假设。
    pub assumed_rate: f64,
}

/// EXIF 只读文件头部。
pub const EXIF_HEAD_BYTES: u64 = 1024 * 1024;

/// 各根共用同一批任务，估时按最慢挂载类型保守计算。
pub fn suggested_rate(cfg: &Config) -> f64 {
    cfg.destination_roots()
        .into_iter()
        .chain(cfg.source.iter().map(String::as_str))
        .map(|path| match driver::probe(path).kind {
            DriverKind::CloudMount => 30.0,
            DriverKind::NetworkShare => 15.0,
            DriverKind::Removable => 12.0,
            _ => 400.0,
        })
        .fold(400.0, f64::min)
}

fn volume(path: &str) -> String {
    let root = driver::root_of(path);
    if root != path || path.starts_with(r"\\") {
        return root.to_lowercase();
    }
    // 相对路径以执行目录所在卷为准，避免把两个相对文件名当成跨卷。
    std::path::absolute(path)
        .map(|p| driver::root_of(&p.to_string_lossy()))
        .ok()
        .filter(|s| s.as_bytes().get(1) == Some(&b':') || s.starts_with(r"\\"))
        .unwrap_or_default()
        .to_lowercase()
}

/// 构建报告。
///
/// 吞吐假设按文件数计；跨卷和 CloudMount 移动需要实际传输文件内容。
pub fn build(plan: &Plan, verify: VerifyMode, sample_bytes: u64, kind_hint: f64) -> CostReport {
    let mut items = 0;
    let mut payload = 0;
    let mut bytes_to_write = 0;
    let mut verify_bytes = 0;
    let mut sampled = 0;
    let mut exif_bytes = 0;
    let mut mounts = std::collections::HashMap::new();
    for item in &plan.items {
        exif_bytes += item.bytes.min(EXIF_HEAD_BYTES);
        if item.skip || item.action == "skip" {
            continue;
        }
        items += 1;
        payload += item.bytes;
        sampled += item.bytes.min(SAMPLE_BYTES * SAMPLE_SEGMENTS);
        let target = volume(&item.target);
        let copy = item.action == "copy"
            || volume(&item.source) != target
            || *mounts
                .entry(target)
                .or_insert_with_key(|root| driver::probe(root).kind)
                == DriverKind::CloudMount;
        if copy {
            bytes_to_write += item.bytes;
        }
        let checked = match verify {
            VerifyMode::None => 0,
            VerifyMode::Header => item.bytes.min(sample_bytes.clamp(4096, 8 * 1024 * 1024)),
            VerifyMode::Full => item.bytes,
        };
        // 复制路径会比对源与目标；本地同卷移动后只有目标可读。
        verify_bytes += checked * if copy { 2 } else { 1 };
    }
    let ops = items * if verify == VerifyMode::None { 1 } else { 2 };

    // 去重：tier 1 只分组，tier 2 采样，tier 3 全量。
    // 这里按最坏情况（所有大小组都是重复候选）估算。
    let dedupe = vec![
        CostTier {
            tier: 1,
            label: "按大小分组".into(),
            bytes_to_read: 0,
            why: "只读目录元数据，不打开文件".into(),
        },
        CostTier {
            tier: 2,
            label: "采样哈希".into(),
            bytes_to_read: sampled,
            why: "读每个文件的头/中/尾各 64 KiB".into(),
        },
        CostTier {
            tier: 3,
            label: "全量哈希".into(),
            bytes_to_read: payload,
            why: "仅对采样相同的组执行".into(),
        },
    ];

    let eta = if kind_hint > 0.0 {
        Some(((items as f64) / kind_hint).ceil() as u64)
    } else {
        None
    };

    CostReport {
        v: 1,
        items,
        payload_bytes: payload,
        exif: CostTier {
            tier: 0,
            label: "读取 EXIF".into(),
            bytes_to_read: exif_bytes,
            why: "按冷扫描估算，每个文件头最多 1 MiB".into(),
        },
        verify: CostTier {
            tier: 0,
            label: format!("校验（{verify:?}）"),
            bytes_to_read: verify_bytes,
            why: "复制路径比对两端，本地同卷移动只读回目标".into(),
        },
        dedupe,
        bytes_to_write,
        operations: ops,
        eta_sec: eta,
        assumed_rate: kind_hint,
    }
}

impl CostReport {
    /// 计划阶段的总读取量。
    pub fn total_read(&self) -> u64 {
        self.exif.bytes_to_read + self.verify.bytes_to_read
    }
}

/// 人类可读的字节数。
pub fn human_bytes(b: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.2} {}", UNITS[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meta::PhotoMeta;
    use crate::scan::{PlanItem, PlanSummary};

    fn plan_with(items: u64, bytes: u64, action: &'static str) -> Plan {
        Plan {
            v: 1,
            created_at: String::new(),
            config_digest: String::new(),
            source_digest: String::new(),
            summary: PlanSummary {
                items,
                bytes,
                conflicts: 0,
                warnings: 0,
                skipped: 0,
            },
            items: (0..items)
                .map(|i| PlanItem {
                    id: i + 1,
                    source: "a".into(),
                    target: "b".into(),
                    bytes: bytes / items + u64::from(i < bytes % items),
                    action,
                    on_same_name: None,
                    reason: String::new(),
                    conflict: None,
                    skip: false,
                    gps: None,
                    place: None,
                    device: None,
                    meta: PhotoMeta::default(),
                    mtime: 0,
                    when: chrono::Utc::now(),
                })
                .collect(),
            conflicts: vec![],
            warnings: vec![],
        }
    }

    #[test]
    fn exif_cost_is_per_file_head() {
        let r = build(
            &plan_with(100, 1_000_000, "move"),
            VerifyMode::None,
            65536,
            8.7,
        );
        assert_eq!(r.exif.bytes_to_read, 1_000_000);
        assert_eq!(r.items, 100);
    }

    #[test]
    fn verify_none_costs_nothing() {
        let r = build(&plan_with(10, 1000, "move"), VerifyMode::None, 65536, 8.7);
        assert_eq!(r.verify.bytes_to_read, 0);
    }

    #[test]
    fn verify_header_scales_with_sample() {
        let r = build(&plan_with(10, 1000, "move"), VerifyMode::Header, 4096, 8.7);
        assert_eq!(r.verify.bytes_to_read, 1000);
    }

    #[test]
    fn verify_full_reads_payload() {
        let r = build(
            &plan_with(10, 1_000_000, "move"),
            VerifyMode::Full,
            65536,
            8.7,
        );
        assert_eq!(r.verify.bytes_to_read, 1_000_000);
    }

    #[test]
    fn move_writes_nothing() {
        let r = build(&plan_with(10, 1000, "move"), VerifyMode::None, 65536, 8.7);
        assert_eq!(r.bytes_to_write, 0);
    }

    #[test]
    fn copy_writes_full_payload() {
        let r = build(&plan_with(10, 1000, "copy"), VerifyMode::None, 65536, 8.7);
        assert_eq!(r.bytes_to_write, 1000);
    }

    #[test]
    fn dedupe_tiers_are_monotonic() {
        // 40 个 100 MB 文件：采样量 40*3*64KiB，全量远大于它
        let r = build(
            &plan_with(40, 100 * 1024 * 1024, "move"),
            VerifyMode::None,
            65536,
            8.7,
        );
        assert_eq!(r.dedupe[0].bytes_to_read, 0);
        assert!(r.dedupe[1].bytes_to_read > 0);
        assert!(
            r.dedupe[2].bytes_to_read > r.dedupe[1].bytes_to_read,
            "tier2={} tier3={}",
            r.dedupe[1].bytes_to_read,
            r.dedupe[2].bytes_to_read
        );
    }

    #[test]
    fn small_files_are_sampled_only_once() {
        let r = build(&plan_with(10, 1000, "move"), VerifyMode::None, 65536, 8.7);
        assert_eq!(r.dedupe[1].bytes_to_read, 1000);
    }

    #[test]
    fn report_counts_only_transfers_and_excludes_skips() {
        let mut plan = plan_with(5, 5000, "move");
        plan.items[1].action = "copy";
        plan.items[2].source = r"C:\in\a".into();
        plan.items[2].target = r"D:\out\a".into();
        plan.items[3].source = r"\\CloudDrive\share\in\a".into();
        plan.items[3].target = r"\\CloudDrive\share\out\a".into();
        plan.items[4].skip = true;
        let r = build(&plan, VerifyMode::Full, 65536, 8.0);
        assert_eq!((r.items, r.payload_bytes), (4, 4000));
        assert_eq!(r.bytes_to_write, 3000);
        assert_eq!(r.verify.bytes_to_read, 7000);
    }

    #[test]
    fn eta_uses_assumed_rate() {
        let r = build(&plan_with(100, 1000, "move"), VerifyMode::None, 65536, 10.0);
        assert_eq!(r.eta_sec, Some(10));
    }

    #[test]
    fn eta_none_without_rate() {
        let r = build(&plan_with(100, 1000, "move"), VerifyMode::None, 65536, 0.0);
        assert_eq!(r.eta_sec, None);
    }

    #[test]
    fn human_bytes_formats() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(2048), "2.00 KiB");
        assert_eq!(human_bytes(1024 * 1024), "1.00 MiB");
    }
}
