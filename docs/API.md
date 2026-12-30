# API 参考文档

所有接口统一挂载在 `/api` 前缀下，保持与 `kikoeru-express`（`v0.6.21`）及 iOS 客户端 `KikoeruApp` / `Kiiteru` 的高度兼容，并扩展了画师与外部 HTTP 扫描接口。

---

## 1. 认证与权限

当 `config.auth = true`（或环境变量 `NODE_ENV=production`）时，除公开接口外所有 `/api/*` 均需携带凭据：

| 凭据方式 | 适用范围 | 示例 |
| --- | --- | --- |
| `Authorization: Bearer <jwt>` | 全部接口 | `Authorization: Bearer eyJhbGci...` |
| `?token=<jwt>` | 全部接口（主要用于封面、`<img>`、`<audio>`、SSE） | `/api/cover/123456?token=eyJ...` |
| `X-API-Key: <scanApiKey>` | **仅 `/api/scan/*`** | `X-API-Key: your-secret-scan-key` |
| `Authorization: Bearer <scanApiKey>` / `?apiKey=<scanApiKey>` | **仅 `/api/scan/*`** | `/api/scan/events?apiKey=...` |

- **公开接口**：`GET /api/health`、`POST /api/auth/me`（登录）、`GET /api/me`（临时重定向至 `/api/auth/me`）。
- **权限分级**：
  - 普通登录用户：浏览作品、搜索、播放/下载媒体、读取歌词、个人评分/评价/进度、个人播放历史与个人播放列表。
  - 管理员（`name == "admin"` 或 `group == "administrator"`，以及对 `/api/scan/*` 有效的 `scanApiKey`）：配置修改、用户管理、扫描控制、删除/编辑作品、封面修改、作品文件写操作、同步器、歌词写盘、标签刷新与反和谐。
- 当 `config.auth = false` 时，所有请求均视为默认 `admin`（生产公网部署请务必开启鉴权）。

---

## 2. 外部 HTTP 扫描 API（新增）

### `POST /api/scan/start`（别名 `POST /api/scan/trigger`）

触发扫描、元数据刷新、封面补齐、清理失效作品或后台音轨文件扫描。

**请求体（JSON，所有字段均可选，空体默认全库 `scan`）：**

```json
{
  "action": "scan",
  "rootFolder": "VoiceWork",
  "rootFolders": ["VoiceWork", "OpenListLib"],
  "allRootFolders": false,
  "includeOrphanWorks": false,
  "workCode": "RJ01234567",
  "path": "社团名/RJ01234567"
}
```

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `action` | `string` | `scan`（增量扫描，默认）/ `update`（刷新全量元数据含画师）/ `cover`（补齐缺失封面）/ `cleanup`（清理已不存在作品）/ `work_files`（后台扫描全部音频时长与音轨） |
| `rootFolder` | `string` | 可选，单个媒体库名称（自动与 `rootFolders` 合并去重） |
| `rootFolders` | `string[]` | 可选，限定一个或多个媒体库名称 |
| `allRootFolders` | `boolean` | 是否作用于全部媒体库；显式传 `false` 且未给任何范围参数时返回 `400` |
| `includeOrphanWorks` | `boolean` | 仅对 `cleanup` 生效：是否同时清理已从配置移除媒体库中的孤立作品（默认 `false`） |
| `workCode` | `string` | 可选，限定单个番号（如 `RJ01234567`、`BJ123456`、`VJ123456`、`CC000001`） |
| `path` | `string` | 可选，限定媒体库内相对路径（禁止 `..` 与绝对路径） |

> 多个范围条件（`rootFolders`、`workCode`、`path`）取**交集**。`cleanup` 执行前会检查目标媒体库根目录是否健康可用，离线或未挂载的媒体库会被自动跳过绝不误删。

**运行期重复触发行为（单次待补扫合并）：**
- 若当前空闲：立即启动任务，返回：
  ```json
  { "started": true, "queued": false, "jobId": "uuid...", "message": "已启动 scan 任务" }
  ```
- 若当前已有任务运行中：不会丢弃请求，也不堆积长队列，而是打上「结束后再补扫一次」标记并返回：
  ```json
  { "started": false, "queued": true, "jobId": "当前运行中的jobId", "message": "已有扫描任务正在运行，已记录并在完成后自动再次执行 (scan)" }
  ```
  运行期间若被多次触发，多次触发合并为一次补扫；若多次触发为不同的单作 `workCode`/`path`，自动合并为对应媒体库并集的一次增量扫描，避免漏扫。

### `GET /api/scan/status`

获取当前扫描任务快照、统计数据、活跃任务日志、最近日志及后台文件队列状态：

```json
{
  "running": true,
  "pendingRescan": false,
  "action": "scan",
  "jobId": "uuid...",
  "startedAt": 1766970000000,
  "finishedAt": null,
  "summary": null,
  "stats": {
    "total": 100,
    "added": 3,
    "updated": 1,
    "skipped": 96,
    "failed": 0,
    "removed": 0,
    "kept": 0
  },
  "activeTasks": [],
  "results": [],
  "mainLogs": [],
  "workQueue": { "busy": false, "queueLength": 0, "finishedWorks": 10 }
}
```

### `GET /api/scan/events`（SSE）

Server-Sent Events 实时推送流（`Content-Type: text/event-stream`，已禁用 gzip 压缩与内置 15s 心跳）：
- 连接建立后立即推送一条 `snapshot` 事件：`{"type":"snapshot","status":{...}}`
- 过程增量事件：
  - `{"type":"log","level":"info|warn|error","message":"...","timestamp":...}`
  - `{"type":"task","code":"RJ...","level":"...","message":"...","timestamp":...}`
  - `{"type":"task_done","code":"RJ...","result":"added|updated|skipped|failed","count":1}`
  - `{"type":"finished","action":"scan","message":"...","stats":{...}}`
  - `{"type":"error","message":"..."}`

### `POST /api/scan/stop`

取消当前扫描任务，同时清空 `pendingRescan` 待补扫标记并取消运行中的批量 `workQueue` 扫描。

### 辅助队列与孤立统计接口（管理员）
- `GET /api/scan/work-queue` — 查看后台文件/时长扫描队列状态
- `POST /api/scan/work-queue` — 手动批量入队 `{ "rootFolders": [...] }`
- `POST /api/scan/work-queue/cancel` — 取消批量文件队列
- `GET /api/scan/orphan-works` — 统计已移除媒体库中的孤立作品数量

---

## 3. 画师（Illustrator）与高级搜索 API（新增）

### 画师元数据格式
每个作品对象（`/api/works`、`/api/work/:id`、`/api/workInfo/:code`、`/api/search` 等）均包含 `illustrators` 字段：

```json
"illustrators": [
  { "id": "xxxxxxxx-xxxx-5xxx-xxxx-xxxxxxxxxxxx", "name": "画师名" }
]
```

### 画师分类接口
- `GET /api/illustrators/`（及 `/api/illustrators`）— 返回所有画师列表及作品计数 `[{ "id": "...", "name": "...", "count": 12 }]`
- `GET /api/illustrators/:id` — 获取单个画师信息
- `GET /api/illustrators/:id/works?page=1&order=release&sort=desc` — 分页获取指定画师下的作品列表

### 搜索接口 `GET /api/search`

支持两种查询方式：

1. **普通模糊搜索**：`GET /api/search?keyword=关键词&page=1&order=release&sort=desc`
   - 自动匹配作品标题、番号（`RJ`/`BJ`/`VJ`/`CC`）、社团名、声优名、标签名以及**画师名**。
2. **高级条件搜索**：`GET /api/search?keyword=<JSON数组>`
   - `keyword` 为 URL 编码的 JSON 数组 `[{"t": <type>, "d": "<value>"}]`，条件之间取 AND：

| `t` 值 | 含义 | `d` 示例 |
| --- | --- | --- |
| `1` | 模糊关键词（标题/社团/声优/标签/画师/番号） | `"耳かき"` |
| `2` | 声优 ID（UUID v5） | `"699d9c07-..."` |
| `3` | 标签 ID（整数） | `"497"` |
| `4` | 社团 ID（整数） | `"1105"` |
| `5` | 精确番号 / 数字 ID | `"RJ01234567"` |
| `6` | **画师 ID（UUID v5，新增）** | `"a1b2c3d4-..."` |

---

## 4. 原版兼容 REST API 总览

| 模块 | 主要端点 |
| --- | --- |
| **健康与能力检测** | `GET /api/health`、`GET /api/version`、`GET /api/caniuse?apiName=waveform,playlists,work_files,illustrators,http_scan,...` |
| **认证与用户** | `POST /api/auth/me`、`GET /api/auth/me`、`GET /api/credentials/users`、`POST/PUT/DELETE /api/credentials/user`、`POST /api/credentials/user/reset` |
| **配置管理** | `GET /api/config/shared`、`GET/PUT /api/config/admin`、`POST /api/config/admin/refresh-tags` |
| **作品与分类** | `GET /api/works`、`GET /api/work/:id`、`DELETE /api/work/:id?deleteFiles=true`、`GET /api/workInfo/:code`、`GET /api/cover/:id?type=main\|sam\|240x240`、`GET /api/tracks/:id`、`GET /api/{circles,tags,vas,illustrators}/` 及 `/:id/works` |
| **作品运维与编辑** | `POST /api/edit/work/:id`、`GET /api/edit/work/:id/dlsite`、`POST /api/edit/img/:id`、`POST /api/edit/recover/img/:id`、`POST /api/work/scan/:id`、`POST /api/work/:id/cover`、`POST /api/work/fix/gbk/:id`、`GET /api/work/:id/fileinfo`、`GET /api/work/:id/trackinfo`、`POST /api/uncensor/tags` |
| **媒体流与处理** | `GET /api/media/stream/:id/:seq`、`GET /api/media/download/:id/:seq`、`GET /api/media/transcode/:id/:seq?bitRate=128`、`GET /api/media/pre-transcode-status/:id/:seq`、`GET /api/media/check-lrc/:id/:seq`、`GET /api/media/list-lrc/:id/:seq`、`GET /api/media/get-lrc/:id/:seq`、`POST /api/media/save-lrc/:id`、`GET/POST /api/media/task/{transcode,loudnorm,waveform}/{status,start,stream_notify,result}/:id/:seq` |
| **评价、历史与歌单** | `GET/PUT/DELETE /api/review`、`GET/PUT/DELETE /api/histroy`（及 `/api/history` 别名）、`GET/POST /api/playlists`、`GET/PATCH/DELETE /api/playlists/:id`、`POST/DELETE /api/playlists/:id/works`、`PUT /api/playlists/:id/works/reorder`、`GET/POST/DELETE /api/playlists/:id/cover` |
| **作品文件管理** | `GET /api/files/:id/{tree,download,content}`、`POST /api/files/:id/{rename,mkdir,move,copy,delete,upload,fix-gbk}` |
| **目录浏览** | `GET /api/browse/roots`、`GET /api/browse/list?path=...` |
| **AI 字幕翻译** | `GET/POST /api/lyric/translate/*`（兼容原版 Host/Worker 分发协议） |
| **服务器同步器** | `GET/POST /api/syncer`、`GET/DELETE /api/syncer/task`、`POST /api/syncer/task/{stop,restart}` |

### `/api/caniuse` 能力列表
当前服务端声明支持的能力：
- `waveform`（KWAV v4 波形）
- `total_duration_order`（按总时长排序）
- `loudnorm_version_2`（ebur128 响度）
- `transcode_version_2`（流式转码任务）
- `playlists`（多播放列表）
- `work_files`（作品文件管理）
- `illustrators`（画师元数据与搜索）
- `http_scan`（外部 HTTP 扫描与 SSE 事件流）
