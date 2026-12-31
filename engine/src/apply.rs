//! 执行引擎：并发池 + 重试退避 + 校验 + 断点续跑 + 隔离区。

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::config::{Mode, SameName, VerifyMode};
use crate::error::Result;
use crate::index::Index;
use crate::scan::{current_source_digest, PlanFile, PlanFileItem};

/// 单项执行结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    Ok,
    Skipped,
    Failed,
    VerifiedFailed,
}

#[derive(Debug, Clone)]
pub struct ItemOutcome {
    pub id: u64,
    pub status: ItemStatus,
    pub source: String,
    pub target: String,
    pub bytes: u64,
    pub duration_ms: u64,
    pub error_code: Option<String>,
    pub retries: u32,
}

#[derive(Debug, Default)]
pub struct ApplyStats {
    pub ok: u64,
    pub skipped: u64,
    pub failed: u64,
    pub bytes: u64,
    pub duration_ms: u64,
    pub retries: u64,
    /// 续跑时直接跳过的已完成项（不计入 ok）。
    pub resumed: u64,
}

/// 进度快照，供事件发射用。
#[derive(Debug, Clone, Copy, Default)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub files_per_sec: f64,
    pub eta_sec: Option<u64>,
}

/// 断点续跑记录。保留 v1 的数组格式，排序集合保证写盘稳定且不会重复计数。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProgressFile {
    pub v: u32,
    pub plan_digest: String,
    pub done: BTreeSet<u64>,
    pub failed: BTreeSet<u64>,
    pub updated_at: String,
    /// 只有发生自动改名才记录实际路径，旧快照仍按计划目标校验。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub targets: BTreeMap<u64, String>,
}

#[derive(Serialize, Deserialize)]
struct ProgressUpdate {
    id: u64,
    ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<String>,
}

impl ProgressUpdate {
    fn encode(&self) -> std::io::Result<Vec<u8>> {
        let mut record = serde_json::to_vec(self)?;
        record.push(b'\n');
        Ok(record)
    }
}

impl ProgressFile {
    pub fn load(path: &Path) -> Option<Self> {
        let raw = fs::read(path).ok()?;
        let mut snapshot: Self = serde_json::from_slice(&raw).ok()?;
        // 崩溃可能留下旧计划的日志，或已合并却未清掉的日志。只接受与快照逐字匹配的一轮。
        if let Ok(log) = fs::read(path.with_extension("progress.journal")) {
            if let Some(records) = log.strip_prefix(snapshot.journal_header().as_bytes()) {
                for line in records.split_inclusive(|b| *b == b'\n') {
                    // 末行可能只写入部分 UTF-8 字节，不能因此丢掉前面已完成的项。
                    if !line.ends_with(b"\n") {
                        break;
                    }
                    let Ok(update) = serde_json::from_slice(line) else {
                        break;
                    };
                    snapshot.record(update);
                }
            }
        }
        Some(snapshot)
    }

    fn record(&mut self, update: ProgressUpdate) {
        let id = update.id;
        self.targets.remove(&id);
        if update.ok {
            self.done.insert(id);
            self.failed.remove(&id);
            if let Some(target) = update.target {
                self.targets.insert(id, target);
            }
        } else {
            self.failed.insert(id);
            self.done.remove(&id);
        }
    }

    fn validated_ids(&mut self, plan: &PlanFile) -> HashSet<u64> {
        let mut ids = HashSet::new();
        for i in &plan.items {
            if self.done.contains(&i.id) {
                let target = self.targets.get(&i.id).unwrap_or(&i.target);
                if fs::metadata(target).is_ok_and(|m| m.is_file() && m.len() == i.bytes) {
                    ids.insert(i.id);
                }
            }
        }
        self.done.retain(|id| ids.contains(id));
        self.targets.retain(|id, _| ids.contains(id));
        ids
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("progress.tmp");
        fs::write(&tmp, serde_json::to_vec(self)?)?;
        fs::rename(&tmp, path)
    }

    fn checkpoint(&mut self, path: &Path) -> std::io::Result<()> {
        self.updated_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        self.save(path)
    }

    const JOURNAL_PREFIX: &'static str = "PhotoSmith progress v1 ";

    fn journal_header(&self) -> String {
        format!(
            "{}{} {}\n",
            Self::JOURNAL_PREFIX,
            self.plan_digest,
            self.updated_at
        )
    }

    fn begin_journal(&mut self, path: &Path) -> std::io::Result<fs::File> {
        // 必须先保存已回放的进度，再更换上轮日志；相反的顺序会在中断时丢失完成记录。
        self.checkpoint(path)?;
        let log = path.with_extension("progress.journal");
        if log.try_exists()? {
            let mut header = [0; Self::JOURNAL_PREFIX.len()];
            fs::File::open(&log)?.read_exact(&mut header)?;
            if header != Self::JOURNAL_PREFIX.as_bytes() {
                return Err(std::io::Error::other("进度日志路径已被其他文件占用"));
            }
            fs::remove_file(&log)?;
        }
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .append(true)
            .open(log)?;
        file.write_all(self.journal_header().as_bytes())?;
        Ok(file)
    }
}

/// 计划内容的稳定哈希，用于校验 progress 文件是否属于当前计划。
pub fn plan_digest(plan: &PlanFile) -> String {
    let mut h = blake3::Hasher::new();
    for i in &plan.items {
        // 所有会改变执行行为的字段都参与，改决策后不能复用旧进度。
        h.update(&i.id.to_le_bytes());
        h.update(i.source.as_bytes());
        h.update(&[0]);
        h.update(i.target.as_bytes());
        h.update(&[0]);
        h.update(&i.bytes.to_le_bytes());
        h.update(&i.mtime.unwrap_or(-1).to_le_bytes());
        h.update(i.action.as_bytes());
        h.update(&[0]);
        h.update(&[u8::from(i.skip)]);
        let policy = match i.on_same_name {
            Some(SameName::Skip) => "skip",
            Some(SameName::AutoRename) => "auto_rename",
            Some(SameName::Overwrite) => "overwrite",
            None => "inherit",
        };
        h.update(policy.as_bytes());
        h.update(&[0]);
    }
    format!("blake3:{}", h.finalize().to_hex())
}

pub struct ApplyOptions {
    /// 读写并发度。
    pub concurrency: usize,
    pub max_attempts: u32,
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
    pub verify: VerifyMode,
    pub sample_bytes: u64,
    pub on_same_name: SameName,
    pub mode: Mode,
    /// 隔离区根（`trash.enabled` 时有效）。
    pub trash_dir: Option<PathBuf>,
    pub retain_days: u32,
    /// 当前配置的哈希。计划里的 `config_digest` 与它不一致时拒绝执行，
    /// 避免用户改了规则却把旧计划写进新布局。
    pub config_digest: Option<String>,
    /// 干跑：只算不改盘。
    pub dry_run: bool,
}

/// apply 过程中的实时回调。两个方法都是 `&self`，调用方可把同一个收集器
/// 同时传给 `on_item` 与 `on_retry` —— CLI 之前正是被 `&mut` 限制逼成
/// 「先缓冲、结束后统一打印」，长任务全程零输出。
pub trait ApplyObserver: Send + Sync {
    fn item(&self, o: ItemOutcome);
    fn retry(&self, id: u64, attempt: u32, code: &str, delay_ms: u64) {
        let _ = (id, attempt, code, delay_ms);
    }
    fn warning(&self, code: &str, message: &str) {
        let _ = (code, message);
    }
}

/// 不需要观察进展时用它。
impl ApplyObserver for () {
    fn item(&self, _: ItemOutcome) {}
}

impl Default for ApplyOptions {
    fn default() -> Self {
        Self {
            concurrency: 8,
            max_attempts: 5,
            base_delay_ms: 200,
            max_delay_ms: 10_000,
            verify: VerifyMode::Header,
            sample_bytes: 65_536,
            on_same_name: SameName::AutoRename,
            mode: Mode::Move,
            trash_dir: None,
            retain_days: 30,
            config_digest: None,
            dry_run: false,
        }
    }
}

/// 单次尝试的错误分类。决定是否重试。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailKind {
    /// 超时/占用/网络抖动，可重试。
    Retryable,
    /// 目标不存在、权限、非法路径，重试无意义。
    Fatal,
}

#[derive(Debug)]
pub struct ItemError {
    pub code: &'static str,
    pub kind: FailKind,
    pub message: String,
    /// 已经落盘但需要用户检查的实际目标，避免错误事件仍指向旧计划路径。
    pub target: Option<String>,
}

impl ItemError {
    fn io(e: std::io::Error, context: &str) -> Self {
        Self {
            code: io_code(&e),
            kind: classify_io(&e),
            message: format!("{context}: {e}"),
            target: None,
        }
    }

    fn retryable(code: &'static str, msg: impl Into<String>) -> Self {
        Self {
            code,
            kind: FailKind::Retryable,
            message: msg.into(),
            target: None,
        }
    }
    fn fatal(code: &'static str, msg: impl Into<String>) -> Self {
        Self {
            code,
            kind: FailKind::Fatal,
            message: msg.into(),
            target: None,
        }
    }
}

fn classify_io(e: &std::io::Error) -> FailKind {
    use std::io::ErrorKind::*;
    match e.kind() {
        NotFound | PermissionDenied | InvalidInput | InvalidData | AlreadyExists => FailKind::Fatal,
        _ => FailKind::Retryable,
    }
}

fn io_code(e: &std::io::Error) -> &'static str {
    use std::io::ErrorKind::*;
    match e.kind() {
        NotFound => "not_found",
        PermissionDenied => "permission_denied",
        InvalidInput => "invalid_path",
        InvalidData => "invalid_data",
        AlreadyExists => "target_exists",
        TimedOut => "io_timeout",
        WouldBlock | Interrupted => "io_busy",
        _ => "io_error",
    }
}

/// 执行整个计划。
pub fn apply(
    plan: &PlanFile,
    opts: &ApplyOptions,
    _index: Option<&Index>,
    progress_path: Option<&Path>,
    cancel: &AtomicBool,
    observer: &dyn ApplyObserver,
    on_progress: impl Fn(Progress),
) -> Result<ApplyStats> {
    let started = Instant::now();
    let total = plan.items.len() as u64;
    let bytes_total: u64 = plan.items.iter().map(|i| i.bytes).sum();
    let digest = plan_digest(plan);

    // 计划过期校验：配置哈希对不上，说明计划是按另一套规则生成的。
    // docs/06 §7 承诺过这件事，之前的实现只把字段读进来就丢掉。
    if let Some(expected) = opts.config_digest.as_deref() {
        if !plan.config_digest.is_empty() && expected != plan.config_digest {
            return Err(crate::error::Error::Config(
                crate::config::ConfigError::PlanOutdated,
            ));
        }
    }

    let mut resume = progress_path
        .and_then(ProgressFile::load)
        .filter(|p| p.plan_digest == digest)
        .unwrap_or_default();
    if resume.v == 0 {
        resume.v = 1;
        resume.plan_digest = digest.clone();
    }
    let already_done = resume.validated_ids(plan);

    if !plan.source_digest.is_empty() {
        if let Some(current) = current_source_digest(&plan.items, &already_done) {
            if current != plan.source_digest {
                observer.warning(
                    "source_changed",
                    "源文件在扫描后已变化或缺失；将按原计划继续，请核对执行结果",
                );
            }
        }
    }

    // 只排队未完成的项。
    let queue: Vec<&PlanFileItem> = plan
        .items
        .iter()
        .filter(|i| !already_done.contains(&i.id))
        .collect();

    // 每项重写完整快照会导致 O(n²) 写入，尤其拖慢挂载盘。
    // 同一时刻只有收集结果的线程写日志，取消时也必须等它合并完全部已返回的结果。
    let writable = progress_path.filter(|path| {
        !opts.dry_run
            && !cancel.load(Ordering::Relaxed)
            && (!queue.is_empty() || path.with_extension("progress.journal").is_file())
    });
    let mut journal = writable.and_then(|path| match resume.begin_journal(path) {
        Ok(file) => Some(file),
        Err(e) => {
            observer.warning(
                "progress_save_failed",
                &format!("无法追加进度日志，改用逐项快照: {e}"),
            );
            None
        }
    });

    let next = AtomicUsize::new(0);
    let (tx, rx) = std::sync::mpsc::channel::<(ItemOutcome, &str)>();
    let threads = opts.concurrency.max(1).min(queue.len().max(1));

    // 计数器全部在接收侧累加，避免跨线程共享状态。
    let mut done = already_done.len() as u64;
    let mut bytes_done: u64 = plan
        .items
        .iter()
        .filter(|i| already_done.contains(&i.id))
        .map(|i| i.bytes)
        .sum();
    let mut failed_count = 0u64;
    let mut retries_total = 0u64;
    let mut skipped_count = 0u64;
    // ok 只统计这次真正执行的项。把续跑跳过项算进 ok 会让「本次成功 N 个」虚高。
    let mut ok_count = 0u64;
    let resumed_count = already_done.len() as u64;

    std::thread::scope(|scope| {
        for _ in 0..threads {
            let tx = tx.clone();
            let queue = &queue;
            let next = &next;
            scope.spawn(move || loop {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= queue.len() {
                    break;
                }
                let item = queue[i];

                let o = if item.skip || item.action.eq_ignore_ascii_case("skip") {
                    ItemOutcome {
                        id: item.id,
                        status: ItemStatus::Skipped,
                        source: item.source.clone(),
                        target: item.target.clone(),
                        bytes: item.bytes,
                        duration_ms: 0,
                        error_code: Some("user_skipped".into()),
                        retries: 0,
                    }
                } else {
                    run_item(item, opts, cancel, observer)
                };

                if tx.send((o, &item.target)).is_err() {
                    break;
                }
            });
        }
        drop(tx);

        // 主线程边收边回调，进度是实时的。
        for (o, planned_target) in rx {
            match o.status {
                ItemStatus::Ok => {
                    ok_count += 1;
                    done += 1;
                    bytes_done += o.bytes;
                }
                ItemStatus::Skipped => {
                    skipped_count += 1;
                    done += 1;
                }
                ItemStatus::Failed | ItemStatus::VerifiedFailed => {
                    // 取消不是「这一项失败」，它只是还没做；记进 failed 会让续跑跳过它。
                    if o.error_code.as_deref() != Some("cancelled") {
                        failed_count += 1;
                    }
                }
            }
            retries_total += o.retries as u64;

            if let Some(pp) = writable {
                if o.status != ItemStatus::Skipped && o.error_code.as_deref() != Some("cancelled") {
                    let ok = o.status == ItemStatus::Ok;
                    let update = ProgressUpdate {
                        id: o.id,
                        ok,
                        target: (ok && o.target != planned_target).then(|| o.target.clone()),
                    };
                    if let Some(file) = &mut journal {
                        if let Err(e) = update.encode().and_then(|line| file.write_all(&line)) {
                            observer.warning(
                                "progress_save_failed",
                                &format!("追加日志失败，改用逐项快照: {e}"),
                            );
                            journal = None;
                        }
                    }
                    resume.record(update);
                    if journal.is_none() {
                        if let Err(e) = resume.checkpoint(pp) {
                            observer.warning("progress_save_failed", &format!("进度保存失败: {e}"));
                        }
                    }
                }
            }

            observer.item(o.clone());

            let elapsed = started.elapsed().as_secs_f64().max(1e-6);
            let rate = done as f64 / elapsed;
            let eta = if rate > 0.1 {
                Some(((total.saturating_sub(done)) as f64 / rate).ceil() as u64)
            } else {
                None
            };
            on_progress(Progress {
                done,
                total,
                bytes_done,
                bytes_total,
                files_per_sec: rate,
                eta_sec: eta,
            });
        }
    });

    if let (Some(pp), Some(file)) = (writable, journal) {
        drop(file);
        // 快照替换失败时保留日志，下一次仍能从上轮快照和日志恢复。
        match resume.checkpoint(pp) {
            Ok(()) => {
                let _ = fs::remove_file(pp.with_extension("progress.journal"));
            }
            Err(e) => observer.warning("progress_save_failed", &format!("进度合并失败: {e}")),
        }
    }

    Ok(ApplyStats {
        ok: ok_count,
        skipped: skipped_count,
        failed: failed_count,
        bytes: bytes_done,
        duration_ms: started.elapsed().as_millis() as u64,
        retries: retries_total,
        resumed: resumed_count,
    })
}

fn run_item(
    item: &PlanFileItem,
    opts: &ApplyOptions,
    cancel: &AtomicBool,
    observer: &dyn ApplyObserver,
) -> ItemOutcome {
    let t0 = Instant::now();
    let mut attempt = 0u32;
    let mut last_err: Option<ItemError>;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return ItemOutcome {
                id: item.id,
                status: ItemStatus::Failed,
                source: item.source.clone(),
                target: item.target.clone(),
                bytes: item.bytes,
                duration_ms: t0.elapsed().as_millis() as u64,
                error_code: Some("cancelled".into()),
                retries: attempt,
            };
        }

        match try_once(item, opts) {
            Ok(final_target) => {
                return ItemOutcome {
                    id: item.id,
                    status: ItemStatus::Ok,
                    source: item.source.clone(),
                    target: final_target,
                    bytes: item.bytes,
                    duration_ms: t0.elapsed().as_millis() as u64,
                    error_code: None,
                    retries: attempt,
                };
            }
            Err(e) => {
                let fatal = e.kind == FailKind::Fatal || e.code == "src_missing";
                last_err = Some(ItemError {
                    code: e.code,
                    kind: e.kind,
                    message: e.message.clone(),
                    target: e.target.clone(),
                });
                if fatal || attempt + 1 >= opts.max_attempts {
                    break;
                }
                attempt += 1;
                // 指数退避，带上限。
                let delay = (opts.base_delay_ms * 2u64.saturating_pow(attempt.saturating_sub(1)))
                    .min(opts.max_delay_ms);
                observer.retry(item.id, attempt, e.code, delay);
                std::thread::sleep(Duration::from_millis(delay));
            }
        }
    }

    let e = last_err.unwrap_or(ItemError {
        code: "unknown",
        kind: FailKind::Fatal,
        message: String::new(),
        target: None,
    });
    ItemOutcome {
        id: item.id,
        status: if e.code == "verify_failed" {
            ItemStatus::VerifiedFailed
        } else {
            ItemStatus::Failed
        },
        source: item.source.clone(),
        target: e.target.unwrap_or_else(|| item.target.clone()),
        bytes: item.bytes,
        duration_ms: t0.elapsed().as_millis() as u64,
        error_code: Some(e.code.to_string()),
        retries: attempt,
    }
}

/// 执行一次。成功返回最终目标路径（可能因为重名被改过）。
fn try_once(item: &PlanFileItem, opts: &ApplyOptions) -> std::result::Result<String, ItemError> {
    let src = Path::new(&item.source);
    let mut dst = PathBuf::from(&item.target);

    if !src.exists() {
        return Err(ItemError::fatal(
            "src_missing",
            format!("源文件不存在: {}", item.source),
        ));
    }

    let same_name = effective_same_name(item, opts);
    let occupied = dst
        .try_exists()
        .map_err(|e| ItemError::io(e, "检查目标失败"))?;
    // 必须早于移入隔离区和创建占位。否则源文件也会被移走，后面的复制只会读到空占位。
    // 某些云盘没有稳定的文件 ID，因此先比规范路径；覆盖时再检查硬链接别名。
    if occupied
        && (src == dst
            || crate::config::path_key(src) == crate::config::path_key(&dst)
            || (same_name == SameName::Overwrite
                && same_file::is_same_file(src, &dst)
                    .map_err(|e| ItemError::io(e, "检查文件身份失败"))?))
    {
        return Err(ItemError::fatal(
            "same_file",
            "源与目标指向同一文件，已拒绝操作",
        ));
    }
    if occupied && same_name == SameName::Skip {
        return Err(ItemError::fatal("target_exists", "目标已存在，按策略跳过"));
    }

    // 干跑必须在任何落盘动作之前返回。
    if opts.dry_run {
        let planned = if occupied && same_name == SameName::AutoRename {
            unique_path(&dst)
        } else {
            dst
        };
        return Ok(planned.display().to_string());
    }

    let mode = effective_mode(item, opts);

    if occupied && same_name == SameName::Overwrite {
        if let Some(trash) = &opts.trash_dir {
            move_to_trash(&dst, trash, opts.retain_days).map_err(|e| ItemError {
                code: io_code(&e),
                kind: classify_io(&e),
                message: format!("移入隔离区失败 {}: {e}", dst.display()),
                target: None,
            })?;
        } else if mode == Mode::Copy {
            return Err(ItemError::fatal(
                "trash_disabled",
                "覆盖需要开启隔离区，当前 trash.enabled=false",
            ));
        }
    }

    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| ItemError {
            code: io_code(&e),
            kind: classify_io(&e),
            message: format!("创建目录失败 {}: {e}", parent.display()),
            target: None,
        })?;
    }

    // move + overwrite 且明确关闭隔离区时，按配置直接替换，不能悄悄改成自动改名。
    let replace_existing = same_name == SameName::Overwrite
        && mode == Mode::Move
        && opts.trash_dir.is_none()
        && occupied;
    if !replace_existing {
        dst = claim_target(&dst, same_name).map_err(|e| ItemError {
            code: io_code(&e),
            kind: classify_io(&e),
            message: format!("创建目标失败 {}: {e}", dst.display()),
            target: None,
        })?;
    }

    let result = match mode {
        Mode::Copy => copy_into(src, &dst)
            .map(|_| false)
            .map_err(|e| ItemError::io(e, "复制失败")),
        Mode::Move => move_into_with_kind(
            src,
            &dst,
            crate::driver::probe(&dst.to_string_lossy()).kind,
            Some((item.bytes, opts)),
        ),
    };

    match result {
        // 跨卷已在删源前完成校验，重复校验既浪费云盘流量，也失去了对照源。
        Ok(true) => return Ok(dst.display().to_string()),
        Ok(false) => {}
        Err(e) => return Err(cleanup_failed_transfer(src, &dst, replace_existing, e)),
    }

    let verify_result = match opts.verify {
        VerifyMode::None => Ok(()),
        VerifyMode::Header => verify_header_after(mode, src, &dst, opts.sample_bytes),
        VerifyMode::Full => verify_full_after(mode, src, &dst, item.bytes),
    };

    if let Err(msg) = verify_result {
        if mode == Mode::Copy && src.is_file() {
            if let Err(e) = fs::remove_file(&dst) {
                return Err(ItemError {
                    code: "verify_cleanup_failed",
                    kind: FailKind::Fatal,
                    message: format!("校验失败后清理目标失败: {e}"),
                    target: Some(dst.display().to_string()),
                });
            }
            return Err(ItemError::retryable("verify_failed", msg));
        }
        // 同卷移动或复制中途源消失，目标可能是唯一副本，绝不能为了重试而删除。
        return Err(ItemError {
            code: "verify_failed",
            kind: FailKind::Fatal,
            message: msg,
            target: Some(dst.display().to_string()),
        });
    }

    Ok(dst.display().to_string())
}

/// 实际执行模式。计划项自己声明了 action 就按它走，没声明才用配置。
fn effective_mode(item: &PlanFileItem, opts: &ApplyOptions) -> Mode {
    match item.action.to_ascii_lowercase().as_str() {
        "copy" => Mode::Copy,
        "move" => Mode::Move,
        _ => opts.mode,
    }
}

fn effective_same_name(item: &PlanFileItem, opts: &ApplyOptions) -> SameName {
    item.on_same_name.unwrap_or(opts.on_same_name)
}

/// 原子占位：把目标名先建成空文件，占住目录项后再写内容。
///
/// 这是并发同名问题的唯一可靠解法。`exists()` + `rename` / `File::create` 的组合
/// 在多个线程同时处理同名照片时一定会互相覆盖（Windows rename 语义是替换）。
pub(crate) fn claim_target(preferred: &Path, policy: SameName) -> std::io::Result<PathBuf> {
    let parent = preferred.parent().unwrap_or(Path::new("."));
    let name = preferred
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };

    // 只有 AutoRename 可以顺延；Skip 与 Overwrite 遇到占用都必须显式处理。
    let max_suffix = if policy == SameName::AutoRename {
        9999u32
    } else {
        0
    };
    for n in 0..=max_suffix {
        let cand = if n == 0 {
            preferred.to_path_buf()
        } else {
            parent.join(format!("{stem} ({n}){ext}"))
        };
        // AutoRename 未抢到名字才换下一个；其他策略把占用错误交给调用方。
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&cand)
        {
            Ok(_) => return Ok(cand),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!("找不到可用的目标名: {}", preferred.display()),
    ))
}

/// 写入已经由 `claim_target` 建好的空文件。
fn copy_into(src: &Path, dst: &Path) -> std::io::Result<u64> {
    let mut r = fs::File::open(src)?;
    let mut w = fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(dst)?;
    let copied = std::io::copy(&mut r, &mut w)?;
    w.flush()?;
    w.sync_all()?;
    Ok(copied)
}

/// 移动或回滚时，云盘可能已完成删源，随后才报告连接中断。
/// 只有确认源仍是文件，才能清理由本次占位创建的目标。
fn cleanup_failed_transfer(
    src: &Path,
    dst: &Path,
    replace_existing: bool,
    mut error: ItemError,
) -> ItemError {
    if !src.is_file() {
        error.kind = FailKind::Fatal;
        error.message = format!(
            "{}；无法确认源文件，已保留目标，请核查 {}",
            error.message,
            dst.display()
        );
        error.target = Some(dst.display().to_string());
    } else if !replace_existing {
        if let Err(err) = fs::remove_file(dst) {
            if err.kind() != std::io::ErrorKind::NotFound {
                error = ItemError::fatal(
                    "cleanup_failed",
                    format!("清理目标 {} 失败: {err}", dst.display()),
                );
                error.target = Some(dst.display().to_string());
            }
        }
    }
    error
}

/// 隔离、恢复和改名共用此入口；只有本地同卷可以依赖文件系统原子改名。
pub(crate) fn move_into(src: &Path, dst: &Path) -> std::io::Result<()> {
    let kind = crate::driver::probe(&dst.to_string_lossy()).kind;
    move_into_with_kind(src, dst, kind, None)
        .map(|_| ())
        .map_err(|e| {
            let err = cleanup_failed_transfer(src, dst, false, e);
            if err.target.is_some() {
                std::io::Error::new(std::io::ErrorKind::InvalidData, err.message)
            } else {
                std::io::Error::other(err.message)
            }
        })
}

/// 返回 true 表示已在删源前比对过目标。只有本地改名沿用事后校验。
fn move_into_with_kind(
    src: &Path,
    dst: &Path,
    kind: crate::driver::DriverKind,
    plan: Option<(u64, &ApplyOptions)>,
) -> std::result::Result<bool, ItemError> {
    // CloudDrive 会接受“替换空占位”的 rename，却留下 0 字节目标并删除源。
    if kind != crate::driver::DriverKind::CloudMount {
        match fs::rename(src, dst) {
            Ok(()) => return Ok(false),
            Err(e) => {
                let cross_volume = (cfg!(windows) && e.raw_os_error() == Some(17))
                    || e.kind() == std::io::ErrorKind::CrossesDevices;
                if !cross_volume {
                    return Err(ItemError::io(e, "移动失败"));
                }
            }
        }
    }

    let (expected, verify, sample) = match plan {
        Some((bytes, opts)) => (bytes, opts.verify, opts.sample_bytes),
        None => (
            fs::metadata(src)
                .map_err(|e| ItemError::io(e, "读取源文件大小失败"))?
                .len(),
            VerifyMode::Header,
            65_536,
        ),
    };
    let copied = copy_into(src, dst).map_err(|e| ItemError::io(e, "移动时复制失败"))?;
    // 即使关闭内容校验也不能把短读、空占位或截断写入当作可删源的依据。
    let src_len = fs::metadata(src)
        .map_err(|e| ItemError::io(e, "复核源文件失败"))?
        .len();
    let dst_len = fs::metadata(dst)
        .map_err(|e| ItemError::io(e, "复核目标文件失败"))?
        .len();
    if copied != expected || src_len != copied || dst_len != copied {
        return Err(ItemError::retryable(
            "verify_failed",
            format!(
                "移动时大小不一致: 计划 {expected}，源 {src_len}，复制 {copied}，目标 {dst_len}"
            ),
        ));
    }
    match verify {
        VerifyMode::None => Ok(()),
        VerifyMode::Header => verify_header_after(Mode::Copy, src, dst, sample),
        VerifyMode::Full => verify_full_after(Mode::Copy, src, dst, expected),
    }
    .map_err(|msg| ItemError::retryable("verify_failed", msg))?;
    fs::remove_file(src).map_err(|e| ItemError::io(e, "删除已校验的源文件失败"))?;
    Ok(true)
}

/// 文件的 blake3。
fn hash_file(p: &Path) -> std::io::Result<blake3::Hash> {
    let mut f = fs::File::open(p)?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut h = blake3::Hasher::new();
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize())
}

/// 找不冲突的路径：`a.jpg` → `a (1).jpg`。
pub fn unique_path(p: &Path) -> PathBuf {
    if !p.exists() {
        return p.to_path_buf();
    }
    let parent = p.parent().unwrap_or(Path::new("."));
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    for n in 1..=9999u32 {
        let cand = parent.join(format!("{stem} ({n}){ext}"));
        if !cand.exists() {
            return cand;
        }
    }
    parent.join(format!("{stem} (overflow){ext}"))
}

/// 写盘后的 header 校验。
///
/// move 模式下源已经没了，只能校验「目标可读且读到了应有的头块」。
/// 之前的实现用 `read_exact` 读 4096 字节，任何小于 4 KiB 的照片都会被判失败，
/// 而它明明已经完整移过去了 —— 这是默认配置下最常见的假失败。
fn verify_header_after(
    mode: Mode,
    src: &Path,
    dst: &Path,
    sample: u64,
) -> std::result::Result<(), String> {
    if mode == Mode::Move {
        let head = read_head(dst, sample)?;
        if head.is_empty() && fs::metadata(dst).map(|m| m.len() > 0).unwrap_or(false) {
            return Err("目标为空".into());
        }
        return Ok(());
    }

    let a = read_head(src, sample)?;
    let b = read_head(dst, sample)?;
    if a != b {
        return Err("头块内容不一致".into());
    }
    Ok(())
}

/// 写盘后的全量校验。
///
/// copy 模式源还在，直接比两边 blake3；move 模式源已消失，比大小并读一遍
/// 目标确保没有坏块。之前算了哈希却从没比较过，「full」名不副实。
fn verify_full_after(
    mode: Mode,
    src: &Path,
    dst: &Path,
    expected: u64,
) -> std::result::Result<(), String> {
    let actual = fs::metadata(dst)
        .map(|m| m.len())
        .map_err(|e| e.to_string())?;
    if actual != expected {
        return Err(format!("大小不一致: 期望 {expected}, 实际 {actual}"));
    }

    if mode == Mode::Copy {
        let a = hash_file(src).map_err(|e| format!("源哈希失败: {e}"))?;
        let b = hash_file(dst).map_err(|e| format!("目标哈希失败: {e}"))?;
        if a != b {
            return Err("全量哈希不一致".into());
        }
        return Ok(());
    }

    // move：源已不在，读一遍目标确保内容可读完整。
    hash_file(dst).map_err(|e| format!("目标读取失败: {e}"))?;
    Ok(())
}

fn read_head(p: &Path, n: u64) -> std::result::Result<Vec<u8>, String> {
    // 配置来自用户，不钳制会让 sample_bytes=4e9 直接 OOM。
    let n = n.clamp(4096, 8 * 1024 * 1024);
    let mut f = fs::File::open(p).map_err(|e| format!("打开失败: {e}"))?;
    let mut buf = vec![0u8; n as usize];
    let mut got = 0usize;
    while got < buf.len() {
        match f.read(&mut buf[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) => return Err(format!("读取失败: {e}")),
        }
    }
    buf.truncate(got);
    Ok(buf)
}

/// 移入隔离区。
///
/// 必须走 `trash::put`：只有它会写 manifest 与 `expires_at`。旧的私有实现
/// 不写 manifest，文件在 `trash list` 看不见、`restore` 找不到、`expire` 也
/// 永远清不掉，等于永久占用云盘空间。
pub fn move_to_trash(path: &Path, trash_root: &Path, retain_days: u32) -> std::io::Result<PathBuf> {
    crate::trash::put(path, trash_root, retain_days)
        .map(|e| PathBuf::from(e.stored))
        .map_err(|e| std::io::Error::other(format!("隔离区写入失败: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// 测试用的观察器：并发回调在多个线程里跑，收集必须加锁。
    #[derive(Default)]
    struct VecSink {
        items: std::sync::Mutex<Vec<ItemOutcome>>,
        warnings: std::sync::Mutex<Vec<String>>,
    }

    impl VecSink {
        fn take(&self) -> Vec<ItemOutcome> {
            std::mem::take(&mut self.items.lock().unwrap())
        }
        fn len(&self) -> usize {
            self.items.lock().unwrap().len()
        }
        fn warnings(&self) -> Vec<String> {
            self.warnings.lock().unwrap().clone()
        }
    }

    impl ApplyObserver for VecSink {
        fn item(&self, o: ItemOutcome) {
            self.items.lock().unwrap().push(o);
        }
        fn warning(&self, code: &str, _message: &str) {
            self.warnings.lock().unwrap().push(code.to_string());
        }
    }

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn write(p: &Path, data: &[u8]) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, data).unwrap();
    }

    fn item(id: u64, src: &Path, dst: &Path, bytes: u64) -> PlanFileItem {
        PlanFileItem {
            id,
            source: src.display().to_string(),
            target: dst.display().to_string(),
            bytes,
            action: "move".into(),
            mtime: None,
            on_same_name: None,
            reason: "test".into(),
            skip: false,
            place: None,
        }
    }

    #[test]
    fn unique_path_appends_counter() {
        let d = tmp();
        let p = d.path().join("a.jpg");
        write(&p, b"x");
        let u = unique_path(&p);
        assert_eq!(u.file_name().unwrap().to_str().unwrap(), "a (1).jpg");
    }

    #[test]
    fn unique_path_handles_no_extension() {
        let d = tmp();
        let p = d.path().join("noext");
        write(&p, b"x");
        let u = unique_path(&p);
        assert_eq!(u.file_name().unwrap().to_str().unwrap(), "noext (1)");
    }

    #[test]
    fn unique_path_skips_until_free() {
        let d = tmp();
        write(&d.path().join("a.jpg"), b"x");
        write(&d.path().join("a (1).jpg"), b"x");
        let u = unique_path(&d.path().join("a.jpg"));
        assert_eq!(u.file_name().unwrap().to_str().unwrap(), "a (2).jpg");
    }

    #[test]
    fn apply_copies_and_verifies() {
        let d = tmp();
        let src = d.path().join("in/a.jpg");
        let dst = d.path().join("out/a.jpg");
        write(&src, b"hello world");

        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![PlanFileItem {
                id: 1,
                source: src.display().to_string(),
                target: dst.display().to_string(),
                bytes: 11,
                action: "copy".into(),
                mtime: None,
                on_same_name: None,
                reason: "t".into(),
                skip: false,
                place: None,
            }],
        };

        let opts = ApplyOptions {
            mode: Mode::Copy,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let sink = VecSink::default();
        let stats = apply(&plan, &opts, None, None, &cancel, &sink, |_| {}).unwrap();

        assert_eq!(stats.ok, 1);
        assert_eq!(stats.failed, 0);
        assert!(dst.exists());
        assert!(src.exists(), "copy 模式源文件应保留");
        assert_eq!(fs::read(&dst).unwrap(), b"hello world");
    }

    #[test]
    fn apply_move_removes_source() {
        let d = tmp();
        let src = d.path().join("in/a.jpg");
        let dst = d.path().join("out/a.jpg");
        write(&src, b"data");

        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![item(1, &src, &dst, 4)],
        };
        let opts = ApplyOptions {
            mode: Mode::Move,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        apply(&plan, &opts, None, None, &cancel, &(), |_| {}).unwrap();

        assert!(dst.exists());
        assert!(!src.exists());
        assert_eq!(
            fs::read(&dst).unwrap(),
            b"data",
            "占位文件必须被真正的内容替换"
        );
    }

    #[test]
    fn cloud_mount_move_copies_content_before_removing_source() {
        let d = tmp();
        let src = d.path().join("in/photo.jpg");
        let dst = d.path().join("out/photo.jpg");
        write(&src, b"complete-content");
        write(&dst, b"");

        move_into_with_kind(&src, &dst, crate::driver::DriverKind::CloudMount, None).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), b"complete-content");
        assert!(!src.exists());
    }

    #[test]
    fn apply_reports_missing_source_as_failure() {
        let d = tmp();
        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![item(
                1,
                &d.path().join("nope.jpg"),
                &d.path().join("o.jpg"),
                1,
            )],
        };
        let opts = ApplyOptions::default();
        let cancel = AtomicBool::new(false);
        let sink = VecSink::default();
        let stats = apply(&plan, &opts, None, None, &cancel, &sink, |_| {}).unwrap();

        assert_eq!(stats.failed, 1);
        let outs = sink.take();
        assert_eq!(outs[0].error_code.as_deref(), Some("src_missing"));
        // 致命错误不应重试
        assert_eq!(outs[0].retries, 0);
    }

    #[test]
    fn auto_rename_avoids_overwrite() {
        let d = tmp();
        let src = d.path().join("in/a.jpg");
        let dst = d.path().join("out/a.jpg");
        write(&src, b"new");
        write(&dst, b"old");

        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![PlanFileItem {
                id: 1,
                source: src.display().to_string(),
                target: dst.display().to_string(),
                bytes: 3,
                action: "copy".into(),
                mtime: None,
                on_same_name: None,
                reason: "t".into(),
                skip: false,
                place: None,
            }],
        };
        let opts = ApplyOptions {
            mode: Mode::Copy,
            on_same_name: SameName::AutoRename,
            verify: VerifyMode::None,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let sink = VecSink::default();
        apply(&plan, &opts, None, None, &cancel, &sink, |_| {}).unwrap();

        let outs = sink.take();
        assert_eq!(outs[0].status, ItemStatus::Ok);
        assert!(outs[0].target.ends_with("a (1).jpg"));
        assert_eq!(fs::read(&dst).unwrap(), b"old", "原文件不应被覆盖");
    }

    #[test]
    fn skip_policy_fails_loudly() {
        let d = tmp();
        let src = d.path().join("in/a.jpg");
        let dst = d.path().join("out/a.jpg");
        write(&src, b"new");
        write(&dst, b"old");

        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![PlanFileItem {
                id: 1,
                source: src.display().to_string(),
                target: dst.display().to_string(),
                bytes: 3,
                action: "copy".into(),
                mtime: None,
                on_same_name: None,
                reason: "t".into(),
                skip: false,
                place: None,
            }],
        };
        let opts = ApplyOptions {
            mode: Mode::Copy,
            on_same_name: SameName::Skip,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let sink = VecSink::default();
        apply(&plan, &opts, None, None, &cancel, &sink, |_| {}).unwrap();

        let outs = sink.take();
        assert_eq!(outs[0].status, ItemStatus::Failed);
        assert_eq!(outs[0].error_code.as_deref(), Some("target_exists"));
    }

    #[test]
    fn skipped_items_are_counted_not_executed() {
        let d = tmp();
        let src = d.path().join("in/a.jpg");
        let dst = d.path().join("out/a.jpg");
        write(&src, b"data");

        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![PlanFileItem {
                id: 1,
                source: src.display().to_string(),
                target: dst.display().to_string(),
                bytes: 4,
                action: "move".into(),
                mtime: None,
                on_same_name: None,
                reason: "t".into(),
                skip: true,
                place: None,
            }],
        };
        let opts = ApplyOptions::default();
        let cancel = AtomicBool::new(false);
        let stats = apply(&plan, &opts, None, None, &cancel, &(), |_| {}).unwrap();

        assert_eq!(stats.skipped, 1);
        assert_eq!(stats.ok, 0);
        assert!(src.exists(), "被 skip 的项不应被移动");
        assert!(!dst.exists());
    }

    #[test]
    fn dry_run_does_not_touch_disk() {
        let d = tmp();
        let src = d.path().join("in/a.jpg");
        let dst = d.path().join("out/a.jpg");
        write(&src, b"data");

        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![item(1, &src, &dst, 4)],
        };
        let opts = ApplyOptions {
            dry_run: true,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        apply(&plan, &opts, None, None, &cancel, &(), |_| {}).unwrap();

        assert!(src.exists());
        assert!(!dst.exists());
    }

    #[test]
    fn resume_skips_completed_items() {
        let d = tmp();
        let a_src = d.path().join("in/a.jpg");
        let b_src = d.path().join("in/b.jpg");
        write(&a_src, b"aaa");
        write(&d.path().join("out/a.jpg"), b"aaa");
        write(&b_src, b"bbb");

        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![
                item(1, &a_src, &d.path().join("out/a.jpg"), 3),
                item(2, &b_src, &d.path().join("out/b.jpg"), 3),
            ],
        };

        let pp = d.path().join("plan.progress");
        let digest = plan_digest(&plan);
        ProgressFile {
            v: 1,
            plan_digest: digest,
            done: BTreeSet::from([1]),
            ..Default::default()
        }
        .save(&pp)
        .unwrap();

        let opts = ApplyOptions::default();
        let cancel = AtomicBool::new(false);
        let sink = VecSink::default();
        let stats = apply(&plan, &opts, None, Some(&pp), &cancel, &sink, |_| {}).unwrap();

        assert_eq!(sink.len(), 1, "只有未完成的项会再跑");
        let outs = sink.take();
        assert_eq!(outs[0].id, 2);
        assert_eq!(stats.ok, 1, "续跑跳过的不算本次成功");
        assert_eq!(stats.resumed, 1);
        assert!(a_src.exists(), "已完成的项不应被再次移动");
        assert_eq!(fs::read(d.path().join("out/a.jpg")).unwrap(), b"aaa");
    }

    #[test]
    fn progress_file_with_wrong_digest_is_ignored() {
        let d = tmp();
        let src = d.path().join("in/a.jpg");
        write(&src, b"aaa");
        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![item(1, &src, &d.path().join("out/a.jpg"), 3)],
        };

        let pp = d.path().join("plan.progress");
        ProgressFile {
            v: 1,
            plan_digest: "blake3:deadbeef".into(),
            done: BTreeSet::from([1]),
            ..Default::default()
        }
        .save(&pp)
        .unwrap();

        let cancel = AtomicBool::new(false);
        let sink = VecSink::default();
        apply(
            &PlanFile { ..plan },
            &ApplyOptions::default(),
            None,
            Some(&pp),
            &cancel,
            &sink,
            |_| {},
        )
        .unwrap();

        assert_eq!(sink.len(), 1, "digest 不匹配应从头执行");
    }

    #[test]
    fn cancel_stops_processing() {
        let d = tmp();
        let mut items = Vec::new();
        for n in 0..50 {
            let s = d.path().join(format!("in/{n}.jpg"));
            write(&s, b"x");
            items.push(item(
                n as u64 + 1,
                &s,
                &d.path().join(format!("out/{n}.jpg")),
                1,
            ));
        }
        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items,
        };

        let cancel = AtomicBool::new(true); // 一开始就取消
        let stats = apply(
            &plan,
            &ApplyOptions::default(),
            None,
            None,
            &cancel,
            &(),
            |_| {},
        )
        .unwrap();
        assert_eq!(stats.ok, 0);
    }

    #[test]
    fn move_to_trash_preserves_name() {
        let d = tmp();
        let f = d.path().join("victim.jpg");
        write(&f, b"zzz");
        let trash = d.path().join("trash");

        let moved = move_to_trash(&f, &trash, 30).unwrap();
        assert!(!f.exists());
        assert!(moved.exists());
        assert!(moved.starts_with(&trash));
        assert!(moved
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .contains("victim.jpg"));
        let m = crate::trash::TrashManifest::load(&trash).unwrap();
        assert_eq!(m.entries.len(), 1, "覆盖进隔离区必须写 manifest");
        assert_eq!(m.entries[0].original, f.display().to_string());
    }

    #[test]
    fn verify_header_detects_corruption() {
        let d = tmp();
        let a = d.path().join("a.bin");
        let b = d.path().join("b.bin");
        write(&a, b"AAAA");
        write(&b, b"BBBB");
        assert!(verify_header_after(Mode::Copy, &a, &b, 4096).is_err());

        write(&b, b"AAAA");
        assert!(verify_header_after(Mode::Copy, &a, &b, 4096).is_ok());
    }

    #[test]
    fn verify_header_accepts_tiny_file_in_move_mode() {
        let d = tmp();
        let dst = d.path().join("tiny.jpg");
        write(&dst, b"abcd");
        // move 之后源没了，4 字节的文件不该因为读不满 4096 被判失败。
        assert!(verify_header_after(Mode::Move, &d.path().join("gone.jpg"), &dst, 65536).is_ok());
    }

    #[test]
    fn verify_full_detects_same_size_corruption() {
        let d = tmp();
        let a = d.path().join("a.bin");
        let b = d.path().join("b.bin");
        write(&a, b"12345");
        write(&b, b"12345");
        assert!(verify_full_after(Mode::Copy, &a, &b, 5).is_ok());

        write(&b, b"54321");
        assert!(
            verify_full_after(Mode::Copy, &a, &b, 5).is_err(),
            "同尺寸不同内容必须被 full 校验拒绝"
        );
        assert!(verify_full_after(Mode::Move, &a, &b, 6).is_err());
    }

    #[test]
    fn concurrent_same_target_keeps_every_file() {
        let d = tmp();
        let out = d.path().join("out");
        let mut items = Vec::new();
        for n in 0..20u64 {
            let src = d.path().join(format!("in{n}/IMG_0001.JPG"));
            let body = format!("content-{n}").into_bytes();
            let bytes = body.len() as u64;
            write(&src, &body);
            items.push(item(n + 1, &src, &out.join("IMG_0001.JPG"), bytes));
        }
        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items,
        };
        let opts = ApplyOptions {
            concurrency: 8,
            mode: Mode::Copy,
            verify: VerifyMode::Full,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let sink = VecSink::default();
        let stats = apply(&plan, &opts, None, None, &cancel, &sink, |_| {}).unwrap();

        assert_eq!(stats.ok, 20, "每一项都必须成功");
        let mut seen = std::collections::HashSet::new();
        for e in fs::read_dir(&out).unwrap().flatten() {
            seen.insert(fs::read(e.path()).unwrap());
        }
        assert_eq!(seen.len(), 20, "20 份内容必须都还在，不能互相覆盖");
    }

    #[test]
    fn dry_run_with_overwrite_leaves_target_alone() {
        let d = tmp();
        let src = d.path().join("in/a.jpg");
        let dst = d.path().join("out/a.jpg");
        let trash = d.path().join("trash");
        write(&src, b"new");
        write(&dst, b"old");

        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![PlanFileItem {
                id: 1,
                source: src.display().to_string(),
                target: dst.display().to_string(),
                bytes: 3,
                action: "copy".into(),
                mtime: None,
                on_same_name: None,
                reason: "t".into(),
                skip: false,
                place: None,
            }],
        };
        let opts = ApplyOptions {
            mode: Mode::Copy,
            on_same_name: SameName::Overwrite,
            trash_dir: Some(trash.clone()),
            dry_run: true,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        apply(&plan, &opts, None, None, &cancel, &(), |_| {}).unwrap();

        assert_eq!(fs::read(&dst).unwrap(), b"old", "干跑不能移动目标");
        assert!(!trash.exists(), "干跑不能创建隔离区目录");
        assert!(src.exists());
    }

    #[test]
    fn overwrite_copy_puts_old_target_in_trash_with_manifest() {
        let d = tmp();
        let src = d.path().join("in/a.jpg");
        let dst = d.path().join("out/a.jpg");
        let trash = d.path().join("trash");
        write(&src, b"new");
        write(&dst, b"old");

        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![PlanFileItem {
                id: 1,
                source: src.display().to_string(),
                target: dst.display().to_string(),
                bytes: 3,
                action: "copy".into(),
                mtime: None,
                on_same_name: None,
                reason: "t".into(),
                skip: false,
                place: None,
            }],
        };
        let opts = ApplyOptions {
            mode: Mode::Copy,
            on_same_name: SameName::Overwrite,
            trash_dir: Some(trash.clone()),
            retain_days: 7,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        apply(&plan, &opts, None, None, &cancel, &(), |_| {}).unwrap();

        assert_eq!(fs::read(&dst).unwrap(), b"new");
        let m = crate::trash::TrashManifest::load(&trash).unwrap();
        assert_eq!(m.entries.len(), 1);
        assert_eq!(m.entries[0].bytes, 3);
        assert!(m.entries[0].expires_at > chrono::Utc::now().timestamp());
    }

    #[test]
    fn plan_action_wins_over_config_mode() {
        let d = tmp();
        let src = d.path().join("in/a.jpg");
        let dst = d.path().join("out/a.jpg");
        write(&src, b"data");

        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![PlanFileItem {
                id: 1,
                source: src.display().to_string(),
                target: dst.display().to_string(),
                bytes: 4,
                action: "copy".into(),
                mtime: None,
                on_same_name: None,
                reason: "t".into(),
                skip: false,
                place: None,
            }],
        };
        let opts = ApplyOptions {
            mode: Mode::Move,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        apply(&plan, &opts, None, None, &cancel, &(), |_| {}).unwrap();

        assert!(src.exists(), "计划写的是 copy，源不能被删");
        assert!(dst.exists());
    }

    #[test]
    fn dry_run_does_not_write_progress() {
        let d = tmp();
        let src = d.path().join("in/a.jpg");
        write(&src, b"data");
        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![item(1, &src, &d.path().join("out/a.jpg"), 4)],
        };
        let pp = d.path().join("plan.progress");
        let opts = ApplyOptions {
            dry_run: true,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        apply(&plan, &opts, None, Some(&pp), &cancel, &(), |_| {}).unwrap();

        assert!(!pp.exists(), "干跑不能留下进度文件，否则真跑会被跳过");
    }

    #[test]
    fn resumed_items_are_not_counted_as_ok() {
        let d = tmp();
        let a_src = d.path().join("in/a.jpg");
        let b_src = d.path().join("in/b.jpg");
        write(&a_src, b"aaa");
        write(&d.path().join("out/a.jpg"), b"aaa");
        write(&b_src, b"bbb");
        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![
                item(1, &a_src, &d.path().join("out/a.jpg"), 3),
                item(2, &b_src, &d.path().join("out/b.jpg"), 3),
            ],
        };
        let pp = d.path().join("plan.progress");
        ProgressFile {
            v: 1,
            plan_digest: plan_digest(&plan),
            done: BTreeSet::from([1]),
            ..Default::default()
        }
        .save(&pp)
        .unwrap();
        let cancel = AtomicBool::new(false);
        let sink = VecSink::default();
        let stats = apply(
            &plan,
            &ApplyOptions::default(),
            None,
            Some(&pp),
            &cancel,
            &sink,
            |_| {},
        )
        .unwrap();
        assert_eq!(stats.ok, 1, "续跑跳过的不算本次成功");
        assert_eq!(stats.resumed, 1);
    }

    #[test]
    fn exponential_backoff_is_capped() {
        let o = ApplyOptions::default();
        let d1 = o.base_delay_ms * 2u64.pow(0);
        let d10 = (o.base_delay_ms * 2u64.pow(9)).min(o.max_delay_ms);
        assert!(d1 < d10);
        assert_eq!(d10, o.max_delay_ms);
    }

    #[test]
    fn copy_verify_failure_cleans_target_before_retry() {
        let d = tmp();
        let src = d.path().join("in/a.jpg");
        let dst = d.path().join("out/a.jpg");
        write(&src, b"abcdef");
        let mut entry = item(1, &src, &dst, 4);
        entry.action = "copy".into();
        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![entry],
        };
        let opts = ApplyOptions {
            mode: Mode::Copy,
            verify: VerifyMode::Full,
            max_attempts: 2,
            base_delay_ms: 1,
            max_delay_ms: 1,
            ..Default::default()
        };
        let sink = VecSink::default();
        let stats = apply(
            &plan,
            &opts,
            None,
            None,
            &AtomicBool::new(false),
            &sink,
            |_| {},
        )
        .unwrap();

        assert_eq!(stats.failed, 1);
        assert!(!dst.exists(), "失败重试不能留下目标副本");
        assert!(!d.path().join("out/a (1).jpg").exists());
        assert_eq!(fs::read(&src).unwrap(), b"abcdef");
        let outcomes = sink.take();
        assert_eq!(outcomes[0].status, ItemStatus::VerifiedFailed);
        assert_eq!(outcomes[0].error_code.as_deref(), Some("verify_failed"));
        assert_eq!(outcomes[0].retries, 1);
    }

    #[test]
    fn move_verify_failure_preserves_only_copy_and_reports_actual_path() {
        let d = tmp();
        let src = d.path().join("in/a.jpg");
        let dst = d.path().join("out/a.jpg");
        write(&src, b"abcdef");
        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![item(1, &src, &dst, 4)],
        };
        let opts = ApplyOptions {
            verify: VerifyMode::Full,
            max_attempts: 3,
            ..Default::default()
        };
        let sink = VecSink::default();
        let stats = apply(
            &plan,
            &opts,
            None,
            None,
            &AtomicBool::new(false),
            &sink,
            |_| {},
        )
        .unwrap();

        assert_eq!(stats.failed, 1);
        assert!(!src.exists());
        assert_eq!(fs::read(&dst).unwrap(), b"abcdef");
        let outcomes = sink.take();
        assert_eq!(outcomes[0].status, ItemStatus::VerifiedFailed);
        assert_eq!(outcomes[0].error_code.as_deref(), Some("verify_failed"));
        assert_eq!(outcomes[0].target, dst.display().to_string());
        assert_eq!(outcomes[0].retries, 0, "唯一副本不能盲目重试");
    }

    #[test]
    fn item_same_name_policy_does_not_leak_to_other_items() {
        let d = tmp();
        let a_src = d.path().join("in/a.jpg");
        let b_src = d.path().join("in/b.jpg");
        let a_dst = d.path().join("out/a.jpg");
        let b_dst = d.path().join("out/b.jpg");
        write(&a_src, b"new-a");
        write(&b_src, b"new-b");
        write(&a_dst, b"old-a");
        write(&b_dst, b"old-b");
        let mut a = item(1, &a_src, &a_dst, 5);
        a.action = "copy".into();
        a.on_same_name = Some(SameName::Overwrite);
        let mut b = item(2, &b_src, &b_dst, 5);
        b.action = "copy".into();
        b.on_same_name = Some(SameName::AutoRename);
        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![a, b],
        };
        let opts = ApplyOptions {
            mode: Mode::Copy,
            verify: VerifyMode::None,
            on_same_name: SameName::AutoRename,
            trash_dir: Some(d.path().join("trash")),
            ..Default::default()
        };
        let stats = apply(
            &plan,
            &opts,
            None,
            None,
            &AtomicBool::new(false),
            &VecSink::default(),
            |_| {},
        )
        .unwrap();

        assert_eq!(stats.ok, 2);
        assert_eq!(fs::read(&a_dst).unwrap(), b"new-a");
        assert_eq!(fs::read(&b_dst).unwrap(), b"old-b");
        assert_eq!(fs::read(d.path().join("out/b (1).jpg")).unwrap(), b"new-b");
    }

    #[test]
    fn move_overwrite_without_trash_replaces_instead_of_renaming() {
        let d = tmp();
        let src = d.path().join("in/a.jpg");
        let dst = d.path().join("out/a.jpg");
        write(&src, b"new");
        write(&dst, b"old");
        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![item(1, &src, &dst, 3)],
        };
        let opts = ApplyOptions {
            mode: Mode::Move,
            verify: VerifyMode::None,
            on_same_name: SameName::Overwrite,
            trash_dir: None,
            ..Default::default()
        };
        let stats = apply(
            &plan,
            &opts,
            None,
            None,
            &AtomicBool::new(false),
            &VecSink::default(),
            |_| {},
        )
        .unwrap();

        assert_eq!(stats.ok, 1);
        assert_eq!(fs::read(&dst).unwrap(), b"new");
        assert!(!d.path().join("out/a (1).jpg").exists());
        assert!(!src.exists());
    }

    #[test]
    fn changed_source_emits_protocol_warning() {
        let d = tmp();
        let src = d.path().join("in/a.jpg");
        let dst = d.path().join("out/a.jpg");
        write(&src, b"abcdef");
        let mtime = fs::metadata(&src)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let mut entry = item(1, &src, &dst, 6);
        entry.action = "copy".into();
        entry.mtime = Some(mtime);
        let mut plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![entry],
        };
        plan.source_digest =
            crate::scan::current_source_digest(&plan.items, &HashSet::new()).unwrap();
        write(&src, b"abcdefXYZ");
        let opts = ApplyOptions {
            mode: Mode::Copy,
            verify: VerifyMode::None,
            ..Default::default()
        };
        let sink = VecSink::default();
        let stats = apply(
            &plan,
            &opts,
            None,
            None,
            &AtomicBool::new(false),
            &sink,
            |_| {},
        )
        .unwrap();

        assert_eq!(stats.ok, 1);
        assert_eq!(sink.warnings(), vec!["source_changed".to_string()]);
    }

    #[test]
    fn resume_does_not_warn_for_sources_moved_by_previous_run() {
        let d = tmp();
        let src = d.path().join("in/a.jpg");
        let dst = d.path().join("out/a.jpg");
        write(&src, b"abcdef");
        let mtime = fs::metadata(&src)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let mut entry = item(1, &src, &dst, 6);
        entry.mtime = Some(mtime);
        let mut plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![entry],
        };
        plan.source_digest =
            crate::scan::current_source_digest(&plan.items, &HashSet::new()).unwrap();
        let progress = d.path().join("plan.progress");
        let opts = ApplyOptions {
            verify: VerifyMode::None,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        apply(
            &plan,
            &opts,
            None,
            Some(&progress),
            &cancel,
            &VecSink::default(),
            |_| {},
        )
        .unwrap();
        assert!(!src.exists());

        let sink = VecSink::default();
        let stats = apply(&plan, &opts, None, Some(&progress), &cancel, &sink, |_| {}).unwrap();
        assert_eq!(stats.resumed, 1);
        assert_eq!(stats.ok, 0);
        assert!(sink.warnings().is_empty(), "已完成项不应触发源变化误报");
    }

    #[test]
    fn move_failure_keeps_possible_only_copy_and_reports_its_path() {
        let d = tmp();
        let src = d.path().join("gone.jpg");
        let dst = d.path().join("stored.jpg");
        write(&dst, b"last-copy");
        let err = move_into(&src, &dst).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains(&dst.display().to_string()));
        assert_eq!(fs::read(&dst).unwrap(), b"last-copy");

        write(&src, b"source");
        let err = ItemError::retryable("verify_failed", "校验失败");
        let err = cleanup_failed_transfer(&src, &dst, false, err);
        assert_eq!(err.kind, FailKind::Retryable);
        assert!(!dst.exists());
        assert_eq!(fs::read(&src).unwrap(), b"source");
    }

    #[test]
    fn same_file_overwrite_never_touches_source_or_trash() {
        let d = tmp();
        let src = d.path().join("original.jpg");
        let trash = d.path().join("trash");
        write(&src, b"photo");
        fs::create_dir(d.path().join("sub")).unwrap();
        let alias = d.path().join("sub/../original.jpg");
        let link = d.path().join("link.jpg");
        fs::hard_link(&src, &link).unwrap();
        for dst in [&src, &alias, &link] {
            for action in ["copy", "move"] {
                let mut entry = item(1, &src, dst, 5);
                entry.action = action.to_owned();
                entry.on_same_name = Some(SameName::Overwrite);
                let opts = ApplyOptions {
                    trash_dir: Some(trash.clone()),
                    ..Default::default()
                };
                let err = try_once(&entry, &opts).unwrap_err();
                assert_eq!(err.code, "same_file");
                assert_eq!(err.kind, FailKind::Fatal);
                assert_eq!(fs::read(&src).unwrap(), b"photo");
                assert_eq!(fs::read(dst).unwrap(), b"photo");
                assert!(!trash.exists());
            }
        }
    }

    #[test]
    fn cloud_move_rejects_size_drift_before_deleting_source() {
        let d = tmp();
        let src = d.path().join("in/photo.jpg");
        let dst = d.path().join("out/photo.jpg");
        write(&src, b"photo");
        for verify in [VerifyMode::None, VerifyMode::Header, VerifyMode::Full] {
            write(&dst, b"");
            let opts = ApplyOptions {
                verify,
                ..Default::default()
            };
            let err = move_into_with_kind(
                &src,
                &dst,
                crate::driver::DriverKind::CloudMount,
                Some((6, &opts)),
            )
            .unwrap_err();
            assert_eq!(err.code, "verify_failed");
            assert_eq!(fs::read(&src).unwrap(), b"photo");
        }
    }

    #[test]
    fn resume_checks_actual_auto_renamed_output() {
        let d = tmp();
        let src = d.path().join("in/a.jpg");
        let dst = d.path().join("out/a.jpg");
        let actual = dst.with_file_name("a (1).jpg");
        let progress = d.path().join("plan.progress");
        write(&src, b"new");
        write(&dst, b"old");
        let mut entry = item(1, &src, &dst, 3);
        entry.action = "copy".into();
        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![entry],
        };
        let run = || {
            apply(
                &plan,
                &ApplyOptions::default(),
                None,
                Some(&progress),
                &AtomicBool::new(false),
                &(),
                |_| {},
            )
            .unwrap()
        };
        assert_eq!(run().ok, 1);
        assert_eq!(run().resumed, 1);
        assert_eq!(
            ProgressFile::load(&progress).unwrap().targets[&1],
            actual.display().to_string()
        );

        // 原来的同名文件也是 3 字节，若只检查计划路径就会把丢失的副本误报为已完成。
        fs::remove_file(&actual).unwrap();
        assert_eq!(run().ok, 1);
        assert_eq!(fs::read(&actual).unwrap(), b"new");
        write(&actual, b"x");
        assert_eq!(run().ok, 1);
        assert_eq!(fs::read(d.path().join("out/a (2).jpg")).unwrap(), b"new");
        assert_eq!(fs::read(&actual).unwrap(), b"x");
        assert_eq!(fs::read(&dst).unwrap(), b"old");
        assert!(!progress.with_extension("progress.journal").exists());
    }

    #[test]
    fn missing_legacy_move_target_is_not_reported_as_resumed() {
        let d = tmp();
        let src = d.path().join("in/a.jpg");
        let dst = d.path().join("out/a.jpg");
        let pp = d.path().join("plan.progress");
        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![item(1, &src, &dst, 3)],
        };
        let legacy = serde_json::json!({
            "v":1, "plan_digest":plan_digest(&plan), "done":[1], "failed":[], "updated_at":""
        });
        write(&pp, legacy.to_string().as_bytes());
        let stats = apply(
            &plan,
            &ApplyOptions::default(),
            None,
            Some(&pp),
            &AtomicBool::new(false),
            &(),
            |_| {},
        )
        .unwrap();
        assert_eq!(stats.resumed, 0);
        assert_eq!(stats.failed, 1);
        let snapshot = ProgressFile::load(&pp).unwrap();
        assert!(snapshot.done.is_empty());
        assert!(snapshot.failed.contains(&1));
    }

    #[test]
    fn journal_replays_only_complete_records_for_its_own_snapshot() {
        let d = tmp();
        let pp = d.path().join("plan.progress");
        let mut snapshot = ProgressFile {
            v: 1,
            plan_digest: "blake3:abc".into(),
            done: BTreeSet::from([1]),
            failed: BTreeSet::from([2]),
            ..Default::default()
        };
        {
            let mut journal = snapshot.begin_journal(&pp).unwrap();
            let update = ProgressUpdate {
                id: 2,
                ok: true,
                target: Some("自动改名.jpg".into()),
            };
            journal.write_all(&update.encode().unwrap()).unwrap();
            journal.write_all(b"{\"id\":3,\"target\":\"\xe8").unwrap();
        }
        let mut recovered = ProgressFile::load(&pp).unwrap();
        assert_eq!(recovered.done, BTreeSet::from([1, 2]));
        assert_eq!(recovered.targets[&2], "自动改名.jpg");
        assert!(recovered.failed.is_empty());

        // 第二次启动时先把旧日志合入快照，再替换日志；切换计划后绝不重放旧记录。
        drop(recovered.begin_journal(&pp).unwrap());
        assert_eq!(
            ProgressFile::load(&pp).unwrap().done,
            BTreeSet::from([1, 2])
        );
        snapshot.plan_digest = "blake3:other".into();
        snapshot.save(&pp).unwrap();
        assert_eq!(ProgressFile::load(&pp).unwrap().done, BTreeSet::from([1]));
    }

    #[test]
    fn blocked_journal_falls_back_to_snapshots_and_keeps_existing_file() {
        let d = tmp();
        let pp = d.path().join("plan.progress");
        let blocked = pp.with_extension("progress.journal");
        write(&blocked, b"existing unrelated contents");
        let src = d.path().join("a.jpg");
        let dst = d.path().join("b.jpg");
        write(&src, b"abc");
        let plan = PlanFile {
            v: 1,
            config_digest: String::new(),
            source_digest: String::new(),
            items: vec![item(1, &src, &dst, 3)],
        };
        let sink = VecSink::default();
        let stats = apply(
            &plan,
            &ApplyOptions::default(),
            None,
            Some(&pp),
            &AtomicBool::new(false),
            &sink,
            |_| {},
        )
        .unwrap();
        assert_eq!(stats.ok, 1);
        assert_eq!(sink.warnings(), ["progress_save_failed"]);
        assert_eq!(ProgressFile::load(&pp).unwrap().done, BTreeSet::from([1]));
        assert_eq!(fs::read(&blocked).unwrap(), b"existing unrelated contents");
    }
}
