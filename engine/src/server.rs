//! 本地 HTTP 服务。给 GUI 外壳提供 REST + SSE 接口。
//!
//! 设计原则：**不发明新协议**。所有响应体复用 `event.rs` / `scan.rs` / `dedupe.rs`
//! 里已有的结构，这样 CLI 和 GUI 看到的是同一份数据形状。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::TimeZone;
use serde::{Deserialize, Serialize};

use crate::apply::{self, ApplyOptions};
use crate::config::{self, Config};
use crate::dedupe::{self, DedupeOptions};
use crate::driver;
use crate::error::{Error, Result};
use crate::index::Index;
use crate::layout::{self, Ctx, DeviceClass};
use crate::report;
use crate::scan::{self, ScanOptions};
use crate::trash;

/// 服务共享状态。所有可变字段包在 Mutex 里，因为 axum handler 是并发的。
pub struct AppState {
    pub config_path: PathBuf,
    pub config: Mutex<Config>,
    /// 最近一次扫描生成的计划。
    pub plan: Mutex<Option<scan::Plan>>,
    /// 最近一次去重结果。清理接口只允许操作这里明确列出的文件。
    pub dedupe: Mutex<Option<dedupe::DedupeReport>>,
    /// 正在执行的任务的取消标志。
    pub cancel: Arc<AtomicBool>,
    /// 当前是否有任务在跑。
    pub busy: AtomicBool,
    pub frontend_dir: PathBuf,
}

impl AppState {
    fn cfg(&self) -> Config {
        self.config.lock().unwrap().clone()
    }

    fn index(&self) -> Result<Index> {
        let c = self.cfg();
        let path = Path::new(&c.destination)
            .join(&c.trash.path)
            .join("index.db");
        Index::open(&path)
    }

    fn trash_root(&self) -> PathBuf {
        let c = self.cfg();
        Path::new(&c.destination).join(&c.trash.path)
    }
}

type Shared = Arc<AppState>;

/// 任务占用随作用域释放，提前返回或任务崩溃都不能把服务永久留在忙碌状态。
struct TaskGuard {
    state: Shared,
}

impl TaskGuard {
    fn acquire(state: &Shared) -> Result<Self> {
        if state.busy.swap(true, Ordering::SeqCst) {
            return Err(Error::Busy);
        }
        Ok(Self {
            state: state.clone(),
        })
    }
}

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.state.busy.store(false, Ordering::SeqCst);
    }
}

/// 同一套路由同时服务 HTTP 调试与桌面自定义协议，避免两种模式行为漂移。
pub fn build_router(config_path: PathBuf, frontend_dir: PathBuf) -> Result<Router> {
    let raw = std::fs::read_to_string(&config_path)?;
    let cfg: Config = serde_json::from_str(&raw)?;
    cfg.validate()?;
    let state = Arc::new(AppState {
        config_path,
        config: Mutex::new(cfg),
        plan: Mutex::new(None),
        dedupe: Mutex::new(None),
        cancel: Arc::new(AtomicBool::new(false)),
        busy: AtomicBool::new(false),
        frontend_dir: frontend_dir.clone(),
    });
    Ok(Router::new()
        .route("/api/health", get(health))
        .route("/api/state", get(get_state))
        .route("/api/config", get(get_config).post(put_config))
        .route("/api/layout/preview", post(post_layout_preview))
        .route("/api/detect", get(detect))
        .route("/api/browse", get(get_browse))
        .route("/api/drives", get(get_drives))
        .route("/api/presets", get(get_presets).post(post_preset))
        .route("/api/presets/:name", axum::routing::delete(delete_preset))
        .route("/api/scan", post(post_scan))
        .route("/api/plan", get(get_plan))
        .route("/api/plan/skip", post(post_plan_skip))
        .route("/api/plan/decisions", post(post_plan_decisions))
        .route("/api/apply", post(post_apply))
        .route("/api/apply/stop", post(post_apply_stop))
        .route("/api/dedupe", post(post_dedupe))
        .route("/api/dedupe/trash", post(post_dedupe_trash))
        .route("/api/trash", get(get_trash))
        .route("/api/trash/restore", post(post_trash_restore))
        .route("/api/trash/purge", post(post_trash_purge))
        .route("/api/trash/expire", post(post_trash_expire))
        .route("/api/preview", get(get_preview))
        .route("/api/report", get(get_report))
        .fallback_service(
            tower_http::services::ServeDir::new(&state.frontend_dir)
                .append_index_html_on_directories(true),
        )
        .layer(
            tower_http::cors::CorsLayer::new()
                .allow_origin(tower_http::cors::AllowOrigin::predicate(
                    |origin: &axum::http::HeaderValue, _| allowed_origin(origin),
                ))
                .allow_methods(tower_http::cors::Any)
                .allow_headers(tower_http::cors::Any),
        )
        // CORS 只限制读取响应；外层还要挡住带跨站标记的简单 POST。
        .layer(axum::middleware::from_fn(reject_cross_site))
        .with_state(state))
}

fn allowed_origin(origin: &axum::http::HeaderValue) -> bool {
    let Ok(raw) = origin.to_str() else {
        return false;
    };
    let Ok(uri) = raw.parse::<axum::http::Uri>() else {
        return false;
    };
    matches!(
        (uri.scheme_str(), uri.host()),
        (Some("http"), Some("127.0.0.1" | "localhost"))
            | (Some("https"), Some("photosmith.localhost"))
            | (Some("tauri"), Some("localhost"))
    )
}

async fn reject_cross_site(
    req: axum::http::Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> Response {
    let cross_site = req
        .headers()
        .get_all("sec-fetch-site")
        .iter()
        .any(|value| value.as_bytes().eq_ignore_ascii_case(b"cross-site"));
    let mut origins = req.headers().get_all(axum::http::header::ORIGIN).iter();
    let valid_origin = match (origins.next(), origins.next()) {
        (None, None) => true,
        (Some(origin), None) => allowed_origin(origin),
        _ => false,
    };
    if cross_site || !valid_origin {
        return (StatusCode::FORBIDDEN, "拒绝跨站调用本机 API").into_response();
    }
    next.run(req).await
}

/// 启动服务。`port` 为 0 时由系统分配。
///
/// 返回服务实际的地址，供桌面外壳把 WebView 指过去。`open_browser` 为 false 时
/// 不打开系统浏览器（桌面窗口模式下不需要额外开一个浏览器）。
pub async fn serve_until_shutdown(
    config_path: PathBuf,
    frontend_dir: PathBuf,
    port: u16,
    open_browser: bool,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
    on_bound: Option<tokio::sync::oneshot::Sender<std::net::SocketAddr>>,
) -> Result<std::net::SocketAddr> {
    let app = build_router(config_path, frontend_dir)?;

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|e| Error::Environment(format!("端口绑定失败: {e}")))?;
    let addr = listener
        .local_addr()
        .map_err(|e| Error::Environment(format!("获取监听地址失败: {e}")))?;

    // 桌面模式没有控制台，这行会写进一个不存在的 stderr；只在 serve
    // （open_browser = true，命令行/浏览器调试）时打印。
    let url = format!("http://{addr}/");
    if open_browser {
        eprintln!("PhotoSmith 服务已启动: {url}");
        let _ = open::that(&url);
    }

    // 端口一绑上就告诉外壳实际地址，让它去建窗口；服务本身继续在后台线程跑。
    if let Some(tx) = on_bound {
        let _ = tx.send(addr);
    }

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            // 窗口关掉时外壳把 false 写进来，服务随即收尾。
            let _ = shutdown.wait_for(|stop| *stop).await;
        })
        .await
        .map_err(|e| Error::Environment(format!("服务异常退出: {e}")))?;

    Ok(addr)
}

/// 命令行 `serve`：一直跑到 Ctrl-C。
pub async fn serve(
    config_path: PathBuf,
    frontend_dir: PathBuf,
    port: u16,
    open_browser: bool,
) -> Result<()> {
    // 命令行模式没人会写停止信号；发送端活到函数结束，服务就等到 Ctrl-C 打断为止。
    let (_tx, rx) = tokio::sync::watch::channel(false);
    serve_until_shutdown(config_path, frontend_dir, port, open_browser, rx, None).await?;
    Ok(())
}

// ---------- 基础信息 ----------

async fn health() -> &'static str {
    "ok"
}

#[derive(Serialize)]
struct DriverInfo {
    path: String,
    kind: driver::DriverKind,
    unc: Option<String>,
    read: u32,
    write: u32,
}

#[derive(Serialize)]
struct StateResp {
    version: String,
    config_path: String,
    source: Vec<String>,
    destination: String,
    mode: String,
    layout: Vec<String>,
    filename_template: String,
    routes: Vec<config::Route>,
    source_driver: Option<DriverInfo>,
    dest_driver: Option<DriverInfo>,
    indexed_files: u64,
    busy: bool,
    has_plan: bool,
    /// 目标目录是否真的存在。首次启动的默认路径可能还没建，
    /// 界面据此把「已连接」降级成「目标未建立」。
    destination_exists: bool,
}

fn driver_info(p: &str) -> DriverInfo {
    let probe = driver::probe(p);
    let (read, write) = probe.kind.suggested_concurrency();
    DriverInfo {
        path: p.to_string(),
        kind: probe.kind,
        unc: probe.unc,
        read,
        write,
    }
}

/// 配置可能把不同文件类型分流到多个目标根；并发按最保守的挂载类型取，
/// 不能拿本地盘的并发直接写云盘或网络共享。
fn config_concurrency(c: &config::Config) -> (u32, u32) {
    driver::suggested_concurrency_for(c.destination_roots())
}

async fn get_state(State(st): State<Shared>) -> Result<Json<StateResp>> {
    let c = st.cfg();
    let indexed = st.index().and_then(|i| i.count()).unwrap_or(0);
    let has_plan = st.plan.lock().unwrap().is_some();

    Ok(Json(StateResp {
        version: env!("CARGO_PKG_VERSION").to_string(),
        config_path: st.config_path.display().to_string(),
        source: c.source.clone(),
        destination: c.destination.clone(),
        mode: match c.mode {
            config::Mode::Move => "move".into(),
            config::Mode::Copy => "copy".into(),
        },
        layout: c
            .layout
            .directories
            .iter()
            .map(|t| {
                serde_json::to_value(t)
                    .ok()
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default()
            })
            .collect(),
        filename_template: c.layout.filename.clone(),
        routes: c.routes.clone(),
        source_driver: c.source.first().map(|s| driver_info(s)),
        dest_driver: Some(driver_info(&c.destination)),
        indexed_files: indexed,
        busy: st.busy.load(Ordering::Relaxed),
        has_plan,
        destination_exists: std::path::Path::new(&c.destination).is_dir(),
    }))
}

async fn get_config(State(st): State<Shared>) -> Json<Config> {
    Json(st.cfg())
}

#[derive(Deserialize)]
struct LayoutPreviewReq {
    directories: Vec<String>,
    filename: String,
}

#[derive(Serialize, Default)]
struct LayoutPreviewResp {
    valid: bool,
    errors: Vec<String>,
    samples: Vec<LayoutPreviewSample>,
    total: usize,
    placeholder: bool,
    collisions: usize,
    omitted_layers: usize,
}

#[derive(Serialize)]
struct LayoutPreviewSample {
    source: String,
    target: String,
    directories: Vec<String>,
    filename: String,
    omitted_layers: usize,
}

async fn post_layout_preview(
    State(st): State<Shared>,
    Json(req): Json<LayoutPreviewReq>,
) -> Json<LayoutPreviewResp> {
    let cfg = st.cfg();
    let mut draft = cfg.clone();
    draft.layout.directories = req.directories.clone();
    draft.layout.filename = req.filename.clone();
    if let Err(error) = draft.validate_layout() {
        return Json(LayoutPreviewResp {
            errors: vec![error.to_string()],
            ..Default::default()
        });
    }

    let render = |source: &str,
                  when: chrono::DateTime<chrono::Utc>,
                  meta: &crate::meta::PhotoMeta,
                  place: Option<&layout::Place>,
                  device_class: DeviceClass| {
        let original = Path::new(source)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(source);
        let ext = Path::new(original)
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_lowercase();
        let ctx = Ctx {
            meta,
            when,
            ext: &ext,
            place,
            fallback: draft.layout.fallback.viz,
        };
        let rel = layout::render_path_with_class(
            &draft.layout.directories,
            &draft.layout.filename,
            original,
            &ctx,
            device_class,
        );
        let directories = rel
            .parent()
            .map(|parent| {
                parent
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let filename = rel
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let omitted_layers = req.directories.len().saturating_sub(directories.len());
        LayoutPreviewSample {
            source: source.to_string(),
            target: Path::new(draft.route_for_ext(&ext).0)
                .join(rel)
                .display()
                .to_string(),
            directories,
            filename,
            omitted_layers,
        }
    };

    let plan = st.plan.lock().unwrap().clone();
    let placeholder = plan.as_ref().map(|p| p.items.is_empty()).unwrap_or(true);
    let total = plan.as_ref().map(|p| p.items.len()).unwrap_or(1);
    let mut samples = Vec::new();
    if let Some(plan) = plan {
        for item in plan.items.iter().take(5) {
            let ext = Path::new(&item.source)
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or("")
                .to_lowercase();
            let class = item
                .device
                .as_ref()
                .map(|device| device.class)
                .unwrap_or_else(|| layout::classify_device(&item.meta, &ext));
            samples.push(render(
                &item.source,
                item.when,
                &item.meta,
                item.place.as_ref(),
                class,
            ));
        }
    }
    if samples.is_empty() {
        let when = chrono::Utc
            .with_ymd_and_hms(2025, 12, 24, 14, 32, 7)
            .single()
            .unwrap();
        let meta = crate::meta::PhotoMeta {
            make: Some("Panasonic".into()),
            model: Some("DC-S5".into()),
            captured: Some(when),
            ..Default::default()
        };
        samples.push(render(
            "P1020443.RW2",
            when,
            &meta,
            None,
            DeviceClass::Camera,
        ));
    }

    let mut seen = std::collections::HashSet::new();
    let collisions = samples
        .iter()
        .filter(|sample| !seen.insert(sample.target.clone()))
        .count();
    let omitted_layers = samples.iter().map(|sample| sample.omitted_layers).sum();
    Json(LayoutPreviewResp {
        valid: true,
        errors: Vec::new(),
        samples,
        total,
        placeholder,
        collisions,
        omitted_layers,
    })
}

/// 更新配置。会立即落盘并校验。
async fn put_config(State(st): State<Shared>, Json(patch): Json<Config>) -> Result<Json<Config>> {
    let _task = TaskGuard::acquire(&st)?;
    patch.validate()?;
    let raw = serde_json::to_vec_pretty(&patch)?;
    std::fs::write(&st.config_path, raw)?;
    *st.config.lock().unwrap() = patch.clone();
    // 配置变化后旧计划与旧去重结果都不能再作为写入依据。
    *st.plan.lock().unwrap() = None;
    *st.dedupe.lock().unwrap() = None;
    Ok(Json(patch))
}

#[derive(Deserialize)]
struct DetectQuery {
    path: String,
}

async fn detect(Query(q): Query<DetectQuery>) -> Result<Json<DriverInfo>> {
    if !Path::new(&q.path).exists() {
        return Err(Error::Environment(format!("路径不存在: {}", q.path)));
    }
    Ok(Json(driver_info(&q.path)))
}

// ---------- 目录浏览 ----------

#[derive(Serialize)]
struct BrowseEntry {
    name: String,
    path: String,
    is_dir: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<u64>,
    /// 是否含子目录，用于 UI 决定是否显示展开箭头。
    has_children: bool,
}

#[derive(Serialize)]
struct BrowseResp {
    path: String,
    parent: Option<String>,
    entries: Vec<BrowseEntry>,
    /// 该目录下的媒体文件数（只统计，不递归）。
    media_count: u64,
}

#[derive(Deserialize)]
struct BrowseQuery {
    path: Option<String>,
    /// 只列目录（用于选目标目录）
    #[serde(default)]
    dirs_only: bool,
    limit: Option<usize>,
}

/// 列目录。浏览器拿不到真实文件系统路径，必须由引擎代劳。
async fn get_browse(Query(q): Query<BrowseQuery>) -> Result<Json<BrowseResp>> {
    let raw = q.path.unwrap_or_default();
    let raw = raw.trim().to_string();

    if raw.is_empty() {
        return Ok(Json(BrowseResp {
            path: String::new(),
            parent: None,
            entries: list_drives(),
            media_count: 0,
        }));
    }

    let path = PathBuf::from(&raw);
    if !path.exists() {
        return Err(Error::Environment(format!(
            "路径不存在: {}",
            path.display()
        )));
    }
    if !path.is_dir() {
        return Err(Error::Environment(format!("不是目录: {}", path.display())));
    }

    let limit = q.limit.unwrap_or(500).min(5000);
    let dirs_only = q.dirs_only;

    let rd =
        std::fs::read_dir(&path).map_err(|e| Error::Environment(format!("读取目录失败: {e}")))?;

    let mut entries: Vec<BrowseEntry> = Vec::new();
    let mut media_count = 0u64;

    for e in rd.flatten() {
        let p = e.path();
        let name = match p.file_name().and_then(|n| n.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };
        if name.starts_with('.') || name == "$RECYCLE.BIN" || name == "System Volume Information" {
            continue;
        }
        let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);

        if is_dir {
            let has_children = std::fs::read_dir(&p)
                .map(|mut r| r.next().is_some())
                .unwrap_or(false);
            entries.push(BrowseEntry {
                name,
                path: p.display().to_string(),
                is_dir: true,
                size: None,
                has_children,
            });
        } else {
            let ext = p
                .extension()
                .and_then(|x| x.to_str())
                .map(|x| x.to_ascii_lowercase())
                .unwrap_or_default();
            let is_media = crate::meta::RAW_EXTS.iter().any(|e| *e == ext)
                || crate::meta::VIDEO_EXTS.iter().any(|e| *e == ext)
                || matches!(
                    ext.as_str(),
                    "jpg"
                        | "jpeg"
                        | "png"
                        | "heic"
                        | "heif"
                        | "webp"
                        | "tif"
                        | "tiff"
                        | "gif"
                        | "bmp"
                        | "avif"
                );
            if is_media {
                media_count += 1;
            }
            if !dirs_only {
                entries.push(BrowseEntry {
                    name,
                    path: p.display().to_string(),
                    is_dir: false,
                    size: e.metadata().ok().map(|m| m.len()),
                    has_children: false,
                });
            }
        }

        if entries.len() >= limit {
            break;
        }
    }

    entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });

    let parent = path.parent().map(|p| p.display().to_string());

    Ok(Json(BrowseResp {
        path: path.display().to_string(),
        parent,
        entries,
        media_count,
    }))
}

#[derive(Serialize)]
struct DriveEntry {
    path: String,
    label: String,
    kind: driver::DriverKind,
    free_bytes: u64,
    total_bytes: u64,
}

async fn get_drives() -> Json<Vec<DriveEntry>> {
    Json(list_drive_entries())
}

fn list_drives() -> Vec<BrowseEntry> {
    list_drive_entries()
        .into_iter()
        .map(|d| BrowseEntry {
            name: d.label,
            path: d.path,
            is_dir: true,
            size: None,
            has_children: true,
        })
        .collect()
}

fn list_drive_entries() -> Vec<DriveEntry> {
    let mut out = Vec::new();
    #[cfg(windows)]
    {
        for c in b'A'..=b'Z' {
            let root = format!("{}:\\", c as char);
            let p = Path::new(&root);
            if !p.exists() {
                continue;
            }
            let probe = driver::probe(&root);
            let (free, total) = free_space(&root);
            out.push(DriveEntry {
                label: format!("{}:", c as char),
                path: root,
                kind: probe.kind,
                free_bytes: free,
                total_bytes: total,
            });
        }
    }
    #[cfg(not(windows))]
    {
        let probe = driver::probe("/");
        let (free, total) = free_space("/");
        out.push(DriveEntry {
            label: "/".to_string(),
            path: "/".to_string(),
            kind: probe.kind,
            free_bytes: free,
            total_bytes: total,
        });
    }
    out
}

fn free_space(p: &str) -> (u64, u64) {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetDiskFreeSpaceExW(
                dir: *const u16,
                free_to_caller: *mut u64,
                total: *mut u64,
                total_free: *mut u64,
            ) -> i32;
        }
        let w: Vec<u16> = OsStr::new(p)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let (mut a, mut b, mut c) = (0u64, 0u64, 0u64);
        // SAFETY: 指针指向本函数拥有的、以 NUL 结尾的宽字符串与合法出参。
        let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut a, &mut b, &mut c) };
        if ok != 0 {
            return (a, b);
        }
        (0, 0)
    }
    #[cfg(not(windows))]
    {
        let _ = p;
        (0, 0)
    }
}

// ---------- 命名配置 ----------

#[derive(Serialize, Deserialize, Clone)]
struct Preset {
    name: String,
    directories: Vec<String>,
    filename: String,
    #[serde(default)]
    note: String,
}

fn presets_path(st: &AppState) -> PathBuf {
    Path::new(&st.cfg().destination)
        .join(".photosmith")
        .join("presets.json")
}

fn load_presets(st: &AppState) -> Vec<Preset> {
    std::fs::read_to_string(presets_path(st))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

async fn get_presets(State(st): State<Shared>) -> Json<Vec<Preset>> {
    Json(load_presets(&st))
}

async fn post_preset(
    State(st): State<Shared>,
    Json(p): Json<Preset>,
) -> Result<Json<serde_json::Value>> {
    let name = p.name.trim().to_string();
    if name.is_empty() {
        return Err(Error::Environment("配置名不能为空".into()));
    }
    if p.directories.is_empty() {
        return Err(Error::Environment("目录令牌不能为空".into()));
    }

    let mut all = load_presets(&st);
    match all.iter().position(|x| x.name == name) {
        Some(i) => {
            all[i] = Preset {
                name: name.clone(),
                ..p
            }
        }
        None => all.push(Preset {
            name: name.clone(),
            ..p
        }),
    }

    let path = presets_path(&st);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, serde_json::to_vec_pretty(&all)?)?;

    Ok(Json(
        serde_json::json!({ "saved": name, "count": all.len() }),
    ))
}

async fn delete_preset(
    State(st): State<Shared>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Result<Json<serde_json::Value>> {
    let mut all = load_presets(&st);
    let before = all.len();
    all.retain(|x| x.name != name);
    if all.len() == before {
        return Err(Error::Environment(format!("没有名为 {name} 的配置")));
    }
    let path = presets_path(&st);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, serde_json::to_vec_pretty(&all)?)?;
    Ok(Json(
        serde_json::json!({ "deleted": name, "count": all.len() }),
    ))
}

// ---------- 扫描 ----------

/// 扫描是长任务，用 SSE 推进度。
async fn post_scan(
    State(st): State<Shared>,
) -> Result<
    Sse<impl futures_util::Stream<Item = std::result::Result<SseEvent, std::convert::Infallible>>>,
> {
    let task = TaskGuard::acquire(&st)?;
    // 新扫描开始后旧计划立即失效，失败时也不能继续执行上一轮。
    *st.plan.lock().unwrap() = None;

    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let st2 = st.clone();

    tokio::task::spawn_blocking(move || {
        let _task = task;
        let c = st2.cfg();
        let index = st2.index().ok();
        let opts = ScanOptions {
            use_index: index.is_some(),
            concurrency: 0,
            read_exif: true,
        };

        struct SseScan(tokio::sync::mpsc::UnboundedSender<String>);
        impl crate::scan::ScanObserver for SseScan {
            fn progress(&self, p: crate::scan::ScanProgress) {
                let _ = self.0.send(json_line(&serde_json::json!({
                    "type": "scan.progress",
                    "dirs_done": p.dirs_done,
                    "dirs_total": p.dirs_total,
                    "files_found": p.files_found,
                    "bytes_found": p.bytes_found,
                    "files_per_sec": p.files_per_sec,
                    "eta_sec": p.eta_sec,
                })));
            }
        }
        let observer = SseScan(tx.clone());
        let _ = tx.send(json_line(&serde_json::json!({
            "type": "scan.started",
            "source": c.source,
            "recursive": c.recursive,
        })));

        match scan::scan_with(&c, index.as_ref(), &opts, &observer) {
            Ok(outcome) => {
                let summary = serde_json::json!({
                    "type": "scan.finished",
                    "files": outcome.plan.summary.items,
                    "items": outcome.plan.summary.items,
                    "bytes": outcome.plan.summary.bytes,
                    "conflicts": outcome.plan.summary.conflicts,
                    "warnings": outcome.plan.summary.warnings,
                    "duration_ms": outcome.stats.duration_ms,
                    "from_cache": outcome.stats.from_cache,
                    "exif_reads": outcome.stats.exif_reads,
                    "dirs": outcome.stats.dirs,
                    "skipped": outcome.stats.skipped_filtered
                        + outcome.stats.skipped_size
                        + outcome.stats.skipped_keyword,
                });
                *st2.plan.lock().unwrap() = Some(outcome.plan);
                let _ = tx.send(json_line(&summary));
            }
            Err(e) => {
                let _ = tx.send(json_line(&serde_json::json!({
                    "type": "error",
                    "message": e.to_string(),
                })));
            }
        }
    });

    let stream = tokio_stream::wrappers::UnboundedReceiverStream::new(rx);
    let mut seq = 0u64;
    let stream = futures_util::StreamExt::map(stream, move |line| {
        seq += 1;
        Ok(SseEvent::default().data(sse_common_fields(&line, seq)))
    });

    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

async fn get_plan(State(st): State<Shared>) -> Result<Json<scan::Plan>> {
    st.plan
        .lock()
        .unwrap()
        .clone()
        .map(Json)
        .ok_or_else(|| Error::Environment("还没有计划，请先扫描".into()))
}

#[derive(Deserialize)]
struct SkipReq {
    ids: Vec<u64>,
    skip: bool,
}

async fn post_plan_skip(
    State(st): State<Shared>,
    Json(req): Json<SkipReq>,
) -> Result<Json<serde_json::Value>> {
    let _task = TaskGuard::acquire(&st)?;
    let mut guard = st.plan.lock().unwrap();
    let plan = guard
        .as_mut()
        .ok_or_else(|| Error::Environment("还没有计划".into()))?;

    let set: std::collections::HashSet<u64> = req.ids.into_iter().collect();
    let mut changed = 0;
    for item in plan.items.iter_mut() {
        if set.contains(&item.id) && item.skip != req.skip {
            item.skip = req.skip;
            changed += 1;
        }
    }
    plan.summary.skipped = plan.items.iter().filter(|i| i.skip).count() as u64;

    Ok(Json(
        serde_json::json!({ "changed": changed, "skipped": plan.summary.skipped }),
    ))
}

#[derive(Deserialize)]
struct PlanDecisionsReq {
    decisions: Vec<PlanDecision>,
}

#[derive(Deserialize)]
struct PlanDecision {
    id: u64,
    skip: bool,
    #[serde(default)]
    on_same_name: Option<config::SameName>,
}

async fn post_plan_decisions(
    State(st): State<Shared>,
    Json(req): Json<PlanDecisionsReq>,
) -> Result<Json<serde_json::Value>> {
    let _task = TaskGuard::acquire(&st)?;
    let mut guard = st.plan.lock().unwrap();
    let plan = guard
        .as_mut()
        .ok_or_else(|| Error::Environment("还没有计划".into()))?;

    // 先校验整批 id，避免部分决策落盘、部分丢失。
    let ids: std::collections::HashSet<_> = plan.items.iter().map(|item| item.id).collect();
    let mut decisions = HashMap::with_capacity(req.decisions.len());
    for decision in &req.decisions {
        if decisions.insert(decision.id, decision).is_some() {
            return Err(Error::Environment(format!("决策 id 重复: {}", decision.id)));
        }
        if !ids.contains(&decision.id) {
            return Err(Error::Environment(format!(
                "计划里没有 id 为 {} 的项目",
                decision.id
            )));
        }
    }

    let mut changed = 0;
    for item in plan.items.iter_mut() {
        if let Some(decision) = decisions.get(&item.id) {
            let policy = if decision.skip {
                Some(config::SameName::Skip)
            } else {
                decision.on_same_name
            };
            if item.skip != decision.skip || item.on_same_name != policy {
                item.skip = decision.skip;
                item.on_same_name = policy;
                changed += 1;
            }
        }
    }
    plan.summary.skipped = plan.items.iter().filter(|i| i.skip).count() as u64;
    Ok(Json(
        serde_json::json!({ "changed": changed, "skipped": plan.summary.skipped }),
    ))
}

// ---------- 执行 ----------

#[derive(Deserialize, Default)]
struct ApplyReq {
    #[serde(default)]
    dry_run: bool,
    /// 本轮执行的同名策略。界面上逐条选「覆盖 / 自动重命名」时必须能落地，
    /// 否则按钮只是改了前端计数。`None` 表示用配置里的值。
    #[serde(default)]
    on_same_name: Option<crate::config::SameName>,
}

async fn post_apply(
    State(st): State<Shared>,
    body: Option<Json<ApplyReq>>,
) -> Result<
    Sse<impl futures_util::Stream<Item = std::result::Result<SseEvent, std::convert::Infallible>>>,
> {
    let task = TaskGuard::acquire(&st)?;
    let (dry_run, same_name) = match body {
        Some(Json(b)) => (b.dry_run, b.on_same_name),
        None => (false, None),
    };

    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let st2 = st.clone();
    st.cancel.store(false, Ordering::SeqCst);
    let cancel = st.cancel.clone();

    tokio::task::spawn_blocking(move || {
        let _task = task;
        let c = st2.cfg();
        let plan = match st2.plan.lock().unwrap().clone() {
            Some(p) => p,
            None => {
                let _ = tx.send(json_line(&serde_json::json!({
                    "type": "error", "message": "没有计划可执行"
                })));
                return;
            }
        };

        // PlanItem → PlanFileItem，喂给 apply。
        let pf = scan::PlanFile {
            v: 1,
            config_digest: plan.config_digest.clone(),
            source_digest: plan.source_digest.clone(),
            items: plan
                .items
                .iter()
                .map(|i| scan::PlanFileItem {
                    id: i.id,
                    source: i.source.clone(),
                    target: i.target.clone(),
                    bytes: i.bytes,
                    mtime: Some(i.mtime),
                    action: i.action.to_string(),
                    on_same_name: i.on_same_name,
                    reason: i.reason.clone(),
                    skip: i.skip,
                    place: i.place.clone(),
                })
                .collect(),
        };

        let (read, write) = config_concurrency(&c);
        let opts = ApplyOptions {
            concurrency: read as usize,
            max_attempts: c.retry.max_attempts,
            base_delay_ms: c.retry.base_delay_ms,
            max_delay_ms: c.retry.max_delay_ms,
            verify: c.verify.mode,
            sample_bytes: c.verify.sample_bytes,
            on_same_name: same_name.unwrap_or(c.on_same_name),
            mode: c.mode,
            trash_dir: c
                .trash
                .enabled
                .then(|| Path::new(&c.destination).join(&c.trash.path)),
            retain_days: c.trash.retain_days,
            config_digest: Some(c.digest()),
            dry_run,
        };

        let _ = tx.send(json_line(&serde_json::json!({
            "type": "apply.started",
            "items": pf.items.len(),
            "bytes": pf.items.iter().map(|i| i.bytes).sum::<u64>(),
            "concurrency": { "read": read, "write": write },
            "dry_run": dry_run,
        })));

        let tx3 = tx.clone();
        struct SseObserver {
            tx: tokio::sync::mpsc::UnboundedSender<String>,
            max_attempts: u32,
        }
        impl apply::ApplyObserver for SseObserver {
            fn item(&self, o: apply::ItemOutcome) {
                let _ = self.tx.send(json_line(&serde_json::json!({
                    "type": "apply.item",
                    "index": o.id,
                    "status": match o.status {
                        apply::ItemStatus::Ok => "ok",
                        apply::ItemStatus::Skipped => "skipped",
                        apply::ItemStatus::Failed => "failed",
                        apply::ItemStatus::VerifiedFailed => "verified_failed",
                    },
                    "source": o.source,
                    "target": o.target,
                    "bytes": o.bytes,
                    "duration_ms": o.duration_ms,
                    "error_code": o.error_code,
                    "retries": o.retries,
                })));
            }
            fn retry(&self, id: u64, attempt: u32, code: &str, delay_ms: u64) {
                let _ = self.tx.send(json_line(&serde_json::json!({
                    "type": "apply.retry",
                    "index": id,
                    "attempt": attempt,
                    "max_attempts": self.max_attempts,
                    "error_code": code,
                    "delay_ms": delay_ms,
                })));
            }
            fn warning(&self, code: &str, message: &str) {
                let _ = self.tx.send(json_line(&serde_json::json!({
                    "type": "log",
                    "level": "warn",
                    "message": message,
                    "detail": { "code": code },
                })));
            }
        }
        let observer = SseObserver {
            tx: tx.clone(),
            max_attempts: opts.max_attempts,
        };
        let progress_path = Path::new(&c.destination)
            .join(&c.trash.path)
            .join("apply.progress");
        let result = apply::apply(
            &pf,
            &opts,
            None,
            Some(&progress_path),
            &cancel,
            &observer,
            move |p| {
                let _ = tx3.send(json_line(&serde_json::json!({
                    "type": "apply.progress",
                    "done": p.done,
                    "total": p.total,
                    "bytes_done": p.bytes_done,
                    "bytes_total": p.bytes_total,
                    "files_per_sec": p.files_per_sec,
                    "eta_sec": p.eta_sec,
                })));
            },
        );

        match result {
            Ok(s) => {
                // exit_code 是 schema 的必填字段，UI 也靠它区分「全部成功」和「部分失败」。
                let code = if st2.cancel.load(Ordering::SeqCst) {
                    3
                } else if s.failed > 0 {
                    1
                } else {
                    0
                };
                let _ = tx.send(json_line(&serde_json::json!({
                    "type": "apply.finished",
                    "ok": s.ok,
                    "skipped": s.skipped,
                    "failed": s.failed,
                    "bytes": s.bytes,
                    "duration_ms": s.duration_ms,
                    "retries": s.retries,
                    "resumed": s.resumed,
                    "exit_code": code,
                })));
            }
            Err(e) => {
                let _ = tx.send(json_line(&serde_json::json!({
                    "type": "error", "message": e.to_string()
                })));
            }
        }
    });

    let stream = tokio_stream::wrappers::UnboundedReceiverStream::new(rx);
    let mut seq = 0u64;
    let stream = futures_util::StreamExt::map(stream, move |line| {
        seq += 1;
        Ok(SseEvent::default().data(sse_common_fields(&line, seq)))
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

async fn post_apply_stop(State(st): State<Shared>) -> Json<serde_json::Value> {
    st.cancel.store(true, Ordering::SeqCst);
    Json(serde_json::json!({ "stopping": true }))
}

// ---------- 去重 ----------

#[derive(Deserialize)]
struct DedupeReq {
    #[serde(default = "default_tier")]
    tier: u8,
    #[serde(default)]
    min_bytes: u64,
    /// 是否做相似图检测（dHash）。默认关闭 —— 要解码每张图，有真实成本。
    #[serde(default)]
    similarity: bool,
    /// 相似度汉明距离阈值（0-64）。
    #[serde(default = "default_threshold")]
    threshold: u32,
}

fn default_threshold() -> u32 {
    8
}

fn default_tier() -> u8 {
    3
}

async fn post_dedupe(
    State(st): State<Shared>,
    Json(req): Json<DedupeReq>,
) -> Result<
    Sse<impl futures_util::Stream<Item = std::result::Result<SseEvent, std::convert::Infallible>>>,
> {
    let task = TaskGuard::acquire(&st)?;

    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let st2 = st.clone();

    tokio::task::spawn_blocking(move || {
        let _task = task;
        *st2.dedupe.lock().unwrap() = None;
        let c = st2.cfg();
        let (entries, _) = match scan::enumerate(&c) {
            Ok(x) => x,
            Err(e) => {
                let _ = tx.send(json_line(
                    &serde_json::json!({"type":"error","message":e.to_string()}),
                ));
                return;
            }
        };
        let files: Vec<PathBuf> = entries.into_iter().map(|e| e.path).collect();

        let (read, _) = driver::probe(&c.destination).kind.suggested_concurrency();
        let opts = DedupeOptions {
            min_bytes: req.min_bytes.max(c.filters.min_bytes).max(1),
            max_tier: req.tier.clamp(1, 3),
            similarity: req.similarity,
            similarity_threshold: req.threshold.min(64),
            concurrency: read as usize,
        };

        match dedupe::dedupe(&files, &opts) {
            Ok(rep) => {
                for t in 1..=req.tier.clamp(1, 3) {
                    let (groups, bytes) = match t {
                        1 => (rep.stats.tier1_groups, 0),
                        2 => (rep.stats.tier2_groups, rep.stats.tier2_bytes_read),
                        _ => (rep.stats.tier3_groups, rep.stats.tier3_bytes_read),
                    };
                    let _ = tx.send(json_line(&serde_json::json!({
                        "type": "dedupe.tier",
                        "tier": t,
                        "groups": groups,
                        "bytes_to_read": bytes,
                        "files": rep.stats.files_scanned,
                    })));
                }
                for g in &rep.groups {
                    let _ = tx.send(json_line(&serde_json::json!({
                        "type": "dedupe.group",
                        "group_id": g.group_id,
                        "reclaimable": g.reclaimable,
                        "tier": g.tier,
                        "max_distance": g.max_distance,
                        "files": g.files,
                    })));
                }
                let _ = tx.send(json_line(&serde_json::json!({
                    "type": "dedupe.finished",
                    "stats": &rep.stats,
                })));
                *st2.dedupe.lock().unwrap() = Some(rep);
            }
            Err(e) => {
                let _ = tx.send(json_line(
                    &serde_json::json!({"type":"error","message":e.to_string()}),
                ));
            }
        }
    });

    let stream = tokio_stream::wrappers::UnboundedReceiverStream::new(rx);
    let mut seq = 0u64;
    let stream = futures_util::StreamExt::map(stream, move |line| {
        seq += 1;
        Ok(SseEvent::default().data(sse_common_fields(&line, seq)))
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[derive(Deserialize)]
struct DedupeTrashReq {
    paths: Vec<String>,
    /// 相似图不是字节级重复，必须由界面上的二次确认显式打开这个开关。
    #[serde(default)]
    allow_similar: bool,
}

async fn post_dedupe_trash(
    State(st): State<Shared>,
    Json(req): Json<DedupeTrashReq>,
) -> Result<Json<serde_json::Value>> {
    let task = TaskGuard::acquire(&st)?;
    let st2 = st.clone();
    let result = tokio::task::spawn_blocking(move || {
        let _task = task;
        let c = st2.cfg();
        if !c.trash.enabled {
            return Err(Error::Environment(
                "隔离区已禁用，不能执行去重清理；请先在配置中启用".into(),
            ));
        }
        let root = st2.trash_root();
        let mut guard = st2.dedupe.lock().unwrap();
        let report = guard
            .as_mut()
            .ok_or_else(|| Error::Environment("没有可清理的去重结果，请先重新扫描".into()))?;
        move_duplicates_to_trash(report, &req, &root, c.trash.retain_days)
    })
    .await
    .map_err(|e| Error::Environment(format!("去重清理任务异常: {e}")))?;
    Ok(Json(result?))
}

/// 先验证整批请求，再开始移动。任何一个路径不合格都不改动文件；
/// 移动阶段的 IO 错误则逐项返回，成功的项仍可从隔离区恢复。
fn move_duplicates_to_trash(
    report: &mut dedupe::DedupeReport,
    req: &DedupeTrashReq,
    root: &Path,
    retain_days: u32,
) -> Result<serde_json::Value> {
    if req.paths.is_empty() {
        return Err(Error::Environment("没有选择要移入隔离区的文件".into()));
    }

    // 同一路径不能在一组中是保留项，又在另一组中被当作候选。遇到歧义不能靠插入顺序选择。
    let mut candidates = HashMap::new();
    for group in &report.groups {
        let keeper = group.files.iter().find(|f| f.keep);
        for file in &group.files {
            if candidates
                .insert(file.path.to_lowercase(), (group.tier, file, keeper))
                .is_some()
            {
                return Err(Error::Environment(
                    "去重结果存在重复路径，请重新扫描".into(),
                ));
            }
        }
    }

    let mut seen = std::collections::HashSet::new();
    let mut checked_keepers = std::collections::HashSet::new();
    let mut selected = Vec::new();
    for raw in &req.paths {
        let key = raw.to_lowercase();
        if !seen.insert(key.clone()) {
            continue;
        }
        let &(tier, file, keeper) = candidates
            .get(&key)
            .ok_or_else(|| Error::Environment(format!("路径不属于最近一次去重结果: {raw}")))?;
        if file.keep {
            return Err(Error::Environment(format!(
                "建议保留项不能移入隔离区: {raw}"
            )));
        }
        match tier {
            3 => {}
            4 if req.allow_similar => {}
            4 => {
                return Err(Error::Environment(format!(
                    "相似图需要单独确认后才能清理: {raw}"
                )));
            }
            _ => {
                return Err(Error::Environment(format!(
                    "只有完成全量哈希的完全重复项才能直接清理: {raw}"
                )));
            }
        }

        let keeper = keeper.ok_or_else(|| Error::Environment("缺少保留项，请重新扫描".into()))?;
        if checked_keepers.insert(&keeper.path) {
            keeper.check_unchanged()?;
        }
        file.check_unchanged()?;
        selected.push((file, keeper));
    }

    let mut moved_paths = std::collections::HashSet::new();
    let mut entries = Vec::new();
    let mut errors = Vec::new();
    let mut bytes = 0u64;
    for (file, keeper) in selected {
        // 云盘批量移动可能耗时数分钟。整批预检后仍要在每次移入前复核，避免期间丢失保留项。
        let result = keeper
            .check_unchanged()
            .and_then(|_| file.check_unchanged())
            .and_then(|_| trash::put(Path::new(&file.path), root, retain_days));
        match result {
            Ok(entry) => {
                moved_paths.insert(file.path.to_lowercase());
                bytes += file.bytes;
                entries.push(entry);
            }
            Err(e) => errors.push(serde_json::json!({
                "path": file.path,
                "error": e.to_string(),
            })),
        }
    }
    report.remove_paths(&moved_paths);
    let moved = entries.len();
    let failed = errors.len();
    Ok(serde_json::json!({
        "moved": moved,
        "failed": failed,
        "bytes": bytes,
        "entries": entries,
        "errors": errors,
        "stats": &report.stats,
    }))
}

// ---------- 隔离区 ----------

async fn get_trash(State(st): State<Shared>) -> Result<Json<serde_json::Value>> {
    let root = st.trash_root();
    let m = trash::TrashManifest::load(&root)?;
    let (count, bytes) = trash::usage(&root)?;
    // 配置里的 trash.path 习惯写正斜杠，Windows 上 join 出来就会是混合分隔符。
    // 界面直接显示这个字符串，统一成反斜杠，别让用户看到 `dst\.photosmith/trash`。
    let root_display = root.display().to_string().replace('/', "\\");
    Ok(Json(serde_json::json!({
        "root": root_display,
        "count": count,
        "bytes": bytes,
        "entries": m.entries,
        "retain_days": st.cfg().trash.retain_days,
    })))
}

#[derive(Deserialize)]
struct StoredReq {
    stored: String,
}

async fn post_trash_restore(
    State(st): State<Shared>,
    Json(req): Json<StoredReq>,
) -> Result<Json<serde_json::Value>> {
    let _task = TaskGuard::acquire(&st)?;
    let root = st.trash_root();
    let p = trash::restore(&req.stored, &root)?;
    Ok(Json(
        serde_json::json!({ "restored": p.display().to_string() }),
    ))
}

async fn post_trash_purge(
    State(st): State<Shared>,
    Json(req): Json<StoredReq>,
) -> Result<Json<serde_json::Value>> {
    let _task = TaskGuard::acquire(&st)?;
    trash::purge(&req.stored, &st.trash_root())?;
    Ok(Json(serde_json::json!({ "purged": true })))
}

#[derive(Deserialize, Default)]
struct ExpireReq {
    #[serde(default)]
    dry_run: bool,
}

async fn post_trash_expire(
    State(st): State<Shared>,
    body: Option<Json<ExpireReq>>,
) -> Result<Json<serde_json::Value>> {
    let _task = TaskGuard::acquire(&st)?;
    let dry = body.map(|b| b.0.dry_run).unwrap_or(false);
    let (n, bytes) = trash::purge_expired(&st.trash_root(), dry)?;
    Ok(Json(
        serde_json::json!({ "removed": n, "bytes": bytes, "dry_run": dry }),
    ))
}

// ---------- 预览 ----------

#[derive(Deserialize)]
struct PreviewQuery {
    path: String,
}

/// 缩略图代理。只允许读配置里 source/destination 之下的文件。
///
/// 必须 canonicalize 后再比较：`starts_with` 是词法前缀，`src/../secret.txt`
/// 会通过检查然后读到源目录外的任意文件。
async fn get_preview(State(st): State<Shared>, Query(q): Query<PreviewQuery>) -> Response {
    let c = st.cfg();
    let p = PathBuf::from(&q.path);

    if !p.is_file() {
        return (StatusCode::NOT_FOUND, "文件不存在").into_response();
    }
    let real = match p.canonicalize() {
        Ok(r) => r,
        Err(_) => return (StatusCode::NOT_FOUND, "文件不存在").into_response(),
    };
    let allowed = c
        .source
        .iter()
        .map(String::as_str)
        .chain(c.destination_roots())
        .filter_map(|root| Path::new(root).canonicalize().ok())
        .any(|root| real.starts_with(&root));

    if !allowed {
        return (StatusCode::FORBIDDEN, "路径不在允许范围内").into_response();
    }

    // 预览只服务图片：视频/RAW 走这里会整文件读进内存。
    let ext = real
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    let mime = match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "avif" => "image/avif",
        _ => {
            return (StatusCode::UNSUPPORTED_MEDIA_TYPE, "不支持的预览格式").into_response();
        }
    };
    // 超过 32 MiB 的图片不整块读入：那是缩略图代理，不是下载器。
    const MAX_PREVIEW: u64 = 32 * 1024 * 1024;
    if std::fs::metadata(&real).map(|m| m.len()).unwrap_or(0) > MAX_PREVIEW {
        return (StatusCode::PAYLOAD_TOO_LARGE, "图片过大，无法预览").into_response();
    }

    match std::fs::read(&real) {
        Ok(bytes) => (StatusCode::OK, [("content-type", mime)], bytes).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "读取失败").into_response(),
    }
}

// ---------- 报告 ----------

async fn get_report(State(st): State<Shared>) -> Result<Json<report::CostReport>> {
    let c = st.cfg();
    // 已有计划可能包含逐项跳过决策，重新扫描会丢失这些选择。
    let current = st.plan.lock().unwrap().clone();
    let plan = match current {
        Some(plan) => plan,
        None => {
            let opts = ScanOptions {
                use_index: false,
                concurrency: 0,
                read_exif: false,
            };
            scan::scan(&c, None, &opts)?.plan
        }
    };
    Ok(Json(report::build(
        &plan,
        c.verify.mode,
        c.verify.sample_bytes,
        report::suggested_rate(&c),
    )))
}

// ---------- 辅助 ----------

/// 公共字段在通道出口统一补齐：回调可能来自 rayon 工作线程，
/// 但这里的序号严格按 SSE 实际发出顺序递增，不受线程调度影响。
fn sse_common_fields(line: &str, seq: u64) -> String {
    let mut value = serde_json::from_str::<serde_json::Value>(line)
        .unwrap_or_else(|_| serde_json::json!({"type": "error", "message": line}));
    if let Some(obj) = value.as_object_mut() {
        obj.insert("v".into(), serde_json::json!(1));
        obj.insert(
            "ts".into(),
            serde_json::json!(
                chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            ),
        );
        obj.insert("seq".into(), serde_json::json!(seq));
    }
    json_line(&value)
}

fn json_line<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "{}".to_string())
}

/// 给 main.rs 用的错误转换。
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let code = match &self {
            Error::Config(_) | Error::Json(_) => StatusCode::BAD_REQUEST,
            Error::Environment(_) => StatusCode::BAD_REQUEST,
            Error::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Error::Db(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Error::Interrupted => StatusCode::CONFLICT,
            Error::Busy => StatusCode::CONFLICT,
        };
        let body = serde_json::json!({
            "error": self.to_string(),
            "code": code.as_u16(),
        });
        (code, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_validation_rejects_lookalike_hosts() {
        for value in [
            "http://127.0.0.1:8787",
            "http://localhost:8787",
            "https://photosmith.localhost",
            "tauri://localhost",
        ] {
            let origin = axum::http::HeaderValue::from_str(value).unwrap();
            assert!(allowed_origin(&origin), "{value}");
        }
        for value in [
            "http://127.0.0.1.attacker.test",
            "http://localhost.attacker.test",
            "https://photosmith.localhost.attacker.test",
            "tauri://attacker.test",
            "null",
        ] {
            let origin = axum::http::HeaderValue::from_str(value).unwrap();
            assert!(!allowed_origin(&origin), "{value}");
        }
    }

    #[tokio::test]
    async fn cross_site_requests_are_rejected_before_handlers() {
        use axum::http::Request;
        use tower::ServiceExt;

        let d = tempfile::tempdir().unwrap();
        let config_path = d.path().join("config.json");
        let config = serde_json::json!({
            "v": 1,
            "source": [d.path().join("src").display().to_string()],
            "destination": d.path().join("out").display().to_string(),
            "layout": {"directories": ["{yyyy}"]}
        });
        std::fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        let app = build_router(config_path, d.path().join("ui")).unwrap();

        let response = app
            .clone()
            .oneshot(
                Request::post("/api/apply/stop")
                    .header("origin", "http://127.0.0.1.attacker.test")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        let response = app
            .clone()
            .oneshot(
                Request::get("/api/state")
                    .header("sec-fetch-site", "cross-site")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        let response = app
            .oneshot(
                Request::post("/api/apply/stop")
                    .header("origin", "https://photosmith.localhost")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(response.status().is_success());
    }

    #[test]
    fn sse_frames_have_contiguous_sequence_and_timestamps() {
        for seq in 1..=3 {
            let value: serde_json::Value = serde_json::from_str(&sse_common_fields(
                "{\"type\":\"scan.progress\",\"dirs_done\":1}",
                seq,
            ))
            .unwrap();
            assert_eq!(value["v"], 1);
            assert_eq!(value["seq"], seq);
            assert!(value["ts"].as_str().unwrap().ends_with('Z'));
            assert_eq!(value["type"], "scan.progress");
        }
    }

    #[test]
    fn dedupe_trash_rechecks_every_keeper_before_moving_any_file() {
        let d = tempfile::tempdir().unwrap();
        let paths = ["a.jpg", "b.jpg", "c.jpg", "d.jpg"].map(|name| d.path().join(name));
        for (path, bytes) in paths.iter().zip([b"a", b"a", b"b", b"b"]) {
            std::fs::write(path, bytes).unwrap();
        }
        let mut report = dedupe::dedupe(&paths, &DedupeOptions::default()).unwrap();
        let root = d.path().join("trash");
        let req = DedupeTrashReq {
            paths: vec![
                paths[1].display().to_string(),
                paths[3].display().to_string(),
            ],
            allow_similar: false,
        };
        std::fs::remove_file(&paths[2]).unwrap();
        assert!(move_duplicates_to_trash(&mut report, &req, &root, 30).is_err());
        std::fs::write(&paths[2], b"changed").unwrap();
        assert!(move_duplicates_to_trash(&mut report, &req, &root, 30).is_err());
        std::fs::write(&paths[2], b"c").unwrap();
        let modified = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        std::fs::File::options()
            .write(true)
            .open(&paths[2])
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert!(move_duplicates_to_trash(&mut report, &req, &root, 30).is_err());
        assert_eq!(std::fs::read(&paths[1]).unwrap(), b"a");
        assert_eq!(std::fs::read(&paths[3]).unwrap(), b"b");
        assert!(!root.exists());
    }

    #[test]
    fn dedupe_trash_rejects_an_ambiguous_keeper_even_if_similar_confirmed() {
        let d = tempfile::tempdir().unwrap();
        let files = ["a.jpg", "b.jpg"].map(|name| d.path().join(name));
        for path in &files {
            std::fs::write(path, b"same").unwrap();
        }
        let mut report = dedupe::dedupe(&files, &DedupeOptions::default()).unwrap();
        let mut ambiguous = report.groups[0].clone();
        ambiguous.tier = 4;
        ambiguous.group_id += 1;
        for f in &mut ambiguous.files {
            f.keep = !f.keep;
        }
        report.groups.push(ambiguous);
        let req = DedupeTrashReq {
            paths: vec![files[0].display().to_string()],
            allow_similar: true,
        };
        assert!(move_duplicates_to_trash(&mut report, &req, &d.path().join("trash"), 30).is_err());
        assert!(files.iter().all(|p| p.exists()));
    }

    #[test]
    fn dedupe_trash_moves_only_candidates_and_restores_content() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        for name in ["a.jpg", "b.jpg", "c.jpg"] {
            std::fs::write(src.join(name), b"same-photo-content").unwrap();
        }
        let files: Vec<PathBuf> = ["a.jpg", "b.jpg", "c.jpg"]
            .iter()
            .map(|name| src.join(name))
            .collect();
        let mut report = dedupe::dedupe(&files, &DedupeOptions::default()).unwrap();
        let paths: Vec<String> = report.groups[0]
            .files
            .iter()
            .filter(|f| !f.keep)
            .map(|f| f.path.clone())
            .collect();
        assert_eq!(paths.len(), 2);

        let root = d.path().join("trash");
        let req = DedupeTrashReq {
            paths,
            allow_similar: false,
        };
        let out = move_duplicates_to_trash(&mut report, &req, &root, 30).unwrap();
        assert_eq!(out["moved"], 2);
        assert_eq!(out["failed"], 0);
        assert_eq!(trash::usage(&root).unwrap().0, 2);
        assert!(report.groups.is_empty());

        for entry in out["entries"].as_array().unwrap() {
            let restored = trash::restore(entry["stored"].as_str().unwrap(), &root).unwrap();
            assert_eq!(std::fs::read(restored).unwrap(), b"same-photo-content");
        }
    }

    #[tokio::test]
    async fn api_layout_preview_composes_atoms_and_reports_errors() {
        use axum::http::Request;
        use http_body_util::BodyExt;
        use tower::ServiceExt;

        let d = tempfile::tempdir().unwrap();
        let config_path = d.path().join("config.json");
        std::fs::write(
            &config_path,
            r#"{"v":1,"source":["src"],"destination":"dst","layout":{"directories":["{yyyy}"]}}"#,
        )
        .unwrap();
        let app = build_router(config_path, d.path().join("ui")).unwrap();
        let body = serde_json::json!({
            "directories": ["{device}", "{yyyy}", "{yyyy}-{MM}-{dd}"],
            "filename": "{HH}{mm}{ss}_{stem}.{ext}"
        });
        let response = app
            .clone()
            .oneshot(
                Request::post("/api/layout/preview")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(response.status().is_success());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let out: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(out["valid"], true);
        assert_eq!(out["placeholder"], true);
        assert_eq!(out["samples"][0]["directories"][2], "2025-12-24");
        assert_eq!(out["samples"][0]["filename"], "143207_P1020443.RW2");

        let response = app
            .oneshot(
                Request::post("/api/layout/preview")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        r#"{"directories":["{nonsense}"],"filename":"{original}"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let out: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(out["valid"], false);
        assert!(out["errors"][0].as_str().unwrap().contains("未知令牌"));
        assert_eq!(out["samples"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn api_dedupe_trash_and_restore_end_to_end() {
        use axum::http::Request;
        use http_body_util::BodyExt;
        use tower::ServiceExt;

        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src");
        let dst = d.path().join("out");
        std::fs::create_dir_all(&src).unwrap();
        for name in ["a.jpg", "b.jpg", "c.jpg"] {
            std::fs::write(src.join(name), b"same-photo-content").unwrap();
        }
        let config_path = d.path().join("config.json");
        let config = serde_json::json!({
            "v": 1,
            "source": [src.display().to_string()],
            "destination": dst.display().to_string(),
            "mode": "copy",
            "layout": {"directories": ["{yyyy}"]},
        });
        std::fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        let app = build_router(config_path, d.path().join("ui")).unwrap();

        let response = app
            .clone()
            .oneshot(
                Request::post("/api/dedupe")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from("{\"tier\":3}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(response.status().is_success());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        let events: Vec<serde_json::Value> = text
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        for (i, event) in events.iter().enumerate() {
            assert_eq!(event["seq"], (i + 1) as u64);
            assert_eq!(event["v"], 1);
            assert!(event["ts"].is_string());
        }
        let paths: Vec<String> = events
            .iter()
            .filter(|e| e["type"] == "dedupe.group")
            .flat_map(|e| e["files"].as_array().unwrap().clone())
            .filter(|f| f["keep"] == false)
            .map(|f| f["path"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(paths.len(), 2);

        let response = app
            .clone()
            .oneshot(
                Request::post("/api/dedupe/trash")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        serde_json::to_vec(&serde_json::json!({"paths": paths})).unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(response.status().is_success());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let out: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(out["moved"], 2);
        assert_eq!(out["failed"], 0);

        let response = app
            .clone()
            .oneshot(
                Request::get("/api/trash")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let list: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let entries = list["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        for entry in entries {
            let body = serde_json::json!({"stored": entry["stored"]});
            let response = app
                .clone()
                .oneshot(
                    Request::post("/api/trash/restore")
                        .header("content-type", "application/json")
                        .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert!(response.status().is_success());
        }
        for name in ["a.jpg", "b.jpg", "c.jpg"] {
            assert_eq!(
                std::fs::read(src.join(name)).unwrap(),
                b"same-photo-content"
            );
        }
    }

    #[test]
    fn dedupe_trash_rejects_unconfirmed_and_keeper_before_moving() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.jpg");
        let b = d.path().join("b.jpg");
        std::fs::write(&a, b"same").unwrap();
        std::fs::write(&b, b"same").unwrap();
        let mut report = dedupe::dedupe(
            &[a.clone(), b.clone()],
            &DedupeOptions {
                max_tier: 1,
                ..Default::default()
            },
        )
        .unwrap();
        let candidate = report.groups[0]
            .files
            .iter()
            .find(|f| !f.keep)
            .unwrap()
            .path
            .clone();
        let req = DedupeTrashReq {
            paths: vec![candidate],
            allow_similar: false,
        };
        assert!(move_duplicates_to_trash(&mut report, &req, &d.path().join("trash"), 30).is_err());
        assert!(a.exists() && b.exists());

        let mut report =
            dedupe::dedupe(&[a.clone(), b.clone()], &DedupeOptions::default()).unwrap();
        let keeper = report.groups[0]
            .files
            .iter()
            .find(|f| f.keep)
            .unwrap()
            .path
            .clone();
        let req = DedupeTrashReq {
            paths: vec![keeper],
            allow_similar: false,
        };
        assert!(move_duplicates_to_trash(&mut report, &req, &d.path().join("trash"), 30).is_err());
        assert!(a.exists() && b.exists());
    }

    #[tokio::test]
    async fn plan_decisions_are_per_item_and_atomic() {
        let d = tempfile::tempdir().unwrap();
        let cfg: Config = serde_json::from_str(
            r#"{"v":1,"source":["src"],"destination":"dst","layout":{"directories":["{yyyy}"]}}"#,
        )
        .unwrap();
        let items = (1..=3)
            .map(|id| scan::PlanItem {
                id,
                source: format!("src/{id}.jpg"),
                target: "dst/same.jpg".into(),
                bytes: 1,
                action: "copy",
                on_same_name: None,
                reason: "test".into(),
                conflict: Some("duplicate_name_in_plan".into()),
                skip: false,
                gps: None,
                place: None,
                device: None,
                meta: crate::meta::PhotoMeta::default(),
                mtime: 1,
                when: chrono::Utc::now(),
            })
            .collect::<Vec<_>>();
        let st = Arc::new(AppState {
            config_path: d.path().join("config.json"),
            config: Mutex::new(cfg),
            plan: Mutex::new(Some(scan::Plan {
                v: 1,
                created_at: "test".into(),
                config_digest: String::new(),
                source_digest: String::new(),
                summary: scan::PlanSummary {
                    items: 3,
                    bytes: 3,
                    conflicts: 3,
                    warnings: 0,
                    skipped: 0,
                },
                items,
                conflicts: Vec::new(),
                warnings: Vec::new(),
            })),
            dedupe: Mutex::new(None),
            cancel: Arc::new(AtomicBool::new(false)),
            busy: AtomicBool::new(false),
            frontend_dir: d.path().join("ui"),
        });

        let _ = post_plan_decisions(
            State(st.clone()),
            Json(PlanDecisionsReq {
                decisions: vec![
                    PlanDecision {
                        id: 2,
                        skip: false,
                        on_same_name: Some(config::SameName::Overwrite),
                    },
                    PlanDecision {
                        id: 3,
                        skip: false,
                        on_same_name: Some(config::SameName::AutoRename),
                    },
                ],
            }),
        )
        .await
        .unwrap();
        {
            let guard = st.plan.lock().unwrap();
            let plan = guard.as_ref().unwrap();
            assert_eq!(plan.items[0].on_same_name, None);
            assert_eq!(
                plan.items[1].on_same_name,
                Some(config::SameName::Overwrite)
            );
            assert_eq!(
                plan.items[2].on_same_name,
                Some(config::SameName::AutoRename)
            );
        }

        let result = post_plan_decisions(
            State(st.clone()),
            Json(PlanDecisionsReq {
                decisions: vec![
                    PlanDecision {
                        id: 2,
                        skip: true,
                        on_same_name: None,
                    },
                    PlanDecision {
                        id: 999,
                        skip: false,
                        on_same_name: Some(config::SameName::Overwrite),
                    },
                ],
            }),
        )
        .await;
        assert!(result.is_err());
        {
            let guard = st.plan.lock().unwrap();
            let plan = guard.as_ref().unwrap();
            assert!(!plan.items[1].skip, "未知 id 必须拒绝整批修改");
            assert_eq!(
                plan.items[1].on_same_name,
                Some(config::SameName::Overwrite)
            );
        }

        st.busy.store(true, Ordering::SeqCst);
        let result = post_plan_skip(
            State(st.clone()),
            Json(SkipReq {
                ids: vec![1],
                skip: true,
            }),
        )
        .await;
        assert!(matches!(result, Err(Error::Busy)));
        assert!(!st.plan.lock().unwrap().as_ref().unwrap().items[0].skip);
    }

    #[tokio::test]
    async fn config_update_uses_new_index_and_busy_rejects_mutation() {
        let d = tempfile::tempdir().unwrap();
        let first = d.path().join("first");
        let second = d.path().join("second");
        let config_path = d.path().join("config.json");
        let cfg: Config = serde_json::from_value(serde_json::json!({
            "v": 1,
            "source": [d.path().join("src").display().to_string()],
            "destination": first.display().to_string(),
            "layout": {"directories": ["{yyyy}"]}
        }))
        .unwrap();
        std::fs::write(&config_path, serde_json::to_vec(&cfg).unwrap()).unwrap();
        let st = Arc::new(AppState {
            config_path,
            config: Mutex::new(cfg.clone()),
            plan: Mutex::new(None),
            dedupe: Mutex::new(None),
            cancel: Arc::new(AtomicBool::new(false)),
            busy: AtomicBool::new(false),
            frontend_dir: d.path().join("ui"),
        });

        st.index().unwrap();
        assert!(first.join(".photosmith/trash/index.db").is_file());
        let mut updated = cfg.clone();
        updated.destination = second.display().to_string();
        let _ = put_config(State(st.clone()), Json(updated.clone()))
            .await
            .unwrap();
        st.index().unwrap();
        assert!(second.join(".photosmith/trash/index.db").is_file());

        st.busy.store(true, Ordering::SeqCst);
        let err = put_config(State(st.clone()), Json(cfg)).await.unwrap_err();
        assert!(matches!(err, Error::Busy));
        let persisted: Config =
            serde_json::from_slice(&std::fs::read(&st.config_path).unwrap()).unwrap();
        assert_eq!(persisted.destination, updated.destination);
    }

    #[tokio::test]
    async fn failed_scan_invalidates_old_plan_and_releases_task() {
        use http_body_util::BodyExt;

        let d = tempfile::tempdir().unwrap();
        let cfg: Config = serde_json::from_value(serde_json::json!({
            "v": 1,
            "source": [d.path().join("missing").display().to_string()],
            "destination": d.path().join("out").display().to_string(),
            "layout": {"directories": ["{yyyy}"]}
        }))
        .unwrap();
        let st = Arc::new(AppState {
            config_path: d.path().join("config.json"),
            config: Mutex::new(cfg),
            plan: Mutex::new(Some(scan::Plan {
                v: 1,
                created_at: "test".into(),
                config_digest: String::new(),
                source_digest: String::new(),
                summary: scan::PlanSummary {
                    items: 0,
                    bytes: 0,
                    conflicts: 0,
                    warnings: 0,
                    skipped: 0,
                },
                items: Vec::new(),
                conflicts: Vec::new(),
                warnings: Vec::new(),
            })),
            dedupe: Mutex::new(None),
            cancel: Arc::new(AtomicBool::new(false)),
            busy: AtomicBool::new(false),
            frontend_dir: d.path().join("ui"),
        });

        let response = post_scan(State(st.clone())).await.unwrap().into_response();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert!(String::from_utf8_lossy(&bytes).contains("源目录不存在"));
        assert!(st.plan.lock().unwrap().is_none());
        assert!(!st.busy.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn api_apply_stop_resume_uses_persistent_progress() {
        use axum::http::Request;
        use http_body_util::BodyExt;
        use tower::ServiceExt;

        fn events(text: &str) -> Vec<serde_json::Value> {
            text.lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .filter_map(|line| serde_json::from_str(line.trim()).ok())
                .collect()
        }

        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src");
        let dst = d.path().join("out");
        std::fs::create_dir_all(&src).unwrap();
        for i in 0..1000 {
            std::fs::write(src.join(format!("{i:04}.jpg")), vec![b'x'; 1024]).unwrap();
        }
        let config_path = d.path().join("config.json");
        let config = serde_json::json!({
            "v": 1,
            "source": [src.display().to_string()],
            "destination": dst.display().to_string(),
            "layout": {"directories": ["{yyyy}"], "filename": "{original}"},
            "mode": "move",
            "on_no_exif_time": "use_modified",
            "verify": {"mode": "none", "sample_bytes": 4096},
            "retry": {"max_attempts": 1, "base_delay_ms": 1, "max_delay_ms": 1}
        });
        std::fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        let app = build_router(config_path, d.path().join("ui")).unwrap();

        let response = app
            .clone()
            .oneshot(
                Request::post("/api/scan")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert!(String::from_utf8_lossy(&bytes).contains("scan.finished"));

        let response = app
            .clone()
            .oneshot(
                Request::post("/api/apply")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        let mut body = response.into_body();
        let mut first_events = Vec::new();
        let mut stopped = false;
        while let Some(frame) = body.frame().await {
            let frame = frame.unwrap();
            if let Some(data) = frame.data_ref() {
                for event in events(&String::from_utf8_lossy(data)) {
                    if event["type"] == "apply.item" && !stopped {
                        stopped = true;
                        let response = app
                            .clone()
                            .oneshot(
                                Request::post("/api/apply/stop")
                                    .header("content-type", "application/json")
                                    .body(axum::body::Body::from("{}"))
                                    .unwrap(),
                            )
                            .await
                            .unwrap();
                        assert!(response.status().is_success());
                    }
                    first_events.push(event);
                }
            }
        }
        let first_finish = first_events
            .iter()
            .find(|event| event["type"] == "apply.finished")
            .unwrap();
        assert_eq!(first_finish["exit_code"], 3);
        let completed = first_finish["ok"].as_u64().unwrap();
        assert!(completed > 0 && completed < 1000);
        assert!(dst.join(".photosmith/trash/apply.progress").exists());

        let response = app
            .clone()
            .oneshot(
                Request::post("/api/apply")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let second_events = events(&String::from_utf8_lossy(&bytes));
        let second_finish = second_events
            .iter()
            .find(|event| event["type"] == "apply.finished")
            .unwrap();
        assert_eq!(second_finish["exit_code"], 0);
        assert_eq!(second_finish["resumed"], completed);
        assert_eq!(second_finish["ok"], 1000 - completed);
        assert_eq!(second_finish["failed"], 0);
        assert!(!second_events.iter().any(|event| {
            event["type"] == "apply.item" && event["error_code"] == "src_missing"
        }));
    }

    #[tokio::test]
    async fn api_state_and_preview_reflect_file_type_routes() {
        use axum::http::Request;
        use http_body_util::BodyExt;
        use tower::ServiceExt;

        let d = tempfile::tempdir().unwrap();
        let config_path = d.path().join("config.json");
        let raw_root = d.path().join("raw-out");
        let config = serde_json::json!({
            "v": 1,
            "source": [d.path().join("src").display().to_string()],
            "destination": d.path().join("out").display().to_string(),
            "layout": {"directories": ["{yyyy}"]},
            "routes": [{"file_type": "raw", "destination": raw_root.display().to_string()}]
        });
        std::fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        let app = build_router(config_path, d.path().join("ui")).unwrap();

        let response = app
            .clone()
            .oneshot(
                Request::get("/api/state")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let state: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(state["routes"][0]["file_type"], "raw");
        assert_eq!(
            state["routes"][0]["destination"],
            raw_root.display().to_string()
        );

        let body = serde_json::json!({
            "directories": ["{yyyy}"],
            "filename": "{original}"
        });
        let response = app
            .oneshot(
                Request::post("/api/layout/preview")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let preview: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(preview["valid"], true);
        let target = preview["samples"][0]["target"].as_str().unwrap();
        assert!(Path::new(target).starts_with(&raw_root), "{target}");
    }
}
