# 自托管指南

teamai 可以只用两个二进制文件自托管：

- `teamai`：HTTP / WebSocket 服务端（`serve`）、CLI、MCP stdio 服务端
- `teamai-daemon`：跑在真正执行 Agent 的机器上的远程 runtime

仓库自带 `Dockerfile` 与 `docker-compose.yml`，默认以非 root 用户运行服务端，数据落在 SQLite 文件 `/data/teamai.db`（WAL 模式）。

## 快速开始（Docker Compose）

需要 Docker 与 Compose 插件。

```bash
export TEAMAI_TOKEN="$(openssl rand -hex 24)"
docker compose up -d --build
curl http://127.0.0.1:8787/health
# {"status":"ok"}

docker compose logs -f server
```

- `--build` 只在首次或代码变更后需要
- 端口默认映射 `127.0.0.1:8787` 到宿主机的 `127.0.0.1:8787`（容器内 `0.0.0.0:8787`）；需要对外网开放时可用 `TEAMAI_PORT` 调整端口并配合反向代理 + TLS
- 数据在命名卷 `teamai-data` 中；重启容器不丢数据
- `TEAMAI_TOKEN` 是主令牌，等同 owner；不要提交到仓库或写进镜像

客户端连接：

```bash
export TEAMAI_TOKEN="<上面的令牌>"
teamai --server http://127.0.0.1:8787 issue ls
# 或
teamai --server http://127.0.0.1:8787 agent ls
```

浏览器打开 `http://127.0.0.1:8787/`，输入同一个 `TEAMAI_TOKEN`（或成员个人令牌）即可使用内嵌的 Web/PWA 工作台；移动端浏览器可“添加到主屏幕”。页面外壳与静态资源免鉴权，所有任务、文档与收件箱数据仍通过 `/api/*` 的令牌鉴权读取。快捷键支持 `Ctrl/⌘ + K` 或 `/` 聚焦任务搜索、`Ctrl/⌘ + N` 或 `N` 新建任务、`1–4` 切换视图、`?` 打开快捷键面板、`Esc` 关闭弹窗或任务详情。

本地命令行直连容器内数据库（用于多工作区管理等）：

```bash
docker compose exec server teamai --db /data/teamai.db workspace ls
docker compose exec server teamai --db /data/teamai.db workspace new "二队" --slug team-b
```

服务端进程启动时选定一个工作区：

```bash
docker compose run --rm server --db /data/teamai.db --workspace team-b serve --addr 0.0.0.0:8787
```

## 连接远程 Runtime（daemon）

服务端容器只负责控制面；真正运行 Agent CLI（mcode、codex、claude 等）的机器需要 `teamai-daemon`。Daemon 需要本机已安装对应 Agent CLI 并完成登录，环境变量 `TEAMAI_PROVIDER_<NAME>` 可覆盖 ACP 启动命令。

```bash
cargo build --release -p teamai-daemon

TEAMAI_PROVIDER_MYAGENT="my-agent --acp" \
./target/release/teamai-daemon \
  --server http://127.0.0.1:8787 \
  --token "$TEAMAI_TOKEN" \
  --name build-box \
  --provider myagent \
  --repo /path/to/your/repo \
  --worktree-root /path/to/worktrees
```

- `--provider` 可重复传多个，声明这台机器能跑哪些 provider
- 服务端地址必须能被 daemon 主机访问；如果服务端跑在 Compose 里，daemon 在宿主机上使用 `http://127.0.0.1:8787`（或你的反代地址）
- Daemon 断线后服务端会把它标为离线；派活前可在 `GET /api/runtimes` 确认 `connected: true`
- 智能体绑定远程 runtime 后，自动认领、Autopilot 与手动派发都会走对应的远程机器

## 不用 Docker 直接运行

```bash
# 服务端 + CLI
cargo build --release -p teamai-cli
./target/release/teamai --db /var/lib/teamai/teamai.db serve --addr 127.0.0.1:8787 --token "$TEAMAI_TOKEN"

# 另一个终端：客户端
TEAMAI_TOKEN=... ./target/release/teamai --server http://127.0.0.1:8787 issue ls
```

`teamai serve` 的令牌可通过 `--token` 或环境变量 `TEAMAI_TOKEN` 提供，至少 8 个字符。

## 数据与备份

- 数据库默认位置：`~/.teamai/teamai.db`（可用 `--db` 覆盖）；Docker 中为 `/data/teamai.db`
- 使用 SQLite WAL，运行中还会有 `teamai.db-wal`、`teamai.db-shm`
- 备份前建议先停写（停止容器或进程），再复制整个 `/data` 目录；或使用 `sqlite3 teamai.db ".backup backup.db"`
- 多工作区数据在同一个数据库文件里，迁移数据库即可整体迁移

## 反向代理与 WebSocket

桌面端与 `--server` 客户端会连接：

- `/` 与 `/app.css`、`/app.js`、`/manifest.webmanifest`、`/sw.js`、`/icon.svg`：Web/PWA 工作台静态资源（免鉴权）
- `/api/*`：HTTP JSON 接口
- `/ws?token=<TOKEN>`：领域事件 WebSocket 流
- `/runtime/ws`：远程 daemon 通道（主令牌）

反向代理需要透传 WebSocket Upgrade 头并关闭长连接超时。Nginx 示例：

```nginx
location / {
    proxy_pass http://127.0.0.1:8787;
    proxy_http_version 1.1;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection "upgrade";
    proxy_set_header Host $host;
    proxy_read_timeout 3600s;
}
```

生产环境建议在反向代理层终止 TLS，不要把明文 8787 暴露到公网。

## 鉴权与权限

- 主令牌（`TEAMAI_TOKEN` / `--token`）：等同工作区 owner，可管理所有对象与令牌
- 个人令牌：在桌面端「设置 → 成员 → 访问令牌」、CLI `teamai token new` 或 MCP 工具中签发；HTTP 层按 `owner/admin/member/viewer` 角色约束
- 项目访问白名单与成员可运行智能体白名单见 README；它们只在 HTTP 个人令牌路径生效，桌面端本地直连 SQLite 不走令牌鉴权

## 桌面端

桌面端是独立的 gpui-kit 程序，不包含在服务端镜像里。构建方式与 Linux 系统依赖见 [README.md](README.md)；启动时可指定数据库、仓库与工作区：

```bash
cargo run -p teamai-app -- ~/.teamai/teamai.db --workspace team-b /path/to/repo
```

## 已知限制

- 当前 `teamai serve` 一个进程服务一个工作区；多工作区可用 `--workspace` 启动多个实例（使用同一个 SQLite 文件时注意 SQLite 单写者限制，建议每个实例独立数据库或仅一个实例写入）
- Web/PWA 工作台覆盖任务、收件箱、项目文档协同与工作区概览；成员/项目/状态列/集成等管理动作仍使用桌面端、CLI、MCP 或 HTTP 接口；Service Worker 只缓存页面外壳，不缓存业务数据，离线时不能写入
- 项目/成员个人访问范围、成员令牌等能力在 HTTP 层生效；本地 CLI 与桌面端直连模式不做令牌鉴权
- 集成与渠道支持配置、PR 手动回链，以及 Webhook / Slack / 飞书 / 钉钉 / 企业微信 / Telegram 出站消息（关键事件自动通知 + 手动 `/api/channels/{id}/notify`；飞书/钉钉支持 `config.secret` 加签）；通用 Webhook 渠道支持带密钥的入站消息转任务（`POST /webhooks/channels/{id}`，`config.project` / `config.agent` 可选）；不含真实 OAuth 授权、自动拉取 PR、各平台入站验签或微信个人号出站
- 运行中的 Agent 暂不支持 steering（ACP v1 同一时间只允许一个 prompt turn）
