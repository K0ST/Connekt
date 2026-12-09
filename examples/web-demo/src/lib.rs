use axum::http::header;
use axum::response::Html;
use axum::routing::get;
use axum::Router;
use connekt_runtime::DaemonState;
use std::sync::Arc;

const INDEX_HTML: &str = include_str!("../index.html");
const MOBILE_HTML: &str = include_str!("../mobile.html");
const DEMO_RENDERERS_JS: &str = include_str!("../demo-renderers.js");
const FILE_DROP_JS: &str = include_str!("../demo/file-drop.js");

/// Control-plane route hosting the interactive Web Debugger UI (`/`).
pub fn demo_control_routes() -> Router<Arc<DaemonState>> {
    Router::new().route("/", get(|| async { Html(INDEX_HTML) }))
}

/// Device-facing routes hosting the Browser Companion (`/m`) and demo helper scripts.
pub fn demo_device_routes() -> Router<Arc<DaemonState>> {
    Router::new()
        .route("/m", get(|| async { Html(MOBILE_HTML) }))
        .route(
            "/demo/renderers.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
                    DEMO_RENDERERS_JS,
                )
            }),
        )
        .route(
            "/demo/file-drop.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
                    FILE_DROP_JS,
                )
            }),
        )
}
