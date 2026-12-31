# teamai

用 **Rust + gpui-kit** 复刻 Multica 核心体验的团队协作工作台：把人类同事和 AI Agent 放进同一个工作区，任务像分给同事一样交给 Agent，Agent 自己领活、汇报进展、请求权限，跑完交回待评审，人拍板才算完成；服务端还内嵌一份可安装的响应式 Web/PWA 工作台。

![teamai 桌面端工作台：看板、任务详情与 Agent 实时运行日志](docs/images/board.png)

<sub>桌面端工作台：看板 · 任务详情 · Agent 运行日志 —— 人和 Agent 在同一个工作区里干活</sub>

## 为什么是 teamai

- **任务像分给同事一样交给 Agent。** 排队 → 认领 → 干活 → 交回待评审，人拍板才算完成；Agent 也会主动汇报进展、请求权限。
- **Agent 的每一步都看得见。** 运行日志、工具调用、权限申请、token 与成本逐条可查，出问题能倒着追。
- **一套能力，多种入口。** 桌面端、CLI、HTTP API、MCP stdio 行为一致，Agent 也能反过来用 MCP 操作任务；浏览器与移动端可直接使用服务端内嵌的 Web/PWA 工作台。
- **谁都能接进来。** 内置 31 个 Agent CLI 预设（Claude Code / Codex / Cursor / DeepSeek Harness …），任何 ACP 服务都能用 `TEAMAI_PROVIDER_*` 接上。
- **自己托管。** `Dockerfile` + `docker-compose.yml` 一把起服务端，数据留在本地 SQLite。

## 界面一览

| 看板 | 任务详情 | 与智能体私聊 |
|:--:|:--:|:--:|
| ![任务看板](docs/images/board.png) | ![任务详情与评论](docs/images/detail.png) | ![1:1 私聊](docs/images/chat.png) |
| 拖拽改状态，筛选、排序、保存视图 | 评论里 @智能体 直接派活 | 消息直接触发智能体回复 |

| 智能体与 Provider | 命令行 | 设置 |
|:--:|:--:|:--:|
| ![智能体](docs/images/agents.png) | ![命令行](docs/images/cli.png) | ![设置](docs/images/settings.png) |
| 模型、Thinking、MCP 配置 | 本地与 `--server` 远程两套后端 | 工作区、集成渠道、用量与审计 |

<sub>配图按 `crates/teamai-app` 的真实布局与浅色主题渲染（源码在 `docs/mockups/`）；发布前可用 `scripts/capture-screenshots.sh` 换成产品实拍图。</sub>

| 能力 | 说明 |
|---|---|
| 工作区与成员 | 多工作区隔离；成员、邀请、角色（owner / admin / member / viewer）与个人令牌 |
| 任务看板与状态机 | 五种布局（看板/列表/表格/甘特/泳道）、状态机流转、筛选排序分页、复制克隆、子任务阶段、逾期提醒 |
| 状态库与项目工作流 | 状态列可新建/删除并自定义颜色；项目可配置专属状态列顺序，任务创建、流转、批量编辑按项目工作流校验，跨项目自动映射同类别状态 |
| 任务创建体验 | 标题可留空由描述自动生成；创建时一次填好状态、自定义属性、项目、负责人、标签、截止与阶段；失败保留草稿，支持「创建并继续」与看板列头按列新建 |
| 任务自定义属性 | 11 种类型的自定义字段，可筛选、排序、按值过滤 |
| 保存视图与多布局 | 把筛选、排序、布局存成视图，私有或共享，带乐观锁 |
| 批量编辑与撤销 | 一次改多个任务的状态/优先级/负责人/项目/小队/阶段/标签；快照可撤销，后续字段被改则拒绝覆盖 |
| 任务关系与依赖 | 阻塞 / 被阻塞 / 相关 / 重复、父子任务；低阶段子任务自动形成隐式阻塞 |
| 审计事件流 | 工作区与单任务事件流，可按事件类型过滤 |
| 管理对象 | 智能体、标签、技能、状态列、Autopilot 在 CLI 与桌面端行为一致 |
| 评论与评审 | 评论里 @智能体 直接派活；评审通过 / 打回；评论可编辑可删除 |
| 附件与交付物 | 任务描述附件与评论交付物；评论附件同名同类型自动归并版本，支持上传、下载与删除 |
| 项目与项目文档 | 项目短码、仓库地址、默认分支；文档可从仓库同步，按项目配访问白名单 |
| 文档协同 | 项目文档版本历史与回滚、乐观锁冲突提示、文档讨论（引用 / 回复 / 解决）与 @ 提及收件箱通知 |
| Web/移动端 | 由 `teamai serve` 内嵌的响应式 Web/PWA 工作台：令牌登录、任务看板/列表/详情/评论、收件箱、项目文档与讨论、工作区概览 |
| Agent 上下文注入 | 派发时注入项目说明、文档、技能目录与父子任务关系 |
| 智能体与 Provider | 31 个 CLI 预设 + 自定义 ACP provider，可配模型、thinking、Agent 级 MCP |
| 运行时 | 本机 runtime 与远程 daemon，可探测本机已装的 Agent CLI |
| 派发与执行 | ACP 会话 + worktree 隔离；实时日志、权限回调、超时重试、会话续接 |
| 自动认领与小队 | 排队任务被指派后自动认领，小队任务默认由队长接 |
| Autopilot | Cron / 手动 / Webhook 触发，密钥可轮换，保留触发历史 |
| 聊天与收件箱 | 团队会话与 1:1 私聊，消息直接触发智能体回复；收件箱按类型筛选已读 |
| 任务订阅与收件箱增强 | 创建/指派/评论自动订阅，评论与字段更新通知订阅者；收件箱支持已读/未读、删除与清理已读 |
| 全局搜索 | 任务、评论、项目文档、聊天、项目、智能体、技能统一搜索 |
| 用量分析 | 按工作区、智能体、任务聚合 token 与成本 |
| 集成、渠道与 PR 回链 | 代码托管集成；飞书 / 钉钉 / 企微 / Slack / Telegram 出入站；PR 状态回链 |
| CLI | 本地 SQLite 与 `--server` 远程两套后端，命令一致 |
| MCP | stdio JSON-RPC 服务端，Agent 可直接操作任务、聊天、项目、成员等 |
| 桌面端 | gpui-kit 工作台：看板、收件箱、聊天、搜索、智能体、设置；全局快捷键与跨视图操作提示 |
| 自托管 | `Dockerfile` + `docker-compose.yml` 一把起服务端，数据留在本地 |

每项能力对应的完整接口清单（HTTP 路径 / CLI 命令 / MCP 工具 / 桌面端入口）见 [docs/FEATURES.md](docs/FEATURES.md)。
## 架构

Rust workspace（edition 2024，最低 Rust 1.88）：

| Crate | 职责 |
|---|---|
| `teamai-core` | 领域模型与状态机，不依赖存储/UI/进程 |
| `teamai-store` | SQLite（WAL）持久化、事件表与广播，schema 迁移（当前 v22） |
| `teamai-acp` | ACP v1 客户端封装，启动 agent 进程并归一化事件/权限 |
| `teamai-runner` | 单次运行：worktree、ACP 会话、日志、权限回调、提示词拼装 |
| `teamai-service` | 业务编排：任务生命周期、派发、重试、租约、自动认领、Autopilot、用量、成员与集成 |
| `teamai-server` | axum HTTP API + `/ws` 事件流 + `/runtime/ws` 远程 daemon 通道 + 内嵌 Web/PWA 工作台；业务接口单 Bearer Token 鉴权 |
| `teamai-daemon` | 远程 runtime：连服务端、拉 ACP 会话、转发权限请求、整批回传结果与日志 |
| `teamai-cli` | `teamai` 二进制：命令行入口，支持本地与 `--server` 模式 |
| `teamai-mcp` | MCP stdio 服务端，手写 JSON-RPC |
| `teamai-app` | `teamai-app` 二进制：gpui-kit 桌面工作台 |

数据默认存放在 `~/.teamai/teamai.db`（可用 `--db` 指定）；worktree 默认在 `.teamai/worktrees`。

配图与脚本：

| 路径 | 说明 |
|---|---|
| `docs/images/` | README 用的界面配图（说明见 [docs/images/README.md](docs/images/README.md)） |
| `docs/mockups/` | 配图的源码，按 `crates/teamai-app` 的真实布局复刻，`scripts/render-mockups.sh` 重新渲染 |
| `scripts/seed-demo-data.sh` | 造一份演示数据，截图前先跑它 |
| `scripts/capture-screenshots.sh` | 在有图形界面的机器上拍产品实拍图 |

## 快速开始

### 依赖

- Rust 1.88+
- Linux 桌面端需要系统开发库（Debian/Ubuntu 示例）：
  ```bash
  sudo apt-get install -y pkg-config libfreetype6-dev libfontconfig1-dev \
    libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libwayland-dev
  ```
- 运行内置预设需要对应 CLI 在 `PATH` 中；Claude Code / Codex / MiniMax Code / OpenClaw / Pi / Antigravity / DeepSeek Harness / Oh-My-Pi / Muse Code / Amp / Factory Droid 等经 `npx` 加载 ACP 适配器时需要网络。
- 当前运行时直接执行 ACP；`qwen`、`codebuddy`、`deveco`、`codearts`、`zcode` 预设保留探测与目录展示，暂需用 `TEAMAI_PROVIDER_<NAME>` 指定 ACP 适配器后运行。
- 模型切换优先走 ACP 稳定 `session/set_config_option`，provider 只支持非标准 `session/set_model` 时自动回退；模型明确设置却切换失败会终止本次运行，thinking 失败只记 warning。未内置静态模型目录的 provider 可手工填写模型或用 `TEAMAI_MODELS_<NAME>` 补充（不影响 `TEAMAI_PROVIDER_*` 自定义 provider 的扫描）。
- Agent 级 MCP 配置通过 ACP `mcpServers` 传入；不读取或转发该字段的 provider/适配器不会挂载这些 MCP server，可用 `TEAMAI_PROVIDER_<NAME>` 换成支持 MCP 的 ACP 适配器。配置格式支持 `mcpServers`/`mcp` 容器、stdio（`command`/`args`/`env`）与 HTTP/SSE（`url`/`headers`）；`enabled:false` 或 `disabled:true` 的条目运行时跳过。
- 技能原生注入按 provider 约定写入工作区（如 Claude Code 的 `.claude/skills`、Codex/Antigravity/Muse/Amp 的 `.agents/skills`、Cursor 的 `.cursor/skills`、Copilot 的 `.github/skills`、OpenCode 的 `.opencode/skills`、CodeBuddy 的 `.codebuddy/skills` 等）；技能正文里已有的顶层 YAML frontmatter 会被剥离并由运行时统一生成 `name`/`description`。运行目录中的 `.teamai-skill` 标记用于崩溃后清理上次遗留文件。

### 构建与测试

```bash
cargo test --workspace --no-fail-fast
cargo build --release
```

### 命令行

```bash
# 工作区与任务
teamai workspace
teamai workspace ls
teamai workspace new "二队" --slug team-b
teamai workspace edit team-b --name "二队" --slug team-b2
teamai --workspace team-b2 issue ls
teamai issue new "修登录超时" --body "复现步骤..." --priority high --due 2026-12-31 --estimate 3 --parent MAIN-1 --stage 1 --label 紧急
teamai issue new --body "发现登录校验缺陷"           # 标题可省略，由描述自动生成
teamai issue new "带状态和属性" --state in_progress --property 严重度=Critical --property 备注=创建即写
teamai issue ls [--open] [--search 登录] [--project MAIN] [--squad 后端组] [--assignee 小王|none] [--priority high] [--label 紧急]
teamai issue show 1
teamai logs 1 --run <运行id>    # 看指定历史运行日志；省略 --run 看最近一次；可加 --kind text,tool,error 过滤
teamai issue move 1 in_progress
teamai issue retry 1 --run <运行id>   # 手动重试失败/已取消的运行（超时不会自动重试）
teamai issue assign 1 小王
teamai issue edit 1 --title "修登录超时" --body "复现步骤..." --priority high --due 2026-12-31 --estimate 3
teamai issue subscribe 1
teamai issue subscribers 1
teamai issue unsubscribe 1
teamai issue comment 1 "初稿，见附件" --file drafts/report.txt
teamai issue attachment add 1 drafts/report.txt
teamai issue attachment ls 1
teamai issue attachment download <附件id> --output report.txt
teamai issue attachment rm <附件id>
teamai issue deliverables 1

# 智能体
teamai agent new 小码 --provider mcode [--model ...] [--thinking low|medium|high] [--concurrency 2] [--runtime <运行时id|local>]
teamai agent edit 小码 --model gpt-x --thinking high --concurrency 3 --disable
teamai agent edit 小码 --enable
teamai agent edit 小码 --mcp-config '{"mcpServers":{"local":{"command":"npx","args":["-y","demo-mcp"]}}}'
teamai agent edit 小码 --mcp-config none   # 清空 Agent 级 MCP 配置

teamai provider ls                # 查看 31 个内置 CLI 预设及协议
teamai provider ls --acp          # 只看当前运行时可直接执行的 ACP provider
teamai provider show claude       # 查看启动命令、探测可执行文件与覆盖环境变量
teamai provider models claude     # 查看模型目录、默认模型与各模型支持的 thinking 级别

teamai chat direct 小码 --title "和小码的私聊"   # 1:1 私聊（仅自己可见）
teamai chat send <会话id> "你好"                # 等回复落库后打印
teamai chat stop <会话id>                       # 停止正在进行的回复
teamai agent ls

# 标签与技能
teamai label new 紧急 --color "#ff0000"
teamai label edit 紧急 --name 很急 --color "#ff8800"
teamai label rm 很急

# 自定义属性
teamai property new 严重度 --type select --option 'Critical:#ff0000' --option Major
teamai property edit 严重度 --desc "问题级别"
teamai issue property set MAIN-1 --name 严重度 --value Critical
teamai issue property ls MAIN-1
teamai issue ls --property 严重度=Critical --sort property:严重度
teamai issue property unset MAIN-1 --name 严重度
teamai property archive 严重度

# 保存视图与多布局
teamai view ls
teamai view new "我的高优" --scope my --variant assigned --visibility private --query '{"priorityFilters":["high"]}' --display '{"viewMode":"list","sortBy":"priority","sortDirection":"desc"}'
teamai view new "项目甘特" --project MAIN --query '{"openOnly":true}' --display '{"viewMode":"gantt"}'
teamai view show "我的高优"
teamai view edit "我的高优" --name "我的高优任务" --query '{"priorityFilters":["high"],"overdue":true}'
teamai issue ls --view "我的高优任务"
teamai issue ls --view my_work
teamai view rm "我的高优任务"

# 批量编辑与撤销
teamai issue batch 1 2 --state done --priority high --assignee 我 --stage 1 --add-label 紧急
teamai issue batches
teamai issue undo last

teamai skill new 写码 --body "只用 Rust"
teamai skill edit 写码 --desc "Rust 约定" --tags rust,backend --disable
teamai skill enable 写码
teamai skill rm 写码

# 项目与文档
teamai project new "团队工作台" TEAM --desc "核心产品" --repo https://github.com/acme/teamai --branch main
teamai project edit TEAM --desc "更新说明" --repo "" --branch develop
teamai state new 评审中 --category in_review --color #123456
teamai state rm 评审中
teamai project workflow TEAM
teamai project workflow TEAM --states "待办,排队,执行中,待评审,已完成,已取消"
teamai project workflow TEAM --reset
teamai project doc-new TEAM "架构说明" --body "前端只读 SQLite"
teamai project docs TEAM
teamai project doc-show <文档id>
teamai project doc-edit <文档id> --body "更新内容" --base-revision 1 --message "补充说明"
teamai project doc-history <文档id>
teamai project doc-restore <文档id> 1
teamai project doc-comments <文档id>
teamai project doc-comment <文档id> "请确认这段约定 @小王" --quote "前端只读 SQLite"
teamai project doc-comment <文档id> "需要，含回归测试" --reply <评论id>
teamai project doc-comment-edit <文档id> <评论id> "新正文"
teamai project doc-comment-rm <文档id> <评论id>
teamai project doc-resolve <文档id> <评论id> [--reopen]
teamai project doc-rm <文档id>
teamai project access TEAM
teamai project grant TEAM 小王 write
teamai project revoke TEAM 小王
teamai project rm TEAM

# 任务删除与收件箱
teamai issue rm 2
teamai inbox --unread
teamai inbox read <收件箱id>
teamai inbox unread <收件箱id>
teamai inbox rm <收件箱id>
teamai inbox --clear-read

# 成员与邀请
teamai member new 小王 --email wang@example.com --role admin
teamai member invite guest@example.com --role viewer
teamai member invitations
teamai member accept <邀请id> 访客
teamai member revoke <邀请id>
teamai member agent-access 小王
teamai member allow-agent 小王 小码
teamai member deny-agent 小王 小码
teamai token new 小王 --name "个人 CLI"
teamai token ls
teamai token rm <令牌id>

# 小队与 Autopilot
teamai squad new 后端组 --leader 我 --desc "服务端"
teamai squad add-member 后端组 小码
teamai autopilot new 每日巡检 --prompt "检查构建失败" --cron "0 9 * * *"
teamai autopilot new 外部通知 --prompt "处理外部事件" --webhook
teamai autopilot edit 每日巡检 --cron "30 8 * * *" --project MAIN --disable
teamai autopilot enable 每日巡检
teamai autopilot rm <autopilot id>
teamai autopilot fire <autopilot id>
teamai autopilot fires <autopilot id> [--limit 10]

# 集成、渠道与 PR 回链
teamai integration new GitHub github --base-url https://api.github.com
teamai channel new 研发群 slack --room "#dev" --enable
teamai channel new 构建通知 webhook --room https://example.com/hook --enable
teamai channel notify 构建通知 发布完成
curl -X POST http://127.0.0.1:8787/webhooks/channels/<渠道id> \
  -H "X-Teamai-Secret: <渠道 config.secret>" -H "Content-Type: application/json" \
  -d '{"text":"来自外部群的消息\n可以带多行正文"}'
teamai issue pr-add 1 github 12 https://github.com/a/b/pull/12
teamai issue pr-status 1 <pr_id> merged
teamai issue label-add 1 紧急
teamai issue label-rm 1 紧急
teamai issue parent 2 1
teamai issue subtasks 1
teamai issue parent 2 none

# 用量
teamai usage
teamai usage --by-agent
teamai usage --by-issue --limit 10
teamai events --limit 20
teamai events --issue MAIN-1

# MCP stdio 服务端
teamai mcp
```

### HTTP 服务端与远程 daemon

```bash
# 启动服务端（令牌至少 8 个字符，也可用 TEAMAI_TOKEN）
teamai serve --addr 127.0.0.1:8787 --token <TOKEN>

# 另一台机器作为远程 runtime 接入
TEAMAI_PROVIDER_MYAGENT="my-agent --acp" \
teamai-daemon --server http://127.0.0.1:8787 --token <TOKEN> \
  --provider myagent --name 构建机 --repo /path/to/repo

# CLI 远程模式
export TEAMAI_TOKEN=<TOKEN>
teamai --server http://127.0.0.1:8787 issue ls
```

服务端启动后，浏览器打开 `http://127.0.0.1:8787/`，输入启动时的令牌（或成员个人令牌）即可使用内嵌 Web/PWA 工作台；手机浏览器支持“添加到主屏幕”，离线时只保留页面外壳，不缓存业务数据。

服务端接口：
- `GET /health` 免鉴权
- Web 工作台：`GET /`、`GET /app.css`、`GET /app.js`、`GET /manifest.webmanifest`、`GET /sw.js`、`GET /icon.svg` 免鉴权，只提供页面外壳与静态资源；所有业务数据仍通过带令牌的 `/api/*` 读取
- 其余 `/api/*` 需要 `Authorization: Bearer <TOKEN>`（或 `X-Teamai-Token`）；`<TOKEN>` 可以是主令牌（等同 owner），也可以是人类成员的个人令牌（按成员角色鉴权）
- `/ws?token=<TOKEN>` 实时领域事件；`/runtime/ws` 给 daemon 用
- 任务筛选：`GET /api/issues` 支持 `project`（短码/名字/编号）、`state`（类别/列名/编号，逗号分隔）、`assignee`（我/名字/编号/none）、`priority`、`label`（名字/编号）、`squad`（名字/编号）、`search`、`open_only`、`limit`
- 任务写入：`POST /api/issues` 与 `PATCH /api/issues/{id}` 的 `project_id`/`state_id`/`assignee`/`squad_id`/`parent`/`labels` 同样接受短码、名字、任务 KEY、`我` 与 `none`；`POST /api/issues/{id}/move` 的 `state_id` 也接受类别或列名；任务阶段可用 `stage`（创建或 PATCH，PATCH 传 `null`/`none` 清除），`GET /api/issues?blocked=1` 与 `GET /api/issues/{id}/blockers` 都包含隐式阶段阻塞，`GET /api/issues/{id}/subtasks` 返回按阶段升序、未分组在后的子任务及 `stage` 字段
- 自定义属性：`GET/POST /api/properties`（`include_archived` 可读回已归档定义，`include_usage=false` 关闭使用数填充）、`GET/PATCH /api/properties/{id|名字}`（PATCH 支持 name/description/icon/config/archived）、`PUT/DELETE /api/issues/{id}/properties/{属性id|名字}`（PUT body `{"value": ...}`）；定义写操作需要 owner/admin；任务列表可用 `properties={"属性":[值或{"op":...,"value":...}]}` 筛选、`sort=property:<属性id|名字>` 排序
- 保存视图：`GET /api/views`（`scope_type=workspace|my|project|all`，项目范围传 `scope_id=项目短码/名字/编号`，返回 `views`/`builtins`/`total`）、`POST /api/views`、`GET/PATCH/DELETE /api/views/{id}`（`{id}` 也接受视图名字或内置视图 id）、`GET /api/views/{id}/issues?limit=&offset=`（返回 `view`/`total`/`issues`）；PATCH 必须带 `expected_revision`（冲突返回 409），`scope_type`/`scope_id` 不可修改，`definition_version` 当前只支持 1；私有视图仅所有者可见，共享视图所有者或 owner/admin 可改删；每个成员每工作区最多 100 个保存视图
- 附件与交付物：`POST /api/issues/{id}/attachments?filename=名字&content_type=类型&comment_id=评论id` 以原始请求体上传（单文件 ≤20MB，单任务最多 100 个附件）；`GET /api/issues/{id}/attachments`、`GET /api/issues/{id}/deliverables`、`GET /api/attachments/{id}`、`GET /api/attachments/{id}/download`、`DELETE /api/attachments/{id}`；任务描述附件是输入，评论附件按同名同内容类型归并为交付物版本，下载返回原始字节与文件名
- 文档协同：`PATCH /api/projects/{id}/docs/{doc}` 可带 `base_revision` 做乐观锁，版本已变化返回 409，并可用 `message` 写版本说明；`GET /api/projects/{id}/docs/{doc}/revisions` 查看版本历史，`POST /api/projects/{id}/docs/{doc}/revisions/{revision}/restore` 恢复到指定版本（生成新版本）；`GET/POST /api/projects/{id}/docs/{doc}/comments`、`PATCH/DELETE /api/projects/{id}/docs/{doc}/comments/{comment}` 管理讨论（引用、回复、解决/重开、编辑、删除），`@成员名` 会向有项目访问权的成员发收件箱提及通知
- `POST /webhooks/autopilots/{id}` 用每台 Autopilot 自己的 `X-Teamai-Secret`（或 `?secret=`）触发
- `POST /webhooks/pull-requests/{任务KEY}/{PR编号}` 用 PR 关联集成配置的 `config.webhook_secret`（或 `config.secret`）同步 PR 状态；body 可传 `status`，也兼容 GitHub 的 `pull_request.state` / `pull_request.merged`；带 `X-Hub-Signature-256` 时按集成密钥对原始请求体验签
- `POST /webhooks/channels/{id}` 通用 Webhook 渠道入站转任务（支持可选 `event_id` 去重）；`POST /webhooks/channels/{id}/slack` 接收 Slack Events API 事件（验签、URL 校验、消息转任务）；`POST /webhooks/channels/{id}/feishu` 接收飞书事件订阅（verification_token 校验、URL 校验、文本消息转任务，支持 Encrypt Key 加密事件与 X-Lark-Signature 外层验签）；`POST /webhooks/channels/{id}/dingtalk` 接收钉钉 Outgoing 机器人事件（timestamp/sign 验签、文本消息转任务）；`POST /webhooks/channels/{id}/telegram` 接收 Telegram Bot Webhook（secret token 校验、chat_id 限制、文本消息转任务）；`GET/POST /webhooks/channels/{id}/wecom` 企业微信回调（token 签名、EncodingAESKey 加解密、URL 校验与文本消息转任务）；各平台入站事件按事件/消息编号持久化去重
- 1:1 私聊：`POST /api/chat/threads` 带 `agent_id` 创建仅拥有者可见的会话；`GET /api/chat/threads/{id}/active_run` 查询回复中的运行；`POST /api/chat/threads/{id}/stop` 停止回复
- 全局搜索：`GET /api/search?q=关键词&limit=N&kind=issues,docs`（任务标题/正文与评论、项目文档、聊天消息、项目、智能体、技能）
- 用量分析：`GET /api/usage/agents`、`GET /api/usage/issues?limit=N`、`GET /api/usage/issues/{id}`
- 运行时探测：`POST /api/runtimes/detect`

### 桌面端

```bash
cargo run -p teamai-app
```

启动直接使用本机 SQLite 与同一套 service 层；看板、收件箱、聊天、智能体与设置页均可操作。

全局快捷键：`Ctrl/⌘ + 1–6` 切换看板/收件箱/聊天/搜索/智能体/设置，`Ctrl/⌘ + K` 跳到全局搜索并聚焦输入框，`Ctrl/⌘ + N` 新建任务，`Ctrl/⌘ + /` 开关快捷键面板，`Esc` 逐层关闭弹层、快捷键面板、文档协同面板、确认状态、操作提示或任务详情。顶栏「快捷键」按钮也可打开说明面板；操作提示会以全局提示条显示在当前视图，可直接关闭。

### 自托管

服务端（API / WebSocket / 远程 runtime 接入）可直接用 Docker Compose 启动：

```bash
export TEAMAI_TOKEN="$(openssl rand -hex 24)"
docker compose up -d --build
curl http://127.0.0.1:8787/health
```

完整说明（远程 daemon、反向代理、备份、多工作区、鉴权）见 [SELF_HOSTING.md](SELF_HOSTING.md)。

## 使用自定义 Agent（任意 ACP 服务）

内置预设之外，或需要把某个预设换成自己的 ACP 适配器时，把启动命令放进环境变量即可：

```bash
export TEAMAI_PROVIDER_MYAGENT="my-agent --acp"
# 环境变量名规则：TEAMAI_PROVIDER_<名字大写，连字符换下划线>

# 给没有内置静态目录的 provider 补充模型选项（逗号分隔；首项为默认）
export TEAMAI_MODELS_QWEN="qwen3-coder-plus,qwen3-coder-flash"
```

创建智能体时 `--provider myagent` 即可。内置预设命令见 [`crates/teamai-acp/src/lib.rs`](crates/teamai-acp/src/lib.rs)。

## 当前边界

- 集成 / 渠道支持配置 CRUD、PR 回链与 Webhook 状态同步，以及 Webhook / Slack / 飞书 / 钉钉 / 企业微信 / Telegram 出站消息（关键事件自动推送 + 手动 notify；飞书/钉钉支持 `config.secret` 加签）；通用 Webhook 渠道支持带密钥的入站消息转任务（可配置项目与接手机器人），Slack 渠道支持 Events API 验签入站与消息转任务，飞书渠道支持事件订阅入站（含 Encrypt Key 加密事件），钉钉渠道支持 Outgoing 机器人验签入站，Telegram 渠道支持 Bot Webhook 入站，企业微信渠道支持加密回调入站；不包含真实 OAuth 授权、自动拉取 PR 列表或微信个人号出站。
- 自定义属性只归档不删除，任务上的历史值继续可读；属性类型创建后不可修改，仍被任务使用的选项不能移除，成员属性只接受工作区真人成员；任务属性值袋有 16KB 上限；桌面端属性筛选目前为单选/多选/复选框提供侧栏选项级开关，文字、数字、日期、成员等类型及复合条件请用 HTTP/CLI/MCP 的完整 JSON 筛选；排序仅对数字、单选、日期、文本、URL 有意义。
- 子任务阶段只在同一父任务下有屏障语义：顶层任务上的 `stage` 可以保存但不参与隐式阻塞或阶段通知；未分阶段子任务视作排在所有已分阶段之后的隐式阶段；阶段屏障通知当前投递到父任务负责人的收件箱（`children_done`），不会自动创建父任务运行；阶段值必须是 1..2147483647，`null`/`none` 清除。
- 保存视图目前 `definition_version` 只支持 1；名称 1..80 字，query/display 必须是 JSON 对象，HTTP 创建时两者合计不超过 128KB；内置视图不落库、不可编辑或删除；my 范围只能私有且必须带 assigned/created/involved/any 之一，workspace/project 的范围变体仅支持 members/agents；私有视图仅所有者可见，共享视图由所有者或 owner/admin 管理；桌面端套用视图后手动改筛选会脱离当前视图，之后保存只保留侧栏可见的筛选，日期/运行/属性等隐式条件不会保留；每成员每工作区最多 100 个保存视图。
- 附件保存在 SQLite 内（单文件 ≤20MB、单任务 ≤100 个），适合小团队内网自托管；没有对象存储或断点续传，删除评论/任务会级联清理附件；仅上传者或 owner/admin 可删除；评论交付物按同名同内容类型归并，改名或改内容类型即视为新的交付物。
- 文档协同只覆盖项目文档的版本历史、回滚、乐观锁与讨论（引用、回复、解决/重开、@ 提及通知）；不包含工作区级/私有文档、文件夹、实时协同编辑或智能体独立文档任务；版本历史随文档删除级联清理，恢复历史版本会追加新版本而非改写旧版本；讨论根帖已解决时拒绝新回复，回复统一挂在根帖下且不带引用。
- Web/移动端是服务端内嵌的响应式 Web/PWA 工作台，使用浏览器本地存储保存令牌，业务请求通过 `Authorization` 头发送，WebSocket 沿用服务端既有的查询参数令牌方式并用于实时刷新；页面支持浅/深色主题与移动端底部导航。当前覆盖任务看板/列表/新建/编辑/移动/评论、收件箱、项目文档正文/创建/编辑/历史回滚/讨论、工作区概览，以及 `Ctrl/⌘ + K` 或 `/` 聚焦任务搜索、`Ctrl/⌘ + N` 或 `N` 新建任务、`1–4` 切换视图、`?` 打开快捷键面板和 `Esc` 关闭弹窗/任务详情；暂不包含 Web 端成员/项目/状态列/集成管理表单、附件上传、自定义属性与保存视图编辑，也没有独立原生移动 App。
- ACP v1 同一时刻只允许一个 prompt turn，运行中的 Agent 暂不支持过程中追加 steering；可等待评审或取消/重跑。
- 鉴权适合内网/自托管小团队：主令牌等同 owner；个人令牌在 HTTP 层执行粗粒度角色约束（viewer 只读、member 可写任务/评论/派发、owner/admin 可管理成员/令牌/智能体/集成/状态列等）；项目可配置访问白名单，非管理员成员在项目配置了白名单后按名单内的 read/write/admin 级别访问项目文档与项目任务，项目列表、任务列表、按短号查询与在项目下新建任务都会按白名单过滤/拒绝；成员可配置可运行智能体白名单，配置后智能体列表与派发都只允许名单内智能体（未配置时按角色兜底）。桌面端和本地 CLI 直接访问 SQLite，不走令牌鉴权。
- 多工作区可在启动时通过 `--workspace <slug|编号>` 选择（CLI、`teamai serve`、`teamai mcp`、桌面端均支持）；桌面端设置页、MCP 与远程 CLI 支持进程内切换，HTTP 服务端提供 `POST /api/workspaces/switch` 切换当前工作区（后续请求生效，一次仍只服务一个选中的工作区）；本地 CLI 每个命令独立进程，仍通过启动参数 `--workspace` 选择。

## License

Apache-2.0，见 [LICENSE](LICENSE)。
