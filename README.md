# teamai

用 **Rust + gpui-kit** 复刻 Multica 核心体验的团队协作工作台：把人类同事和 AI Agent 放进同一个工作区，任务像分给同事一样交给 Agent，Agent 自己领活、汇报进展、请求权限，跑完交回待评审，人拍板才算完成。

## 功能概览

| 能力 | 状态 |
|---|---|
| 工作区、成员、邀请、角色（owner / admin / member / viewer） | 支持多工作区创建、改名/改 slug、删除非当前工作区（HTTP `GET/POST /api/workspaces`、`PATCH/DELETE /api/workspaces/{id}`；CLI `workspace info/ls/new/edit/rm` 支持本机与 `--server`；MCP `teamai_workspace_create`/`update`/`delete`；桌面端设置页「新建工作区」「编辑工作区」「删除」二次确认；至少保留一个且当前工作区需先切换）（任务/智能体/项目/设置完全隔离）、不传 `--workspace` 时默认最早创建的工作区（新建或改名其他工作区不会静默抢占）；也可通过 `--workspace <slug\|编号>` 选择，以及桌面端设置页/MCP 进程内切换；HTTP 服务端可通过 `POST /api/workspaces/switch`（owner/admin）切换当前工作区，远程 CLI 可用 `workspace switch <slug\|编号>`；成员与邀请 CRUD、角色管理；成员列表支持按角色与类型过滤（HTTP `GET /api/members?role=owner|admin|member|viewer&kind=human|agent`、CLI `member ls --role/--kind`、MCP `teamai_member_list role/kind`）、拒绝重复邮箱与删除自己/最后一个所有者；支持为人类成员签发个人访问令牌（HTTP/CLI/MCP/桌面端设置页），HTTP 层按角色限制读/写/管理操作；支持按成员配置可运行的智能体白名单 |
| 任务看板与状态机 | Todo / In Progress / In Review / Done 等默认列，拖拽移动，过滤、搜索、优先级、负责人、小队、截止日期、预估点数；桌面端任务卡片显示截止徽标并高亮逾期（Done/Cancelled 不计逾期），侧栏支持「逾期」「未指派」、项目/创建人/标签/优先级/状态列筛选（点「全部任务」清空）与列表排序（看板顺序/优先级/截止日期/最近创建/最近更新）；新建任务可选填截止日期/预估点数/父任务/标签/子任务阶段（桌面端新建表单、CLI `issue new --stage`、MCP `teamai_issue_create`）；任务列表支持按项目（none 只看未归属）/状态列/负责人（含只看未指派）/创建人/父任务（none 只看顶层）/优先级/标签（可逗号多选，需全部命中）/未加标签/小队（none 只看未挂小队）/关键词（标题/正文/编号/KEY/标签名/所属项目名/负责人名/小队名）/逾期筛选（HTTP `/api/issues?overdue=1`、CLI `issue ls --overdue`、MCP `teamai_issue_list` 的 `overdue`）与被阻塞筛选（HTTP `blocked=1`、CLI `issue ls --blocked`、MCP `teamai_issue_list` 的 `blocked`，统计显式未完成阻塞，以及同一父任务下更低阶段仍未完成的子任务）、无截止日期/无预估点数筛选（HTTP `no_due=1`/`no_estimate=1`、CLI `issue ls --no-due`/`--no-estimate`、MCP `teamai_issue_list` 的 `no_due`/`no_estimate`）、按截止日期区间筛选（HTTP `due_before`/`due_after`、CLI `issue ls --due-before/--due-after YYYY-MM-DD`、MCP `teamai_issue_list` 的 `due_before`/`due_after`，含边界且排除无截止任务）、按创建/更新时间区间筛选（HTTP `created_before`/`created_after`/`updated_before`/`updated_after`、CLI `issue ls --created-before/--created-after/--updated-before/--updated-after`、MCP 同名参数，含边界，日期或毫秒时间戳），并支持按 board/priority/due/created/updated 排序（HTTP `sort`、CLI `--sort`、MCP `sort`）与 limit/offset 分页（HTTP `limit`/`offset` 并通过 `X-Total-Count` 返回同筛选总条数、CLI `--limit`/`--offset`、MCP `limit`/`offset`/`total`）；标题/描述/优先级/截止/预估/阶段可经桌面端「编辑任务」、CLI `issue edit --stage`、HTTP PATCH、MCP `teamai_issue_update` 修改；负责人可经桌面端任务详情「改负责人」、CLI `issue assign`、HTTP PATCH、MCP `teamai_issue_assign` 指派/清空；任务标签可在详情页/CLI/API/MCP 挂载与移除；任务详情在桌面端、CLI `issue show` 与 MCP `teamai_issue_get` 展示创建人与创建/更新时间；MCP `teamai_issue_list` 每行额外返回项目 key/名称、截止、预估、阶段、创建人、父任务与创建/更新时间，顶层 `total` 为同筛选总条数；MCP `teamai_issue_get` 还返回最近 20 条任务动态（`activities` 字段，含摘要与结构化 kind）、评审记录（`reviews` 字段）、项目元数据（`project` 字段，含 key/vcs/默认分支/仓库地址）与更完整的运行摘要（起止时间/tokens/成本）；桌面端任务详情展示评审记录，待评审状态可填评审意见后点通过/要求修改；CLI `issue show` 输出「评审记录」段；任务可改到其他项目并重新编号（桌面端详情「改项目」、HTTP PATCH `project_id`、CLI `issue project`、MCP `teamai_issue_set_project`）；任务父任务可经桌面端详情「设置父任务」设置或清除（填 `none`），CLI/HTTP/MCP 同步支持（`--parent` / PATCH `parent` / `teamai_issue_set_parent`）；逾期未关闭任务由常驻循环每 30 秒扫描并给负责人（或创建者）发收件箱逾期提醒，同一截止日期只提醒一次，改期后可再次提醒，并发布 `overdue_reminder` 事件推送到出站渠道；桌面端任务详情支持二次确认删除与「复制任务」，CLI `issue rm`、HTTP DELETE、MCP `teamai_issue_delete` 同样可删；任务可复制（正文/项目/优先级/负责人/父任务/小队/标签/截止/预估照抄并回到排队列，HTTP `POST /api/issues/{id}/clone`、CLI `issue clone`、MCP `teamai_issue_clone`）；桌面端任务详情展示最近 5 次运行历史（状态/耗时/用量/尝试次数），点击某次运行可查看该次日志（日志页可按文本/思考/工具/权限/用量/系统/错误过滤），并可点「新建子任务」预填父任务 KEY 打开新建表单；子任务阶段从 1 开始（`null` 为未分组），值只相对同一父任务生效，低阶段未完成时会作为高阶段的隐式阻塞参与 `blocked` 筛选与派发拒绝（没有显式关系也会拒绝）；最低未完成阶段全部进入完成/取消后，父任务负责人会收到 `children_done` 收件箱通知（有更高已分阶段时按阶段通知；最后阶段与未分阶段子任务全部结束时汇总通知一次）；桌面端任务详情可为子任务点选阶段（默认 1..10，自动扩展至已有最大阶段+1，稀疏大阶段只补当前/最高/最高+1），子任务列表按阶段分组；CLI `issue new/edit --stage N|none`、`issue show` 展示阶段、`issue subtasks` 按阶段分组，HTTP/CLI/MCP 的子任务与阶段字段保持一致 |
| 任务自定义属性 | 工作区级属性定义目录，11 种类型：text / number / select / multi_select / date / checkbox / url / actor / multi_actor / multi_text / multi_url；每工作区最多 20 个启用属性，名称 32 字且不能与内置字段重名；单选/多选必须有至少一个选项（最多 200 个，颜色支持 #RGB/#RRGGBB），按位置排序；定义只归档不删除，归档后已有值保留但拒绝新值；类型创建后不可修改，仍被任务使用的选项不能移除；成员属性仅接受真人成员，保存为 `member:<id>`，选项值保存为选项编号；任务值存入任务行 `properties`（单任务全部属性值 16KB 上限），设置/清除会记活动流；HTTP `GET /api/properties`（`include_archived`）、`POST /api/properties`、`GET/PATCH /api/properties/{属性}`（支持 name/description/icon/config/archived）、`PUT/DELETE /api/issues/{id}/properties/{属性}`（属性用编号或名字）；任务列表 `properties` JSON 筛选（同属性多个值 OR、不同属性 AND，支持 `__none__`、`contains`、数字 gt/gte/lt/lte、日期 before/after，选项/成员可用名字）与 `sort=property:<属性>`（数字/单选/日期/文本/URL）；CLI `property ls/show/new/edit/archive/unarchive`、`issue property ls/set/unset`、`issue ls --property Name=Value|Name>=Value` 与 `--sort property:<属性>`；MCP `teamai_property_list/get/create/update/archive/unarchive`、`teamai_issue_property_list/set/unset`，`teamai_issue_create`/`teamai_issue_list` 支持 `properties`，`teamai_issue_list` 支持 `sort=property:...`；桌面端设置页「属性」管理定义与归档，任务详情展示并点击编辑/清除任务属性值，侧栏支持按属性排序及单选/多选/复选框的选项级筛选；MCP 任务列表/详情返回可读属性值，`teamai_issue_property_list` 同时返回原始值 |
| 保存视图与多布局 | 可把筛选、搜索、排序与布局保存为视图（HTTP `GET/POST /api/views`、`GET/PATCH/DELETE /api/views/{id}`、`GET /api/views/{id}/issues`；CLI `view ls/show/new/edit/rm` 与 `issue ls --view`；MCP `teamai_view_list/get/create/update/delete` 与 `teamai_issue_list` 的 `view`；桌面端顶栏「保存视图」与侧栏视图组，`issue ls --view` 当前不能与其他筛选参数同时使用）；范围支持 workspace/my/project，私有或工作区共享；query 支持状态/优先级/负责人/创建人/项目/标签/小队/日期/运行/未指派等筛选，display 支持 viewMode=list/board/table/gantt/swimlane、排序、分组与泳道分组；内置视图 all_issues/my_work/working/overdue/blocked；PATCH 必须带 `expected_revision` 乐观锁，冲突返回 409；每个成员每个工作区最多 100 个保存视图；私有视图仅所有者可见，共享视图所有者或 owner/admin 可改删，viewer 只读；桌面端提供看板/列表/表格/甘特/泳道五种布局切换、视图总数与首条任务预览，并可从当前搜索/筛选/排序/布局预填新建视图 |
| 任务关系与依赖 | 阻塞 / 被阻塞 / 相关 / 重复，双向落库；被未完成任务阻塞时拒绝派发与自动认领；同一父任务下低阶段子任务自动成为高阶段子任务的隐式阻塞（`open_blockers` 与 `/api/issues/{id}/blockers` 会返回它）；支持父子任务（防跨工作区、自引用与成环）；CLI `issue show` 与 MCP `teamai_issue_get` 展示父/子任务、未完成阻塞与关联任务；桌面端任务详情「添加关联」可创建阻塞/被阻塞/相关/重复关系，关联行可点「解除」 |
| 审计事件流 | 工作区最近事件与单任务事件流；支持按事件类型（`kind`，如 `issue_created`/`comment_added`/`run_finished`，可逗号多选）过滤，HTTP `GET /api/events?issue=KEY|ID&kind=...`（仅 owner/admin，issue 支持编号或 KEY）、CLI `events --kind`、MCP 工具 `teamai_events` 的 `kind`；桌面端设置页展示最近 20 条审计事件并可按任务创建/状态/指派/更新、评论、运行结束、评审、逾期提醒、Autopilot、聊天消息、收件箱筛选（支持多选） |
| 管理对象 CLI 对齐 | 智能体 `agent edit`（模型/并发/启停/runtime）、标签 `label edit/rm`、技能 `skill edit/enable/disable/rm/sync`、状态列 `state ls/edit/move`、Autopilot `autopilot edit/enable/disable/rm` 均支持本机与 `--server` 一致行为；技能可从仓库 `.teamai/skills/*.md` 同步（`POST /api/skills/sync`、MCP `teamai_skill_sync`、桌面端设置页「从仓库同步技能」），同名本地技能不覆盖；技能列表可按来源与启用状态过滤（HTTP `GET /api/skills?source=local|repo&enabled=true|false`、CLI `skill ls --source [--enabled|--disabled]`、MCP `teamai_skill_list source/enabled`、桌面端技能来源与启用状态筛选）；智能体列表也支持按启用状态过滤（HTTP `GET /api/agents?enabled=true|false`、CLI `agent ls --enabled|--disabled`、MCP `teamai_agent_list enabled`、桌面端设置页智能体启用状态筛选）；Autopilot 列表支持按启用状态与触发方式过滤（HTTP `GET /api/autopilots?enabled=true|false&trigger=manual|cron|webhook`、CLI `autopilot ls --enabled|--disabled --trigger`、MCP `teamai_autopilot_list enabled/trigger`、桌面端设置页筛选） |
| 删除与收件箱操作 | CLI `issue rm`、`project rm`、`inbox read <收件箱id>`（收件箱列表带编号）与 MCP `teamai_issue_delete`、`teamai_inbox_read`、`teamai_inbox_read_all`；均支持本机与 `--server`；桌面端点击单条收件箱只标记该条已读（「全部已读」按钮仍可一次清空） |
| 评论、活动流、评审关卡 | 评论 `@智能体` 自动接力派活；Agent 运行中再次 `@` 它时消息进入追加队列，不打断当前运行，成功后自动排下一轮并把追加内容带进提示词（失败/取消则放回队列）；评论接口返回 `relayed_to` 与 `queued_to`，CLI/MCP/桌面端提示已排队；评审通过/打回/仅意见；作者本人或管理员可编辑/删除评论（桌面端评论页编辑弹窗/删除二次确认并显示「已编辑」、CLI `issue comment-edit` / `comment-rm`、HTTP `PATCH/DELETE /api/issues/{id}/comments/{comment}`、MCP `teamai_comment_update` / `teamai_comment_delete`） |
| 项目与项目文档 | 项目短码 `KEY-N` 编号；描述/仓库地址/默认分支可配置（HTTP/CLI/桌面端），按仓库地址自动推断 VCS；项目说明、仓库地址与项目文档一起作为长期上下文拼进 Agent 提示词；项目访问白名单（read/write/admin，HTTP/CLI/MCP/桌面端设置管理），非管理员在配置白名单后需显式授权才能访问项目文档与项目任务；项目文档支持从仓库 `.teamai/docs/*.md` 同步（HTTP `POST /api/projects/{id}/docs/sync`、CLI `project doc-sync`、MCP `teamai_project_doc_sync`、桌面端文档页按项目同步），只更新/清理 repo 来源且不覆盖同名本地文档；文档列表可按来源过滤（HTTP `GET /api/projects/{id}/docs?source=local|repo`、CLI `project docs --source`、MCP `teamai_project_doc_list source`、桌面端设置页文档来源筛选） |
| Agent 上下文注入 | 派发时提示词自动拼接：最近交接评论、启用技能清单、项目说明/仓库地址/文档，以及父任务详情、父任务下其他子任务、当前子任务列表与关联任务（阻塞/被阻塞/相关/重复）；启用技能会写成 provider 原生技能目录（如 `.claude/skills`、`.agents/skills`、`.cursor/skills`，未知 provider 落到 `.agent_context/skills`）下的 `<slug>/SKILL.md`（带 `name`/`description` frontmatter），提示词只列技能名、描述与文件路径；写入失败回退到提示词正文注入，运行结束清理受管技能目录，用户已有同名目录不会被覆盖 |
| 智能体与 Provider | 内置 31 个 CLI 预设（Claude Code / OpenAI Codex / Cursor Agent / GitHub Copilot CLI / OpenCode / OpenClaw / Hermes / Pi / Antigravity / CodeBuddy / DevEco Code / Grok / Kimi / Kiro CLI / Qoder CLI / Qoder CN / Qwen Code / QwenPaw / Reasonix / Trae CLI / DeepSeek Harness / Oh-My-Pi / MiniMax Code / Dim / CodeArts / ZeroClaw / Muse Code / Devin CLI / Amp / Factory Droid / ZCode），不原生 ACP 的 CLI 通过 ACP 适配器接入；任意 ACP agent 可用 `TEAMAI_PROVIDER_*` 新增或覆盖启动命令；Provider 目录与协议标记可查（HTTP `GET /api/providers`、CLI `provider ls [--acp]` / `provider show <name>`、MCP `teamai_provider_list`、桌面端设置页运行时「Provider 目录」）；模型目录与 thinking 级别：内置静态目录覆盖 claude/codex/cursor/copilot/grok/codebuddy（HTTP `GET /api/providers` 的 `models`、CLI `provider models <name>`、MCP `teamai_provider_models`），其余 provider 可用 `TEAMAI_MODELS_<NAME>`（逗号分隔模型 ID）补充；智能体保存 `model`/`thinking_level`，运行前通过 ACP `config_options` 应用，缺失模型选项时兼容 `session/set_model`；模型设置失败会终止本次运行，thinking 不受支持时只记 warning；Agent 级 `mcp_config` 在 ACP `session/new` / `session/load` 的 `mcpServers` 中注入（兼容 `mcpServers`/`mcp` 容器，支持 stdio 的 command/args/env 与 HTTP/SSE 的 url/headers，`enabled:false`/`disabled:true` 条目运行前跳过；HTTP/CLI/MCP/桌面端均可配置与清空） |
| 运行时 | 本机 runtime + 远程 `teamai-daemon`；启动时按 31 个预设及自定义 provider 探测本机 CLI，并支持手动重新探测（HTTP `/api/runtimes`、`/api/runtimes/detect`，CLI `runtime ls` / `runtime detect`，MCP `teamai_runtime_list` / `teamai_runtime_detect`，桌面端设置页「重新探测本机 CLI」） |
| 派发与执行 | 任务派发 → ACP 会话 → worktree 隔离 → 实时日志/工具调用/用量 → 自动评审流转；失败自动重试与心跳租约回收；同一任务、同一智能体的后续运行会尽量续接上次 ACP 会话（保存 session ID，Agent 声明 `loadSession` 时调用 `session/load`，失败或不支持则自动新建）；单次运行默认 60 分钟超时（`TEAMAI_RUN_TIMEOUT_SECS` 可调，超时按失败收尾且不自动重试），失败或已取消的运行可手动重试（HTTP `POST /api/runs/{id}/retry`、CLI `issue retry <KEY> [--run 运行id]`、MCP `teamai_run_retry`、桌面端运行日志页「重试这次运行」） |
| 自动认领与小队 | 排队中指派给 Agent 成员的任务自动认领；小队任务默认由队长接活；智能体可绑定远程 runtime 并自动派发到对应机器 |
| Autopilot | Cron 调度、手动触发、每台独立的 Webhook 密钥触发（`POST /webhooks/autopilots/{id}`），支持轮换密钥（HTTP `POST /api/autopilots/{id}/rotate-secret`、CLI `autopilot rotate-secret`、MCP `teamai_autopilot_rotate_secret`、桌面端设置页「轮换密钥」按钮）；触发历史记录查询（成功/失败、生成任务、派发详情）与设置页展示 |
| 聊天与收件箱 | 工作区会话创建/列表/查看消息/发消息/改名/删除（桌面端会话头部「改名」「删除会话」二次确认、HTTP `PATCH`/`DELETE /api/chat/threads/{id}`、CLI `chat rename` / `chat rm`、MCP `teamai_chat_*`）、`@智能体` 从聊天派活；**1:1 私有 Chat**：按智能体新建仅自己可见的私聊（HTTP `POST /api/chat/threads` 带 `agent_id`、CLI `chat direct <智能体> [--title 标题]`、MCP `teamai_chat_thread_create` 带 `agent`、桌面端聊天页「私聊 智能体」按钮），消息直接触发智能体回复，不创建用户可见任务；私聊复用 ACP 会话续接、权限、日志与用量，但隐藏任务不进任务列表、看板、搜索与统计，运行事件只归属会话拥有者、不进入审计与出站渠道；回复中追加消息进入队列，可停止当前回复（HTTP `GET /api/chat/threads/{id}/active_run` / `POST /api/chat/threads/{id}/stop`、CLI `chat stop`、MCP `teamai_chat_stop`、桌面端「停止回复」）；收件箱未读计数、已读处理与逾期提醒（桌面端侧栏可按未读/逾期及通知类型多选筛选，选中类型后可一键把所选类型标记已读）；HTTP `/api/inbox`（未读数 `GET /api/inbox/unread_count?kind=...`）、CLI `inbox`（`--count` 可按 `--kind` 输出未读数）、MCP `teamai_inbox_list`（返回当前筛选 `unread_count`）支持按通知类型（`kind`，如 overdue/review_requested/children_done，可逗号多选）过滤，`read_all` 也可带 `kind`（可逗号多选）只把所选类型通知标记已读 |
| 全局搜索 | 任务标题/正文/编号/标签名/所属项目名/负责人名/小队名与评论、项目文档、聊天消息以及项目/智能体/技能统一搜索（HTTP `GET /api/search?q=关键词&limit=N&kind=...`、CLI `search 关键词 [--limit N]`、MCP `teamai_search`、桌面端「搜索」页），结果按类型分组并返回总数，HTTP/CLI/MCP 可用 `kind`（issues/docs/chat/comments/projects/agents/skills，可逗号分隔）只查某类，桌面端搜索页可用类型按钮多选切换；桌面端任务/评论结果可点击打开任务（评论结果直接切到评论区）、聊天结果打开会话、文档结果跳到文档页；详情页的关联任务与被阻塞任务也可点击跳转 |
| 用量分析 | 工作区总用量、按智能体、按任务的 token 与成本聚合；HTTP/CLI/MCP 可查聚合，桌面端设置页新增「用量」页展示总览、按智能体与按任务（最多 10 条） |
| 集成、渠道与 PR 回链 | 代码托管集成 / 聊天渠道 / 任务 PR 关联的 CRUD（集成与渠道列表支持按启用状态与类型过滤：HTTP `GET /api/integrations|channels?enabled=true|false&kind=...`、CLI `integration/channel ls --enabled|--disabled --kind`、MCP `teamai_integration_list/channel_list` 的 `enabled`/`kind`、桌面端设置页筛选）；PR 回链支持外部 Webhook 主动同步状态（`POST /webhooks/pull-requests/{任务KEY}/{PR编号}`，`X-Teamai-Secret` 或 `?secret=` 对比关联集成的 `config.webhook_secret`/`config.secret`，支持 `{"status":"open|draft|merged|closed"}` 与 GitHub `pull_request` 负载；也支持 GitHub 直接 Webhook 的 `X-Hub-Signature-256`，用 `config.webhook_secret`/`secret` 对原始请求体做 HMAC-SHA256 验签）；渠道出站支持通用 Webhook、Slack、飞书、钉钉、企业微信（`room` 存 `http(s)://` Webhook 地址；Webhook 的 `config.secret` 作为 `X-Teamai-Secret` 头，飞书/钉钉的 `config.secret` 自动加签）与 Telegram（`room` 存 chat_id，`config.token` 存 Bot Token，`config.api_base` 可覆盖 API 地址），并按各平台消息结构发送；渠道可用 `config.events`（数组或逗号分隔字符串）只接收指定事件类型（如 `issue_created`/`comment_added`/`run_finished`/`overdue_reminder`，`*` 表示全部；不配置则接收全部关键事件）；推送失败会自动重试（`config.retry_attempts` 取 1-5，默认 3，退避 100ms 递增）；常驻进程（服务端 / 桌面端 / `teamai mcp`）订阅事件总线，对任务创建/状态/指派/评论/运行结束/评审/权限请求/Autopilot 触发等关键事件自动推送；通用 Webhook 渠道支持入站 `POST /webhooks/channels/{id}`（`X-Teamai-Secret` 或 `?secret=` 对比 `config.secret`；`config.project` 指定项目、`config.agent` 指定接手机器人并自动派发；仅启用的 Webhook 渠道；body 可带 `event_id` 去重）；Slack 渠道支持 Events API 入站 `POST /webhooks/channels/{id}/slack`（`config.signing_secret` 验签与 5 分钟时间窗，支持 `url_verification` 与消息事件转任务，忽略机器人/子类型消息）；飞书渠道支持事件订阅入站 `POST /webhooks/channels/{id}/feishu`（`config.verification_token` 校验 token，支持 `url_verification` 与 `im.message.receive_v1` 文本消息转任务，忽略应用/机器人与非文本消息；配置 `config.encrypt_key` 时解密 `{"encrypt": "..."}` 加密事件，并可用 `X-Lark-Signature` + 时间戳/nonce 校验外层请求）；钉钉渠道支持 Outgoing 机器人入站 `POST /webhooks/channels/{id}/dingtalk`（`timestamp`/`sign` 验签与 5 分钟时间窗，签名兼容 URL 编码，`config.signing_secret` 兼容 `app_secret`/`secret`，文本消息转任务）；Telegram 渠道支持 Bot Webhook 入站 `POST /webhooks/channels/{id}/telegram`（`X-Telegram-Bot-Api-Secret-Token` 对比 `config.webhook_secret`/`secret`，文本消息转任务，配置 `room` 时限制 chat_id）；企业微信渠道支持回调入站 `GET/POST /webhooks/channels/{id}/wecom`（`config.token` + `config.encoding_aes_key` 验签与 AES-CBC 解密，URL 校验返回 echostr 明文，文本消息 XML 转任务，可选 `config.corpid` 校验 receive_id）；各平台入站按事件/消息编号去重（通用 Webhook `event_id`、Slack `event_id`/`client_msg_id`、飞书 `header.event_id`/`message_id`、Telegram `update_id`、钉钉 `msgId`、企微 `MsgId`），平台重试不会重复建任务；也可经 HTTP `POST /api/channels/{id}/notify`、CLI `channel notify`、MCP `teamai_channel_notify` 手动发送；微信个人号无官方群机器人出站接口，PR 状态可在任务详情查看；桌面端任务详情可「添加 PR」、标记合并/关闭并解除关联；CLI `issue show` 与 MCP `teamai_issue_get` 列出关联 PR |
| CLI | 本地 SQLite 与 `--server` 远程模式两套后端可用命令一致 |
| MCP | stdio JSON-RPC 服务端，Agent 可直接操作任务（查看/创建/编辑/删除/复制/指派负责人/改项目/改阶段/评论/改评论/删评论/派活/评审/取消运行）、聊天（共享会话创建/列表/改名/删除、消息读取/发送/派活；带 `agent` 可创建 1:1 私聊，`teamai_chat_stop` 停止回复）、小队、项目（含创建/修改/删除、文档与仓库文档同步/访问白名单）、智能体（创建/修改/删除/绑定 runtime，支持 model/thinking_level/mcp_config）、Provider（列出 31 个内置预设与自定义 provider 的协议/启动命令/探测可执行文件与模型目录，`teamai_provider_models` 查询模型/thinking）、成员与邀请（增改删/邀请/接受/撤销/令牌/智能体访问范围）、收件箱（列表/标记已读/全部已读）、集成/渠道（CRUD + 推送/入站配置）、PR（列出/关联/改状态/解绑）、标签（CRUD/挂载）、技能（CRUD/启停/仓库同步）、关系、Autopilot（CRUD/触发/历史）、运行时（查看/探测）、工作区（查看/新建/更新/列表/切换/删除）、全局搜索（任务/评论/项目文档/聊天/项目/智能体/技能）与审计事件、用量、运行日志（最近一次或指定运行编号，可按 `kind` 逗号多选过滤）、保存视图（`teamai_view_list/get/create/update/delete`，`teamai_issue_list` 可带 `view` 套用内置/保存视图后再叠加筛选参数） |
| 桌面端 | gpui-kit 工作台：看板、收件箱、共享聊天与 1:1 私有 Chat（可按智能体新建私聊，直接触发智能体回复并可停止）、全局搜索、智能体、设置页运行时展示 Provider 目录与已探测状态（含默认模型）、智能体表单支持模型、Thinking 级别与 MCP 配置 JSON、任务详情与「编辑任务」弹窗（标题/描述/优先级/截止日期/预估点数/子任务阶段）、设置（含项目文档、成员/邀请、集成/渠道等管理弹窗；项目文档列表显示本地/仓库同步来源；集成与渠道均可编辑配置 JSON，渠道可用已保存配置发送测试消息）；详情页父任务与子任务可点击跳转；切换任务会丢弃尚未发送的评论/评审草稿，避免误发到别的任务；切换聊天会话同样会丢弃未发送的消息草稿；设置页可编辑状态列名称/颜色并上下移动顺序（HTTP `PATCH /api/states/{id}`、`POST /api/states/{id}/move`，CLI `state move <列名|id> up|down`，MCP `teamai_state_list/update direction`）；自定义颜色用于看板列与详情状态高亮（支持 #RGB/#RRGGBB），调整顺序后看板状态列顺序同步变化；任务页支持看板/列表/表格/甘特/泳道五种布局切换与「保存视图」，侧栏展示内置/保存视图的总数与首条任务预览并可套用，设置页可管理保存视图 |
| 自托管 | `Dockerfile` + `docker-compose.yml` 服务端镜像（非 root 运行、SQLite 数据卷、健康检查）；远程 `teamai-daemon` 与 Nginx/WebSocket 说明见 [SELF_HOSTING.md](SELF_HOSTING.md) |

## 架构

Rust workspace（edition 2024，最低 Rust 1.88）：

| Crate | 职责 |
|---|---|
| `teamai-core` | 领域模型与状态机，不依赖存储/UI/进程 |
| `teamai-store` | SQLite（WAL）持久化、事件表与广播，schema 迁移（当前 v17） |
| `teamai-acp` | ACP v1 客户端封装，启动 agent 进程并归一化事件/权限 |
| `teamai-runner` | 单次运行：worktree、ACP 会话、日志、权限回调、提示词拼装 |
| `teamai-service` | 业务编排：任务生命周期、派发、重试、租约、自动认领、Autopilot、用量、成员与集成 |
| `teamai-server` | axum HTTP API + `/ws` 事件流 + `/runtime/ws` 远程 daemon 通道；单 Bearer Token 鉴权 |
| `teamai-daemon` | 远程 runtime：连服务端、拉 ACP 会话、转发权限请求、整批回传结果与日志 |
| `teamai-cli` | `teamai` 二进制：命令行入口，支持本地与 `--server` 模式 |
| `teamai-mcp` | MCP stdio 服务端，手写 JSON-RPC |
| `teamai-app` | `teamai-app` 二进制：gpui-kit 桌面工作台 |

数据默认存放在 `~/.teamai/teamai.db`（可用 `--db` 指定）；worktree 默认在 `.teamai/worktrees`。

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
teamai issue ls [--open] [--search 登录] [--project MAIN] [--squad 后端组] [--assignee 小王|none] [--priority high] [--label 紧急]
teamai issue show 1
teamai logs 1 --run <运行id>    # 看指定历史运行日志；省略 --run 看最近一次；可加 --kind text,tool,error 过滤
teamai issue move 1 in_progress
teamai issue retry 1 --run <运行id>   # 手动重试失败/已取消的运行（超时不会自动重试）
teamai issue assign 1 小王
teamai issue edit 1 --title "修登录超时" --body "复现步骤..." --priority high --due 2026-12-31 --estimate 3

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

teamai skill new 写码 --body "只用 Rust"
teamai skill edit 写码 --desc "Rust 约定" --tags rust,backend --disable
teamai skill enable 写码
teamai skill rm 写码

# 项目与文档
teamai project new "团队工作台" TEAM --desc "核心产品" --repo https://github.com/acme/teamai --branch main
teamai project edit TEAM --desc "更新说明" --repo "" --branch develop
teamai project doc-new TEAM "架构说明" --body "前端只读 SQLite"
teamai project docs TEAM
teamai project doc-edit <文档id> --body "更新内容"
teamai project doc-rm <文档id>
teamai project access TEAM
teamai project grant TEAM 小王 write
teamai project revoke TEAM 小王
teamai project rm TEAM

# 任务删除与收件箱
teamai issue rm 2
teamai inbox --unread
teamai inbox read <收件箱id>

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

服务端接口：
- `GET /health` 免鉴权
- 其余 `/api/*` 需要 `Authorization: Bearer <TOKEN>`（或 `X-Teamai-Token`）；`<TOKEN>` 可以是主令牌（等同 owner），也可以是人类成员的个人令牌（按成员角色鉴权）
- `/ws?token=<TOKEN>` 实时领域事件；`/runtime/ws` 给 daemon 用
- 任务筛选：`GET /api/issues` 支持 `project`（短码/名字/编号）、`state`（类别/列名/编号，逗号分隔）、`assignee`（我/名字/编号/none）、`priority`、`label`（名字/编号）、`squad`（名字/编号）、`search`、`open_only`、`limit`
- 任务写入：`POST /api/issues` 与 `PATCH /api/issues/{id}` 的 `project_id`/`state_id`/`assignee`/`squad_id`/`parent`/`labels` 同样接受短码、名字、任务 KEY、`我` 与 `none`；`POST /api/issues/{id}/move` 的 `state_id` 也接受类别或列名；任务阶段可用 `stage`（创建或 PATCH，PATCH 传 `null`/`none` 清除），`GET /api/issues?blocked=1` 与 `GET /api/issues/{id}/blockers` 都包含隐式阶段阻塞，`GET /api/issues/{id}/subtasks` 返回按阶段升序、未分组在后的子任务及 `stage` 字段
- 自定义属性：`GET/POST /api/properties`（`include_archived` 可读回已归档定义，`include_usage=false` 关闭使用数填充）、`GET/PATCH /api/properties/{id|名字}`（PATCH 支持 name/description/icon/config/archived）、`PUT/DELETE /api/issues/{id}/properties/{属性id|名字}`（PUT body `{"value": ...}`）；定义写操作需要 owner/admin；任务列表可用 `properties={"属性":[值或{"op":...,"value":...}]}` 筛选、`sort=property:<属性id|名字>` 排序
- 保存视图：`GET /api/views`（`scope_type=workspace|my|project|all`，项目范围传 `scope_id=项目短码/名字/编号`，返回 `views`/`builtins`/`total`）、`POST /api/views`、`GET/PATCH/DELETE /api/views/{id}`（`{id}` 也接受视图名字或内置视图 id）、`GET /api/views/{id}/issues?limit=&offset=`（返回 `view`/`total`/`issues`）；PATCH 必须带 `expected_revision`（冲突返回 409），`scope_type`/`scope_id` 不可修改，`definition_version` 当前只支持 1；私有视图仅所有者可见，共享视图所有者或 owner/admin 可改删；每个成员每工作区最多 100 个保存视图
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
- ACP v1 同一时刻只允许一个 prompt turn，运行中的 Agent 暂不支持过程中追加 steering；可等待评审或取消/重跑。
- 鉴权适合内网/自托管小团队：主令牌等同 owner；个人令牌在 HTTP 层执行粗粒度角色约束（viewer 只读、member 可写任务/评论/派发、owner/admin 可管理成员/令牌/智能体/集成/状态列等）；项目可配置访问白名单，非管理员成员在项目配置了白名单后按名单内的 read/write/admin 级别访问项目文档与项目任务，项目列表、任务列表、按短号查询与在项目下新建任务都会按白名单过滤/拒绝；成员可配置可运行智能体白名单，配置后智能体列表与派发都只允许名单内智能体（未配置时按角色兜底）。桌面端和本地 CLI 直接访问 SQLite，不走令牌鉴权。
- 多工作区可在启动时通过 `--workspace <slug|编号>` 选择（CLI、`teamai serve`、`teamai mcp`、桌面端均支持）；桌面端设置页、MCP 与远程 CLI 支持进程内切换，HTTP 服务端提供 `POST /api/workspaces/switch` 切换当前工作区（后续请求生效，一次仍只服务一个选中的工作区）；本地 CLI 每个命令独立进程，仍通过启动参数 `--workspace` 选择。

## License

Apache-2.0，见 [LICENSE](LICENSE)。
