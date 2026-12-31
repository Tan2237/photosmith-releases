//! 双击启动的桌面外壳：无边框原生窗口 + 内嵌 WebView。
//!
//! 界面仍然是 `ui/` 里的那份前端，数据走自定义协议与事件桥，但用户看到的是
//! 一个没有系统标题栏的独立窗口，标题栏、最小化/最大化/关闭都由前端自己画。
//!
//! 为什么不用 Electron/Tauri：Electron 光运行时就是 100 MB 起步，
//! 这里用 `tao`（窗口）+ `wry`（WebView2）在 Windows 上直接复用系统自带的
//! Edge 内核，产物只多几 MB。`docs/05` 里已有这个方向的评估。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures_util::StreamExt;
use http_body_util::BodyExt;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{CursorIcon, Icon, ResizeDirection, WindowBuilder};
use tower::ServiceExt;
use wry::http::{Request, Response};
use wry::WebViewBuilder;

use photosmith::server;

/// 前端通过 `window.ipc.postMessage` 发来的窗口指令。
#[derive(Debug)]
enum UserEvent {
    Minimize,
    Maximize,
    Close,
    DragWindow,
    /// 在边缘按下：开始拉伸。坐标是 CSS 像素。
    Resize(f64, f64),
    /// 悬停在边缘：换光标。坐标是 CSS 像素。
    Cursor(f64, f64),
    /// 长任务的 SSE 原始数据块与结束信号，转交给前端解析器。
    StreamChunk(u64, String),
    StreamEnd(u64, Option<String>),
}

/// 边缘多少像素内算「可拉伸」。和前端保持一致。
const EDGE: f64 = 6.0;

/// 命中测试：给定物理像素坐标，返回该点属于哪条边/角。
fn hit_test(
    size: tao::dpi::PhysicalSize<u32>,
    x: f64,
    y: f64,
    scale: f64,
) -> Option<ResizeDirection> {
    let w = size.width as f64;
    let h = size.height as f64;
    let edge = EDGE * scale;

    let left = x < edge;
    let right = x > w - edge;
    let top = y < edge;
    let bottom = y > h - edge;

    match (top, bottom, left, right) {
        (true, _, true, _) => Some(ResizeDirection::NorthWest),
        (true, _, _, true) => Some(ResizeDirection::NorthEast),
        (_, true, true, _) => Some(ResizeDirection::SouthWest),
        (_, true, _, true) => Some(ResizeDirection::SouthEast),
        (true, ..) => Some(ResizeDirection::North),
        (_, true, ..) => Some(ResizeDirection::South),
        (_, _, true, _) => Some(ResizeDirection::West),
        (_, _, _, true) => Some(ResizeDirection::East),
        _ => None,
    }
}

fn cursor_for(dir: Option<ResizeDirection>) -> CursorIcon {
    match dir {
        Some(ResizeDirection::North) => CursorIcon::NResize,
        Some(ResizeDirection::South) => CursorIcon::SResize,
        Some(ResizeDirection::West) => CursorIcon::WResize,
        Some(ResizeDirection::East) => CursorIcon::EResize,
        Some(ResizeDirection::NorthWest) => CursorIcon::NwResize,
        Some(ResizeDirection::NorthEast) => CursorIcon::NeResize,
        Some(ResizeDirection::SouthWest) => CursorIcon::SwResize,
        Some(ResizeDirection::SouthEast) => CursorIcon::SeResize,
        None => CursorIcon::Default,
    }
}

fn native_drop_script(path: &Path) -> String {
    let path = serde_json::to_string(&path.display().to_string()).unwrap_or_else(|_| "\"\"".into());
    format!("window.__photosmithNativeDrop && window.__photosmithNativeDrop({path})")
}

/// 起桌面窗口。阻塞直到窗口关闭。
pub fn run(config: PathBuf, ui: PathBuf, _port: u16) -> Result<(), Box<dyn std::error::Error>> {
    // 桌面模式只创建内存路由与异步运行时，不绑定任何 TCP 端口。
    let runtime = Arc::new(tokio::runtime::Runtime::new()?);
    let app = server::build_router(config, ui.clone())?;

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("PhotoSmith · 照片整理")
        .with_decorations(false)
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(LogicalSize::new(960.0, 620.0))
        // 窗口与任务栏的图标不能指望 exe 资源自动生效：无边框窗口的
        // 标题栏是前端画的，但任务栏/Alt-Tab 取的是窗口图标。
        .with_window_icon(window_icon())
        .build(&event_loop)?;

    // Win11：让系统给无边框窗口切圆角。Win10 会忽略，仍然是干净的直角。
    #[cfg(windows)]
    {
        use tao::platform::windows::WindowExtWindows;
        let hwnd = window.hwnd();
        round_corners(hwnd);
    }

    // 系统也能改窗口状态（Win+↑ 吸附、双击任务栏还原）。
    // 前端靠 data-maximized 决定画「最大化」还是「还原」图标，所以状态变化要同步回去。
    let mut synced_maximized = window.is_maximized();

    let proxy = event_loop.create_proxy();
    let protocol_proxy = proxy.clone();
    let ipc = move |req: Request<String>| {
        let body = req.body();
        let Some((kind, rest)) = body.split_once(':') else {
            match body.to_string().as_str() {
                "minimize" => {
                    let _ = proxy.send_event(UserEvent::Minimize);
                }
                "maximize" => {
                    let _ = proxy.send_event(UserEvent::Maximize);
                }
                "close" => {
                    let _ = proxy.send_event(UserEvent::Close);
                }
                // 只允许打开固定发布页和本地资源目录，网页和更新接口都不能指定外部命令或路径。
                "open_releases" => {
                    let _ = open::that_detached(
                        "https://github.com/Tan2237/photosmith-releases/releases",
                    );
                }
                "open_bundle" => {
                    if ui.is_dir() {
                        let _ = open::that_detached(&ui);
                    }
                }
                "drag_window" => {
                    let _ = proxy.send_event(UserEvent::DragWindow);
                }
                _ => {}
            }
            return;
        };

        let coords: Vec<f64> = rest
            .split(',')
            .filter_map(|s| s.trim().parse::<f64>().ok())
            .collect();
        if coords.len() != 2 {
            return;
        }
        match kind {
            "resize" => {
                let _ = proxy.send_event(UserEvent::Resize(coords[0], coords[1]));
            }
            "cursor" => {
                let _ = proxy.send_event(UserEvent::Cursor(coords[0], coords[1]));
            }
            _ => {}
        }
    };

    let url = "https://photosmith.localhost/";
    // WebView2 的数据目录默认放在 exe 旁边（photosmith.exe.WebView2），
    // 双击运行会污染发布目录、也会被打进 zip。放到用户缓存目录。
    let data_dir = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .map(|p| p.join("PhotoSmith").join("WebView2"))
        .unwrap_or_else(|| std::path::PathBuf::from(".photosmith-webview2"));
    if std::fs::create_dir_all(&data_dir).is_err() {
        // 目录建不出来时退回默认位置，窗口还能开。
    }
    let mut context = wry::WebContext::new(Some(data_dir));
    let protocol_app = app.clone();
    let protocol_runtime = runtime.clone();

    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(url)
        .with_ipc_handler(ipc)
        .with_asynchronous_custom_protocol(
            "photosmith".into(),
            move |_, request, responder| {
                handle_protocol_request(
                    protocol_app.clone(),
                    protocol_runtime.clone(),
                    protocol_proxy.clone(),
                    request,
                    responder,
                );
            },
        )
        // 显式标记「我在桌面外壳里」：不依赖 wry 注入 window.ipc 的时机，
        // 前端据此决定是否画自绘标题栏按钮。
        .with_initialization_script(
            "window.__PHOTOSMITH_DESKTOP__ = true;\n             window.addEventListener('error', function (e) {\n               try { window.ipc && window.ipc.postMessage('jserror:' + (e.message || 'unknown')); } catch (x) {}\n             });",
        )
        // 窗口背景先铺成界面底色，避免加载时闪一下白。
        .with_background_color((247, 248, 250, 255));

    // 关掉浏览器专属快捷键与默认右键菜单，让窗口更像原生程序。
    #[cfg(windows)]
    let builder = {
        use wry::WebViewBuilderExtWindows;
        builder
            .with_https_scheme(true)
            .with_browser_accelerator_keys(false)
            .with_default_context_menus(false)
    };

    let mut webview = Some(builder.build(&window)?);

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            }
            | Event::UserEvent(UserEvent::Close) => {
                let _ = webview.take();
                *control_flow = ControlFlow::Exit;
            }

            Event::UserEvent(UserEvent::StreamChunk(id, chunk)) => {
                if let Some(wv) = webview.as_ref() {
                    let data = serde_json::to_string(&chunk).unwrap_or_else(|_| "\"\"".into());
                    let _ = wv.evaluate_script(&format!(
                        "window.__photosmithStreamData && window.__photosmithStreamData({id},{data})"
                    ));
                }
            }
            Event::UserEvent(UserEvent::StreamEnd(id, error)) => {
                if let Some(wv) = webview.as_ref() {
                    let error = serde_json::to_string(&error).unwrap_or_else(|_| "null".into());
                    let _ = wv.evaluate_script(&format!(
                        "window.__photosmithStreamEnd && window.__photosmithStreamEnd({id},{error})"
                    ));
                }
            }
            Event::UserEvent(UserEvent::Minimize) => window.set_minimized(true),
            Event::UserEvent(UserEvent::Maximize) => {
                let maximize = !window.is_maximized();
                window.set_maximized(maximize);
            }
            Event::UserEvent(UserEvent::DragWindow) => {
                let _ = window.drag_window();
            }
            Event::UserEvent(UserEvent::Resize(x, y)) => {
                let scale = window.scale_factor();
                let size = window.inner_size();
                if let Some(dir) = hit_test(size, x * scale, y * scale, scale) {
                    let _ = window.drag_resize_window(dir);
                }
            }
            Event::UserEvent(UserEvent::Cursor(x, y)) => {
                let scale = window.scale_factor();
                let size = window.inner_size();
                let dir = hit_test(size, x * scale, y * scale, scale);
                window.set_cursor_icon(cursor_for(dir));
            }
            Event::WindowEvent {
                event: WindowEvent::DroppedFile(path),
                ..
            } => {
                if let Some(wv) = webview.as_ref() {
                    let _ = wv.evaluate_script(&native_drop_script(&path));
                    let _ = wv.evaluate_script(
                        "window.__photosmithNativeDragState && window.__photosmithNativeDragState(false)",
                    );
                }
            }
            Event::WindowEvent {
                event: WindowEvent::HoveredFile(_),
                ..
            } => {
                if let Some(wv) = webview.as_ref() {
                    let _ = wv.evaluate_script(
                        "window.__photosmithNativeDragState && window.__photosmithNativeDragState(true)",
                    );
                }
            }
            Event::WindowEvent {
                event: WindowEvent::HoveredFileCancelled,
                ..
            } => {
                if let Some(wv) = webview.as_ref() {
                    let _ = wv.evaluate_script(
                        "window.__photosmithNativeDragState && window.__photosmithNativeDragState(false)",
                    );
                }
            }
            Event::WindowEvent {
                event: WindowEvent::Resized(_),
                ..
            } => {
                // 系统吸附、Win+↑、双击任务栏都可能改状态，这里统一兜住。
                let now = window.is_maximized();
                if now != synced_maximized {
                    synced_maximized = now;
                    if let Some(wv) = webview.as_ref() {
                        let _ = wv.evaluate_script(&format!(
                            "document.documentElement.dataset.maximized = '{}';",
                            if now { 1 } else { 0 }
                        ));
                    }
                }
            }
            _ => {}
        }
    });
}

fn handle_protocol_request(
    app: axum::Router,
    runtime: Arc<tokio::runtime::Runtime>,
    proxy: EventLoopProxy<UserEvent>,
    request: Request<Vec<u8>>,
    responder: wry::RequestAsyncResponder,
) {
    let stream_id = request
        .headers()
        .get("x-photosmith-stream-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|_| {
            request
                .headers()
                .get("accept")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .contains("text/event-stream")
        });

    if let Some(id) = stream_id {
        responder.respond(Response::builder().status(202).body(Vec::new()).unwrap());
        runtime.spawn(async move {
            stream_response(app, request, id, proxy).await;
        });
    } else {
        runtime.spawn(async move {
            respond_protocol(app, request, responder).await;
        });
    }
}

async fn dispatch(
    app: axum::Router,
    request: Request<Vec<u8>>,
) -> Result<Response<axum::body::Body>, String> {
    let (parts, body) = request.into_parts();
    let request = Request::from_parts(parts, axum::body::Body::from(body));
    app.oneshot(request).await.map_err(|e| e.to_string())
}

async fn respond_protocol(
    app: axum::Router,
    request: Request<Vec<u8>>,
    responder: wry::RequestAsyncResponder,
) {
    let response = match dispatch(app, request).await {
        Ok(r) => r,
        Err(e) => Response::builder()
            .status(500)
            .body(axum::body::Body::from(e))
            .unwrap(),
    };
    let (parts, body) = response.into_parts();
    match body.collect().await {
        Ok(bytes) => responder.respond(Response::from_parts(parts, bytes.to_bytes().to_vec())),
        Err(e) => responder.respond(
            Response::builder()
                .status(500)
                .body(e.to_string().into_bytes())
                .unwrap(),
        ),
    }
}

async fn stream_response(
    app: axum::Router,
    request: Request<Vec<u8>>,
    id: u64,
    proxy: EventLoopProxy<UserEvent>,
) {
    let mut error = None;
    match dispatch(app, request).await {
        Ok(response) if response.status().is_success() => {
            let mut body = response.into_body().into_data_stream();
            let mut pending = Vec::new();
            while let Some(chunk) = body.next().await {
                match chunk {
                    Ok(bytes) => {
                        pending.extend_from_slice(&bytes);
                        while let Some(pos) = pending.windows(2).position(|w| w == [10, 10]) {
                            let frame: Vec<u8> = pending.drain(..pos + 2).collect();
                            let text = String::from_utf8_lossy(&frame).into_owned();
                            let _ = proxy.send_event(UserEvent::StreamChunk(id, text));
                        }
                    }
                    Err(e) => {
                        error = Some(e.to_string());
                        break;
                    }
                }
            }
            if !pending.is_empty() {
                let text = String::from_utf8_lossy(&pending).into_owned();
                let _ = proxy.send_event(UserEvent::StreamChunk(id, text));
            }
        }
        Ok(response) => {
            let status = response.status();
            let text = response
                .into_body()
                .collect()
                .await
                .map(|b| String::from_utf8_lossy(&b.to_bytes()).into_owned())
                .unwrap_or_default();
            error = Some(format!("HTTP {status}: {text}"));
        }
        Err(e) => error = Some(e),
    }
    let _ = proxy.send_event(UserEvent::StreamEnd(id, error));
}

/// 窗口图标在编译期嵌入，运行时不依赖 exe 旁边还有 assets 目录。
/// 用 256px 一档，Windows 会自己缩到任务栏需要的尺寸。
fn window_icon() -> Option<Icon> {
    const PNG: &[u8] = include_bytes!("../assets/icon-256.png");
    let img = image::load_from_memory_with_format(PNG, image::ImageFormat::Png).ok()?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Icon::from_rgba(rgba.into_raw(), w, h).ok()
}

/// Win11 的圆角偏好。属性号 33 = DWMWA_WINDOW_CORNER_PREFERENCE，值 2 = DWMWCP_ROUND。
#[cfg(windows)]
fn round_corners(hwnd: isize) {
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(hwnd: isize, attr: u32, value: *const i32, size: u32) -> i32;
    }

    let preference: i32 = 2;
    // SAFETY: 只传一个局部 i32 的指针，长度与声明一致；失败时系统原样保留直角。
    unsafe {
        DwmSetWindowAttribute(hwnd, 33, &preference, std::mem::size_of::<i32>() as u32);
    }
}

/// 解析 exe 同目录的配置与前端。双击启动时 cwd 不可靠，只认 exe 位置。
pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(w: u32, h: u32, x: f64, y: f64) -> Option<ResizeDirection> {
        hit_test(tao::dpi::PhysicalSize::new(w, h), x, y, 1.0)
    }

    #[test]
    fn corners_win_over_edges() {
        assert_eq!(hit(800, 600, 1.0, 1.0), Some(ResizeDirection::NorthWest));
        assert_eq!(hit(800, 600, 799.0, 1.0), Some(ResizeDirection::NorthEast));
        assert_eq!(hit(800, 600, 1.0, 599.0), Some(ResizeDirection::SouthWest));
        assert_eq!(
            hit(800, 600, 799.0, 599.0),
            Some(ResizeDirection::SouthEast)
        );
    }

    #[test]
    fn edges_inside_bounds() {
        assert_eq!(hit(800, 600, 400.0, 2.0), Some(ResizeDirection::North));
        assert_eq!(hit(800, 600, 400.0, 598.0), Some(ResizeDirection::South));
        assert_eq!(hit(800, 600, 2.0, 300.0), Some(ResizeDirection::West));
        assert_eq!(hit(800, 600, 798.0, 300.0), Some(ResizeDirection::East));
    }

    #[test]
    fn interior_is_not_a_resize_zone() {
        assert_eq!(hit(800, 600, 400.0, 300.0), None);
        // 边界值：正好落在阈值上仍算内部，避免边缘 1px 内全是拉伸区。
        assert_eq!(hit(800, 600, EDGE, 300.0), None);
        assert_eq!(hit(800, 600, EDGE + 0.5, 300.0), None);
    }

    #[test]
    fn high_dpi_scales_the_edge_band() {
        // 200% 缩放下，6 CSS px 的边 = 12 物理 px。
        let size = tao::dpi::PhysicalSize::new(1600, 1200);
        assert_eq!(
            hit_test(size, 11.0, 600.0, 2.0),
            Some(ResizeDirection::West)
        );
        assert_eq!(hit_test(size, 13.0, 600.0, 2.0), None);
    }

    #[test]
    fn native_drop_script_json_escapes_windows_path() {
        let path = PathBuf::from("C:/").join("tmp").join("a\"b");
        let script = native_drop_script(&path);
        assert!(script.starts_with("window.__photosmithNativeDrop"));
        assert!(script.contains("\\\\"), "{script}");
        assert!(script.contains("\\\""), "{script}");
    }

    #[test]
    fn every_direction_has_a_cursor() {
        for dir in [
            ResizeDirection::North,
            ResizeDirection::South,
            ResizeDirection::West,
            ResizeDirection::East,
            ResizeDirection::NorthWest,
            ResizeDirection::NorthEast,
            ResizeDirection::SouthWest,
            ResizeDirection::SouthEast,
        ] {
            assert!(!matches!(cursor_for(Some(dir)), CursorIcon::Default));
        }
        assert!(matches!(cursor_for(None), CursorIcon::Default));
    }
}
