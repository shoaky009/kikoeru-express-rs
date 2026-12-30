# 生产部署与迁移指南

---

## 1. 生产级 Docker Compose 配置

```yaml
services:
  kikoeru:
    image: shoaky009/kikoeru-express-rs:latest
    container_name: kikoeru
    restart: unless-stopped
    ports:
      # 配合反向代理部署时建议仅绑定回环地址；若使用内置原生 HTTPS，可只映射 8443
      - "127.0.0.1:8888:8888"
      # - "8443:8443"
    # 可选（公网最小权限加固）：若宿主机挂载目录已 chown 1000:1000，建议启用非 root 与权限收敛
    # user: "1000:1000"
    # cap_drop:
    #   - ALL
    # security_opt:
    #   - no-new-privileges:true
    environment:
      # 强烈推荐：公网部署开启生产模式，强制要求登录验证（auth=true）
      - NODE_ENV=production
      # 可选：独立的外部扫描 API Key（支持随时修改容器环境变量完成轮换）
      - KIKOERU_SCAN_API_KEY=replace-with-strong-random-key
      # 可选：时区
      - TZ=Asia/Shanghai
      # 可选：如需通过代理抓取 DLsite，填写 HTTP/HTTPS 代理并排除内网地址
      # - HTTP_PROXY=http://192.168.1.2:7890
      # - HTTPS_PROXY=http://192.168.1.2:7890
      # - NO_PROXY=localhost,127.0.0.1,192.168.1.0/24
    volumes:
      - ./config:/usr/src/kikoeru/config
      - ./sqlite:/usr/src/kikoeru/sqlite
      - ./covers:/usr/src/kikoeru/covers
      # 本地音声目录挂载（可挂载多个目录，在管理后台分别添加）
      - /mnt/nas/VoiceWork:/usr/src/kikoeru/VoiceWork
```

镜像内置 `HEALTHCHECK`（每 30 秒探测 `/api/health`）与 `tini` 进程回收，可直接接入 Docker Compose / Portainer / Watchtower 健康检查。

### 环境变量一览

| 环境变量 | 说明 | 默认值 |
| --- | --- | --- |
| `IS_DOCKER` | 标记 Docker 运行环境（镜像内已预设为 `true`） | 镜像内 `true` |
| `PORT` | HTTP 监听端口，覆盖 `config.json` 中的 `listenPort` | `8888` |
| `HTTPS_PORT` | HTTPS 监听端口，覆盖 `config.json` 中的 `httpsPort` | `8443` |
| `NODE_ENV` | 设为 `production` 时强制开启 `auth=true`（登录验证） | 未设置 |
| `KIKOERU_DATA_DIR` | 覆盖数据根目录（存放 `config/`、`sqlite/`、`covers/`） | 容器内 `/usr/src/kikoeru` |
| `FREEZE_CONFIG_FILE` | 非空时禁止将配置写回 `config.json` | 未设置 |
| `KIKOERU_SCAN_API_KEY` | 外部扫描 API Key（优先于 `config.json`，不持久化，支持容器随时轮换） | 未设置 |
| `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY` | 外部 HTTP 请求系统代理（当 `config.json` 未设置 `httpProxyHost` 时生效；若使用内网 OpenList 请加入 `NO_PROXY`） | 未设置 |

---

## 2. HTTPS 配置（原生 TLS 或反向代理）

`kikoeru-express-rs` 支持两种 HTTPS 部署方式：

### 方式 A：内置原生 HTTPS（基于 `rustls`，支持 HTTP/2 + HTTP/1.1）
无需额外部署反代，将 PEM 格式证书和私钥放到挂载的 `config/` 目录（如 `config/kikoeru.crt`、`config/kikoeru.key`），在管理后台 **系统设置 → 服务与访问** 中开启 **HTTPS** 并填写端口（默认 `8443`，也可通过 `HTTPS_PORT` 环境变量覆盖）和文件名，重启容器后即同时监听 HTTP + HTTPS（公网部署时仅对外映射 `8443` 即可）。

### 方式 B：通过 Nginx / Caddy 反向代理终结 HTTPS（公网多服务推荐）

> **关键注意事项**：
> 1. SSE 接口（`/api/scan/events` 与 `/api/media/task/*/stream_notify/*`）必须关闭代理缓冲，否则实时日志和进度条会卡顿。
> 2. 文件上传接口（`/api/files/:id/upload`）后端上限为 512 MB（其余接口默认收紧为 4 MB），请相应放宽反代上传大小限制。
> 3. 后端已内置登录失败限流、安全响应头与 TLS 并发/慢速请求保护；公网部署仍建议在反代层配置按 IP 限流与证书自动续期。

### Nginx 示例

```nginx
server {
    listen 443 ssl http2;
    server_name kikoeru.example.com;

    ssl_certificate     /etc/nginx/certs/fullchain.pem;
    ssl_certificate_key /etc/nginx/certs/privkey.pem;

    client_max_body_size 512M;

    # SSE 实时事件流：关闭缓冲与超长读超时
    location ~ ^/api/(scan/events|media/task/[^/]+/stream_notify/) {
        proxy_pass http://127.0.0.1:8888;
        proxy_http_version 1.1;
        proxy_set_header Connection "";
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_buffering off;
        proxy_cache off;
        chunked_transfer_encoding on;
        proxy_read_timeout 3600s;
    }

    # 常规 Web 与 API / 媒体流（透传 Range 请求）
    location / {
        proxy_pass http://127.0.0.1:8888;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_request_buffering off;
        proxy_read_timeout 600s;
    }
}
```

### Caddy 示例

Caddy 默认自动申请 HTTPS 证书并原生流式透传 SSE 与 Range 请求：

```caddyfile
kikoeru.example.com {
    reverse_proxy 127.0.0.1:8888 {
        flush_interval -1
    }
}
```

---

## 3. 从原版 `number17/kikoeru:latest` 迁移

### 方案 A：全新 SQLite 库重新扫描（最干净、推荐）
如果你不需要保留原库中的评分、播放历史、播放列表和手动编辑元数据：
1. 保留原有的 `config/`（直接复用媒体库路径、代理、标签语言等配置）与 `covers/`（复用已有封面大幅加速扫描）。
2. 新建一个空的 `sqlite/` 目录并挂载到 `/usr/src/kikoeru/sqlite`。
3. 使用 `shoaky009/kikoeru-express-rs:latest` 启动容器。
4. 登录管理后台（默认 `admin` / `admin`，若开启鉴权请立即改密）执行一次 **全量扫描 (`scan`)**，新库会自动写入全部作品元数据与画师信息。

### 方案 B：保留原版 SQLite 数据原地迁移
如果你希望保留原库的账号、评分、评语、收听进度、播放历史与播放列表：
1. **务必先备份**原 `sqlite/db.sqlite3`（例如 `cp sqlite/db.sqlite3 sqlite/db.sqlite3.bak`）。
2. 原样挂载 `config/`、`sqlite/`、`covers/` 启动新容器。
3. 首次启动会自动完成：
   - 新建 `t_illustrator` / `r_illustrator_work` 表并重建 `staticMetadata` 视图；
   - 补齐老版本库可能缺失的列并回填 `original_work_id = id`；
   - 将历史浮点 `t_track.mtime` 规范化为整数；
   - 按原版逻辑安全合并 `t_review` 中 `work_id` 带 `.0` 的历史重复行，不丢失较新的评分或收听进度。
4. 启动成功后，在扫描控制台执行一次 **刷新元数据 (`update`)**，即可为已有作品补齐画师信息（已标记 `is_custom_meta=1` 的手动编辑作品与 CC 自定义作品会自动跳过）。

---

## 4. 下载器 Webhook 自动触发扫描示例

结合外部 HTTP 扫描接口的「运行期自动补扫合并」机制，下载器（如 Aria2 / qBittorrent / 自建脚本）在每个作品下载解压完成后直接发一次 POST 即可，无需担心并发冲突或漏扫：

```bash
#!/usr/bin/env bash
# 示例：下载完成后回调通知 Kikoeru 增量扫描
WORK_CODE="$1" # 例如 RJ01234567

curl -fsS -X POST "http://127.0.0.1:8888/api/scan/trigger" \
  -H "Content-Type: application/json" \
  -H "X-API-Key: ${KIKOERU_SCAN_API_KEY}" \
  -d "{\"action\":\"scan\",\"allRootFolders\":true,\"workCode\":\"${WORK_CODE}\"}"
```

- 空闲时立即精准扫描 `WORK_CODE`。
- 扫描运行中若连续回调多个不同的 `WORK_CODE`，服务端自动合并为当前任务结束后的一次增量扫描，把期间新增的作品一并入库。

---

## 5. 上线前安全检查清单

- [ ] 公网访问已开启 `NODE_ENV=production`（强制 `auth=true`）。
- [ ] 已修改默认 `admin` 账号的初始密码 `admin`。
- [ ] 如启用了外部扫描回调，已设置足够长度的随机 `KIKOERU_SCAN_API_KEY`（建议 `openssl rand -hex 32`）。
- [ ] 仅通过 HTTPS（原生 `8443` 或反向代理 `443`）对外暴露服务，未直接将明文 HTTP `8888` 端口暴露到公网。
- [ ] 公网容器推荐启用 `user: "1000:1000"`、`cap_drop: [ALL]`、`no-new-privileges:true`（提前对挂载目录执行 `chown -R 1000:1000`）。
- [ ] 使用远程 OpenList 或 NAS 挂载时，在确认挂载健康后再执行 `cleanup` 清理操作（后端已内置离线保护，但仍建议保持良好习惯）。
