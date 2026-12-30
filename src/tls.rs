//! 原生 HTTPS (TLS) 监听支持，基于 rustls + hyper (支持 HTTP/2 与 HTTP/1.1 ALPN)。
//! 兼容原版 `config.json` 的 `httpsEnabled`、`httpsPort`、`httpsCert`、`httpsPrivateKey` 字段。

use anyhow::{bail, Context};
use axum::Router;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder as AutoBuilder;
use hyper_util::service::TowerToHyperService;
use rustls::ServerConfig;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{watch, Semaphore};
use tokio_rustls::TlsAcceptor;

const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP1_HEADER_READ_TIMEOUT: Duration = Duration::from_secs(15);
const HTTP2_MAX_CONCURRENT_STREAMS: u32 = 100;
const MAX_CONCURRENT_TLS_CONNS: usize = 512;

/// 解析证书/私钥路径：
/// - 绝对路径直接使用；
/// - 相对路径优先查找 `data_dir/<path>`（与原版行为一致），不存在时自动回退检查 `data_dir/config/<path>`（便于 Docker 挂载 config 卷直接放证书）。
pub fn resolve_tls_path(data_dir: &Path, raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    let p = Path::new(trimmed);
    if p.is_absolute() {
        return p.to_path_buf();
    }
    let primary = data_dir.join(p);
    if primary.is_file() {
        return primary;
    }
    let in_config = data_dir.join("config").join(p);
    if in_config.is_file() {
        return in_config;
    }
    primary
}

#[expect(
    deprecated,
    reason = "与 reqwest 复用同一 ring 密码学后端，避免引入双份 TLS 密码库膨胀二进制"
)]
fn ring_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// 加载 PEM 证书链与私钥，构建支持 HTTP/2 + HTTP/1.1 的 `TlsAcceptor`。
pub fn load_tls_acceptor(
    data_dir: &Path,
    cert_path: &str,
    key_path: &str,
) -> anyhow::Result<TlsAcceptor> {
    if cert_path.trim().is_empty() || key_path.trim().is_empty() {
        bail!("httpsCert 与 httpsPrivateKey 不能为空");
    }

    let cert_file = resolve_tls_path(data_dir, cert_path);
    let key_file = resolve_tls_path(data_dir, key_path);

    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(&cert_file)
        .with_context(|| format!("无法读取 HTTPS 证书文件: {}", cert_file.display()))?
        .collect::<Result<Vec<_>, _>>()
        .with_context(|| format!("解析 HTTPS 证书 PEM 失败: {}", cert_file.display()))?;

    if certs.is_empty() {
        bail!("HTTPS 证书文件中未找到有效证书: {}", cert_file.display());
    }

    let key = PrivateKeyDer::from_pem_file(&key_file)
        .with_context(|| format!("无法读取或解析 HTTPS 私钥文件: {}", key_file.display()))?;

    let mut server_config = ServerConfig::builder_with_provider(ring_provider())
        .with_safe_default_protocol_versions()
        .context("初始化 TLS 协议版本失败")?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .context("HTTPS 证书与私钥不匹配或无效")?;
    server_config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];

    Ok(TlsAcceptor::from(Arc::new(server_config)))
}

/// 接受并处理 HTTPS 连接，响应 `shutdown` 信号优雅退出。
pub async fn serve_tls(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    app: Router,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut builder = AutoBuilder::new(TokioExecutor::new());
    builder
        .http1()
        .timer(TokioTimer::new())
        .header_read_timeout(HTTP1_HEADER_READ_TIMEOUT);
    builder
        .http2()
        .timer(TokioTimer::new())
        .max_concurrent_streams(HTTP2_MAX_CONCURRENT_STREAMS);
    let builder = Arc::new(builder);
    let conn_limit = Arc::new(Semaphore::new(MAX_CONCURRENT_TLS_CONNS));

    loop {
        let permit = tokio::select! {
            biased;
            res = shutdown.changed() => {
                if res.is_err() || *shutdown.borrow() {
                    break;
                }
                continue;
            }
            res = conn_limit.clone().acquire_owned() => match res {
                Ok(p) => p,
                Err(_) => break,
            },
        };

        let accepted = tokio::select! {
            biased;
            res = shutdown.changed() => {
                if res.is_err() || *shutdown.borrow() {
                    break;
                }
                continue;
            }
            res = listener.accept() => res,
        };

        let (stream, peer) = match accepted {
            Ok(pair) => pair,
            Err(err) => {
                tracing::debug!(error = %err, "HTTPS accept 失败");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };

        let _ = stream.set_nodelay(true);
        let acceptor = acceptor.clone();
        let builder = builder.clone();
        let app = app.clone();
        let mut conn_shutdown = shutdown.clone();

        tokio::spawn(async move {
            let _permit = permit;
            let tls_stream =
                match tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
                    Ok(Ok(s)) => s,
                    Ok(Err(err)) => {
                        tracing::debug!(%peer, error = %err, "TLS 握手失败");
                        return;
                    }
                    Err(_) => {
                        tracing::debug!(%peer, "TLS 握手超时");
                        return;
                    }
                };

            let io = TokioIo::new(tls_stream);
            let service = TowerToHyperService::new(app);
            let conn = builder.serve_connection_with_upgrades(io, service);
            tokio::pin!(conn);

            tokio::select! {
                res = &mut conn => {
                    if let Err(err) = res {
                        tracing::debug!(%peer, error = %err, "HTTPS 连接结束");
                    }
                }
                _ = async {
                    while !*conn_shutdown.borrow() {
                        if conn_shutdown.changed().await.is_err() {
                            break;
                        }
                    }
                } => {
                    conn.as_mut().graceful_shutdown();
                    let _ = tokio::time::timeout(Duration::from_secs(5), conn).await;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use rustls::ClientConfig;
    use rustls_pki_types::ServerName;
    use std::process::Command;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::TlsConnector;

    fn generate_test_ca_and_leaf(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let ca_key = dir.join("ca.key");
        let ca_cert = dir.join("ca.crt");
        let leaf_key = dir.join("kikoeru.key");
        let leaf_csr = dir.join("leaf.csr");
        let leaf_cert = dir.join("kikoeru.crt");
        let ext = dir.join("leaf.ext");

        assert!(Command::new("openssl")
            .args([
                "req",
                "-x509",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:prime256v1",
                "-nodes",
                "-keyout",
                ca_key.to_str().unwrap(),
                "-out",
                ca_cert.to_str().unwrap(),
                "-days",
                "1",
                "-subj",
                "/CN=Kikoeru Test CA",
                "-addext",
                "basicConstraints=critical,CA:TRUE",
                "-addext",
                "keyUsage=critical,keyCertSign",
            ])
            .status()
            .expect("openssl required")
            .success());

        assert!(Command::new("openssl")
            .args([
                "req",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:prime256v1",
                "-nodes",
                "-keyout",
                leaf_key.to_str().unwrap(),
                "-out",
                leaf_csr.to_str().unwrap(),
                "-subj",
                "/CN=localhost",
            ])
            .status()
            .unwrap()
            .success());

        std::fs::write(
            &ext,
            "basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost,IP:127.0.0.1\n",
        )
        .unwrap();

        assert!(Command::new("openssl")
            .args([
                "x509",
                "-req",
                "-in",
                leaf_csr.to_str().unwrap(),
                "-CA",
                ca_cert.to_str().unwrap(),
                "-CAkey",
                ca_key.to_str().unwrap(),
                "-CAcreateserial",
                "-out",
                leaf_cert.to_str().unwrap(),
                "-days",
                "1",
                "-extfile",
                ext.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success());

        (ca_cert, leaf_cert, leaf_key)
    }

    #[test]
    fn resolve_tls_path_falls_back_to_config_subdir() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg_dir = tmp.path().join("config");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        let cert = cfg_dir.join("kikoeru.crt");
        std::fs::write(&cert, b"dummy").unwrap();

        assert_eq!(resolve_tls_path(tmp.path(), "kikoeru.crt"), cert);
        assert_eq!(resolve_tls_path(tmp.path(), cert.to_str().unwrap()), cert);
        assert_eq!(
            resolve_tls_path(tmp.path(), "missing.crt"),
            tmp.path().join("missing.crt")
        );
    }

    #[tokio::test]
    async fn native_https_server_serves_health_over_tls_and_shuts_down() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg_dir = tmp.path().join("config");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        let (ca_cert, _leaf_cert, _leaf_key) = generate_test_ca_and_leaf(&cfg_dir);

        // 通过相对文件名验证自动从 config/ 目录加载
        let acceptor = load_tls_acceptor(tmp.path(), "kikoeru.crt", "kikoeru.key").unwrap();

        let app = Router::new().route("/api/health", get(|| async { "ok" }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = watch::channel(false);

        let server_task = tokio::spawn(serve_tls(listener, acceptor, app, rx));

        // 客户端信任测试 CA 并走真实 TLS 发起 HTTP/1.1 请求
        let mut root_store = rustls::RootCertStore::empty();
        for c in CertificateDer::pem_file_iter(&ca_cert).unwrap() {
            root_store.add(c.unwrap()).unwrap();
        }
        let client_cfg = ClientConfig::builder_with_provider(ring_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(root_store)
            .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(client_cfg));

        let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut tls = connector
            .connect(ServerName::try_from("localhost").unwrap(), tcp)
            .await
            .unwrap();
        tls.write_all(b"GET /api/health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut resp = String::new();
        tls.read_to_string(&mut resp).await.unwrap();
        assert!(
            resp.starts_with("HTTP/1.1 200 OK"),
            "unexpected response: {resp}"
        );
        assert!(resp.ends_with("ok"), "unexpected body: {resp}");

        let _ = tx.send(true);
        tokio::time::timeout(Duration::from_secs(3), server_task)
            .await
            .expect("HTTPS server should shut down promptly")
            .unwrap();
    }
}
