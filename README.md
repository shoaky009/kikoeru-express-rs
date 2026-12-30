# kikoeru-express-rs

<p align="center">
  <strong>同人音声 / ASMR 媒体服务器的 Rust 重写版</strong>
</p>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-Axum%20%2B%20SQLite-orange?logo=rust" />
  <img alt="Frontend" src="https://img.shields.io/badge/Web-React%20%2B%20shadcn%2Fui-3b82f6?logo=react" />
  <img alt="Docker" src="https://img.shields.io/badge/Docker-shoaky009%2Fkikoeru--express--rs-2496ed?logo=docker" />
  <img alt="License" src="https://img.shields.io/badge/License-GPL--3.0--or--later-green" />
</p>

[`Number178/kikoeru-express`](https://github.com/Number178/kikoeru-express) 的 Rust 重写版，兼容原版 REST API、iOS 客户端、配置文件与数据卷结构，可直接替换原容器使用。

## 特性

- **兼容原版**：兼容原版接口、iOS 客户端、`config.json` 与目录结构，可直接替换使用
- **轻量低占用**：Rust 单二进制运行，资源占用小
- **画师支持**：支持画师元数据抓取、展示、编辑与检索
- **外部扫描 API**：支持通过 HTTP API Key 触发扫描并订阅进度
- **新版 Web 界面**：基于 React + shadcn/ui 重构，适配桌面与移动端
- **内置 HTTPS**：原生支持 HTTPS 监听，也可配合反向代理部署

## 快速开始

使用 Docker Compose 启动（示例见 [docker-compose.yml](docker-compose.yml)）：

```yaml
services:
  kikoeru:
    image: shoaky009/kikoeru-express-rs:latest
    container_name: kikoeru
    restart: unless-stopped
    ports:
      - "8888:8888"
    environment:
      - TZ=Asia/Shanghai
      # 公网部署建议开启生产模式（强制登录验证）
      # - NODE_ENV=production
      # 外部扫描 API Key（可选）
      # - KIKOERU_SCAN_API_KEY=your-secret-key
      # 抓取代理（可选）
      # - HTTPS_PROXY=http://192.168.1.2:7890
      # - NO_PROXY=localhost,127.0.0.1,192.168.1.0/24
    volumes:
      - ./config:/usr/src/kikoeru/config
      - ./sqlite:/usr/src/kikoeru/sqlite
      - ./covers:/usr/src/kikoeru/covers
      - ./VoiceWork:/usr/src/kikoeru/VoiceWork
```

```bash
docker compose up -d
```

访问 `http://<IP>:8888`，默认管理员账号为 `admin` / `admin`（公网部署请开启 `NODE_ENV=production` 并及时修改密码）。

### 从原版迁移

沿用原有 `config/`、`covers/` 挂载目录即可：
- **全新建库（推荐）**：挂载空的 `sqlite/` 目录并执行一次全量扫描，自动补全画师等元数据。
- **保留历史数据**：先备份原 `sqlite/db.sqlite3`，挂载启动后会自动迁移表结构，再执行一次「刷新元数据」补齐画师信息。

## 触发扫描示例

```bash
curl -X POST http://127.0.0.1:8888/api/scan/trigger \
  -H "Content-Type: application/json" \
  -H "X-API-Key: your-secret-key" \
  -d '{"action":"scan","allRootFolders":true,"workCode":"RJ01234567"}'
```

## 文档

- [部署与迁移指南](docs/DEPLOYMENT.md) — 环境变量、HTTPS / 反向代理、安全配置与迁移说明
- [API 参考文档](docs/API.md) — 外部扫描、SSE 事件流、画师与全量 REST 接口
- [更新日志](CHANGELOG.md) — 版本发布与变更记录

## 与原版的主要差异

| 项目 | 原版 `kikoeru-express` | `kikoeru-express-rs` |
| --- | --- | --- |
| 后端运行时 | Node.js | Rust |
| 数据库 | SQLite / MySQL | 仅 SQLite（WAL） |
| 扫描推送 | Socket.IO | HTTP + SSE |
| 画师信息 | 不支持 | 抓取、展示、编辑与搜索 |
| Web 前端 | Quasar (Vue) | React + shadcn/ui + Vite |

## 本地开发

需要 Rust `1.89+`、Node.js `22+` 与 `ffmpeg` / `ffprobe`：

```bash
# 构建前端
cd web && npm ci && npm run build

# 启动后端（默认监听 8888 并托管 web/dist）
cd .. && cargo run
```

## 致谢与协议

- 基于 [`Number178/kikoeru-express`](https://github.com/Number178/kikoeru-express)（上游源自 [`kikoeru-project/kikoeru-express`](https://github.com/kikoeru-project/kikoeru-express)）。
- 遵循 **GPL-3.0-or-later** 协议，详见 [LICENSE](LICENSE)。仅用于个人本地合法媒体资料管理，不包含任何版权内容。
