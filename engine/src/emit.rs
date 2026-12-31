//! 事件发射器。统一管理 seq 与时间戳，stdout 走 NDJSON，stderr 走人类可读。

use photosmith::apply::{ApplyStats, ItemStatus, Progress};
use photosmith::dedupe::DupGroup;
use photosmith::driver::DriverKind;
use photosmith::event::{ConcurrencyPair, Event, LogLevel, PROTOCOL_VERSION};
use photosmith::scan::{ScanProgress, ScanStats};

/// 事件在 apply/scan 的回调里实时发射，而两个回调会同时借用发射器，
/// 所以 seq 用原子计数、方法全部取 `&self` —— 之前的 `&mut self` 逼得调用方
/// 把整批事件缓冲到任务结束才打印，长任务期间调用方看不到任何进度。
pub struct Emitter {
    seq: std::sync::atomic::AtomicU64,
    json: bool,
}

impl Emitter {
    pub fn new(json: bool) -> Self {
        Self {
            seq: std::sync::atomic::AtomicU64::new(0),
            json,
        }
    }

    fn emit(&self, mut e: Event) {
        let seq = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let ts = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

        match &mut e {
            Event::ScanStarted {
                v, ts: t, seq: s, ..
            }
            | Event::ScanProgress {
                v, ts: t, seq: s, ..
            }
            | Event::ScanFinished {
                v, ts: t, seq: s, ..
            }
            | Event::ApplyStarted {
                v, ts: t, seq: s, ..
            }
            | Event::ApplyProgress {
                v, ts: t, seq: s, ..
            }
            | Event::ApplyItem {
                v, ts: t, seq: s, ..
            }
            | Event::ApplyRetry {
                v, ts: t, seq: s, ..
            }
            | Event::ApplyFinished {
                v, ts: t, seq: s, ..
            }
            | Event::Log {
                v, ts: t, seq: s, ..
            }
            | Event::DriverDetected {
                v, ts: t, seq: s, ..
            }
            | Event::DedupeTier {
                v, ts: t, seq: s, ..
            }
            | Event::DedupeGroup {
                v, ts: t, seq: s, ..
            } => {
                *v = PROTOCOL_VERSION;
                *t = ts;
                *s = seq;
            }
        }

        if self.json {
            println!("{}", serde_json::to_string(&e).unwrap_or_default());
        } else {
            match &e {
                Event::Log { level, message, .. } => eprintln!("[{level:?}] {message}"),
                Event::ScanFinished {
                    files,
                    bytes,
                    duration_ms,
                    ..
                } => eprintln!(
                    "扫描完成: {files} 个文件, {} , {duration_ms} ms",
                    photosmith::report::human_bytes(*bytes)
                ),
                Event::ApplyFinished {
                    ok,
                    failed,
                    skipped,
                    duration_ms,
                    ..
                } => eprintln!(
                    "执行完成: 成功 {ok}, 失败 {failed}, 跳过 {skipped}, {duration_ms} ms"
                ),
                _ => {}
            }
        }
    }

    pub fn log(&self, level: LogLevel, message: String, detail: Option<serde_json::Value>) {
        self.emit(Event::Log {
            v: 0,
            ts: String::new(),
            seq: 0,
            level,
            message,
            detail,
        });
    }

    pub fn driver(
        &self,
        path: &str,
        kind: DriverKind,
        confidence: Option<f64>,
        suggested: Option<ConcurrencyPair>,
        note: Option<String>,
    ) {
        self.emit(Event::DriverDetected {
            v: 0,
            ts: String::new(),
            seq: 0,
            path: path.to_string(),
            kind,
            confidence,
            suggested_concurrency: suggested,
            note,
        });
    }

    pub fn scan_started(&self, source: &[String], recursive: bool) {
        self.emit(Event::ScanStarted {
            v: 0,
            ts: String::new(),
            seq: 0,
            source: source.to_vec(),
            recursive,
        });
    }

    pub fn scan_finished(
        &self,
        files: u64,
        bytes: u64,
        duration_ms: u64,
        plan: Option<String>,
        stats: &ScanStats,
    ) {
        self.emit(Event::ScanFinished {
            v: 0,
            ts: String::new(),
            seq: 0,
            files,
            bytes,
            duration_ms,
            plan,
        });
        if self.json {
            self.log(
                LogLevel::Info,
                format!(
                    "扫描明细: 目录 {}，过滤 {}，过小 {}，关键词 {}，缓存命中 {}，EXIF 读取 {}",
                    stats.dirs,
                    stats.skipped_filtered,
                    stats.skipped_size,
                    stats.skipped_keyword,
                    stats.from_cache,
                    stats.exif_reads
                ),
                Some(serde_json::to_value(stats).unwrap_or_default()),
            );
        }
    }

    pub fn apply_started(&self, items: u64, bytes: u64, concurrency: ConcurrencyPair) {
        self.emit(Event::ApplyStarted {
            v: 0,
            ts: String::new(),
            seq: 0,
            items,
            bytes,
            concurrency,
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_item(
        &self,
        index: u64,
        status: ItemStatus,
        source: &str,
        target: &str,
        bytes: u64,
        duration_ms: u64,
        error_code: Option<&str>,
    ) {
        self.emit(Event::ApplyItem {
            v: 0,
            ts: String::new(),
            seq: 0,
            index,
            status: match status {
                ItemStatus::Ok => photosmith::event::ItemStatus::Ok,
                ItemStatus::Skipped => photosmith::event::ItemStatus::Skipped,
                ItemStatus::Failed => photosmith::event::ItemStatus::Failed,
                ItemStatus::VerifiedFailed => photosmith::event::ItemStatus::VerifiedFailed,
            },
            source: source.to_string(),
            target: target.to_string(),
            bytes: Some(bytes),
            duration_ms: Some(duration_ms),
            error_code: error_code.map(|s| s.to_string()),
        });
    }

    pub fn scan_progress(&self, p: ScanProgress) {
        self.emit(Event::ScanProgress {
            v: 0,
            ts: String::new(),
            seq: 0,
            dirs_done: p.dirs_done,
            dirs_total: p.dirs_total,
            files_found: p.files_found,
            bytes_found: p.bytes_found,
            files_per_sec: p.files_per_sec,
            eta_sec: p.eta_sec,
        });
    }

    /// 重试事件。apply 的退避循环里调用，调用方才知道「卡在哪、为什么慢」。
    #[allow(clippy::too_many_arguments)]
    pub fn apply_retry(
        &self,
        index: u64,
        attempt: u32,
        max_attempts: u32,
        error_code: &str,
        delay_ms: u64,
    ) {
        self.emit(Event::ApplyRetry {
            v: 0,
            ts: String::new(),
            seq: 0,
            index,
            attempt,
            max_attempts,
            error_code: error_code.to_string(),
            delay_ms,
        });
    }

    pub fn apply_progress(&self, p: Progress) {
        self.emit(Event::ApplyProgress {
            v: 0,
            ts: String::new(),
            seq: 0,
            done: p.done,
            total: p.total,
            bytes_done: p.bytes_done,
            bytes_total: p.bytes_total,
            files_per_sec: p.files_per_sec,
            eta_sec: p.eta_sec,
        });
    }

    pub fn apply_finished(&self, s: &ApplyStats, exit_code: i32) {
        self.emit(Event::ApplyFinished {
            v: 0,
            ts: String::new(),
            seq: 0,
            ok: s.ok,
            skipped: s.skipped,
            failed: s.failed,
            bytes: s.bytes,
            duration_ms: s.duration_ms,
            exit_code,
            resumed: s.resumed,
        });
    }

    pub fn dedupe_tier(
        &self,
        tier: u8,
        groups: u64,
        bytes_to_read: Option<u64>,
        files: Option<u64>,
    ) {
        self.emit(Event::DedupeTier {
            v: 0,
            ts: String::new(),
            seq: 0,
            tier,
            groups,
            bytes_to_read,
            files,
        });
    }

    pub fn dedupe_group(&self, g: &DupGroup) {
        self.emit(Event::DedupeGroup {
            v: 0,
            ts: String::new(),
            seq: 0,
            group_id: g.group_id,
            reclaimable: Some(g.reclaimable),
            files: g
                .files
                .iter()
                .map(|f| photosmith::event::DedupeFile {
                    path: f.path.clone(),
                    bytes: f.bytes,
                    w: f.w,
                    h: f.h,
                    created: f.created.clone(),
                    keep: f.keep,
                })
                .collect(),
        });
    }
}
