pub mod auth;
pub mod browse;
pub mod caniuse;
pub mod config;
pub mod credentials;
pub mod edit;
pub mod history;
pub mod media;
pub mod media_process;
pub mod metadata;
pub mod playlists;
pub mod review;
pub mod scan;
pub mod syncer;
pub mod translate;
pub mod version;
pub mod work_files;

use crate::auth::api_auth_middleware;
use crate::state::AppState;
use axum::extract::{DefaultBodyLimit, Request};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::Router;
use std::path::PathBuf;
use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate};
use tower_http::compression::CompressionLayer;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

async fn security_headers_middleware(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    headers
        .entry(header::X_CONTENT_TYPE_OPTIONS)
        .or_insert_with(|| HeaderValue::from_static("nosniff"));
    headers
        .entry(header::REFERRER_POLICY)
        .or_insert_with(|| HeaderValue::from_static("no-referrer"));
    headers
        .entry(header::X_FRAME_OPTIONS)
        .or_insert_with(|| HeaderValue::from_static("SAMEORIGIN"));
    res
}

async fn health() -> impl IntoResponse {
    (StatusCode::OK, "OK")
}

async fn legacy_me_redirect() -> Redirect {
    Redirect::temporary("/api/auth/me")
}

pub fn build_router(state: AppState, public_dir: Option<PathBuf>) -> Router {
    let api_router = Router::new()
        .route("/health", get(health))
        .route("/me", get(legacy_me_redirect))
        .nest("/auth", auth::router())
        .nest("/credentials", credentials::router())
        .nest("/version", version::router())
        .nest("/config", config::router())
        .nest("/media", media::router())
        .nest("/review", review::router())
        .nest("/histroy", history::router())
        .nest("/history", history::router())
        .nest("/playlists", playlists::router())
        .nest("/lyric", translate::router())
        .nest("/edit", edit::router())
        .nest("/syncer", syncer::router())
        .nest("/scan", scan::router())
        .nest("/browse", browse::router())
        .nest("/caniuse", caniuse::router())
        .nest("/files", work_files::router())
        .merge(metadata::router())
        .layer(middleware::from_fn_with_state(
            state.clone(),
            api_auth_middleware,
        ));

    let mut app = Router::new().nest("/api", api_router).with_state(state);

    // 托管前端静态资源 + SPA History Fallback（/api/* 不会落入 fallback）
    if let Some(dir) = public_dir {
        if dir.is_dir() {
            let index_file = dir.join("index.html");
            let service = ServeDir::new(&dir).fallback(ServeFile::new(index_file));
            app = app.fallback_service(service);
        }
    }

    // 默认请求体上限收紧为 4 MiB；仅大文件/封面上传路由按需放宽（/files/:id/upload 512 MiB、/edit/img/:id 25 MiB、/playlists/:id/cover 10 MiB）
    // 禁止对音频/视频/图片/二进制流（含封面、KWAV 波形、PDF、压缩包）启用 gzip，避免剥离 Content-Length/Accept-Ranges 破坏 iOS 播放与拖动，也避免对已压缩图片白耗 CPU/内存
    let compress_predicate = DefaultPredicate::new()
        .and(NotForContentType::const_new("audio/"))
        .and(NotForContentType::const_new("video/"))
        .and(NotForContentType::const_new("image/"))
        .and(NotForContentType::const_new("application/octet-stream"))
        .and(NotForContentType::const_new("application/pdf"))
        .and(NotForContentType::const_new("application/zip"));

    // 仅记录 method + path，避免将 query 中的 ?token= / ?apiKey= 凭据写入日志
    let trace_layer = TraceLayer::new_for_http().make_span_with(|req: &axum::http::Request<_>| {
        tracing::debug_span!(
            "http_request",
            method = %req.method(),
            path = %req.uri().path(),
        )
    });

    app.layer(DefaultBodyLimit::max(4 * 1024 * 1024))
        .layer(middleware::from_fn(security_headers_middleware))
        .layer(CompressionLayer::new().compress_when(compress_predicate))
        .layer(CorsLayer::permissive())
        .layer(trace_layer)
}
