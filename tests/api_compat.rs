use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt;
use kikoeru_express_rs::config::{Config, RootFolderConfig};
use kikoeru_express_rs::db::works::{insert_work_metadata, IdName, UuidName, WorkMetadataInput};
use kikoeru_express_rs::id_converter::name_to_uuid;
use kikoeru_express_rs::init_app_state;
use kikoeru_express_rs::routes::build_router;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

async fn setup_test_env(
    auth: bool,
    scan_api_key: &str,
) -> (
    TempDir,
    TempDir,
    axum::Router,
    kikoeru_express_rs::state::AppState,
) {
    let data_dir = TempDir::new().expect("temp data dir");
    let media_dir = TempDir::new().expect("temp media dir");

    // 准备一个带多音轨与歌词的作品目录
    let work_dir = media_dir.path().join("RJ123456");
    std::fs::create_dir_all(work_dir.join("audio")).unwrap();
    std::fs::write(work_dir.join("audio/track_1.mp3"), b"fake-mp3-1").unwrap();
    std::fs::write(work_dir.join("audio/track_2.mp3"), b"fake-mp3-2").unwrap();
    std::fs::write(work_dir.join("audio/track_11.mp3"), b"fake-mp3-11").unwrap();
    std::fs::write(
        work_dir.join("audio/track_1.lrc"),
        b"[00:01.00]Hello Kikoeru\n[00:05.50]Second line\n",
    )
    .unwrap();
    std::fs::write(work_dir.join("readme.txt"), "测试文本内容").unwrap();

    // 写入兼容旧版格式的 config.json（验证 local 省略 type 也能加载）
    std::fs::create_dir_all(data_dir.path().join("config")).unwrap();
    let mut cfg = Config {
        auth,
        production: false,
        scan_api_key: scan_api_key.to_string(),
        root_folders: vec![RootFolderConfig::Local {
            name: "main".to_string(),
            path: media_dir.path().to_string_lossy().to_string(),
        }],
        ..Config::default()
    };
    cfg.normalize_paths(data_dir.path());
    cfg.save(data_dir.path()).unwrap();

    let state = init_app_state(data_dir.path()).await.expect("init state");
    let app = build_router(state.clone(), None);
    (data_dir, media_dir, app, state)
}

async fn send_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = if let Some(b) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(b.to_string()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let val = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).to_string()));
    (status, val)
}

fn sample_work(id: i64, title: &str, illustrator: &str) -> WorkMetadataInput {
    WorkMetadataInput {
        id,
        root_folder_name: "main".to_string(),
        dir: "RJ123456".to_string(),
        title: title.to_string(),
        circle: IdName {
            id: 20050,
            name: "测试社团".to_string(),
        },
        nsfw: false,
        release: "2026-01-01".to_string(),
        dl_count: 1500,
        price: 1100,
        review_count: 10,
        rate_count: 50,
        rate_average_2dp: 4.85,
        rate_count_detail: json!([{"review_point": 5, "count": 45, "ratio": 90}]),
        rank: None,
        lyric_status: "local".to_string(),
        original_work_id: id,
        tags: vec![IdName {
            id: 56,
            name: "治愈".to_string(),
        }],
        vas: vec![UuidName {
            id: name_to_uuid("花泽香菜"),
            name: "花泽香菜".to_string(),
        }],
        illustrators: vec![UuidName {
            id: name_to_uuid(illustrator),
            name: illustrator.to_string(),
        }],
        translation_lang: None,
    }
}

#[tokio::test]
async fn test_health_caniuse_and_illustrator_search() {
    let (_d, _m, app, state) = setup_test_env(false, "secret-key").await;

    // 1. Health & caniuse
    let (st, body) = send_json(&app, Method::GET, "/api/health", &[], None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body, Value::String("OK".into()));

    let (st, body) = send_json(
        &app,
        Method::GET,
        "/api/caniuse?apiName=waveform,playlists,work_files,illustrators,http_scan,unknown_cap",
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 6);
    assert_eq!(results[0]["supported"], json!(true));
    assert_eq!(results[3]["apiName"], json!("illustrators"));
    assert_eq!(results[3]["supported"], json!(true));
    assert_eq!(results[4]["apiName"], json!("http_scan"));
    assert_eq!(results[4]["supported"], json!(true));
    assert_eq!(results[5]["supported"], json!(false));

    // 2. Insert works with illustrators
    insert_work_metadata(
        &state.db,
        &sample_work(123456, "耳かき癒し音声", "白もち桜"),
    )
    .await
    .unwrap();
    insert_work_metadata(&state.db, &sample_work(223456, "雨音ASMR", "なつめえり"))
        .await
        .unwrap();

    // 3. Work detail includes illustrators & standard normalized fields
    let (st, work) = send_json(&app, Method::GET, "/api/work/123456", &[], None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(work["title"], json!("耳かき癒し音声"));
    assert_eq!(work["illustrators"][0]["name"], json!("白もち桜"));
    assert_eq!(work["circle"]["name"], json!("测试社团"));
    assert_eq!(work["remote"], json!(false));

    // 4. List illustrators taxonomy
    let (st, ills) = send_json(&app, Method::GET, "/api/illustrators/", &[], None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ills.as_array().unwrap().len(), 2);

    // 5. Fuzzy search matches illustrator name
    let (st, search_res) = send_json(
        &app,
        Method::GET,
        "/api/search?keyword=%E7%99%BD%E3%82%82%E3%81%A1%E6%A1%9C",
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(search_res["pagination"]["totalCount"], json!(1));
    assert_eq!(search_res["works"][0]["id"], json!(123456));

    // 6. Advance search by illustrator id (t=6)
    let ill_id = name_to_uuid("なつめえり");
    let conds = urlencoding::encode(&json!([{"t": 6, "d": ill_id}]).to_string()).into_owned();
    let (st, adv_res) = send_json(
        &app,
        Method::GET,
        &format!("/api/search?isAdvance=1&keyword={conds}"),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(adv_res["pagination"]["totalCount"], json!(1));
    assert_eq!(adv_res["works"][0]["id"], json!(223456));

    // 7. Taxonomy works route /api/illustrators/:id/works
    let (st, ill_works) = send_json(
        &app,
        Method::GET,
        &format!("/api/illustrators/{ill_id}/works"),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ill_works["works"][0]["id"], json!(223456));
}

#[tokio::test]
async fn test_tracks_natural_order_lyrics_and_work_files() {
    let (_d, _m, app, state) = setup_test_env(false, "").await;
    insert_work_metadata(&state.db, &sample_work(123456, "自然排序测试", "画师A"))
        .await
        .unwrap();

    // 1. GET /api/tracks/123456 seeds t_track in exact natural order
    let (st, tree) = send_json(&app, Method::GET, "/api/tracks/123456", &[], None).await;
    assert_eq!(st, StatusCode::OK);
    let root_nodes = tree.as_array().unwrap();
    let audio_folder = root_nodes.iter().find(|n| n["title"] == "audio").unwrap();
    let children = audio_folder["children"].as_array().unwrap();
    let titles: Vec<&str> = children
        .iter()
        .map(|c| c["title"].as_str().unwrap())
        .collect();
    // track_1 -> track_2 -> track_11 (natural order, not lexicographical track_11 before track_2)
    let pos_1 = titles.iter().position(|&t| t == "track_1.mp3").unwrap();
    let pos_2 = titles.iter().position(|&t| t == "track_2.mp3").unwrap();
    let pos_11 = titles.iter().position(|&t| t == "track_11.mp3").unwrap();
    assert!(pos_1 < pos_2 && pos_2 < pos_11);

    // 2. Check lyrics auto-match for track_1.mp3
    let t1_hash = children[pos_1]["hash"].as_str().unwrap();
    let t1_seq = t1_hash.rsplit('/').next().unwrap();
    let (st, lrc) = send_json(
        &app,
        Method::GET,
        &format!("/api/media/check-lrc/123456/{t1_seq}"),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(lrc["result"], json!(true));
    assert_eq!(lrc["lrc"][0]["text"], json!("Hello Kikoeru"));

    // 3. Work files rename preserves seq!
    let (st, ren) = send_json(
        &app,
        Method::POST,
        "/api/files/123456/rename",
        &[],
        Some(json!({ "path": "audio/track_1.mp3", "newName": "track_01_renamed.mp3" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "rename failed: {ren}");
    assert_eq!(ren["changed"], json!(true));

    let (st, trackinfo) =
        send_json(&app, Method::GET, "/api/work/123456/trackinfo", &[], None).await;
    assert_eq!(st, StatusCode::OK);
    let renamed_row = trackinfo["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["relPath"] == "audio/track_01_renamed.mp3")
        .unwrap();
    assert_eq!(renamed_row["seq"].to_string(), t1_seq);

    // 4. Reject path traversal in work files
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/files/123456/mkdir",
        &[],
        Some(json!({ "path": "../outside", "name": "evil" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_auth_api_key_scan_playlists_and_reviews() {
    let (_d, _m, app, state) = setup_test_env(true, "my-external-scan-key").await;
    insert_work_metadata(&state.db, &sample_work(123456, "鉴权与歌单测试", "画师B"))
        .await
        .unwrap();

    // 1. Unauthenticated request blocked (401)
    let (st, _) = send_json(&app, Method::GET, "/api/works", &[], None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 2. External scan API works with X-API-Key WITHOUT JWT!
    let (st, scan_status) = send_json(
        &app,
        Method::GET,
        "/api/scan/status",
        &[("X-API-Key", "my-external-scan-key")],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(scan_status["running"], json!(false));

    // X-API-Key cannot access non-scan routes like /api/works
    let (st, _) = send_json(
        &app,
        Method::GET,
        "/api/works",
        &[("X-API-Key", "my-external-scan-key")],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 3. Login as default admin/admin
    let (st, login_res) = send_json(
        &app,
        Method::POST,
        "/api/auth/me",
        &[],
        Some(json!({ "name": "admin", "password": "admin" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let token = login_res["token"].as_str().unwrap().to_string();
    let auth_header = format!("Bearer {token}");

    // 4. Review & Play History
    let (st, _) = send_json(
        &app,
        Method::PUT,
        "/api/review?starOnly=false",
        &[("Authorization", &auth_header)],
        Some(json!({ "work_id": 123456, "rating": 5, "review_text": "超棒", "progress": "listened" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = send_json(
        &app,
        Method::PUT,
        "/api/histroy",
        &[("Authorization", &auth_header)],
        Some(json!({ "work_id": 123456, "state": { "index": 0, "currentTime": 42 } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 5. Playlists CRUD + duplicate check
    let (st, pl_res) = send_json(
        &app,
        Method::POST,
        "/api/playlists",
        &[("Authorization", &auth_header)],
        Some(json!({ "name": "睡前精选", "description": "助眠" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let pl_id = pl_res["playlist"]["id"].as_i64().unwrap();

    // Duplicate name (case/whitespace variant) returns 409
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/playlists",
        &[("Authorization", &auth_header)],
        Some(json!({ "name": "  睡前精选 " })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, add_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/playlists/{pl_id}/works"),
        &[("Authorization", &auth_header)],
        Some(json!({ "workIds": [123456] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(add_res["added"], json!([123456]));
}

#[tokio::test]
async fn test_legacy_sqlite_migration_review_merge_and_real_mtime() {
    let data_dir = TempDir::new().unwrap();
    let sqlite_dir = data_dir.path().join("sqlite");
    std::fs::create_dir_all(&sqlite_dir).unwrap();
    let db_path = sqlite_dir.join("db.sqlite3");

    // 模拟极旧版本的 kikoeru-express SQLite 库：缺少 original_work_id / memo / track_max_seq，
    // t_review.work_id 为 VARCHAR 且存在 "123456"（旧）与 "123456.0"（新）两条记录，
    // t_track.mtime 存为 SQLite REAL 浮点值。
    let db_url = format!("sqlite://{}?mode=rwc", db_path.to_string_lossy());
    let raw_pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&db_url)
        .await
        .unwrap();

    for sql in [
        "CREATE TABLE t_circle (id INTEGER PRIMARY KEY AUTOINCREMENT, name VARCHAR(255) NOT NULL)",
        "CREATE TABLE t_work (
            id BIGINT PRIMARY KEY,
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            root_folder VARCHAR(255) NOT NULL,
            dir VARCHAR(255) NOT NULL,
            title VARCHAR(255) NOT NULL,
            circle_id INTEGER NOT NULL,
            nsfw BOOLEAN,
            release VARCHAR(255),
            dl_count INTEGER,
            price INTEGER,
            review_count INTEGER,
            rate_count INTEGER,
            rate_average_2dp FLOAT,
            rate_count_detail TEXT,
            rank TEXT
        )",
        "CREATE TABLE t_user (name VARCHAR(255) PRIMARY KEY, password VARCHAR(255) NOT NULL, \"group\" VARCHAR(255) NOT NULL)",
        "CREATE TABLE t_review (
            user_name VARCHAR(255) NOT NULL,
            work_id VARCHAR(255) NOT NULL,
            rating INTEGER,
            review_text VARCHAR(255),
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            progress VARCHAR(255),
            PRIMARY KEY (user_name, work_id)
        )",
        "CREATE TABLE t_track (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            work_id BIGINT NOT NULL,
            seq INTEGER NOT NULL,
            rel_path VARCHAR(255) NOT NULL,
            ext VARCHAR(255) NOT NULL,
            file_type VARCHAR(255) NOT NULL,
            size BIGINT NOT NULL,
            mtime REAL NOT NULL,
            duration FLOAT,
            sample_rate INTEGER,
            channels INTEGER,
            bit_rate INTEGER,
            lufs FLOAT,
            lufs_updated_at BIGINT,
            waveform_path VARCHAR(255),
            waveform_format VARCHAR(255),
            waveform_resolution FLOAT,
            waveform_updated_at BIGINT,
            transcode JSON
        )",
        "INSERT INTO t_circle (id, name) VALUES (1, '旧社团')",
        "INSERT INTO t_work (id, root_folder, dir, title, circle_id, nsfw, release) VALUES (123456, 'Voice', 'RJ123456', '旧库作品', 1, 0, '2022-01-01')",
        "INSERT INTO t_user (name, password, \"group\") VALUES ('admin', 'x', 'administrator')",
        "INSERT INTO t_review (user_name, work_id, rating, review_text, progress, created_at, updated_at)
         VALUES ('admin', '123456', 5, '老评语', 'marked', '2025-01-01 00:00:00', '2025-01-01 00:00:00')",
        "INSERT INTO t_review (user_name, work_id, rating, review_text, progress, created_at, updated_at)
         VALUES ('admin', '123456.0', NULL, NULL, 'listening', '2025-01-02 00:00:00', '2025-01-02 00:00:00')",
        "INSERT INTO t_track (work_id, seq, rel_path, ext, file_type, size, mtime, duration)
         VALUES (123456, 0, '01.mp3', '.mp3', 'audio', 1024, 1700000000123.7, 12.5)",
    ] {
        sqlx::query(sql).execute(&raw_pool).await.unwrap();
    }
    raw_pool.close().await;

    // 启动初始化：必须无错完成补列、original_work_id 回填、review 合并与 REAL mtime 转换
    let state = init_app_state(data_dir.path()).await.unwrap();
    let app = build_router(state.clone(), None);

    // 1. original_work_id 已回填为 id
    let orig_id: i64 = sqlx::query_scalar("SELECT original_work_id FROM t_work WHERE id = 123456")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(orig_id, 123456);

    // 2. t_review 已合并：保留旧记录 rating=5 / review_text='老评语'，并采纳新 .0 记录的 progress='listening'
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t_review WHERE user_name = 'admin'")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(count, 1);

    let (st, rev_res) = send_json(&app, Method::GET, "/api/review", &[], None).await;
    assert_eq!(st, StatusCode::OK);
    let works = rev_res["works"].as_array().unwrap();
    assert_eq!(works.len(), 1);
    assert_eq!(works[0]["userRating"], json!(5));
    assert_eq!(works[0]["progress"], json!("listening"));
    assert_eq!(works[0]["review_text"], json!("老评语"));

    // 3. t_track.mtime 浮点值被正确四舍五入解码为整数，不会触发 sqlx 类型解码失败
    let rows = kikoeru_express_rs::db::tracks::get_track_rows(&state.db, 123456)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].mtime, 1700000000124);
}

#[tokio::test]
async fn test_cleanup_skips_offline_library_and_rbac_blocks_non_admin() {
    let data_dir = TempDir::new().unwrap();
    let missing_nas_path = data_dir.path().join("unmounted_nas");
    // 故意不创建 unmounted_nas 目录，模拟 NAS 未挂载

    let mut cfg = Config::load_or_create(data_dir.path()).unwrap();
    cfg.auth = true;
    cfg.root_folders = vec![RootFolderConfig::Local {
        name: "OfflineNAS".to_string(),
        path: missing_nas_path.to_string_lossy().to_string(),
    }];
    cfg.save(data_dir.path()).unwrap();

    let state = init_app_state(data_dir.path()).await.unwrap();
    let app = build_router(state.clone(), None);

    let mut work = sample_work(234567, "NAS 离线保护作品", "画师C");
    work.root_folder_name = "OfflineNAS".to_string();
    work.dir = "RJ234567".to_string();
    insert_work_metadata(&state.db, &work).await.unwrap();

    // Admin 登录
    let (st, login_res) = send_json(
        &app,
        Method::POST,
        "/api/auth/me",
        &[],
        Some(json!({ "name": "admin", "password": "admin" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let admin_hdr = format!("Bearer {}", login_res["token"].as_str().unwrap());

    // 1. 触发 cleanup：OfflineNAS 仍在配置中但离线，绝对不能误删作品！
    let (st, start_res) = send_json(
        &app,
        Method::POST,
        "/api/scan/start",
        &[("Authorization", &admin_hdr)],
        Some(json!({ "action": "cleanup", "allRootFolders": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(start_res["started"], json!(true));

    // 等待 cleanup 完成
    for _ in 0..50 {
        let (_, status) = send_json(
            &app,
            Method::GET,
            "/api/scan/status",
            &[("Authorization", &admin_hdr)],
            None,
        )
        .await;
        if status["running"] == json!(false) {
            assert_eq!(status["stats"]["removed"], json!(0));
            assert_eq!(status["stats"]["failed"], json!(1));
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    let still_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t_work WHERE id = 234567")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(still_exists, 1, "离线媒体库的作品绝不应被清理误删");

    // 2. 创建普通用户并验证管理级写操作均返回 403
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/credentials/user",
        &[("Authorization", &admin_hdr)],
        Some(json!({ "name": "guest1", "password": "password123", "group": "user" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, guest_login) = send_json(
        &app,
        Method::POST,
        "/api/auth/me",
        &[],
        Some(json!({ "name": "guest1", "password": "password123" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let guest_hdr = format!("Bearer {}", guest_login["token"].as_str().unwrap());

    let (st, _) = send_json(
        &app,
        Method::GET,
        "/api/works",
        &[("Authorization", &guest_hdr)],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    for (method, path, body) in [
        (Method::DELETE, "/api/work/234567?deleteFiles=true", None),
        (
            Method::POST,
            "/api/edit/work/234567",
            Some(json!({ "title": "hacked" })),
        ),
        (
            Method::POST,
            "/api/files/234567/delete",
            Some(json!({ "paths": ["a.mp3"] })),
        ),
        (Method::GET, "/api/syncer/task", None),
    ] {
        let (st, _) = send_json(&app, method, path, &[("Authorization", &guest_hdr)], body).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "非管理员访问 {path} 应返回 403");
    }

    // 3. 外部扫描接口拒绝越界 path 与非 ASCII 非法 workCode（绝不 panic）
    assert_eq!(
        kikoeru_express_rs::id_converter::code_to_id_number("测试番号"),
        None
    );
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/scan/start",
        &[("Authorization", &admin_hdr)],
        Some(json!({ "action": "scan", "path": "../etc/passwd" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/scan/start",
        &[("Authorization", &admin_hdr)],
        Some(json!({ "action": "scan", "workCode": "测试番号" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_fallback_update_preserves_illustrators_and_original_work_id() {
    let (_d, _m, _app, state) = setup_test_env(false, "").await;
    let mut work = sample_work(345678, "画师保留测试", "原画师X");
    work.original_work_id = 111111;
    insert_work_metadata(&state.db, &work).await.unwrap();

    // 模拟回退 ASMR ONE 更新：illustrators 为空且 original_work_id 被填为自身，但设置了保护开关
    let mut fallback_meta = work.clone();
    fallback_meta.illustrators = Vec::new();
    fallback_meta.original_work_id = 345678;
    fallback_meta.dl_count = 9999;

    let opts = kikoeru_express_rs::db::works::UpdateWorkOptions {
        refresh_all: true,
        include_va: true,
        include_illustrators: false,
        include_tags: true,
        purge_tags: true,
        include_nsfw: true,
        preserve_original_work_id: true,
    };
    kikoeru_express_rs::db::works::update_work_metadata(&state.db, &fallback_meta, &opts)
        .await
        .unwrap();

    let cfg = state.config.read().await.clone();
    let fresh = kikoeru_express_rs::db::works::get_work_metadata(&state.db, &cfg, 345678, "admin")
        .await
        .unwrap();
    assert_eq!(fresh["dl_count"], json!(9999));
    assert_eq!(fresh["original_work_id"], json!(111111));
    let ills = fresh["illustrators"].as_array().unwrap();
    assert_eq!(ills.len(), 1);
    assert_eq!(ills[0]["name"], json!("原画师X"));
}

#[tokio::test]
async fn test_scan_retrigger_while_running_coalesces_and_reruns_once() {
    let (_d, media_dir, app, state) = setup_test_env(false, "scan-key").await;
    // 移除默认 RJ123456 样例目录，避免访问外网 DLsite，确保测试纯本地且快速
    let _ = std::fs::remove_dir_all(media_dir.path().join("RJ123456"));

    // 放入两个自定义 CC 文件夹：先触发扫描，运行期间再放入第二个并连续触发，验证不会漏扫且最终状态复位
    let cc1 = media_dir.path().join("CC000000_first");
    std::fs::create_dir_all(&cc1).unwrap();

    let (st1, r1) = send_json(
        &app,
        Method::POST,
        "/api/scan/start",
        &[],
        Some(json!({ "action": "scan", "allRootFolders": true })),
    )
    .await;
    assert_eq!(st1, StatusCode::OK);
    assert_eq!(r1["started"], json!(true));

    let cc2 = media_dir.path().join("CC000000_second");
    std::fs::create_dir_all(&cc2).unwrap();

    let (st2, r2) = send_json(
        &app,
        Method::POST,
        "/api/scan/start",
        &[],
        Some(json!({ "action": "scan", "rootFolder": "main", "path": "CC000000_second" })),
    )
    .await;
    assert_eq!(st2, StatusCode::OK);
    assert!(r2["started"] == json!(true) || r2["queued"] == json!(true));

    let (st3, r3) = send_json(
        &app,
        Method::POST,
        "/api/scan/start",
        &[],
        Some(json!({ "action": "scan", "allRootFolders": true })),
    )
    .await;
    assert_eq!(st3, StatusCode::OK);
    assert!(r3["started"] == json!(true) || r3["queued"] == json!(true));

    // 等待全部扫描结束，确认两部作品均已入库且最终状态完全复位
    for _ in 0..80 {
        let (_, status) = send_json(&app, Method::GET, "/api/scan/status", &[], None).await;
        if status["running"] == json!(false) && status["pendingRescan"] == json!(false) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t_work")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(
        count, 2,
        "运行期间再次触发扫描后，应自动补扫并入库全部 2 部作品"
    );
}

#[tokio::test]
async fn test_p0_p1_regressions_empty_mount_cc_lowercase_upload_and_cover() {
    let (_d, media_dir, app, state) = setup_test_env(false, "scan-key").await;
    let _ = std::fs::remove_dir_all(media_dir.path().join("RJ123456"));

    // 1. work_files 必须遵守 allRootFolders=false 范围校验
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/scan/start",
        &[],
        Some(json!({ "action": "work_files", "allRootFolders": false })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 2. 小写 cc000000 前缀文件夹应大小写不敏感替换，重扫不产生重复 CC 作品
    let cc_lower = media_dir.path().join("cc000000_lower_case");
    std::fs::create_dir_all(&cc_lower).unwrap();
    std::fs::write(cc_lower.join("readme.txt"), "hello").unwrap();

    for _round in 0..2 {
        let (st, _) = send_json(
            &app,
            Method::POST,
            "/api/scan/start",
            &[],
            Some(json!({ "action": "scan", "allRootFolders": true })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        for _ in 0..60 {
            let (_, status) = send_json(&app, Method::GET, "/api/scan/status", &[], None).await;
            if status["running"] == json!(false) && status["workQueue"]["busy"] == json!(false) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    let cc_rows: Vec<(i64, String)> = sqlx::query_as("SELECT id, dir FROM t_work")
        .fetch_all(&state.db)
        .await
        .unwrap();
    assert_eq!(cc_rows.len(), 1, "小写 cc 目录二次扫描不应重复分配新作品");
    let (cc_id, cc_dir) = &cc_rows[0];
    assert!(
        cc_dir.starts_with("CC") && cc_dir.ends_with("_lower_case"),
        "小写 cc 前缀应被原地替换为正式大写番号，实际: {cc_dir}"
    );

    // 3. 封面 416 Range Not Satisfiable 不应被降级成 200 默认占位图
    let cover_dir = state.config.read().await.cover_folder_dir.clone();
    std::fs::create_dir_all(&cover_dir).unwrap();
    let code = kikoeru_express_rs::id_converter::id_number_to_code(*cc_id);
    std::fs::write(
        std::path::Path::new(&cover_dir).join(format!("{code}_img_main.jpg")),
        b"\xff\xd8\xff\xe0\x00\x10JFIF\xff\xd9",
    )
    .unwrap();
    let range_req = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/cover/{cc_id}"))
        .header("Range", "bytes=9999-10000")
        .body(Body::empty())
        .unwrap();
    let range_resp = app.clone().oneshot(range_req).await.unwrap();
    assert_eq!(range_resp.status(), StatusCode::RANGE_NOT_SATISFIABLE);

    // 4. 空挂载点清理保护：即使根目录存在但为空目录，也不得误删库中已有作品
    std::fs::remove_dir_all(media_dir.path().join(cc_dir)).unwrap();
    assert!(std::fs::read_dir(media_dir.path())
        .unwrap()
        .next()
        .is_none());

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/scan/start",
        &[],
        Some(json!({ "action": "cleanup", "allRootFolders": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    for _ in 0..60 {
        let (_, status) = send_json(&app, Method::GET, "/api/scan/status", &[], None).await;
        if status["running"] == json!(false) {
            assert_eq!(status["stats"]["removed"], json!(0));
            assert_eq!(status["stats"]["failed"], json!(1));
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t_work")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(remaining, 1, "疑似未挂载的空媒体库根目录绝不能触发批量误删");

    // 5. 流式上传原子无覆盖发布：同名上传不覆盖旧文件且不遗留临时文件
    let work_abs = media_dir.path().join(cc_dir);
    std::fs::create_dir_all(&work_abs).unwrap();
    std::fs::write(work_abs.join("note.txt"), b"original-content").unwrap();

    let boundary = "----kikoeruTestBoundary";
    let body_bytes = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"path\"\r\n\r\n\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"note.txt\"\r\nContent-Type: text/plain\r\n\r\nnew-content\r\n\
         --{boundary}--\r\n"
    );
    let upload_req = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/files/{cc_id}/upload"))
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body_bytes))
        .unwrap();
    let upload_resp = app.clone().oneshot(upload_req).await.unwrap();
    assert_eq!(upload_resp.status(), StatusCode::OK);
    let upload_json: Value =
        serde_json::from_slice(&upload_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(upload_json["success"], json!(true));
    assert_eq!(upload_json["files"][0]["name"], json!("note (1).txt"));
    assert_eq!(
        std::fs::read(work_abs.join("note.txt")).unwrap(),
        b"original-content"
    );
    assert_eq!(
        std::fs::read(work_abs.join("note (1).txt")).unwrap(),
        b"new-content"
    );

    let upload_tmp_dir =
        std::path::Path::new(&state.config.read().await.audio_cache_folder_dir).join(".upload_tmp");
    let leftover = std::fs::read_dir(&upload_tmp_dir)
        .map(|rd| rd.count())
        .unwrap_or(0);
    assert_eq!(leftover, 0, "流式上传完成后不应遗留任何临时文件");
}

#[tokio::test]
async fn public_deployment_security_hardening_guards_work() {
    let (_data, media_dir, app, state) = setup_test_env(true, "").await;

    // 1. 响应携带基础安全头
    let health_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(health_resp.status(), StatusCode::OK);
    assert_eq!(
        health_resp
            .headers()
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        health_resp
            .headers()
            .get("referrer-policy")
            .and_then(|v| v.to_str().ok()),
        Some("no-referrer")
    );
    assert_eq!(
        health_resp
            .headers()
            .get("x-frame-options")
            .and_then(|v| v.to_str().ok()),
        Some("SAMEORIGIN")
    );

    // 2. 登录失败达到阈值后触发 429 限流并携带 Retry-After；其他账号不受影响
    for _ in 0..10 {
        let (st, _) = send_json(
            &app,
            Method::POST,
            "/api/auth/me",
            &[],
            Some(json!({ "name": "guest_target", "password": "wrong-password" })),
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }
    let locked_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/me")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(
                        &json!({ "name": "guest_target", "password": "wrong-password" }),
                    )
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(locked_resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(locked_resp.headers().get("retry-after").is_some());

    // admin 账号正常登录并获取 JWT
    let (st, login_json) = send_json(
        &app,
        Method::POST,
        "/api/auth/me",
        &[],
        Some(json!({ "name": "admin", "password": "admin" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let token = login_json["token"].as_str().unwrap().to_string();
    let bearer = format!("Bearer {token}");

    // 3. 封面 type 路径穿越防护与 JPEG 魔数强制校验
    let bad_cover_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/cover/123456?type=../../etc/passwd")
                .header("Authorization", &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_cover_resp.status(), StatusCode::BAD_REQUEST);

    let boundary = "----kikoeruHardeningBoundary";
    let spoofed_jpeg = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"type\"\r\n\r\nmain\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"evil.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n<html>not-a-jpeg</html>\r\n\
         --{boundary}--\r\n"
    );
    let spoof_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/edit/img/123456")
                .header("Authorization", &bearer)
                .header(
                    "Content-Type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(spoofed_jpeg))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(spoof_resp.status(), StatusCode::BAD_REQUEST);

    // 4. 全局请求体限制为 4 MiB，常规接口拒绝 5 MiB；/api/edit/img/{id} 路由级限额 25 MiB 放行 >4 MiB 合法 JPEG
    let oversized_json = vec![b'a'; 5 * 1024 * 1024];
    let oversized_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/me")
                .header("Content-Type", "application/json")
                .body(Body::from(oversized_json))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(oversized_resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

    let mut large_jpeg = Vec::with_capacity(5 * 1024 * 1024 + 512);
    large_jpeg.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"type\"\r\n\r\nmain\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"big.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n"
        )
        .as_bytes(),
    );
    large_jpeg.extend_from_slice(b"\xff\xd8\xff\xe0");
    large_jpeg.resize(large_jpeg.len() + 5 * 1024 * 1024, 0x00);
    large_jpeg.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let large_cover_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/edit/img/123456")
                .header("Authorization", &bearer)
                .header(
                    "Content-Type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(large_jpeg))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(large_cover_resp.status(), StatusCode::OK);

    // 5. /api/files/{id}/content 对 HTML/主动文档施加 sandbox CSP，对 PDF 保留内置阅读器策略
    let work_dir = media_dir.path().join("RJ123456");
    std::fs::write(work_dir.join("note.html"), b"<script>alert(1)</script>").unwrap();
    std::fs::write(work_dir.join("book.pdf"), b"%PDF-1.4\n%%EOF\n").unwrap();
    insert_work_metadata(&state.db, &sample_work(123456, "CSP Test", "画师"))
        .await
        .unwrap();

    let html_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/files/123456/content?path=note.html")
                .header("Authorization", &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(html_resp.status(), StatusCode::OK);
    assert_eq!(
        html_resp
            .headers()
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok()),
        Some("default-src 'none'; sandbox")
    );

    let pdf_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/files/123456/content?path=book.pdf")
                .header("Authorization", &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pdf_resp.status(), StatusCode::OK);
    assert_eq!(
        pdf_resp
            .headers()
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok()),
        Some("default-src 'none'; object-src 'self'")
    );
}
