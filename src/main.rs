use kikoeru_express_rs::config::{default_data_path, Config};
use kikoeru_express_rs::fs::watcher::start_file_watcher;
use kikoeru_express_rs::routes::build_router;
use kikoeru_express_rs::tls::{load_tls_acceptor, serve_tls};
use kikoeru_express_rs::{init_app_state, locate_public_dir};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::process::ExitCode;
use std::time::Duration;
use tracing_subscriber::EnvFilter;

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[repr(transparent)]
struct SyncConstCharPtr(*const libc::c_char);

// SAFETY: The pointer refers to a `'static` read-only NUL-terminated C string literal.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
unsafe impl Sync for SyncConstCharPtr {}

/// 为低内存常驻媒体服务配置 jemalloc：
/// - 限制 arena 数量为 2，避免多线程扫描产生大量碎片化 arena；
/// - 将单线程 tcache 上限收窄至 8 KiB (`lg_tcache_max:13`)，中大对象直接回收到 arena；
/// - 启用单后台回收线程并在 1 秒内将 dirty/muzzy 页通过 `madvise(MADV_DONTNEED)` 归还 OS。
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[used]
#[export_name = "malloc_conf"]
static MALLOC_CONF: SyncConstCharPtr = SyncConstCharPtr(
    c"narenas:2,dirty_decay_ms:1000,muzzy_decay_ms:1000,background_thread:true,max_background_threads:1,lg_tcache_max:13"
        .as_ptr(),
);

/// 轻量内置健康检查（供 Docker HEALTHCHECK 直接调用，免去镜像安装 curl 及额外进程/线程开销）
fn run_healthcheck() -> ExitCode {
    let port = std::env::var("PORT")
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
        .or_else(|| {
            let data_dir = default_data_path();
            let raw = std::fs::read_to_string(Config::config_path(&data_dir)).ok()?;
            let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
            val.get("listenPort")?.as_u64()?.try_into().ok()
        })
        .unwrap_or(8888);

    let timeout = Duration::from_secs(3);
    let addrs = [
        SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
    ];
    let req =
        format!("GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");

    for addr in addrs {
        let Ok(mut stream) = TcpStream::connect_timeout(&addr, timeout) else {
            continue;
        };
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
        if stream.write_all(req.as_bytes()).is_err() {
            continue;
        }
        let mut buf = [0_u8; 64];
        if let Ok(n) = stream.read(&mut buf) {
            let head = String::from_utf8_lossy(&buf[..n]);
            if head.starts_with("HTTP/1.1 200") || head.starts_with("HTTP/1.0 200") {
                return ExitCode::SUCCESS;
            }
        }
    }
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--healthcheck") {
        return run_healthcheck();
    }

    if let Err(err) = run_server() {
        eprintln!("Error: {err:?}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn run_server() -> anyhow::Result<()> {
    let worker_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .clamp(2, 4);

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(worker_threads)
        .max_blocking_threads(8)
        .thread_keep_alive(Duration::from_secs(15))
        .enable_all()
        .build()?;

    runtime.block_on(async_main(worker_threads))
}

async fn async_main(worker_threads: usize) -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,sqlx::query=warn,tower_http=info,lofty=error"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let data_dir = default_data_path();
    tracing::info!(
        worker_threads,
        max_blocking_threads = 8,
        "Kikoeru Rust 服务器启动中，数据目录: {}",
        data_dir.display()
    );

    let state = init_app_state(&data_dir).await?;

    // 启动本地文件监听（若 enableFileWatcher=true）
    start_file_watcher(state.clone()).await;

    let (port, local_only, enable_ipv6, https_enabled, https_port, https_cert, https_key) = {
        let cfg = state.config.read().await;
        let port = std::env::var("PORT")
            .ok()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(cfg.listen_port);
        let https_port = std::env::var("HTTPS_PORT")
            .ok()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(cfg.https_port);
        (
            port,
            cfg.block_remote_connection,
            cfg.enable_ipv6,
            cfg.https_enabled,
            https_port,
            cfg.https_cert.clone(),
            cfg.https_private_key.clone(),
        )
    };

    let public_dir = locate_public_dir(&data_dir);
    if let Some(ref dir) = public_dir {
        tracing::info!("托管前端静态目录: {}", dir.display());
    } else {
        tracing::warn!("未找到前端静态目录 (public/ 或 web/dist/)，仅提供 /api 接口");
    }

    let app = build_router(state, public_dir);

    let ip: IpAddr = match (local_only, enable_ipv6) {
        (true, true) => IpAddr::V6(Ipv6Addr::LOCALHOST),
        (true, false) => IpAddr::V4(Ipv4Addr::LOCALHOST),
        (false, true) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        (false, false) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
    };
    let addr = SocketAddr::new(ip, port);
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!("Kikoeru HTTP server listening on http://{addr}");

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        shutdown_signal().await;
        let _ = shutdown_tx.send(true);
    });

    let https_task = if https_enabled {
        match load_tls_acceptor(&data_dir, &https_cert, &https_key) {
            Ok(acceptor) => {
                let https_addr = SocketAddr::new(ip, https_port);
                match tokio::net::TcpListener::bind(https_addr).await {
                    Ok(https_listener) => {
                        tracing::info!("Kikoeru HTTPS server listening on https://{https_addr}");
                        Some(tokio::spawn(serve_tls(
                            https_listener,
                            acceptor,
                            app.clone(),
                            shutdown_rx.clone(),
                        )))
                    }
                    Err(err) => {
                        tracing::error!(
                            addr = %https_addr,
                            error = %err,
                            "HTTPS 端口绑定失败，将仅以 HTTP 模式运行"
                        );
                        None
                    }
                }
            }
            Err(err) => {
                tracing::error!(
                    error = %err,
                    "HTTPS 服务器启动失败，请检查证书路径以及文件可读性，当前仅以 HTTP 模式运行"
                );
                None
            }
        }
    } else {
        None
    };

    let mut http_shutdown = shutdown_rx;
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            while !*http_shutdown.borrow() {
                if http_shutdown.changed().await.is_err() {
                    break;
                }
            }
        })
        .await?;

    if let Some(task) = https_task {
        let _ = task.await;
    }

    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("收到停止信号，正在优雅关闭服务器...");
}
