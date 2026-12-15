//! teamai CLI：命令行下把整条链路跑通（GUI 之外的另一个入口）。
//!
//! 所有命令都调 `teamai-service`，不直接碰数据库，
//! 因此状态校验、活动流、事件广播与界面上完全一致。
//!
//! 加了 `--server <URL>` 就走 HTTP：issue / comment / dispatch / inbox / chat
//! 与本地模式跑的是同一段命令代码（见 [`backend::Ctx`]），只是数据来源换成服务端。

mod backend;
mod remote;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use teamai_core::exec::{ReviewVerdict, RunLogEntry, RunLogKind};
use teamai_core::ids::LabelId;
use teamai_core::issue::{Issue, IssuePriority};
use teamai_core::workflow::StateCategory;
use teamai_service::{NewIssue, Team, TeamConfig};
use teamai_store::IssueFilter;

use backend::Ctx;

pub(crate) type CliResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn main() -> CliResult {
    let mut argv: Vec<String> = std::env::args().skip(1).collect();

    // mcp 走 stdio：stdout 是协议通道，日志一律改走 stderr，
    // 否则一行 INFO 就能把客户端读到的 JSON 打断。
    // 注意 --db 可能排在前面，所以要看「包含 mcp」而不是只看第一个
    // 日志一律走 stderr：stdout 是命令的输出通道，
    // 混进一行 WARN 就会把 `teamai issue ls | grep` 这类用法搅乱。
    // mcp 更严格——stdout 是 JSON-RPC 协议通道，一行 INFO 就能把协议打断。
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_writer(std::io::stderr)
        .init();

    // 全局参数：--server <URL> / --token <TOKEN> / --db <path>
    // --server 走 HTTP，不再打开本机库；--token 此时才是全局参数，
    // 否则留给 `serve` 子命令自己解析，免得把它的令牌提前吃掉。
    let mut server = None;
    if let Some(pos) = argv.iter().position(|a| a == "--server") {
        if pos + 1 >= argv.len() {
            return Err("--server 需要一个地址，例如 http://127.0.0.1:8787".into());
        }
        server = Some(argv.remove(pos + 1));
        argv.remove(pos);
    }
    let mut token = std::env::var("TEAMAI_TOKEN").ok();
    if server.is_some()
        && let Some(pos) = argv.iter().position(|a| a == "--token")
    {
        if pos + 1 >= argv.len() {
            return Err("--token 需要一个值".into());
        }
        token = Some(argv.remove(pos + 1));
        argv.remove(pos);
    }

    let mut db = default_db_path();
    if let Some(pos) = argv.iter().position(|a| a == "--db") {
        if pos + 1 >= argv.len() {
            return Err("--db 需要一个路径".into());
        }
        db = PathBuf::from(argv.remove(pos + 1));
        argv.remove(pos);
    }

    if argv.is_empty() || argv[0] == "-h" || argv[0] == "--help" {
        print_help();
        return Ok(());
    }

    let rt = tokio::runtime::Runtime::new()?;
    let ctx = match server {
        Some(url) => Ctx::remote(&url, token.as_deref().unwrap_or_default())?,
        None => {
            if let Some(parent) = db.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let repo = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let config = TeamConfig {
                worktree_root: repo.join(".teamai").join("worktrees"),
                repo,
                ..Default::default()
            };
            Ctx::local(Team::bootstrap(&db, config)?)
        }
    };

    let command = argv[0].clone();
    let args = &argv[1..];
    match command.as_str() {
        "issue" => cmd_issue(&ctx, &rt, args),
        "chat" => cmd_chat(&ctx, &rt, args),
        "inbox" => cmd_inbox(&ctx, args),
        "ws" | "workspace" => cmd_workspace(ctx.team("workspace")?),
        "agent" => cmd_agent(&ctx, args),
        "project" => cmd_project(&ctx, args),
        "member" => cmd_member(&ctx),
        "label" => cmd_label(&ctx, args),
        "skill" => cmd_skill(&ctx, args),
        "squad" => cmd_squad(&ctx, &rt, args),
        "autopilot" => cmd_autopilot(&ctx, &rt, args),
        "mcp" => cmd_mcp(ctx.team("mcp")?, &rt),
        "serve" => cmd_serve(ctx.team("serve")?, &rt, args),
        "run" => cmd_run(&ctx, &rt, args),
        "logs" => cmd_logs(&ctx, args),
        "usage" => cmd_usage(&ctx),
        other => return Err(format!("未知命令：{other}（用 --help 看用法）").into()),
    }
}

// ---------------------------------------------------------------- 参数

struct Args<'a> {
    raw: &'a [String],
}

impl<'a> Args<'a> {
    fn new(raw: &'a [String]) -> Self {
        Self { raw }
    }

    fn has(&self, name: &str) -> bool {
        self.raw.iter().any(|a| a == name)
    }

    fn opt(&self, name: &str) -> Option<String> {
        let pos = self.raw.iter().position(|a| a == name)?;
        self.raw.get(pos + 1).cloned()
    }

    /// 位置参数（跳过所有 `--flag value` 与其值）。
    fn positional(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut skip = false;
        for arg in self.raw {
            if skip {
                skip = false;
                continue;
            }
            if arg.starts_with("--") {
                skip = true;
                continue;
            }
            out.push(arg.clone());
        }
        out
    }

    fn pos(&self, i: usize) -> Option<String> {
        self.positional().get(i).cloned()
    }
}

// ---------------------------------------------------------------- 工作区

fn cmd_workspace(team: &Arc<Team>) -> CliResult {
    let ws = team.workspace();
    let usage = team.usage_total()?;
    println!("工作区  {}（{}）", ws.name, ws.slug);
    println!("我      {}", team.me().name);
    println!("仓库    {}", team.repo().display());
    println!(
        "任务    {} 个（未关闭 {}）",
        team.issues(&IssueFilter::default())?.len(),
        team.open_issues()?.len()
    );
    println!("智能体  {} 个", team.agents()?.len());
    println!(
        "累计    {} tok · ${:.4}",
        usage.total_tokens(),
        usage.cost_usd()
    );
    println!(
        "状态列  {}",
        team.states()?
            .iter()
            .map(|s| s.name.clone())
            .collect::<Vec<_>>()
            .join(" / ")
    );
    Ok(())
}

// ---------------------------------------------------------------- 任务

fn cmd_issue(ctx: &Ctx, rt: &tokio::runtime::Runtime, raw: &[String]) -> CliResult {
    let sub = raw.first().map(|s| s.as_str()).unwrap_or("ls");
    let args = Args::new(if raw.is_empty() { raw } else { &raw[1..] });

    match sub {
        "new" => {
            let title = args.pos(0).ok_or(
                "用法：teamai issue new <标题> [--body 正文] [--project 短码] [--squad 小队] [--priority high] [--assignee 名字]",
            )?;
            let mut new = NewIssue::new(title);
            if let Some(body) = args.opt("--body") {
                new.body = body;
            }
            if let Some(key) = args.opt("--project") {
                new.project_id = Some(backend::find_project(ctx, &key)?.id);
            }
            if let Some(squad) = args.opt("--squad") {
                new.squad_id = Some(backend::find_squad(ctx, &squad)?.id);
            }
            if let Some(p) = args.opt("--priority") {
                new.priority = parse_priority(&p)?;
            }
            if let Some(name) = args.opt("--assignee") {
                new.assignee = Some(backend::find_member(ctx, &name)?.id);
            }
            let issue = ctx.create_issue(new)?;
            let lookup = ctx.lookup()?;
            println!("{}  {}", lookup.issue_key(&issue), issue.title);
            Ok(())
        }
        "ls" | "list" => {
            let filter = IssueFilter {
                open_only: args.has("--open"),
                search: args.opt("--search"),
                project_id: match args.opt("--project") {
                    Some(k) => Some(backend::find_project(ctx, &k)?.id),
                    None => None,
                },
                squad_id: match args.opt("--squad") {
                    Some(k) => Some(backend::find_squad(ctx, &k)?.id),
                    None => None,
                },
                ..Default::default()
            };
            let issues = ctx.issues(&filter)?;
            if issues.is_empty() {
                println!("（没有任务）");
                return Ok(());
            }
            let lookup = ctx.lookup()?;
            for issue in &issues {
                println!("{}", issue_line(issue, &lookup));
            }
            Ok(())
        }
        "show" => {
            let issue = backend::find_issue(
                ctx,
                &args.pos(0).ok_or("用法：teamai issue show <KEY>")?,
            )?;
            let lookup = ctx.lookup()?;
            println!("{}  {}", lookup.issue_key(&issue), issue.title);
            println!(
                "状态 {} · 优先级 {} · 负责人 {}",
                lookup.state(issue.state_id),
                issue.priority.label(),
                lookup.member(issue.assignee)
            );
            if let Some(sid) = issue.squad_id
                && let Ok(squads) = ctx.squads()
                && let Some(squad) = squads.iter().find(|s| s.id == sid)
            {
                println!("小队 {}", squad.name);
            }
            if !issue.body.trim().is_empty() {
                println!("\n{}", issue.body.trim());
            }

            let runs = ctx.runs(issue.id, 5)?;
            if !runs.is_empty() {
                println!("\n运行：");
                for run in &runs {
                    println!(
                        "  {}  {}  {}s  {} tok",
                        run.id,
                        run.status.label(),
                        run.elapsed_ms() / 1000,
                        run.usage.total_tokens()
                    );
                }
            }

            let comments = ctx.comments(issue.id, 20)?;
            if !comments.is_empty() {
                println!("\n评论：");
                for c in &comments {
                    println!("  {} · {}", lookup.member(c.author), c.body);
                }
            }

            let activities = ctx.activities(issue.id, 20).unwrap_or_default();
            if !activities.is_empty() {
                println!("\n动态：");
                for a in &activities {
                    println!("  {}", a.kind.summary(|id| lookup.state(id)));
                }
            }
            Ok(())
        }
        "move" => {
            let issue = backend::find_issue(
                ctx,
                &args.pos(0).ok_or("用法：teamai issue move <KEY> <状态>")?,
            )?;
            let target = args.pos(1).ok_or("缺少目标状态")?;
            let category = parse_category(&target).ok_or_else(|| format!("未知状态：{target}"))?;
            let moved = ctx.move_issue_to(issue.id, category)?;
            let lookup = ctx.lookup()?;
            println!(
                "{} → {}",
                lookup.issue_key(&moved),
                lookup.state(moved.state_id)
            );
            Ok(())
        }
        "assign" => {
            let issue = backend::find_issue(
                ctx,
                &args.pos(0).ok_or("用法：teamai issue assign <KEY> <名字|none>")?,
            )?;
            let who = args.pos(1).ok_or("缺少负责人")?;
            let assignee = if who == "none" || who == "-" {
                None
            } else {
                Some(backend::find_member(ctx, &who)?.id)
            };
            ctx.assign(issue.id, assignee)?;
            let lookup = ctx.lookup()?;
            println!("已更新负责人：{}", lookup.member(assignee));
            Ok(())
        }
        "comment" => {
            let issue = backend::find_issue(
                ctx,
                &args.pos(0).ok_or("用法：teamai issue comment <KEY> <正文>")?,
            )?;
            let body = args.pos(1).ok_or("缺少评论内容")?;
            let (_comment, relayed) = ctx.comment(issue.id, &body, rt)?;
            if relayed.is_empty() {
                println!("已评论");
            } else {
                println!("已评论；@ 接力给 {}", relayed.join("、"));
            }
            Ok(())
        }
        "review" => {
            let issue = backend::find_issue(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai issue review <KEY> approve|changes|comment")?,
            )?;
            let verdict = match args.pos(1).as_deref() {
                Some("approve" | "ok" | "通过") => ReviewVerdict::Approved,
                Some("changes" | "reject" | "打回") => ReviewVerdict::ChangesRequested,
                Some("comment" | "意见") => ReviewVerdict::Commented,
                other => {
                    return Err(format!("未知评审结论：{}", other.unwrap_or("(空)")).into());
                }
            };
            let body = args.opt("--body").unwrap_or_default();
            ctx.submit_review(issue.id, verdict, &body)?;
            println!("评审已提交：{}", verdict.label());
            Ok(())
        }
        "dispatch" => {
            let issue = backend::find_issue(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai issue dispatch <KEY> [--agent 名字]")?,
            )?;
            let agent = backend::pick_agent(ctx, args.opt("--agent"))?;
            let run = ctx.dispatch(issue.id, agent.id, rt)?;
            println!("已派给 {}，运行 {}", agent.name, run);
            Ok(())
        }
        "cancel" => {
            let issue = backend::find_issue(
                ctx,
                &args.pos(0).ok_or("用法：teamai issue cancel <KEY>")?,
            )?;
            let run = ctx
                .runs(issue.id, 5)?
                .into_iter()
                .find(|r| !r.status.is_terminal())
                .ok_or("这个任务没有在跑的运行")?;
            if ctx.cancel_run(run.id)? {
                println!("已请求取消 {}", run.id);
            } else {
                println!("这次运行已经结束");
            }
            Ok(())
        }
        other => Err(format!("未知子命令：issue {other}").into()),
    }
}

// ---------------------------------------------------------------- 智能体

fn cmd_agent(ctx: &Ctx, raw: &[String]) -> CliResult {
    let sub = raw.first().map(|s| s.as_str()).unwrap_or("ls");
    let args = Args::new(if raw.is_empty() { raw } else { &raw[1..] });
    match sub {
        "new" => {
            let name = args
                .pos(0)
                .ok_or("用法：teamai agent new <名字> [--provider mcode]")?;
            let provider = args.opt("--provider").unwrap_or_else(|| "mcode".into());
            let agent = ctx.create_agent(
                &name,
                &provider,
                args.opt("--model"),
                args.opt("--prompt"),
                args.opt("--concurrency").map(|n| n.parse().unwrap_or(1)),
            )?;
            println!("{}  {}（{}）", agent.id, agent.name, agent.provider);
            Ok(())
        }
        "ls" | "list" => {
            let agents = ctx.agents()?;
            if agents.is_empty() {
                println!("（没有智能体）");
                return Ok(());
            }
            // 在跑的运行按智能体计数：两种后端都能拿到，不用回到 store
            let runs = ctx.active_runs()?;
            for a in &agents {
                let active = runs.iter().filter(|r| r.agent_id == a.id).count();
                println!(
                    "{}  {}  {}  {}/{}  {}",
                    a.id,
                    a.status.dot(),
                    a.name,
                    active,
                    a.max_concurrency,
                    a.provider
                );
            }
            Ok(())
        }
        "rm" | "delete" => {
            let id = args.pos(0).ok_or("用法：teamai agent rm <id>")?;
            let agent = backend::find_agent(ctx, &id)?;
            ctx.delete_agent(agent.id)?;
            println!("已删除智能体 {}", agent.name);
            Ok(())
        }
        other => Err(format!("未知子命令：agent {other}").into()),
    }
}

// ---------------------------------------------------------------- 项目

fn cmd_project(ctx: &Ctx, raw: &[String]) -> CliResult {
    let sub = raw.first().map(|s| s.as_str()).unwrap_or("ls");
    let args = Args::new(if raw.is_empty() { raw } else { &raw[1..] });
    match sub {
        "new" => {
            let name = args.pos(0).ok_or("用法：teamai project new <名字> <短码>")?;
            let key = args.pos(1).ok_or("缺少项目短码")?;
            let project = ctx.create_project(&name, &key, args.opt("--repo"))?;
            println!("{}  {}（{}）", project.id, project.name, project.key);
            Ok(())
        }
        "ls" | "list" => {
            for p in ctx.projects()? {
                println!("{}  {}（{}）", p.id, p.name, p.key);
            }
            Ok(())
        }
        other => Err(format!("未知子命令：project {other}").into()),
    }
}

// ---------------------------------------------------------------- 成员 / 标签 / 技能 / 小队

fn cmd_member(ctx: &Ctx) -> CliResult {
    let squads = ctx.squads()?;
    for m in ctx.members()? {
        let in_squads: Vec<String> = ctx
            .squads_of_member(m.id)?
            .into_iter()
            .filter_map(|id| squads.iter().find(|s| s.id == id))
            .map(|s| s.name.clone())
            .collect();
        let squad = if in_squads.is_empty() {
            String::new()
        } else {
            format!(" · 小队 {}", in_squads.join("、"))
        };
        println!(
            "{}  {}  {}{}{}",
            m.id,
            m.name,
            m.role.label(),
            if m.is_agent() { " · 智能体" } else { "" },
            squad
        );
    }
    Ok(())
}

fn cmd_label(ctx: &Ctx, raw: &[String]) -> CliResult {
    let sub = raw.first().map(|s| s.as_str()).unwrap_or("ls");
    let args = Args::new(if raw.is_empty() { raw } else { &raw[1..] });
    match sub {
        "new" => {
            let name = args
                .pos(0)
                .ok_or("用法：teamai label new <名字> [--color #fff]")?;
            let color = args.opt("--color").unwrap_or_else(|| "#8b8f96".into());
            let label = ctx.create_label(&name, &color)?;
            println!("{}  {}", label.id, label.name);
            Ok(())
        }
        "ls" | "list" => {
            let labels = ctx.labels()?;
            if labels.is_empty() {
                println!("（没有标签）");
            }
            for l in labels {
                println!("{}  {}  {}", l.id, l.name, l.color);
            }
            Ok(())
        }
        "rm" => {
            let id: LabelId = args.pos(0).ok_or("用法：teamai label rm <id>")?.parse()?;
            ctx.delete_label(id)?;
            println!("已删除");
            Ok(())
        }
        other => Err(format!("未知子命令：label {other}").into()),
    }
}

fn cmd_skill(ctx: &Ctx, raw: &[String]) -> CliResult {
    let sub = raw.first().map(|s| s.as_str()).unwrap_or("ls");
    let args = Args::new(if raw.is_empty() { raw } else { &raw[1..] });
    match sub {
        "new" => {
            let name = args
                .pos(0)
                .ok_or("用法：teamai skill new <名字> --body <正文>")?;
            let body = args.opt("--body").ok_or("缺少 --body")?;
            let skill = ctx.create_skill(&name, &body)?;
            println!("{}  {}", skill.id, skill.name);
            Ok(())
        }
        "ls" | "list" => {
            let skills = ctx.skills()?;
            if skills.is_empty() {
                println!("（没有技能）");
            }
            for s in skills {
                println!(
                    "{}  {}{}",
                    s.id,
                    s.name,
                    if s.enabled { "" } else { "（停用）" }
                );
            }
            Ok(())
        }
        other => Err(format!("未知子命令：skill {other}").into()),
    }
}

fn cmd_squad(ctx: &Ctx, rt: &tokio::runtime::Runtime, raw: &[String]) -> CliResult {
    let sub = raw.first().map(|s| s.as_str()).unwrap_or("ls");
    let args = Args::new(if raw.is_empty() { raw } else { &raw[1..] });
    match sub {
        "new" => {
            let name = args
                .pos(0)
                .ok_or("用法：teamai squad new <名字> [--desc 描述] [--leader 成员]")?;
            let desc = args.opt("--desc").unwrap_or_default();
            let leader = match args.opt("--leader") {
                Some(name) => Some(backend::find_member(ctx, &name)?.id),
                None => None,
            };
            let squad = ctx.create_squad(&name, &desc, leader)?;
            println!("{}  {}", squad.id, squad.name);
            Ok(())
        }
        "ls" | "list" => {
            let squads = ctx.squads()?;
            if squads.is_empty() {
                println!("（没有小队）");
            }
            let members = ctx.members()?;
            for s in squads {
                let n = ctx.squad_members(s.id).unwrap_or_default().len();
                let leader = s
                    .leader_id
                    .and_then(|id| members.iter().find(|m| m.id == id))
                    .map(|m| m.name.clone())
                    .unwrap_or_else(|| "未设队长".into());
                println!("{}  {}  {} 人  队长 {}", s.id, s.name, n, leader);
            }
            Ok(())
        }
        "show" => {
            let key = args.pos(0).ok_or("用法：teamai squad show <小队>")?;
            let squad = backend::find_squad(ctx, &key)?;
            let members = ctx.members()?;
            let leader = squad
                .leader_id
                .and_then(|id| members.iter().find(|m| m.id == id))
                .map(|m| m.name.clone())
                .unwrap_or_else(|| "未设队长".into());
            println!("{}  {}（{}）", squad.name, squad.id, leader);
            if !squad.description.trim().is_empty() {
                println!("描述  {}", squad.description.trim());
            }
            let ids = ctx.squad_members(squad.id)?;
            if ids.is_empty() {
                println!("成员  （空）");
            } else {
                println!("成员  {} 人", ids.len());
                for id in ids {
                    match members.iter().find(|m| m.id == id) {
                        Some(m) => println!(
                            "  {}  {}{}",
                            m.id,
                            m.name,
                            if m.is_agent() { " · 智能体" } else { "" }
                        ),
                        None => println!("  {id}  ?"),
                    }
                }
            }
            Ok(())
        }
        "edit" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai squad edit <小队> [--name 名字] [--desc 描述] [--leader 成员|none]")?;
            let mut squad = backend::find_squad(ctx, &key)?;
            if let Some(name) = args.opt("--name") {
                squad.name = name;
            }
            if let Some(desc) = args.opt("--desc") {
                squad.description = desc;
            }
            if let Some(leader) = args.opt("--leader") {
                if leader == "none" || leader == "-" {
                    squad.leader_id = None;
                } else {
                    let member = backend::find_member(ctx, &leader)?;
                    squad.leader_id = Some(member.id);
                }
            }
            let squad = ctx.update_squad(squad)?;
            println!("{}  {}", squad.id, squad.name);
            Ok(())
        }
        "rm" | "delete" => {
            let key = args.pos(0).ok_or("用法：teamai squad rm <小队>")?;
            let squad = backend::find_squad(ctx, &key)?;
            ctx.delete_squad(squad.id)?;
            println!("已删除小队 {}", squad.name);
            Ok(())
        }
        "add-member" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai squad add-member <小队> <成员>")?;
            let name = args.pos(1).ok_or("缺少成员名字")?;
            let squad = backend::find_squad(ctx, &key)?;
            let member = backend::find_member(ctx, &name)?;
            ctx.add_squad_member(squad.id, member.id)?;
            println!("已把 {} 加入小队「{}」", member.name, squad.name);
            Ok(())
        }
        "rm-member" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai squad rm-member <小队> <成员>")?;
            let name = args.pos(1).ok_or("缺少成员名字")?;
            let squad = backend::find_squad(ctx, &key)?;
            let member = backend::find_member(ctx, &name)?;
            ctx.remove_squad_member(squad.id, member.id)?;
            println!("已把 {} 移出小队「{}」", member.name, squad.name);
            Ok(())
        }
        "dispatch" => {
            let squad_key = args
                .pos(0)
                .ok_or("用法：teamai squad dispatch <小队> <KEY>")?;
            let issue_key = args.pos(1).ok_or("用法：teamai squad dispatch <小队> <KEY>")?;
            let squad = backend::find_squad(ctx, &squad_key)?;
            let issue = backend::find_issue(ctx, &issue_key)?;
            let updated = ctx.assign_squad(issue.id, Some(squad.id))?;
            let lookup = ctx.lookup()?;
            println!(
                "{} 已交给小队「{}」，负责人：{}",
                lookup.issue_key(&updated),
                squad.name,
                lookup.member(updated.assignee)
            );
            // 队长是智能体成员就立刻派活，不等调度器
            let members = ctx.members()?;
            if let Some(assignee) = updated.assignee
                && let Some(member) = members.iter().find(|m| m.id == assignee)
                && let Some(agent_id) = member.agent_id
            {
                let run = ctx.dispatch(updated.id, agent_id, rt)?;
                println!("已派给 {}，运行 {}", member.name, run);
            }
            Ok(())
        }
        other => Err(format!("未知子命令：squad {other}").into()),
    }
}

// ---------------------------------------------------------------- Autopilot

fn cmd_autopilot(ctx: &Ctx, rt: &tokio::runtime::Runtime, raw: &[String]) -> CliResult {
    let sub = raw.first().map(|s| s.as_str()).unwrap_or("ls");
    let args = Args::new(if raw.is_empty() { raw } else { &raw[1..] });
    match sub {
        "new" => {
            let name = args.pos(0).ok_or(
                "用法：teamai autopilot new <名字> --prompt <提示词> [--cron \"0 9 * * *\"]",
            )?;
            let prompt = args.opt("--prompt").ok_or("缺少 --prompt")?;
            let cron = args.opt("--cron");
            let project = match args.opt("--project") {
                Some(key) => Some(backend::find_project(ctx, &key)?.id),
                None => None,
            };
            let agent = match args.opt("--agent") {
                Some(name) => Some(backend::find_agent(ctx, &name)?.id),
                None => None,
            };
            let squad = match args.opt("--squad") {
                Some(key) => Some(backend::find_squad(ctx, &key)?.id),
                None => None,
            };
            let auto = ctx.create_autopilot(&name, &prompt, cron, project, agent, squad)?;
            println!(
                "{}  {}  {}{}",
                auto.id,
                auto.name,
                auto.trigger.label(),
                auto.next_run_at
                    .map(|t| format!("  下次 {}", teamai_core::time::format_datetime(t)))
                    .unwrap_or_default()
            );
            Ok(())
        }
        "ls" | "list" => {
            let autos = ctx.autopilots()?;
            if autos.is_empty() {
                println!("（没有 Autopilot）");
            }
            for a in autos {
                println!(
                    "{}  {}  {}{}  {}",
                    a.id,
                    a.name,
                    a.trigger.label(),
                    if a.enabled { "" } else { "（停用）" },
                    a.cron_expr.unwrap_or_default()
                );
            }
            Ok(())
        }
        "fire" => {
            let id = args.pos(0).ok_or("用法：teamai autopilot fire <id>")?;
            let id = id
                .parse()
                .map_err(|_| format!("无法解析的 Autopilot id: {id}"))?;
            // 触发会派活，本机模式要 runtime 上下文
            let fired = ctx.fire_autopilot(id, rt)?;
            match fired {
                Some(issue) => {
                    let lookup = ctx.lookup()?;
                    println!("已触发，任务 {}", lookup.issue_key(&ctx.issue(issue)?));
                }
                None => println!("已触发"),
            }
            Ok(())
        }
        other => Err(format!("未知子命令：autopilot {other}").into()),
    }
}

// ---------------------------------------------------------------- 收件箱 / 运行 / 用量

/// 以 MCP 服务端身份跑在 stdio 上，让别的 agent 直接操作工作台。
fn cmd_mcp(team: &Arc<Team>, rt: &tokio::runtime::Runtime) -> CliResult {
    let server = teamai_mcp::McpServer::new(Arc::clone(team), rt.handle().clone());
    teamai_mcp::serve_stdio(&server)?;
    Ok(())
}

/// HTTP 服务端：把本机的团队数据暴露给其他机器与 GUI。
///
/// 令牌优先取 `--token`，其次环境变量 `TEAMAI_TOKEN`。令牌不打印、不落盘，
/// 只在启动日志里说一句「已设置」，免得把访问凭据写进终端 scrollback。
fn cmd_serve(
    team: &Arc<Team>,
    rt: &tokio::runtime::Runtime,
    raw: &[String],
) -> CliResult {
    let args = Args::new(raw);
    let addr = args
        .opt("--addr")
        .unwrap_or_else(|| "127.0.0.1:8787".to_string());
    let token = args
        .opt("--token")
        .or_else(|| std::env::var("TEAMAI_TOKEN").ok())
        .ok_or("serve 需要一个令牌：--token <TOKEN>，或设环境变量 TEAMAI_TOKEN")?;
    if token.trim().len() < 8 {
        return Err("令牌至少 8 个字符".into());
    }
    // 先绑定再报地址：绑定失败（端口被占）时就不该说「监听 xx」
    let listener = rt.block_on(async { tokio::net::TcpListener::bind(&addr).await })?;
    let local = listener.local_addr()?;
    println!("teamai serve 监听 {local}（令牌已设置，{n} 字符）", n = token.trim().len());
    println!("  GET  /health 免鉴权；其余 /api、/ws 需要 Authorization: Bearer <令牌>");
    rt.block_on(teamai_server::serve_with_listener(
        Arc::clone(team),
        listener,
        token.trim(),
    ))?;
    Ok(())
}

/// 聊天：不建任务也能说话，提到智能体才真去干活。
fn cmd_chat(ctx: &Ctx, rt: &tokio::runtime::Runtime, raw: &[String]) -> CliResult {
    let args = Args::new(raw);
    match args.pos(0).as_deref() {
        Some("new") => {
            let title = args.pos(1).ok_or("用法：chat new <标题>")?;
            let thread = ctx.create_thread(&title)?;
            println!("已建会话 {} · {}", thread.id, thread.title);
            Ok(())
        }
        Some("ls") | None => {
            let threads = ctx.threads()?;
            if threads.is_empty() {
                println!("（还没有会话，用 `teamai chat new 标题` 开一个）");
                return Ok(());
            }
            for t in threads {
                let n = ctx.messages(t.id, 500).map(|m| m.len()).unwrap_or(0);
                println!(
                    "{}  {}  {} 条 · {}",
                    t.id,
                    t.title,
                    n,
                    teamai_core::time::humanize(t.updated_at, teamai_core::time::now_ms())
                );
            }
            Ok(())
        }
        Some("send") => {
            let id = args.pos(1).ok_or("用法：chat send <会话id> <正文>")?;
            let body = args.pos(2).ok_or("用法：chat send <会话id> <正文>")?;
            let thread = backend::find_thread(ctx, &id)?;
            let message = ctx.send_message(thread.id, &body)?;
            println!("已发送 {}", message.id);
            Ok(())
        }
        Some("show") => {
            let id = args.pos(1).ok_or("用法：chat show <会话id>")?;
            let thread = backend::find_thread(ctx, &id)?;
            println!("{}（{}）", thread.title, thread.id);
            let members = ctx.members()?;
            for m in ctx.messages(thread.id, 200)? {
                let who = m
                    .author
                    .and_then(|a| members.iter().find(|x| x.id == a))
                    .map(|x| x.name.clone())
                    .unwrap_or_else(|| "系统".into());
                println!(
                    "[{}] {} · {}  {}",
                    m.id,
                    who,
                    teamai_core::time::humanize(m.created_at, teamai_core::time::now_ms()),
                    m.body
                );
            }
            Ok(())
        }
        Some("dispatch") => {
            let thread_id = args.pos(1).ok_or("用法：chat dispatch <会话id> <消息id> [--agent 名字]")?;
            let message_id = args.pos(2).ok_or("用法：chat dispatch <会话id> <消息id> [--agent 名字]")?;
            let thread = backend::find_thread(ctx, &thread_id)?;
            let message = backend::find_message(ctx, thread.id, &message_id)?;
            let agent = match args.opt("--agent") {
                Some(name) => backend::find_agent(ctx, &name)?,
                None => ctx
                    .agents()?
                    .into_iter()
                    .next()
                    .ok_or("还没有智能体，用 `teamai agent new` 加一个")?,
            };
            let (issue, run) = ctx.dispatch_from_chat(thread.id, message, agent.id, rt)?;
            println!("已派给 {}：任务 #{}，运行 {}", agent.name, issue.number, run);
            Ok(())
        }
        Some(other) => Err(format!("chat 不认识 {other}（可用 new|ls|send|show|dispatch）").into()),
    }
}

fn cmd_inbox(ctx: &Ctx, raw: &[String]) -> CliResult {
    let args = Args::new(raw);
    if args.has("--read-all") {
        let n = ctx.mark_all_inbox_read()?;
        println!("已读 {n} 条");
        return Ok(());
    }
    let items = ctx.inbox(args.has("--unread"), 50)?;
    if items.is_empty() {
        println!("（收件箱是空的）");
        return Ok(());
    }
    for i in items {
        println!(
            "{} {} {}  {}",
            if i.is_unread() { "●" } else { "○" },
            i.kind.icon(),
            i.kind.label(),
            i.title
        );
    }
    Ok(())
}

/// 前台跑一次并跟日志，直到收尾。只在本机模式下可用：
/// 远程派活是异步的，日志要走 `/ws`，不在前台跟。
fn cmd_run(ctx: &Ctx, rt: &tokio::runtime::Runtime, raw: &[String]) -> CliResult {
    let args = Args::new(raw);
    let issue = backend::find_issue(
        ctx,
        &args
            .pos(0)
            .ok_or("用法：teamai run <KEY> [--agent 名字]")?,
    )?;
    let agent = backend::pick_agent(ctx, args.opt("--agent"))?;
    let team = Arc::clone(ctx.team("run")?);

    let team2 = Arc::clone(&team);
    let run_id = rt.block_on(async move { team2.dispatch(issue.id, agent.id) })?;
    println!("运行 {} · 智能体 {}", run_id, agent.name);

    let mut seq = 0i64;
    let mut handled: std::collections::HashSet<i64> = Default::default();
    loop {
        for log in team.run_logs(run_id, seq, 200)? {
            seq = log.seq;
            if let Some(line) = render_log(&log) {
                println!("{line}");
            }
        }

        // 权限请求必须当场回，否则 Agent 一直挂着（默认等 10 分钟才超时）。
        for prompt in team.perms().pending() {
            if prompt.run_id != run_id || handled.contains(&prompt.entry_id) {
                continue;
            }
            handled.insert(prompt.entry_id);
            ask_permission(&team, &prompt)?;
        }

        match team.store().get_run(run_id)? {
            Some(r) if r.status.is_terminal() => {
                println!("—— {} ——", r.status.label());
                if let Some(err) = r.error {
                    println!("{err}");
                }
                return Ok(());
            }
            None => return Err("运行记录消失".into()),
            _ => std::thread::sleep(Duration::from_millis(300)),
        }
    }
}

/// 终端里确认一条权限请求。
///
/// 直接回车 = 选推荐项（通常是「允许一次」）；输入序号选别的；
/// `q` 取消。非交互环境（stdin 已 EOF）也走回车分支，
/// 这样管道里跑不会永久挂住。
fn ask_permission(team: &Arc<Team>, prompt: &teamai_service::PendingPermission) -> CliResult {
    use std::io::{BufRead, Write};
    println!();
    println!("⚠ 需要确认：{}", prompt.title);
    for (i, opt) in prompt.options.iter().enumerate() {
        println!("  {}. {}", i + 1, opt.label);
    }
    print!("选择（回车=推荐项，q=取消）：");
    std::io::stdout().flush()?;

    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    let choice = line.trim();

    if choice == "q" || choice == "Q" {
        team.perms().cancel(prompt.entry_id);
        println!("已取消");
        return Ok(());
    }
    let picked = choice
        .parse::<usize>()
        .ok()
        .and_then(|n| prompt.options.get(n.saturating_sub(1)))
        .or_else(|| prompt.recommended());
    match picked {
        Some(opt) => {
            let ok = team.perms().decide(prompt.entry_id, &opt.id);
            println!("{}", if ok { format!("已选择：{}", opt.label) } else { "这条请求已经不在了".into() });
        }
        None => {
            team.perms().cancel(prompt.entry_id);
            println!("没有可选项，已取消");
        }
    }
    Ok(())
}

fn cmd_logs(ctx: &Ctx, raw: &[String]) -> CliResult {
    let args = Args::new(raw);
    let issue = backend::find_issue(ctx, &args.pos(0).ok_or("用法：teamai logs <KEY>")?)?;
    let run = ctx
        .runs(issue.id, 1)?
        .into_iter()
        .next()
        .ok_or("这个任务还没有运行记录")?;
    println!("运行 {} · {}", run.id, run.status.label());
    for log in ctx.run_logs(run.id, 0, 500)? {
        if let Some(line) = render_log(&log) {
            println!("{line}");
        }
    }
    Ok(())
}

fn cmd_usage(ctx: &Ctx) -> CliResult {
    let usage = ctx.usage()?;
    println!("输入 token   {}", usage.input_tokens);
    println!("输出 token   {}", usage.output_tokens);
    println!("上下文       {}", usage.context_label());
    println!("成本         ${:.4}", usage.cost_usd());
    for run in ctx.active_runs()? {
        println!("运行中       {} {}", run.id, run.status.label());
    }
    Ok(())
}

// ---------------------------------------------------------------- 渲染与查找

fn issue_line(issue: &Issue, lookup: &backend::Lookup) -> String {
    format!(
        "{:<10} {:<8} {:<4} {:<40} {}",
        lookup.issue_key(issue),
        lookup.state(issue.state_id),
        issue.priority.mark(),
        truncate(&issue.title, 40),
        lookup.member(issue.assignee)
    )
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n - 1).collect::<String>())
    }
}

fn render_log(log: &RunLogEntry) -> Option<String> {
    let text = log.text().unwrap_or("");
    Some(match log.kind {
        RunLogKind::Text => text.to_string(),
        RunLogKind::Thought => format!("[思考] {text}"),
        RunLogKind::ToolCall => format!(
            "⚙ {}",
            log.payload
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("工具")
        ),
        RunLogKind::ToolResult => format!("↳ {text}"),
        RunLogKind::Permission => match log.payload.get("approved").and_then(|v| v.as_bool()) {
            Some(true) => "🔓 权限已允许".into(),
            Some(false) => "🔒 权限已拒绝".into(),
            None => format!(
                "🔒 权限请求：{}",
                log.payload
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
            ),
        },
        RunLogKind::Usage => return None,
        RunLogKind::System => format!("· {text}"),
        RunLogKind::Error => format!("❌ {text}"),
    })
}

fn parse_priority(s: &str) -> CliResult<IssuePriority> {
    Ok(match s.to_lowercase().as_str() {
        "none" | "无" => IssuePriority::None,
        "low" | "低" => IssuePriority::Low,
        "medium" | "mid" | "中" => IssuePriority::Medium,
        "high" | "高" => IssuePriority::High,
        "urgent" | "紧急" => IssuePriority::Urgent,
        other => return Err(format!("未知优先级：{other}").into()),
    })
}

fn parse_category(s: &str) -> Option<StateCategory> {
    Some(match s.to_lowercase().as_str() {
        "backlog" | "待办" => StateCategory::Backlog,
        "todo" | "排队" => StateCategory::Todo,
        "inprogress" | "in_progress" | "执行中" | "doing" => StateCategory::InProgress,
        "inreview" | "in_review" | "待评审" | "review" => StateCategory::InReview,
        "done" | "已完成" => StateCategory::Done,
        "cancelled" | "canceled" | "已取消" => StateCategory::Cancelled,
        _ => return None,
    })
}

fn default_db_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join(".teamai").join("teamai.db")
}

fn print_help() {
    println!(
        r#"teamai —— 研发团队的 Agent 工作台

用法：teamai [--db <路径>] <命令> [参数]

  ws                              工作区总览
  issue new <标题> [--body B] [--project 短码] [--squad 小队] [--priority high] [--assignee 名字]
  issue ls [--open] [--search 关键词] [--project 短码] [--squad 小队]
  issue show <KEY>
  issue move <KEY> <backlog|todo|执行中|待评审|done|cancelled>
  issue assign <KEY> <名字|none>
  issue comment <KEY> <正文>
  issue review <KEY> approve|changes|comment [--body 正文]
  issue dispatch <KEY> [--agent 名字]
  issue cancel <KEY>

  agent new <名字> [--provider mcode] [--model M] [--prompt P] [--concurrency N]
  agent ls

  project new <名字> <短码> [--repo URL]
  project ls
  member                          成员列表
  label new|ls|rm
  skill new <名字> --body <正文> | skill ls
  squad new <名字> [--desc 描述] [--leader 成员]
  squad ls | squad show <小队>
  squad edit <小队> [--name 名字] [--desc 描述] [--leader 成员|none]
  squad rm <小队>
  squad add-member <小队> <成员> | squad rm-member <小队> <成员>
  squad dispatch <小队> <KEY>      把任务交给小队（队长是智能体则立刻派活）
  autopilot new <名字> --prompt P [--cron "0 9 * * *"] [--agent 名字] [--project 短码] [--squad 小队]
  autopilot ls | autopilot fire <id>
  chat new <标题>
  chat ls
  chat send <会话id> <正文>
  chat show <会话id>
  chat dispatch <会话id> <消息id> [--agent 名字]
  inbox [--unread] [--read-all]
  run <KEY> [--agent 名字]        前台跑一次并跟日志
  logs <KEY>                      打印最近一次运行的日志
  usage                           累计用量
  mcp                             MCP 服务端（stdio），给 mcode/codex 等直接操作工作台
  serve [--addr 127.0.0.1:8787] [--token T]
                                  HTTP + WebSocket 服务端，给其他机器和 GUI 用
                                  令牌也可来自环境变量 TEAMAI_TOKEN
"#
    );
}
