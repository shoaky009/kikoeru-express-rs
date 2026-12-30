# 更新日志

本项目的所有重要变更都会记录在此文件中。

格式基于 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，版本号遵循 [语义化版本](https://semver.org/lang/zh-CN/)。

## [Unreleased]

## [0.6.22] - 2026-12-30

### 优化
- 悬浮字幕改为指针捕获 + GPU 合成层（`translate3d`）拖动，消除拖动过程中的频繁重排、React 重渲染与 `resize` 监听抖动，拖动更流畅跟手。
- 修复字幕静默空行切换时卸载组件导致拖拽位置重置的问题，并自动在换行或窗口缩放后保持在视口范围内。

## [0.6.21] - 2026-12-30

### 新增
- 基于 [`Number178/kikoeru-express`](https://github.com/Number178/kikoeru-express)（`v0.6.21`）使用 Rust（Axum + SQLite WAL）完成重写，保持与原版 REST API、iOS 客户端（`KikoeruApp` / `Kiiteru`）、`config.json` 及 Docker 挂载卷兼容。
- 新增画师元数据支持：自动刮削、持久化、手动编辑、分类浏览、模糊搜索及高级搜索筛选。
- 新增外部 HTTP 扫描接口（`/api/scan/start`、`/api/scan/trigger`、`/api/scan/status`、`/api/scan/events` SSE、`/api/scan/stop`），支持独立的 `scanApiKey` / `KIKOERU_SCAN_API_KEY` 鉴权，以及扫描期间重复触发自动合并补扫。
- 原生支持 HTTPS 监听（基于 `rustls`，支持 TLS 1.2/1.3 与 HTTP/2），兼容 `httpsEnabled`、`httpsPort` / `HTTPS_PORT`、`httpsCert`、`httpsPrivateKey` 配置项。
- 使用 React 19、shadcn/ui、Tailwind CSS v4 与 Vite 重构 Web 界面：
  - 适配手机 / 平板 / 桌面三端布局，支持按设备独立配置作品卡片展示项与「R18 封面自动模糊」（默认关闭）。
  - 顶部搜索框支持即时联想下拉面板（输入即预览匹配的社团、声优、画师、标签与作品，支持键盘上下键选择）。
  - 支持底部横栏与大封面悬浮卡片两种播放器形态，提供顺滑的进度/音量拖拽（支持桌面端滚轮微调音量）、系统 Media Session 联动、全局快捷键、页面内悬浮字幕及独立置顶字幕窗口。
  - 提供首页「继续收听」历史条、播放列表拖拽排序、作品文件管理与管理后台。
- 完善 GitHub Actions CI、依赖与容器镜像安全审计，以及 `linux/amd64` / `linux/arm64` 多架构自动发布流程。

### 变更
- 使用单文件 Rust 后端与 SQLite WAL 替代原 Node.js 运行时与 MySQL，结合 `jemalloc` 空闲内存回收降低常驻内存占用。
- 使用标准 HTTP + SSE 接口替代原 Socket.IO 扫描推送。
- Docker 镜像升级至 Debian 13（`debian:trixie-slim`），内置精简音频专用 FFmpeg/FFprobe 与原生健康检查命令。

### 安全
- 严格校验封面类型白名单与上传图片的 JPEG 魔数，按路由分级限制请求体与上传大小。
- 增加内存有界的登录失败限频（`429` + `Retry-After`）与常量时间 API Key 比对。
- 添加常见安全响应头、作品内联文件 CSP 沙箱及脱敏请求日志，防止路径穿越与凭证泄露。
- 增加 TLS 并发连接数、HTTP/1.1 请求头超时、HTTP/2 流上限，以及 FFmpeg/FFprobe 协议白名单与远程 I/O 超时保护。
- 扫描清理前校验挂载目录与离线媒体库状态，避免空挂载误删入库数据；强化管理接口管理员权限校验。
