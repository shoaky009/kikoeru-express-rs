use crate::auth::{require_admin, AuthUser};
use crate::db::tracks::get_track_row;
use crate::db::translate::{list_translate_tasks, AI_LYRIC_STATUS_SUCCESS};
use crate::error::{AppError, AppResult};
use crate::fs::audio_cache::gen_transcode_output_path;
use crate::fs::audio_proc::empty_loudnorm_with_i;
use crate::fs::lyric::{
    audio_lyric_match_level, detect_and_decode_text, format_vtt, parse_lrc, parse_srt_or_vtt,
    LyricLine,
};
use crate::fs::provider::{MediaMode, MediaTarget};
use crate::fs::tracks::{ext_lower, get_track_list, is_supported_media_ext};
use crate::routes::media_process::{
    self, start_loudnorm_task, start_transcode_task, track_task_key, transcode_task_key,
    wait_task_done, RESULT_WAIT_DEFAULT_MS,
};
use crate::state::AppState;
use axum::extract::{Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tower::ServiceExt;
use tower_http::services::ServeFile;

const SUPPORTED_LYRIC_EXTS: &[&str] = &[".lrc", ".srt", ".vtt"];

fn join_offload(base: &str, parts: &[&str]) -> String {
    let mut out = base.trim_end_matches('/').to_string();
    for p in parts {
        let t = p.trim_matches('/');
        if !t.is_empty() {
            out.push('/');
            out.push_str(t);
        }
    }
    out
}

async fn resolve_work_and_track(
    state: &AppState,
    work_id: i64,
    seq: i64,
) -> AppResult<(
    crate::fs::provider::WorkLocation,
    crate::db::tracks::TrackRow,
)> {
    let work = sqlx::query("SELECT root_folder, dir FROM t_work WHERE id = ?")
        .bind(work_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| AppError::not_found(format!("作品 id={work_id} 不存在")))?;
    let rf: String = work.get("root_folder");
    let dir: String = work.get("dir");
    let loc = state.providers.resolve_work(&rf, &dir).await?;

    // 热路径直接点查 t_track；仅当表为空时才回退一次 get_track_list 惰性 seed
    let row = match get_track_row(&state.db, work_id, seq).await? {
        Some(r) => r,
        None => {
            let cache_dir = state.config.read().await.audio_cache_folder_dir.clone();
            let _ = get_track_list(&state.db, &cache_dir, work_id, &loc, false).await?;
            get_track_row(&state.db, work_id, seq)
                .await?
                .ok_or_else(|| AppError::not_found(format!("找不到 track: {work_id}/{seq}")))?
        }
    };
    Ok((loc, row))
}

/// 防止作品目录中可能包含的 HTML/SVG/XML 等主动文档在同源上下文执行脚本窃取 JWT。
/// 对 PDF 保留浏览器内置阅读器所需的 `object-src 'self'`，其余内联文件施加严格 `sandbox`。
pub(crate) fn apply_inline_sandbox_csp(res: &mut Response) {
    let is_pdf = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("application/pdf"));
    let policy = if is_pdf {
        "default-src 'none'; object-src 'self'"
    } else {
        "default-src 'none'; sandbox"
    };
    res.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(policy),
    );
}

pub(crate) async fn serve_local_file(
    path: PathBuf,
    req: Request,
    content_type_override: Option<&str>,
    attachment_name: Option<&str>,
) -> AppResult<Response> {
    let Ok(resp) = ServeFile::new(&path).oneshot(req).await;
    let mut res = resp.into_response();

    if let Some(ct) = content_type_override {
        if let Ok(val) = HeaderValue::from_str(ct) {
            res.headers_mut().insert(header::CONTENT_TYPE, val);
        }
    }
    if let Some(name) = attachment_name {
        let encoded = urlencoding::encode(name);
        let disp = format!("attachment; filename*=UTF-8''{encoded}");
        if let Ok(val) = HeaderValue::from_str(&disp) {
            res.headers_mut().insert(header::CONTENT_DISPOSITION, val);
        }
    } else {
        apply_inline_sandbox_csp(&mut res);
    }
    Ok(res)
}

async fn stream_track(
    State(state): State<AppState>,
    AxumPath((work_id, seq)): AxumPath<(i64, i64)>,
    req: Request,
) -> AppResult<Response> {
    let (loc, row) = resolve_work_and_track(&state, work_id, seq).await?;
    let rel_path = loc.to_root_rel_path(&row.rel_path);
    let is_text = row.ext == ".txt" || row.ext == ".lrc";

    let target = loc
        .provider
        .resolve_media(&rel_path, MediaMode::Stream)
        .await?;
    match target {
        MediaTarget::Redirect(url) => {
            if is_text {
                let bytes = loc.provider.read_file(&rel_path).await?;
                let (decoded, _enc) = detect_and_decode_text(&bytes);
                return Ok((
                    StatusCode::OK,
                    [(
                        header::CONTENT_TYPE,
                        HeaderValue::from_static("text/plain; charset=utf-8"),
                    )],
                    decoded,
                )
                    .into_response());
            }
            Ok(Redirect::temporary(&url).into_response())
        }
        MediaTarget::Local(path) => {
            if is_text {
                let bytes = tokio::fs::read(&path).await?;
                let (decoded, _enc) = detect_and_decode_text(&bytes);
                return Ok((
                    StatusCode::OK,
                    [(
                        header::CONTENT_TYPE,
                        HeaderValue::from_static("text/plain; charset=utf-8"),
                    )],
                    decoded,
                )
                    .into_response());
            }

            let cfg = state.config.read().await;
            if cfg.offload_media {
                let offload_url = join_offload(
                    &cfg.offload_stream_path,
                    &[&loc.root_folder_name, &loc.work_rel_path, &row.rel_path],
                );
                return Ok(Redirect::temporary(&offload_url).into_response());
            }
            drop(cfg);

            // iOS 不支持 audio/x-flac，强制返回 audio/flac
            let ct = if row.ext == ".flac" {
                Some("audio/flac")
            } else {
                None
            };
            serve_local_file(path, req, ct, None).await
        }
    }
}

async fn download_track(
    State(state): State<AppState>,
    AxumPath((work_id, seq)): AxumPath<(i64, i64)>,
    req: Request,
) -> AppResult<Response> {
    let (loc, row) = resolve_work_and_track(&state, work_id, seq).await?;
    let rel_path = loc.to_root_rel_path(&row.rel_path);
    let target = loc
        .provider
        .resolve_media(&rel_path, MediaMode::Download)
        .await?;

    match target {
        MediaTarget::Redirect(url) => Ok(Redirect::temporary(&url).into_response()),
        MediaTarget::Local(path) => {
            let cfg = state.config.read().await;
            if cfg.offload_media {
                let offload_url = join_offload(
                    &cfg.offload_download_path,
                    &[&loc.root_folder_name, &loc.work_rel_path, &row.rel_path],
                );
                return Ok(Redirect::temporary(&offload_url).into_response());
            }
            drop(cfg);
            let file_name = row.rel_path.rsplit('/').next().unwrap_or(&row.rel_path);
            serve_local_file(path, req, None, Some(file_name)).await
        }
    }
}

fn strip_lyric_and_media_ext(filename: &str) -> String {
    let without_lrc = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename);
    let inner_ext = ext_lower(without_lrc);
    if is_supported_media_ext(&inner_ext) {
        Path::new(without_lrc)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(without_lrc)
            .to_string()
    } else {
        without_lrc.to_string()
    }
}

async fn match_lyrics_for_track(
    state: &AppState,
    work_id: i64,
    seq: i64,
) -> AppResult<(crate::fs::provider::WorkLocation, Vec<Value>)> {
    let (loc, _) = resolve_work_and_track(state, work_id, seq).await?;
    let cache_dir = state.config.read().await.audio_cache_folder_dir.clone();
    let tracks = get_track_list(&state.db, &cache_dir, work_id, &loc, false).await?;
    let target = tracks
        .iter()
        .find(|t| t.seq == seq)
        .ok_or_else(|| AppError::not_found(format!("找不到 track: {work_id}/{seq}")))?;

    let mut candidates: Vec<(String, String, String, String, bool)> = tracks
        .iter()
        .filter(|t| SUPPORTED_LYRIC_EXTS.contains(&t.ext.as_str()))
        .map(|t| {
            (
                t.title.clone(),
                t.subtitle.clone().unwrap_or_default(),
                t.hash.clone(),
                t.ext.clone(),
                false,
            )
        })
        .collect();

    let (ai_tasks, _) = list_translate_tasks(
        &state.db,
        work_id,
        None,
        &[AI_LYRIC_STATUS_SUCCESS],
        None,
        0,
    )
    .await?;
    for task in ai_tasks {
        let p = Path::new(&task.audio_path);
        let base = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&task.audio_path);
        let dir = p.parent().and_then(|s| s.to_str()).unwrap_or("");
        candidates.push((
            format!("{base}.lrc"),
            dir.to_string(),
            task.id.to_string(),
            ".lrc".to_string(),
            true,
        ));
    }

    let file_base = Path::new(&target.title)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&target.title);
    let target_sub = target.subtitle.as_deref().unwrap_or("");

    let mut matched: Vec<(f64, Value)> = candidates
        .into_iter()
        .map(|(title, subtitle, hash, ext, is_ai)| {
            let lyric_name = strip_lyric_and_media_ext(&title);
            let mut level = audio_lyric_match_level(file_base, &lyric_name);
            if subtitle != target_sub {
                level += 0.5;
            }
            (
                level,
                json!({
                    "matchLevel": level,
                    "title": title,
                    "subtitle": subtitle,
                    "hash": hash,
                    "ext": ext,
                    "isAI": is_ai,
                }),
            )
        })
        .collect();

    matched.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    Ok((loc, matched.into_iter().map(|(_, v)| v).collect()))
}

async fn query_lrc(
    State(state): State<AppState>,
    AxumPath((work_id, seq)): AxumPath<(i64, i64)>,
) -> AppResult<Json<Value>> {
    let (_, list) = match_lyrics_for_track(&state, work_id, seq).await?;
    Ok(Json(json!({ "result": true, "lyricList": list })))
}

async fn read_and_parse_lyric(
    state: &AppState,
    loc: &crate::fs::provider::WorkLocation,
    work_id: i64,
    hash_seq: i64,
    is_ai: bool,
) -> AppResult<(String, Vec<LyricLine>)> {
    let (ext, bytes) = if is_ai {
        let lyric_dir = state.config.read().await.lyric_folder_dir.clone();
        let file = PathBuf::from(lyric_dir).join(format!("{hash_seq}.lrc"));
        let data = tokio::fs::read(&file)
            .await
            .map_err(|_| AppError::not_found("找不到 AI 歌词文件"))?;
        (".lrc".to_string(), data)
    } else {
        let row = get_track_row(&state.db, work_id, hash_seq)
            .await?
            .ok_or_else(|| AppError::not_found(format!("找不到歌词轨道 {work_id}/{hash_seq}")))?;
        let data = loc
            .provider
            .read_file(&loc.to_root_rel_path(&row.rel_path))
            .await?;
        (row.ext, data)
    };

    let (text, _enc) = detect_and_decode_text(&bytes);
    let lines = match ext.as_str() {
        ".lrc" => parse_lrc(&text, true),
        ".srt" | ".vtt" => parse_srt_or_vtt(&text),
        _ => Vec::new(),
    };
    Ok((ext, lines))
}

async fn fetch_lrc(
    State(state): State<AppState>,
    AxumPath((work_id, hash_seq, ai)): AxumPath<(i64, i64, i32)>,
) -> AppResult<Json<Value>> {
    let work = sqlx::query("SELECT root_folder, dir FROM t_work WHERE id = ?")
        .bind(work_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| AppError::not_found(format!("作品 id={work_id} 不存在")))?;
    let rf: String = work.get("root_folder");
    let dir: String = work.get("dir");
    let loc = state.providers.resolve_work(&rf, &dir).await?;

    let is_ai = ai == 1;
    let (ext, lrc) = read_and_parse_lyric(&state, &loc, work_id, hash_seq, is_ai).await?;
    Ok(Json(json!({
        "result": true,
        "message": "找到歌词文件",
        "hash": hash_seq.to_string(),
        "lyricExtension": ext,
        "lrc": lrc,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveLrcBody {
    write_path: String,
    lrc: Vec<LyricLine>,
}

async fn save_lrc(
    State(state): State<AppState>,
    user: AuthUser,
    AxumPath(work_id): AxumPath<i64>,
    Json(body): Json<SaveLrcBody>,
) -> AppResult<Json<Value>> {
    require_admin(&state, &user, "只有管理员能保存歌词到作品文件夹").await?;
    if !body.write_path.ends_with(".vtt") {
        return Err(AppError::internal(format!(
            "只能保存vtt格式的歌词文件，当前保存路径格式无效{}",
            body.write_path
        )));
    }
    let work = sqlx::query("SELECT root_folder, dir FROM t_work WHERE id = ?")
        .bind(work_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| AppError::not_found(format!("作品 id={work_id} 不存在")))?;
    let rf: String = work.get("root_folder");
    let dir: String = work.get("dir");
    let loc = state.providers.resolve_work(&rf, &dir).await?;
    let abs_work_dir = loc.require_local_root("保存歌词到作品文件夹")?;

    let rel = crate::fs::work_files::normalize_work_rel_path(&body.write_path, false)?;
    let abs_write = abs_work_dir.join(&rel);
    crate::fs::local::assert_path_within_root(&abs_work_dir, &abs_write)?;
    if let Some(parent) = abs_write.parent() {
        tokio::fs::create_dir_all(parent).await?;
        crate::fs::local::assert_path_within_root(&abs_work_dir, parent)?;
    }
    crate::fs::local::assert_path_within_root(&abs_work_dir, &abs_write)?;
    let vtt = format_vtt(&body.lrc);
    tokio::fs::write(&abs_write, vtt).await?;
    Ok(Json(json!({ "result": true })))
}

async fn check_lrc(
    State(state): State<AppState>,
    AxumPath((work_id, seq)): AxumPath<(i64, i64)>,
) -> AppResult<Json<Value>> {
    let (loc, list) = match_lyrics_for_track(&state, work_id, seq).await?;
    let best = list.into_iter().find(|item| {
        item.get("matchLevel")
            .and_then(Value::as_f64)
            .unwrap_or(-1.0)
            >= 0.0
    });

    let Some(best) = best else {
        return Ok(Json(json!({
            "result": false,
            "message": "不存在歌词文件",
            "hash": "",
        })));
    };

    let hash_str = best.get("hash").and_then(Value::as_str).unwrap_or("");
    let is_ai = best.get("isAI").and_then(Value::as_bool).unwrap_or(false);
    let seq_num: i64 = if is_ai {
        hash_str.parse().unwrap_or(0)
    } else {
        hash_str
            .rsplit('/')
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    };

    let (ext, lrc) = read_and_parse_lyric(&state, &loc, work_id, seq_num, is_ai).await?;
    Ok(Json(json!({
        "result": true,
        "message": "找到歌词文件",
        "hash": hash_str,
        "lyricExtension": ext,
        "lrc": lrc,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TranscodeQuery {
    bit_rate: Option<u32>,
}

async fn transcode_track(
    State(state): State<AppState>,
    AxumPath((work_id, seq)): AxumPath<(i64, i64)>,
    Query(q): Query<TranscodeQuery>,
    req: Request,
) -> AppResult<Response> {
    let bit_rate = q.bit_rate.unwrap_or(128);
    let row = get_track_row(&state.db, work_id, seq)
        .await?
        .ok_or_else(|| AppError::not_found(format!("找不到 track: {work_id}/{seq}")))?;
    let cache_dir = state.config.read().await.audio_cache_folder_dir.clone();
    let out_path = gen_transcode_output_path(&cache_dir, work_id, seq, bit_rate);
    if media_process::is_transcode_ready(&cache_dir, work_id, seq, bit_rate, &row) {
        return serve_local_file(out_path, req, Some("audio/mp4"), None).await;
    }

    let (entry, _) = start_transcode_task(state.clone(), work_id, seq, bit_rate).await?;
    match wait_task_done(&entry, Duration::from_millis(RESULT_WAIT_DEFAULT_MS)).await {
        Some(info) => {
            if info.state == "failed" {
                return Err(AppError::BadGateway(format!(
                    "转码失败：{}",
                    info.error.unwrap_or_default()
                )));
            }
            if out_path.exists() {
                serve_local_file(out_path, req, Some("audio/mp4"), None).await
            } else {
                Err(AppError::internal("转码输出文件不存在"))
            }
        }
        None => Err(AppError::ServiceUnavailable(
            "等待转码任务超时，请稍后重试".into(),
        )),
    }
}

async fn pre_transcode_status(
    State(state): State<AppState>,
    AxumPath((work_id, seq)): AxumPath<(i64, i64)>,
    Query(q): Query<TranscodeQuery>,
) -> AppResult<Json<Value>> {
    let bit_rate = q.bit_rate.unwrap_or(128);
    let row = get_track_row(&state.db, work_id, seq)
        .await?
        .ok_or_else(|| AppError::not_found(format!("找不到 track: {work_id}/{seq}")))?;
    let cache_dir = state.config.read().await.audio_cache_folder_dir.clone();
    if media_process::is_transcode_ready(&cache_dir, work_id, seq, bit_rate, &row) {
        return Ok(Json(json!({ "ready": true, "progress": null })));
    }
    let key = transcode_task_key(work_id, seq, bit_rate);
    if let Some(active) = state.media_tasks.transcode.get_active(&key).await {
        let info = active.rx.borrow().clone();
        return Ok(Json(json!({
            "ready": false,
            "progress": { "percent": info.percent, "timemark": info.timemark },
        })));
    }
    Ok(Json(json!({ "ready": false, "progress": null })))
}

async fn pre_transcode_start(
    State(state): State<AppState>,
    AxumPath((work_id, seq)): AxumPath<(i64, i64)>,
    Query(q): Query<TranscodeQuery>,
) -> AppResult<Json<Value>> {
    let bit_rate = q.bit_rate.unwrap_or(128);
    let (entry, already) = start_transcode_task(state.clone(), work_id, seq, bit_rate).await?;
    let info = entry.rx.borrow().clone();
    Ok(Json(json!({
        "message": "pre-transcode started",
        "alreadyTranscoding": already,
        "progress": if already { json!({ "percent": info.percent, "timemark": info.timemark }) } else { Value::Null },
    })))
}

async fn calculate_loudnorm_blocking(
    State(state): State<AppState>,
    AxumPath((work_id, seq)): AxumPath<(i64, i64)>,
) -> AppResult<Json<Value>> {
    let (_loc, row) = resolve_work_and_track(&state, work_id, seq).await?;
    if let Some(lufs) = row.lufs {
        return Ok(Json(json!({
            "loudnorm": empty_loudnorm_with_i(lufs),
            "peakLevels": [],
        })));
    }

    let key = track_task_key(work_id, seq);
    let entry = if let Some(active) = state.media_tasks.loudnorm.get_active(&key).await {
        active
    } else {
        start_loudnorm_task(state.clone(), work_id, seq, row)
            .await?
            .0
    };

    match wait_task_done(&entry, Duration::from_millis(RESULT_WAIT_DEFAULT_MS)).await {
        Some(info) => {
            if info.state == "failed" {
                return Err(AppError::internal(
                    info.error.unwrap_or_else(|| "loudnorm 计算失败".into()),
                ));
            }
            let fresh = get_track_row(&state.db, work_id, seq)
                .await?
                .and_then(|r| r.lufs)
                .unwrap_or(0.0);
            Ok(Json(json!({
                "loudnorm": empty_loudnorm_with_i(fresh),
                "peakLevels": [],
            })))
        }
        None => Err(AppError::ServiceUnavailable("响度分析超时".into())),
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/stream/{id}/{index}", get(stream_track))
        .route("/download/{id}/{index}", get(download_track))
        .route("/query-lrc/{id}/{index}", get(query_lrc))
        .route("/fetch-lrc/{id}/{hash}/{ai}", get(fetch_lrc))
        .route("/save-lrc/{id}", post(save_lrc))
        .route("/check-lrc/{id}/{index}", get(check_lrc))
        .route("/transcode/{id}/{index}", get(transcode_track))
        .route(
            "/pre-transcode/{id}/{index}",
            get(pre_transcode_status).post(pre_transcode_start),
        )
        .route(
            "/calculate/loudnorm/{id}/{hash}",
            get(calculate_loudnorm_blocking),
        )
        .merge(media_process::router())
}
