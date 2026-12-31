//! `--server` 模式与本机模式的行为一致性。
//!
//! 同一串命令分别跑在两个后端上，输出应当逐字相同；带随机 id 的地方
//! 先把 id 抹成占位符再比。除此以外还要比对两边的真实数据
//! （聊天会话与消息），确认不是「看着像」而是真的落库一致。
//!
//! 这组命令是目标里点名的：issue / comment / dispatch / inbox / chat。

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use teamai_service::{Team, TeamConfig};

const TOKEN: &str = "parity-token-1234";

/// 一次跑出来的结果：命令名 + 输出（已抹掉随机 id）。
#[derive(Debug)]
struct Run {
    label: String,
    output: String,
}

/// 后端：要么本机库，要么 HTTP 服务端。
enum Backend {
    Local {
        db: std::path::PathBuf,
        cwd: std::path::PathBuf,
    },
    Remote {
        base: String,
        cwd: std::path::PathBuf,
    },
}

impl Backend {
    fn run(&self, args: &[&str]) -> Run {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_teamai"));
        match self {
            Backend::Local { db, cwd } => {
                cmd.current_dir(cwd);
                cmd.arg("--db").arg(db);
            }
            Backend::Remote { base, cwd } => {
                cmd.current_dir(cwd);
                cmd.arg("--server").arg(base);
                cmd.arg("--token").arg(TOKEN);
            }
        }
        cmd.args(args);
        let out = cmd.output().expect("命令跑不起来");
        assert!(
            out.status.success(),
            "命令 {args:?} 失败：{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Run {
            label: args.join(" "),
            output: String::from_utf8(out.stdout).expect("输出不是 UTF-8"),
        }
    }
}

/// 把输出里的随机 id 换成占位符，两边才能逐字比较。
fn scrub(text: &str, ids: &[String]) -> String {
    let mut out = text.to_string();
    for id in ids {
        if !id.is_empty() {
            out = out.replace(id.as_str(), "<id>");
        }
    }
    scrub_runs(&scrub_times(&out))
}

/// 运行状态、耗时与 token 取决于本机进程何时退出，本机与远程先后执行时
/// 可能一边已失败、另一边仍在跑；比较时只保留运行条数与编号。
fn scrub_runs(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        let trimmed = body.trim_start();
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if tokens.len() == 5
            && tokens[0] == "<id>"
            && tokens[2].ends_with('s')
            && tokens[4] == "tok"
        {
            let indent = &body[..body.len() - trimmed.len()];
            out.push_str(indent);
            out.push_str("<id>  <run>");
        } else {
            out.push_str(body);
        }
        if line.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

/// 把 `YYYY-MM-DD HH:MM` 统一成 `<time>`。
/// 本地与远程是先后执行的，跨分钟边界时 Autopilot 自动生成的标题时间会不同。
fn scrub_times(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        let shaped = i + 16 <= bytes.len()
            && bytes[i..i + 4].iter().all(u8::is_ascii_digit)
            && bytes[i + 4] == b'-'
            && bytes[i + 5..i + 7].iter().all(u8::is_ascii_digit)
            && bytes[i + 7] == b'-'
            && bytes[i + 8..i + 10].iter().all(u8::is_ascii_digit)
            && bytes[i + 10] == b' '
            && bytes[i + 11..i + 13].iter().all(u8::is_ascii_digit)
            && bytes[i + 13] == b':'
            && bytes[i + 14..i + 16].iter().all(u8::is_ascii_digit);
        if shaped {
            out.push_str("<time>");
            i += 16;
        } else {
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// 从输出里抠出一个 id：`已建会话 thr_xxx · 标题` → `thr_xxx`。
fn pick_id(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|w| w.contains('_') && w.split('_').count() == 2)
        .map(|w| w.to_string())
}

/// 从输出里把所有短编号（att_xxx、cmt_xxx 等）都记下来，供比较前抹平。
fn remember_ids(text: &str, ids: &mut Vec<String>) {
    for word in text.split_whitespace() {
        let candidate = word.trim_matches(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'));
        if candidate.contains('_')
            && candidate.split('_').count() == 2
            && !ids.iter().any(|id| id == candidate)
        {
            ids.push(candidate.to_string());
        }
    }
}

fn take_attachments(
    backend: &Backend,
    args: &[&str],
    runs: &mut Vec<Run>,
    ids: &mut Vec<String>,
) {
    let run = backend.run(args);
    remember_ids(&run.output, ids);
    runs.push(run);
}

fn make_repo(dir: &Path) {
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {} 失败: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr)
        );
    };
    std::fs::create_dir_all(dir).unwrap();
    run_git(&["init", "-q"]);
    run_git(&[
        "-c",
        "user.email=t@t",
        "-c",
        "user.name=t",
        "commit",
        "--allow-empty",
        "-qm",
        "init",
    ]);
}

/// 跑一条命令，顺带把输出里的 id 记下来。
fn take(backend: &Backend, args: &[&str], runs: &mut Vec<Run>, ids: &mut Vec<String>) {
    let run = backend.run(args);
    if let Some(id) = pick_id(&run.output) {
        ids.push(id);
    }
    runs.push(run);
}

/// 状态列表一次会输出多个状态编号；全部记下来用于比较前抹平。
fn take_states(backend: &Backend, args: &[&str], runs: &mut Vec<Run>, ids: &mut Vec<String>) {
    let run = backend.run(args);
    for word in run.output.split_whitespace() {
        if word.starts_with("sts_") && !ids.iter().any(|id| id == word) {
            ids.push(word.to_string());
        }
    }
    runs.push(run);
}

/// 跑一串命令，返回 (输出列表, 抠出来的 id 列表)。
fn drive(backend: &Backend) -> (Vec<Run>, Vec<String>) {
    let mut runs = Vec::new();
    let mut ids = Vec::new();

    // 预置的一条订阅通知：验证 CLI 的已读/未读/删除在两种后端下输出一致。
    take(backend, &["inbox", "--limit", "1"], &mut runs, &mut ids);
    let seeded_id = ids.last().cloned().unwrap_or_default();
    take(
        backend,
        &["inbox", "read", seeded_id.as_str()],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &["inbox", "unread", seeded_id.as_str()],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &["inbox", "--unread", "--limit", "1"],
        &mut runs,
        &mut ids,
    );
    let seeded_id = ids.last().cloned().unwrap_or_default();
    take(
        backend,
        &["inbox", "rm", seeded_id.as_str()],
        &mut runs,
        &mut ids,
    );
    take(backend, &["inbox", "--limit", "1"], &mut runs, &mut ids);

    take(backend, &["issue", "new", "任务甲", "--body", "正文甲"], &mut runs, &mut ids);
    take(backend, &["issue", "ls"], &mut runs, &mut ids);
    take(backend, &["issue", "ls", "--no-due"], &mut runs, &mut ids);
    take(backend, &["issue", "ls", "--no-estimate"], &mut runs, &mut ids);
    take(backend, &["issue", "comment", "1", "评论乙"], &mut runs, &mut ids);
    take(backend, &["issue", "show", "1"], &mut runs, &mut ids);
    take(backend, &["issue", "ls", "--priority", "high"], &mut runs, &mut ids);
    take(backend, &["issue", "ls", "--assignee", "我"], &mut runs, &mut ids);
    take(backend, &["issue", "ls", "--assignee", "none"], &mut runs, &mut ids);
    take(backend, &["issue", "ls", "--state", "todo"], &mut runs, &mut ids);
    take(backend, &["issue", "ls", "--search", "#1"], &mut runs, &mut ids);
    take(backend, &["issue", "ls", "--unlabeled"], &mut runs, &mut ids);
    take(backend, &["issue", "ls", "--parent", "none"], &mut runs, &mut ids);
    take(backend, &["issue", "comment", "1", "临时评论"], &mut runs, &mut ids);
    let tmp_comment = ids.last().cloned().unwrap_or_default();
    take(
        backend,
        &["issue", "comment-edit", "1", tmp_comment.as_str(), "修改后的临时评论"],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &["issue", "comment-rm", "1", tmp_comment.as_str()],
        &mut runs,
        &mut ids,
    );
    take(backend, &["issue", "show", "1"], &mut runs, &mut ids);
    take(backend, &["chat", "new", "会话丙"], &mut runs, &mut ids);

    // 聊天要用上一条命令给的会话 id
    let thread = ids.last().cloned().unwrap_or_default();
    let send_args = vec!["chat", "send", thread.as_str(), "消息丁"];
    take(backend, &send_args, &mut runs, &mut ids);
    take(backend, &["chat", "new", "临时会话"], &mut runs, &mut ids);
    let temp = ids.last().cloned().unwrap_or_default();
    let rename_args = vec!["chat", "rename", temp.as_str(), "临时会话改"];
    take(backend, &rename_args, &mut runs, &mut ids);
    take(backend, &["chat", "show", temp.as_str()], &mut runs, &mut ids);
    take(backend, &["chat", "rm", temp.as_str()], &mut runs, &mut ids);

    take(backend, &["inbox", "--unread"], &mut runs, &mut ids);
    take(backend, &["inbox", "--count"], &mut runs, &mut ids);
    take(backend, &["usage"], &mut runs, &mut ids);
    // 管理对象：两种后端都应可用
    take(
        backend,
        &[
            "agent",
            "new",
            "小码",
            "--provider",
            "mcode",
            "--model",
            "demo",
            "--thinking",
            "high",
            "--mcp-config",
            r#"{"mcpServers":{"local":{"command":"echo","args":["hi"]}}}"#,
            "--concurrency",
            "5",
        ],
        &mut runs,
        &mut ids,
    );
    take(backend, &["agent", "ls"], &mut runs, &mut ids);
    take(backend, &["agent", "new", "临时码", "--provider", "mcode"], &mut runs, &mut ids);
    take(
        backend,
        &[
            "agent",
            "edit",
            "临时码",
            "--name",
            "临时改",
            "--model",
            "demo",
            "--thinking",
            "low",
            "--mcp-config",
            r#"{"mcpServers":{"remote":{"url":"https://example.com/mcp"}}}"#,
            "--concurrency",
            "2",
            "--disable",
        ],
        &mut runs,
        &mut ids,
    );
    take(backend, &["agent", "ls"], &mut runs, &mut ids);
    take(backend, &["agent", "ls", "--disabled"], &mut runs, &mut ids);
    take(
        backend,
        &[
            "agent",
            "edit",
            "临时改",
            "--enable",
            "--model",
            "none",
            "--thinking",
            "none",
            "--mcp-config",
            "none",
            "--concurrency",
            "4",
        ],
        &mut runs,
        &mut ids,
    );
    take(backend, &["agent", "ls", "--enabled"], &mut runs, &mut ids);
    take(backend, &["agent", "ls"], &mut runs, &mut ids);
    take(backend, &["agent", "rm", "临时改"], &mut runs, &mut ids);
    take(backend, &["provider", "ls"], &mut runs, &mut ids);
    take(backend, &["provider", "models", "claude"], &mut runs, &mut ids);
    take(backend, &["project", "new", "项目甲", "PJ"], &mut runs, &mut ids);
    take(backend, &["project", "ls"], &mut runs, &mut ids);
    take(
        backend,
        &[
            "project",
            "edit",
            "PJ",
            "--desc",
            "后端项目",
            "--repo",
            "https://gitlab.com/acme/backend",
            "--branch",
            "dev",
        ],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &["project", "edit", "PJ", "--desc", "后端项目改", "--repo", ""],
        &mut runs,
        &mut ids,
    );
    take(backend, &["project", "new", "临时项目", "TMP"], &mut runs, &mut ids);
    take(backend, &["project", "ls"], &mut runs, &mut ids);
    take(backend, &["project", "rm", "TMP"], &mut runs, &mut ids);
    take(backend, &["project", "ls"], &mut runs, &mut ids);
    take(backend, &["issue", "new", "临时任务", "--project", "PJ"], &mut runs, &mut ids);
    take(backend, &["issue", "rm", "PJ-1"], &mut runs, &mut ids);
    take(backend, &["issue", "ls"], &mut runs, &mut ids);
    take(
        backend,
        &["project", "doc-new", "PJ", "架构说明", "--body", "前端只读 SQLite"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["project", "docs", "PJ"], &mut runs, &mut ids);
    take(
        backend,
        &["project", "docs", "PJ", "--source", "repo"],
        &mut runs,
        &mut ids,
    );
    let doc_id = ids.last().cloned().unwrap_or_default();
    take(
        backend,
        &["project", "doc-edit", doc_id.as_str(), "--title", "架构与约定"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["project", "docs", "PJ"], &mut runs, &mut ids);
    take(
        backend,
        &["project", "doc-show", doc_id.as_str()],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &[
            "project",
            "doc-edit",
            doc_id.as_str(),
            "--body",
            "前端只读 SQLite，桌面端通过 service 读写",
            "--base-revision",
            "2",
            "--message",
            "补充桌面端",
        ],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &["project", "doc-history", doc_id.as_str()],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &["project", "doc-restore", doc_id.as_str(), "1"],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &["project", "doc-comments", doc_id.as_str()],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &[
            "project",
            "doc-comment",
            doc_id.as_str(),
            "请确认这段约定 @我",
            "--quote",
            "前端只读 SQLite",
        ],
        &mut runs,
        &mut ids,
    );
    let root_comment = pick_id(&runs.last().unwrap().output).unwrap_or_default();
    take(
        backend,
        &[
            "project",
            "doc-comment",
            doc_id.as_str(),
            "已确认",
            "--reply",
            root_comment.as_str(),
        ],
        &mut runs,
        &mut ids,
    );
    let reply_comment = pick_id(&runs.last().unwrap().output).unwrap_or_default();
    take(
        backend,
        &["project", "doc-comments", doc_id.as_str()],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &[
            "project",
            "doc-comment-edit",
            doc_id.as_str(),
            reply_comment.as_str(),
            "已确认，按这个执行",
        ],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &[
            "project",
            "doc-resolve",
            doc_id.as_str(),
            root_comment.as_str(),
        ],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &["project", "doc-comments", doc_id.as_str()],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &[
            "project",
            "doc-resolve",
            doc_id.as_str(),
            root_comment.as_str(),
            "--reopen",
        ],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &[
            "project",
            "doc-comment-rm",
            doc_id.as_str(),
            root_comment.as_str(),
        ],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &["project", "doc-comments", doc_id.as_str()],
        &mut runs,
        &mut ids,
    );
    take(backend, &["project", "doc-rm", doc_id.as_str()], &mut runs, &mut ids);
    take(backend, &["project", "docs", "PJ"], &mut runs, &mut ids);
    take(backend, &["label", "new", "紧急", "--color", "#ff0000"], &mut runs, &mut ids);
    take(backend, &["label", "ls"], &mut runs, &mut ids);
    let label_id = ids.last().cloned().unwrap_or_default();
    take(backend, &["label", "new", "临时", "--color", "#111111"], &mut runs, &mut ids);
    take(
        backend,
        &["label", "edit", "临时", "--name", "临时改", "--color", "#222222"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["label", "ls"], &mut runs, &mut ids);
    take(backend, &["label", "rm", "临时改"], &mut runs, &mut ids);
    take(backend, &["issue", "label-add", "1", "紧急"], &mut runs, &mut ids);
    take(backend, &["issue", "ls", "--label", "紧急"], &mut runs, &mut ids);
    take(backend, &["issue", "show", "1"], &mut runs, &mut ids);
    take(backend, &["issue", "label-rm", "1", "紧急"], &mut runs, &mut ids);
    take(backend, &["issue", "show", "1"], &mut runs, &mut ids);
    take(backend, &["label", "rm", label_id.as_str()], &mut runs, &mut ids);
    // 自定义属性：定义、任务值、筛选与归档
    take(
        backend,
        &[
            "property",
            "new",
            "严重度",
            "--type",
            "select",
            "--option",
            "Critical",
            "--option",
            "Major",
        ],
        &mut runs,
        &mut ids,
    );
    take(backend, &["property", "ls"], &mut runs, &mut ids);
    take(
        backend,
        &[
            "issue",
            "property",
            "set",
            "1",
            "--name",
            "严重度",
            "--value",
            "Critical",
        ],
        &mut runs,
        &mut ids,
    );
    take(backend, &["issue", "property", "ls", "1"], &mut runs, &mut ids);
    take(
        backend,
        &["issue", "ls", "--property", "严重度=Critical"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["issue", "show", "1"], &mut runs, &mut ids);
    take(
        backend,
        &[
            "issue",
            "property",
            "unset",
            "1",
            "--name",
            "严重度",
        ],
        &mut runs,
        &mut ids,
    );
    take(backend, &["issue", "show", "1"], &mut runs, &mut ids);
    take(backend, &["property", "new", "备注", "--type", "text"], &mut runs, &mut ids);
    take(
        backend,
        &["property", "edit", "备注", "--desc", "补充说明"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["property", "ls"], &mut runs, &mut ids);
    take(backend, &["property", "archive", "备注"], &mut runs, &mut ids);
    take(backend, &["property", "ls"], &mut runs, &mut ids);
    take(
        backend,
        &["property", "ls", "--include-archived"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["property", "unarchive", "备注"], &mut runs, &mut ids);
    take(backend, &["skill", "new", "写码", "--body", "只用 Rust"], &mut runs, &mut ids);
    take(backend, &["skill", "ls"], &mut runs, &mut ids);
    take(backend, &["skill", "ls", "--source", "local"], &mut runs, &mut ids);
    take(
        backend,
        &["skill", "edit", "写码", "--desc", "Rust 约定", "--tags", "rust,backend", "--disable"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["skill", "ls"], &mut runs, &mut ids);
    take(backend, &["skill", "ls", "--disabled"], &mut runs, &mut ids);
    take(backend, &["skill", "enable", "写码"], &mut runs, &mut ids);
    take(backend, &["skill", "ls", "--enabled"], &mut runs, &mut ids);
    take(backend, &["skill", "ls"], &mut runs, &mut ids);
    take(
        backend,
        &[
            "issue",
            "edit",
            "1",
            "--title",
            "任务甲改",
            "--body",
            "新的正文",
            "--priority",
            "high",
            "--due",
            "2026-12-31",
            "--estimate",
            "3",
        ],
        &mut runs,
        &mut ids,
    );
    take(backend, &["issue", "show", "1"], &mut runs, &mut ids);
    take(
        backend,
        &[
            "issue",
            "edit",
            "1",
            "--due",
            "none",
            "--estimate",
            "none",
            "--priority",
            "none",
        ],
        &mut runs,
        &mut ids,
    );
    take(backend, &["issue", "show", "1"], &mut runs, &mut ids);

    take(
        backend,
        &["squad", "new", "后端组", "--desc", "管服务端", "--leader", "我"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["squad", "ls"], &mut runs, &mut ids);
    take(backend, &["squad", "show", "后端组"], &mut runs, &mut ids);
    take(backend, &["squad", "add-member", "后端组", "小码"], &mut runs, &mut ids);
    take(backend, &["member"], &mut runs, &mut ids);
    take(
        backend,
        &["member", "new", "同事甲", "--email", "a@example.com", "--role", "member"],
        &mut runs,
        &mut ids,
    );
    let member_id = ids.last().cloned().unwrap_or_default();
    take(
        backend,
        &["member", "edit", member_id.as_str(), "--name", "同事甲改", "--role", "admin"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["member", "ls"], &mut runs, &mut ids);
    take(
        backend,
        &["member", "ls", "--role", "admin"],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &["member", "invite", "guest@example.com", "--role", "viewer"],
        &mut runs,
        &mut ids,
    );
    let inv_id = ids.last().cloned().unwrap_or_default();
    take(backend, &["member", "invitations"], &mut runs, &mut ids);
    take(
        backend,
        &["member", "accept", inv_id.as_str(), "访客"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["project", "access", "PJ"], &mut runs, &mut ids);
    take(
        backend,
        &["project", "grant", "PJ", "访客", "read"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["project", "access", "PJ"], &mut runs, &mut ids);
    take(
        backend,
        &["project", "grant", "PJ", "访客", "write"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["project", "access", "PJ"], &mut runs, &mut ids);
    take(
        backend,
        &["project", "revoke", "PJ", "访客"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["project", "access", "PJ"], &mut runs, &mut ids);
    take(backend, &["member", "agent-access", "访客"], &mut runs, &mut ids);
    take(
        backend,
        &["member", "allow-agent", "访客", "小码"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["member", "agent-access", "访客"], &mut runs, &mut ids);
    take(
        backend,
        &["member", "deny-agent", "访客", "小码"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["member", "agent-access", "访客"], &mut runs, &mut ids);
    take(backend, &["member", "rm", member_id.as_str()], &mut runs, &mut ids);
    take(backend, &["squad", "rm-member", "后端组", "小码"], &mut runs, &mut ids);
    take(backend, &["squad", "edit", "后端组", "--desc", "改描述"], &mut runs, &mut ids);
    take(
        backend,
        &["issue", "new", "小队任务", "--squad", "后端组"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["issue", "ls", "--squad", "后端组"], &mut runs, &mut ids);
    take(backend, &["issue", "show", "2"], &mut runs, &mut ids);
    take(backend, &["issue", "parent", "2", "1"], &mut runs, &mut ids);
    take(backend, &["issue", "show", "2"], &mut runs, &mut ids);
    take(
        backend,
        &["issue", "edit", "2", "--stage", "2"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["issue", "show", "2"], &mut runs, &mut ids);
    take(backend, &["issue", "subtasks", "1"], &mut runs, &mut ids);
    take(
        backend,
        &["issue", "edit", "2", "--stage", "none"],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &["issue", "edit", "2", "--stage", "1"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["issue", "subtasks", "1"], &mut runs, &mut ids);
    take(backend, &["issue", "parent", "2", "none"], &mut runs, &mut ids);
    take(backend, &["issue", "show", "2"], &mut runs, &mut ids);
    take(backend, &["issue", "subtasks", "1"], &mut runs, &mut ids);
    take(
        backend,
        &["autopilot", "new", "巡检", "--prompt", "看看构建", "--project", "PJ", "--agent", "小码", "--squad", "后端组"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["autopilot", "ls"], &mut runs, &mut ids);
    take(
        backend,
        &["autopilot", "new", "临时巡检", "--prompt", "看构建", "--cron", "0 9 * * *", "--project", "PJ"],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &[
            "autopilot",
            "edit",
            "临时巡检",
            "--name",
            "临时巡检改",
            "--cron",
            "30 8 * * *",
            "--project",
            "none",
            "--disable",
        ],
        &mut runs,
        &mut ids,
    );
    take(backend, &["autopilot", "ls"], &mut runs, &mut ids);
    take(backend, &["autopilot", "ls", "--disabled"], &mut runs, &mut ids);
    take(
        backend,
        &["autopilot", "ls", "--trigger", "cron"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["autopilot", "enable", "临时巡检改"], &mut runs, &mut ids);
    take(backend, &["autopilot", "ls", "--enabled"], &mut runs, &mut ids);
    take(backend, &["autopilot", "rm", "临时巡检改"], &mut runs, &mut ids);
    take(backend, &["autopilot", "ls"], &mut runs, &mut ids);
    let auto_id = ids.last().cloned().unwrap_or_default();
    take(backend, &["autopilot", "fire", auto_id.as_str()], &mut runs, &mut ids);
    take(backend, &["squad", "dispatch", "后端组", "1"], &mut runs, &mut ids);
    take(backend, &["squad", "rm", "后端组"], &mut runs, &mut ids);
    take(backend, &["issue", "dispatch", "1", "--agent", "小码"], &mut runs, &mut ids);

    // 集成 / 渠道 / PR 回链
    take(
        backend,
        &["integration", "new", "GitHub", "github", "--base-url", "https://api.github.com"],
        &mut runs,
        &mut ids,
    );
    let integration_id = ids.last().cloned().unwrap_or_default();
    take(backend, &["integration", "ls"], &mut runs, &mut ids);
    take(
        backend,
        &[
            "integration",
            "edit",
            integration_id.as_str(),
            "--name",
            "GitHub 企业",
            "--disable",
        ],
        &mut runs,
        &mut ids,
    );
    take(backend, &["integration", "ls"], &mut runs, &mut ids);
    take(backend, &["integration", "ls", "--disabled"], &mut runs, &mut ids);
    take(
        backend,
        &["integration", "ls", "--kind", "github"],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &["channel", "new", "研发群", "slack", "--room", "#dev", "--enable"],
        &mut runs,
        &mut ids,
    );
    let channel_id = ids.last().cloned().unwrap_or_default();
    take(backend, &["channel", "ls"], &mut runs, &mut ids);
    take(
        backend,
        &[
            "channel",
            "edit",
            channel_id.as_str(),
            "--name",
            "前端群",
            "--room",
            "",
            "--disable",
        ],
        &mut runs,
        &mut ids,
    );
    take(backend, &["channel", "ls"], &mut runs, &mut ids);
    take(backend, &["channel", "ls", "--disabled"], &mut runs, &mut ids);
    take(
        backend,
        &["channel", "ls", "--kind", "slack"],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &[
            "issue",
            "pr-add",
            "1",
            "github",
            "12",
            "https://github.com/a/b/pull/12",
            "--integration",
            integration_id.as_str(),
            "--head",
            "feat",
            "--base",
            "main",
        ],
        &mut runs,
        &mut ids,
    );
    let pr_id = ids.last().cloned().unwrap_or_default();
    take(backend, &["issue", "prs", "1"], &mut runs, &mut ids);
    take(
        backend,
        &["issue", "pr-status", "1", pr_id.as_str(), "merged"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["issue", "prs", "1"], &mut runs, &mut ids);
    take(
        backend,
        &["issue", "pr-rm", "1", pr_id.as_str()],
        &mut runs,
        &mut ids,
    );
    take(backend, &["issue", "prs", "1"], &mut runs, &mut ids);
    take(
        backend,
        &["integration", "rm", integration_id.as_str()],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &["channel", "rm", channel_id.as_str()],
        &mut runs,
        &mut ids,
    );
    take(backend, &["usage", "--by-agent"], &mut runs, &mut ids);
    take(
        backend,
        &["usage", "--by-issue", "--limit", "3"],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &["issue", "rel-add", "1", "2", "--kind", "blocks"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["issue", "rels", "1"], &mut runs, &mut ids);
    take(backend, &["issue", "rels", "2"], &mut runs, &mut ids);
    take(backend, &["issue", "blockers", "2"], &mut runs, &mut ids);
    take(backend, &["issue", "ls", "--blocked"], &mut runs, &mut ids);
    take(
        backend,
        &["issue", "rel-rm", "1", "2", "--kind", "blocks"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["issue", "rels", "1"], &mut runs, &mut ids);
    take(
        backend,
        &[
            "issue",
            "new",
            "带上字段",
            "--parent",
            "1",
            "--stage",
            "2",
            "--due",
            "2026-12-31",
            "--estimate",
            "2",
        ],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &["issue", "ls", "--parent", "1"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["runtime", "ls"], &mut runs, &mut ids);
    take(backend, &["runtime", "detect"], &mut runs, &mut ids);
    take(backend, &["workspace", "ls"], &mut runs, &mut ids);
    take(backend, &["workspace", "info"], &mut runs, &mut ids);
    let created = backend.run(&["issue", "new", "移动项目任务"]);
    let from_key = created
        .output
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .trim_start_matches('#')
        .to_string();
    runs.push(created);
    take(
        backend,
        &["issue", "project", from_key.as_str(), "PJ"],
        &mut runs,
        &mut ids,
    );
    // 让自动触发的运行先收尾，避免本机同步跑完而远程还在跑造成状态对比抖动
    std::thread::sleep(std::time::Duration::from_millis(1000));
    take(backend, &["issue", "show", "PJ-1"], &mut runs, &mut ids);
    take(backend, &["project", "doc-sync", "PJ"], &mut runs, &mut ids);
    take(backend, &["project", "docs", "PJ"], &mut runs, &mut ids);
    take(backend, &["search", "开发指南"], &mut runs, &mut ids);
    take(
        backend,
        &["search", "开发指南", "--kind", "docs"],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &[
            "issue",
            "review",
            "PJ-1",
            "comment",
            "--body",
            "记录一条评审意见",
        ],
        &mut runs,
        &mut ids,
    );
    take(backend, &["issue", "show", "PJ-1"], &mut runs, &mut ids);
    take(
        backend,
        &["state", "edit", "in_review", "--name", "待验收"],
        &mut runs,
        &mut ids,
    );
    take(
        backend,
        &["state", "move", "in_review", "up"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["issue", "move", "1", "待验收"], &mut runs, &mut ids);
    // 状态库与项目工作流
    take_states(backend, &["state", "ls"], &mut runs, &mut ids);
    take(
        backend,
        &["state", "new", "阻断", "--category", "backlog", "--color", "#ff0000"],
        &mut runs,
        &mut ids,
    );
    take_states(backend, &["state", "ls"], &mut runs, &mut ids);
    take(backend, &["project", "workflow", "PJ"], &mut runs, &mut ids);
    take(
        backend,
        &[
            "project",
            "workflow",
            "PJ",
            "--states",
            "待办,排队,执行中,待验收,已完成,已取消,阻断",
        ],
        &mut runs,
        &mut ids,
    );
    take(backend, &["project", "workflow", "PJ"], &mut runs, &mut ids);
    take(
        backend,
        &["project", "workflow", "PJ", "--reset"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["project", "workflow", "PJ"], &mut runs, &mut ids);
    take(backend, &["state", "rm", "阻断"], &mut runs, &mut ids);
    take_states(backend, &["state", "ls"], &mut runs, &mut ids);
    // 保存视图：创建、列表、查看、编辑、套用、内置视图与删除
    take(
        backend,
        &[
            "view",
            "new",
            "巡检视图",
            "--query",
            r#"{"search":"任务"}"#,
            "--display",
            r#"{"viewMode":"list"}"#,
        ],
        &mut runs,
        &mut ids,
    );
    take(backend, &["view", "ls"], &mut runs, &mut ids);
    take(backend, &["view", "show", "巡检视图"], &mut runs, &mut ids);
    take(
        backend,
        &[
            "view",
            "edit",
            "巡检视图",
            "--name",
            "巡检视图改",
            "--visibility",
            "workspace",
        ],
        &mut runs,
        &mut ids,
    );
    take(backend, &["view", "ls"], &mut runs, &mut ids);
    take(
        backend,
        &["issue", "ls", "--view", "巡检视图改"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["issue", "ls", "--view", "my_work"], &mut runs, &mut ids);
    take(backend, &["view", "show", "my_work"], &mut runs, &mut ids);
    take(
        backend,
        &["view", "rm", "巡检视图改"],
        &mut runs,
        &mut ids,
    );
    take(backend, &["view", "ls"], &mut runs, &mut ids);
    // 批量编辑与撤销
    take(
        backend,
        &[
            "issue",
            "batch",
            "1",
            "2",
            "--state",
            "done",
            "--priority",
            "high",
            "--assignee",
            "我",
            "--stage",
            "1",
        ],
        &mut runs,
        &mut ids,
    );
    take(backend, &["issue", "batches"], &mut runs, &mut ids);
    take(backend, &["issue", "show", "1"], &mut runs, &mut ids);
    take(backend, &["issue", "show", "2"], &mut runs, &mut ids);
    take(backend, &["issue", "undo", "last"], &mut runs, &mut ids);
    take(backend, &["issue", "batches"], &mut runs, &mut ids);
    take(backend, &["issue", "show", "1"], &mut runs, &mut ids);
    take(backend, &["issue", "show", "2"], &mut runs, &mut ids);
    // 任务订阅
    take(backend, &["issue", "subscribe", "1"], &mut runs, &mut ids);
    take(backend, &["issue", "subscribers", "1"], &mut runs, &mut ids);
    take(backend, &["issue", "unsubscribe", "1"], &mut runs, &mut ids);
    take(backend, &["issue", "subscribers", "1"], &mut runs, &mut ids);
    take(backend, &["issue", "subscribe", "1"], &mut runs, &mut ids);
    // 任务创建体验：标题可省略，创建时可指定状态与自定义属性
    take(
        backend,
        &["issue", "new", "--body", "自动标题建任务"],
        &mut runs,
        &mut ids,
    );
    let created = backend.run(&[
        "issue",
        "new",
        "创建即写属性",
        "--body",
        "创建时写入",
        "--state",
        "in_progress",
        "--property",
        "严重度=Major",
        "--property",
        "备注=创建即写",
    ]);
    let created_key = created
        .output
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .trim_start_matches('#')
        .to_string();
    runs.push(created);
    take(
        backend,
        &["issue", "show", created_key.as_str()],
        &mut runs,
        &mut ids,
    );
    // 附件与交付物：描述附件上传/下载/删除，评论文件按同名同类型归为版本
    let added = backend.run(&[
        "issue",
        "attachment",
        "add",
        "1",
        "drafts/report.txt",
    ]);
    let attachment_id = added
        .output
        .split_whitespace()
        .find(|word| word.starts_with("att_"))
        .unwrap_or_default()
        .to_string();
    remember_ids(&added.output, &mut ids);
    runs.push(added);
    take_attachments(
        backend,
        &["issue", "attachment", "ls", "1"],
        &mut runs,
        &mut ids,
    );
    take_attachments(
        backend,
        &["issue", "deliverables", "1"],
        &mut runs,
        &mut ids,
    );
    take_attachments(
        backend,
        &[
            "issue",
            "attachment",
            "download",
            attachment_id.as_str(),
            "--output",
            "downloaded.txt",
        ],
        &mut runs,
        &mut ids,
    );
    take_attachments(
        backend,
        &[
            "issue",
            "comment",
            "1",
            "交付物第一版",
            "--file",
            "drafts/report.txt",
        ],
        &mut runs,
        &mut ids,
    );
    take_attachments(
        backend,
        &[
            "issue",
            "comment",
            "1",
            "交付物第二版",
            "--file",
            "final/report.txt",
        ],
        &mut runs,
        &mut ids,
    );
    take_attachments(
        backend,
        &["issue", "deliverables", "1"],
        &mut runs,
        &mut ids,
    );
    take_attachments(
        backend,
        &[
            "issue",
            "attachment",
            "rm",
            attachment_id.as_str(),
        ],
        &mut runs,
        &mut ids,
    );
    take_attachments(
        backend,
        &["issue", "attachment", "ls", "1"],
        &mut runs,
        &mut ids,
    );

    (runs, ids)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn 本地与远程后端给出同样的结果() {
    let dir = std::env::temp_dir().join(format!("teamai-parity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    make_repo(&repo);
    let docs_dir = repo.join(".teamai").join("docs");
    std::fs::create_dir_all(&docs_dir).unwrap();
    std::fs::write(docs_dir.join("guide.md"), "开发指南\n先跑测试\n").unwrap();
    std::fs::create_dir_all(repo.join("drafts")).unwrap();
    std::fs::create_dir_all(repo.join("final")).unwrap();
    std::fs::write(repo.join("drafts").join("report.txt"), "draft report v1\n").unwrap();
    std::fs::write(repo.join("final").join("report.txt"), "final report v2\n").unwrap();

    // ---- 本机侧：命令行自己开库
    let local_db = dir.join("local.db");
    let local_team = Team::bootstrap(
        &local_db,
        TeamConfig {
            repo: repo.clone(),
            worktree_root: dir.join("local-worktrees"),
            ..Default::default()
        },
    )
    .unwrap();
    let local_inbox = teamai_core::collab::InboxItem::new(
        local_team.workspace().id,
        local_team.me().id,
        teamai_core::collab::InboxKind::Subscribed,
        "订阅通知",
    );
    local_team.store().insert_inbox(&local_inbox).unwrap();

    let local = Backend::Local {
        db: local_db.clone(),
        cwd: repo.clone(),
    };

    // ---- 远程侧：测试进程里开库并起服务
    let remote_db = dir.join("remote.db");
    let team = Team::bootstrap(
        &remote_db,
        TeamConfig {
            repo: repo.clone(),
            worktree_root: dir.join("server-worktrees"),
            permission_timeout: Duration::from_secs(10),
            ..Default::default()
        },
    )
    .unwrap();
    let remote_inbox = teamai_core::collab::InboxItem::new(
        team.workspace().id,
        team.me().id,
        teamai_core::collab::InboxKind::Subscribed,
        "订阅通知",
    );
    team.store().insert_inbox(&remote_inbox).unwrap();

    let router = teamai_server::app(team.clone(), TOKEN);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let remote = Backend::Remote {
        base: format!("http://{addr}"),
        cwd: repo.clone(),
    };

    // ---- 两边跑同一串命令
    let (local_runs, mut local_ids) = drive(&local);
    let (remote_runs, mut remote_ids) = drive(&remote);
    // 成员编号两边各自生成，输出里出现时也要抹掉
    local_ids.extend(local_team.members().unwrap().iter().map(|m| m.id.to_string()));
    remote_ids.extend(team.members().unwrap().iter().map(|m| m.id.to_string()));

    assert_eq!(
        local_runs.len(),
        remote_runs.len(),
        "两边跑的命令条数应当一样"
    );
    for (l, r) in local_runs.iter().zip(remote_runs.iter()) {
        assert_eq!(
            scrub(&l.label, &local_ids),
            scrub(&r.label, &remote_ids),
            "命令顺序应当一致"
        );
        let ls = scrub(&l.output, &local_ids);
        let rs = scrub(&r.output, &remote_ids);
        assert_eq!(
            ls, rs,
            "命令「{}」两种后端输出不一致\n本机：\n{ls}\n远程：\n{rs}",
            l.label
        );
    }

    // 成员列表要明确显示所属小队，不能两边一起漏掉也算过
    let member_run = local_runs
        .iter()
        .find(|r| r.label == "member")
        .expect("应当跑过 member");
    assert!(
        member_run.output.contains("· 小队 后端组"),
        "成员输出应显示所属小队：{}",
        member_run.output
    );

    // ---- 再比真实数据：两边的会话与消息应当一模一样
    let local_threads = local_team.threads().unwrap();
    let remote_threads = team.threads().unwrap();
    assert_eq!(local_threads.len(), 1, "本机应当有一个会话");
    assert_eq!(remote_threads.len(), 1, "服务端应当有一个会话");
    assert_eq!(local_threads[0].title, remote_threads[0].title);

    let local_msgs = local_team.messages(local_threads[0].id, 50).unwrap();
    let remote_msgs = team.messages(remote_threads[0].id, 50).unwrap();
    assert_eq!(local_msgs.len(), remote_msgs.len(), "消息条数应当一致");
    assert_eq!(local_msgs[0].body, remote_msgs[0].body);

    // 任务与评论也要一致（现在有多条任务，按标题找第一条）
    let local_issues = local_team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap();
    let remote_issues = team
        .issues(&teamai_store::IssueFilter::default())
        .unwrap();
    assert_eq!(local_issues.len(), remote_issues.len());
    let local_first = local_issues
        .iter()
        .find(|i| i.title == "任务甲改")
        .expect("本机应有「任务甲改」");
    let remote_first = remote_issues
        .iter()
        .find(|i| i.title == "任务甲改")
        .expect("服务端应有「任务甲改」");
    assert_eq!(local_first.body, remote_first.body);
    let local_extra = local_issues
        .iter()
        .find(|i| i.title == "带上字段")
        .expect("本机应有带字段创建的任务");
    let remote_extra = remote_issues
        .iter()
        .find(|i| i.title == "带上字段")
        .expect("服务端应有带字段创建的任务");
    assert_eq!(local_extra.parent, Some(local_first.id));
    assert_eq!(remote_extra.parent, Some(remote_first.id));
    assert_eq!(local_extra.due_at, teamai_core::time::parse_date_ms("2026-12-31"));
    assert_eq!(local_extra.due_at, remote_extra.due_at);
    assert_eq!(local_extra.estimate, Some(2));
    assert_eq!(local_extra.estimate, remote_extra.estimate);

    let local_comments = local_team.comments(local_first.id, 20).unwrap();
    let remote_comments = team.comments(remote_first.id, 20).unwrap();
    assert_eq!(local_comments.len(), remote_comments.len());
    assert_eq!(local_comments[0].body, remote_comments[0].body);

    // 派活：两边都应当留下运行记录
    let local_runs = local_team.runs(local_first.id, 10).unwrap();
    let remote_runs = team.runs(remote_first.id, 10).unwrap();
    assert!(!local_runs.is_empty(), "本机应当有运行记录");
    assert!(!remote_runs.is_empty(), "服务端应当有运行记录");
    assert_eq!(
        std::fs::read_to_string(repo.join("downloaded.txt")).unwrap(),
        "draft report v1\n",
        "CLI 下载的附件内容应与上传时一致"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn 远程模式管理工作区() {
    let dir = std::env::temp_dir().join(format!(
        "teamai-workspace-cli-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let team = Team::bootstrap(
        dir.join("remote.db"),
        TeamConfig {
            repo: dir.clone(),
            worktree_root: dir.join("wt"),
            ..Default::default()
        },
    )
    .unwrap();
    let router = teamai_server::app(team.clone(), TOKEN);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let remote = Backend::Remote {
        base: format!("http://{addr}"),
        cwd: dir.clone(),
    };
    let original = team.workspace().clone();

    let out = remote.run(&["workspace", "new", "二队", "--slug", "team-b"]);
    assert!(out.output.contains("team-b"), "{}", out.output);
    assert!(out.output.contains("二队"), "{}", out.output);
    let out = remote.run(&[
        "workspace",
        "edit",
        "team-b",
        "--name",
        "二队改",
        "--slug",
        "team-b2",
    ]);
    assert!(out.output.contains("二队改"), "{}", out.output);
    assert!(out.output.contains("team-b2"), "{}", out.output);
    let out = remote.run(&["workspace", "ls"]);
    assert!(out.output.contains("二队改"), "{}", out.output);
    assert!(out.output.contains("我的团队"), "{}", out.output);
    let out = remote.run(&["workspace", "switch", "team-b2"]);
    assert!(out.output.contains("已切换到工作区"), "{}", out.output);
    assert_eq!(team.workspace().slug, "team-b2");
    let out = remote.run(&["workspace", "info"]);
    assert!(out.output.contains("二队改"), "{}", out.output);
    let out = remote.run(&["workspace", "switch", &original.id.to_string()]);
    assert!(out.output.contains("已切换到工作区"), "{}", out.output);
    assert_eq!(team.workspace().id, original.id);
    let out = remote.run(&["workspace", "rm", "team-b2"]);
    assert!(out.output.contains("已删除工作区"), "{}", out.output);
    let out = remote.run(&["workspace", "ls"]);
    assert!(!out.output.contains("team-b2"), "{}", out.output);
    assert_eq!(team.workspaces().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 远程模式下不能用本机专属命令，报错要说清楚是哪个命令。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn 远程模式拒绝本机专属命令并说明原因() {
    let dir = std::env::temp_dir().join(format!("teamai-parity-err-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    make_repo(&repo);

    let team = Team::bootstrap(
        &dir.join("remote.db"),
        TeamConfig {
            repo: repo.clone(),
            worktree_root: dir.join("wt"),
            ..Default::default()
        },
    )
    .unwrap();
    let router = teamai_server::app(Arc::clone(&team), TOKEN);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let out = Command::new(env!("CARGO_BIN_EXE_teamai"))
        .current_dir(&repo)
        .arg("--server")
        .arg(format!("http://{addr}"))
        .arg("--token")
        .arg(TOKEN)
        .arg("mcp")
        .output()
        .unwrap();
    assert!(!out.status.success(), "本机专属命令在远程模式下应当失败");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("mcp") && err.contains("--server"),
        "报错要说清楚是哪个命令、怎么改：{err}"
    );

    // 令牌不对也要被挡住
    let out = Command::new(env!("CARGO_BIN_EXE_teamai"))
        .current_dir(&repo)
        .arg("--server")
        .arg(format!("http://{addr}"))
        .arg("--token")
        .arg("wrong-token")
        .arg("issue")
        .arg("ls")
        .output()
        .unwrap();
    assert!(!out.status.success(), "错误令牌应当被拒绝");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 起一个本地 Webhook 接收器，返回地址与收到的 JSON 队列。
async fn start_hook() -> (
    String,
    tokio::sync::mpsc::UnboundedReceiver<serde_json::Value>,
) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let hook = axum::Router::new().route(
        "/hook",
        axum::routing::post(move |axum::Json(payload): axum::Json<serde_json::Value>| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(payload);
                axum::http::StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, hook).await;
    });
    (format!("http://{addr}/hook"), rx)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn webhook渠道推送本机与远程() {
    let dir = std::env::temp_dir().join(format!("teamai-webhook-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let repo = dir.join("repo");
    make_repo(&repo);

    let (local_url, mut local_rx) = start_hook().await;
    let (remote_url, mut remote_rx) = start_hook().await;

    let local_db = dir.join("local.db");
    let local_team = Team::bootstrap(
        &local_db,
        TeamConfig {
            repo: repo.clone(),
            worktree_root: dir.join("local-worktrees"),
            ..Default::default()
        },
    )
    .unwrap();
    let mut local_channel = teamai_core::integration::Channel::new(
        local_team.workspace().id,
        teamai_core::integration::ChannelKind::Webhook,
        "钩子",
    );
    local_channel.room = Some(local_url);
    local_channel.enabled = true;
    local_team.create_channel(local_channel).unwrap();

    let remote_team = Team::bootstrap(
        &dir.join("remote.db"),
        TeamConfig {
            repo: repo.clone(),
            worktree_root: dir.join("remote-worktrees"),
            ..Default::default()
        },
    )
    .unwrap();
    let mut remote_channel = teamai_core::integration::Channel::new(
        remote_team.workspace().id,
        teamai_core::integration::ChannelKind::Webhook,
        "钩子",
    );
    remote_channel.room = Some(remote_url);
    remote_channel.enabled = true;
    remote_team.create_channel(remote_channel).unwrap();

    let router = teamai_server::app(Arc::clone(&remote_team), TOKEN);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let out = Command::new(env!("CARGO_BIN_EXE_teamai"))
        .current_dir(&repo)
        .arg("--db")
        .arg(&local_db)
        .args(["channel", "notify", "钩子", "本机", "消息"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("已推送到 钩子（Webhook）"));
    let payload = tokio::time::timeout(Duration::from_secs(3), local_rx.recv())
        .await
        .expect("本机应收到推送")
        .unwrap();
    assert_eq!(payload["text"], "本机 消息");

    let out = Command::new(env!("CARGO_BIN_EXE_teamai"))
        .current_dir(&repo)
        .arg("--server")
        .arg(format!("http://{addr}"))
        .arg("--token")
        .arg(TOKEN)
        .args(["channel", "notify", "钩子", "远程", "消息"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("已推送到 钩子（Webhook）"));
    let payload = tokio::time::timeout(Duration::from_secs(3), remote_rx.recv())
        .await
        .expect("远程应收到推送")
        .unwrap();
    assert_eq!(payload["text"], "远程 消息");
    assert_eq!(payload["channel"], "钩子");

    // 收件箱单条已读：本机与远程
    let local_item = teamai_core::collab::InboxItem::new(
        local_team.workspace().id,
        local_team.me().id,
        teamai_core::collab::InboxKind::Assigned,
        "本机待读",
    );
    local_team.store().insert_inbox(&local_item).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_teamai"))
        .current_dir(&repo)
        .arg("--db")
        .arg(&local_db)
        .args(["inbox", "--unread"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains(&local_item.id.to_string()));
    let out = Command::new(env!("CARGO_BIN_EXE_teamai"))
        .current_dir(&repo)
        .arg("--db")
        .arg(&local_db)
        .args(["inbox", "read", &local_item.id.to_string()])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("已读"));
    assert!(local_team.inbox(true, 10).unwrap().is_empty());

    let remote_item = teamai_core::collab::InboxItem::new(
        remote_team.workspace().id,
        remote_team.me().id,
        teamai_core::collab::InboxKind::Assigned,
        "远程待读",
    );
    remote_team.store().insert_inbox(&remote_item).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_teamai"))
        .current_dir(&repo)
        .arg("--server")
        .arg(format!("http://{addr}"))
        .arg("--token")
        .arg(TOKEN)
        .args(["inbox", "read", &remote_item.id.to_string()])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(remote_team.inbox(true, 10).unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 本机模式管理工作区_默认不被新建或改名抢占() {
    let dir = std::env::temp_dir().join(format!(
        "teamai-workspace-local-cli-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("local.db");
    let backend = Backend::Local {
        db: db.clone(),
        cwd: dir.clone(),
    };

    let out = backend.run(&["workspace", "new", "二队", "--slug", "team-b"]);
    assert!(out.output.contains("team-b"), "{}", out.output);
    let out = backend.run(&["workspace", "ls"]);
    let primary_line = out
        .output
        .lines()
        .find(|l| l.contains("我的团队"))
        .unwrap_or_else(|| panic!("应有默认工作区，实际：{}", out.output));
    assert!(primary_line.contains('*'), "默认应仍是最早工作区：{}", out.output);
    assert!(out.output.contains("二队"), "{}", out.output);
    let out = backend.run(&["workspace", "info"]);
    assert!(out.output.contains("工作区  我的团队"), "{}", out.output);

    let out = backend.run(&[
        "workspace",
        "edit",
        "team-b",
        "--name",
        "二队改",
        "--slug",
        "team-b2",
    ]);
    assert!(out.output.contains("二队改"), "{}", out.output);
    let out = backend.run(&["workspace", "info"]);
    assert!(
        out.output.contains("工作区  我的团队"),
        "改名别的工作区不应抢占默认：{}",
        out.output
    );
    let out = backend.run(&["workspace", "rm", "team-b2"]);
    assert!(out.output.contains("已删除工作区"), "{}", out.output);
    let out = backend.run(&["workspace", "ls"]);
    assert!(!out.output.contains("team-b2"), "{}", out.output);

    let team = Team::bootstrap(
        &db,
        TeamConfig {
            repo: dir.clone(),
            worktree_root: dir.join("wt"),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(team.workspaces().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}
