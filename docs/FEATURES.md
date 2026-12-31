# 功能明细

README 的「功能概览」只给一句话结论，这里是每项能力对应的完整接口清单（HTTP 路径 / CLI 命令 / MCP 工具 / 桌面端入口），
按能力分节，与 README 的表格一一对应。

## 能力

状态

## ---|---



## 工作区、成员、邀请、角色（owner / admin / member / viewer）

支持多工作区创建、改名/改 slug、删除非当前工作区（HTTP `GET/POST /api/workspaces`、`PATCH/DELETE /api/workspaces/{id}`；CLI `workspace info/ls/new/edit/rm` 支持本机与 `--server`；MCP `teamai_workspace_create`/`update`/`delete`；桌面端设置页「新建工作区」「编辑工作区」「删除」二次确认；至少保留一个且当前工作区需先切换）（任务/智能体/项目/设置完全隔离）、不传 `--workspace` 时默认最早创建的工作区（新建或改名其他工作区不会静默抢占）；也可通过 `--workspace <slug\|编号>` 选择，以及桌面端设置页/MCP 进程内切换；HTTP 服务端可通过 `POST /api/workspaces/switch`（owner/admin）切换当前工作区，远程 CLI 可用 `workspace switch <slug\|编号>`；成员与邀请 CRUD、角色管理；成员列表支持按角色与类型过滤（HTTP `GET /api/members?role=owner|admin|member|viewer&kind=human|agent`、CLI `member ls --role/--kind`、MCP `teamai_member_list role/kind`）、拒绝重复邮箱与删除自己/最后一个所有者；支持为人类成员签发个人访问令牌（HTTP/CLI/MCP/桌面端设置页），HTTP 层按角色限制读/写/管理操作；支持按成员配置可运行的智能体白名单

## 任务看板与状态机

Todo / In Progress / In Review / Done 等默认列，拖拽移动，过滤、搜索、优先级、负责人、小队、截止日期、预估点数；桌面端任务卡片显示截止徽标并高亮逾期（Done/Cancelled 不计逾期），侧栏支持「逾期」「未指派」、项目/创建人/标签/优先级/状态列筛选（点「全部任务」清空）与列表排序（看板顺序/优先级/截止日期/最近创建/最近更新）；新建任务可选填截止日期/预估点数/父任务/标签/子任务阶段（桌面端新建表单、CLI `issue new --stage`、MCP `teamai_issue_create`）；任务列表支持按项目（none 只看未归属）/状态列/负责人（含只看未指派）/创建人/父任务（none 只看顶层）/优先级/标签（可逗号多选，需全部命中）/未加标签/小队（none 只看未挂小队）/关键词（标题/正文/编号/KEY/标签名/所属项目名/负责人名/小队名）/逾期筛选（HTTP `/api/issues?overdue=1`、CLI `issue ls --overdue`、MCP `teamai_issue_list` 的 `overdue`）与被阻塞筛选（HTTP `blocked=1`、CLI `issue ls --blocked`、MCP `teamai_issue_list` 的 `blocked`，统计显式未完成阻塞，以及同一父任务下更低阶段仍未完成的子任务）、无截止日期/无预估点数筛选（HTTP `no_due=1`/`no_estimate=1`、CLI `issue ls --no-due`/`--no-estimate`、MCP `teamai_issue_list` 的 `no_due`/`no_estimate`）、按截止日期区间筛选（HTTP `due_before`/`due_after`、CLI `issue ls --due-before/--due-after YYYY-MM-DD`、MCP `teamai_issue_list` 的 `due_before`/`due_after`，含边界且排除无截止任务）、按创建/更新时间区间筛选（HTTP `created_before`/`created_after`/`updated_before`/`updated_after`、CLI `issue ls --created-before/--created-after/--updated-before/--updated-after`、MCP 同名参数，含边界，日期或毫秒时间戳），并支持按 board/priority/due/created/updated 排序（HTTP `sort`、CLI `--sort`、MCP `sort`）与 limit/offset 分页（HTTP `limit`/`offset` 并通过 `X-Total-Count` 返回同筛选总条数、CLI `--limit`/`--offset`、MCP `limit`/`offset`/`total`）；标题/描述/优先级/截止/预估/阶段可经桌面端「编辑任务」、CLI `issue edit --stage`、HTTP PATCH、MCP `teamai_issue_update` 修改；负责人可经桌面端任务详情「改负责人」、CLI `issue assign`、HTTP PATCH、MCP `teamai_issue_assign` 指派/清空；任务标签可在详情页/CLI/API/MCP 挂载与移除；任务详情在桌面端、CLI `issue show` 与 MCP `teamai_issue_get` 展示创建人与创建/更新时间；MCP `teamai_issue_list` 每行额外返回项目 key/名称、截止、预估、阶段、创建人、父任务与创建/更新时间，顶层 `total` 为同筛选总条数；MCP `teamai_issue_get` 还返回最近 20 条任务动态（`activities` 字段，含摘要与结构化 kind）、评审记录（`reviews` 字段）、项目元数据（`project` 字段，含 key/vcs/默认分支/仓库地址）与更完整的运行摘要（起止时间/tokens/成本）；桌面端任务详情展示评审记录，待评审状态可填评审意见后点通过/要求修改；CLI `issue show` 输出「评审记录」段；任务可改到其他项目并重新编号（桌面端详情「改项目」、HTTP PATCH `project_id`、CLI `issue project`、MCP `teamai_issue_set_project`）；任务父任务可经桌面端详情「设置父任务」设置或清除（填 `none`），CLI/HTTP/MCP 同步支持（`--parent` / PATCH `parent` / `teamai_issue_set_parent`）；逾期未关闭任务由常驻循环每 30 秒扫描并给负责人（或创建者）发收件箱逾期提醒，同一截止日期只提醒一次，改期后可再次提醒，并发布 `overdue_reminder` 事件推送到出站渠道；桌面端任务详情支持二次确认删除与「复制任务」，CLI `issue rm`、HTTP DELETE、MCP `teamai_issue_delete` 同样可删；任务可复制（正文/项目/优先级/负责人/父任务/小队/标签/截止/预估照抄并回到排队列，HTTP `POST /api/issues/{id}/clone`、CLI `issue clone`、MCP `teamai_issue_clone`）；桌面端任务详情展示最近 5 次运行历史（状态/耗时/用量/尝试次数），点击某次运行可查看该次日志（日志页可按文本/思考/工具/权限/用量/系统/错误过滤），并可点「新建子任务」预填父任务 KEY 打开新建表单；子任务阶段从 1 开始（`null` 为未分组），值只相对同一父任务生效，低阶段未完成时会作为高阶段的隐式阻塞参与 `blocked` 筛选与派发拒绝（没有显式关系也会拒绝）；最低未完成阶段全部进入完成/取消后，父任务负责人会收到 `children_done` 收件箱通知（有更高已分阶段时按阶段通知；最后阶段与未分阶段子任务全部结束时汇总通知一次）；桌面端任务详情可为子任务点选阶段（默认 1..10，自动扩展至已有最大阶段+1，稀疏大阶段只补当前/最高/最高+1），子任务列表按阶段分组；CLI `issue new/edit --stage N|none`、`issue show` 展示阶段、`issue subtasks` 按阶段分组，HTTP/CLI/MCP 的子任务与阶段字段保持一致

## 状态库与项目工作流

工作区状态列支持新建与删除：名称为空或工作区内重名（不区分大小写）拒绝，类别决定状态机语义（backlog/todo/in_progress/in_review/done/cancelled，兼容中文别名），颜色可自定义 `#RGB`/`#RRGGBB` 或缺省取类别颜色；每个类别至少保留一个状态列，仍被任务或项目工作流引用的状态列不能删除。HTTP `GET/POST /api/states`、`PATCH/DELETE /api/states/{id}`、`POST /api/states/{id}/move`；CLI `state ls/new/rm/edit/move`；MCP `teamai_state_list/create/update/delete`；桌面端设置页「新建状态」「编辑」「删除」「↑/↓」。项目可显式配置工作流：按给定顺序挑选本工作区状态列，必须覆盖全部六个类别且不重复，未知或跨工作区状态列拒绝；空列表或重置后恢复使用工作区全部状态（`custom=false`）。HTTP `GET/PUT/DELETE /api/projects/{id}/workflow`；CLI `project workflow <项目> [--states 状态1,状态2,...] [--reset]`；MCP `teamai_project_workflow_get/set/reset`；桌面端项目编辑表单的「工作流状态」字段（预填当前项目自定义顺序，留空保存即重置）。项目有自定义工作流时，新建任务默认取项目 Todo 状态，显式状态与流转目标必须属于项目工作流，`move_issue_to`/派发等按类别操作取项目内该类别的状态；批量编辑按任务最终项目校验状态；任务跨项目迁移时若原状态不在目标项目工作流中，会自动映射到目标工作流内同类别状态

## 任务创建体验

新建任务的标题可留空：描述非空时，单行且不超过 60 字的纯文本直接提升为标题并清空正文；多行、Markdown、列表、URL 或含 `@`/`#`/反引号等描述从首个非空行去掉 Markdown 与序号前缀生成标题（最多 80 字，超出以 `…` 截断）并保留原始正文；标题与描述都为空则拒绝创建。创建入参支持项目、状态列、负责人（真人/智能体，可显式清空）、小队、标签、截止日期、预估点数、父任务、子任务阶段与自定义属性；属性按名字或编号解析，成员与选项值在创建时规范化，已归档属性拒绝新值，全部属性值超过 16KB 拒绝创建；属性与任务行在同一次写入中原子落库。HTTP `POST /api/issues` 的 `title` 可省略，支持 `state_id` 与 `properties`（属性名或编号到值的对象）；CLI `issue new` 标题可省略（须给 `--body`），新增 `--state <列名|类别|编号>`、`--assignee none|-|unassigned` 与可重复的 `--property 属性=值`；MCP `teamai_issue_create` 的 `title` 可省略，新增 `state`/`state_id`，支持 `properties`、`assignee` 传 `none` 清空、`project` 传短码/名字/编号。桌面端新建任务弹窗可留空标题并提示自动生成；状态区按当前项目工作流列出「默认」与各状态列，切换项目会自动清掉不属于新工作流的选择；按启用中的自定义属性渲染输入框；创建失败保留标题、描述与属性草稿并停留在弹窗，成功后清空输入；底部提供「创建并继续」，成功后保持弹窗并保留项目/状态/负责人/智能体/小队/标签/优先级以便连续录入；看板每列列头「＋」按钮按该列预选状态打开新建表单（该状态不属于当前项目工作流时取消项目预选）；从任务详情「新建子任务」打开新建表单时预填父任务 KEY、项目与负责人（父任务负责人为智能体时预填对应智能体）；看板与泳道按当前项目筛选展示项目工作流状态列

## 附件与交付物

任务描述可上传附件作为输入，评论可携带附件构成交付物：单文件上限 20MB，单任务最多 100 个附件；文件名非空、最多 200 字、不含控制字符与路径分隔符，内容类型按扩展名推断并归一化；文件内容与元数据存入 SQLite（schema v21 引入，当前 v22），删除评论或任务会级联清理附件；只有上传者本人或 owner/admin 可删除。评论附件按同名且同内容类型归并为同一交付物的新版本（旧 → 新），按最新上传倒序展示并识别图片/文档/视频/其他类别；任务描述附件不参与交付物。HTTP `POST /api/issues/{id}/attachments`（原始请求体，query 带 `filename`/`content_type`/`comment_id`）、`GET /api/issues/{id}/attachments`、`GET /api/issues/{id}/deliverables`、`GET /api/attachments/{id}`、`GET /api/attachments/{id}/download`、`DELETE /api/attachments/{id}`；CLI `issue attachment ls/add/download/rm`、`issue deliverables <KEY>`、`issue comment <KEY> <正文> [--file 文件]...`；MCP `teamai_issue_get` 返回 `attachments`/`deliverables`，`teamai_issue_comment` 支持 `attachments`（本地路径数组或逗号分隔字符串），新增 `teamai_issue_attachments`、`teamai_issue_deliverables`、`teamai_attachment_upload`、`teamai_attachment_delete`；桌面端任务详情「交付物」标签可上传/删除任务描述附件、查看交付物及每个版本并删除任一版本，评论输入框下方可填评论附件路径，评论列表显示附件版本。

## 文档协同

项目文档保存单调递增的 `revision`，每次创建、修改、回滚都写入一条版本快照（含标题、正文、作者、时间与版本说明），正文上限 262,144 字、版本说明上限 200 字；修改可带乐观锁基准版本，版本不一致返回 409/冲突提示，不传则按当前版本保存；回滚把目标版本的标题与正文写回并追加一个新版本（不改写旧版本），目标为当前版本时幂等（schema v22）。文档讨论支持根帖与回复，回复（含对回复的回复）统一挂在同一根帖下且不带引用；根帖可带 4,000 字以内引用、正文上限 20,000 字；讨论可按根帖解决/重新打开，根帖已解决时拒绝新回复；作者本人或 owner/admin 可编辑/删除评论，删除根帖级联删除回复，删除文档级联清理版本与讨论；评论/回复中的 `@成员名` 会向有项目访问权的成员发送 `mentioned` 收件箱通知（不通知自己）。HTTP `PATCH /api/projects/{id}/docs/{doc}`（`base_revision`、`message`）、`GET /api/projects/{id}/docs/{doc}/revisions`、`POST /api/projects/{id}/docs/{doc}/revisions/{revision}/restore`、`GET/POST /api/projects/{id}/docs/{doc}/comments`、`PATCH/DELETE /api/projects/{id}/docs/{doc}/comments/{comment}`；CLI `project doc-show/doc-history/doc-restore/doc-comments/doc-comment/doc-comment-edit/doc-comment-rm/doc-resolve`（`doc-edit` 支持 `--base-revision`/`--message`，`doc-comment` 支持 `--quote`/`--reply`，`doc-resolve` 支持 `--reopen`）；MCP `teamai_project_doc_history/restore/comments/comment_add/comment_update/comment_delete/comment_resolve`，`teamai_project_doc_list/create/update` 返回 `revision`，`teamai_project_doc_update` 支持 `base_revision`/`message`；桌面端设置页文档列表「协同」打开协同面板，展示正文预览、当前版本与来源、版本历史及「恢复此版本」，并支持文档讨论的发表、引用、回复、解决/重新打开、删除与 `@` 提及；编辑文档会记录打开时的版本号，保存冲突时保留表单草稿并提示刷新后重试。

## 任务自定义属性

工作区级属性定义目录，11 种类型：text / number / select / multi_select / date / checkbox / url / actor / multi_actor / multi_text / multi_url；每工作区最多 20 个启用属性，名称 32 字且不能与内置字段重名；单选/多选必须有至少一个选项（最多 200 个，颜色支持 #RGB/#RRGGBB），按位置排序；定义只归档不删除，归档后已有值保留但拒绝新值；类型创建后不可修改，仍被任务使用的选项不能移除；成员属性仅接受真人成员，保存为 `member:<id>`，选项值保存为选项编号；任务值存入任务行 `properties`（单任务全部属性值 16KB 上限），设置/清除会记活动流；HTTP `GET /api/properties`（`include_archived`）、`POST /api/properties`、`GET/PATCH /api/properties/{属性}`（支持 name/description/icon/config/archived）、`PUT/DELETE /api/issues/{id}/properties/{属性}`（属性用编号或名字）；任务列表 `properties` JSON 筛选（同属性多个值 OR、不同属性 AND，支持 `__none__`、`contains`、数字 gt/gte/lt/lte、日期 before/after，选项/成员可用名字）与 `sort=property:<属性>`（数字/单选/日期/文本/URL）；CLI `property ls/show/new/edit/archive/unarchive`、`issue property ls/set/unset`、`issue ls --property Name=Value|Name>=Value` 与 `--sort property:<属性>`；MCP `teamai_property_list/get/create/update/archive/unarchive`、`teamai_issue_property_list/set/unset`，`teamai_issue_create`/`teamai_issue_list` 支持 `properties`，`teamai_issue_list` 支持 `sort=property:...`；桌面端设置页「属性」管理定义与归档，任务详情展示并点击编辑/清除任务属性值，侧栏支持按属性排序及单选/多选/复选框的选项级筛选；MCP 任务列表/详情返回可读属性值，`teamai_issue_property_list` 同时返回原始值

## 保存视图与多布局

可把筛选、搜索、排序与布局保存为视图（HTTP `GET/POST /api/views`、`GET/PATCH/DELETE /api/views/{id}`、`GET /api/views/{id}/issues`；CLI `view ls/show/new/edit/rm` 与 `issue ls --view`；MCP `teamai_view_list/get/create/update/delete` 与 `teamai_issue_list` 的 `view`；桌面端顶栏「保存视图」与侧栏视图组，`issue ls --view` 当前不能与其他筛选参数同时使用）；范围支持 workspace/my/project，私有或工作区共享；query 支持状态/优先级/负责人/创建人/项目/标签/小队/日期/运行/未指派等筛选，display 支持 viewMode=list/board/table/gantt/swimlane、排序、分组与泳道分组；内置视图 all_issues/my_work/working/overdue/blocked；PATCH 必须带 `expected_revision` 乐观锁，冲突返回 409；每个成员每个工作区最多 100 个保存视图；私有视图仅所有者可见，共享视图所有者或 owner/admin 可改删，viewer 只读；桌面端提供看板/列表/表格/甘特/泳道五种布局切换、视图总数与首条任务预览，并可从当前搜索/筛选/排序/布局预填新建视图

## 批量编辑与撤销

一次最多对 100 个任务批量修改状态列、优先级、负责人、项目、小队、子任务阶段，并支持按标签增减；校验失败或权限不足时整批不落库，修改与撤销快照在同一数据库事务提交，每个任务动态记录「批量编辑：...」。撤销时逐字段核对当前值是否仍是批量编辑后的值：未被后续修改的字段恢复原值，任一字段被后续改过则整批返回 409 拒绝，不做部分撤销；已撤销的批次不能再撤销。HTTP `POST /api/issues/batch`（`issue_ids` 支持任务 id/KEY/编号；字段缺省不改，`assignee`/`project_id`/`squad_id`/`stage` 显式 `null` 或 `none` 清空）、`GET /api/issue-batches?limit=`、`GET /api/issue-batches/latest`、`POST /api/issue-batches/{id}/undo`；CLI `issue batch <KEY>... [--state ...] [--priority ...] [--assignee ...] [--project ...] [--squad ...] [--stage ...] [--add-label ...] [--remove-label ...]`、`issue undo [批次id|last]`、`issue batches [--limit N]`；MCP `teamai_issue_batch_update`、`teamai_issue_batch_undo`、`teamai_issue_batch_list`；桌面端在列表/表格布局勾选任务后使用顶栏「批量编辑」，「撤销批量」撤回当前成员最近一批；发起人或 owner/admin 可撤销，viewer 只读。

## 任务关系与依赖

阻塞 / 被阻塞 / 相关 / 重复，双向落库；被未完成任务阻塞时拒绝派发与自动认领；同一父任务下低阶段子任务自动成为高阶段子任务的隐式阻塞（`open_blockers` 与 `/api/issues/{id}/blockers` 会返回它）；支持父子任务（防跨工作区、自引用与成环）；CLI `issue show` 与 MCP `teamai_issue_get` 展示父/子任务、未完成阻塞与关联任务；桌面端任务详情「添加关联」可创建阻塞/被阻塞/相关/重复关系，关联行可点「解除」

## 审计事件流

工作区最近事件与单任务事件流；支持按事件类型（`kind`，如 `issue_created`/`comment_added`/`run_finished`，可逗号多选）过滤，HTTP `GET /api/events?issue=KEY|ID&kind=...`（仅 owner/admin，issue 支持编号或 KEY）、CLI `events --kind`、MCP 工具 `teamai_events` 的 `kind`；桌面端设置页展示最近 20 条审计事件并可按任务创建/状态/指派/更新、评论、运行结束、评审、逾期提醒、Autopilot、聊天消息、收件箱筛选（支持多选）

## 管理对象 CLI 对齐

智能体 `agent edit`（模型/并发/启停/runtime）、标签 `label edit/rm`、技能 `skill edit/enable/disable/rm/sync`、状态列 `state ls/new/edit/rm/move`、项目工作流 `project workflow`、Autopilot `autopilot edit/enable/disable/rm` 均支持本机与 `--server` 一致行为；技能可从仓库 `.teamai/skills/*.md` 同步（`POST /api/skills/sync`、MCP `teamai_skill_sync`、桌面端设置页「从仓库同步技能」），同名本地技能不覆盖；技能列表可按来源与启用状态过滤（HTTP `GET /api/skills?source=local|repo&enabled=true|false`、CLI `skill ls --source [--enabled|--disabled]`、MCP `teamai_skill_list source/enabled`、桌面端技能来源与启用状态筛选）；智能体列表也支持按启用状态过滤（HTTP `GET /api/agents?enabled=true|false`、CLI `agent ls --enabled|--disabled`、MCP `teamai_agent_list enabled`、桌面端设置页智能体启用状态筛选）；Autopilot 列表支持按启用状态与触发方式过滤（HTTP `GET /api/autopilots?enabled=true|false&trigger=manual|cron|webhook`、CLI `autopilot ls --enabled|--disabled --trigger`、MCP `teamai_autopilot_list enabled/trigger`、桌面端设置页筛选）

## 删除与收件箱操作

CLI `issue rm`、`project rm`、`inbox read <收件箱id>`（收件箱列表带编号）与 MCP `teamai_issue_delete`、`teamai_inbox_read`、`teamai_inbox_read_all`；均支持本机与 `--server`；桌面端点击单条收件箱只标记该条已读（「全部已读」按钮仍可一次清空）

## 评论、活动流、评审关卡

评论 `@智能体` 自动接力派活；Agent 运行中再次 `@` 它时消息进入追加队列，不打断当前运行，成功后自动排下一轮并把追加内容带进提示词（失败/取消则放回队列）；评论接口返回 `relayed_to` 与 `queued_to`，CLI/MCP/桌面端提示已排队；评审通过/打回/仅意见；作者本人或管理员可编辑/删除评论（桌面端评论页编辑弹窗/删除二次确认并显示「已编辑」、CLI `issue comment-edit` / `comment-rm`、HTTP `PATCH/DELETE /api/issues/{id}/comments/{comment}`、MCP `teamai_comment_update` / `teamai_comment_delete`）

## 项目与项目文档

项目短码 `KEY-N` 编号；描述/仓库地址/默认分支可配置（HTTP/CLI/桌面端），按仓库地址自动推断 VCS；项目可配置专属工作流状态顺序（HTTP/CLI/MCP/桌面端）；项目说明、仓库地址与项目文档一起作为长期上下文拼进 Agent 提示词；项目访问白名单（read/write/admin，HTTP/CLI/MCP/桌面端设置管理），非管理员在配置白名单后需显式授权才能访问项目文档与项目任务；项目文档支持从仓库 `.teamai/docs/*.md` 同步（HTTP `POST /api/projects/{id}/docs/sync`、CLI `project doc-sync`、MCP `teamai_project_doc_sync`、桌面端文档页按项目同步），只更新/清理 repo 来源且不覆盖同名本地文档；文档列表可按来源过滤（HTTP `GET /api/projects/{id}/docs?source=local|repo`、CLI `project docs --source`、MCP `teamai_project_doc_list source`、桌面端设置页文档来源筛选）

## Agent 上下文注入

派发时提示词自动拼接：最近交接评论、启用技能清单、项目说明/仓库地址/文档，以及父任务详情、父任务下其他子任务、当前子任务列表与关联任务（阻塞/被阻塞/相关/重复）；启用技能会写成 provider 原生技能目录（如 `.claude/skills`、`.agents/skills`、`.cursor/skills`，未知 provider 落到 `.agent_context/skills`）下的 `<slug>/SKILL.md`（带 `name`/`description` frontmatter），提示词只列技能名、描述与文件路径；写入失败回退到提示词正文注入，运行结束清理受管技能目录，用户已有同名目录不会被覆盖

## 智能体与 Provider

内置 31 个 CLI 预设（Claude Code / OpenAI Codex / Cursor Agent / GitHub Copilot CLI / OpenCode / OpenClaw / Hermes / Pi / Antigravity / CodeBuddy / DevEco Code / Grok / Kimi / Kiro CLI / Qoder CLI / Qoder CN / Qwen Code / QwenPaw / Reasonix / Trae CLI / DeepSeek Harness / Oh-My-Pi / MiniMax Code / Dim / CodeArts / ZeroClaw / Muse Code / Devin CLI / Amp / Factory Droid / ZCode），不原生 ACP 的 CLI 通过 ACP 适配器接入；任意 ACP agent 可用 `TEAMAI_PROVIDER_*` 新增或覆盖启动命令；Provider 目录与协议标记可查（HTTP `GET /api/providers`、CLI `provider ls [--acp]` / `provider show <name>`、MCP `teamai_provider_list`、桌面端设置页运行时「Provider 目录」）；模型目录与 thinking 级别：内置静态目录覆盖 claude/codex/cursor/copilot/grok/codebuddy（HTTP `GET /api/providers` 的 `models`、CLI `provider models <name>`、MCP `teamai_provider_models`），其余 provider 可用 `TEAMAI_MODELS_<NAME>`（逗号分隔模型 ID）补充；智能体保存 `model`/`thinking_level`，运行前通过 ACP `config_options` 应用，缺失模型选项时兼容 `session/set_model`；模型设置失败会终止本次运行，thinking 不受支持时只记 warning；Agent 级 `mcp_config` 在 ACP `session/new` / `session/load` 的 `mcpServers` 中注入（兼容 `mcpServers`/`mcp` 容器，支持 stdio 的 command/args/env 与 HTTP/SSE 的 url/headers，`enabled:false`/`disabled:true` 条目运行前跳过；HTTP/CLI/MCP/桌面端均可配置与清空）

## 运行时

本机 runtime + 远程 `teamai-daemon`；启动时按 31 个预设及自定义 provider 探测本机 CLI，并支持手动重新探测（HTTP `/api/runtimes`、`/api/runtimes/detect`，CLI `runtime ls` / `runtime detect`，MCP `teamai_runtime_list` / `teamai_runtime_detect`，桌面端设置页「重新探测本机 CLI」）

## 派发与执行

任务派发 → ACP 会话 → worktree 隔离 → 实时日志/工具调用/用量 → 自动评审流转；失败自动重试与心跳租约回收；同一任务、同一智能体的后续运行会尽量续接上次 ACP 会话（保存 session ID，Agent 声明 `loadSession` 时调用 `session/load`，失败或不支持则自动新建）；单次运行默认 60 分钟超时（`TEAMAI_RUN_TIMEOUT_SECS` 可调，超时按失败收尾且不自动重试），失败或已取消的运行可手动重试（HTTP `POST /api/runs/{id}/retry`、CLI `issue retry <KEY> [--run 运行id]`、MCP `teamai_run_retry`、桌面端运行日志页「重试这次运行」）

## 自动认领与小队

排队中指派给 Agent 成员的任务自动认领；小队任务默认由队长接活；智能体可绑定远程 runtime 并自动派发到对应机器

## Autopilot

Cron 调度、手动触发、每台独立的 Webhook 密钥触发（`POST /webhooks/autopilots/{id}`），支持轮换密钥（HTTP `POST /api/autopilots/{id}/rotate-secret`、CLI `autopilot rotate-secret`、MCP `teamai_autopilot_rotate_secret`、桌面端设置页「轮换密钥」按钮）；触发历史记录查询（成功/失败、生成任务、派发详情）与设置页展示

## 聊天与收件箱

工作区会话创建/列表/查看消息/发消息/改名/删除（桌面端会话头部「改名」「删除会话」二次确认、HTTP `PATCH`/`DELETE /api/chat/threads/{id}`、CLI `chat rename` / `chat rm`、MCP `teamai_chat_*`）、`@智能体` 从聊天派活；**1:1 私有 Chat**：按智能体新建仅自己可见的私聊（HTTP `POST /api/chat/threads` 带 `agent_id`、CLI `chat direct <智能体> [--title 标题]`、MCP `teamai_chat_thread_create` 带 `agent`、桌面端聊天页「私聊 智能体」按钮），消息直接触发智能体回复，不创建用户可见任务；私聊复用 ACP 会话续接、权限、日志与用量，但隐藏任务不进任务列表、看板、搜索与统计，运行事件只归属会话拥有者、不进入审计与出站渠道；回复中追加消息进入队列，可停止当前回复（HTTP `GET /api/chat/threads/{id}/active_run` / `POST /api/chat/threads/{id}/stop`、CLI `chat stop`、MCP `teamai_chat_stop`、桌面端「停止回复」）；收件箱未读计数、已读处理与逾期提醒（桌面端侧栏可按未读/逾期及通知类型多选筛选，选中类型后可一键把所选类型标记已读）；HTTP `/api/inbox`（未读数 `GET /api/inbox/unread_count?kind=...`）、CLI `inbox`（`--count` 可按 `--kind` 输出未读数）、MCP `teamai_inbox_list`（返回当前筛选 `unread_count`）支持按通知类型（`kind`，如 overdue/review_requested/children_done，可逗号多选）过滤，`read_all` 也可带 `kind`（可逗号多选）只把所选类型通知标记已读

## 任务订阅与收件箱增强

创建者、负责人、评论者与评审者会自动订阅任务，任意成员也可显式订阅/退订（HTTP `GET /api/issues/{id}/subscription`、`POST`/`DELETE /api/issues/{id}/subscribe`；CLI `issue subscribe/unsubscribe/subscribers`；MCP `teamai_issue_subscribe/unsubscribe/subscribers`；桌面端任务详情显示订阅者并可「订阅任务 / 取消订阅（N 人）」）。订阅者会在他人评论、状态变更、负责人/优先级/项目/小队/阶段/标签/属性更新与评审结果时收到 `subscribed` 收件箱通知；动作发起者、被 @ 者、直接收到指派或评审通知的人不会重复收到订阅通知。HTTP 收件箱按当前令牌成员归属读取和操作；支持已读、标为未读、删除（归档）与清理全部已读（`POST /api/inbox/{id}/read|unread`、`DELETE /api/inbox/{id}`、`POST /api/inbox/clear_read`；CLI `inbox read/unread/rm` 与 `--clear-read`；MCP `teamai_inbox_read/unread/delete/clear_read`；桌面端「清理已读」）；新增通知类型 `subscribed`，可在收件箱侧栏与 CLI/MCP 的类型过滤中选择。

## 全局搜索

任务标题/正文/编号/标签名/所属项目名/负责人名/小队名与评论、项目文档、聊天消息以及项目/智能体/技能统一搜索（HTTP `GET /api/search?q=关键词&limit=N&kind=...`、CLI `search 关键词 [--limit N]`、MCP `teamai_search`、桌面端「搜索」页），结果按类型分组并返回总数，HTTP/CLI/MCP 可用 `kind`（issues/docs/chat/comments/projects/agents/skills，可逗号分隔）只查某类，桌面端搜索页可用类型按钮多选切换；桌面端任务/评论结果可点击打开任务（评论结果直接切到评论区）、聊天结果打开会话、文档结果跳到文档页；详情页的关联任务与被阻塞任务也可点击跳转

## 用量分析

工作区总用量、按智能体、按任务的 token 与成本聚合；HTTP/CLI/MCP 可查聚合，桌面端设置页新增「用量」页展示总览、按智能体与按任务（最多 10 条）

## 集成、渠道与 PR 回链

代码托管集成 / 聊天渠道 / 任务 PR 关联的 CRUD（集成与渠道列表支持按启用状态与类型过滤：HTTP `GET /api/integrations|channels?enabled=true|false&kind=...`、CLI `integration/channel ls --enabled|--disabled --kind`、MCP `teamai_integration_list/channel_list` 的 `enabled`/`kind`、桌面端设置页筛选）；PR 回链支持外部 Webhook 主动同步状态（`POST /webhooks/pull-requests/{任务KEY}/{PR编号}`，`X-Teamai-Secret` 或 `?secret=` 对比关联集成的 `config.webhook_secret`/`config.secret`，支持 `{"status":"open|draft|merged|closed"}` 与 GitHub `pull_request` 负载；也支持 GitHub 直接 Webhook 的 `X-Hub-Signature-256`，用 `config.webhook_secret`/`secret` 对原始请求体做 HMAC-SHA256 验签）；渠道出站支持通用 Webhook、Slack、飞书、钉钉、企业微信（`room` 存 `http(s)://` Webhook 地址；Webhook 的 `config.secret` 作为 `X-Teamai-Secret` 头，飞书/钉钉的 `config.secret` 自动加签）与 Telegram（`room` 存 chat_id，`config.token` 存 Bot Token，`config.api_base` 可覆盖 API 地址），并按各平台消息结构发送；渠道可用 `config.events`（数组或逗号分隔字符串）只接收指定事件类型（如 `issue_created`/`comment_added`/`run_finished`/`overdue_reminder`，`*` 表示全部；不配置则接收全部关键事件）；推送失败会自动重试（`config.retry_attempts` 取 1-5，默认 3，退避 100ms 递增）；常驻进程（服务端 / 桌面端 / `teamai mcp`）订阅事件总线，对任务创建/状态/指派/评论/运行结束/评审/权限请求/Autopilot 触发等关键事件自动推送；通用 Webhook 渠道支持入站 `POST /webhooks/channels/{id}`（`X-Teamai-Secret` 或 `?secret=` 对比 `config.secret`；`config.project` 指定项目、`config.agent` 指定接手机器人并自动派发；仅启用的 Webhook 渠道；body 可带 `event_id` 去重）；Slack 渠道支持 Events API 入站 `POST /webhooks/channels/{id}/slack`（`config.signing_secret` 验签与 5 分钟时间窗，支持 `url_verification` 与消息事件转任务，忽略机器人/子类型消息）；飞书渠道支持事件订阅入站 `POST /webhooks/channels/{id}/feishu`（`config.verification_token` 校验 token，支持 `url_verification` 与 `im.message.receive_v1` 文本消息转任务，忽略应用/机器人与非文本消息；配置 `config.encrypt_key` 时解密 `{"encrypt": "..."}` 加密事件，并可用 `X-Lark-Signature` + 时间戳/nonce 校验外层请求）；钉钉渠道支持 Outgoing 机器人入站 `POST /webhooks/channels/{id}/dingtalk`（`timestamp`/`sign` 验签与 5 分钟时间窗，签名兼容 URL 编码，`config.signing_secret` 兼容 `app_secret`/`secret`，文本消息转任务）；Telegram 渠道支持 Bot Webhook 入站 `POST /webhooks/channels/{id}/telegram`（`X-Telegram-Bot-Api-Secret-Token` 对比 `config.webhook_secret`/`secret`，文本消息转任务，配置 `room` 时限制 chat_id）；企业微信渠道支持回调入站 `GET/POST /webhooks/channels/{id}/wecom`（`config.token` + `config.encoding_aes_key` 验签与 AES-CBC 解密，URL 校验返回 echostr 明文，文本消息 XML 转任务，可选 `config.corpid` 校验 receive_id）；各平台入站按事件/消息编号去重（通用 Webhook `event_id`、Slack `event_id`/`client_msg_id`、飞书 `header.event_id`/`message_id`、Telegram `update_id`、钉钉 `msgId`、企微 `MsgId`），平台重试不会重复建任务；也可经 HTTP `POST /api/channels/{id}/notify`、CLI `channel notify`、MCP `teamai_channel_notify` 手动发送；微信个人号无官方群机器人出站接口，PR 状态可在任务详情查看；桌面端任务详情可「添加 PR」、标记合并/关闭并解除关联；CLI `issue show` 与 MCP `teamai_issue_get` 列出关联 PR

## CLI

本地 SQLite 与 `--server` 远程模式两套后端可用命令一致；附件与交付物可用 `issue attachment ls/add/download/rm`、`issue deliverables <KEY>` 与 `issue comment <KEY> <正文> [--file 文件]...`；文档协同可用 `project doc-show/doc-history/doc-restore/doc-comments/doc-comment/doc-comment-edit/doc-comment-rm/doc-resolve` 与 `doc-edit --base-revision/--message`，本地与远程行为一致

## MCP

stdio JSON-RPC 服务端，Agent 可直接操作任务（查看/创建/编辑/删除/复制/指派负责人/改项目/改阶段/评论/改评论/删评论/派活/评审/取消运行；`teamai_issue_create` 支持省略 `title` 由 `body` 自动生成标题、`state`/`state_id`、`properties`、`assignee: none`，`project` 支持短码/名字/编号）、聊天（共享会话创建/列表/改名/删除、消息读取/发送/派活；带 `agent` 可创建 1:1 私聊，`teamai_chat_stop` 停止回复）、小队、项目（含创建/修改/删除、文档与仓库文档同步/访问白名单、项目工作流、文档协同：`teamai_project_doc_history/restore/comments/comment_add/comment_update/comment_delete/comment_resolve`，`teamai_project_doc_update` 支持 `base_revision`/`message`）、状态库（`teamai_state_list/create/update/delete`）、智能体（创建/修改/删除/绑定 runtime，支持 model/thinking_level/mcp_config）、Provider（列出 31 个内置预设与自定义 provider 的协议/启动命令/探测可执行文件与模型目录，`teamai_provider_models` 查询模型/thinking）、成员与邀请（增改删/邀请/接受/撤销/令牌/智能体访问范围）、收件箱（列表/标记已读/全部已读/删除/清理已读）、集成/渠道（CRUD + 推送/入站配置）、PR（列出/关联/改状态/解绑）、标签（CRUD/挂载）、技能（CRUD/启停/仓库同步）、关系、Autopilot（CRUD/触发/历史）、运行时（查看/探测）、工作区（查看/新建/更新/列表/切换/删除）、全局搜索（任务/评论/项目文档/聊天/项目/智能体/技能）与审计事件、用量、运行日志（最近一次或指定运行编号，可按 `kind` 逗号多选过滤）、保存视图（`teamai_view_list/get/create/update/delete`，`teamai_issue_list` 可带 `view` 套用内置/保存视图后再叠加筛选参数）、批量编辑（`teamai_issue_batch_update/undo/list`，含快照与后续修改冲突保护）、任务订阅与收件箱（`teamai_issue_subscribe/unsubscribe/subscribers`、`teamai_inbox_read/unread/delete/clear_read`）、项目工作流（`teamai_project_workflow_get/set/reset`）、附件与交付物（`teamai_issue_get` 返回 `attachments`/`deliverables`，`teamai_issue_comment` 支持 `attachments` 本地路径，新增 `teamai_issue_attachments`/`teamai_issue_deliverables`/`teamai_attachment_upload`/`teamai_attachment_delete`）

## 桌面端

gpui-kit 工作台：看板、收件箱、共享聊天与 1:1 私有 Chat（可按智能体新建私聊，直接触发智能体回复并可停止）、全局搜索、智能体、设置页运行时展示 Provider 目录与已探测状态（含默认模型）、智能体表单支持模型、Thinking 级别与 MCP 配置 JSON、任务详情与「编辑任务」弹窗（标题/描述/优先级/截止日期/预估点数/子任务阶段）、设置（含项目文档、成员/邀请、集成/渠道等管理弹窗；项目文档列表显示本地/仓库同步来源，点「协同」打开文档协同面板；集成与渠道均可编辑配置 JSON，渠道可用已保存配置发送测试消息）；详情页父任务与子任务可点击跳转；切换任务会丢弃尚未发送的评论/评审草稿，避免误发到别的任务；切换聊天会话同样会丢弃未发送的消息草稿；设置页可新建/编辑/删除状态列与上下移动顺序，并可自定义名称、颜色与类别（HTTP `POST/DELETE /api/states`、`PATCH /api/states/{id}`、`POST /api/states/{id}/move`，CLI `state new/rm/edit/move`，MCP `teamai_state_list/create/update/delete`）；自定义颜色用于看板列与详情状态高亮（支持 #RGB/#RRGGBB），调整顺序后看板状态列顺序同步变化；项目编辑表单可填写「工作流状态」配置/重置项目工作流，编辑时自动预填当前自定义顺序（HTTP `GET/PUT/DELETE /api/projects/{id}/workflow`，CLI `project workflow`，MCP `teamai_project_workflow_get/set/reset`）；新建任务弹窗支持标题留空自动生成、按项目工作流选择状态列、填写启用中的自定义属性、创建失败保留草稿与「创建并继续」保留项目/状态/负责人/智能体/小队/标签/优先级，看板列头可按列预选状态新建，详情「新建子任务」会预填父任务项目与负责人；任务页支持看板/列表/表格/甘特/泳道五种布局切换与「保存视图」，侧栏展示内置/保存视图的总数与首条任务预览并可套用，设置页可管理保存视图；列表/表格布局可勾选任务批量编辑，并可从顶栏「撤销批量」撤回最近一批；任务详情可订阅/取消订阅并展示订阅者，收件箱支持 `subscribed` 类型筛选与「清理已读」；任务详情新增「交付物」标签，可上传/删除任务描述附件、查看同名同类型归并的交付物版本并删除任一版本，评论输入框可填本地附件路径、评论列表显示附件版本；切换任务会同时清空评论附件路径草稿；文档协同面板展示正文预览、当前版本与来源、版本历史及「恢复此版本」，支持发表带引用的新讨论、回复、解决/重新打开、删除与 `@` 提及，编辑文档打开时记录版本号，保存冲突会保留草稿并提示刷新后重试，文档被删除或关闭面板时自动清理状态；全局快捷键支持 `Ctrl/⌘ + 1–6` 切换视图、`Ctrl/⌘ + K` 聚焦全局搜索、`Ctrl/⌘ + N` 新建任务、`Ctrl/⌘ + /` 开关快捷键面板，`Esc` 按弹层→弹窗→文档协同面板→确认状态→操作提示→任务详情的顺序逐层关闭；顶栏提供「快捷键」入口，操作提示改为跨视图全局提示条并带关闭按钮

## Web/移动端

`teamai serve` 内嵌响应式 Web/PWA 工作台，无需前端构建或额外静态目录：`GET /`（免鉴权页面外壳）、`/app.css`、`/app.js`、`/manifest.webmanifest`、`/sw.js`、`/icon.svg` 由服务端直接提供，页面带 CSP（脚本与资源限同源、连接允许同源及 WebSocket、样式允许内联以支持状态色）与 `X-Frame-Options: DENY` 等安全头；业务数据全部走 `/api/*` 的 Bearer 令牌鉴权，令牌保存在浏览器 `localStorage`，支持主令牌与成员个人令牌（按角色/项目白名单受限）。桌面端宽度显示左侧导航，移动端切换为底部导航与底部抽屉；支持系统/手动浅深色主题、PWA 清单、添加到主屏幕与只缓存页面外壳的 Service Worker（API 与业务数据不缓存）。页面覆盖：任务看板（按状态列、支持项目筛选、标题/正文搜索、看板/列表切换、新建任务、移动到相邻列）与任务列表；任务详情抽屉（标题/描述/状态/优先级/负责人/项目/截止日期编辑、删除、评论与评论列表，`@智能体` 评论仍触发接力派发）；收件箱（全部/未读筛选、标为已读/未读、删除、全部已读、清理已读、打开关联任务）；项目文档（选项目、文档列表、Markdown 常用语法渲染、新建、编辑并基于 `revision` 乐观锁保存、历史版本查看与恢复、讨论的引用/回复/解决/重新打开/编辑/删除与 `@` 提及）；工作区概览（任务/智能体/成员/用量统计、项目与成员列表、主题切换、切换令牌）；快捷键支持 `Ctrl/⌘ + K` 或 `/` 聚焦任务搜索、`Ctrl/⌘ + N` 或 `N` 新建任务、`1–4` 切换视图、`?` 打开快捷键面板、`Ctrl/⌘ + /` 开关快捷键面板、`Esc` 关闭弹窗或任务详情，顶栏提供 `?` 快捷键入口。当前不包含 Web 端成员/项目/状态列/集成等管理表单、附件上传、自定义属性与保存视图编辑，也没有独立原生移动 App；离线时只有页面外壳可打开，不能离线写入。

## 自托管

`Dockerfile` + `docker-compose.yml` 服务端镜像（非 root 运行、SQLite 数据卷、健康检查）；远程 `teamai-daemon` 与 Nginx/WebSocket 说明见 [SELF_HOSTING.md](SELF_HOSTING.md)
