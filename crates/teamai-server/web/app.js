// TeamAI Web 工作台。
//
// 纯原生 ES 模块 + DOM API，无构建步骤；业务数据全部走 /api，令牌保存在 localStorage。
// 所有用户内容都通过 textContent / createTextNode 写入，避免把任务、评论或文档正文当 HTML。

const TOKEN_KEY = "teamai.token";
const THEME_KEY = "teamai.theme";
const PROJECT_KEY = "teamai.project";
const DOC_PROJECT_KEY = "teamai.doc-project";
const TASK_MODE_KEY = "teamai.task-mode";
const VIEWS = new Set(["tasks", "inbox", "docs", "workspace"]);
const VIEW_ORDER = ["tasks", "inbox", "docs", "workspace"];

const PRIORITIES = [
  { value: "none", label: "无优先级" },
  { value: "low", label: "低" },
  { value: "medium", label: "中" },
  { value: "high", label: "高" },
  { value: "urgent", label: "紧急" },
];
const ROLE_LABELS = { owner: "所有者", admin: "管理员", member: "成员", viewer: "只读" };
const INBOX_KIND_LABELS = {
  assigned: "指派",
  mentioned: "提及",
  review_requested: "待评审",
  run_finished: "运行完成",
  permission_needed: "权限请求",
  autopilot_fired: "Autopilot",
  overdue: "逾期",
  children_done: "子任务完成",
  subscribed: "订阅更新",
};

const S = {
  token: "",
  me: null,
  workspace: null,
  workspaceSlug: "",
  states: [],
  members: [],
  projects: [],
  labels: [],
  repo: "",
  issueCount: 0,
  openIssues: 0,
  agentCount: 0,
  membersCount: 0,
  usage: { total_tokens: 0, cost_usd: 0 },
  view: "tasks",
  loading: { tasks: false, inbox: false, docs: false, workspace: false },
  errors: { tasks: "", inbox: "", docs: "", workspace: "" },
  issueTotal: 0,
  issues: [],
  taskStates: [],
  taskMode: localStorage.getItem(TASK_MODE_KEY) === "list" ? "list" : "board",
  filters: {
    project: localStorage.getItem(PROJECT_KEY) || "",
    search: "",
  },
  activeIssueId: null,
  activeIssue: null,
  issueStates: [],
  issueComments: [],
  issueError: "",
  inboxItems: [],
  inboxFilter: "all",
  unreadCount: 0,
  docsProject: localStorage.getItem(DOC_PROJECT_KEY) || "",
  docs: [],
  activeDocId: null,
  docTab: "body",
  revisions: [],
  docComments: [],
  docReplyTo: null,
  docDetailLoading: false,
  ws: null,
  wsRetry: null,
  liveTimer: null,
  focusSearch: false,
};

class ApiError extends Error {
  constructor(message, status) {
    super(message);
    this.name = "ApiError";
    this.status = status;
  }
}

const $ = (selector, root = document) => root.querySelector(selector);
const $$ = (selector, root = document) => Array.from(root.querySelectorAll(selector));

function el(tag, attrs = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs || {})) {
    if (value === null || value === undefined || value === false) continue;
    if (key === "class") node.className = value;
    else if (key === "text") node.textContent = value;
    else if (key === "style") node.style.cssText = value;
    else if (key === "dataset") Object.assign(node.dataset, value);
    else if (key.startsWith("on") && typeof value === "function") {
      node.addEventListener(key.slice(2).toLowerCase(), value);
    } else if (value === true) node.setAttribute(key, "");
    else node.setAttribute(key, String(value));
  }
  appendChildren(node, children);
  return node;
}

function appendChildren(node, children) {
  for (const child of children) {
    if (child === null || child === undefined || child === false) continue;
    if (Array.isArray(child)) appendChildren(node, child);
    else if (child instanceof Node) node.appendChild(child);
    else node.appendChild(document.createTextNode(String(child)));
  }
}

function pad(value) {
  return String(value).padStart(2, "0");
}

function fmtDateTime(ms) {
  if (!ms) return "—";
  const d = new Date(ms + 8 * 3_600_000);
  return `${d.getUTCFullYear()}-${pad(d.getUTCMonth() + 1)}-${pad(d.getUTCDate())} ${pad(d.getUTCHours())}:${pad(d.getUTCMinutes())}`;
}

function fmtDateOnly(ms) {
  if (!ms) return "—";
  const d = new Date(ms);
  return `${d.getUTCFullYear()}-${pad(d.getUTCMonth() + 1)}-${pad(d.getUTCDate())}`;
}

function fmtRelative(ms) {
  if (!ms) return "—";
  const diff = Date.now() - ms;
  if (diff < 60_000) return "刚刚";
  if (diff < 3_600_000) return `${Math.floor(diff / 60_000)} 分钟前`;
  if (diff < 86_400_000) return `${Math.floor(diff / 3_600_000)} 小时前`;
  if (diff < 30 * 86_400_000) return `${Math.floor(diff / 86_400_000)} 天前`;
  return fmtDateOnly(ms);
}

function fmtTokens(value) {
  const n = Number(value || 0);
  if (n >= 1_000_000_000) return `${(n / 1_000_000_000).toFixed(1)}B`;
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return String(n);
}

function fmtCost(value) {
  return `$${Number(value || 0).toFixed(2)}`;
}

function initialOf(name) {
  const text = String(name || "?").trim();
  return text ? Array.from(text)[0].toUpperCase() : "?";
}

function memberById(id) {
  return S.members.find((member) => member.id === id) || null;
}

function projectById(id) {
  return S.projects.find((project) => project.id === id) || null;
}

function stateById(id) {
  return S.states.find((state) => state.id === id) || S.taskStates.find((s) => s.id === id) || null;
}

function labelById(id) {
  return S.labels.find((label) => label.id === id) || null;
}

function memberName(id) {
  if (!id) return "未指派";
  return memberById(id)?.name || "未知成员";
}

function projectName(id) {
  return projectById(id)?.name || "";
}

function issueKey(issue) {
  const project = issue?.project_id ? projectById(issue.project_id) : null;
  const number = issue?.number ?? "?";
  return project ? `${project.key}-${number}` : `#${number}`;
}

function issueTitle(issue) {
  return issue?.title || "（空标题）";
}

function labelTextList(issue) {
  return (issue?.labels || []).map((id) => labelById(id)?.name).filter(Boolean);
}

function canWrite() {
  return Boolean(S.me && S.me.role !== "viewer");
}

function canManage() {
  return Boolean(S.me && (S.me.role === "owner" || S.me.role === "admin"));
}

function canEditComment(comment) {
  return Boolean(S.me && (canManage() || comment.author === S.me.id));
}

function isIssueClosed(issue) {
  const state = stateById(issue?.state_id);
  return Boolean(state && (state.category === "done" || state.category === "cancelled"));
}

function priorityLabel(value) {
  return PRIORITIES.find((item) => item.value === value)?.label || "无优先级";
}

function roleLabel(value) {
  return ROLE_LABELS[value] || value || "成员";
}

function inboxKindLabel(value) {
  return INBOX_KIND_LABELS[value] || value || "通知";
}

function showToast(message, kind = "") {
  const node = $("#toast");
  node.textContent = message;
  node.className = `toast ${kind}`.trim();
  node.hidden = false;
  clearTimeout(showToast.timer);
  showToast.timer = setTimeout(() => {
    node.hidden = true;
  }, kind === "error" ? 5200 : 3200);
}

/* ------------------------------------------------------------ 主题与令牌 */

function currentTheme() {
  return document.documentElement.dataset.theme
    || (window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light");
}

function applyThemeLabel() {
  const label = currentTheme() === "dark" ? "浅色模式" : "深色模式";
  $$(".js-theme-label").forEach((node) => {
    node.textContent = label;
  });
}

function bootTheme() {
  const stored = localStorage.getItem(THEME_KEY);
  if (stored === "light" || stored === "dark") {
    document.documentElement.dataset.theme = stored;
  }
  applyThemeLabel();
}

function toggleTheme() {
  const next = currentTheme() === "dark" ? "light" : "dark";
  document.documentElement.dataset.theme = next;
  localStorage.setItem(THEME_KEY, next);
  applyThemeLabel();
}

function handleUnauthorized() {
  if (!S.token) return;
  resetSession();
  showGate("令牌无效或已过期，请重新输入");
}

function resetSession() {
  S.token = "";
  S.me = null;
  S.workspace = null;
  S.workspaceSlug = "";
  S.states = [];
  S.members = [];
  S.projects = [];
  S.labels = [];
  S.issues = [];
  S.taskStates = [];
  S.issueTotal = 0;
  S.activeIssueId = null;
  S.activeIssue = null;
  S.issueStates = [];
  S.issueComments = [];
  S.issueError = "";
  S.inboxItems = [];
  S.unreadCount = 0;
  S.docs = [];
  S.activeDocId = null;
  S.revisions = [];
  S.docComments = [];
  S.docReplyTo = null;
  S.docDetailLoading = false;
  S.errors = { tasks: "", inbox: "", docs: "", workspace: "" };
  disconnectWS();
  closeModal();
  closeDrawer();
  updateUnreadBadges();
}

function showGate(message = "") {
  $("#gate").hidden = false;
  $("#shell").hidden = true;
  $("#gate-error").textContent = message;
  const input = $("#token-input");
  if (input) setTimeout(() => input.focus(), 0);
}

function showShell() {
  $("#gate").hidden = true;
  $("#shell").hidden = false;
  updateMe();
}

function updateMe() {
  if (!S.me) return;
  $("#me-name").textContent = S.me.name;
  $("#me-role").textContent = S.me.kind === "agent" ? "智能体" : roleLabel(S.me.role);
  $("#me-avatar").textContent = initialOf(S.me.name);
  $("#me-avatar").title = S.me.name;
  $("#workspace-name").textContent = S.workspace?.name || "工作区";
}

function updateUnreadBadges() {
  const count = Number(S.unreadCount || 0);
  $$(".js-inbox-badge").forEach((node) => {
    node.hidden = count <= 0;
    node.textContent = count > 99 ? "99+" : String(count);
  });
}

function setUnreadCount(value) {
  S.unreadCount = Number(value || 0);
  updateUnreadBadges();
}

/* ------------------------------------------------------------ HTTP 与实时 */

async function request(path, options = {}) {
  if (!S.token) throw new ApiError("尚未输入访问令牌", 0);
  const method = options.method || "GET";
  const headers = {
    Accept: "application/json",
    Authorization: `Bearer ${S.token}`,
    ...(options.headers || {}),
  };
  const init = { method, headers };
  if (options.body !== undefined) {
    headers["Content-Type"] = "application/json";
    init.body = JSON.stringify(options.body);
  }
  let res;
  try {
    res = await fetch(`/api${path}`, init);
  } catch (error) {
    throw new ApiError("无法连接服务端，请检查网络或稍后再试", 0);
  }
  if (res.status === 401) {
    handleUnauthorized();
    throw new ApiError("令牌无效或已过期", 401);
  }
  if (!res.ok) {
    let message = res.statusText || "请求失败";
    try {
      const text = await res.text();
      if (text) {
        try {
          const data = JSON.parse(text);
          message = data.error || data.message || message;
        } catch {
          message = text.trim() || message;
        }
      }
    } catch {
      // 忽略读取错误体失败，保留状态码默认文案。
    }
    throw new ApiError(message, res.status);
  }
  if (res.status === 204) return { data: null, headers: res.headers };
  const text = await res.text();
  let data = null;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      throw new ApiError("服务端返回了无法解析的数据", res.status);
    }
  }
  return { data, headers: res.headers };
}

async function api(path, options = {}) {
  const result = await request(path, options);
  return result.data;
}

function connectSocket() {
  disconnectWS();
  if (!S.token) return;
  const protocol = location.protocol === "https:" ? "wss:" : "ws:";
  try {
    const socket = new WebSocket(`${protocol}//${location.host}/ws?token=${encodeURIComponent(S.token)}`);
    S.ws = socket;
    socket.onmessage = () => scheduleLiveRefresh();
    socket.onclose = () => {
      if (S.ws === socket) S.ws = null;
      if (S.token) {
        S.wsRetry = setTimeout(connectSocket, 4000);
      }
    };
    socket.onerror = () => {
      try { socket.close(); } catch { /* ignore */ }
    };
  } catch {
    if (S.token) S.wsRetry = setTimeout(connectSocket, 4000);
  }
}

function disconnectWS() {
  clearTimeout(S.wsRetry);
  S.wsRetry = null;
  clearTimeout(S.liveTimer);
  S.liveTimer = null;
  if (S.ws) {
    const socket = S.ws;
    S.ws = null;
    try { socket.close(); } catch { /* ignore */ }
  }
}

function hasOpenOverlay() {
  return Boolean($("#modal-root").children.length || $("#drawer-root").children.length);
}

function isEditing() {
  const active = document.activeElement;
  return Boolean(
    active && (
      active.tagName === "INPUT"
      || active.tagName === "TEXTAREA"
      || active.tagName === "SELECT"
      || active.isContentEditable
    ),
  );
}

function scheduleLiveRefresh() {
  clearTimeout(S.liveTimer);
  S.liveTimer = setTimeout(async () => {
    if (!S.token) return;
    try {
      await loadUnread();
    } catch {
      return;
    }
    if (hasOpenOverlay() || isEditing()) return;
    try {
      await loadViewData(S.view);
      if (S.view && !hasOpenOverlay() && !isEditing()) renderKeepingScroll();
    } catch {
      // 实时刷新失败不打断当前操作，下一次用户动作会重新拉取。
    }
  }, 700);
}

/* ------------------------------------------------------------ 路由与壳层 */

function normalizeView(raw) {
  return VIEWS.has(raw) ? raw : "tasks";
}

function navigate(view) {
  const target = normalizeView(view);
  if (location.hash === `#${target}`) {
    activateView(target);
  } else {
    location.hash = target;
  }
}

function focusTaskSearch() {
  S.focusSearch = true;
  if (S.view !== "tasks") {
    navigate("tasks");
    return;
  }
  const input = document.querySelector('.search-box input[name="q"]');
  if (input) {
    input.focus();
    input.select();
    S.focusSearch = false;
  }
}

function openIssueComposer() {
  openNewIssueModal(S.filters.project || "").catch((error) => {
    if (error?.status !== 401) showToast(error?.message || "打开新建任务失败", "error");
  });
}

function activateView(view = normalizeView(location.hash.slice(1))) {
  const target = normalizeView(view);
  S.view = target;
  syncNav();
  if (target === "tasks") {
    setHeader("任务", "加载中…");
  } else if (target === "inbox") {
    setHeader("收件箱", "加载中…");
  } else if (target === "docs") {
    setHeader("文档", "加载中…");
  } else {
    setHeader("工作区", "加载中…");
  }
  refreshView(target);
}

function syncNav() {
  $$("[data-view]").forEach((node) => {
    const active = node.dataset.view === S.view;
    node.classList.toggle("active", active);
    if (active) node.setAttribute("aria-current", "page");
    else node.removeAttribute("aria-current");
  });
}

function setHeader(title, subtitle = "") {
  $("#page-title").textContent = title;
  $("#page-subtitle").textContent = subtitle;
}

async function refreshView(view = S.view, options = {}) {
  const silent = Boolean(options.silent);
  if (silent) {
    try {
      await loadViewData(view);
      if (S.view === view && !hasOpenOverlay() && !isEditing()) renderKeepingScroll();
    } catch (error) {
      if (error.status !== 401) showToast(error.message || "加载失败", "error");
    }
    return;
  }
  S.loading[view] = true;
  S.errors[view] = "";
  if (S.view === view) renderCurrentView();
  try {
    await loadViewData(view);
  } catch (error) {
    if (error.status !== 401) {
      S.errors[view] = error.message || "加载失败";
    }
  } finally {
    S.loading[view] = false;
    if (S.view === view) renderCurrentView();
  }
}

async function loadViewData(view) {
  if (view === "tasks") return loadTasks();
  if (view === "inbox") return loadInboxData();
  if (view === "docs") return loadDocsView();
  if (view === "workspace") return refreshBootstrap();
}

function renderCurrentView() {
  const root = $("#view");
  if (!S.me) return;
  if (S.view === "tasks") renderTasksView(root);
  else if (S.view === "inbox") renderInboxView(root);
  else if (S.view === "docs") renderDocsView(root);
  else if (S.view === "workspace") renderWorkspaceView(root);
}

function renderKeepingScroll() {
  const root = $("#view");
  const top = root.scrollTop;
  renderCurrentView();
  root.scrollTop = top;
}

async function refreshBootstrap() {
  const [workspaceData, projects, labels] = await Promise.all([
    api("/workspace"),
    api("/projects"),
    api("/labels"),
  ]);
  S.workspace = workspaceData.workspace || null;
  S.workspaceSlug = S.workspace?.slug || "";
  S.me = workspaceData.me || null;
  S.states = workspaceData.states || [];
  S.members = workspaceData.members || [];
  S.repo = workspaceData.repo || "";
  S.issueCount = Number(workspaceData.issue_count || 0);
  S.openIssues = Number(workspaceData.open_issues || 0);
  S.agentCount = Number(workspaceData.agent_count || 0);
  S.membersCount = S.members.length;
  S.usage = workspaceData.usage || { total_tokens: 0, cost_usd: 0 };
  S.projects = Array.isArray(projects) ? projects : [];
  S.labels = Array.isArray(labels) ? labels : [];
  if (S.filters.project && !S.projects.some((p) => p.id === S.filters.project)) {
    S.filters.project = "";
    localStorage.removeItem(PROJECT_KEY);
  }
  if (!S.projects.some((p) => p.id === S.docsProject)) {
    S.docsProject = S.projects[0]?.id || "";
    if (S.docsProject) localStorage.setItem(DOC_PROJECT_KEY, S.docsProject);
    else localStorage.removeItem(DOC_PROJECT_KEY);
  }
  updateMe();
}

/* ------------------------------------------------------------ 任务 */

async function loadTasks() {
  const params = new URLSearchParams({
    limit: "200",
    sort: S.taskMode === "list" ? "updated" : "board",
  });
  if (S.filters.project) params.set("project", S.filters.project);
  if (S.filters.search) params.set("search", S.filters.search);
  const tasksRequest = request(`/issues?${params.toString()}`);
  const workflowRequest = S.filters.project
    ? api(`/projects/${encodeURIComponent(S.filters.project)}/workflow`).catch(() => null)
    : Promise.resolve(null);
  const [taskResult, workflow] = await Promise.all([tasksRequest, workflowRequest]);
  S.issues = Array.isArray(taskResult.data) ? taskResult.data : [];
  const totalHeader = taskResult.headers.get("X-Total-Count");
  S.issueTotal = Number(totalHeader || S.issues.length || 0);
  S.taskStates = workflow?.states?.length ? workflow.states : S.states;
  S.errors.tasks = "";
}

function issueCard(issue, states) {
  const stateIndex = states.findIndex((state) => state.id === issue.state_id);
  const closed = isIssueClosed(issue);
  const overdue = Boolean(issue.due_at && !closed && issue.due_at < Date.now());
  const assignee = issue.assignee ? memberById(issue.assignee) : null;
  const labels = labelTextList(issue);
  const meta = el("div", { class: "issue-card-meta" });
  if (assignee) {
    meta.appendChild(el("span", { class: "row", style: "gap:4px;" },
      avatarEl(assignee.name, assignee.kind === "agent", true),
      el("span", { text: assignee.name }),
    ));
  } else {
    meta.appendChild(el("span", { text: "未指派" }));
  }
  if (issue.due_at) {
    meta.appendChild(el("span", {
      class: overdue ? "due-overdue" : "",
      text: `${overdue ? "逾期 " : ""}${fmtDateOnly(issue.due_at)}`,
    }));
  }
  if (issue.priority && issue.priority !== "none") {
    meta.appendChild(el("span", {
      class: `priority priority-${issue.priority}`,
      text: priorityLabel(issue.priority),
    }));
  }
  for (const label of labels.slice(0, 2)) {
    meta.appendChild(el("span", { class: "chip", text: label }));
  }
  const canPrev = stateIndex > 0;
  const canNext = stateIndex >= 0 && stateIndex < states.length - 1;
  const moveGroup = el("div", { class: "move-group" },
    el("button", {
      class: "move-btn",
      type: "button",
      title: "移到上一列",
      "aria-label": "移到上一列",
      disabled: !canPrev,
      dataset: { move: "-1", issueId: issue.id },
    }, "‹"),
    el("button", {
      class: "move-btn",
      type: "button",
      title: "移到下一列",
      "aria-label": "移到下一列",
      disabled: !canNext,
      dataset: { move: "1", issueId: issue.id },
    }, "›"),
  );
  return el("article", {
    class: "issue-card",
    tabindex: "0",
    role: "button",
    "data-issue": issue.id,
    "aria-label": `打开任务 ${issueKey(issue)} ${issueTitle(issue)}`,
  },
  el("div", { class: "issue-card-top" },
    el("span", { class: "issue-key", text: issueKey(issue) }),
  ),
  el("div", { class: "issue-card-title", text: issueTitle(issue) }),
  meta,
  canWrite() ? el("div", { class: "issue-card-actions" },
    el("span", { class: "subtle", style: "font-size:11px;", text: stateById(issue.state_id)?.name || "" }),
    moveGroup,
  ) : null);
}

function avatarEl(name, isAgent = false, small = false) {
  return el("span", {
    class: `avatar${small ? " small" : ""}${isAgent ? " agent" : ""}`,
    title: name,
    "aria-hidden": "true",
    text: initialOf(name),
  });
}

function renderTasksView(root) {
  root.replaceChildren();
  const project = projectById(S.filters.project);
  const subtitle = S.loading.tasks
    ? "加载中…"
    : `${project ? project.name : "全部项目"} · ${S.issueTotal} 个任务${S.filters.search ? ` · 搜索「${S.filters.search}」` : ""}`;
  setHeader("任务", subtitle);

  const projectSelect = el("select", {
    "aria-label": "按项目筛选",
    "data-filter-project": "1",
  },
  el("option", { value: "", text: "全部项目" }),
  S.projects.map((item) => el("option", { value: item.id, text: `${item.key} · ${item.name}` })));
  projectSelect.value = S.filters.project;

  const searchInput = el("input", {
    type: "search",
    name: "q",
    value: S.filters.search,
    placeholder: "搜索任务标题或正文…",
    "aria-label": "搜索任务",
  });
  const searchForm = el("form", { class: "search-box", role: "search" }, searchInput);
  searchForm.addEventListener("submit", (event) => {
    event.preventDefault();
    S.filters.search = searchInput.value.trim();
    refreshView("tasks");
  });

  const mode = el("div", { class: "segmented", role: "group", "aria-label": "任务视图" },
    el("button", {
      type: "button",
      class: S.taskMode === "board" ? "active" : "",
      dataset: { action: "task-mode", mode: "board" },
      text: "看板",
    }),
    el("button", {
      type: "button",
      class: S.taskMode === "list" ? "active" : "",
      dataset: { action: "task-mode", mode: "list" },
      text: "列表",
    }),
  );

  const toolbar = el("div", { class: "toolbar" }, projectSelect, searchForm, mode);
  if (S.filters.search || S.filters.project) {
    toolbar.appendChild(el("button", {
      class: "btn ghost small",
      type: "button",
      "data-action": "clear-task-filters",
      text: "清除筛选",
    }));
  }
  root.appendChild(toolbar);
  if (S.focusSearch) {
    S.focusSearch = false;
    requestAnimationFrame(() => {
      if (searchInput.isConnected) {
        searchInput.focus();
        searchInput.select();
      }
    });
  }

  if (S.loading.tasks) {
    root.appendChild(renderLoading("加载任务中…"));
    return;
  }
  if (S.errors.tasks) {
    root.appendChild(renderError(S.errors.tasks, "tasks"));
    return;
  }
  if (!S.issues.length) {
    const searching = Boolean(S.filters.search);
    root.appendChild(el("div", { class: "empty-state" },
      el("strong", { text: searching ? "没有匹配的任务" : "还没有任务" }),
      el("p", {
        text: searching
          ? `没有找到包含「${S.filters.search}」的任务，试试换一个关键词。`
          : "创建第一个任务，把它交给同事或 Agent。",
      }),
      canWrite() ? el("button", {
        class: "btn primary",
        type: "button",
        "data-action": "new-issue",
        dataset: { project: S.filters.project || "" },
        text: "新建任务",
      }) : null,
    ));
    return;
  }

  if (S.taskMode === "board") {
    const states = S.taskStates.length ? S.taskStates : S.states;
    const known = new Set(states.map((state) => state.id));
    const columns = states.map((state) => ({
      state,
      issues: S.issues.filter((issue) => issue.state_id === state.id),
    }));
    const unknownIssues = S.issues.filter((issue) => !known.has(issue.state_id));
    if (unknownIssues.length) {
      columns.push({
        state: { id: "", name: "其他", color: "var(--text-3)", category: "" },
        issues: unknownIssues,
      });
    }
    const board = el("div", { class: "board" },
      columns.map(({ state, issues }) => el("section", {
        class: "board-column",
        style: `--state-color:${state.color || "var(--line)"};`,
      },
      el("header", { class: "column-head" },
        el("strong", { text: state.name }),
        el("span", { class: "column-count", text: String(issues.length) }),
        state.id && canWrite() ? el("button", {
          class: "column-add",
          type: "button",
          title: `在「${state.name}」中新建任务`,
          "aria-label": `在「${state.name}」中新建任务`,
          "data-action": "new-issue",
          dataset: { state: state.id, project: S.filters.project || "" },
        }, "＋") : null,
      ),
      el("div", { class: "column-body" },
        issues.length
          ? issues.map((issue) => issueCard(issue, states))
          : el("div", { class: "column-empty", text: "暂无任务" }),
      ))));
    root.appendChild(board);
    return;
  }

  const list = el("div", { class: "task-list" },
    S.issues.map((issue) => {
      const state = stateById(issue.state_id);
      const assignee = issue.assignee ? memberById(issue.assignee) : null;
      return el("div", {
        class: "issue-row",
        "data-issue": issue.id,
        tabindex: "0",
        role: "button",
        "aria-label": `打开任务 ${issueKey(issue)} ${issueTitle(issue)}`,
      },
      el("div", { class: "issue-row-main" },
        el("div", { class: "issue-row-title", text: issueTitle(issue) }),
        el("div", { class: "issue-row-meta" },
          el("span", { class: "issue-key", text: issueKey(issue) }),
          labelTextList(issue).map((label) => el("span", { class: "chip", text: label })),
          issue.due_at ? el("span", { text: `截止 ${fmtDateOnly(issue.due_at)}` }) : null,
        ),
      ),
      el("div", { class: "issue-row-side" },
        el("span", {
          class: "state-chip",
          style: `--state-color:${state?.color || "var(--text-3)"};`,
          text: state?.name || "未知状态",
        }),
        assignee ? el("span", { class: "row", style: "gap:4px;" },
          avatarEl(assignee.name, assignee.kind === "agent", true),
          el("span", { text: assignee.name }),
        ) : el("span", { class: "muted", text: "未指派" }),
      ));
    }));
  root.appendChild(list);
}

async function findIssue(id) {
  return S.issues.find((issue) => issue.id === id) || null;
}

async function moveIssue(target) {
  const id = target.dataset.issueId;
  const direction = Number(target.dataset.move);
  const issue = S.issues.find((item) => item.id === id) || S.activeIssue;
  if (!issue) return;
  const states = S.taskStates.length ? S.taskStates : S.states;
  const index = states.findIndex((state) => state.id === issue.state_id);
  const next = index + direction;
  if (index < 0 || next < 0 || next >= states.length) return;
  target.disabled = true;
  try {
    await api(`/issues/${encodeURIComponent(id)}/move`, {
      method: "POST",
      body: { state_id: states[next].id },
    });
    if (S.activeIssueId === id) {
      await loadIssueDetail(id);
    }
    showToast(`已移到「${states[next].name}」`, "ok");
    await loadTasks();
    if (S.view === "tasks") renderKeepingScroll();
  } catch (error) {
    if (target.isConnected) target.disabled = false;
    throw error;
  }
}

/* ------------------------------------------------------------ 任务详情 */

async function fetchStatesForProject(projectId) {
  if (!projectId) return S.states;
  try {
    const workflow = await api(`/projects/${encodeURIComponent(projectId)}/workflow`);
    return workflow?.states?.length ? workflow.states : S.states;
  } catch {
    return S.states;
  }
}

function fillStateOptions(select, states, selected = "", includeDefault = true) {
  const options = [];
  if (includeDefault) options.push({ value: "", label: "默认状态" });
  for (const state of states) options.push({ value: state.id, label: state.name });
  select.replaceChildren(...options.map((option) => el("option", { value: option.value, text: option.label })));
  const validSelected = selected && states.some((state) => state.id === selected);
  if (validSelected) {
    select.value = selected;
  } else if (includeDefault) {
    select.value = "";
  } else {
    select.value = states[0]?.id || "";
  }
}

function memberOptions(selected = "") {
  const options = [el("option", { value: "", text: "未指派" })];
  for (const member of S.members) {
    const suffix = member.kind === "agent" ? " · Agent" : "";
    options.push(el("option", { value: member.id, text: `${member.name}${suffix}` }));
  }
  const select = el("select", { name: "assignee" }, options);
  select.value = selected;
  return select;
}

function projectOptions(selected = "", includeNone = true) {
  const options = [];
  if (includeNone) options.push(el("option", { value: "", text: "无项目" }));
  for (const project of S.projects) {
    options.push(el("option", { value: project.id, text: `${project.key} · ${project.name}` }));
  }
  const select = el("select", { name: "project_id" }, options);
  select.value = selected;
  return select;
}

function prioritySelect(selected = "none") {
  const select = el("select", { name: "priority" },
    PRIORITIES.map((item) => el("option", { value: item.value, text: item.label })));
  select.value = selected || "none";
  return select;
}

async function openIssue(id) {
  S.activeIssueId = id;
  S.activeIssue = null;
  S.issueStates = S.states;
  S.issueComments = [];
  S.issueError = "";
  renderIssueDrawer();
  try {
    await loadIssueDetail(id);
  } catch (error) {
    if (S.activeIssueId === id) S.issueError = error.message || "加载任务失败";
  }
  if (S.activeIssueId === id) renderIssueDrawer();
}

async function loadIssueDetail(id) {
  const [issue, comments] = await Promise.all([
    api(`/issues/${encodeURIComponent(id)}`),
    api(`/issues/${encodeURIComponent(id)}/comments?limit=200`).catch(() => []),
  ]);
  if (S.activeIssueId !== id) return;
  S.activeIssue = issue;
  S.issueComments = Array.isArray(comments) ? comments : [];
  S.issueStates = await fetchStatesForProject(issue.project_id);
  if (S.activeIssueId !== id) return;
}

function closeDrawer() {
  S.activeIssueId = null;
  S.activeIssue = null;
  S.issueStates = [];
  S.issueComments = [];
  S.issueError = "";
  const root = $("#drawer-root");
  if (root) root.replaceChildren();
}

function closeIssue() {
  closeDrawer();
  if (S.view) scheduleLiveRefresh();
}

function renderIssueDrawer() {
  const root = $("#drawer-root");
  if (!root) return;
  root.replaceChildren();
  if (!S.activeIssueId) return;
  const issue = S.activeIssue;
  const overlay = el("div", { class: "overlay drawer-overlay", "data-close": "drawer" });
  const drawer = el("aside", {
    class: "drawer",
    role: "dialog",
    "aria-modal": "true",
    "aria-label": "任务详情",
  },
  el("div", { class: "drawer-head" },
    el("div", { class: "drawer-head-main" },
      el("strong", { text: issue ? issueTitle(issue) : "任务详情" }),
      el("span", { text: issue ? issueKey(issue) : "" }),
      issue ? el("div", { class: "drawer-head-sub" },
        el("span", { class: "state-chip", style: `--state-color:${stateById(issue.state_id)?.color || "var(--text-3)"};`, text: stateById(issue.state_id)?.name || "未知状态" }),
        issue.priority && issue.priority !== "none" ? el("span", { class: `priority priority-${issue.priority}`, text: priorityLabel(issue.priority) }) : null,
      ) : null,
    ),
    el("button", { class: "drawer-close", type: "button", "data-close": "drawer", "aria-label": "关闭任务详情", text: "×" }),
  ),
  el("div", { class: "drawer-body" }));
  if (!issue) {
    if (S.issueError) drawer.appendChild(el("div", { class: "empty-state" },
      el("strong", { text: "加载失败" }),
      el("p", { text: S.issueError }),
      el("button", { class: "btn", type: "button", "data-action": "retry-issue", text: "重试" }),
    ));
    else drawer.appendChild(renderLoading("加载任务中…"));
  } else {
    drawer.appendChild(renderIssueDetail(issue));
  }
  root.append(overlay, drawer);
}

function renderIssueDetail(issue) {
  const wrappers = [];
  const titleInput = el("input", { type: "text", name: "title", value: issue.title || "", required: true, autocomplete: "off" });
  const bodyInput = el("textarea", { name: "body", rows: "4", placeholder: "补充描述…" });
  bodyInput.value = issue.body || "";
  const stateSelect = el("select", { name: "state_id" });
  fillStateOptions(stateSelect, S.issueStates.length ? S.issueStates : S.states, issue.state_id, false);
  const priority = prioritySelect(issue.priority || "none");
  const assignee = memberOptions(issue.assignee || "");
  const project = projectOptions(issue.project_id || "", true);
  project.addEventListener("change", async () => {
    const states = await fetchStatesForProject(project.value);
    if (!project.isConnected) return;
    fillStateOptions(stateSelect, states, stateSelect.value, false);
  });
  const dueInput = el("input", {
    type: "date",
    name: "due_at",
    value: issue.due_at ? fmtDateOnly(issue.due_at) : "",
  });
  const labels = labelTextList(issue);
  const editForm = el("form", { class: "stack", "data-form": "issue-edit" },
    el("div", { class: "field" },
      el("label", { for: "issue-edit-title", text: "标题" }),
      titleInput,
    ),
    el("div", { class: "field" },
      el("label", { for: "issue-edit-body", text: "描述" }),
      bodyInput,
    ),
    el("div", { class: "field-grid" },
      el("div", { class: "field" },
        el("label", { for: "issue-edit-state", text: "状态" }),
        stateSelect,
      ),
      el("div", { class: "field" },
        el("label", { for: "issue-edit-priority", text: "优先级" }),
        priority,
      ),
      el("div", { class: "field" },
        el("label", { for: "issue-edit-assignee", text: "负责人" }),
        assignee,
      ),
      el("div", { class: "field" },
        el("label", { for: "issue-edit-project", text: "项目" }),
        project,
      ),
      el("div", { class: "field" },
        el("label", { for: "issue-edit-due", text: "截止日期" }),
        dueInput,
      ),
      labels.length ? el("div", { class: "field" },
        el("span", { class: "field-label", text: "标签" }),
        el("div", { class: "issue-readonly-labels" },
          labels.map((label) => el("span", { class: "chip", text: label }))),
      ) : null,
    ),
    canWrite() ? el("div", { class: "detail-actions" },
      el("button", { class: "btn", type: "submit", text: "保存修改" }),
      el("button", { class: "btn danger small", type: "button", "data-action": "delete-issue", text: "删除任务" }),
    ) : null,
    el("p", { class: "form-error", "data-form-error": "" }),
  );
  // 让 label[for] 指向真实输入框，保证移动端点标签能聚焦。
  titleInput.id = "issue-edit-title";
  bodyInput.id = "issue-edit-body";
  stateSelect.id = "issue-edit-state";
  priority.id = "issue-edit-priority";
  assignee.id = "issue-edit-assignee";
  project.id = "issue-edit-project";
  dueInput.id = "issue-edit-due";
  if (!canWrite()) {
    for (const field of editForm.querySelectorAll("input, textarea, select, button")) field.disabled = true;
  }
  wrappers.push(editForm);

  const comments = el("div", { class: "comment-list" });
  if (!S.issueComments.length) {
    comments.appendChild(el("p", { class: "muted", style: "font-size:12px;", text: "还没有评论。" }));
  } else {
    for (const comment of S.issueComments) {
      const author = memberById(comment.author);
      comments.appendChild(el("div", { class: "comment" },
        el("div", { class: "comment-head" },
          avatarEl(author?.name || "系统", author?.kind === "agent", true),
          el("strong", { text: author?.name || "系统" }),
          el("span", { text: fmtRelative(comment.created_at) }),
          comment.updated_at && comment.updated_at > comment.created_at + 1000
            ? el("span", { class: "chip", text: "已编辑" })
            : null,
        ),
        el("div", { class: "comment-body", text: comment.body }),
      ));
    }
  }
  const commentInput = el("textarea", {
    name: "body",
    rows: "3",
    placeholder: canWrite() ? "写评论；@智能体名 会触发接力" : "当前角色为只读，不能发表评论",
  });
  const commentForm = el("form", { class: "comment-form", "data-form": "issue-comment" },
    commentInput,
    el("div", { class: "row" },
      el("span", { class: "composer-hint grow", text: canWrite() ? "评论会通知相关同事与订阅者。" : "" }),
      el("button", { class: "btn primary", type: "submit", disabled: !canWrite(), text: "发表评论" }),
    ),
    el("p", { class: "form-error", "data-form-error": "" }),
  );

  wrappers.push(
    el("div", { class: "detail-section-title" }, "评论", el("span", { text: `${S.issueComments.length} 条` })),
    comments,
    commentForm,
  );
  return el("div", { class: "stack loose" }, wrappers);
}

/* ------------------------------------------------------------ 收件箱 */

async function loadUnread() {
  const data = await api("/inbox/unread_count");
  setUnreadCount(data?.count || 0);
}

async function loadInboxData() {
  const [items, unread] = await Promise.all([
    api("/inbox?limit=200"),
    api("/inbox/unread_count"),
  ]);
  S.inboxItems = Array.isArray(items) ? items : [];
  setUnreadCount(unread?.count || 0);
  S.errors.inbox = "";
}

function renderInboxView(root) {
  root.replaceChildren();
  setHeader("收件箱", S.loading.inbox ? "加载中…" : `${S.unreadCount} 条未读`);
  const unread = Number(S.unreadCount || 0);
  const toolbar = el("div", { class: "toolbar" },
    el("div", { class: "segmented", role: "group", "aria-label": "收件箱筛选" },
      el("button", {
        type: "button",
        class: S.inboxFilter === "all" ? "active" : "",
        dataset: { action: "inbox-filter", filter: "all" },
        text: "全部",
      }),
      el("button", {
        type: "button",
        class: S.inboxFilter === "unread" ? "active" : "",
        dataset: { action: "inbox-filter", filter: "unread" },
        text: `未读${unread ? `（${unread}）` : ""}`,
      }),
    ),
    el("span", { class: "grow" }),
    el("button", {
      class: "btn ghost small",
      type: "button",
      "data-action": "inbox-read-all",
      disabled: !unread || !canWrite(),
      text: "全部已读",
    }),
    el("button", {
      class: "btn ghost small",
      type: "button",
      "data-action": "inbox-clear-read",
      disabled: !canWrite(),
      text: "清理已读",
    }),
  );
  root.appendChild(toolbar);

  if (S.loading.inbox) {
    root.appendChild(renderLoading("加载收件箱中…"));
    return;
  }
  if (S.errors.inbox) {
    root.appendChild(renderError(S.errors.inbox, "inbox"));
    return;
  }
  const items = S.inboxFilter === "unread"
    ? S.inboxItems.filter((item) => !item.read_at)
    : S.inboxItems;
  if (!items.length) {
    root.appendChild(el("div", { class: "empty-state" },
      el("strong", { text: S.inboxFilter === "unread" ? "没有未读通知" : "收件箱是空的" }),
      el("p", { text: "有人 @ 你、给你派任务或你订阅的任务有变化时，会出现在这里。" }),
    ));
    return;
  }
  const list = el("div", { class: "inbox-list" },
    items.map((item) => {
      const isUnread = !item.read_at;
      return el("article", { class: `inbox-item ${isUnread ? "unread" : "read"}` },
        el("span", { class: "inbox-dot", "aria-hidden": "true" }),
        el("div", { class: "inbox-main" },
          el("div", { class: "inbox-title", text: item.title || "通知" }),
          el("div", { class: "inbox-meta" },
            el("span", { class: "kind-chip", text: inboxKindLabel(item.kind) }),
            el("span", { text: fmtRelative(item.created_at) }),
            item.read_at ? el("span", { text: "已读" }) : null,
          ),
        ),
        el("div", { class: "inbox-actions" },
          item.issue_id ? el("button", {
            class: "btn ghost tiny",
            type: "button",
            "data-issue": item.issue_id,
            text: "打开任务",
          }) : null,
          canWrite() ? el("button", {
            class: "btn ghost tiny",
            type: "button",
            dataset: { action: isUnread ? "inbox-read" : "inbox-unread", id: item.id },
            text: isUnread ? "标为已读" : "标为未读",
          }) : null,
          canWrite() ? el("button", {
            class: "btn ghost tiny",
            type: "button",
            dataset: { action: "inbox-delete", id: item.id },
            text: "删除",
          }) : null,
        ),
      );
    }));
  root.appendChild(list);
}

/* ------------------------------------------------------------ 文档协同 */

function currentDoc() {
  return S.docs.find((doc) => doc.id === S.activeDocId) || null;
}

async function loadDocsView() {
  if (!S.projects.length) {
    S.docs = [];
    S.activeDocId = null;
    S.revisions = [];
    S.docComments = [];
    S.errors.docs = "";
    return;
  }
  if (!S.docsProject || !S.projects.some((project) => project.id === S.docsProject)) {
    S.docsProject = S.projects[0].id;
    localStorage.setItem(DOC_PROJECT_KEY, S.docsProject);
  }
  S.docs = await api(`/projects/${encodeURIComponent(S.docsProject)}/docs`) || [];
  if (S.activeDocId && !S.docs.some((doc) => doc.id === S.activeDocId)) {
    S.activeDocId = null;
    S.revisions = [];
    S.docComments = [];
    S.docReplyTo = null;
  }
  if (S.activeDocId) await loadDocDetails();
  S.errors.docs = "";
}

async function loadDocDetails() {
  const doc = currentDoc();
  if (!doc) return;
  const projectId = doc.project_id || S.docsProject;
  const base = `/projects/${encodeURIComponent(projectId)}/docs/${encodeURIComponent(doc.id)}`;
  const [revisions, comments] = await Promise.all([
    api(`${base}/revisions`),
    api(`${base}/comments`),
  ]);
  if (S.activeDocId !== doc.id) return;
  S.revisions = Array.isArray(revisions) ? revisions : [];
  S.docComments = Array.isArray(comments) ? comments : [];
  if (S.docReplyTo && !S.docComments.some((comment) => comment.id === S.docReplyTo)) {
    S.docReplyTo = null;
  }
}

async function openDoc(id, tab = "body") {
  const doc = S.docs.find((item) => item.id === id);
  if (!doc) return;
  S.activeDocId = id;
  S.docTab = tab;
  S.docReplyTo = null;
  S.revisions = [];
  S.docComments = [];
  S.docDetailLoading = true;
  if (S.view === "docs") renderCurrentView();
  try {
    await loadDocDetails();
  } catch (error) {
    if (error.status !== 401) showToast(error.message || "加载文档失败", "error");
  } finally {
    S.docDetailLoading = false;
    if (S.view === "docs" && S.activeDocId === id) renderCurrentView();
  }
}

function renderDocsView(root) {
  root.replaceChildren();
  const active = currentDoc();
  const project = projectById(S.docsProject);
  const subtitle = S.loading.docs
    ? "加载中…"
    : `${project ? project.name : "项目文档"}${active ? ` · ${active.title}` : ""}`;
  setHeader("文档", subtitle);
  if (S.loading.docs) {
    root.appendChild(renderLoading("加载项目文档中…"));
    return;
  }
  if (S.errors.docs) {
    root.appendChild(renderError(S.errors.docs, "docs"));
    return;
  }
  if (!S.projects.length) {
    root.appendChild(el("div", { class: "empty-state" },
      el("strong", { text: "还没有可访问的项目" }),
      el("p", { text: "请先通过桌面端、CLI、MCP 或 HTTP 创建项目，再为项目添加文档。" }),
    ));
    return;
  }
  const projectSelect = el("select", { "aria-label": "选择文档所属项目", "data-doc-project": "1" },
    S.projects.map((item) => el("option", { value: item.id, text: `${item.key} · ${item.name}` })));
  projectSelect.value = S.docsProject;
  const head = el("div", { class: "doc-list-head" },
    projectSelect,
    canWrite() ? el("button", {
      class: "btn small",
      type: "button",
      "data-action": "new-doc",
      title: "新建文档",
      style: "flex:0 0 auto;",
      text: "＋",
    }) : null,
  );
  const list = S.docs.length
    ? el("div", { class: "doc-list" },
      S.docs.map((doc) => el("button", {
        class: `doc-list-item${doc.id === S.activeDocId ? " active" : ""}`,
        type: "button",
        dataset: { action: "open-doc", doc: doc.id },
      },
      el("span", { class: "doc-list-title", text: doc.title }),
      el("span", { class: "doc-list-meta" },
        el("span", { text: `v${doc.revision}` }),
        el("span", { text: doc.source === "repo" ? "仓库同步" : "本地" }),
        el("span", { text: fmtRelative(doc.updated_at) }),
      ))))
    : el("div", { class: "empty-state", style: "min-height:180px; margin:8px;" },
      el("strong", { text: "还没有项目文档" }),
      el("p", { text: "创建一篇项目文档，记录约定与流程。" }),
    );
  const listPanel = el("aside", { class: "doc-list-panel" }, head, list);
  const reader = el("section", { class: "doc-reader" });
  if (!active) {
    reader.appendChild(el("div", { class: "doc-missing" },
      el("div", {},
        el("strong", { text: "选择一篇文档" }),
        el("p", { text: "从左侧列表打开文档，查看正文、历史版本与讨论。", style: "margin-top:6px;font-size:12px;" }),
      )));
  } else {
    reader.appendChild(renderDocReader(active));
  }
  root.appendChild(el("div", { class: "docs-layout" }, listPanel, reader));
}

function renderDocReader(doc) {
  const project = projectById(doc.project_id) || projectById(S.docsProject);
  const roots = S.docComments.filter((comment) => !comment.parent_id).length;
  const tabs = [
    { key: "body", label: "正文" },
    { key: "history", label: "历史", count: S.revisions.length },
    { key: "discussion", label: "讨论", count: roots },
  ];
  const tabBar = el("div", { class: "doc-tabs", role: "tablist", "aria-label": "文档视图" },
    tabs.map((tab) => el("button", {
      class: `doc-tab${S.docTab === tab.key ? " active" : ""}`,
      type: "button",
      role: "tab",
      "aria-selected": S.docTab === tab.key ? "true" : "false",
      dataset: { action: "doc-tab", tab: tab.key },
    },
    tab.label,
    tab.count !== undefined ? el("span", { class: "badge soft", text: String(tab.count) }) : null,
    )));
  const content = el("div", { class: "doc-content" });
  if (S.docDetailLoading) {
    content.appendChild(renderLoading("加载文档详情…"));
  } else if (S.docTab === "history") {
    content.appendChild(renderDocHistory(doc));
  } else if (S.docTab === "discussion") {
    content.appendChild(renderDocDiscussion(doc));
  } else {
    const body = doc.body?.trim();
    content.appendChild(body ? renderMarkdown(body) : el("p", { class: "muted", text: "这篇文档还没有正文。" }));
  }
  return el("div", {},
    el("header", { class: "doc-head" },
      el("div", { class: "doc-head-main" },
        el("h2", { class: "doc-title", text: doc.title }),
        el("div", { class: "doc-meta" },
          el("span", { class: "chip", text: `v${doc.revision}` }),
          el("span", { class: "chip", text: doc.source === "repo" ? "仓库同步" : "本地" }),
          project ? el("span", { class: "chip", text: project.key }) : null,
          el("span", { text: `更新于 ${fmtRelative(doc.updated_at)}` }),
        ),
      ),
      canWrite() ? el("div", { class: "doc-actions" },
        el("button", { class: "btn small", type: "button", "data-action": "edit-doc", text: "编辑" }),
        el("button", { class: "btn ghost small danger", type: "button", "data-action": "delete-doc", text: "删除" }),
      ) : null,
    ),
    tabBar,
    content,
  );
}

function renderDocHistory(doc) {
  if (!S.revisions.length) {
    return el("div", { class: "empty-state", style: "min-height:160px;" },
      el("strong", { text: "还没有版本记录" }),
    );
  }
  return el("div", { class: "history-list" },
    S.revisions.map((revision) => {
      const author = revision.author ? memberById(revision.author)?.name || "系统" : "系统";
      const current = revision.revision === doc.revision;
      const preview = (revision.body || "").split("\n").find((line) => line.trim()) || "";
      return el("article", { class: "history-item" },
        el("div", { class: "history-main" },
          el("div", { class: "history-meta" },
            el("span", { class: "chip accent", text: `v${revision.revision}` }),
            current ? el("span", { class: "chip ok", text: "当前版本" }) : null,
            el("span", { text: author }),
            el("span", { text: fmtDateTime(revision.created_at) }),
          ),
          revision.note ? el("div", { class: "history-note", text: revision.note }) : null,
          el("div", { class: "history-preview", text: preview }),
          el("details", { style: "margin-top:8px;" },
            el("summary", { style: "cursor:pointer;font-size:11px;color:var(--text-3);", text: "查看这一版正文" }),
            el("div", { style: "margin-top:10px;" }, renderMarkdown(revision.body || "")),
          ),
        ),
        !current && canWrite() ? el("div", { class: "history-actions" },
          el("button", {
            class: "btn small",
            type: "button",
            dataset: { action: "restore-revision", revision: String(revision.revision) },
            text: "恢复此版本",
          })) : null,
      );
    }));
}

function renderReplyHead(comment) {
  const author = comment.author ? memberById(comment.author) : null;
  return el("div", { class: "reply-head" },
    avatarEl(author?.name || "系统", author?.kind === "agent", true),
    el("strong", { text: author?.name || "系统" }),
    el("span", { text: fmtRelative(comment.created_at) }),
    comment.updated_at && comment.updated_at > comment.created_at + 1000
      ? el("span", { text: "已编辑" })
      : null,
  );
}

function renderDocDiscussion(doc) {
  const wrap = el("div", { class: "stack loose" });
  const roots = S.docComments
    .filter((comment) => !comment.parent_id)
    .sort((a, b) => a.created_at - b.created_at);
  if (!roots.length) {
    wrap.appendChild(el("div", { class: "empty-state", style: "min-height:160px;" },
      el("strong", { text: "还没有讨论" }),
      el("p", { text: "选中一段约定，写下要让团队确认的问题。" }),
    ));
  } else {
    const list = el("div", { class: "thread-list" },
      roots.map((root) => {
        const author = root.author ? memberById(root.author) : null;
        const replies = S.docComments
          .filter((comment) => comment.parent_id === root.id)
          .sort((a, b) => a.created_at - b.created_at);
        const actions = el("div", { class: "thread-actions" },
          canWrite() && !root.resolved ? el("button", {
            class: "btn ghost tiny",
            type: "button",
            dataset: { action: "doc-reply", comment: root.id },
            text: "回复",
          }) : null,
          canWrite() ? el("button", {
            class: "btn ghost tiny",
            type: "button",
            dataset: { action: "doc-resolve", comment: root.id, resolved: root.resolved ? "false" : "true" },
            text: root.resolved ? "重新打开" : "解决",
          }) : null,
          canEditComment(root) ? el("button", {
            class: "btn ghost tiny",
            type: "button",
            dataset: { action: "doc-edit-comment", comment: root.id },
            text: "编辑",
          }) : null,
          canEditComment(root) ? el("button", {
            class: "btn ghost tiny danger",
            type: "button",
            dataset: { action: "doc-delete-comment", comment: root.id },
            text: "删除",
          }) : null,
        );
        const replyNodes = replies.map((reply) => {
          const replyAuthor = reply.author ? memberById(reply.author) : null;
          return el("div", { class: "thread-reply" },
            renderReplyHead(reply),
            el("div", { class: "reply-body", text: reply.body }),
            canEditComment(reply) ? el("div", { class: "thread-actions" },
              el("button", {
                class: "btn ghost tiny",
                type: "button",
                dataset: { action: "doc-edit-comment", comment: reply.id },
                text: "编辑",
              }),
              el("button", {
                class: "btn ghost tiny danger",
                type: "button",
                dataset: { action: "doc-delete-comment", comment: reply.id },
                text: "删除",
              }),
            ) : null,
          );
        });
        return el("article", { class: `thread${root.resolved ? " resolved" : ""}` },
          el("div", { class: "thread-head" },
            avatarEl(author?.name || "系统", author?.kind === "agent", true),
            el("strong", { text: author?.name || "系统" }),
            el("span", { text: fmtRelative(root.created_at) }),
            el("span", { class: `chip ${root.resolved ? "ok" : "warn"}`, text: root.resolved ? "已解决" : "开放" }),
          ),
          root.quote ? el("div", { class: "thread-quote", text: `引用：${root.quote}` }) : null,
          el("div", { class: "thread-body", text: root.body }),
          actions,
          replies.length ? el("div", { class: "thread-replies" }, replyNodes) : null,
        );
      }));
    wrap.appendChild(list);
  }
  wrap.appendChild(renderDocComposer(doc));
  return wrap;
}

function renderDocComposer(doc) {
  const replyRoot = S.docReplyTo
    ? S.docComments.find((comment) => comment.id === S.docReplyTo)
    : null;
  const replyAuthor = replyRoot?.author ? memberById(replyRoot.author)?.name || "该成员" : "";
  const form = el("form", { class: "doc-composer", "data-form": "doc-comment" });
  if (replyRoot) {
    form.appendChild(el("div", { class: "reply-banner" },
      el("span", { class: "grow", text: `正在回复 ${replyAuthor} 的讨论` }),
      el("button", {
        class: "btn ghost tiny",
        type: "button",
        "data-action": "doc-cancel-reply",
        text: "取消回复",
      }),
    ));
  } else {
    form.appendChild(el("input", {
      type: "text",
      name: "quote",
      maxlength: "4000",
      placeholder: "引用片段（可选，仅新讨论）",
      "aria-label": "引用片段",
    }));
  }
  form.appendChild(el("textarea", {
    name: "body",
    rows: "3",
    maxlength: "20000",
    placeholder: canWrite() ? "写文档讨论；@成员名 会通知到收件箱" : "当前角色为只读，不能发表讨论",
  }));
  form.appendChild(el("div", { class: "row end" },
    el("span", { class: "composer-hint grow", text: "回复的回复会归到同一根帖下。" }),
    el("button", {
      class: "btn primary",
      type: "submit",
      disabled: !canWrite(),
      text: replyRoot ? "回复" : "发表讨论",
    }),
  ));
  form.appendChild(el("p", { class: "form-error", "data-form-error": "" }));
  return form;
}

function appendInline(parent, text) {
  const pattern = /(`[^`]+`|\*\*[^*]+\*\*|\*[^*\n]+\*|\[[^\]]+\]\(https?:\/\/[^\s)]+\))/g;
  let last = 0;
  for (const match of String(text || "").matchAll(pattern)) {
    if (match.index > last) parent.appendChild(document.createTextNode(text.slice(last, match.index)));
    const token = match[0];
    if (token.startsWith("`") && token.endsWith("`")) {
      parent.appendChild(el("code", { text: token.slice(1, -1) }));
    } else if (token.startsWith("**") && token.endsWith("**")) {
      parent.appendChild(el("strong", { text: token.slice(2, -2) }));
    } else if (token.startsWith("*") && token.endsWith("*")) {
      parent.appendChild(el("em", { text: token.slice(1, -1) }));
    } else if (token.startsWith("[")) {
      const link = /^\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)$/.exec(token);
      if (link) {
        parent.appendChild(el("a", {
          href: link[2],
          target: "_blank",
          rel: "noopener noreferrer",
          text: link[1],
        }));
      } else {
        parent.appendChild(document.createTextNode(token));
      }
    } else {
      parent.appendChild(document.createTextNode(token));
    }
    last = match.index + token.length;
  }
  if (last < text.length) parent.appendChild(document.createTextNode(text.slice(last)));
}

function isBlockStart(line) {
  return /^\s*(```|#{1,4}\s|[-*+]\s|\d+[.)]\s|>\s?|([-*_])(\s*\2){2,}\s*$)/.test(line);
}

function renderMarkdown(source) {
  const root = el("div", { class: "markdown" });
  const lines = String(source || "").replace(/\r\n/g, "\n").split("\n");
  let index = 0;
  while (index < lines.length) {
    const line = lines[index];
    if (!line.trim()) {
      index += 1;
      continue;
    }
    if (line.trim().startsWith("```")) {
      const code = [];
      index += 1;
      while (index < lines.length && !lines[index].trim().startsWith("```")) {
        code.push(lines[index]);
        index += 1;
      }
      if (index < lines.length) index += 1;
      root.appendChild(el("pre", {}, el("code", { text: code.join("\n") })));
      continue;
    }
    const heading = /^(#{1,4})\s+(.*)$/.exec(line);
    if (heading) {
      const level = Math.min(heading[1].length + 1, 4);
      const node = el(`h${level}`);
      appendInline(node, heading[2]);
      root.appendChild(node);
      index += 1;
      continue;
    }
    if (/^\s*([-*_])(\s*\1){2,}\s*$/.test(line)) {
      root.appendChild(el("hr"));
      index += 1;
      continue;
    }
    if (/^\s*>\s?/.test(line)) {
      const quote = el("blockquote");
      const parts = [];
      while (index < lines.length && /^\s*>\s?/.test(lines[index])) {
        parts.push(lines[index].replace(/^\s*>\s?/, ""));
        index += 1;
      }
      const p = el("p");
      parts.forEach((part, i) => {
        if (i) p.appendChild(el("br"));
        appendInline(p, part);
      });
      quote.appendChild(p);
      root.appendChild(quote);
      continue;
    }
    if (/^\s*[-*+]\s+/.test(line)) {
      const list = el("ul");
      while (index < lines.length && /^\s*[-*+]\s+/.test(lines[index])) {
        const item = el("li");
        appendInline(item, lines[index].replace(/^\s*[-*+]\s+/, ""));
        list.appendChild(item);
        index += 1;
      }
      root.appendChild(list);
      continue;
    }
    if (/^\s*\d+[.)]\s+/.test(line)) {
      const list = el("ol");
      while (index < lines.length && /^\s*\d+[.)]\s+/.test(lines[index])) {
        const item = el("li");
        appendInline(item, lines[index].replace(/^\s*\d+[.)]\s+/, ""));
        list.appendChild(item);
        index += 1;
      }
      root.appendChild(list);
      continue;
    }
    const paragraph = [];
    while (index < lines.length && lines[index].trim() && !isBlockStart(lines[index])) {
      paragraph.push(lines[index]);
      index += 1;
    }
    if (!paragraph.length) {
      // 防止未知块结构导致死循环。
      paragraph.push(lines[index] || "");
      index += 1;
    }
    const p = el("p");
    paragraph.forEach((part, i) => {
      if (i) p.appendChild(el("br"));
      appendInline(p, part.trim());
    });
    root.appendChild(p);
  }
  return root;
}

/* ------------------------------------------------------------ 工作区概览 */

function renderWorkspaceView(root) {
  root.replaceChildren();
  setHeader("工作区", S.loading.workspace ? "加载中…" : S.workspace?.name || "工作区");
  if (S.loading.workspace) {
    root.appendChild(renderLoading("加载工作区信息…"));
    return;
  }
  if (S.errors.workspace) {
    root.appendChild(renderError(S.errors.workspace, "workspace"));
    return;
  }
  const statCard = (label, value, note) => el("div", { class: "stat-card" },
    el("div", { class: "stat-label", text: label }),
    el("div", { class: "stat-value", text: String(value) }),
    el("div", { class: "stat-note", text: note }),
  );
  root.appendChild(el("div", { class: "stats-grid" },
    statCard("全部任务", S.issueCount, `${S.openIssues} 个未完成`),
    statCard("智能体", S.agentCount, "已配置的 Agent"),
    statCard("成员", S.membersCount, `${S.members.filter((m) => m.kind === "agent").length} 个 Agent 成员`),
    statCard("累计用量", fmtTokens(S.usage.total_tokens), fmtCost(S.usage.cost_usd)),
  ));
  const projectList = el("div", {},
    S.projects.length
      ? S.projects.map((project) => el("div", { class: "list-row" },
        el("span", { class: "chip accent", text: project.key }),
        el("div", { class: "list-row-main" },
          el("strong", { text: project.name }),
          el("span", { text: project.description || project.repo_url || "暂无描述" }),
        ),
      ))
      : el("p", { class: "muted", text: "还没有项目。" }),
  );
  const memberList = el("div", {},
    S.members.map((member) => el("div", { class: "list-row" },
      avatarEl(member.name, member.kind === "agent"),
      el("div", { class: "list-row-main" },
        el("strong", { text: `${member.name}${member.id === S.me?.id ? "（我）" : ""}` }),
        el("span", { text: member.kind === "agent" ? "智能体" : (member.email || roleLabel(member.role)) }),
      ),
      member.kind === "agent"
        ? el("span", { class: "chip ok", text: "Agent" })
        : el("span", { class: "chip", text: roleLabel(member.role) }),
    )),
  );
  root.appendChild(el("div", { class: "panel-grid" },
    el("section", { class: "section-card" },
      el("h3", { text: `项目（${S.projects.length}）` }),
      projectList,
    ),
    el("section", { class: "section-card" },
      el("h3", { text: `成员与 Agent（${S.members.length}）` }),
      memberList,
    ),
  ));
  const pref = el("section", { class: "section-card" },
    el("h3", { text: "连接与偏好" }),
    el("div", { class: "kv" },
      el("span", { text: "当前成员" }),
      el("span", { text: `${S.me?.name || "—"} · ${S.me?.kind === "agent" ? "智能体" : roleLabel(S.me?.role)}` }),
    ),
    el("div", { class: "kv" },
      el("span", { text: "工作区" }),
      el("span", { text: S.workspace ? `${S.workspace.name}${S.workspace.slug ? ` /${S.workspace.slug}` : ""}` : "—" }),
    ),
    S.repo ? el("div", { class: "kv" },
      el("span", { text: "服务端仓库" }),
      el("span", { text: S.repo }),
    ) : null,
    el("div", { class: "kv" },
      el("span", { text: "实时连接" }),
      el("span", { text: S.ws ? "已连接" : "重连中" }),
    ),
    el("div", { class: "theme-row", style: "margin-top:12px;" },
      el("button", {
        class: "btn small",
        type: "button",
        "data-action": "toggle-theme",
      }, el("span", { class: "js-theme-label", text: "深色模式" })),
      el("button", { class: "btn small", type: "button", "data-action": "refresh-view", text: "刷新数据" }),
      el("button", { class: "btn ghost small", type: "button", "data-action": "logout", text: "切换令牌" }),
    ),
    el("p", { class: "muted", style: "margin-top:10px;", text: "令牌只保存在当前浏览器；公共设备使用后请切换令牌。Web 工作台没有成员、项目与状态列的管理表单，管理操作可在桌面端、CLI、MCP 或 HTTP 接口完成。" }),
  );
  root.appendChild(el("div", { style: "margin-top:14px;" }, pref));
}

/* ------------------------------------------------------------ 弹窗与表单 */

function renderLoading(text = "加载中…") {
  return el("div", { class: "loading-state" },
    el("span", { class: "spinner", "aria-hidden": "true" }),
    el("span", { text }),
  );
}

function renderError(message, view) {
  return el("div", { class: "empty-state" },
    el("strong", { text: "加载失败" }),
    el("p", { text: message }),
    el("button", {
      class: "btn",
      type: "button",
      "data-action": "refresh-view",
      dataset: { view },
      text: "重试",
    }),
  );
}

function closeModal() {
  const root = $("#modal-root");
  if (root) root.replaceChildren();
}

function openModal(title, form, options = {}) {
  closeModal();
  const overlay = el("div", { class: "overlay modal-overlay", "data-close": "modal" });
  const modal = el("section", {
    class: `modal${options.wide ? " wide" : ""}`,
    role: "dialog",
    "aria-modal": "true",
    "aria-label": title,
  },
  el("div", { class: "modal-head" },
    el("h3", { text: title }),
    el("button", { class: "modal-close", type: "button", "data-close": "modal", "aria-label": "关闭", text: "×" }),
  ),
  form);
  form.classList.add("modal-form");
  $("#modal-root").replaceChildren(overlay, modal);
  requestAnimationFrame(() => {
    const first = modal.querySelector("input, textarea, select, button[type=submit]")
      || modal.querySelector(".modal-close");
    if (first) first.focus();
  });
}

function modalFooter(cancelLabel = "取消", submitLabel = "保存", extra = null) {
  return el("div", { class: "modal-foot" },
    extra,
    el("button", { class: "btn ghost", type: "button", "data-close": "modal", text: cancelLabel }),
    el("button", { class: "btn primary", type: "submit", text: submitLabel }),
  );
}

function openShortcutHelp() {
  const rows = [
    ["Ctrl / ⌘ K", "聚焦任务搜索"],
    ["/", "聚焦任务搜索"],
    ["N", "新建任务"],
    ["1 – 4", "切换任务 / 收件箱 / 文档 / 工作区"],
    ["Ctrl / ⌘ /", "打开或关闭本面板"],
    ["?", "打开本面板"],
    ["Esc", "关闭弹窗或任务详情"],
  ];
  const list = el("div", { class: "shortcut-list" },
    rows.map(([keys, label]) => el("div", { class: "shortcut-row" },
      el("span", { text: label }),
      el("kbd", { class: "keycap", text: keys }),
    )),
  );
  openModal("键盘快捷键", list);
}

async function openNewIssueModal(projectId = "", stateId = "") {
  if (!canWrite()) {
    showToast("当前角色为只读，不能新建任务", "error");
    return;
  }
  const states = await fetchStatesForProject(projectId);
  const project = projectOptions(projectId, true);
  const state = el("select", { name: "state_id" });
  fillStateOptions(state, states, stateId, true);
  project.addEventListener("change", async () => {
    const nextStates = await fetchStatesForProject(project.value);
    if (!project.isConnected) return;
    fillStateOptions(state, nextStates, state.value, true);
  });
  const form = el("form", { "data-form": "issue-create" },
    el("div", { class: "modal-body" },
      el("div", { class: "form-grid" },
        el("div", { class: "field span-2" },
          el("label", { for: "new-issue-title", text: "标题" }),
          el("input", {
            id: "new-issue-title",
            type: "text",
            name: "title",
            placeholder: "可留空，由描述自动生成",
            autocomplete: "off",
            maxlength: "200",
          }),
        ),
        el("div", { class: "field span-2" },
          el("label", { for: "new-issue-body", text: "描述" }),
          el("textarea", {
            id: "new-issue-body",
            name: "body",
            rows: "5",
            placeholder: "写下背景、验收标准，或直接粘贴一段需求。",
          }),
        ),
        el("div", { class: "field" },
          el("label", { for: "new-issue-project", text: "项目" }),
          project,
        ),
        el("div", { class: "field" },
          el("label", { for: "new-issue-state", text: "状态" }),
          state,
        ),
        el("div", { class: "field" },
          el("label", { for: "new-issue-priority", text: "优先级" }),
          prioritySelect("none"),
        ),
        el("div", { class: "field" },
          el("label", { for: "new-issue-assignee", text: "负责人" }),
          memberOptions(""),
        ),
        el("div", { class: "field" },
          el("label", { for: "new-issue-due", text: "截止日期" }),
          el("input", { id: "new-issue-due", type: "date", name: "due_at" }),
        ),
      ),
      el("p", { class: "form-error", "data-form-error": "" }),
    ),
    modalFooter("取消", "创建任务"),
  );
  project.id = "new-issue-project";
  state.id = "new-issue-state";
  form.querySelector('[name="priority"]').id = "new-issue-priority";
  form.querySelector('[name="assignee"]').id = "new-issue-assignee";
  openModal("新建任务", form, { wide: true });
  const body = form.querySelector('[name="body"]');
  if (body) body.focus();
}

function openNewDocModal() {
  if (!canWrite()) {
    showToast("当前角色为只读，不能新建文档", "error");
    return;
  }
  const project = projectById(S.docsProject);
  const form = el("form", { "data-form": "doc-create" },
    el("div", { class: "modal-body" },
      el("div", { class: "stack" },
        el("p", { class: "muted", style: "font-size:12px;", text: `将在项目「${project?.name || "—"}」下创建文档。` }),
        el("div", { class: "field" },
          el("label", { for: "new-doc-title", text: "标题" }),
          el("input", { id: "new-doc-title", type: "text", name: "title", required: true, maxlength: "200", autocomplete: "off" }),
        ),
        el("div", { class: "field" },
          el("label", { for: "new-doc-body", text: "正文（支持 Markdown）" }),
          el("textarea", { id: "new-doc-body", name: "body", rows: "10", required: true, placeholder: "记录约定、流程或设计说明…" }),
        ),
      ),
      el("p", { class: "form-error", "data-form-error": "" }),
    ),
    modalFooter("取消", "创建文档"),
  );
  openModal("新建项目文档", form, { wide: true });
}

function openDocEditModal() {
  if (!canWrite()) {
    showToast("当前角色为只读，不能编辑文档", "error");
    return;
  }
  const doc = currentDoc();
  if (!doc) return;
  const project = projectById(doc.project_id || S.docsProject);
  const title = el("input", { id: "edit-doc-title", type: "text", name: "title", value: doc.title, required: true, maxlength: "200", autocomplete: "off" });
  const body = el("textarea", { id: "edit-doc-body", name: "body", rows: "14", required: true });
  body.value = doc.body || "";
  const message = el("input", { id: "edit-doc-message", type: "text", name: "message", maxlength: "200", placeholder: "版本说明（可选，如「补充验收标准」）" });
  const form = el("form", {
    "data-form": "doc-edit",
    dataset: { id: doc.id, baseRevision: String(doc.revision) },
  },
  el("div", { class: "modal-body" },
    el("div", { class: "stack" },
      el("p", { class: "muted", style: "font-size:12px;", text: `${project?.name || "项目"} · 基于 v${doc.revision} 保存，版本变化会被拒绝。` }),
      el("div", { class: "field" },
        el("label", { for: "edit-doc-title", text: "标题" }),
        title,
      ),
      el("div", { class: "field" },
        el("label", { for: "edit-doc-body", text: "正文（支持 Markdown）" }),
        body,
      ),
      el("div", { class: "field" },
        el("label", { for: "edit-doc-message", text: "版本说明" }),
        message,
      ),
      el("p", { class: "form-error", "data-form-error": "" }),
    ),
  ),
  modalFooter("取消", "保存新版本"),
  );
  openModal("编辑文档", form, { wide: true });
}

function openDocCommentEditModal(comment) {
  if (!canEditComment(comment)) {
    showToast("只能修改自己发表的文档讨论", "error");
    return;
  }
  const body = el("textarea", { id: "edit-doc-comment-body", name: "body", rows: "6", required: true });
  body.value = comment.body || "";
  const form = el("form", {
    "data-form": "doc-comment-edit",
    dataset: { id: comment.id },
  },
  el("div", { class: "modal-body" },
    el("div", { class: "field" },
      el("label", { for: "edit-doc-comment-body", text: "讨论正文" }),
      body,
    ),
    el("p", { class: "form-error", "data-form-error": "" }),
  ),
  modalFooter("取消", "保存修改"),
  );
  openModal("编辑文档讨论", form);
}

/* ------------------------------------------------------------ 表单提交 */

async function dispatchForm(form) {
  const kind = form.dataset.form;
  if (kind === "issue-create") {
    const data = new FormData(form);
    const title = String(data.get("title") || "").trim();
    const body = String(data.get("body") || "");
    if (!title && !body.trim()) throw new ApiError("标题和描述至少填一个", 0);
    const payload = {
      title,
      body,
      priority: String(data.get("priority") || "none"),
    };
    const project = String(data.get("project_id") || "");
    const state = String(data.get("state_id") || "");
    const assignee = String(data.get("assignee") || "");
    const due = String(data.get("due_at") || "");
    if (project) payload.project_id = project;
    if (state) payload.state_id = state;
    if (assignee) payload.assignee = assignee;
    if (due) payload.due_at = due;
    const issue = await api("/issues", { method: "POST", body: payload });
    closeModal();
    showToast(`已创建 ${issueKey(issue)}`, "ok");
    S.filters.search = "";
    await loadTasks();
    if (S.view === "tasks") renderCurrentView();
    openIssue(issue.id);
    return;
  }
  if (kind === "issue-edit") {
    const id = S.activeIssueId;
    if (!id || !S.activeIssue) throw new ApiError("找不到要保存的任务", 0);
    const data = new FormData(form);
    const title = String(data.get("title") || "").trim();
    if (!title) throw new ApiError("标题不能为空", 0);
    const payload = {
      title,
      body: String(data.get("body") || ""),
      priority: String(data.get("priority") || "none"),
      assignee: data.get("assignee") ? String(data.get("assignee")) : null,
      project_id: data.get("project_id") ? String(data.get("project_id")) : null,
      due_at: data.get("due_at") ? String(data.get("due_at")) : null,
    };
    let updated = await api(`/issues/${encodeURIComponent(id)}`, { method: "PATCH", body: payload });
    const targetState = String(data.get("state_id") || "");
    if (targetState && targetState !== updated.state_id) {
      updated = await api(`/issues/${encodeURIComponent(id)}/move`, {
        method: "POST",
        body: { state_id: targetState },
      });
    }
    if (S.activeIssueId !== id) return;
    S.activeIssue = updated;
    S.issueStates = await fetchStatesForProject(updated.project_id);
    showToast("任务已保存", "ok");
    await loadTasks();
    if (S.view === "tasks") renderCurrentView();
    renderIssueDrawer();
    return;
  }
  if (kind === "issue-comment") {
    const id = S.activeIssueId;
    if (!id) throw new ApiError("找不到当前任务", 0);
    const body = String(new FormData(form).get("body") || "").trim();
    if (!body) throw new ApiError("评论不能为空", 0);
    const result = await api(`/issues/${encodeURIComponent(id)}/comments`, {
      method: "POST",
      body: { body },
    });
    const relayed = Array.isArray(result?.relayed_to) ? result.relayed_to.length : 0;
    const queued = Array.isArray(result?.queued_to) ? result.queued_to.length : 0;
    const suffix = relayed || queued ? `（已派发 ${relayed}，排队 ${queued}）` : "";
    showToast(`评论已发表${suffix}`, "ok");
    if (S.activeIssueId === id) {
      await loadIssueDetail(id);
      renderIssueDrawer();
      const bodyEl = $("#drawer-root .drawer-body");
      if (bodyEl) bodyEl.scrollTop = bodyEl.scrollHeight;
    }
    await loadTasks();
    if (S.view === "tasks") renderCurrentView();
    return;
  }
  if (kind === "doc-create") {
    const data = new FormData(form);
    const title = String(data.get("title") || "").trim();
    const body = String(data.get("body") || "").trim();
    if (!title) throw new ApiError("文档标题不能为空", 0);
    if (!body) throw new ApiError("文档正文不能为空", 0);
    const doc = await api(`/projects/${encodeURIComponent(S.docsProject)}/docs`, {
      method: "POST",
      body: { title, body },
    });
    closeModal();
    S.activeDocId = doc.id;
    S.docTab = "body";
    S.docReplyTo = null;
    showToast("文档已创建", "ok");
    await refreshView("docs", { silent: true });
    return;
  }
  if (kind === "doc-edit") {
    const id = form.dataset.id;
    const baseRevision = Number(form.dataset.baseRevision);
    const doc = currentDoc();
    if (!doc) throw new ApiError("找不到要编辑的文档", 0);
    const data = new FormData(form);
    const title = String(data.get("title") || "").trim();
    const body = String(data.get("body") || "").trim();
    const message = String(data.get("message") || "").trim();
    if (!title) throw new ApiError("文档标题不能为空", 0);
    if (!body) throw new ApiError("文档正文不能为空", 0);
    const payload = { title, body, base_revision: baseRevision };
    if (message) payload.message = message;
    const saved = await api(`/projects/${encodeURIComponent(doc.project_id || S.docsProject)}/docs/${encodeURIComponent(id)}`, {
      method: "PATCH",
      body: payload,
    });
    closeModal();
    showToast(`文档已保存为 v${saved.revision}`, "ok");
    await refreshView("docs", { silent: true });
    return;
  }
  if (kind === "doc-comment") {
    const doc = currentDoc();
    if (!doc) throw new ApiError("找不到当前文档", 0);
    const data = new FormData(form);
    const body = String(data.get("body") || "").trim();
    if (!body) throw new ApiError("讨论内容不能为空", 0);
    const wasReply = Boolean(S.docReplyTo);
    const quote = wasReply ? null : String(data.get("quote") || "").trim();
    const payload = { body };
    if (quote) payload.quote = quote;
    if (S.docReplyTo) payload.parent_id = S.docReplyTo;
    await api(`/projects/${encodeURIComponent(doc.project_id || S.docsProject)}/docs/${encodeURIComponent(doc.id)}/comments`, {
      method: "POST",
      body: payload,
    });
    S.docReplyTo = null;
    showToast(wasReply ? "已回复讨论" : "已发表讨论", "ok");
    await refreshView("docs", { silent: true });
    return;
  }
  if (kind === "doc-comment-edit") {
    const doc = currentDoc();
    if (!doc) throw new ApiError("找不到当前文档", 0);
    const id = form.dataset.id;
    const body = String(new FormData(form).get("body") || "").trim();
    if (!body) throw new ApiError("讨论内容不能为空", 0);
    await api(`/projects/${encodeURIComponent(doc.project_id || S.docsProject)}/docs/${encodeURIComponent(doc.id)}/comments/${encodeURIComponent(id)}`, {
      method: "PATCH",
      body: { body },
    });
    closeModal();
    showToast("讨论已更新", "ok");
    await refreshView("docs", { silent: true });
    return;
  }
  throw new ApiError("未知的表单操作", 0);
}

/* ------------------------------------------------------------ 全局动作 */

async function handleAction(action, target) {
  switch (action) {
    case "new-issue": {
      const project = target.dataset.project !== undefined
        ? target.dataset.project
        : S.filters.project;
      await openNewIssueModal(project || "", target.dataset.state || "");
      break;
    }
    case "task-mode": {
      S.taskMode = target.dataset.mode === "list" ? "list" : "board";
      localStorage.setItem(TASK_MODE_KEY, S.taskMode);
      await refreshView("tasks");
      break;
    }
    case "clear-task-filters": {
      S.filters.project = "";
      S.filters.search = "";
      localStorage.removeItem(PROJECT_KEY);
      await refreshView("tasks");
      break;
    }
    case "refresh-view": {
      await refreshView(target.dataset.view || S.view);
      break;
    }
    case "shortcuts": {
      openShortcutHelp();
      break;
    }
    case "retry-issue": {
      if (S.activeIssueId) await openIssue(S.activeIssueId);
      break;
    }
    case "delete-issue": {
      if (!S.activeIssueId) return;
      if (!confirm("删除这个任务？任务下的评论与附件也会被清理。此操作不可撤销。")) return;
      await api(`/issues/${encodeURIComponent(S.activeIssueId)}`, { method: "DELETE" });
      closeIssue();
      showToast("任务已删除", "ok");
      await refreshView("tasks", { silent: true });
      break;
    }
    case "inbox-filter": {
      S.inboxFilter = target.dataset.filter === "unread" ? "unread" : "all";
      renderCurrentView();
      break;
    }
    case "inbox-read":
    case "inbox-unread": {
      const id = target.dataset.id;
      await api(`/inbox/${encodeURIComponent(id)}/${action === "inbox-read" ? "read" : "unread"}`, { method: "POST" });
      await refreshView("inbox", { silent: true });
      break;
    }
    case "inbox-delete": {
      await api(`/inbox/${encodeURIComponent(target.dataset.id)}`, { method: "DELETE" });
      showToast("通知已删除");
      await refreshView("inbox", { silent: true });
      break;
    }
    case "inbox-read-all": {
      await api("/inbox/read_all", { method: "POST" });
      showToast("已全部标为已读", "ok");
      await refreshView("inbox", { silent: true });
      break;
    }
    case "inbox-clear-read": {
      await api("/inbox/clear_read", { method: "POST" });
      showToast("已清理已读通知", "ok");
      await refreshView("inbox", { silent: true });
      break;
    }
    case "new-doc": {
      openNewDocModal();
      break;
    }
    case "open-doc": {
      await openDoc(target.dataset.doc, target.dataset.tab || "body");
      break;
    }
    case "doc-tab": {
      S.docTab = target.dataset.tab || "body";
      renderCurrentView();
      break;
    }
    case "edit-doc": {
      openDocEditModal();
      break;
    }
    case "delete-doc": {
      const doc = currentDoc();
      if (!doc) return;
      if (!confirm(`删除文档「${doc.title}」？版本历史与讨论也会被清理。`)) return;
      await api(`/projects/${encodeURIComponent(doc.project_id || S.docsProject)}/docs/${encodeURIComponent(doc.id)}`, { method: "DELETE" });
      S.activeDocId = null;
      S.revisions = [];
      S.docComments = [];
      S.docReplyTo = null;
      showToast("文档已删除", "ok");
      await refreshView("docs", { silent: true });
      break;
    }
    case "restore-revision": {
      const doc = currentDoc();
      if (!doc) return;
      const revision = Number(target.dataset.revision);
      if (!revision) return;
      if (!confirm(`恢复到 v${revision}？恢复会生成一个新版本，不会改写旧版本。`)) return;
      const saved = await api(`/projects/${encodeURIComponent(doc.project_id || S.docsProject)}/docs/${encodeURIComponent(doc.id)}/revisions/${revision}/restore`, { method: "POST" });
      showToast(`已回滚到 v${revision}，当前 v${saved.revision}`, "ok");
      await refreshView("docs", { silent: true });
      break;
    }
    case "doc-reply": {
      S.docReplyTo = target.dataset.comment || null;
      S.docTab = "discussion";
      renderCurrentView();
      break;
    }
    case "doc-cancel-reply": {
      S.docReplyTo = null;
      renderCurrentView();
      break;
    }
    case "doc-resolve": {
      const doc = currentDoc();
      if (!doc) return;
      const resolved = target.dataset.resolved === "true";
      await api(`/projects/${encodeURIComponent(doc.project_id || S.docsProject)}/docs/${encodeURIComponent(doc.id)}/comments/${encodeURIComponent(target.dataset.comment)}`, {
        method: "PATCH",
        body: { resolved },
      });
      showToast(resolved ? "讨论已解决" : "讨论已重新打开", "ok");
      await refreshView("docs", { silent: true });
      break;
    }
    case "doc-delete-comment": {
      const doc = currentDoc();
      if (!doc) return;
      if (!confirm("删除这条文档讨论？如果是根帖，下面的回复也会被删除。")) return;
      const id = target.dataset.comment;
      await api(`/projects/${encodeURIComponent(doc.project_id || S.docsProject)}/docs/${encodeURIComponent(doc.id)}/comments/${encodeURIComponent(id)}`, { method: "DELETE" });
      if (S.docReplyTo === id) S.docReplyTo = null;
      showToast("讨论已删除", "ok");
      await refreshView("docs", { silent: true });
      break;
    }
    case "doc-edit-comment": {
      const comment = S.docComments.find((item) => item.id === target.dataset.comment);
      if (comment) openDocCommentEditModal(comment);
      break;
    }
    case "toggle-theme": {
      toggleTheme();
      break;
    }
    case "logout": {
      localStorage.removeItem(TOKEN_KEY);
      resetSession();
      history.replaceState(null, "", "#tasks");
      showGate("请输入新的访问令牌");
      break;
    }
    default:
      break;
  }
}

/* ------------------------------------------------------------ 事件与启动 */

function installEvents() {
  window.addEventListener("hashchange", () => {
    const view = normalizeView(location.hash.slice(1));
    if (S.me) activateView(view);
  });
  document.addEventListener("click", (event) => {
    const target = event.target instanceof Element ? event.target : event.target?.parentElement;
    if (!target) return;
    const actionEl = target.closest("[data-action]");
    if (actionEl) {
      if (actionEl.disabled) return;
      event.preventDefault();
      Promise.resolve(handleAction(actionEl.dataset.action, actionEl)).catch((error) => {
        if (error?.status !== 401) showToast(error?.message || "操作失败", "error");
      });
      return;
    }
    const closeEl = target.closest("[data-close]");
    if (closeEl) {
      event.preventDefault();
      if (closeEl.dataset.close === "modal") closeModal();
      else closeIssue();
      return;
    }
    const moveEl = target.closest("[data-move]");
    if (moveEl) {
      if (moveEl.disabled) return;
      event.preventDefault();
      Promise.resolve(moveIssue(moveEl)).catch((error) => {
        if (error?.status !== 401) showToast(error?.message || "移动失败", "error");
      });
      return;
    }
    const viewEl = target.closest("[data-view]");
    if (viewEl) {
      event.preventDefault();
      navigate(viewEl.dataset.view);
      return;
    }
    const issueEl = target.closest("[data-issue]");
    if (issueEl) {
      event.preventDefault();
      openIssue(issueEl.dataset.issue).catch((error) => {
        if (error?.status !== 401) showToast(error?.message || "加载任务失败", "error");
      });
    }
  });
  document.addEventListener("submit", (event) => {
    const form = event.target.closest("form[data-form]");
    if (!form) return;
    event.preventDefault();
    if (form.dataset.busy === "1") return;
    form.dataset.busy = "1";
    const submit = form.querySelector('button[type="submit"]');
    if (submit) submit.disabled = true;
    const errorNode = form.querySelector("[data-form-error]");
    if (errorNode) errorNode.textContent = "";
    Promise.resolve(dispatchForm(form))
      .catch((error) => {
        if (error?.status === 401) return;
        if (errorNode) errorNode.textContent = error?.message || "操作失败";
        else showToast(error?.message || "操作失败", "error");
      })
      .finally(() => {
        delete form.dataset.busy;
        if (submit?.isConnected) submit.disabled = false;
      });
  });
  document.addEventListener("change", (event) => {
    const target = event.target;
    if (!(target instanceof HTMLSelectElement)) return;
    if (target.matches("[data-filter-project]")) {
      S.filters.project = target.value;
      if (target.value) localStorage.setItem(PROJECT_KEY, target.value);
      else localStorage.removeItem(PROJECT_KEY);
      refreshView("tasks");
    } else if (target.matches("[data-doc-project]")) {
      S.docsProject = target.value;
      if (target.value) localStorage.setItem(DOC_PROJECT_KEY, target.value);
      S.activeDocId = null;
      S.docTab = "body";
      S.revisions = [];
      S.docComments = [];
      S.docReplyTo = null;
      refreshView("docs");
    }
  });
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      if ($("#modal-root").children.length) {
        closeModal();
        event.preventDefault();
      } else if (S.activeIssueId) {
        closeIssue();
        event.preventDefault();
      }
      return;
    }
    if ((event.key === "Enter" || event.key === " ") && !event.metaKey && !event.ctrlKey && !event.altKey) {
      const target = event.target instanceof Element ? event.target : null;
      const issueEl = target?.closest("[data-issue]");
      if (issueEl && target === issueEl) {
        event.preventDefault();
        openIssue(issueEl.dataset.issue).catch((error) => {
          if (error?.status !== 401) showToast(error?.message || "加载任务失败", "error");
        });
      }
    }
    const modalOpen = $("#modal-root").children.length > 0;
    const drawerOpen = Boolean(S.activeIssueId);
    const primary = event.metaKey || event.ctrlKey;
    if (modalOpen && primary && !event.altKey && !event.shiftKey && event.key === "/") {
      if ($("#modal-root .modal")?.getAttribute("aria-label") === "键盘快捷键") {
        event.preventDefault();
        closeModal();
        return;
      }
    }
    if (!modalOpen && primary && !event.altKey && !event.shiftKey) {
      const key = event.key.toLowerCase();
      if (key === "k") {
        event.preventDefault();
        focusTaskSearch();
        return;
      }
      if (key === "n") {
        event.preventDefault();
        if (!drawerOpen) openIssueComposer();
        return;
      }
      if (event.key === "/") {
        event.preventDefault();
        openShortcutHelp();
        return;
      }
    }
    if (isEditing() || modalOpen || drawerOpen) return;
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    if (event.key === "?") {
      event.preventDefault();
      openShortcutHelp();
      return;
    }
    if (event.key === "/") {
      event.preventDefault();
      focusTaskSearch();
      return;
    }
    if (["1", "2", "3", "4"].includes(event.key)) {
      event.preventDefault();
      navigate(VIEW_ORDER[Number(event.key) - 1]);
      return;
    }
    if (event.key.toLowerCase() === "n" && !event.shiftKey) {
      event.preventDefault();
      openIssueComposer();
    }
  });
  $("#gate-form").addEventListener("submit", async (event) => {
    event.preventDefault();
    const input = $("#token-input");
    const token = input.value.trim();
    if (token.length < 8) {
      $("#gate-error").textContent = "令牌至少 8 位";
      return;
    }
    S.token = token;
    try {
      await refreshBootstrap();
      localStorage.setItem(TOKEN_KEY, token);
      input.value = "";
      showToast("已连接工作区", "ok");
      showShell();
      connectSocket();
      const view = normalizeView(location.hash.slice(1));
      if (location.hash !== `#${view}`) history.replaceState(null, "", `#${view}`);
      activateView(view);
      loadUnread().catch(() => {});
    } catch (error) {
      S.token = "";
      if (error?.status !== 401) showGate(error?.message || "连接失败，请检查令牌与服务地址");
    }
  });
  window.addEventListener("online", () => {
    if (S.token && !S.ws) connectSocket();
  });
}

async function boot() {
  bootTheme();
  installEvents();
  if ("serviceWorker" in navigator) {
    navigator.serviceWorker.register("/sw.js").catch(() => {});
  }
  const saved = localStorage.getItem(TOKEN_KEY);
  if (!saved) {
    showGate();
    return;
  }
  S.token = saved;
  try {
    await refreshBootstrap();
  } catch (error) {
    S.token = "";
    localStorage.removeItem(TOKEN_KEY);
    showGate(error?.status === 401 ? "令牌无效或已过期，请重新输入" : (error?.message || "无法连接服务端"));
    return;
  }
  showShell();
  connectSocket();
  const view = normalizeView(location.hash.slice(1));
  if (location.hash !== `#${view}`) history.replaceState(null, "", `#${view}`);
  activateView(view);
  loadUnread().catch(() => {});
}

if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", boot, { once: true });
} else {
  boot();
}
