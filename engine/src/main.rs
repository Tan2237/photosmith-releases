// SPDX-FileCopyrightText: 2026 TanYu
// SPDX-License-Identifier: AGPL-3.0-only

// release 构建不分配控制台：双击是原生窗口，不该先弹一个黑色命令窗。
// debug 构建保留控制台，方便 `cargo run` 直接看到日志。
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use clap::{Parser, Subcommand};

use photosmith::apply::{self, ApplyOptions};
use photosmith::config::Config;
use photosmith::dedupe::{self, DedupeOptions};
use photosmith::driver::{self, DriverKind};
use photosmith::error::Error;
use photosmith::event::{ConcurrencyPair, LogLevel};
use photosmith::exit::ExitCode as PsExit;
use photosmith::index::Index;
use photosmith::rename::{self, RenameOptions};
use photosmith::report;
use photosmith::scan::{self, PlanFile, ScanOptions};
use photosmith::trash;

mod desktop;
mod emit;

use emit::Emitter;

/// 全局取消标志。Ctrl-C 置位后 apply 停止派发新项并写完进度文件。
static CANCEL: AtomicBool = AtomicBool::new(false);

#[derive(Parser)]
#[command(name = "photosmith", version, about = "云盘挂载感知的照片整理引擎")]
struct Cli {
    /// 事件流输出到 stdout（NDJSON）。关闭则只输出人类可读信息。
    #[arg(long, global = true, default_value_t = true)]
    json: bool,

    /// 不给子命令时等同于 `serve`：用程序目录下的 `config.json` 启动界面。
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// 校验配置文件
    Check {
        #[arg(short, long)]
        config: PathBuf,
    },

    /// 探测路径的挂载类型与建议并发
    Detect {
        #[arg(short, long)]
        path: String,
    },

    /// 扫描源目录并生成计划
    Scan {
        #[arg(short, long)]
        config: PathBuf,
        /// 计划输出路径
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// 只打印摘要，不写计划文件
        #[arg(long)]
        dry_run: bool,
        /// 忽略既有索引，强制重读全部 EXIF
        #[arg(long)]
        no_index: bool,
        /// 跳过 EXIF 读取，只用文件时间
        #[arg(long)]
        no_exif: bool,
        /// EXIF 读取并发度（0 = 自动）
        #[arg(long, default_value_t = 0)]
        concurrency: usize,
    },

    /// 执行计划
    Apply {
        #[arg(short, long)]
        plan: PathBuf,
        #[arg(short, long)]
        config: Option<PathBuf>,
        /// 干跑：只算不改盘
        #[arg(long)]
        dry_run: bool,
        /// 从进度文件续跑（默认自动检测）
        #[arg(long, default_value_t = true)]
        resume: bool,
        /// 并发度（0 = 用配置值）
        #[arg(long, default_value_t = 0)]
        concurrency: usize,
    },

    /// 三级去重
    Dedupe {
        #[arg(short, long)]
        config: PathBuf,
        /// 最高执行到哪一级（1/2/3）
        #[arg(long, default_value_t = 3)]
        tier: u8,
        /// 只输出报告，不移动任何文件
        #[arg(long, default_value_t = true)]
        report_only: bool,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },

    /// 批量改名
    Rename {
        #[arg(short, long)]
        config: PathBuf,
        /// 按拍摄时间重命名的模板
        #[arg(long)]
        template: Option<String>,
        /// 批量替换 OLD=NEW，可重复
        #[arg(long, value_name = "OLD=NEW")]
        replace: Vec<String>,
        /// 不清理 (1) 这类复制后缀
        #[arg(long)]
        keep_suffix: bool,
        #[arg(long)]
        dry_run: bool,
    },

    /// 撤销最近 N 次改名
    Undo {
        #[arg(short, long)]
        config: PathBuf,
        #[arg(long, default_value_t = 1)]
        count: usize,
        #[arg(long)]
        dry_run: bool,
    },

    /// 管理隔离区
    Trash {
        #[arg(short, long)]
        config: PathBuf,
        #[command(subcommand)]
        action: TrashCmd,
    },

    /// 启动本地 HTTP 服务给 GUI 用
    Serve {
        #[arg(short, long)]
        config: PathBuf,
        /// 监听端口（0 = 系统分配）
        #[arg(short, long, default_value_t = 8787)]
        port: u16,
        /// 前端静态文件目录
        #[arg(long, default_value = "ui")]
        ui: PathBuf,
        /// 启动后自动打开浏览器
        #[arg(long, action = clap::ArgAction::Set, default_value_t = true)]
        open: bool,
    },

    /// 输出成本估算报告
    Report {
        #[arg(short, long)]
        config: PathBuf,
        /// 吞吐假设（文件/秒）。0 = 按挂载类型自动
        #[arg(long, default_value_t = 0.0)]
        rate: f64,
    },
}

#[derive(Subcommand)]
enum TrashCmd {
    /// 列出现有条目
    List,
    /// 恢复到原位置
    Restore { stored: String },
    /// 彻底删除一条
    Purge { stored: String },
    /// 清理过期条目
    Expire {
        #[arg(long)]
        dry_run: bool,
    },
}

fn load_config(p: &PathBuf) -> Result<Config, Error> {
    let raw = std::fs::read_to_string(p)?;
    let cfg: Config = serde_json::from_str(&raw)?;
    cfg.validate()?;
    Ok(cfg)
}

fn trash_root(cfg: &Config) -> PathBuf {
    std::path::Path::new(&cfg.destination).join(&cfg.trash.path)
}

fn run(cli: Cli) -> Result<PsExit, Error> {
    let em = Emitter::new(cli.json);

    // 双击 exe 没有参数：直接起界面，而不是打印帮助后一闪而过。
    let cmd = match cli.cmd {
        Some(c) => c,
        None => return run_double_click(),
    };

    match cmd {
        Cmd::Check { config } => {
            let cfg = load_config(&config)?;
            em.log(
                LogLevel::Info,
                format!("配置有效: {}", config.display()),
                Some(serde_json::json!({
                    "digest": cfg.digest(),
                    "source": cfg.source,
                    "destination": cfg.destination,
                    "layout": scan::tokens_repr(&cfg.layout.directories),
                    "mode": format!("{:?}", cfg.mode),
                    "concurrency": {"read": cfg.concurrency.read, "write": cfg.concurrency.write},
                })),
            );
            Ok(PsExit::Ok)
        }

        Cmd::Detect { path } => {
            if !std::path::Path::new(&path).exists() {
                return Err(Error::Environment(format!("路径不存在: {path}")));
            }
            let p = driver::probe(&path);
            let (read, write) = p.kind.suggested_concurrency();
            let note = (p.kind == DriverKind::CloudMount).then(|| match &p.unc {
                Some(unc) => format!("检测到云盘挂载点 {unc}，已提高并发"),
                None => "检测到云盘挂载点，已提高并发".to_string(),
            });
            em.driver(
                &path,
                p.kind,
                Some(0.95),
                Some(ConcurrencyPair { read, write }),
                note,
            );
            Ok(PsExit::Ok)
        }

        Cmd::Scan {
            config,
            out,
            dry_run,
            no_index,
            no_exif,
            concurrency,
        } => {
            let cfg = load_config(&config)?;

            let idx_path = std::path::Path::new(&cfg.destination)
                .join(&cfg.trash.path)
                .join("index.db");
            let index = if no_index {
                None
            } else {
                Some(Index::open(&idx_path)?)
            };

            let p = driver::probe(&cfg.destination);
            if p.kind == DriverKind::CloudMount {
                em.driver(
                    &cfg.destination,
                    p.kind,
                    Some(0.95),
                    Some(ConcurrencyPair {
                        read: cfg.concurrency.read,
                        write: cfg.concurrency.write,
                    }),
                    Some("检测到云盘挂载点，已提高并发".into()),
                );
            }

            em.scan_started(&cfg.source, cfg.recursive);

            let opts = ScanOptions {
                use_index: index.is_some(),
                concurrency,
                read_exif: !no_exif,
            };
            struct CliScan<'a>(&'a Emitter);
            impl photosmith::scan::ScanObserver for CliScan<'_> {
                fn progress(&self, p: photosmith::scan::ScanProgress) {
                    self.0.scan_progress(p);
                }
            }
            let outcome = scan::scan_with(&cfg, index.as_ref(), &opts, &CliScan(&em))?;
            let st = &outcome.stats;

            em.scan_finished(
                outcome.plan.summary.items,
                outcome.plan.summary.bytes,
                st.duration_ms,
                if dry_run {
                    None
                } else {
                    out.as_ref().map(|p| p.display().to_string())
                },
                st,
            );

            if !dry_run {
                if let Some(path) = &out {
                    let json = serde_json::to_vec_pretty(&outcome.plan)?;
                    std::fs::write(path, json)?;
                }
            }

            // 冲突与警告是计划的正常内容（用户要看到它们），不构成执行失败。
            Ok(PsExit::Ok)
        }

        Cmd::Apply {
            plan,
            config,
            dry_run,
            resume,
            concurrency,
        } => {
            let raw = std::fs::read_to_string(&plan)?;
            let pf: PlanFile = serde_json::from_str(&raw)?;
            if pf.v != 1 {
                return Err(Error::Config(
                    photosmith::config::ConfigError::UnsupportedVersion(pf.v),
                ));
            }

            // 没有 -c 时不能悄悄用 Move + 空 destination 执行：计划里写 copy 的项
            // 会被当成 move 删掉源文件，destination 为空还会把文件搬进当前目录。
            let cfg = match &config {
                Some(p) => load_config(p)?,
                None => {
                    return Err(Error::Config(
                        photosmith::config::ConfigError::PlanMissingDestination,
                    ))
                }
            };

            let (sug_read, sug_write) = driver::suggested_concurrency_for(cfg.destination_roots());
            let read = if concurrency > 0 {
                concurrency as u32
            } else {
                sug_read
            };

            let progress_path = resume.then(|| plan.with_extension("progress"));
            let cancel = &CANCEL;

            // Ctrl-C 置位取消标志，让 apply 优雅收尾。
            let _ = install_cancel_handler();

            em.apply_started(
                pf.items.len() as u64,
                pf.items.iter().map(|i| i.bytes).sum(),
                ConcurrencyPair {
                    read,
                    write: sug_write,
                },
            );

            let opts = ApplyOptions {
                concurrency: read as usize,
                max_attempts: cfg.retry.max_attempts,
                base_delay_ms: cfg.retry.base_delay_ms,
                max_delay_ms: cfg.retry.max_delay_ms,
                verify: cfg.verify.mode,
                sample_bytes: cfg.verify.sample_bytes,
                on_same_name: cfg.on_same_name,
                mode: cfg.mode,
                trash_dir: cfg.trash.enabled.then(|| trash_root(&cfg)),
                retain_days: cfg.trash.retain_days,
                config_digest: Some(cfg.digest()),
                dry_run,
            };

            // 事件在任务进行中实时发射：云盘上跑几小时的 apply 不可能等结束
            // 才告诉调用方进度。
            struct CliObserver<'a> {
                em: &'a Emitter,
                max_attempts: u32,
            }
            impl photosmith::apply::ApplyObserver for CliObserver<'_> {
                fn item(&self, o: photosmith::apply::ItemOutcome) {
                    self.em.apply_item(
                        o.id,
                        o.status,
                        &o.source,
                        &o.target,
                        o.bytes,
                        o.duration_ms,
                        o.error_code.as_deref(),
                    );
                }
                fn retry(&self, id: u64, attempt: u32, code: &str, delay_ms: u64) {
                    self.em
                        .apply_retry(id, attempt, self.max_attempts, code, delay_ms);
                }
                fn warning(&self, code: &str, message: &str) {
                    self.em.log(
                        LogLevel::Warn,
                        message.to_string(),
                        Some(serde_json::json!({ "code": code })),
                    );
                }
            }

            // 进度每完成一项发一帧：终端里是几百行，管道调用方需要的就是这个粒度。
            let stats = apply::apply(
                &pf,
                &opts,
                None,
                progress_path.as_deref(),
                cancel,
                &CliObserver {
                    em: &em,
                    max_attempts: opts.max_attempts,
                },
                |pr| em.apply_progress(pr),
            )?;

            let exit = if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                em.apply_finished(&stats, PsExit::Interrupted.as_i32());
                PsExit::Interrupted
            } else if stats.failed > 0 {
                em.apply_finished(&stats, PsExit::PartialFailure.as_i32());
                PsExit::PartialFailure
            } else {
                em.apply_finished(&stats, PsExit::Ok.as_i32());
                PsExit::Ok
            };

            if dry_run {
                em.log(LogLevel::Info, "干跑结束，未改动任何文件".into(), None);
            }
            Ok(exit)
        }

        Cmd::Dedupe {
            config,
            tier,
            report_only,
            out,
        } => {
            let cfg = load_config(&config)?;
            let p = driver::probe(&cfg.destination);
            let (sug, _) = p.kind.suggested_concurrency();

            let (entries, _) = scan::enumerate(&cfg)?;
            let files: Vec<PathBuf> = entries.into_iter().map(|e| e.path).collect();

            let opts = DedupeOptions {
                min_bytes: cfg.filters.min_bytes.max(1),
                max_tier: tier.clamp(1, 3),
                similarity: false,
                similarity_threshold: 10,
                concurrency: sug as usize,
            };

            let rep = dedupe::dedupe(&files, &opts)?;

            for t in 1..=tier.clamp(1, 3) {
                let (groups, bytes) = match t {
                    1 => (rep.stats.tier1_groups, 0),
                    2 => (rep.stats.tier2_groups, rep.stats.tier2_bytes_read),
                    _ => (rep.stats.tier3_groups, rep.stats.tier3_bytes_read),
                };
                em.dedupe_tier(t, groups, Some(bytes), Some(rep.stats.files_scanned));
            }
            for g in &rep.groups {
                em.dedupe_group(g);
            }

            em.log(
                LogLevel::Info,
                format!(
                    "去重完成: {} 组，确认可回收 {}（潜在上限 {}）",
                    rep.stats.groups,
                    report::human_bytes(rep.stats.reclaimable_bytes),
                    report::human_bytes(rep.stats.potential_bytes)
                ),
                Some(serde_json::to_value(&rep.stats).unwrap_or_default()),
            );

            if let Some(path) = out {
                std::fs::write(path, serde_json::to_vec_pretty(&rep)?)?;
            }

            // 第一版的 dedupe 只出报告，不移动文件 —— 移动由 apply 的冲突处理接管。
            let _ = report_only;
            Ok(PsExit::Ok)
        }

        Cmd::Rename {
            config,
            template,
            replace,
            keep_suffix,
            dry_run,
        } => {
            let cfg = load_config(&config)?;

            let mut replacements = Vec::new();
            for r in &replace {
                match r.split_once('=') {
                    Some((a, b)) => replacements.push((a.to_string(), b.to_string())),
                    None => {
                        return Err(Error::Config(photosmith::config::ConfigError::NoSource));
                    }
                }
            }

            let (entries, _) = scan::enumerate(&cfg)?;
            let files: Vec<PathBuf> = entries.into_iter().map(|e| e.path).collect();

            let opts = RenameOptions {
                by_time_template: template,
                strip_copy_suffix: !keep_suffix,
                replacements,
                dry_run,
            };
            let plan = rename::plan(&files, &opts);

            let changed = plan.items.iter().filter(|i| i.changed).count();
            em.log(
                LogLevel::Info,
                format!("发现 {changed} 个文件需要改名"),
                Some(serde_json::json!({ "total": plan.items.len() })),
            );

            let undo_path = trash_root(&cfg).join("undo.json");
            let (ok, errs, _) = rename::execute(&plan, &undo_path, dry_run)?;

            for (path, err) in &errs {
                em.log(
                    LogLevel::Warn,
                    format!("改名失败: {path}"),
                    Some(serde_json::json!({ "error": err })),
                );
            }

            em.log(
                LogLevel::Info,
                format!("改名完成: 成功 {ok}，失败 {}", errs.len()),
                None,
            );

            if errs.is_empty() {
                Ok(PsExit::Ok)
            } else {
                Ok(PsExit::PartialFailure)
            }
        }

        Cmd::Undo {
            config,
            count,
            dry_run,
        } => {
            let cfg = load_config(&config)?;
            let undo_path = trash_root(&cfg).join("undo.json");
            let (ok, errs) = rename::undo_last(&undo_path, count, dry_run)?;

            for (path, err) in &errs {
                em.log(
                    LogLevel::Warn,
                    format!("撤销失败: {path}"),
                    Some(serde_json::json!({ "error": err })),
                );
            }
            em.log(
                LogLevel::Info,
                format!("撤销完成: 成功 {ok}，失败 {}", errs.len()),
                None,
            );

            Ok(if errs.is_empty() {
                PsExit::Ok
            } else {
                PsExit::PartialFailure
            })
        }

        Cmd::Trash { config, action } => {
            let cfg = load_config(&config)?;
            let root = trash_root(&cfg);

            match action {
                TrashCmd::List => {
                    let m = trash::TrashManifest::load(&root)?;
                    let (n, bytes) = trash::usage(&root)?;
                    em.log(
                        LogLevel::Info,
                        format!("隔离区: {n} 项，共 {}", report::human_bytes(bytes)),
                        Some(serde_json::to_value(&m.entries).unwrap_or_default()),
                    );
                }
                TrashCmd::Restore { stored } => {
                    let p = trash::restore(&stored, &root)?;
                    em.log(LogLevel::Info, format!("已恢复到 {}", p.display()), None);
                }
                TrashCmd::Purge { stored } => {
                    trash::purge(&stored, &root)?;
                    em.log(LogLevel::Info, "已彻底删除".into(), None);
                }
                TrashCmd::Expire { dry_run } => {
                    let (n, bytes) = trash::purge_expired(&root, dry_run)?;
                    em.log(
                        LogLevel::Info,
                        format!(
                            "{}过期条目 {n} 个，释放 {}",
                            if dry_run { "将清理" } else { "已清理" },
                            report::human_bytes(bytes)
                        ),
                        None,
                    );
                }
            }
            Ok(PsExit::Ok)
        }

        Cmd::Serve {
            config,
            port,
            ui,
            open,
        } => {
            // serve 自己会读配置，这里只做前置校验以给出友好的错误。
            let _ = load_config(&config)?;
            let rt = tokio::runtime::Runtime::new()
                .map_err(|e| Error::Environment(format!("无法创建运行时: {e}")))?;
            rt.block_on(photosmith::server::serve(config, ui, port, open))?;
            Ok(PsExit::Ok)
        }
        Cmd::Report { config, rate } => {
            let cfg = load_config(&config)?;
            let opts = ScanOptions {
                use_index: false,
                concurrency: 0,
                read_exif: false,
            };
            let outcome = scan::scan(&cfg, None, &opts)?;

            let r = if rate > 0.0 {
                rate
            } else {
                report::suggested_rate(&cfg)
            };
            let rep = report::build(&outcome.plan, cfg.verify.mode, cfg.verify.sample_bytes, r);

            em.log(
                LogLevel::Info,
                format!(
                    "将处理 {} 个文件，共 {}",
                    rep.items,
                    report::human_bytes(rep.payload_bytes)
                ),
                Some(serde_json::to_value(&rep).unwrap_or_default()),
            );
            Ok(PsExit::Ok)
        }
    }
}

#[cfg(windows)]
fn install_cancel_handler() -> std::io::Result<()> {
    #[link(name = "kernel32")]
    extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }

    unsafe extern "system" fn handler(_ctrl: u32) -> i32 {
        CANCEL.store(true, std::sync::atomic::Ordering::SeqCst);
        1
    }

    // SAFETY: handler 是 'static 函数指针，只访问 'static 的 CANCEL。
    unsafe {
        SetConsoleCtrlHandler(Some(handler), 1);
    }
    Ok(())
}

#[cfg(not(windows))]
fn install_cancel_handler() -> std::io::Result<()> {
    Ok(())
}

/// 双击 exe 时走的路径：没有子命令，开一个原生窗口。
///
/// 双击没有工作目录可言（资源管理器的当前目录是 exe 所在目录，但从快捷方式启动时
/// 可能是任意目录），所以配置与前端都按 **exe 自身所在目录** 解析。
///
/// 找不到配置时不直接退出：先生成一份最小配置，让用户双击就能看到界面，
/// 再在界面里改路径。双击启动没有可读的控制台，报错等于什么都没发生。
fn run_double_click() -> Result<PsExit, Error> {
    let exe_dir = desktop::exe_dir();

    let config = exe_dir.join("config.json");
    let ui = exe_dir.join("ui");

    if !ui.exists() {
        let hint = format!(
            "前端目录缺失：{}\n请把 ui 文件夹放在 exe 同目录。",
            ui.display()
        );
        message_box(&hint);
        return Err(Error::Environment(hint));
    }

    let created = !config.exists();
    if created {
        write_starter_config(&config)?;
    }

    let _ = load_config(&config)?;

    // 首次启动生成了配置这件事在窗口模式下没有可读的控制台可写，
    // 界面上读到的就是这份配置本身，不需要额外提示。
    let _ = created;

    // 端口交给系统分配：桌面模式不需要固定端口，固定端口反而会与
    // 第二个实例或别的软件冲突。
    let port = 0;
    desktop::run(config, ui, port).map_err(|e| Error::Environment(format!("窗口启动失败: {e}")))?;
    Ok(PsExit::Ok)
}

/// 从 `preferred` 开始找一个能绑的端口。只剩调试用途：
/// 桌面窗口现在固定用端口 0（系统分配）。
#[allow(dead_code)]
fn pick_port(preferred: u16) -> u16 {
    for p in preferred..preferred.saturating_add(20) {
        if std::net::TcpListener::bind(("127.0.0.1", p)).is_ok() {
            return p;
        }
    }
    0
}

/// 生成一份能直接启动界面的最小配置。
///
/// 源目录挑 `pictures`（Windows 的 `%USERPROFILE%\Pictures`）存在就用它，
/// 否则退回 exe 同目录；目标目录固定为 `<my pictures>\PhotoSmith`。
/// 用户在界面里改路径时会被 `PUT /api/config` 覆盖，这份只是起点。
fn write_starter_config(path: &std::path::Path) -> Result<(), Error> {
    let pictures = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .map(|p| p.join("Pictures"))
        .filter(|p| p.is_dir())
        .or_else(|| std::env::current_dir().ok());

    // 目标必须是源的**兄弟目录**。之前写成 `<Pictures>/PhotoSmith`，
    // 正是校验现在禁止的「destination 在 source 内」：copy 模式下一扫描
    // 就会把刚复制出来的副本又整理一遍，首次启动直接报配置错误。
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let source = pictures.unwrap_or_else(|| PathBuf::from("."));
    let destination = match &home {
        Some(h) if source.starts_with(h) => h.join("PhotoSmith"),
        _ => source
            .parent()
            .map(|p| p.join("PhotoSmith"))
            .unwrap_or_else(|| PathBuf::from("PhotoSmith")),
    };

    let cfg = serde_json::json!({
        "v": 1,
        "source": [source.display().to_string()],
        "destination": destination.display().to_string(),
        "recursive": true,
        "layout": {"directories": ["{device}", "{yyyy}", "{MMdd}"], "filename": "{original}"},
        "mode": "copy",
        "on_same_name": "auto_rename",
        "on_no_exif_time": "use_created"
    });
    let raw = serde_json::to_vec_pretty(&cfg)?;
    std::fs::write(path, raw)?;
    Ok(())
}

/// 弹一个系统消息框。双击启动时没有可读的控制台输出，只能靠它告诉用户发生了什么。
#[cfg(windows)]
fn message_box(text: &str) {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, utype: u32) -> i32;
    }

    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let body = wide(text);
    let title = wide("PhotoSmith");
    // SAFETY: 两个字符串都以 NUL 结尾且在整个调用期间存活。
    unsafe {
        MessageBoxW(0, body.as_ptr(), title.as_ptr(), 0x10);
    }
}

#[cfg(not(windows))]
fn message_box(text: &str) {
    eprintln!("{text}");
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => ExitCode::from(code.as_i32() as u8),
        Err(e) => {
            eprintln!("错误: {e}");
            ExitCode::from(e.exit_code().as_i32() as u8)
        }
    }
}
