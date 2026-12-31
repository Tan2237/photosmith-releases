//! 端到端测试：真实文件系统 + 真实 CLI 进程。

use std::path::{Path, PathBuf};
use std::process::Command;

fn bin() -> PathBuf {
    let mut p = std::env::current_exe().unwrap();
    p.pop();
    if p.ends_with("deps") {
        p.pop();
    }
    p.join(if cfg!(windows) {
        "photosmith.exe"
    } else {
        "photosmith"
    })
}

fn write(p: &Path, bytes: usize) {
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(p, vec![b'x'; bytes]).unwrap();
}

fn cfg_json(src: &Path, dst: &Path, extra: &str) -> String {
    format!(
        r#"{{"v":1,"source":[{}],"destination":{},"mode":"copy",
            "layout":{{"directories":["{{yyyy}}","{{MMdd}}"]}}{extra}}}"#,
        serde_json::to_string(&src.display().to_string()).unwrap(),
        serde_json::to_string(&dst.display().to_string()).unwrap(),
    )
}

fn run(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(bin()).args(args).output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn events(stdout: &str) -> Vec<serde_json::Value> {
    stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .collect()
}

fn kinds(evs: &[serde_json::Value]) -> Vec<String> {
    evs.iter()
        .filter_map(|e| e.get("type").and_then(|t| t.as_str()).map(String::from))
        .collect()
}

fn assert_seq_contiguous(evs: &[serde_json::Value]) {
    let seqs: Vec<u64> = evs.iter().filter_map(|e| e["seq"].as_u64()).collect();
    assert!(!seqs.is_empty(), "至少应有一个事件");
    for w in seqs.windows(2) {
        assert_eq!(w[1], w[0] + 1, "seq 必须连续: {seqs:?}");
    }
    assert_eq!(seqs[0], 1, "seq 必须从 1 开始");
}

// ---------- check ----------

#[test]
fn check_accepts_valid_config() {
    let d = tempfile::tempdir().unwrap();
    let cfg = d.path().join("c.json");
    std::fs::write(
        &cfg,
        r#"{"v":1,"source":["src"],"destination":"dst","layout":{"directories":["{yyyy}","{MMdd}"]}}"#,
    )
    .unwrap();

    let (code, stdout, stderr) = run(&["check", "-c", cfg.to_str().unwrap()]);
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(stdout.contains("blake3:"), "{stdout}");
}

#[test]
fn check_rejects_missing_date_token_with_exit_2() {
    let d = tempfile::tempdir().unwrap();
    let cfg = d.path().join("c.json");
    std::fs::write(
        &cfg,
        r#"{"v":1,"source":["src"],"destination":"dst","layout":{"directories":["{device}"]}}"#,
    )
    .unwrap();

    let (code, _, stderr) = run(&["check", "-c", cfg.to_str().unwrap()]);
    assert_eq!(code, 2);
    assert!(stderr.contains("日期令牌"), "{stderr}");
}

#[test]
fn check_rejects_route_inside_source_with_exit_2() {
    let d = tempfile::tempdir().unwrap();
    let cfg = d.path().join("c.json");
    std::fs::write(
        &cfg,
        r#"{"v":1,"source":["H:\\导入"],"destination":"H:\\照片",
            "layout":{"directories":["{yyyy}","{MMdd}"]},
            "routes":[{"file_type":"raw","destination":"H:\\导入\\RAW"}]}"#,
    )
    .unwrap();

    let (code, _, stderr) = run(&["check", "-c", cfg.to_str().unwrap()]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("routes"), "{stderr}");
}

// ---------- detect ----------

#[test]
fn detect_missing_path_exits_4() {
    let (code, _, _) = run(&["detect", "--path", "Z:\\definitely-not-here"]);
    assert_eq!(code, 4);
}

#[test]
fn detect_local_drive_reports_local() {
    let (code, stdout, _) = run(&["detect", "--path", "C:\\"]);
    assert_eq!(code, 0);
    let evs = events(&stdout);
    let d = evs.iter().find(|e| e["type"] == "driver.detected").unwrap();
    assert_eq!(d["kind"], "local");
}

// ---------- scan ----------

#[test]
fn scan_filters_and_emits_events() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(&src.join("a.jpg"), 100);
    write(&src.join("b.RW2"), 200);
    write(&src.join("notes.txt"), 50);
    write(&src.join("sub").join("c.dng"), 300);

    let cfg = d.path().join("c.json");
    std::fs::write(&cfg, cfg_json(&src, &d.path().join("out"), "")).unwrap();

    let plan = d.path().join("plan.json");
    let (code, stdout, stderr) = run(&[
        "scan",
        "-c",
        cfg.to_str().unwrap(),
        "-o",
        plan.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "stderr: {stderr}");

    let evs = events(&stdout);
    assert_seq_contiguous(&evs);
    assert!(kinds(&evs).contains(&"scan.started".to_string()));
    assert!(kinds(&evs).contains(&"scan.finished".to_string()));

    let p: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&plan).unwrap()).unwrap();
    assert_eq!(p["summary"]["items"], 3, "notes.txt 应被过滤");
    assert_eq!(p["summary"]["bytes"], 600);
    for item in p["items"].as_array().unwrap() {
        assert!(
            !item["reason"].as_str().unwrap().is_empty(),
            "每项必须有 reason"
        );
    }
}

#[test]
fn scan_raw_jpeg_pairing_toggle_changes_real_plan() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(&src.join("a.jpg"), 100);
    write(&src.join("a.RW2"), 200);
    write(&src.join("single.RW2"), 200);
    let dst = d.path().join("out");
    let cfg = d.path().join("c.json");

    for (pair, expected) in [(true, 2), (false, 1)] {
        let extra = format!(r#","pair_raw_jpeg":{pair},"filters":{{"extensions":["jpg"]}}"#);
        std::fs::write(&cfg, cfg_json(&src, &dst, &extra)).unwrap();
        let plan = d.path().join(format!("plan-{pair}.json"));
        let (code, _, stderr) = run(&[
            "scan",
            "-c",
            cfg.to_str().unwrap(),
            "-o",
            plan.to_str().unwrap(),
        ]);
        assert_eq!(code, 0, "{stderr}");
        let plan: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(plan).unwrap()).unwrap();
        assert_eq!(plan["summary"]["items"], expected, "pair={pair}");
    }
}

#[test]
fn scan_dry_run_writes_no_plan() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(&src.join("a.jpg"), 10);
    let cfg = d.path().join("c.json");
    std::fs::write(&cfg, cfg_json(&src, &d.path().join("out"), "")).unwrap();
    let plan = d.path().join("plan.json");

    let (code, _, _) = run(&[
        "scan",
        "-c",
        cfg.to_str().unwrap(),
        "-o",
        plan.to_str().unwrap(),
        "--dry-run",
    ]);
    assert_eq!(code, 0);
    assert!(!plan.exists(), "干跑不应写计划文件");
}

#[test]
fn scan_no_recursive_skips_subdirs() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(&src.join("top.jpg"), 10);
    write(&src.join("deep").join("nested.jpg"), 10);
    let cfg = d.path().join("c.json");
    std::fs::write(
        &cfg,
        cfg_json(&src, &d.path().join("out"), r#","recursive":false"#),
    )
    .unwrap();

    let (code, stdout, _) = run(&["scan", "-c", cfg.to_str().unwrap(), "--dry-run"]);
    assert_eq!(code, 0);
    let evs = events(&stdout);
    let f = evs.iter().find(|e| e["type"] == "scan.finished").unwrap();
    assert_eq!(f["files"], 1);
}

#[test]
fn scan_excludes_by_keyword() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(&src.join("Screenshot_1.jpg"), 10);
    write(&src.join("real.jpg"), 10);
    let cfg = d.path().join("c.json");
    std::fs::write(
        &cfg,
        cfg_json(
            &src,
            &d.path().join("out"),
            r#","filters":{"exclude_keywords":["screenshot"]}"#,
        ),
    )
    .unwrap();

    let (code, stdout, _) = run(&["scan", "-c", cfg.to_str().unwrap(), "--dry-run"]);
    assert_eq!(code, 0);
    let evs = events(&stdout);
    let f = evs.iter().find(|e| e["type"] == "scan.finished").unwrap();
    assert_eq!(f["files"], 1);
}

#[test]
fn scan_composes_atomic_directory_and_filename_templates() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(&src.join("a.jpg"), 10);
    let cfg = d.path().join("c.json");
    let raw = serde_json::json!({
        "v": 1,
        "source": [src.display().to_string()],
        "destination": d.path().join("out").display().to_string(),
        "mode": "copy",
        "layout": {
            "directories": ["{yyyy}", "{yyyy}{MM}{dd}"],
            "filename": "{stem}_{HH}{mm}{ss}.{ext}"
        }
    });
    std::fs::write(&cfg, raw.to_string()).unwrap();
    let plan = d.path().join("plan.json");

    let (code, _, stderr) = run(&[
        "scan",
        "-c",
        cfg.to_str().unwrap(),
        "-o",
        plan.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&plan).unwrap()).unwrap();
    let target = PathBuf::from(value["items"][0]["target"].as_str().unwrap());
    let name = target.file_name().unwrap().to_str().unwrap();
    assert!(name.starts_with("a_") && name.ends_with(".jpg"), "{name}");
    assert_eq!(name.len(), "a_150311.jpg".len(), "{name}");
    let date = target
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(date.len(), 8, "{date}");
    assert!(date.chars().all(|c| c.is_ascii_digit()), "{date}");
    assert_eq!(
        target
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .file_name()
            .unwrap(),
        &date[..4]
    );
}

// ---------- apply ----------

#[test]
fn apply_copies_files_and_reports_success() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(&src.join("a.jpg"), 32);
    let dst = d.path().join("out");

    let cfg = d.path().join("c.json");
    std::fs::write(&cfg, cfg_json(&src, &dst, "")).unwrap();
    let plan = d.path().join("plan.json");
    run(&[
        "scan",
        "-c",
        cfg.to_str().unwrap(),
        "-o",
        plan.to_str().unwrap(),
    ]);

    let (code, stdout, stderr) = run(&[
        "apply",
        "-p",
        plan.to_str().unwrap(),
        "-c",
        cfg.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "stderr: {stderr}");

    let evs = events(&stdout);
    assert_seq_contiguous(&evs);
    assert!(kinds(&evs).contains(&"apply.started".to_string()));
    assert!(kinds(&evs).contains(&"apply.item".to_string()));
    assert!(kinds(&evs).contains(&"apply.finished".to_string()));

    let fin = evs.iter().find(|e| e["type"] == "apply.finished").unwrap();
    assert_eq!(fin["ok"], 1);
    assert_eq!(fin["failed"], 0);
    assert_eq!(fin["exit_code"], 0);

    assert!(src.join("a.jpg").exists(), "copy 模式源应保留");
    assert!(plan.with_extension("progress").exists(), "应写进度文件");
}

#[test]
fn routes_split_scan_and_apply_into_multiple_roots() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(&src.join("a.jpg"), 64);
    write(&src.join("a.RW2"), 96);
    let dst = d.path().join("out");
    let raw_root = d.path().join("raw-out");
    let cfg = d.path().join("c.json");
    let extra = format!(
        r#","routes":[{{"file_type":"raw","destination":{}}}]"#,
        serde_json::to_string(&raw_root.display().to_string()).unwrap()
    );
    std::fs::write(&cfg, cfg_json(&src, &dst, &extra)).unwrap();

    let plan = d.path().join("plan.json");
    let (code, _, stderr) = run(&[
        "scan",
        "-c",
        cfg.to_str().unwrap(),
        "-o",
        plan.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    let p: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&plan).unwrap()).unwrap();
    let items = p["items"].as_array().unwrap();
    let jpeg = items
        .iter()
        .find(|i| i["source"].as_str().unwrap().ends_with(".jpg"))
        .unwrap();
    let raw = items
        .iter()
        .find(|i| i["source"].as_str().unwrap().ends_with(".RW2"))
        .unwrap();
    assert!(Path::new(jpeg["target"].as_str().unwrap()).starts_with(&dst));
    assert!(Path::new(raw["target"].as_str().unwrap()).starts_with(&raw_root));
    assert!(raw["reason"].as_str().unwrap().contains("route:raw"));

    let (code, _, stderr) = run(&[
        "apply",
        "-p",
        plan.to_str().unwrap(),
        "-c",
        cfg.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(Path::new(jpeg["target"].as_str().unwrap()).is_file());
    assert!(Path::new(raw["target"].as_str().unwrap()).is_file());
    assert_eq!(
        std::fs::metadata(raw["target"].as_str().unwrap())
            .unwrap()
            .len(),
        96
    );
}

#[test]
fn apply_dry_run_touches_nothing() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(&src.join("a.jpg"), 32);
    let dst = d.path().join("out");
    let cfg = d.path().join("c.json");
    std::fs::write(&cfg, cfg_json(&src, &dst, "")).unwrap();
    let plan = d.path().join("plan.json");
    run(&[
        "scan",
        "-c",
        cfg.to_str().unwrap(),
        "-o",
        plan.to_str().unwrap(),
    ]);

    let (code, _, _) = run(&[
        "apply",
        "-p",
        plan.to_str().unwrap(),
        "-c",
        cfg.to_str().unwrap(),
        "--dry-run",
    ]);
    assert_eq!(code, 0);
    // scan 会为增量索引创建 `<destination>/.photosmith/`，这不算「改了照片」。
    // 真正要保证的是没有文件被复制过去。
    let copied: Vec<_> = std::fs::read_dir(&dst)
        .map(|rd| rd.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default();
    assert!(
        copied.iter().all(|n| n == ".photosmith"),
        "干跑不应产生任何照片副本，实际目录内容: {copied:?}"
    );
}

#[test]
fn apply_resume_skips_finished_items() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(&src.join("a.jpg"), 10);
    write(&src.join("b.jpg"), 10);
    let dst = d.path().join("out");

    let cfg = d.path().join("c.json");
    std::fs::write(&cfg, cfg_json(&src, &dst, "")).unwrap();
    let plan = d.path().join("plan.json");
    run(&[
        "scan",
        "-c",
        cfg.to_str().unwrap(),
        "-o",
        plan.to_str().unwrap(),
    ]);

    // 第一轮
    let (code, _, _) = run(&[
        "apply",
        "-p",
        plan.to_str().unwrap(),
        "-c",
        cfg.to_str().unwrap(),
    ]);
    assert_eq!(code, 0);

    // 第二轮：应该没有待办项
    let (code2, stdout, _) = run(&[
        "apply",
        "-p",
        plan.to_str().unwrap(),
        "-c",
        cfg.to_str().unwrap(),
    ]);
    assert_eq!(code2, 0);
    let evs = events(&stdout);
    let fin = evs.iter().find(|e| e["type"] == "apply.finished").unwrap();
    // 第二轮真正执行 0 项，跳过的 2 项记在 resumed 里。
    assert_eq!(fin["ok"], 0, "续跑跳过的不算本次成功");
    assert_eq!(fin["resumed"], 2);
    assert!(
        !kinds(&evs).contains(&"apply.item".to_string()),
        "续跑时不应再有 item 事件"
    );
}

// ---------- dedupe ----------

#[test]
fn dedupe_reports_groups_and_cost() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(&src.join("a.jpg"), 64);
    write(&src.join("b.jpg"), 64); // 同大小同内容
    write(&src.join("c.jpg"), 32);

    let cfg = d.path().join("c.json");
    std::fs::write(&cfg, cfg_json(&src, &d.path().join("out"), "")).unwrap();

    let (code, stdout, stderr) = run(&["dedupe", "-c", cfg.to_str().unwrap(), "--tier", "3"]);
    assert_eq!(code, 0, "stderr: {stderr}");

    let evs = events(&stdout);
    assert_seq_contiguous(&evs);
    assert!(kinds(&evs).contains(&"dedupe.tier".to_string()));

    let tiers: Vec<_> = evs.iter().filter(|e| e["type"] == "dedupe.tier").collect();
    assert_eq!(tiers.len(), 3);
    assert_eq!(tiers[0]["tier"], 1);
    assert_eq!(tiers[0]["bytes_to_read"], 0, "tier1 不读内容");
    assert!(tiers[1]["bytes_to_read"].as_u64().unwrap() > 0);
}

#[test]
fn dedupe_tier1_only_does_not_read_content() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(&src.join("a.jpg"), 64);
    write(&src.join("b.jpg"), 64);
    let cfg = d.path().join("c.json");
    std::fs::write(&cfg, cfg_json(&src, &d.path().join("out"), "")).unwrap();

    let (code, stdout, _) = run(&["dedupe", "-c", cfg.to_str().unwrap(), "--tier", "1"]);
    assert_eq!(code, 0);
    let evs = events(&stdout);
    let t1 = evs
        .iter()
        .find(|e| e["type"] == "dedupe.tier" && e["tier"] == 1)
        .unwrap();
    assert_eq!(t1["bytes_to_read"], 0);
}

// ---------- rename ----------

#[test]
fn rename_strips_suffix_and_undo_restores() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    let dup = src.join("IMG_1 (1).jpg");
    write(&dup, 10);
    let dst = d.path().join("out");
    let cfg = d.path().join("c.json");
    std::fs::write(&cfg, cfg_json(&src, &dst, "")).unwrap();

    let (code, _, stderr) = run(&["rename", "-c", cfg.to_str().unwrap()]);
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(src.join("IMG_1.jpg").exists(), "应去掉复制后缀");
    assert!(!dup.exists());

    let (code2, _, stderr2) = run(&["undo", "-c", cfg.to_str().unwrap(), "--count", "1"]);
    assert_eq!(code2, 0, "stderr: {stderr2}");
    assert!(dup.exists(), "撤销后应恢复原名");
    assert!(!src.join("IMG_1.jpg").exists());
}

#[test]
fn rename_dry_run_changes_nothing() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    let dup = src.join("IMG_1 (1).jpg");
    write(&dup, 10);
    let cfg = d.path().join("c.json");
    std::fs::write(&cfg, cfg_json(&src, &d.path().join("out"), "")).unwrap();

    let (code, _, _) = run(&["rename", "-c", cfg.to_str().unwrap(), "--dry-run"]);
    assert_eq!(code, 0);
    assert!(dup.exists());
}

// ---------- trash ----------

#[test]
fn trash_expire_dry_run_is_listed() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(&src.join("a.jpg"), 10);
    let dst = d.path().join("out");
    let cfg = d.path().join("c.json");
    std::fs::write(&cfg, cfg_json(&src, &dst, "")).unwrap();

    let (code, stdout, _) = run(&["trash", "-c", cfg.to_str().unwrap(), "expire", "--dry-run"]);
    assert_eq!(code, 0);
    assert!(
        stdout.contains("隔离区") || stdout.contains("清理"),
        "{stdout}"
    );
}

#[test]
fn trash_expire_rejects_outside_manifest_entry() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(&src.join("a.jpg"), 10);
    let dst = d.path().join("out");
    let cfg = d.path().join("c.json");
    std::fs::write(&cfg, cfg_json(&src, &dst, "")).unwrap();
    let root = dst.join(".photosmith/trash");
    std::fs::create_dir_all(&root).unwrap();
    let inside = root.join("20260101/inside.jpg");
    let outside = d.path().join("outside.jpg");
    write(&inside, 6);
    write(&outside, 7);
    let manifest = serde_json::json!({"v":1,"entries":[
        {"original":src.join("a.jpg"),"stored":inside,"bytes":6,"moved_at":"","expires_at":0},
        {"original":outside,"stored":outside,"bytes":7,"moved_at":"","expires_at":0}
    ]});
    std::fs::write(
        root.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let (code, _, stderr) = run(&["trash", "-c", cfg.to_str().unwrap(), "expire"]);
    assert_eq!(code, 4, "stderr: {stderr}");
    assert!(stderr.contains("路径不在隔离区内"), "stderr: {stderr}");
    assert!(outside.exists(), "隔离区外文件不能被删除");
    assert!(inside.exists(), "越界条目必须阻断整批清理");
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(saved["entries"].as_array().unwrap().len(), 2);
}

#[test]
fn trash_list_on_empty_is_fine() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(&src.join("a.jpg"), 10);
    let cfg = d.path().join("c.json");
    std::fs::write(&cfg, cfg_json(&src, &d.path().join("out"), "")).unwrap();

    let (code, stdout, _) = run(&["trash", "-c", cfg.to_str().unwrap(), "list"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("隔离区"), "{stdout}");
}

#[test]
fn trash_list_rejects_corrupt_manifest() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    let dst = d.path().join("out");
    write(&src.join("a.jpg"), 10);
    let cfg = d.path().join("c.json");
    std::fs::write(&cfg, cfg_json(&src, &dst, "")).unwrap();
    let root = dst.join(".photosmith/trash");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("manifest.json"), b"{not-json").unwrap();

    let (code, stdout, stderr) = run(&["trash", "-c", cfg.to_str().unwrap(), "list"]);
    assert_eq!(code, 4, "{stdout}{stderr}");
    assert!(
        format!("{stdout}{stderr}").contains("隔离区清单损坏"),
        "{stdout}{stderr}"
    );
    assert!(src.join("a.jpg").exists());
}

// ---------- 地点命名 ----------

/// 需要一个真带 GPS 的 JPEG。手写 EXIF 太长，直接调引擎自己的解析器验证；
/// 这里只测「配置校验」和「没有 GPS 时不会崩」两条。
#[test]
fn place_token_without_naming_fails_with_exit_2() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(&src.join("a.jpg"), 10);
    let cfg = d.path().join("c.json");
    std::fs::write(
        &cfg,
        format!(
            r#"{{"v":1,"source":[{}],"destination":{},"mode":"copy",
                "layout":{{"directories":["{{country}}","{{yyyy}}"]}}}}"#,
            serde_json::to_string(&src.display().to_string()).unwrap(),
            serde_json::to_string(&d.path().join("out").display().to_string()).unwrap(),
        ),
    )
    .unwrap();

    let (code, _, stderr) = run(&["check", "-c", cfg.to_str().unwrap()]);
    assert_eq!(code, 2, "应明确报配置错，而不是悄悄少一层: {stderr}");
    assert!(stderr.contains("location_naming"), "{stderr}");
}

#[test]
fn scan_with_place_naming_and_no_gps_still_works() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(&src.join("a.jpg"), 10);
    let cfg = d.path().join("c.json");
    let extra = r#","location_naming":{"enabled":true,"offline_only":true}"#;
    let body = cfg_json(&src, &d.path().join("out"), extra).replace(
        r#"["{{yyyy}}","{{MMdd}}"]"#,
        r#"["{{country}}","{{yyyy}}","{{MMdd}}"]"#,
    );
    std::fs::write(&cfg, body).unwrap();

    let (code, stdout, stderr) = run(&["scan", "-c", cfg.to_str().unwrap(), "--no-exif", "--json"]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let evs = events(&stdout);
    assert!(kinds(&evs).iter().any(|k| k == "scan.finished"), "{stdout}");
}

// ---------- report ----------

#[test]
fn report_estimates_cost() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(&src.join("a.jpg"), 1000);
    write(&src.join("b.jpg"), 2000);
    let cfg = d.path().join("c.json");
    std::fs::write(&cfg, cfg_json(&src, &d.path().join("out"), "")).unwrap();

    let (code, stdout, stderr) = run(&["report", "-c", cfg.to_str().unwrap(), "--rate", "10"]);
    assert_eq!(code, 0, "stderr: {stderr}");

    let evs = events(&stdout);
    let log = evs.iter().find(|e| e["type"] == "log").unwrap();
    let detail = &log["detail"];
    assert_eq!(detail["items"], 2);
    assert_eq!(detail["payload_bytes"], 3000);
    assert_eq!(detail["exif"]["bytes_to_read"], 3000);
    assert!(detail["dedupe"].as_array().unwrap().len() >= 3);
}
