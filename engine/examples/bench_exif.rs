//! 当前 EXIF 实现的真实读取基准：每次调用都走照片整理使用的同一代码路径。
use std::path::PathBuf;
use std::time::Instant;

fn main() {
    let files: Vec<PathBuf> = std::env::args().skip(1).map(Into::into).collect();
    if files.is_empty() {
        eprintln!("用法: bench_exif <file...>");
        return;
    }

    for path in files {
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let started = Instant::now();
        let meta = photosmith::meta::read(&path);
        println!(
            "{} | {:.2} MiB | {:>8.2?} | model={} | captured={} | gps={}",
            path.display(),
            size as f64 / 1048576.0,
            started.elapsed(),
            meta.model.as_deref().unwrap_or("-"),
            meta.captured.is_some(),
            meta.gps.is_some(),
        );
    }
}
