// 界面示意图的数据与渲染。
//
// 这些画面按 crates/teamai-app 的真实布局复刻（配色、尺寸、字段都取自源码），
// 用来在没有图形环境的地方生成 README 用的配图。
// 真实截图请用 scripts/capture-screenshots.sh 拍摄后覆盖 docs/images/ 下的同名文件。

const $ = (sel) => document.querySelector(sel);

// ---------------------------------------------------------------- 图标

const svg = (path, size = 17) =>
  `<svg width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">${path}</svg>`;

const ICONS = {
  board: svg(
    '<rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="11" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/><rect x="14" y="18" width="7" height="3" rx="1.5"/>'
  ),
  inbox: svg(
    '<path d="M3 13h4l2 3h6l2-3h4"/><path d="M4.5 5h15l1.5 8v5a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-5z"/>'
  ),
  chat: svg('<path d="M21 12a8 8 0 0 1-8 8H7l-4 3v-4.5A8 8 0 0 1 11 4h2a8 8 0 0 1 8 8z"/>'),
  search: svg('<circle cx="11" cy="11" r="7"/><path d="M20 20l-3.5-3.5"/>'),
  bot: svg(
    '<rect x="4" y="8" width="16" height="12" rx="3"/><path d="M12 4v4"/><circle cx="12" cy="3.5" r="1.2"/><path d="M9 13h.01M15 13h.01M9.5 16.5h5"/>'
  ),
  settings: svg(
    '<path d="M4 7h16M4 12h16M4 17h16"/><circle cx="9" cy="7" r="2"/><circle cx="15" cy="12" r="2"/><circle cx="7" cy="17" r="2"/>'
  ),
  sun: svg(
    '<circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/>',
    16
  ),
  flag: `<svg width="12" height="12" viewBox="0 0 24 24" fill="currentColor" stroke="none"><path d="M5 21V3.5l13 3.2-13 3.6z"/></svg>`,
  flagD: `<svg width="13" height="13" viewBox="0 0 24 24" fill="currentColor" stroke="none"><path d="M5 21V3.5l13 3.2-13 3.6z"/></svg>`,
  tag: svg('<path d="M3 11V4h7l10 10-7 7z"/><circle cx="7" cy="7.5" r="1.2"/>', 12),
};

// ---------------------------------------------------------------- 通用片段

// 头像只显示首个字，和 crates/teamai-app/src/views.rs 的 avatar() 一致。
const avatar = (name, bot) =>
  `<div class="avatar ${bot ? "bot" : ""}">${Array.from(name)[0] || "-"}</div>`;

const chip = (text, kind = "gray") => `<span class="chip ${kind}">${text}</span>`;

const RAIL = [
  ["board", "看板"],
  ["inbox", "收件箱"],
  ["chat", "聊天"],
  ["search", "搜索"],
  ["bot", "智能体"],
  ["settings", "设置"],
];

function rail(active, unread = 0, running = 0) {
  const items = RAIL.map(([key, label]) => {
    const on = key === active;
    const badge =
      key === "inbox" && unread
        ? `<span class="badge">${unread}</span>`
        : "";
    return `<div class="rail-btn ${on ? "active" : ""}" title="${label}">${ICONS[key]}${badge}</div>`;
  }).join("");
  return `<div class="rail">
    <div class="logo">T</div>
    <div style="height:6px"></div>
    ${items}
    <div class="rail-spacer"></div>
    <div class="rail-btn">${ICONS.sun}</div>
    <div class="rail-status"><span class="dot ${running ? "run" : ""}"></span><span>${running}</span></div>
  </div>`;
}

const sideRow = (label, count, opt = {}) =>
  `<div class="side-row ${opt.active ? "active" : ""}">
    ${opt.color ? `<span class="tag" style="background:${opt.color}"></span>` : ""}
    <span>${label}</span><span class="count">${count}</span>
  </div>`;

const sideGroup = (title, rows) =>
  `<div class="side-group"><div class="side-title">${title}</div>${rows.join("")}</div>`;

function sidebarBoard() {
  const views = sideGroup("视图", [
    sideRow("全部任务", 128, { active: true }),
    sideRow("我的工作", 12),
    sideRow("进行中", 9),
    sideRow("逾期", 3),
    sideRow("被阻塞", 2),
    `<div style="padding:4px 2px"><span class="btn ghost">保存当前为视图</span></div>`,
  ]);
  const filters = sideGroup("筛选", [
    sideRow("待我确认", 2),
    sideRow("指派给我", 12),
    sideRow("逾期", 3),
    sideRow("未指派", 8),
    sideRow("未加标签", 41),
    sideRow("顶层任务", 96),
    sideRow("未挂小队", 77),
    sideRow("未归属项目", 12),
  ]);
  const projects = sideGroup("项目", [
    sideRow("teamai-web", 46, { color: "#5b8def" }),
    sideRow("teamai-cli", 28, { color: "#4caf7d" }),
    sideRow("基础设施", 17, { color: "#e0a33a" }),
  ]);
  const labels = sideGroup("标签", [
    sideRow("后端", 21, { color: "#a06be0" }),
    sideRow("前端", 12, { color: "#4c8dff" }),
    sideRow("缺陷", 8, { color: "#f2555a" }),
    sideRow("文档", 5, { color: "#7d8797" }),
  ]);
  return `<div class="sidebar">${views}${filters}${projects}${labels}</div>`;
}

function sidebarChat() {
  return `<div class="sidebar">${sideGroup("会话", [
    sideRow("私聊 · 小码", 24, { active: true }),
    sideRow("发布协调", 12),
    sideRow("线上问题排查", 8),
    sideRow("本周迭代", 31),
  ])}</div>`;
}

function topbar(title, sub, opts = {}) {
  const left = `<div class="title">${title}</div><div class="sub">${sub}</div>`;
  const search = opts.search
    ? `<div class="search">${ICONS.search.replace('width="17" height="17"', 'width="14" height="14"')}<span>${opts.search}</span></div>`
    : "";
  const layouts = opts.layouts
    ? `<div class="layouts">${["看板", "列表", "表格", "甘特", "泳道"]
        .map(
          (l) =>
            `<span class="btn compact ${l === "看板" ? "active" : ""}">${l}</span>`
        )
        .join("")}</div>`
    : "";
  const extra = opts.extra || "";
  return `<div class="topbar">${left}${search}<div class="spacer"></div>${layouts}${extra}<span class="btn ghost">筛选</span><span class="btn primary">新建任务</span></div>`;
}

// ---------------------------------------------------------------- 看板

const COLUMNS = [
  {
    name: "待办",
    color: "#8b8f96",
    cards: [
      {
        key: "MAIN-118",
        title: "登录超时重试加上指数退避",
        prio: "高",
        prioColor: "var(--warn)",
        who: "小王",
        time: "2 小时前",
        flags: [[chip("截止 12-28", "gray")]],
      },
      {
        key: "WEB-42",
        title: "看板列宽支持拖拽调整",
        prio: "中",
        prioColor: "var(--accent)",
        who: "未指派",
        time: "昨天",
        flags: [[chip("前端", "accent")]],
      },
    ],
  },
  {
    name: "排队",
    color: "#5b8def",
    cards: [
      {
        key: "MAIN-121",
        title: "MCP 补齐 teamai_issue_clone 工具",
        prio: "高",
        prioColor: "var(--warn)",
        who: "小码",
        bot: true,
        time: "12 分钟前",
        flags: [chip("后端", "accent"), chip("截止 12-29", "gray")],
      },
      {
        key: "WEB-45",
        title: "用量页按任务聚合 token 成本",
        prio: "中",
        prioColor: "var(--accent)",
        who: "小码",
        bot: true,
        time: "20 分钟前",
        flags: [chip("前端", "accent")],
      },
    ],
  },
  {
    name: "执行中",
    color: "#e0a33a",
    cards: [
      {
        key: "MAIN-115",
        title: "Autopilot 触发历史展示",
        prio: "高",
        prioColor: "var(--warn)",
        who: "小码",
        bot: true,
        time: "刚刚",
        flags: [chip("运行中", "accent")],
        selected: true,
      },
      {
        key: "WEB-38",
        title: "1:1 私聊隐藏任务不进看板",
        prio: "中",
        prioColor: "var(--accent)",
        who: "小码",
        bot: true,
        time: "3 分钟前",
        flags: [chip("运行中", "accent")],
      },
    ],
  },
  {
    name: "待评审",
    color: "#a06be0",
    cards: [
      {
        key: "MAIN-109",
        title: "保存视图乐观锁冲突提示",
        prio: "中",
        prioColor: "var(--accent)",
        who: "小码",
        bot: true,
        time: "1 小时前",
        flags: [chip("待确认", "warn"), chip("逾期 12-20", "danger")],
      },
    ],
  },
  {
    name: "已完成",
    color: "#4caf7d",
    cards: [
      {
        key: "CLI-12",
        title: "CLI 支持 --server 远程模式",
        prio: "低",
        prioColor: "var(--text-3)",
        who: "小王",
        time: "昨天",
        flags: [chip("已完成", "ok")],
      },
    ],
  },
  { name: "已取消", color: "#6b6f76", cards: [] },
];

function cardHtml(c) {
  const flags = Array.isArray(c.flags) ? c.flags : [c.flags];
  return `<div class="card ${c.selected ? "selected" : ""}">
    <div class="card-top">
      <span style="color:${c.prioColor}">${ICONS.flag}</span>
      <span class="key">${c.key}</span>
      <span class="spacer"></span><span>${c.prio}</span>
    </div>
    <div class="card-title">${c.title}</div>
    <div class="card-foot">${avatar(c.who, c.bot)}<span class="spacer"></span><span>${c.time}</span></div>
    ${flags.length ? `<div class="chips">${flags.join("")}</div>` : ""}
  </div>`;
}

function boardHtml() {
  const cols = COLUMNS.map((col) => {
    const body = col.cards.length
      ? col.cards.map(cardHtml).join("")
      : `<div class="empty">拖到这里</div>`;
    return `<div class="column">
      <div class="column-head">
        <span class="dot" style="background:${col.color}"></span>
        <span class="name">${col.name}</span><span class="count">${col.cards.length}</span>
      </div>
      <div class="column-body">${body}</div>
    </div>`;
  }).join("");
  return `<div class="board">${cols}</div>`;
}

// ---------------------------------------------------------------- 详情面板

function detailHtml(tab = "日志") {
  const tabs = ["详情", "评论", "运行日志"]
    .map(
      (t) =>
        `<span class="tab ${t === tab ? "active" : ""}">${t}</span>`
    )
    .join("");
  const head = `<div class="detail-head">
    <div class="kicker">
      <span style="color:var(--warn)">${ICONS.flagD}</span>
      <span class="key">MAIN-115</span>
      ${chip("执行中", "warn")}${chip("高", "warn")}
    </div>
    <div class="detail-title">Autopilot 触发历史展示</div>
    <div class="detail-body">Autopilot 每次触发都要能回看：触发方式、生成的任务、派发详情与失败原因都要留在历史里，方便复盘为什么没有按预期创建任务。</div>
    <dl class="meta">
      <dt>负责人</dt><dd>小码（智能体）</dd>
      <dt>项目</dt><dd>teamai-web</dd>
      <dt>截止</dt><dd>2026-12-30</dd>
      <dt>预估</dt><dd>5 点</dd>
    </dl>
    <div class="tabs">${tabs}</div>
  </div>`;

  let body;
  if (tab === "运行日志") {
    const lines = [
      ["t", "09:41:02", "text", "读取任务上下文：项目说明、仓库地址与 3 篇项目文档"],
      ["t", "09:41:03", "tool", "list_issues --project teamai-web --status open"],
      ["t", "09:41:05", "think", "先查历史记录里有没有重复的触发，避免重复建任务"],
      ["t", "09:41:09", "tool", "read_file crates/teamai-service/src/autopilot.rs"],
      ["t", "09:41:14", "perm", "请求写权限：crates/teamai-app/src/views.rs（已批准）"],
      ["t", "09:41:18", "tool", "apply_patch +42 −6"],
      ["t", "09:41:22", "text", "补齐触发历史表格：触发方式、结果、生成任务、派发详情"],
      ["t", "09:41:25", "use", "tokens 12.4k · $0.031 · 运行 23s"],
      ["t", "09:41:26", "text", "改完了，跑一遍测试确认没有回归"],
    ];
    body = `<div class="log">${lines
      .map(
        ([, t, kind, text]) =>
          `<div><span class="t">${t}</span><span class="k ${kind}">${kind}</span>${text}</div>`
      )
      .join("")}</div>`;
  } else if (tab === "评论") {
    body = `<div class="chat-msgs" style="padding:12px 16px">
      <div class="comment">
        ${avatar("小码", true)}
        <div class="c-body">
          <div class="c-head"><span class="who">小码</span><span>18 分钟前</span></div>
          <div class="c-text">历史表已经补上，顺手把失败原因也列进去了。要我顺手补 CLI 的 <code>autopilot history</code> 吗？</div>
        </div>
      </div>
      <div class="comment">
        ${avatar("我")}
        <div class="c-body">
          <div class="c-head"><span class="who">我</span><span>15 分钟前</span></div>
          <div class="c-text mine">好，CLI 也补上，注意和 MCP 的返回字段对齐。</div>
        </div>
      </div>
      <div class="comment">
        ${avatar("小码", true)}
        <div class="c-body">
          <div class="c-head"><span class="who">小码</span><span>12 分钟前</span></div>
          <div class="c-text">已经提交，等评审。</div>
        </div>
      </div>
    </div>`;
  } else {
    body = `<div class="chat-msgs" style="padding:12px 16px">
      <div class="detail-body">关联任务：MAIN-109（保存视图乐观锁冲突提示）<br />子任务：MAIN-121（MCP 补齐 teamai_issue_clone 工具）· 阶段 2<br />阻塞关系：被 MAIN-121 阻塞</div>
      <div class="chips" style="margin-top:12px">${chip("后端", "accent")}${chip("Autopilot", "ok")}${chip("优先级 高", "warn")}</div>
    </div>`;
  }

  const composer = `<div class="composer">
    <div class="box">写评论，@智能体 可以直接把活派给它…</div>
    <div style="display:flex;gap:8px;align-items:center"><span class="btn primary">发送</span><span class="btn ghost">派给 小码</span><span class="btn ghost">取消运行</span></div>
  </div>`;

  return `<div class="detail">${head}${body}${composer}</div>`;
}

// ---------------------------------------------------------------- 聊天

function chatHtml() {
  const msgs = [
    {
      who: "我",
      mine: true,
      time: "10:02",
      text: "线上有一批登录超时的反馈，@小码 你先看下日志里的重试逻辑。",
    },
    {
      who: "小码",
      time: "10:03",
      text: "看到 <code>auth.rs:212</code> 的重试是固定间隔，没有退避，并发上来会互相打。我准备改成指数退避 + 抖动，先开个任务跟踪。",
    },
    {
      who: "我",
      mine: true,
      time: "10:05",
      text: "开吧，优先级高，截止这周五。",
    },
    {
      who: "小码",
      time: "10:07",
      text: "任务已创建 <code>MAIN-118</code>，我领了，跑完把结果发回来。",
    },
  ]
    .map(
      (m) => `<div class="msg">
        ${avatar(m.who, m.who === "小码")}
        <div class="m-body">
          <div class="m-head"><span class="who">${m.who}</span><span>${m.time}</span></div>
          <div class="m-text ${m.mine ? "mine" : ""}">${m.text}</div>
        </div>
      </div>`
    )
    .join("");
  return `<div class="chat-wrap">
    <div class="chat-thread">
      <span class="t">私聊 · 小码</span>
      <span class="sub" style="font-size:11px;color:var(--text-3)">与团队和智能体的对话</span>
      <span class="spacer"></span>
      <span class="btn ghost">私聊 智能体</span>
      <span class="btn ghost">停止回复</span>
    </div>
    <div class="chat-msgs">${msgs}</div>
    <div class="composer">
      <div class="box">发消息给团队，或 @智能体 直接派活…</div>
      <div style="display:flex;gap:8px"><span class="btn primary">发送</span></div>
    </div>
  </div>`;
}

// ---------------------------------------------------------------- 智能体

const AGENTS = [
  ["小码", "claude-code", "claude-sonnet-4.6", "并发 2", true],
  ["阿审", "codex", "gpt-5-codex", "并发 1", true],
  ["小测", "cursor-agent", "cursor-composer", "并发 1", false],
];

function agentsHtml() {
  const cards = AGENTS.map(
    ([name, provider, model, conc, on]) => `<div class="agent">
      <div class="a-head">${avatar(name, true)}<span class="a-name">${name}</span>
        <span class="spacer"></span>${chip(on ? "启用" : "停用", on ? "ok" : "gray")}
      </div>
      <div class="a-line"><span class="k">Provider</span>${provider}</div>
      <div class="a-line"><span class="k">模型</span>${model}</div>
      <div class="a-line"><span class="k">Thinking</span>medium</div>
      <div class="a-line"><span class="k">${conc}</span><span class="spacer"></span>${chip("本机 runtime", "accent")}</div>
    </div>`
  ).join("");

  const providers = [
    ["claude-code", "ACP 适配器", "claude-sonnet-4.6 · claude-opus-4.1"],
    ["codex", "ACP 适配器", "gpt-5-codex · gpt-5-codex-mini"],
    ["cursor-agent", "ACP 适配器", "cursor-composer · cursor-sonnet"],
    ["deepseek-harness", "原生 ACP", "deepseek-v3.2 · deepseek-r1"],
    ["openclaw", "ACP 适配器", "—"],
  ]
    .map(
      ([name, proto, models]) =>
        `<tr><td>${name}</td><td class="mono">${proto}</td><td class="mono">${models}</td></tr>`
    )
    .join("");

  return `<div class="page">
    <div class="panel">
      <div class="panel-head">智能体<span class="sub">3 个智能体 · 31 个内置 Provider 预设</span></div>
      <div class="grid">${cards}</div>
    </div>
    <div class="panel" style="flex:1;min-height:0">
      <div class="panel-head">Provider 目录<span class="sub">本机探测状态 · 模型目录</span></div>
      <table>
        <thead><tr><th>名称</th><th>协议</th><th>可用模型</th></tr></thead>
        <tbody>${providers}</tbody>
      </table>
    </div>
  </div>`;
}

// ---------------------------------------------------------------- 设置

function settingsHtml() {
  const rows = [
    ["工作区", "teamai-web · 二队", "切换 / 新建 / 编辑"],
    ["运行时", "本机 · 已探测 12 个 CLI", "重新探测"],
    ["团队成员", "6 位成员 · 2 个智能体", "角色与邀请"],
    ["项目与文档", "3 个项目 · 9 篇文档", "仓库同步 / 访问白名单"],
    ["集成与渠道", "4 个集成 · 5 个渠道", "飞书 / 钉钉 / 企微 / Slack"],
    ["用量", "本月 218.4k tokens · $6.42", "按智能体 / 按任务"],
    ["审计事件", "最近 20 条", "按类型筛选"],
  ]
    .map(
      ([k, v, hint]) =>
        `<tr><td>${k}</td><td>${v}</td><td class="mono">${hint}</td></tr>`
    )
    .join("");
  return `<div class="page">
    <div class="panel" style="flex:1;min-height:0">
      <div class="panel-head">设置<span class="sub">工作区、运行时与偏好</span></div>
      <table><tbody>${rows}</tbody></table>
    </div>
  </div>`;
}

// ---------------------------------------------------------------- 终端

function cliHtml() {
  const lines = [
    `<div><span class="p">$</span> teamai issue new "登录超时重试加上指数退避" <span class="c">--priority</span> high <span class="c">--due</span> 2026-12-28 <span class="c">--label</span> 后端</div>`,
    `<div class="d">已创建 MAIN-118（负责人 小王，项目 teamai-web）</div>`,
    `<div><span class="p">$</span> teamai agent new 小码 <span class="c">--provider</span> claude-code <span class="c">--model</span> claude-sonnet-4.6 <span class="c">--thinking</span> high</div>`,
    `<div class="d">已创建智能体 小码（provider claude-code，模型 claude-sonnet-4.6）</div>`,
    `<div><span class="p">$</span> teamai issue assign MAIN-118 小码 && teamai issue move MAIN-118 in_progress</div>`,
    `<div class="d">已派发给智能体 小码，ACP 会话已建立（worktree .teamai/worktrees/main-118）</div>`,
    `<div><span class="p">$</span> teamai logs MAIN-118</div>`,
    `<div class="d">09:41:03 tool list_issues --project teamai-web --status open</div>`,
    `<div class="d">09:41:14 perm 请求写权限 crates/teamai-service/src/auth.rs（已批准）</div>`,
    `<div class="d">09:41:22 tool apply_patch +42 −6</div>`,
    `<div class="w">09:41:25 use tokens 12.4k · $0.031 · 运行 23s</div>`,
    `<div><span class="p">$</span> teamai issue show MAIN-118</div>`,
    `<div class="d">状态 执行中 · 负责人 小码 · 截止 2026-12-28 · 预估 5</div>`,
    `<div class="d">最近运行 #42：成功（23s）· tokens 12.4k · $0.031</div>`,
    `<div><span class="p">$</span> teamai issue ls --project MAIN --status open --limit 3</div>`,
    `<div class="d">MAIN-118  登录超时重试加上指数退避   高  小王  截止 2026-12-28</div>`,
    `<div class="d">MAIN-121  MCP 补齐 teamai_issue_clone  高  小码  截止 2026-12-29</div>`,
    `<div class="d">MAIN-115  Autopilot 触发历史展示     高  小码  截止 2026-12-30</div>`,
    `<div><span class="p">$</span> teamai issue comment MAIN-118 "@小码 退避加上抖动，抖动上限 200ms"</div>`,
    `<div class="d">已添加评论，并派发给智能体 小码（进入追加队列）</div>`,
    `<div><span class="p">$</span> teamai logs MAIN-118 --kind tool,perm</div>`,
    `<div class="d">09:41:09 tool read_file crates/teamai-service/src/auth.rs</div>`,
    `<div class="d">09:41:14 perm 请求写权限 crates/teamai-service/src/auth.rs（已批准）</div>`,
    `<div><span class="p">$</span> teamai agent ls --enabled</div>`,
    `<div class="d">小码  claude-code  claude-sonnet-4.6  并发 2  本机</div>`,
    `<div class="d">阿审  codex        gpt-5-codex        并发 1  本机</div>`,
    `<div><span class="p">$</span> teamai provider models claude-code</div>`,
    `<div class="d">claude-sonnet-4.6（默认） · claude-opus-4.1 · claude-haiku-4.5</div>`,
    `<div><span class="p">$</span> teamai autopilot ls --enabled</div>`,
    `<div class="d">每日巡检  cron 0 9 * * *  上次成功，生成 3 个任务</div>`,
    `<div><span class="p">$</span> teamai search 退避 --kind issues,comments</div>`,
    `<div class="d">任务 2 条 · 评论 3 条 · 共 5 条</div>`,
    `<div><span class="p">$</span> teamai inbox --count</div>`,
    `<div class="w">未读 3（逾期提醒 1 · 评审待确认 1 · 子任务完成 1）</div>`,
    `<div><span class="p">$</span> <span style="opacity:.7">▌</span></div>`,
  ];
  return `<div class="term">${lines.join("")}</div>`;
}

// ---------------------------------------------------------------- 组装

const SCREENS = {
  board: () => {
    const app = document.getElementById("app");
    app.innerHTML = `${rail("board", 3, 1)}
      ${sidebarBoard()}
      <div class="main">${topbar("看板", "128 个任务", { search: "搜索任务、评论、成员…", layouts: true })}${boardHtml()}</div>
      ${detailHtml("运行日志")}`;
  },
  detail: () => {
    const app = document.getElementById("app");
    app.innerHTML = `${rail("board", 3, 1)}
      ${sidebarBoard()}
      <div class="main">${topbar("看板", "128 个任务", { search: "搜索任务、评论、成员…", layouts: true })}${boardHtml()}</div>
      ${detailHtml("评论")}`;
  },
  chat: () => {
    const app = document.getElementById("app");
    app.innerHTML = `${rail("chat", 3, 1)}
      ${sidebarChat()}
      <div class="main">${topbar("聊天", "与团队和智能体的对话")}${chatHtml()}</div>`;
  },
  agents: () => {
    const app = document.getElementById("app");
    app.innerHTML = `${rail("bot", 3, 1)}
      <div class="main" style="margin-left:0">${topbar("智能体", "3 个智能体")}${agentsHtml()}</div>`;
  },
  settings: () => {
    const app = document.getElementById("app");
    app.innerHTML = `${rail("settings", 3, 1)}
      <div class="main">${topbar("设置", "工作区、运行时与偏好")}${settingsHtml()}</div>`;
  },
  cli: () => {
    const app = document.getElementById("app");
    app.innerHTML = `<div class="main" style="width:100%">${cliHtml()}</div>`;
  },
};

// 主题：默认浅色（对应应用里的浅色主题），?theme=dark 可切深色。
const params = new URLSearchParams(location.search);
const theme = params.get("theme") || "light";
if (theme === "light") {
  document.body.classList.add("light");
}

const name = params.get("s") || "board";
(SCREENS[name] || SCREENS.board)();
