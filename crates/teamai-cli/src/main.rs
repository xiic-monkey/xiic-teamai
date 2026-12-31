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
use teamai_core::exec::{ReviewVerdict, RunLogEntry, RunLogKind, RunStatus};
use teamai_core::ids::{InboxItemId, IntegrationId, MemberId, RuntimeId};
use teamai_core::issue::{Issue, IssuePriority, RelationKind};
use teamai_core::issue_view::{
    IssueView, IssueViewScopeType, IssueViewScopeVariant, IssueViewVisibility,
    builtin_issue_view, builtin_issue_views,
};
use teamai_core::project::ProjectWorkflow;
use teamai_core::property::{
    DEFAULT_OPTION_COLOR, IssueProperty, PropertyConfig, PropertyOption, PropertyType,
};
use teamai_core::workflow::StateCategory;
use teamai_service::{BatchIssuePatch, NewAttachment, NewIssue, Team, TeamConfig, ViewPatch};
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
    let mut workspace_selector: Option<String> = None;
    if let Some(pos) = argv.iter().position(|a| a == "--workspace") {
        if pos + 1 >= argv.len() {
            return Err("--workspace 需要一个工作区 slug 或编号".into());
        }
        workspace_selector = Some(argv.remove(pos + 1));
        argv.remove(pos);
    }

    if argv.is_empty() || argv[0] == "-h" || argv[0] == "--help" {
        print_help();
        return Ok(());
    }

    let rt = tokio::runtime::Runtime::new()?;
    let ctx = match server {
        Some(url) => {
            if workspace_selector.is_some() {
                return Err(
                    "--workspace 用于本地模式或 serve 启动选工作区；远程客户端请直接连接对应服务"
                        .into(),
                );
            }
            Ctx::remote(&url, token.as_deref().unwrap_or_default())?
        }
        None => {
            if let Some(parent) = db.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let repo = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let config = TeamConfig {
                worktree_root: repo.join(".teamai").join("worktrees"),
                repo,
                workspace_selector,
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
        "ws" | "workspace" => cmd_workspace(&ctx, args),
        "agent" => cmd_agent(&ctx, args),
        "provider" => cmd_provider(&ctx, args),
        "runtime" => cmd_runtime(&ctx, args),
        "state" => cmd_state(&ctx, args),
        "project" => cmd_project(&ctx, args),
        "member" => cmd_member(&ctx, args),
        "token" => cmd_token(&ctx, args),
        "integration" => cmd_integration(&ctx, args),
        "channel" => cmd_channel(&ctx, &rt, args),
        "label" => cmd_label(&ctx, args),
        "property" => cmd_property(&ctx, args),
        "view" => cmd_view(&ctx, args),
        "skill" => cmd_skill(&ctx, args),
        "squad" => cmd_squad(&ctx, &rt, args),
        "autopilot" => cmd_autopilot(&ctx, &rt, args),
        "mcp" => cmd_mcp(ctx.team("mcp")?, &rt),
        "serve" => cmd_serve(ctx.team("serve")?, &rt, args),
        "run" => cmd_run(&ctx, &rt, args),
        "logs" => cmd_logs(&ctx, args),
        "usage" => cmd_usage(&ctx, args),
        "events" => cmd_events(&ctx, args),
        "search" => cmd_search(&ctx, args),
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

    /// 可重复的选项，例如 `--property A=1 --property B=2`，按出现顺序返回。
    fn opts(&self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        for (index, arg) in self.raw.iter().enumerate() {
            if arg == name
                && let Some(value) = self.raw.get(index + 1)
            {
                out.push(value.clone());
            }
        }
        out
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

fn enabled_filter_flag(args: &Args) -> CliResult<Option<bool>> {
    match (args.has("--enabled"), args.has("--disabled")) {
        (true, true) => Err("--enabled 与 --disabled 不能同时给".into()),
        (true, false) => Ok(Some(true)),
        (false, true) => Ok(Some(false)),
        (false, false) => Ok(None),
    }
}

fn parse_due_bound(raw: &str, flag: &str) -> CliResult<i64> {
    let raw = raw.trim();
    if let Ok(ms) = raw.parse::<i64>() {
        return Ok(ms);
    }
    teamai_core::time::parse_date_ms(raw).ok_or_else(|| {
        format!("{flag} 日期格式应为 YYYY-MM-DD 或毫秒时间戳：{raw}").into()
    })
}

fn resolve_cli_property_filters(
    ctx: &Ctx,
    pairs: &[String],
) -> CliResult<Vec<teamai_core::property::PropertyFilter>> {
    if pairs.is_empty() {
        return Ok(Vec::new());
    }
    let raw = teamai_service::merge_property_cli_filters(pairs)
        .map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
    let props = ctx.properties(true)?;
    let members = ctx.members()?;
    teamai_service::resolve_property_filters(&props, &members, &raw)
        .map_err(|e| -> Box<dyn std::error::Error> { e.into() })
}

fn resolve_cli_issue_sort(
    ctx: &Ctx,
    raw: &str,
) -> CliResult<teamai_store::IssueSort> {
    if let Some(reference) = raw.trim().strip_prefix("property:") {
        let prop = backend::find_property(ctx, reference.trim())?;
        if prop.archived {
            return Err(format!("属性「{}」已归档，不能用于排序", prop.name).into());
        }
        if !prop.property_type.is_sortable() {
            return Err(format!(
                "属性「{}」的类型 {} 不支持排序（支持数字、单选、日期、文本、URL）",
                prop.name,
                prop.property_type.label()
            )
            .into());
        }
        return Ok(teamai_store::IssueSort::Property(prop.id));
    }
    teamai_store::IssueSort::parse(raw).ok_or_else(|| {
        format!(
            "排序方式无效：{raw}（支持 board/priority/due/created/updated 或 property:<属性名>）"
        )
        .into()
    })
}

fn parse_issue_property_arg(
    prop: &IssueProperty,
    raw: &str,
) -> CliResult<serde_json::Value> {
    let raw = raw.trim();
    match prop.property_type {
        PropertyType::Number => {
            let number: f64 = raw
                .parse()
                .map_err(|_| format!("属性「{}」需要数字：{raw}", prop.name))?;
            if !number.is_finite() {
                return Err(format!("属性「{}」需要有限数字：{raw}", prop.name).into());
            }
            Ok(serde_json::json!(number))
        }
        PropertyType::Checkbox => {
            let value = match raw.to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" | "是" => true,
                "false" | "0" | "no" | "off" | "否" => false,
                _ => {
                    return Err(format!(
                        "属性「{}」需要 true 或 false：{raw}",
                        prop.name
                    )
                    .into());
                }
            };
            Ok(serde_json::Value::Bool(value))
        }
        PropertyType::MultiSelect
        | PropertyType::MultiActor
        | PropertyType::MultiText
        | PropertyType::MultiUrl => {
            if raw.starts_with('[') {
                let value: serde_json::Value = serde_json::from_str(raw)
                    .map_err(|e| format!("属性「{}」的数组格式无效：{e}", prop.name))?;
                Ok(value)
            } else {
                Ok(serde_json::Value::Array(
                    raw.split(',')
                        .map(str::trim)
                        .filter(|part| !part.is_empty())
                        .map(|part| serde_json::Value::String(part.to_string()))
                        .collect(),
                ))
            }
        }
        _ => Ok(serde_json::Value::String(raw.to_string())),
    }
}

fn property_actor_label(
    members: &[teamai_core::org::Member],
    raw: &str,
) -> String {
    let raw = raw.strip_prefix("member:").unwrap_or(raw);
    if let Ok(id) = raw.parse::<MemberId>()
        && let Some(member) = members.iter().find(|m| m.id == id)
    {
        return member.name.clone();
    }
    raw.to_string()
}

fn property_value_label(
    prop: &IssueProperty,
    value: &serde_json::Value,
    members: &[teamai_core::org::Member],
) -> String {
    let option_name = |raw: &str| {
        prop.config
            .option(raw)
            .map(|option| option.name.clone())
            .unwrap_or_else(|| raw.to_string())
    };
    match prop.property_type {
        PropertyType::Select => value
            .as_str()
            .map(option_name)
            .unwrap_or_else(|| value.to_string()),
        PropertyType::MultiSelect => value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(option_name)
                    .collect::<Vec<_>>()
                    .join("、")
            })
            .unwrap_or_else(|| value.to_string()),
        PropertyType::Actor => value
            .as_str()
            .map(|raw| property_actor_label(members, raw))
            .unwrap_or_else(|| value.to_string()),
        PropertyType::MultiActor => value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(|raw| property_actor_label(members, raw))
                    .collect::<Vec<_>>()
                    .join("、")
            })
            .unwrap_or_else(|| value.to_string()),
        PropertyType::Checkbox => match value.as_bool() {
            Some(true) => "是".into(),
            Some(false) => "否".into(),
            None => value.to_string(),
        },
        PropertyType::MultiText | PropertyType::MultiUrl => value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
                    .join("、")
            })
            .unwrap_or_else(|| value.to_string()),
        _ => value
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| value.to_string()),
    }
}

fn parse_property_options(args: &Args) -> CliResult<Vec<PropertyOption>> {
    let mut options = Vec::new();
    for raw in args.opts("--option") {
        let raw = raw.trim();
        let (name, color) = if let Some((name, color)) = raw.rsplit_once('#') {
            let name = name.trim();
            let color = color.trim();
            if !name.is_empty()
                && !color.is_empty()
                && (color.len() == 3 || color.len() == 6)
                && color.chars().all(|c| c.is_ascii_hexdigit())
            {
                (name.to_string(), format!("#{color}"))
            } else {
                (raw.to_string(), DEFAULT_OPTION_COLOR.to_string())
            }
        } else {
            (raw.to_string(), DEFAULT_OPTION_COLOR.to_string())
        };
        if name.is_empty() {
            return Err("选项名不能为空".into());
        }
        options.push(PropertyOption {
            id: String::new(),
            name,
            color,
        });
    }
    Ok(options)
}

fn print_property(prop: &IssueProperty) {
    println!(
        "{}  {}  {}  {}  {} 归档{}",
        prop.id,
        prop.name,
        prop.property_type.label(),
        prop.property_type.as_str(),
        prop.config.options.len(),
        if prop.archived { "是" } else { "否" },
    );
    if !prop.description.trim().is_empty() {
        println!("  说明：{}", prop.description);
    }
    if !prop.icon.trim().is_empty() {
        println!("  图标：{}", prop.icon);
    }
    for option in &prop.config.options {
        println!("  选项 {}  {}  {}", option.id, option.name, option.color);
    }
}

fn cmd_property(ctx: &Ctx, raw: &[String]) -> CliResult {
    let sub = raw.first().map(|s| s.as_str()).unwrap_or("ls");
    let args = Args::new(if raw.is_empty() { raw } else { &raw[1..] });
    match sub {
        "ls" | "list" => {
            let include_archived = args.has("--include-archived") || args.has("--all");
            let props = ctx.properties(include_archived)?;
            if props.is_empty() {
                println!("（没有自定义属性）");
                return Ok(());
            }
            for prop in &props {
                println!(
                    "{}  {}  {}{}",
                    prop.id,
                    prop.name,
                    prop.property_type.as_str(),
                    if prop.archived { "  （已归档）" } else { "" }
                );
            }
            Ok(())
        }
        "show" | "get" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai property show <属性id|名字>")?;
            let prop = backend::find_property(ctx, &key)?;
            print_property(&prop);
            Ok(())
        }
        "new" | "create" => {
            let name = args
                .pos(0)
                .ok_or("用法：teamai property new <名字> --type <text|number|select|multi_select|date|checkbox|url|actor|multi_actor|multi_text|multi_url> [--desc 说明] [--icon 图标] [--option Name[#color] ...]")?;
            let type_raw = args
                .opt("--type")
                .or_else(|| args.pos(1))
                .ok_or("缺少 --type 属性类型")?;
            let ty: PropertyType = type_raw.parse().map_err(|e: String| e)?;
            let mut prop = IssueProperty::new(
                teamai_core::ids::WorkspaceId::new(),
                name,
                ty,
            );
            if let Some(description) = args.opt("--desc").or_else(|| args.opt("--description")) {
                prop.description = description;
            }
            if let Some(icon) = args.opt("--icon") {
                prop.icon = icon;
            }
            let options = parse_property_options(&args)?;
            if !options.is_empty() {
                prop.config = PropertyConfig { options };
            }
            let prop = ctx.create_property(prop)?;
            println!(
                "{}  {}  {}",
                prop.id,
                prop.name,
                prop.property_type.as_str()
            );
            Ok(())
        }
        "edit" | "update" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai property edit <属性id|名字> [--name 新名字] [--desc 说明] [--icon 图标] [--option Name[#color] ...]")?;
            let existing = backend::find_property(ctx, &key)?;
            let mut prop = existing.clone();
            let mut changed = false;
            if let Some(name) = args.opt("--name") {
                prop.name = name;
                changed = true;
            }
            if let Some(description) = args.opt("--desc").or_else(|| args.opt("--description")) {
                prop.description = description;
                changed = true;
            }
            if let Some(icon) = args.opt("--icon") {
                prop.icon = icon;
                changed = true;
            }
            if let Some(type_raw) = args.opt("--type") {
                let ty: PropertyType = type_raw.parse().map_err(|e: String| e)?;
                if ty != prop.property_type {
                    return Err("自定义属性的类型不可修改".into());
                }
            }
            let options = parse_property_options(&args)?;
            if !options.is_empty() {
                prop.config = PropertyConfig { options };
                changed = true;
            }
            if !changed {
                return Err("至少提供 --name / --desc / --icon / --option 之一".into());
            }
            let prop = ctx.update_property(prop)?;
            print_property(&prop);
            Ok(())
        }
        "archive" | "unarchive" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai property archive|unarchive <属性id|名字>")?;
            let prop = backend::find_property(ctx, &key)?;
            let archived = sub == "archive";
            let prop = ctx.set_property_archived(prop.id, archived)?;
            println!(
                "{}  {}  {}",
                prop.id,
                prop.name,
                if prop.archived { "已归档" } else { "已取消归档" }
            );
            Ok(())
        }
        other => Err(format!(
            "未知子命令：property {other}（ls/show/new/edit/archive/unarchive）"
        )
        .into()),
    }
}

fn cmd_view(ctx: &Ctx, raw: &[String]) -> CliResult {
    let sub = raw.first().map(|s| s.as_str()).unwrap_or("ls");
    let args = Args::new(if raw.is_empty() { raw } else { &raw[1..] });
    match sub {
        "ls" | "list" => {
            let project = args.opt("--project");
            let scope = args
                .opt("--scope")
                .or_else(|| project.as_ref().map(|_| "project".to_string()));
            if let Some(scope) = scope.as_deref()
                && !matches!(scope, "workspace" | "my" | "project" | "all")
            {
                return Err(format!("未知视图范围：{scope}（支持 workspace/my/project/all）").into());
            }
            let mut printed = false;
            if !args.has("--no-builtin") {
                let builtins = builtin_issue_views();
                let show_builtin = if project.is_some() {
                    Vec::new()
                } else if let Some(scope) = scope.as_deref() {
                    if scope == "workspace" || scope == "all" {
                        builtins
                    } else {
                        Vec::new()
                    }
                } else {
                    builtins
                };
                for view in show_builtin {
                    println!("builtin:{}  {}  [内置]", view.id, view.name);
                    printed = true;
                }
            }
            let views = ctx.saved_views(scope.as_deref(), project.as_deref())?;
            for view in &views {
                println!(
                    "{}  {}  [{} · {}]",
                    view.id,
                    view.name,
                    view.scope_type.as_str(),
                    view.visibility.as_str()
                );
                printed = true;
            }
            if !printed {
                println!("（没有保存视图）");
            }
            Ok(())
        }
        "show" | "get" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai view show <视图id|名字|内置视图>")?;
            if let Some(saved) = ctx.saved_view(&key)? {
                println!("{}  {}", saved.id, saved.name);
                println!(
                    "范围 {} · 可见 {} · revision {}",
                    saved.scope_type.as_str(),
                    saved.visibility.as_str(),
                    saved.revision
                );
                println!("query {}", serde_json::to_string(&saved.query)?);
                println!("display {}", serde_json::to_string(&saved.display)?);
                return Ok(());
            }
            let builtin = builtin_issue_view(&key).or_else(|| {
                builtin_issue_views()
                    .into_iter()
                    .find(|view| view.name.eq_ignore_ascii_case(&key))
            });
            let Some(builtin) = builtin else {
                return Err(format!("找不到视图：{key}").into());
            };
            println!("builtin:{}  {}", builtin.id, builtin.name);
            println!("内置视图 · {}", builtin.description);
            println!("query {}", serde_json::to_string(&builtin.query)?);
            println!("display {}", serde_json::to_string(&builtin.display)?);
            Ok(())
        }
        "new" | "create" => {
            let name = args
                .pos(0)
                .ok_or("用法：teamai view new <名字> [--scope workspace|my|project] [--project 短码] [--variant assigned|created|involved|any|members|agents] [--visibility private|workspace] [--query JSON] [--display JSON]")?;
            let project_raw = args.opt("--project");
            let scope = match args.opt("--scope") {
                Some(raw) => raw.parse::<IssueViewScopeType>().map_err(|e: String| e)?,
                None if project_raw.is_some() => IssueViewScopeType::Project,
                None => IssueViewScopeType::Workspace,
            };
            let project_id = match scope {
                IssueViewScopeType::Project => Some(
                    backend::find_project(
                        ctx,
                        project_raw
                            .as_deref()
                            .ok_or("项目视图必须提供 --project")?,
                    )?
                    .id,
                ),
                _ => None,
            };
            let mut view = IssueView::new(
                teamai_core::ids::WorkspaceId::new(),
                teamai_core::ids::MemberId::new(),
                name,
                scope,
                project_id,
            );
            if let Some(raw) = args.opt("--variant") {
                view.scope_variant = Some(raw.parse::<IssueViewScopeVariant>().map_err(|e: String| e)?);
            }
            if let Some(raw) = args.opt("--visibility") {
                view.visibility = raw.parse::<IssueViewVisibility>().map_err(|e: String| e)?;
            }
            if let Some(raw) = args.opt("--query") {
                view.query = serde_json::from_str(&raw)
                    .map_err(|e| format!("--query 必须是 JSON 对象：{e}"))?;
            }
            if let Some(raw) = args.opt("--display") {
                view.display = serde_json::from_str(&raw)
                    .map_err(|e| format!("--display 必须是 JSON 对象：{e}"))?;
            }
            let created = ctx.create_view(view)?;
            println!("{}  {}", created.id, created.name);
            Ok(())
        }
        "edit" | "update" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai view edit <视图id|名字> [--name 新名字] [--visibility private|workspace] [--variant ...|none] [--query JSON] [--display JSON]")?;
            if ctx.is_builtin_view(&key) {
                return Err("内置视图不能编辑".into());
            }
            let existing = ctx
                .saved_view(&key)?
                .ok_or_else(|| format!("找不到视图：{key}"))?;
            let mut patch = ViewPatch {
                expected_revision: Some(existing.revision),
                ..Default::default()
            };
            let mut changed = false;
            if let Some(name) = args.opt("--name") {
                patch.name = Some(name);
                changed = true;
            }
            if let Some(raw) = args.opt("--visibility") {
                patch.visibility = Some(raw.parse::<IssueViewVisibility>().map_err(|e: String| e)?);
                changed = true;
            }
            if let Some(raw) = args.opt("--variant") {
                patch.scope_variant = if raw == "none" || raw.is_empty() {
                    Some(None)
                } else {
                    Some(Some(
                        raw.parse::<IssueViewScopeVariant>()
                            .map_err(|e: String| e)?,
                    ))
                };
                changed = true;
            }
            if let Some(raw) = args.opt("--query") {
                patch.query = Some(
                    serde_json::from_str(&raw)
                        .map_err(|e| format!("--query 必须是 JSON 对象：{e}"))?,
                );
                changed = true;
            }
            if let Some(raw) = args.opt("--display") {
                patch.display = Some(
                    serde_json::from_str(&raw)
                        .map_err(|e| format!("--display 必须是 JSON 对象：{e}"))?,
                );
                changed = true;
            }
            if !changed {
                return Err("至少提供 --name / --visibility / --variant / --query / --display 之一".into());
            }
            let updated = ctx.update_view(existing.id, patch)?;
            println!("{}  {}", updated.id, updated.name);
            Ok(())
        }
        "rm" | "delete" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai view rm <视图id|名字>")?;
            if ctx.is_builtin_view(&key) {
                return Err("内置视图不能删除".into());
            }
            let view = ctx
                .saved_view(&key)?
                .ok_or_else(|| format!("找不到视图：{key}"))?;
            ctx.delete_view(view.id)?;
            println!("已删除视图 {}", view.name);
            Ok(())
        }
        other => Err(format!(
            "未知子命令：view {other}（ls/show/new/edit/rm）"
        )
        .into()),
    }
}

// ---------------------------------------------------------------- 工作区

fn cmd_workspace(ctx: &Ctx, raw: &[String]) -> CliResult {
    let sub = raw.first().map(|s| s.as_str()).unwrap_or("info");
    let args = Args::new(if raw.is_empty() { raw } else { &raw[1..] });
    match sub {
        "info" | "show" => {
            let info = ctx.workspace_info()?;
            println!("工作区  {}（{}）", info.workspace.name, info.workspace.slug);
            println!("ID      {}", info.workspace.id);
            println!("我      {}", info.me_name);
            println!("仓库    {}", info.repo);
            println!(
                "任务    {} 个（未关闭 {}）",
                info.issue_count, info.open_issues
            );
            println!("智能体  {} 个", info.agent_count);
            println!(
                "累计    {} tok · ${:.4}",
                info.total_tokens, info.cost_usd
            );
            println!("状态列  {}", info.states.join(" / "));
            Ok(())
        }
        "ls" | "list" => {
            let current_id = ctx.current_workspace()?.id;
            for w in ctx.workspaces()? {
                let current = if w.id == current_id { "  *" } else { "" };
                println!("{}  {}  {}{}", w.id, w.slug, w.name, current);
            }
            Ok(())
        }
        "new" | "create" => {
            let name = args
                .pos(0)
                .ok_or("用法：teamai workspace new <名字> [--slug 短名]")?;
            let ws = ctx.create_workspace(&name, args.opt("--slug").as_deref())?;
            println!("{}  {}  {}", ws.id, ws.slug, ws.name);
            println!("用 --workspace {} 选择该工作区", ws.slug);
            Ok(())
        }
        "edit" | "rename" => {
            let which = args.pos(0).ok_or(
                "用法：teamai workspace edit <slug|编号> [--name 名字] [--slug 短名]",
            )?;
            let name = args.opt("--name");
            let slug = args.opt("--slug");
            if name.is_none() && slug.is_none() {
                return Err("至少提供 --name 或 --slug".into());
            }
            let ws = ctx.update_workspace(&which, name.as_deref(), slug.as_deref())?;
            println!("{}  {}  {}", ws.id, ws.slug, ws.name);
            Ok(())
        }
        "rm" | "delete" => {
            let which = args
                .pos(0)
                .ok_or("用法：teamai workspace rm <slug|编号>")?;
            let ws = ctx.delete_workspace(&which)?;
            println!("已删除工作区 {}  {}  {}", ws.id, ws.slug, ws.name);
            Ok(())
        }
        "switch" => {
            let which = args
                .pos(0)
                .ok_or("用法：teamai workspace switch <slug|编号>")?;
            let ws = ctx.switch_workspace(&which)?;
            println!("已切换到工作区 {}  {}  {}", ws.id, ws.slug, ws.name);
            Ok(())
        }
        other => Err(format!("未知子命令：workspace {other}（info/ls/new/edit/rm/switch）").into()),
    }
}

fn cmd_search(ctx: &Ctx, raw: &[String]) -> CliResult {
    let args = Args::new(raw);
    let query = args
        .pos(0)
        .ok_or("用法：teamai search <关键词> [--kind issues,docs,...] [--limit N]")?;
    let limit = match args.opt("--limit") {
        Some(raw) => raw
            .parse::<usize>()
            .map_err(|_| format!("limit 必须是正整数：{raw}"))?,
        None => 20,
    };
    let kind = args.opt("--kind");
    let results = ctx.search(&query, limit, kind.as_deref())?;
    if results.total == 0 {
        println!("没有找到与「{}」相关的内容", results.query);
        return Ok(());
    }
    println!("任务（{}）", results.issues.len());
    for hit in &results.issues {
        println!("  {}  {}", hit.key, hit.issue.title);
    }
    println!("项目（{}）", results.projects.len());
    for project in &results.projects {
        println!("  {}  {}", project.key, project.name);
    }
    println!("项目文档（{}）", results.docs.len());
    for hit in &results.docs {
        println!("  {}  {}", hit.project_key, hit.doc.title);
    }
    println!("聊天（{}）", results.chat_messages.len());
    for hit in &results.chat_messages {
        println!("  {}  {}", hit.thread_title, hit.message.body);
    }
    println!("评论（{}）", results.comments.len());
    for hit in &results.comments {
        println!(
            "  {}  {}",
            hit.issue_key,
            hit.comment.body.replace('\n', " ")
        );
    }
    println!("智能体（{}）", results.agents.len());
    for agent in &results.agents {
        println!("  {}  {}", agent.name, agent.provider);
    }
    println!("技能（{}）", results.skills.len());
    for skill in &results.skills {
        println!("  {}", skill.name);
    }
    Ok(())
}

// ---------------------------------------------------------------- 任务

fn cmd_issue(ctx: &Ctx, rt: &tokio::runtime::Runtime, raw: &[String]) -> CliResult {
    let sub = raw.first().map(|s| s.as_str()).unwrap_or("ls");
    let args = Args::new(if raw.is_empty() { raw } else { &raw[1..] });

    match sub {
        "new" => {
            let usage = "用法：teamai issue new [标题] [--body 正文] [--project 短码] [--state 列名|类别|编号] [--squad 小队] [--priority high] [--assignee 名字|none] [--parent KEY] [--stage N] [--due YYYY-MM-DD] [--estimate N] [--label 标签,标签] [--property 属性=值]";
            let title = args.pos(0).unwrap_or_default();
            let body_flag = args.opt("--body");
            if title.trim().is_empty()
                && !body_flag.as_deref().is_some_and(|body| !body.trim().is_empty())
            {
                return Err(usage.into());
            }
            let mut new = NewIssue::new(title);
            if let Some(body) = body_flag {
                new.body = body;
            }
            if let Some(key) = args.opt("--project") {
                new.project_id = Some(backend::find_project(ctx, &key)?.id);
            }
            if let Some(state) = args.opt("--state") {
                new.state_id = Some(resolve_state_id(ctx, &state)?);
            }
            if let Some(squad) = args.opt("--squad") {
                new.squad_id = Some(backend::find_squad(ctx, &squad)?.id);
            }
            if let Some(p) = args.opt("--priority") {
                new.priority = parse_priority(&p)?;
            }
            if let Some(name) = args.opt("--assignee") {
                new.assignee = if name == "none" || name == "-" || name == "unassigned" {
                    None
                } else {
                    Some(backend::find_member(ctx, &name)?.id)
                };
            }
            if let Some(parent) = args.opt("--parent") {
                new.parent = Some(backend::find_issue(ctx, &parent)?.id);
            }
            if let Some(raw) = args.opt("--stage") {
                new.stage = parse_stage_flag(&raw)?;
            }
            if let Some(raw) = args.opt("--due")
                && !raw.is_empty()
                && raw != "none"
                && raw != "-"
            {
                new.due_at = Some(
                    teamai_core::time::parse_date_ms(&raw)
                        .ok_or_else(|| format!("截止日期格式应为 YYYY-MM-DD：{raw}"))?,
                );
            }
            if let Some(raw) = args.opt("--estimate")
                && !raw.is_empty()
                && raw != "none"
                && raw != "-"
            {
                new.estimate = Some(
                    raw.parse::<i32>()
                        .map_err(|_| format!("预估点数必须是整数：{raw}"))?,
                );
            }
            if let Some(raw) = args.opt("--label") {
                for name in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    new.labels.push(backend::find_label(ctx, name)?.id);
                }
            }
            for raw in args.opts("--property") {
                let (name, value_raw) = raw
                    .split_once('=')
                    .ok_or("--property 格式应为 属性=值")?;
                let prop = backend::find_property(ctx, name.trim())?;
                let value = parse_issue_property_arg(&prop, value_raw)?;
                new.properties.insert(prop.id, value);
            }
            let issue = ctx.create_issue(new)?;
            let lookup = ctx.lookup()?;
            println!("{}  {}", lookup.issue_key(&issue), issue.title);
            Ok(())
        }
        "edit" => {
            let issue = backend::find_issue(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai issue edit <KEY> [--title 标题] [--body 正文] [--priority P] [--due YYYY-MM-DD|none] [--estimate N|none] [--stage N|none]")?,
            )?;
            let mut changed = false;
            if let Some(title) = args.opt("--title") {
                ctx.set_issue_title(issue.id, &title)?;
                changed = true;
            }
            if let Some(body) = args.opt("--body") {
                ctx.set_issue_body(issue.id, &body)?;
                changed = true;
            }
            if let Some(raw) = args.opt("--priority") {
                let priority = parse_priority(&raw)?;
                ctx.set_issue_priority(issue.id, priority)?;
                changed = true;
            }
            if let Some(raw) = args.opt("--due") {
                let due = if raw.is_empty() || raw == "none" || raw == "-" {
                    None
                } else {
                    Some(
                        teamai_core::time::parse_date_ms(&raw)
                            .ok_or_else(|| format!("截止日期格式应为 YYYY-MM-DD：{raw}"))?,
                    )
                };
                ctx.set_issue_due(issue.id, due)?;
                changed = true;
            }
            if let Some(raw) = args.opt("--estimate") {
                let estimate = if raw.is_empty() || raw == "none" || raw == "-" {
                    None
                } else {
                    Some(
                        raw.parse::<i32>()
                            .map_err(|_| format!("预估点数必须是整数：{raw}"))?,
                    )
                };
                ctx.set_issue_estimate(issue.id, estimate)?;
                changed = true;
            }
            if let Some(raw) = args.opt("--stage") {
                let stage = parse_stage_flag(&raw)?;
                ctx.set_stage(issue.id, stage)?;
                changed = true;
            }
            if !changed {
                return Err("至少给 --title / --body / --priority / --due / --estimate / --stage 之一".into());
            }
            let lookup = ctx.lookup()?;
            println!("已更新 {}", lookup.issue_key(&issue));
            Ok(())
        }
        "batch" => {
            let ids: Vec<teamai_core::ids::IssueId> = args
                .positional()
                .iter()
                .map(|raw| backend::find_issue(ctx, raw).map(|issue| issue.id))
                .collect::<CliResult<Vec<_>>>()?;
            if ids.is_empty() {
                return Err(
                    "用法：teamai issue batch <KEY> [<KEY> ...] [--state 列名|类别] [--priority P] [--assignee 名字|我|none] [--project 短码|none] [--squad 小队|none] [--stage N|none] [--add-label 标签] [--remove-label 标签]"
                        .into(),
                );
            }
            let mut patch = BatchIssuePatch::default();
            if let Some(raw) = args.opt("--state") {
                patch.state_id = Some(resolve_state_id(ctx, &raw)?);
            }
            if let Some(raw) = args.opt("--priority") {
                patch.priority = Some(parse_priority(&raw)?);
            }
            if let Some(raw) = args.opt("--assignee") {
                patch.assignee = Some(
                    if raw.is_empty()
                        || matches!(raw.as_str(), "none" | "-" | "unassigned")
                    {
                        None
                    } else if raw == "我" || raw.eq_ignore_ascii_case("me") {
                        Some(ctx.me_id()?)
                    } else {
                        Some(find_member(ctx, &raw)?.id)
                    },
                );
            }
            if let Some(raw) = args.opt("--project") {
                patch.project_id = Some(
                    if raw.is_empty()
                        || matches!(raw.as_str(), "none" | "-" | "0" | "null")
                    {
                        None
                    } else {
                        Some(backend::find_project(ctx, &raw)?.id)
                    },
                );
            }
            if let Some(raw) = args.opt("--squad") {
                patch.squad_id = Some(
                    if raw.is_empty()
                        || matches!(raw.as_str(), "none" | "-" | "0" | "null")
                    {
                        None
                    } else {
                        Some(backend::find_squad(ctx, &raw)?.id)
                    },
                );
            }
            if let Some(raw) = args.opt("--stage") {
                patch.stage = Some(parse_stage_flag(&raw)?);
            }
            for raw in args.opts("--add-label") {
                for part in raw.split(',').map(str::trim).filter(|part| !part.is_empty()) {
                    patch.add_labels.push(backend::find_label(ctx, part)?.id);
                }
            }
            for raw in args.opts("--remove-label") {
                for part in raw.split(',').map(str::trim).filter(|part| !part.is_empty()) {
                    patch.remove_labels.push(backend::find_label(ctx, part)?.id);
                }
            }
            if patch.is_empty() {
                return Err(
                    "至少给 --state / --priority / --assignee / --project / --squad / --stage / --add-label / --remove-label 之一"
                        .into(),
                );
            }
            let batch = ctx.batch_update_issues(&ids, &patch)?;
            println!(
                "{}  已批量更新 {} 个任务  {}",
                batch.id, batch.issue_count, batch.summary
            );
            Ok(())
        }
        "undo" => {
            let id = match args.pos(0).filter(|raw| !raw.is_empty() && raw != "last") {
                Some(raw) => raw
                    .parse::<teamai_core::ids::BatchId>()
                    .map_err(|_| format!("无法解析的批次编号：{raw}"))?,
                None => ctx
                    .latest_issue_batch()?
                    .ok_or("没有可撤销的批量编辑")?
                    .id,
            };
            let batch = ctx.undo_issue_batch(id)?;
            println!(
                "{}  已撤销批量编辑（{} 个任务）",
                batch.id, batch.issue_count
            );
            Ok(())
        }
        "batches" => {
            let limit = match args.opt("--limit") {
                Some(raw) => raw
                    .parse::<usize>()
                    .map_err(|_| format!("limit 必须是正整数：{raw}"))?,
                None => 20,
            };
            for batch in ctx.issue_batches(limit)? {
                println!(
                    "{}  {}  {} 个任务  {}",
                    batch.id,
                    if batch.undone_at.is_some() {
                        "已撤销"
                    } else {
                        "可撤销"
                    },
                    batch.issue_count,
                    batch.summary
                );
            }
            Ok(())
        }
        "subscribe" => {
            let key = args.pos(0).ok_or("用法：teamai issue subscribe <KEY>")?;
            let issue = backend::find_issue(ctx, &key)?;
            let subscribed = ctx.subscribe_issue(issue.id)?;
            let lookup = ctx.lookup()?;
            println!(
                "{}  {}",
                lookup.issue_key(&issue),
                if subscribed { "已订阅" } else { "订阅失败" }
            );
            Ok(())
        }
        "unsubscribe" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai issue unsubscribe <KEY>")?;
            let issue = backend::find_issue(ctx, &key)?;
            let subscribed = ctx.unsubscribe_issue(issue.id)?;
            let lookup = ctx.lookup()?;
            println!(
                "{}  {}",
                lookup.issue_key(&issue),
                if subscribed { "仍然订阅" } else { "已取消订阅" }
            );
            Ok(())
        }
        "subscribers" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai issue subscribers <KEY>")?;
            let issue = backend::find_issue(ctx, &key)?;
            let members = ctx.issue_subscribers(issue.id)?;
            let lookup = ctx.lookup()?;
            let names: Vec<String> = members.into_iter().map(|m| m.name).collect();
            println!(
                "{}  订阅者（{}）：{}",
                lookup.issue_key(&issue),
                names.len(),
                if names.is_empty() {
                    "无".into()
                } else {
                    names.join("、")
                }
            );
            Ok(())
        }
        "ls" | "list" => {
            if let Some(view) = args.opt("--view") {
                if args
                    .raw
                    .iter()
                    .any(|arg| arg.starts_with("--") && arg != "--view")
                {
                    return Err("--view 不能与其他筛选参数同时使用".into());
                }
                let (_, issues) = ctx.view_issues(&view, None, 0)?;
                if issues.is_empty() {
                    println!("（没有任务）");
                    return Ok(());
                }
                let lookup = ctx.lookup()?;
                for issue in &issues {
                    println!("{}", issue_line(issue, &lookup));
                }
                return Ok(());
            }
            let (assignee, unassigned) = match args.opt("--assignee") {
                Some(raw) if raw.is_empty() || raw == "none" || raw == "-" || raw == "unassigned" => {
                    (None, true)
                }
                Some(raw) => (Some(find_member(ctx, &raw)?.id), false),
                None => (None, false),
            };
            let property_filters =
                resolve_cli_property_filters(ctx, &args.opts("--property"))?;
            let filter = IssueFilter {
                open_only: args.has("--open"),
                overdue: args.has("--overdue"),
                blocked: args.has("--blocked"),
                no_due: args.has("--no-due"),
                no_estimate: args.has("--no-estimate"),
                due_after: args
                    .opt("--due-after")
                    .map(|raw| parse_due_bound(&raw, "--due-after"))
                    .transpose()?,
                due_before: args
                    .opt("--due-before")
                    .map(|raw| parse_due_bound(&raw, "--due-before"))
                    .transpose()?,
                created_after: args
                    .opt("--created-after")
                    .map(|raw| parse_due_bound(&raw, "--created-after"))
                    .transpose()?,
                created_before: args
                    .opt("--created-before")
                    .map(|raw| parse_due_bound(&raw, "--created-before"))
                    .transpose()?,
                updated_after: args
                    .opt("--updated-after")
                    .map(|raw| parse_due_bound(&raw, "--updated-after"))
                    .transpose()?,
                updated_before: args
                    .opt("--updated-before")
                    .map(|raw| parse_due_bound(&raw, "--updated-before"))
                    .transpose()?,
                unlabeled: args.has("--unlabeled"),
                state_ids: match args.opt("--state") {
                    Some(raw) => raw
                        .split(',')
                        .map(str::trim)
                        .filter(|p| !p.is_empty())
                        .map(|part| resolve_state_id(ctx, part))
                        .collect::<CliResult<Vec<_>>>()?,
                    None => Vec::new(),
                },
                sort: match args.opt("--sort") {
                    Some(raw) => resolve_cli_issue_sort(ctx, &raw)?,
                    None => teamai_store::IssueSort::Board,
                },
                property_filters,
                offset: match args.opt("--offset") {
                    Some(raw) => raw
                        .parse::<usize>()
                        .map_err(|_| format!("offset 必须是非负整数：{raw}"))?,
                    None => 0,
                },
                search: args.opt("--search"),
                assignee,
                creator: match args.opt("--creator") {
                    Some(raw) => Some(find_member(ctx, &raw)?.id),
                    None => None,
                },
                parent: match args.opt("--parent") {
                    Some(raw) if matches!(raw.to_ascii_lowercase().as_str(), "none" | "-" | "0" | "null") => None,
                    Some(raw) => Some(backend::find_issue(ctx, &raw)?.id),
                    None => None,
                },
                unparented: args.opt("--parent").is_some_and(|raw| {
                    matches!(raw.to_ascii_lowercase().as_str(), "none" | "-" | "0" | "null")
                }),
                unassigned,
                priority: match args.opt("--priority") {
                    Some(raw) => Some(parse_priority(&raw)?),
                    None => None,
                },
                label_ids: match args.opt("--label") {
                    Some(raw) => raw
                        .split(',')
                        .map(str::trim)
                        .filter(|p| !p.is_empty())
                        .map(|part| backend::find_label(ctx, part).map(|l| l.id))
                        .collect::<CliResult<Vec<_>>>()?,
                    None => Vec::new(),
                },
                project_id: match args.opt("--project") {
                    Some(k)
                        if matches!(
                            k.to_ascii_lowercase().as_str(),
                            "none" | "-" | "0" | "null"
                        ) =>
                    {
                        None
                    }
                    Some(k) => Some(backend::find_project(ctx, &k)?.id),
                    None => None,
                },
                unprojected: args.opt("--project").is_some_and(|raw| {
                    matches!(
                        raw.to_ascii_lowercase().as_str(),
                        "none" | "-" | "0" | "null"
                    )
                }),
                squad_id: match args.opt("--squad") {
                    Some(k)
                        if matches!(
                            k.to_ascii_lowercase().as_str(),
                            "none" | "-" | "0" | "null"
                        ) =>
                    {
                        None
                    }
                    Some(k) => Some(backend::find_squad(ctx, &k)?.id),
                    None => None,
                },
                unsquaded: args.opt("--squad").is_some_and(|raw| {
                    matches!(
                        raw.to_ascii_lowercase().as_str(),
                        "none" | "-" | "0" | "null"
                    )
                }),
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
            if let Some(creator) = issue.creator {
                println!("创建人 {}", lookup.member(Some(creator)));
            }
            println!(
                "创建 {} · 更新 {}",
                teamai_core::time::format_datetime(issue.created_at),
                teamai_core::time::format_datetime(issue.updated_at)
            );
            if let Some(due) = issue.due_at {
                println!("截止 {}", teamai_core::time::format_date(due));
            }
            if let Some(estimate) = issue.estimate {
                println!("预估 {} 点", estimate);
            }
            if let Some(stage) = issue.stage {
                println!("阶段 {stage}");
            }
            if let Some(sid) = issue.squad_id
                && let Ok(squads) = ctx.squads()
                && let Some(squad) = squads.iter().find(|s| s.id == sid)
            {
                println!("小队 {}", squad.name);
            }
            if !issue.labels.is_empty() && let Ok(labels) = ctx.labels() {
                let names: Vec<String> = issue
                    .labels
                    .iter()
                    .filter_map(|id| labels.iter().find(|l| l.id == *id))
                    .map(|l| l.name.clone())
                    .collect();
                if !names.is_empty() {
                    println!("标签 {}", names.join("、"));
                }
            }
            if !issue.properties.is_empty()
                && let Ok(props) = ctx.properties(true)
            {
                let members = ctx.members().unwrap_or_default();
                let mut rows = Vec::new();
                for prop in &props {
                    if let Some(value) = issue.properties.get(&prop.id) {
                        let suffix = if prop.archived { "（已归档）" } else { "" };
                        rows.push(format!(
                            "{}{}：{}",
                            prop.name,
                            suffix,
                            property_value_label(prop, value, &members)
                        ));
                    }
                }
                if !rows.is_empty() {
                    println!("自定义属性");
                    for row in rows {
                        println!("  {row}");
                    }
                }
            }
            if let Some(pid) = issue.parent
                && let Ok(parent) = ctx.issue(pid)
            {
                println!("父任务 {}  {}", lookup.issue_key(&parent), parent.title);
            }
            if !issue.body.trim().is_empty() {
                println!("\n{}", issue.body.trim());
            }

            let children = ctx.issue_children(issue.id).unwrap_or_default();
            if !children.is_empty() {
                println!("\n子任务：");
                for child in &children {
                    println!(
                        "  {}  {}  {}",
                        lookup.issue_key(child),
                        child.title,
                        lookup.state(child.state_id)
                    );
                }
            }
            let blockers = ctx.open_blockers(issue.id).unwrap_or_default();
            if !blockers.is_empty() {
                println!("\n未完成阻塞：");
                for id in blockers {
                    match ctx.issue(id) {
                        Ok(peer) => println!("  {}  {}", lookup.issue_key(&peer), peer.title),
                        Err(_) => println!("  {id}"),
                    }
                }
            }
            let relations = ctx.issue_relations(issue.id).unwrap_or_default();
            if !relations.is_empty() {
                println!("\n关联：");
                for rel in &relations {
                    let peer_id = if rel.from == issue.id {
                        rel.to
                    } else {
                        rel.from
                    };
                    match ctx.issue(peer_id) {
                        Ok(peer) => println!(
                            "  {}  {}  {}",
                            rel.kind.label(),
                            lookup.issue_key(&peer),
                            peer.title
                        ),
                        Err(_) => println!("  {}  {peer_id}", rel.kind.label()),
                    }
                }
            }
            let prs = ctx.pull_requests(issue.id).unwrap_or_default();
            if !prs.is_empty() {
                println!("\n关联 PR：");
                for pr in &prs {
                    println!(
                        "  {} #{}  {}  {}",
                        pr.provider,
                        pr.number,
                        pr.status.label(),
                        pr.url
                    );
                }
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
                    println!("  {} · {}  [{}]", lookup.member(c.author), c.body, c.id);
                }
            }

            let activities = ctx.activities(issue.id, 20).unwrap_or_default();
            if !activities.is_empty() {
                println!("\n动态：");
                for a in &activities {
                    println!("  {}", a.kind.summary(|id| lookup.state(id)));
                }
            }
            let reviews = ctx.reviews(issue.id).unwrap_or_default();
            if !reviews.is_empty() {
                println!("\n评审记录：");
                for r in &reviews {
                    println!(
                        "  {}  {}  {}",
                        teamai_core::time::format_datetime(r.created_at),
                        lookup.member(r.reviewer),
                        r.verdict.label()
                    );
                    let body = r.body.trim();
                    if !body.is_empty() {
                        println!("    {body}");
                    }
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
            let state_id = resolve_state_id(ctx, &target)?;
            let state = ctx
                .states()?
                .into_iter()
                .find(|s| s.id == state_id)
                .ok_or_else(|| format!("找不到状态列：{target}"))?;
            let moved = ctx.move_issue_to(issue.id, state.category)?;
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
        "parent" => {
            let issue = backend::find_issue(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai issue parent <KEY> <父KEY|none>")?,
            )?;
            let raw = args.pos(1).ok_or("缺少父任务 KEY（none 表示清除）")?;
            let parent = if raw == "none" || raw == "-" || raw == "0" {
                None
            } else {
                Some(backend::find_issue(ctx, &raw)?.id)
            };
            let updated = ctx.set_parent(issue.id, parent)?;
            let lookup = ctx.lookup()?;
            let parent_key = match updated.parent {
                Some(pid) => ctx
                    .issue(pid)
                    .map(|p| lookup.issue_key(&p))
                    .unwrap_or_else(|_| pid.to_string()),
                None => "无".into(),
            };
            println!("{}  父任务：{}", lookup.issue_key(&updated), parent_key);
            Ok(())
        }
        "project" => {
            let issue = backend::find_issue(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai issue project <KEY> <项目短码|名字|编号|none>")?,
            )?;
            let raw = args
                .pos(1)
                .ok_or("用法：teamai issue project <KEY> <项目短码|名字|编号|none>")?;
            let project = if raw == "none" || raw == "-" || raw == "0" {
                None
            } else {
                Some(backend::find_project(ctx, &raw)?.id)
            };
            let updated = ctx.set_issue_project(issue.id, project)?;
            let lookup = ctx.lookup()?;
            let project = updated
                .project_id
                .and_then(|id| lookup.projects.get(&id).cloned())
                .unwrap_or_else(|| "无".into());
            println!("{}  项目 {}", lookup.issue_key(&updated), project);
            Ok(())
        }
        "subtasks" => {
            let issue = backend::find_issue(
                ctx,
                &args.pos(0).ok_or("用法：teamai issue subtasks <KEY>")?,
            )?;
            let children = ctx.issue_children(issue.id)?;
            let lookup = ctx.lookup()?;
            if children.is_empty() {
                println!("（没有子任务）");
                return Ok(());
            }
            let mut current: Option<Option<i32>> = None;
            for child in &children {
                if current != Some(child.stage) {
                    match child.stage {
                        Some(stage) => println!("阶段 {stage}"),
                        None => println!("未分阶段"),
                    }
                    current = Some(child.stage);
                }
                println!("  {}", issue_line(child, &lookup));
            }
            Ok(())
        }
        "comment" => {
            let issue = backend::find_issue(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai issue comment <KEY> <正文> [--file 附件]")?,
            )?;
            let body = args.pos(1).ok_or("缺少评论内容")?;
            let files: Vec<NewAttachment> = args
                .opts("--file")
                .into_iter()
                .map(NewAttachment::from_path)
                .collect::<Result<Vec<_>, _>>()?;
            let attachment_count = files.len();
            let (comment, relayed, queued) = ctx.comment(issue.id, &body, rt)?;
            for file in files {
                ctx.upload_attachment(issue.id, Some(comment.id), file)?;
            }
            let mut line = format!("已评论 · 评论 {}", comment.id);
            if attachment_count > 0 {
                line.push_str(&format!(" · 附件 {attachment_count} 个"));
            }
            if !relayed.is_empty() {
                line.push_str(&format!(" · @ 接力给 {}", relayed.join("、")));
            }
            if !queued.is_empty() {
                line.push_str(&format!(
                    " · 已排队给 {}，等当前运行结束",
                    queued.join("、")
                ));
            }
            println!("{line}");
            Ok(())
        }
        "attachment" => {
            let sub = args
                .pos(0)
                .ok_or("用法：teamai issue attachment ls|add|download|rm ...")?;
            match sub.as_str() {
                "ls" | "list" => {
                    let issue = backend::find_issue(
                        ctx,
                        &args
                            .pos(1)
                            .ok_or("用法：teamai issue attachment ls <KEY>")?,
                    )?;
                    let attachments = ctx.attachments(issue.id)?;
                    if attachments.is_empty() {
                        println!("（这个任务没有附件）");
                    } else {
                        println!("附件（{}）", attachments.len());
                        for attachment in attachments {
                            let comment = attachment
                                .comment_id
                                .map(|id| format!(" · 评论 {id}"))
                                .unwrap_or_default();
                            println!(
                                "  {}  {}  {}  {}{}",
                                attachment.id,
                                attachment.filename,
                                attachment.size_label(),
                                attachment.content_type,
                                comment
                            );
                        }
                    }
                    Ok(())
                }
                "add" => {
                    let issue = backend::find_issue(
                        ctx,
                        &args
                            .pos(1)
                            .ok_or("用法：teamai issue attachment add <KEY> <文件> [--comment 评论id] [--name 名字] [--type 类型]")?,
                    )?;
                    let path = args.pos(2).ok_or("缺少要上传的文件路径")?;
                    let mut file = NewAttachment::from_path(&path)?;
                    if let Some(name) = args.opt("--name") {
                        file.filename = name;
                    }
                    if let Some(content_type) = args.opt("--type") {
                        file.content_type = content_type;
                    }
                    let comment_id = match args.opt("--comment") {
                        Some(raw) => Some(
                            raw.parse::<teamai_core::ids::CommentId>()
                                .map_err(|_| format!("无法解析的评论编号：{raw}"))?,
                        ),
                        None => None,
                    };
                    let attachment = ctx.upload_attachment(issue.id, comment_id, file)?;
                    println!(
                        "已上传附件 {}  {}  {}{}",
                        attachment.id,
                        attachment.filename,
                        attachment.size_label(),
                        attachment
                            .comment_id
                            .map(|id| format!(" · 评论 {id}"))
                            .unwrap_or_default()
                    );
                    Ok(())
                }
                "download" | "get" => {
                    let raw = args
                        .pos(1)
                        .ok_or("用法：teamai issue attachment download <附件id> [--output 文件|目录|-]")?;
                    let id: teamai_core::ids::AttachmentId = raw
                        .parse()
                        .map_err(|_| format!("无法解析的附件编号：{raw}"))?;
                    let attachment = ctx.attachment(id)?;
                    let data = ctx.attachment_data(id)?;
                    match args.opt("--output").as_deref() {
                        Some("-") => {
                            use std::io::Write as _;
                            std::io::stdout().write_all(&data)?;
                        }
                        output => {
                            let output =
                                output.unwrap_or(attachment.filename.as_str());
                            let path = std::path::PathBuf::from(output);
                            let dest = if path.is_dir() {
                                path.join(&attachment.filename)
                            } else {
                                path
                            };
                            if let Some(parent) = dest.parent()
                                && !parent.as_os_str().is_empty()
                            {
                                std::fs::create_dir_all(parent)?;
                            }
                            std::fs::write(&dest, &data)?;
                            println!(
                                "已下载附件 {} -> {}（{}）",
                                attachment.id,
                                dest.display(),
                                attachment.size_label()
                            );
                        }
                    }
                    Ok(())
                }
                "rm" | "delete" => {
                    let raw = args
                        .pos(1)
                        .ok_or("用法：teamai issue attachment rm <附件id>")?;
                    let id: teamai_core::ids::AttachmentId = raw
                        .parse()
                        .map_err(|_| format!("无法解析的附件编号：{raw}"))?;
                    let attachment = ctx.delete_attachment(id)?;
                    println!("已删除附件 {}  {}", attachment.id, attachment.filename);
                    Ok(())
                }
                other => Err(format!("未知的 attachment 子命令：{other}").into()),
            }
        }
        "deliverables" => {
            let issue = backend::find_issue(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai issue deliverables <KEY>")?,
            )?;
            let files = ctx.deliverables(issue.id)?;
            if files.is_empty() {
                println!("（这个任务还没有交付物）");
            } else {
                println!("交付物（{}）", files.len());
                for file in files {
                    println!(
                        "  {}  v{}  {}  {}  {} 个版本",
                        file.filename,
                        file.latest_version,
                        file.category.label(),
                        file.latest.size_label(),
                        file.versions.len()
                    );
                    for (index, version) in file.versions.iter().enumerate() {
                        println!(
                            "    v{}  {}  {}  {}",
                            index + 1,
                            version.id,
                            version.size_label(),
                            version.content_type
                        );
                    }
                }
            }
            Ok(())
        }
        "comment-rm" => {
            let issue = backend::find_issue(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai issue comment-rm <KEY> <评论id>")?,
            )?;
            let raw = args
                .pos(1)
                .ok_or("用法：teamai issue comment-rm <KEY> <评论id>")?;
            let comment_id: teamai_core::ids::CommentId = raw
                .parse()
                .map_err(|_| format!("无法解析的评论编号：{raw}"))?;
            ctx.delete_comment(issue.id, comment_id)?;
            println!("已删除评论");
            Ok(())
        }
        "comment-edit" => {
            let issue = backend::find_issue(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai issue comment-edit <KEY> <评论id> <新正文>")?,
            )?;
            let raw = args
                .pos(1)
                .ok_or("用法：teamai issue comment-edit <KEY> <评论id> <新正文>")?;
            let comment_id: teamai_core::ids::CommentId = raw
                .parse()
                .map_err(|_| format!("无法解析的评论编号：{raw}"))?;
            let body = args
                .pos(2)
                .ok_or("用法：teamai issue comment-edit <KEY> <评论id> <新正文>")?;
            let updated = ctx.update_comment(issue.id, comment_id, &body)?;
            println!("已更新评论 {}", updated.id);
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
        "retry" => {
            let issue = backend::find_issue(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai issue retry <KEY> [--run 运行id]")?,
            )?;
            let run = match args.opt("--run") {
                Some(raw) => {
                    let run_id: teamai_core::ids::RunId = raw
                        .parse()
                        .map_err(|_| format!("无法解析的运行编号：{raw}"))?;
                    ctx.runs(issue.id, 500)?
                        .into_iter()
                        .find(|r| r.id == run_id)
                        .ok_or_else(|| format!("这个任务没有这次运行：{raw}"))?
                }
                None => ctx
                    .runs(issue.id, 50)?
                    .into_iter()
                    .find(|r| matches!(r.status, RunStatus::Failed | RunStatus::Cancelled))
                    .ok_or("这个任务没有失败或已取消的运行可以重试")?,
            };
            let new_run = ctx.retry_run(run.id, rt)?;
            println!("已重试运行 {}，新运行 {}", run.id, new_run);
            Ok(())
        }
        "rm" | "delete" => {
            let issue = backend::find_issue(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai issue rm <KEY>")?,
            )?;
            let key = ctx.lookup()?.issue_key(&issue);
            ctx.delete_issue(issue.id)?;
            println!("已删除任务 {key}");
            Ok(())
        }
        "clone" => {
            let issue = backend::find_issue(
                ctx,
                &args.pos(0).ok_or("用法：teamai issue clone <KEY> [--title 新标题]")?,
            )?;
            let cloned = ctx.clone_issue(issue.id, args.opt("--title").as_deref())?;
            let lookup = ctx.lookup()?;
            println!(
                "已复制为 {}  {}",
                lookup.issue_key(&cloned),
                cloned.title
            );
            Ok(())
        }
        "prs" => {
            let issue = backend::find_issue(
                ctx,
                &args.pos(0).ok_or("用法：teamai issue prs <KEY>")?,
            )?;
            let prs = ctx.pull_requests(issue.id)?;
            if prs.is_empty() {
                println!("（这个任务还没有 PR）");
            }
            for pr in prs {
                println!(
                    "{}  {} #{}  {}  {}",
                    pr.id,
                    pr.provider,
                    pr.number,
                    pr.status.label(),
                    pr.url
                );
            }
            Ok(())
        }
        "pr-add" => {
            let issue = backend::find_issue(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai issue pr-add <KEY> <provider> <number> <url> [--integration id]")?,
            )?;
            let provider = args.pos(1).ok_or("缺少 provider")?;
            let number: i64 = args
                .pos(2)
                .ok_or("缺少 PR 编号")?
                .parse()
                .map_err(|_| "PR 编号必须是数字".to_string())?;
            let url = args.pos(3).ok_or("缺少 PR 链接")?;
            let integration_id = match args.opt("--integration") {
                Some(raw) => Some(
                    raw.parse::<IntegrationId>()
                        .map_err(|_| format!("无法解析的集成编号：{raw}"))?,
                ),
                None => None,
            };
            let pr = ctx.link_pull_request(
                issue.id,
                &provider,
                number,
                &url,
                integration_id,
                args.opt("--head"),
                args.opt("--base"),
            )?;
            println!(
                "{}  {} #{}  {}",
                pr.id,
                pr.provider,
                pr.number,
                pr.status.label()
            );
            Ok(())
        }
        "pr-status" => {
            let issue = backend::find_issue(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai issue pr-status <KEY> <pr_id> <open|merged|closed|draft>")?,
            )?;
            let pr_id: teamai_core::ids::PullRequestId = args
                .pos(1)
                .ok_or("缺少 PR 编号")?
                .parse()
                .map_err(|_| "无法解析的 PR 编号".to_string())?;
            let status = parse_pr_status(&args.pos(2).ok_or("缺少 PR 状态")?)?;
            let pr = ctx.update_pull_request_status(issue.id, pr_id, status)?;
            println!("{} #{} → {}", pr.provider, pr.number, pr.status.label());
            Ok(())
        }
        "pr-rm" => {
            let issue = backend::find_issue(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai issue pr-rm <KEY> <pr_id>")?,
            )?;
            let pr_id: teamai_core::ids::PullRequestId = args
                .pos(1)
                .ok_or("缺少 PR 编号")?
                .parse()
                .map_err(|_| "无法解析的 PR 编号".to_string())?;
            ctx.unlink_pull_request(issue.id, pr_id)?;
            println!("已解绑 PR {}", pr_id);
            Ok(())
        }
        "rel-add" => {
            let issue = backend::find_issue(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai issue rel-add <KEY> <目标KEY> [--kind blocks|blocked_by|relates|duplicates]")?,
            )?;
            let to = backend::find_issue(ctx, &args.pos(1).ok_or("缺少目标 KEY")?)?;
            let kind: RelationKind = args
                .opt("--kind")
                .unwrap_or_else(|| "relates".into())
                .parse()
                .map_err(|e: String| e)?;
            let _ = ctx.add_issue_relation(issue.id, to.id, kind)?;
            let lookup = ctx.lookup()?;
            println!(
                "{}  {}  {}",
                lookup.issue_key(&issue),
                kind.label(),
                lookup.issue_key(&to)
            );
            Ok(())
        }
        "label-add" => {
            let issue = backend::find_issue(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai issue label-add <KEY> <标签id|名字>")?,
            )?;
            let label = backend::find_label(ctx, &args.pos(1).ok_or("缺少标签")?)?;
            let updated = ctx.add_issue_label(issue.id, label.id)?;
            let lookup = ctx.lookup()?;
            println!(
                "{}  已加标签「{}」",
                lookup.issue_key(&updated),
                label.name
            );
            Ok(())
        }
        "label-rm" => {
            let issue = backend::find_issue(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai issue label-rm <KEY> <标签id|名字>")?,
            )?;
            let label = backend::find_label(ctx, &args.pos(1).ok_or("缺少标签")?)?;
            let updated = ctx.remove_issue_label(issue.id, label.id)?;
            let lookup = ctx.lookup()?;
            println!(
                "{}  已移除标签「{}」",
                lookup.issue_key(&updated),
                label.name
            );
            Ok(())
        }
        "rels" => {
            let issue = backend::find_issue(
                ctx,
                &args.pos(0).ok_or("用法：teamai issue rels <KEY>")?,
            )?;
            let rels = ctx.issue_relations(issue.id)?;
            let lookup = ctx.lookup()?;
            if rels.is_empty() {
                println!("（没有关联任务）");
            }
            for r in rels {
                if let Ok(target) = ctx.issue(r.to) {
                    println!(
                        "{}  {}  {}",
                        r.kind.label(),
                        lookup.issue_key(&target),
                        target.title
                    );
                }
            }
            Ok(())
        }
        "rel-rm" => {
            let issue = backend::find_issue(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai issue rel-rm <KEY> <目标KEY> [--kind ...]")?,
            )?;
            let to = backend::find_issue(ctx, &args.pos(1).ok_or("缺少目标 KEY")?)?;
            let kind: RelationKind = args
                .opt("--kind")
                .unwrap_or_else(|| "relates".into())
                .parse()
                .map_err(|e: String| e)?;
            ctx.remove_issue_relation(issue.id, to.id, kind)?;
            let lookup = ctx.lookup()?;
            println!(
                "已移除 {} → {} ({})",
                lookup.issue_key(&issue),
                lookup.issue_key(&to),
                kind.label()
            );
            Ok(())
        }
        "blockers" => {
            let issue = backend::find_issue(
                ctx,
                &args.pos(0).ok_or("用法：teamai issue blockers <KEY>")?,
            )?;
            let blockers = ctx.open_blockers(issue.id)?;
            let lookup = ctx.lookup()?;
            if blockers.is_empty() {
                println!("{} 没有被未完成任务阻塞", lookup.issue_key(&issue));
            }
            for id in blockers {
                if let Ok(blocker) = ctx.issue(id) {
                    println!(
                        "{}  {}",
                        lookup.issue_key(&blocker),
                        blocker.title
                    );
                }
            }
            Ok(())
        }
        "property" => {
            let pargs = Args::new(if raw.len() > 1 { &raw[1..] } else { &[] });
            let action = pargs.pos(0).unwrap_or_else(|| "ls".into());
            match action.as_str() {
                "ls" | "list" => {
                    let key = pargs
                        .pos(1)
                        .ok_or("用法：teamai issue property ls <KEY>")?;
                    let issue = backend::find_issue(ctx, &key)?;
                    let props = ctx.properties(true)?;
                    let members = ctx.members().unwrap_or_default();
                    let mut rows = Vec::new();
                    for prop in &props {
                        if let Some(value) = issue.properties.get(&prop.id) {
                            rows.push(format!(
                                "{}：{}{}",
                                prop.name,
                                property_value_label(prop, value, &members),
                                if prop.archived { "（已归档）" } else { "" }
                            ));
                        }
                    }
                    if rows.is_empty() {
                        println!("（这个任务没有自定义属性值）");
                    } else {
                        let lookup = ctx.lookup()?;
                        println!("{}  自定义属性", lookup.issue_key(&issue));
                        for row in rows {
                            println!("  {row}");
                        }
                    }
                    Ok(())
                }
                "set" => {
                    let key = pargs
                        .pos(1)
                        .ok_or("用法：teamai issue property set <KEY> --name <属性> --value <值>")?;
                    let prop_ref = pargs
                        .opt("--name")
                        .or_else(|| pargs.pos(2))
                        .ok_or("缺少属性名（--name）")?;
                    let value_raw = pargs
                        .opt("--value")
                        .or_else(|| pargs.pos(3))
                        .ok_or("缺少属性值（--value）")?;
                    let issue = backend::find_issue(ctx, &key)?;
                    let prop = backend::find_property(ctx, &prop_ref)?;
                    let value = parse_issue_property_arg(&prop, &value_raw)?;
                    let updated = ctx.set_issue_property(issue.id, prop.id, value)?;
                    let value = updated
                        .properties
                        .get(&prop.id)
                        .map(|v| property_value_label(&prop, v, &ctx.members().unwrap_or_default()))
                        .unwrap_or_default();
                    let lookup = ctx.lookup()?;
                    println!(
                        "{}  {}：{}",
                        lookup.issue_key(&updated),
                        prop.name,
                        value
                    );
                    Ok(())
                }
                "unset" => {
                    let key = pargs
                        .pos(1)
                        .ok_or("用法：teamai issue property unset <KEY> --name <属性>")?;
                    let prop_ref = pargs
                        .opt("--name")
                        .or_else(|| pargs.pos(2))
                        .ok_or("缺少属性名（--name）")?;
                    let issue = backend::find_issue(ctx, &key)?;
                    let prop = backend::find_property(ctx, &prop_ref)?;
                    let updated = ctx.clear_issue_property(issue.id, prop.id)?;
                    let lookup = ctx.lookup()?;
                    let state = if updated.properties.contains_key(&prop.id) {
                        "仍存在"
                    } else {
                        "已清除"
                    };
                    println!(
                        "{}  {} {}",
                        lookup.issue_key(&updated),
                        prop.name,
                        state
                    );
                    Ok(())
                }
                other => Err(format!(
                    "未知子命令：issue property {other}（ls/set/unset）"
                )
                .into()),
            }
        }
        other => Err(format!("未知子命令：issue {other}").into()),
    }
}

fn parse_integration_kind(raw: &str) -> CliResult<teamai_core::integration::IntegrationKind> {
    use teamai_core::integration::IntegrationKind as K;
    Ok(match raw.trim().to_lowercase().as_str() {
        "github" => K::GitHub,
        "gitlab" => K::GitLab,
        "gitea" => K::Gitea,
        "forgejo" => K::Forgejo,
        other => return Err(format!("未知集成类型：{other}（github/gitlab/gitea/forgejo）").into()),
    })
}

fn parse_channel_kind(raw: &str) -> CliResult<teamai_core::integration::ChannelKind> {
    use teamai_core::integration::ChannelKind as K;
    Ok(match raw.trim().to_lowercase().as_str() {
        "slack" => K::Slack,
        "feishu" | "lark" => K::Feishu,
        "dingtalk" => K::DingTalk,
        "wecom" | "wechatwork" => K::WeCom,
        "telegram" => K::Telegram,
        "wechat" => K::WeChat,
        "webhook" => K::Webhook,
        other => {
            return Err(
                format!("未知渠道类型：{other}（slack/feishu/dingtalk/wecom/telegram/wechat/webhook）").into(),
            );
        }
    })
}

fn parse_pr_status(raw: &str) -> CliResult<teamai_core::integration::PullRequestStatus> {
    use teamai_core::integration::PullRequestStatus as S;
    Ok(match raw.trim().to_lowercase().as_str() {
        "draft" | "草稿" => S::Draft,
        "open" | "待合并" => S::Open,
        "merged" | "已合并" => S::Merged,
        "closed" | "已关闭" => S::Closed,
        other => return Err(format!("未知 PR 状态：{other}（draft/open/merged/closed）").into()),
    })
}

fn cmd_integration(ctx: &Ctx, raw: &[String]) -> CliResult {
    let sub = raw.first().map(|s| s.as_str()).unwrap_or("ls");
    let args = Args::new(if raw.is_empty() { raw } else { &raw[1..] });
    match sub {
        "new" => {
            let name = args
                .pos(0)
                .ok_or("用法：teamai integration new <名字> <github|gitlab|gitea|forgejo> [--base-url URL]")?;
            let kind = parse_integration_kind(&args.pos(1).ok_or("缺少集成类型")?)?;
            let i = ctx.create_integration(&name, kind, args.opt("--base-url"))?;
            println!(
                "{}  {}  {}  {}{}",
                i.id,
                i.name,
                i.kind.label(),
                if i.enabled { "已启用" } else { "已停用" },
                i.base_url
                    .as_deref()
                    .map(|u| format!("  {u}"))
                    .unwrap_or_default()
            );
            Ok(())
        }
        "ls" | "list" => {
            let enabled = enabled_filter_flag(&args)?;
            let kind = args.opt("--kind");
            let list = ctx.integrations_filtered(enabled, kind.as_deref())?;
            if list.is_empty() {
                println!("（没有集成）");
            }
            for i in list {
                println!(
                    "{}  {}  {}  {}{}",
                    i.id,
                    i.name,
                    i.kind.label(),
                    if i.enabled { "已启用" } else { "已停用" },
                    i.base_url
                        .as_deref()
                        .map(|u| format!("  {u}"))
                        .unwrap_or_default()
                );
            }
            Ok(())
        }
        "edit" => {
            let id: IntegrationId = args
                .pos(0)
                .ok_or("用法：teamai integration edit <id> [--name 名字] [--kind 类型] [--base-url URL] [--enable|--disable]")?
                .parse()
                .map_err(|_| "无法解析的集成编号".to_string())?;
            let mut i = ctx
                .integrations()?
                .into_iter()
                .find(|x| x.id == id)
                .ok_or("找不到这个集成")?;
            if let Some(name) = args.opt("--name") {
                i.name = name;
            }
            if let Some(kind) = args.opt("--kind") {
                i.kind = parse_integration_kind(&kind)?;
            }
            if let Some(url) = args.opt("--base-url") {
                i.base_url = if url.trim().is_empty() {
                    None
                } else {
                    Some(url)
                };
            }
            if args.has("--enable") {
                i.enabled = true;
            }
            if args.has("--disable") {
                i.enabled = false;
            }
            let i = ctx.update_integration(i)?;
            println!("{}  {}  {}", i.id, i.name, i.kind.label());
            Ok(())
        }
        "rm" | "delete" => {
            let id: IntegrationId = args
                .pos(0)
                .ok_or("用法：teamai integration rm <id>")?
                .parse()
                .map_err(|_| "无法解析的集成编号".to_string())?;
            ctx.delete_integration(id)?;
            println!("已删除集成 {id}");
            Ok(())
        }
        other => Err(format!("未知子命令：integration {other}").into()),
    }
}

fn cmd_channel(ctx: &Ctx, rt: &tokio::runtime::Runtime, raw: &[String]) -> CliResult {
    let sub = raw.first().map(|s| s.as_str()).unwrap_or("ls");
    let args = Args::new(if raw.is_empty() { raw } else { &raw[1..] });
    match sub {
        "new" => {
            let name = args
                .pos(0)
                .ok_or("用法：teamai channel new <名字> <slack|feishu|dingtalk|wecom|telegram|wechat|webhook> [--room 群/URL] [--enable]")?;
            let kind = parse_channel_kind(&args.pos(1).ok_or("缺少渠道类型")?)?;
            let c = ctx.create_channel(&name, kind, args.opt("--room"), args.has("--enable"))?;
            println!(
                "{}  {}  {}  {}{}",
                c.id,
                c.name,
                c.kind.label(),
                if c.enabled { "已启用" } else { "已停用" },
                c.room.as_deref().map(|r| format!("  {r}")).unwrap_or_default()
            );
            Ok(())
        }
        "ls" | "list" => {
            let enabled = enabled_filter_flag(&args)?;
            let kind = args.opt("--kind");
            let list = ctx.channels_filtered(enabled, kind.as_deref())?;
            if list.is_empty() {
                println!("（没有渠道）");
            }
            for c in list {
                println!(
                    "{}  {}  {}  {}{}",
                    c.id,
                    c.name,
                    c.kind.label(),
                    if c.enabled { "已启用" } else { "已停用" },
                    c.room.as_deref().map(|r| format!("  {r}")).unwrap_or_default()
                );
            }
            Ok(())
        }
        "edit" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai channel edit <渠道id|名字> [--name 名字] [--kind 类型] [--room 群/URL] [--enable|--disable]")?;
            let mut c = backend::find_channel(ctx, &key)?;
            if let Some(name) = args.opt("--name") {
                c.name = name;
            }
            if let Some(kind) = args.opt("--kind") {
                c.kind = parse_channel_kind(&kind)?;
            }
            if let Some(room) = args.opt("--room") {
                c.room = if room.trim().is_empty() {
                    None
                } else {
                    Some(room)
                };
            }
            if args.has("--enable") {
                c.enabled = true;
            }
            if args.has("--disable") {
                c.enabled = false;
            }
            let c = ctx.update_channel(c)?;
            println!("{}  {}  {}", c.id, c.name, c.kind.label());
            Ok(())
        }
        "rm" | "delete" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai channel rm <渠道id|名字>")?;
            let c = backend::find_channel(ctx, &key)?;
            ctx.delete_channel(c.id)?;
            println!("已删除渠道 {}", c.id);
            Ok(())
        }
        "notify" => {
            let pos = args.positional();
            let key = pos
                .first()
                .ok_or("用法：teamai channel notify <渠道id|名字> <正文...>")?;
            let text = pos[1..].join(" ");
            if text.trim().is_empty() {
                return Err("用法：teamai channel notify <渠道id|名字> <正文...>".into());
            }
            let c = backend::find_channel(ctx, key)?;
            ctx.notify_channel(c.id, &text, rt)?;
            println!("已推送到 {}（{}）", c.name, c.kind.label());
            Ok(())
        }
        other => Err(format!("未知子命令：channel {other}").into()),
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
                .ok_or("用法：teamai agent new <名字> [--provider <provider>] [--mcp-config JSON]（用 teamai provider ls 查看预设）")?;
            let provider = args.opt("--provider").unwrap_or_else(|| "mcode".into());
            let runtime_id = match args.opt("--runtime").as_deref() {
                None | Some("" | "local" | "本机" | "none" | "-") => None,
                Some(raw) => Some(
                    raw.parse::<RuntimeId>()
                        .map_err(|_| format!("无法解析的运行时编号：{raw}"))?,
                ),
            };
            let agent = ctx.create_agent(
                &name,
                &provider,
                args.opt("--model"),
                args.opt("--thinking"),
                match args.opt("--mcp-config") {
                    Some(raw) => parse_mcp_config_value(&raw)?,
                    None => None,
                },
                args.opt("--prompt"),
                args.opt("--concurrency").map(|n| n.parse().unwrap_or(1)),
                runtime_id,
            )?;
            let runtime = agent
                .runtime_id
                .map(|id| format!("  runtime {id}"))
                .unwrap_or_default();
            println!("{}  {}（{}）{}", agent.id, agent.name, agent.provider, runtime);
            Ok(())
        }
        "ls" | "list" => {
            let enabled = match (args.has("--enabled"), args.has("--disabled")) {
                (true, true) => return Err("--enabled 与 --disabled 不能同时给".into()),
                (true, false) => Some(true),
                (false, true) => Some(false),
                (false, false) => None,
            };
            let agents = ctx.agents_filtered(enabled)?;
            if agents.is_empty() {
                println!("（没有智能体）");
                return Ok(());
            }
            // 在跑的运行按智能体计数：两种后端都能拿到，不用回到 store
            let runs = ctx.active_runs()?;
            for a in &agents {
                let active = runs.iter().filter(|r| r.agent_id == a.id).count();
                let runtime = a
                    .runtime_id
                    .map(|id| format!("  runtime {id}"))
                    .unwrap_or_default();
                let settings = match (&a.model, &a.thinking_level) {
                    (Some(model), Some(level)) => {
                        format!("  model {model}  thinking {level}")
                    }
                    (Some(model), None) => format!("  model {model}"),
                    (None, Some(level)) => format!("  thinking {level}"),
                    (None, None) => String::new(),
                };
                let mcp = if a.mcp_config.is_some() { "  mcp" } else { "" };
                println!(
                    "{}  {}  {}  {}/{}  {}{}{}{}",
                    a.id,
                    a.status.dot(),
                    a.name,
                    active,
                    a.max_concurrency,
                    a.provider,
                    runtime,
                    settings,
                    mcp
                );
            }
            Ok(())
        }
        "edit" => {
            let id = args
                .pos(0)
                .ok_or("用法：teamai agent edit <名字|id> [--name 名字] [--provider P] [--model M|none] [--thinking 级别|none] [--mcp-config JSON|none] [--prompt P] [--concurrency N] [--runtime 运行时id|local] [--enable|--disable]")?;
            let mut agent = backend::find_agent(ctx, &id)?;
            if let Some(name) = args.opt("--name") {
                agent.name = name;
            }
            if let Some(provider) = args.opt("--provider") {
                agent.provider = provider;
            }
            if let Some(model) = args.opt("--model") {
                agent.model = if model.is_empty() || model == "none" || model == "-" {
                    None
                } else {
                    Some(model)
                };
            }
            if let Some(level) = args.opt("--thinking") {
                agent.thinking_level = if level.is_empty() || level == "none" || level == "-" {
                    None
                } else {
                    Some(level)
                };
            }
            if let Some(raw) = args.opt("--mcp-config") {
                agent.mcp_config = parse_mcp_config_value(&raw)?;
            }
            if let Some(prompt) = args.opt("--prompt") {
                agent.system_prompt = prompt;
            }
            if let Some(raw) = args.opt("--concurrency") {
                agent.max_concurrency = raw
                    .parse::<u32>()
                    .map_err(|_| format!("并发数必须是正整数：{raw}"))?
                    .max(1);
            }
            if let Some(raw) = args.opt("--runtime") {
                agent.runtime_id = match raw.as_str() {
                    "" | "local" | "本机" | "none" | "-" => None,
                    other => Some(
                        other
                            .parse::<RuntimeId>()
                            .map_err(|_| format!("无法解析的运行时编号：{other}"))?,
                    ),
                };
            }
            if args.has("--disable") {
                agent.status = teamai_core::agent::AgentStatus::Disabled;
            } else if args.has("--enable")
                && agent.status == teamai_core::agent::AgentStatus::Disabled
            {
                agent.status = teamai_core::agent::AgentStatus::Idle;
            }
            let saved = ctx.update_agent(agent)?;
            println!(
                "{}  {}  {}  {}",
                saved.id,
                saved.name,
                saved.status.label(),
                saved.provider
            );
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

// ---------------------------------------------------------------- provider

/// 解析 `--mcp-config`：JSON 对象，或 `none`/`-`/空串表示清空。
fn parse_mcp_config_value(raw: &str) -> CliResult<Option<serde_json::Value>> {
    let raw = raw.trim();
    if raw.is_empty() || raw == "none" || raw == "-" || raw.eq_ignore_ascii_case("null") {
        return Ok(None);
    }
    let value: serde_json::Value = serde_json::from_str(raw)
        .map_err(|e| format!("MCP 配置不是合法 JSON：{e}"))?;
    teamai_acp::mcp::validate_mcp_config(&value)
        .map_err(|e| format!("MCP 配置无效：{e}"))?;
    Ok(Some(value))
}

fn cmd_provider(ctx: &Ctx, raw: &[String]) -> CliResult {
    let sub = raw.first().map(|s| s.as_str()).unwrap_or("ls");
    let args = Args::new(if raw.is_empty() { raw } else { &raw[1..] });
    let providers = ctx.providers()?;
    match sub {
        "ls" | "list" => {
            let acp_only = args.has("--acp");
            let rows: Vec<_> = providers
                .into_iter()
                .filter(|p| !acp_only || p.protocol.is_acp())
                .collect();
            if rows.is_empty() {
                println!("（没有 provider）");
                return Ok(());
            }
            for p in rows {
                let flag = if p.builtin { "" } else { "  [自定义]" };
                let runnable = if p.protocol.is_acp() { "" } else { "  · 需 ACP 适配器" };
                println!(
                    "{}  {}  {}  {}{}{}",
                    p.name,
                    p.display_name,
                    p.protocol.code(),
                    p.executable,
                    flag,
                    runnable
                );
            }
            Ok(())
        }
        "show" => {
            let name = args
                .pos(0)
                .ok_or("用法：teamai provider show <name>")?;
            let p = providers
                .into_iter()
                .find(|p| p.name == name || p.display_name == name)
                .ok_or_else(|| format!("找不到 provider：{name}"))?;
            println!("{}（{}）", p.display_name, p.name);
            println!("协议：{}", p.protocol.label());
            println!("命令：{}", p.command);
            println!("探测：{}", p.executable);
            println!("覆盖：{}", p.env_key);
            println!("可运行：{}", if p.protocol.is_acp() { "是" } else { "否，需 ACP 适配器" });
            println!("模型目录：{} 个", p.models.len());
            if let Some(default) = p.models.iter().find(|m| m.is_default) {
                println!("默认模型：{}", default.id);
            }
            if !p.description.trim().is_empty() {
                println!("说明：{}", p.description);
            }
            Ok(())
        }
        "models" => {
            let name = args
                .pos(0)
                .ok_or("用法：teamai provider models <name>")?;
            let p = providers
                .into_iter()
                .find(|p| p.name == name || p.display_name == name)
                .ok_or_else(|| format!("找不到 provider：{name}"))?;
            if p.models.is_empty() {
                println!(
                    "{} 没有内置模型目录；可用 --model 手工填写，或设置环境变量 TEAMAI_MODELS_{} 补充",
                    p.name,
                    p.name.to_uppercase().replace('-', "_")
                );
                return Ok(());
            }
            for m in &p.models {
                let mut line = format!("{}  {}", m.id, m.label);
                if m.is_default {
                    line.push_str("  [默认]");
                }
                if let Some(default) = &m.default_thinking {
                    line.push_str(&format!("  默认 thinking: {default}"));
                }
                if !m.thinking_levels.is_empty() {
                    let levels: Vec<&str> = m.thinking_levels.iter().map(|l| l.id.as_str()).collect();
                    line.push_str(&format!("  thinking: {}", levels.join("/")));
                }
                println!("{line}");
            }
            Ok(())
        }
        other => Err(format!("未知 provider 子命令：{other}（用法：provider ls [--acp] | provider show <name> | provider models <name>）").into()),
    }
}

fn cmd_runtime(ctx: &Ctx, raw: &[String]) -> CliResult {
    let sub = raw.first().map(|s| s.as_str()).unwrap_or("ls");
    match sub {
        "ls" | "list" => {
            let runtimes = ctx.runtimes()?;
            if runtimes.is_empty() {
                println!("（没有运行时）");
            }
            for r in runtimes {
                println!(
                    "{}  {}  {}  {}  {}",
                    r.id,
                    r.name,
                    r.kind.label(),
                    r.host,
                    r.status.label()
                );
            }
            Ok(())
        }
        "detect" => {
            let apps = ctx.detect_runtimes()?;
            if apps.is_empty() {
                println!("（没有探测到可用的 provider CLI）");
            }
            for app in apps {
                println!(
                    "{}  {}  {}",
                    app.provider,
                    app.version,
                    app.path.as_deref().unwrap_or("-")
                );
            }
            Ok(())
        }
        other => Err(format!("未知子命令：runtime {other}（ls/detect）").into()),
    }
}

// ---------------------------------------------------------------- 项目

fn cmd_project(ctx: &Ctx, raw: &[String]) -> CliResult {
    let sub = raw.first().map(|s| s.as_str()).unwrap_or("ls");
    let args = Args::new(if raw.is_empty() { raw } else { &raw[1..] });
    match sub {
        "new" => {
            let name = args
                .pos(0)
                .ok_or("用法：teamai project new <名字> <短码> [--desc 描述] [--repo URL] [--branch 分支]")?;
            let key = args.pos(1).ok_or("缺少项目短码")?;
            let desc = args.opt("--desc").unwrap_or_default();
            let project = ctx.create_project(
                &name,
                &key,
                args.opt("--repo"),
                &desc,
                args.opt("--branch"),
            )?;
            println!("{}  {}（{}）", project.id, project.name, project.key);
            Ok(())
        }
        "edit" => {
            let which = args.pos(0).ok_or(
                "用法：teamai project edit <项目> [--name 名字] [--key 短码] [--desc 描述] [--repo URL] [--branch 分支]",
            )?;
            let mut project = backend::find_project(ctx, &which)?;
            if let Some(name) = args.opt("--name") {
                project.name = name;
            }
            if let Some(key) = args.opt("--key") {
                project.key = key;
            }
            if let Some(desc) = args.opt("--desc") {
                project.description = desc;
            }
            if let Some(repo) = args.opt("--repo") {
                project.repo_url = if repo.trim().is_empty() {
                    None
                } else {
                    Some(repo)
                };
            }
            if let Some(branch) = args.opt("--branch") {
                project.default_branch = branch;
            }
            let project = ctx.update_project(project)?;
            println!(
                "已更新 {}  {}（{}）{}",
                project.id,
                project.name,
                project.key,
                project
                    .repo_url
                    .as_deref()
                    .map(|u| format!(" · {u}"))
                    .unwrap_or_default()
            );
            Ok(())
        }
        "ls" | "list" => {
            for p in ctx.projects()? {
                println!("{}  {}（{}）", p.id, p.name, p.key);
            }
            Ok(())
        }
        "docs" => {
            let which = args
                .pos(0)
                .ok_or("用法：teamai project docs <项目> [--source local|repo]")?;
            let project = backend::find_project(ctx, &which)?;
            let source = args.opt("--source");
            let docs = ctx.project_docs(project.id, source.as_deref())?;
            if docs.is_empty() {
                println!("（项目 {} 还没有文档）", project.key);
            }
            for d in docs {
                println!("{}  {}", d.id, d.title);
                if !d.body.trim().is_empty() {
                    println!("  {}", truncate(d.body.trim(), 120));
                }
            }
            Ok(())
        }
        "doc-sync" => {
            let which = args
                .pos(0)
                .ok_or("用法：teamai project doc-sync <项目>")?;
            let project = backend::find_project(ctx, &which)?;
            let report = ctx.sync_project_docs(project.id)?;
            println!(
                "项目文档已同步：新增 {}，更新 {}，未变 {}，移除 {}，跳过本地同名 {}",
                report.created, report.updated, report.unchanged, report.removed, report.skipped_local
            );
            println!("目录 {}", report.dir);
            Ok(())
        }
        "workflow" => {
            let which = args.pos(0).ok_or(
                "用法：teamai project workflow <项目> [--states 状态1,状态2,...] [--reset]",
            )?;
            let project = backend::find_project(ctx, &which)?;
            let states_flag = args.opt("--states");
            let workflow = if args.has("--reset") {
                if states_flag.is_some() {
                    return Err("--states 与 --reset 不能同时使用".into());
                }
                ctx.reset_project_workflow(project.id)?
            } else if let Some(raw) = states_flag {
                let items: Vec<String> = raw
                    .split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(str::to_string)
                    .collect();
                if items.is_empty() {
                    return Err("状态列表不能为空；恢复默认请用 --reset".into());
                }
                let mut ids = Vec::with_capacity(items.len());
                for item in &items {
                    ids.push(resolve_state_id(ctx, item)?);
                }
                ctx.set_project_workflow(project.id, &ids)?
            } else {
                ctx.project_workflow(project.id)?
            };
            print_project_workflow(&project, &workflow);
            Ok(())
        }
        "doc-new" => {
            let which = args.pos(0).ok_or(
                "用法：teamai project doc-new <项目> <标题> --body <正文>",
            )?;
            let title = args.pos(1).ok_or("缺少文档标题")?;
            let body = args
                .opt("--body")
                .ok_or("缺少文档正文：加 --body <正文>")?;
            let project = backend::find_project(ctx, &which)?;
            let doc = ctx.create_project_doc(project.id, &title, &body)?;
            println!("{}  {}  {}", doc.id, project.key, doc.title);
            Ok(())
        }
        "doc-edit" => {
            let id = args
                .pos(0)
                .ok_or("用法：teamai project doc-edit <文档id> [--title 标题] [--body 正文] [--base-revision 版本] [--message 说明]")?;
            let id: teamai_core::ids::DocId = id
                .parse()
                .map_err(|_| format!("无法解析的文档编号：{id}"))?;
            let mut doc = ctx.find_project_doc(id)?;
            if let Some(title) = args.opt("--title") {
                doc.title = title;
            }
            if let Some(body) = args.opt("--body") {
                doc.body = body;
            }
            let base_revision = match args.opt("--base-revision") {
                Some(raw) => Some(
                    raw.parse::<i64>()
                        .map_err(|_| format!("基准版本必须是正整数：{raw}"))?,
                ),
                None => None,
            };
            let message = args.opt("--message");
            let doc = ctx.update_project_doc(doc, base_revision, message.as_deref())?;
            println!("已更新：{}  {}  v{}", doc.id, doc.title, doc.revision);
            Ok(())
        }
        "doc-show" => {
            let id = args
                .pos(0)
                .ok_or("用法：teamai project doc-show <文档id>")?;
            let id: teamai_core::ids::DocId = id
                .parse()
                .map_err(|_| format!("无法解析的文档编号：{id}"))?;
            let doc = ctx.find_project_doc(id)?;
            println!(
                "{}  {}  v{}  {}",
                doc.id,
                doc.title,
                doc.revision,
                match doc.source {
                    teamai_core::project::DocSource::Repo => "仓库同步",
                    teamai_core::project::DocSource::Local => "本地",
                }
            );
            println!("更新 {}", teamai_core::time::format_datetime(doc.updated_at));
            println!();
            print!("{}", doc.body.trim());
            println!();
            Ok(())
        }
        "doc-history" => {
            let id = args
                .pos(0)
                .ok_or("用法：teamai project doc-history <文档id>")?;
            let id: teamai_core::ids::DocId = id
                .parse()
                .map_err(|_| format!("无法解析的文档编号：{id}"))?;
            let doc = ctx.find_project_doc(id)?;
            let revisions = ctx.project_doc_revisions(&doc)?;
            let members = ctx.members()?;
            if revisions.is_empty() {
                println!("（这个文档还没有版本历史）");
            } else {
                println!("版本历史（{} 个版本）", revisions.len());
                for revision in revisions {
                    let author = revision
                        .author
                        .and_then(|id| members.iter().find(|m| m.id == id))
                        .map(|m| m.name.clone())
                        .unwrap_or_else(|| "系统".into());
                    println!(
                        "  v{}  {}  {}  {}",
                        revision.revision,
                        author,
                        teamai_core::time::format_datetime(revision.created_at),
                        if revision.note.is_empty() {
                            "-"
                        } else {
                            revision.note.as_str()
                        }
                    );
                    for line in revision.body.lines().take(2) {
                        if !line.trim().is_empty() {
                            println!("    {}", truncate(line, 100));
                        }
                    }
                }
            }
            Ok(())
        }
        "doc-restore" => {
            let id = args
                .pos(0)
                .ok_or("用法：teamai project doc-restore <文档id> <版本号>")?;
            let id: teamai_core::ids::DocId = id
                .parse()
                .map_err(|_| format!("无法解析的文档编号：{id}"))?;
            let raw = args.pos(1).ok_or("缺少版本号")?;
            let revision: i64 = raw
                .parse()
                .map_err(|_| format!("版本号必须是正整数：{raw}"))?;
            let doc = ctx.find_project_doc(id)?;
            let restored = ctx.restore_project_doc(&doc, revision)?;
            println!(
                "已回滚到 v{}，当前 v{}  {}",
                revision, restored.revision, restored.title
            );
            Ok(())
        }
        "doc-comments" => {
            let id = args
                .pos(0)
                .ok_or("用法：teamai project doc-comments <文档id>")?;
            let id: teamai_core::ids::DocId = id
                .parse()
                .map_err(|_| format!("无法解析的文档编号：{id}"))?;
            let doc = ctx.find_project_doc(id)?;
            let comments = ctx.doc_comments(&doc)?;
            let members = ctx.members()?;
            if comments.is_empty() {
                println!("（这个文档还没有讨论）");
            } else {
                println!("文档讨论（{} 条）", comments.len());
                for root in comments.iter().filter(|c| c.parent_id.is_none()) {
                    let author = root
                        .author
                        .and_then(|id| members.iter().find(|m| m.id == id))
                        .map(|m| m.name.clone())
                        .unwrap_or_else(|| "系统".into());
                    println!(
                        "  [{}] {}  {}  {}",
                        if root.resolved { "已解决" } else { "开放" },
                        root.id,
                        author,
                        teamai_core::time::format_datetime(root.created_at)
                    );
                    if let Some(quote) = &root.quote {
                        println!("    引用：{}", truncate(quote, 120));
                    }
                    println!("    {}", root.body);
                    for reply in comments
                        .iter()
                        .filter(|reply| reply.parent_id == Some(root.id))
                    {
                        let author = reply
                            .author
                            .and_then(|id| members.iter().find(|m| m.id == id))
                            .map(|m| m.name.clone())
                            .unwrap_or_else(|| "系统".into());
                        println!("    ↳ {}  {}  {}", reply.id, author, reply.body);
                    }
                }
            }
            Ok(())
        }
        "doc-comment" => {
            let id = args
                .pos(0)
                .ok_or("用法：teamai project doc-comment <文档id> <正文> [--quote 引用] [--reply 评论id]")?;
            let body = args.pos(1).ok_or("缺少讨论正文")?;
            let id: teamai_core::ids::DocId = id
                .parse()
                .map_err(|_| format!("无法解析的文档编号：{id}"))?;
            let parent = match args.opt("--reply") {
                Some(raw) => Some(
                    raw.parse::<teamai_core::ids::DocCommentId>()
                        .map_err(|_| format!("无法解析的评论编号：{raw}"))?,
                ),
                None => None,
            };
            let doc = ctx.find_project_doc(id)?;
            let comment = ctx.add_doc_comment(
                &doc,
                &body,
                args.opt("--quote").as_deref(),
                parent,
            )?;
            println!(
                "已发表文档{} {}",
                if comment.parent_id.is_some() {
                    "回复"
                } else {
                    "评论"
                },
                comment.id
            );
            Ok(())
        }
        "doc-comment-edit" => {
            let doc_id = args
                .pos(0)
                .ok_or("用法：teamai project doc-comment-edit <文档id> <评论id> <新正文>")?;
            let comment_id = args.pos(1).ok_or("缺少评论编号")?;
            let body = args.pos(2).ok_or("缺少评论正文")?;
            let doc_id: teamai_core::ids::DocId = doc_id
                .parse()
                .map_err(|_| format!("无法解析的文档编号：{doc_id}"))?;
            let comment_id: teamai_core::ids::DocCommentId = comment_id
                .parse()
                .map_err(|_| format!("无法解析的评论编号：{comment_id}"))?;
            let doc = ctx.find_project_doc(doc_id)?;
            let updated = ctx.update_doc_comment(&doc, comment_id, &body)?;
            println!("已更新文档评论 {}", updated.id);
            Ok(())
        }
        "doc-comment-rm" => {
            let doc_id = args
                .pos(0)
                .ok_or("用法：teamai project doc-comment-rm <文档id> <评论id>")?;
            let comment_id = args.pos(1).ok_or("缺少评论编号")?;
            let doc_id: teamai_core::ids::DocId = doc_id
                .parse()
                .map_err(|_| format!("无法解析的文档编号：{doc_id}"))?;
            let comment_id: teamai_core::ids::DocCommentId = comment_id
                .parse()
                .map_err(|_| format!("无法解析的评论编号：{comment_id}"))?;
            let doc = ctx.find_project_doc(doc_id)?;
            ctx.delete_doc_comment(&doc, comment_id)?;
            println!("已删除文档评论");
            Ok(())
        }
        "doc-resolve" => {
            let doc_id = args
                .pos(0)
                .ok_or("用法：teamai project doc-resolve <文档id> <评论id> [--reopen]")?;
            let comment_id = args.pos(1).ok_or("缺少评论编号")?;
            let doc_id: teamai_core::ids::DocId = doc_id
                .parse()
                .map_err(|_| format!("无法解析的文档编号：{doc_id}"))?;
            let comment_id: teamai_core::ids::DocCommentId = comment_id
                .parse()
                .map_err(|_| format!("无法解析的评论编号：{comment_id}"))?;
            let doc = ctx.find_project_doc(doc_id)?;
            let resolved = !args.has("--reopen");
            let comment = ctx.set_doc_comment_resolved(&doc, comment_id, resolved)?;
            println!(
                "文档讨论 {} {}",
                comment.id,
                if comment.resolved {
                    "已解决"
                } else {
                    "已重新打开"
                }
            );
            Ok(())
        }
        "doc-rm" => {
            let id = args.pos(0).ok_or("用法：teamai project doc-rm <文档id>")?;
            let id: teamai_core::ids::DocId = id
                .parse()
                .map_err(|_| format!("无法解析的文档编号：{id}"))?;
            let doc = ctx.find_project_doc(id)?;
            ctx.delete_project_doc(doc.project_id, doc.id)?;
            println!("已删除：{}  {}", doc.id, doc.title);
            Ok(())
        }
        "access" => {
            let project =
                backend::find_project(ctx, &args.pos(0).ok_or("用法：teamai project access <项目>")?)?;
            let access = ctx.project_access(project.id)?;
            let members = ctx.members()?;
            if access.is_empty() {
                println!("（项目 {} 没有访问白名单，按工作区角色兜底）", project.key);
            }
            for a in access {
                let name = members
                    .iter()
                    .find(|m| m.id == a.member_id)
                    .map(|m| m.name.clone())
                    .unwrap_or_else(|| a.member_id.to_string());
                println!("{}  {}  {}", project.key, name, a.level.label());
            }
            Ok(())
        }
        "grant" => {
            let project = backend::find_project(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai project grant <项目> <成员> <read|write|admin>")?,
            )?;
            let member = find_member(ctx, &args.pos(1).ok_or("缺少成员名字/编号")?)?;
            let level: teamai_core::project::AccessLevel = args
                .pos(2)
                .ok_or("缺少访问级别：read / write / admin")?
                .parse()
                .map_err(|e: String| e)?;
            let access = ctx.set_project_access(project.id, member.id, level)?;
            println!("{}  {}  {}", project.key, member.name, access.level.label());
            Ok(())
        }
        "revoke" => {
            let project = backend::find_project(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai project revoke <项目> <成员>")?,
            )?;
            let member = find_member(ctx, &args.pos(1).ok_or("缺少成员名字/编号")?)?;
            ctx.remove_project_access(project.id, member.id)?;
            println!("已移除 {} 对项目 {} 的访问权限", member.name, project.key);
            Ok(())
        }
        "rm" | "delete" => {
            let project = backend::find_project(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai project rm <项目短码|名字|id>")?,
            )?;
            ctx.delete_project(project.id)?;
            println!("已删除项目 {}（{}）", project.name, project.key);
            Ok(())
        }
        other => Err(format!("未知子命令：project {other}").into()),
    }
}

fn print_project_workflow(
    project: &teamai_core::project::Project,
    workflow: &ProjectWorkflow,
) {
    println!(
        "项目 {} 工作流：{}",
        project.key,
        if workflow.custom {
            "自定义"
        } else {
            "工作区默认"
        }
    );
    println!(
        "状态列顺序：{}",
        workflow
            .states
            .iter()
            .map(|state| state.name.clone())
            .collect::<Vec<_>>()
            .join(" · ")
    );
}

// ---------------------------------------------------------------- 成员 / 标签 / 技能 / 小队

fn parse_role(raw: &str) -> CliResult<teamai_core::org::Role> {
    use teamai_core::org::Role;
    Ok(match raw.trim().to_lowercase().as_str() {
        "owner" | "所有者" => Role::Owner,
        "admin" | "管理员" => Role::Admin,
        "member" | "成员" => Role::Member,
        "viewer" | "只读" => Role::Viewer,
        other => return Err(format!("未知角色：{other}（owner/admin/member/viewer）").into()),
    })
}

fn find_member(ctx: &Ctx, which: &str) -> CliResult<teamai_core::org::Member> {
    let members = ctx.members()?;
    if let Ok(id) = which.parse::<MemberId>()
        && let Some(m) = members.iter().find(|m| m.id == id)
    {
        return Ok(m.clone());
    }
    members
        .into_iter()
        .find(|m| m.name == which)
        .ok_or_else(|| format!("找不到成员 {which}").into())
}

fn cmd_member(ctx: &Ctx, raw: &[String]) -> CliResult {
    let sub = raw.first().map(|s| s.as_str()).unwrap_or("ls");
    let args = Args::new(if raw.is_empty() { raw } else { &raw[1..] });
    match sub {
        "ls" | "list" | "" => {
            let squads = ctx.squads()?;
            let role = args.opt("--role");
            let kind = args.opt("--kind");
            for m in ctx.members_filtered(role.as_deref(), kind.as_deref())? {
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
                    "{}  {}  {}{}{}{}",
                    m.id,
                    m.name,
                    m.role.label(),
                    m.email.as_deref().map(|e| format!(" · {e}")).unwrap_or_default(),
                    if m.is_agent() { " · 智能体" } else { "" },
                    squad
                );
            }
            Ok(())
        }
        "new" => {
            let name = args.pos(0).ok_or(
                "用法：teamai member new <名字> [--email 邮箱] [--role owner|admin|member|viewer]",
            )?;
            let role = parse_role(args.opt("--role").as_deref().unwrap_or("member"))?;
            let email = args.opt("--email");
            let member = ctx.create_member(&name, email, role)?;
            println!(
                "{}  {}  {}{}",
                member.id,
                member.name,
                member.role.label(),
                member.email.as_deref().map(|e| format!(" · {e}")).unwrap_or_default()
            );
            Ok(())
        }
        "edit" => {
            let which = args
                .pos(0)
                .ok_or("用法：teamai member edit <成员id|名字> [--name 名字] [--email 邮箱] [--role 角色]")?;
            let mut member = find_member(ctx, &which)?;
            if let Some(name) = args.opt("--name") {
                member.name = name;
            }
            if let Some(email) = args.opt("--email") {
                member.email = if email.trim().is_empty() {
                    None
                } else {
                    Some(email)
                };
            }
            if let Some(role) = args.opt("--role") {
                member.role = parse_role(&role)?;
            }
            let member = ctx.update_member(member)?;
            println!("已更新：{}  {}  {}", member.id, member.name, member.role.label());
            Ok(())
        }
        "rm" | "delete" => {
            let which = args.pos(0).ok_or("用法：teamai member rm <成员id|名字>")?;
            let member = find_member(ctx, &which)?;
            ctx.delete_member(member.id)?;
            println!("已删除：{}  {}", member.id, member.name);
            Ok(())
        }
        "invite" => {
            let email = args
                .pos(0)
                .ok_or("用法：teamai member invite <邮箱> [--role 角色]")?;
            let role = parse_role(args.opt("--role").as_deref().unwrap_or("member"))?;
            let invitation = ctx.invite(&email, role)?;
            println!(
                "{}  {}  {}  {}",
                invitation.id,
                invitation.email,
                invitation.role.label(),
                invitation.status.label()
            );
            Ok(())
        }
        "invitations" | "invs" => {
            let invitations = ctx.invitations()?;
            if invitations.is_empty() {
                println!("（没有邀请）");
            }
            for i in invitations {
                println!(
                    "{}  {}  {}  {}",
                    i.id,
                    i.email,
                    i.role.label(),
                    i.status.label()
                );
            }
            Ok(())
        }
        "accept" => {
            let id = args.pos(0).ok_or("用法：teamai member accept <邀请id> <名字>")?;
            let name = args.pos(1).ok_or("缺少成员名字")?;
            let id: teamai_core::ids::InvitationId = id
                .parse()
                .map_err(|_| format!("无法解析的邀请编号：{id}"))?;
            let member = ctx.accept_invitation(id, &name)?;
            println!("{}  {}  {}", member.id, member.name, member.role.label());
            Ok(())
        }
        "revoke" => {
            let id = args.pos(0).ok_or("用法：teamai member revoke <邀请id>")?;
            let id: teamai_core::ids::InvitationId = id
                .parse()
                .map_err(|_| format!("无法解析的邀请编号：{id}"))?;
            let invitation = ctx.revoke_invitation(id)?;
            println!("已撤销：{}  {}", invitation.id, invitation.email);
            Ok(())
        }
        "agent-access" => {
            let member = find_member(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai member agent-access <成员>")?,
            )?;
            let access = ctx.member_agent_access(member.id)?;
            let agents = ctx.agents()?;
            if access.is_empty() {
                println!("{} 未配置访问范围（默认可运行所有智能体）", member.name);
            }
            for a in access {
                let name = agents
                    .iter()
                    .find(|x| x.id == a.agent_id)
                    .map(|x| x.name.clone())
                    .unwrap_or_else(|| a.agent_id.to_string());
                println!("{}  {}", member.name, name);
            }
            Ok(())
        }
        "allow-agent" => {
            let member = find_member(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai member allow-agent <成员> <智能体>")?,
            )?;
            let agent = backend::find_agent(ctx, &args.pos(1).ok_or("缺少智能体名字/编号")?)?;
            let _ = ctx.set_agent_access(member.id, agent.id)?;
            println!("已允许 {} 运行 {}", member.name, agent.name);
            Ok(())
        }
        "deny-agent" => {
            let member = find_member(
                ctx,
                &args
                    .pos(0)
                    .ok_or("用法：teamai member deny-agent <成员> <智能体>")?,
            )?;
            let agent = backend::find_agent(ctx, &args.pos(1).ok_or("缺少智能体名字/编号")?)?;
            ctx.remove_agent_access(member.id, agent.id)?;
            println!("已移除 {} 运行 {} 的授权", member.name, agent.name);
            Ok(())
        }
        other => Err(format!("未知子命令：member {other}").into()),
    }
}

fn cmd_token(ctx: &Ctx, raw: &[String]) -> CliResult {
    let sub = raw.first().map(|s| s.as_str()).unwrap_or("ls");
    let args = Args::new(if raw.is_empty() { raw } else { &raw[1..] });
    match sub {
        "new" => {
            let which = args
                .pos(0)
                .ok_or("用法：teamai token new <成员id|名字> [--name 说明]")?;
            let member = find_member(ctx, &which)?;
            let name = args.opt("--name").unwrap_or_else(|| "访问令牌".into());
            let (info, raw) = ctx.create_member_token(member.id, &name)?;
            println!("{}  {}  {}", info.id, info.member_id, info.name);
            println!("令牌：{raw}");
            println!("明文只显示这一次，请立即保存。");
            Ok(())
        }
        "ls" | "list" => {
            let tokens = ctx.member_tokens()?;
            if tokens.is_empty() {
                println!("（没有访问令牌）");
            }
            for t in tokens {
                let used = t
                    .last_used_at
                    .map(|at| teamai_core::time::format_datetime(at))
                    .unwrap_or_else(|| "从未使用".into());
                println!("{}  {}  {}  最近使用 {}", t.id, t.member_id, t.name, used);
            }
            Ok(())
        }
        "rm" | "revoke" | "delete" => {
            let id: teamai_core::ids::TokenId = args
                .pos(0)
                .ok_or("用法：teamai token rm <令牌id>")?
                .parse()
                .map_err(|_| "无法解析的令牌编号".to_string())?;
            ctx.revoke_member_token(id)?;
            println!("已撤销令牌 {id}");
            Ok(())
        }
        other => Err(format!("未知子命令：token {other}").into()),
    }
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
        "edit" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai label edit <名字|id> [--name 名字] [--color #rrggbb]")?;
            let mut label = backend::find_label(ctx, &key)?;
            if let Some(name) = args.opt("--name") {
                label.name = name;
            }
            if let Some(color) = args.opt("--color") {
                label.color = color;
            }
            let saved = ctx.update_label(label)?;
            println!("{}  {}  {}", saved.id, saved.name, saved.color);
            Ok(())
        }
        "rm" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai label rm <名字|id>")?;
            let label = backend::find_label(ctx, &key)?;
            ctx.delete_label(label.id)?;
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
            let source = args.opt("--source");
            let enabled = match (args.has("--enabled"), args.has("--disabled")) {
                (true, true) => return Err("--enabled 与 --disabled 不能同时给".into()),
                (true, false) => Some(true),
                (false, true) => Some(false),
                (false, false) => None,
            };
            let skills = ctx.skills(source.as_deref(), enabled)?;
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
        "edit" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai skill edit <名字|id> [--name N] [--desc D] [--body B] [--tags a,b] [--enable|--disable]")?;
            let mut skill = backend::find_skill(ctx, &key)?;
            if let Some(name) = args.opt("--name") {
                skill.name = name;
            }
            if let Some(desc) = args.opt("--desc") {
                skill.description = desc;
            }
            if let Some(body) = args.opt("--body") {
                skill.body = body;
            }
            if let Some(raw) = args.opt("--tags") {
                skill.tags = raw
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            if args.has("--disable") {
                skill.enabled = false;
            } else if args.has("--enable") {
                skill.enabled = true;
            }
            let saved = ctx.update_skill(skill)?;
            println!(
                "{}  {}  {}",
                saved.id,
                saved.name,
                if saved.enabled { "启用" } else { "停用" }
            );
            Ok(())
        }
        "enable" | "disable" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai skill enable|disable <名字|id>")?;
            let skill = backend::find_skill(ctx, &key)?;
            let saved = ctx.set_skill_enabled(skill.id, sub == "enable")?;
            println!(
                "{}  {}  {}",
                saved.id,
                saved.name,
                if saved.enabled { "启用" } else { "停用" }
            );
            Ok(())
        }
        "rm" | "delete" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai skill rm <名字|id>")?;
            let skill = backend::find_skill(ctx, &key)?;
            ctx.delete_skill(skill.id)?;
            println!("已删除技能 {}", skill.name);
            Ok(())
        }
        "sync" => {
            let report = ctx.sync_repo_skills()?;
            println!(
                "技能已同步：新增 {}，更新 {}，未变 {}，移除 {}，跳过本地同名 {}",
                report.created, report.updated, report.unchanged, report.removed, report.skipped_local
            );
            println!("目录 {}", report.dir);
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
            let webhook = args.has("--webhook");
            if cron.is_some() && webhook {
                return Err("--cron 与 --webhook 只能选一个".into());
            }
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
            let auto = ctx.create_autopilot(&name, &prompt, cron, webhook, project, agent, squad)?;
            println!(
                "{}  {}  {}{}",
                auto.id,
                auto.name,
                auto.trigger.label(),
                auto.next_run_at
                    .map(|t| format!("  下次 {}", teamai_core::time::format_datetime(t)))
                    .unwrap_or_default()
            );
            if auto.trigger == teamai_core::automation::TriggerKind::Webhook {
                if let Some(secret) = &auto.webhook_secret {
                    println!(
                        "webhook: POST /webhooks/autopilots/{}  (请求头 X-Teamai-Secret: {secret})",
                        auto.id
                    );
                }
            }
            Ok(())
        }
        "ls" | "list" => {
            let enabled = match (args.has("--enabled"), args.has("--disabled")) {
                (true, true) => return Err("--enabled 与 --disabled 不能同时给".into()),
                (true, false) => Some(true),
                (false, true) => Some(false),
                (false, false) => None,
            };
            let trigger = args.opt("--trigger");
            let autos = ctx.autopilots_filtered(enabled, trigger.as_deref())?;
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
        "edit" => {
            let key = args.pos(0).ok_or(
                "用法：teamai autopilot edit <id|名字> [--name N] [--prompt P] [--cron C|none] [--webhook|--manual] [--project 短码|none] [--agent 名字|none] [--squad 小队|none] [--enable|--disable]",
            )?;
            let mut auto = backend::find_autopilot(ctx, &key)?;
            if let Some(name) = args.opt("--name") {
                auto.name = name;
            }
            if let Some(prompt) = args.opt("--prompt") {
                auto.prompt = prompt;
            }
            let cron = args.opt("--cron");
            let webhook = args.has("--webhook");
            let manual = args.has("--manual");
            if cron.is_some() && (webhook || manual) {
                return Err("--cron 与 --webhook / --manual 不能同时给".into());
            }
            if webhook && manual {
                return Err("--webhook 与 --manual 不能同时给".into());
            }
            if let Some(c) = cron {
                if c.is_empty() || c == "none" || c == "-" {
                    auto.cron_expr = None;
                    if auto.trigger == teamai_core::automation::TriggerKind::Cron {
                        auto.trigger = teamai_core::automation::TriggerKind::Manual;
                    }
                } else {
                    auto.trigger = teamai_core::automation::TriggerKind::Cron;
                    auto.cron_expr = Some(c);
                }
            }
            if webhook {
                auto.trigger = teamai_core::automation::TriggerKind::Webhook;
            }
            if manual {
                auto.trigger = teamai_core::automation::TriggerKind::Manual;
            }
            if let Some(raw) = args.opt("--project") {
                auto.project_id = if raw.is_empty() || raw == "none" || raw == "-" {
                    None
                } else {
                    Some(backend::find_project(ctx, &raw)?.id)
                };
            }
            if let Some(raw) = args.opt("--agent") {
                auto.agent_id = if raw.is_empty() || raw == "none" || raw == "-" {
                    None
                } else {
                    Some(backend::find_agent(ctx, &raw)?.id)
                };
            }
            if let Some(raw) = args.opt("--squad") {
                auto.squad_id = if raw.is_empty() || raw == "none" || raw == "-" {
                    None
                } else {
                    Some(backend::find_squad(ctx, &raw)?.id)
                };
            }
            if args.has("--disable") {
                auto.enabled = false;
            } else if args.has("--enable") {
                auto.enabled = true;
            }
            let saved = ctx.update_autopilot(auto)?;
            println!(
                "{}  {}  {}{}  {}",
                saved.id,
                saved.name,
                saved.trigger.label(),
                if saved.enabled { "" } else { "（停用）" },
                saved.cron_expr.unwrap_or_default()
            );
            Ok(())
        }
        "enable" | "disable" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai autopilot enable|disable <id|名字>")?;
            let mut auto = backend::find_autopilot(ctx, &key)?;
            auto.enabled = sub == "enable";
            let saved = ctx.update_autopilot(auto)?;
            println!(
                "{}  {}  {}",
                saved.id,
                saved.name,
                if saved.enabled { "启用" } else { "停用" }
            );
            Ok(())
        }
        "rm" | "delete" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai autopilot rm <id|名字>")?;
            let auto = backend::find_autopilot(ctx, &key)?;
            ctx.delete_autopilot(auto.id)?;
            println!("已删除 Autopilot {}", auto.name);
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
        "rotate-secret" => {
            let key = args
                .pos(0)
                .ok_or("用法：teamai autopilot rotate-secret <id|名字>")?;
            let auto = backend::find_autopilot(ctx, &key)?;
            let rotated = ctx.rotate_autopilot_secret(auto.id)?;
            println!(
                "{}  {}  webhook 密钥已轮换：{}",
                rotated.id,
                rotated.name,
                rotated.webhook_secret.unwrap_or_default()
            );
            Ok(())
        }
        "fires" => {
            let id = args.pos(0).ok_or("用法：teamai autopilot fires <id> [--limit N]")?;
            let id = id
                .parse()
                .map_err(|_| format!("无法解析的 Autopilot id: {id}"))?;
            let limit = args
                .opt("--limit")
                .and_then(|n| n.parse::<usize>().ok())
                .unwrap_or(20);
            let fires = ctx.autopilot_fires(id, limit)?;
            let lookup = ctx.lookup()?;
            if fires.is_empty() {
                println!("（没有触发记录）");
            }
            for f in fires {
                let status = if f.ok { "成功" } else { "失败" };
                let issue = f
                    .issue_id
                    .and_then(|iid| ctx.issue(iid).ok())
                    .map(|i| lookup.issue_key(&i))
                    .unwrap_or_else(|| "-".into());
                let detail = f
                    .detail
                    .map(|d| format!(" · {d}"))
                    .unwrap_or_default();
                println!(
                    "{}  {}  {}{}",
                    teamai_core::time::format_datetime(f.at),
                    status,
                    issue,
                    detail
                );
            }
            Ok(())
        }
        other => Err(format!("未知子命令：autopilot {other}").into()),
    }
}

// ---------------------------------------------------------------- 收件箱 / 运行 / 用量

/// 以 MCP 服务端身份跑在 stdio 上，让别的 agent 直接操作工作台。
fn cmd_mcp(team: &Arc<Team>, rt: &tokio::runtime::Runtime) -> CliResult {
    {
        rt.spawn(Arc::clone(team).notify_loop());
    }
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
        Some("direct") => {
            let name = args
                .pos(1)
                .ok_or("用法：chat direct <智能体> [--title 标题]")?;
            let agent = backend::find_agent(ctx, &name)?;
            let title = args.opt("--title");
            let thread = ctx.create_direct_thread(agent.id, title.as_deref())?;
            println!(
                "已建 1:1 私聊 {} · {}（仅你可见，直接发消息即可对话）",
                thread.id, thread.title
            );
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
                    "{}  {}{}  {} 条 · {}",
                    t.id,
                    if t.is_direct() { "[私聊] " } else { "" },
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
            let before: Vec<_> = if thread.is_direct() {
                ctx.messages(thread.id, 1000)?
                    .into_iter()
                    .map(|m| m.id)
                    .collect()
            } else {
                Vec::new()
            };
            let message = ctx.send_message(thread.id, &body, rt)?;
            if !thread.is_direct() {
                println!("已发送 {}", message.id);
                return Ok(());
            }
            // CLI 进程会随命令结束退出；本地模式下后台运行也会被一起带走，
            // 所以直聊发送后等这条新回复落库再结束。远程模式只是多等一会儿。
            println!("已发送 {} · 等待智能体回复…", message.id);
            let deadline = std::time::Instant::now() + Duration::from_secs(600);
            loop {
                if let Ok(messages) = ctx.messages(thread.id, 1000)
                    && let Some(reply) = messages
                        .into_iter()
                        .find(|m| m.id != message.id && !before.contains(&m.id))
                {
                    if reply.author.is_none() {
                        println!("{}", reply.body);
                    } else {
                        println!("智能体：{}", reply.body);
                    }
                    return Ok(());
                }
                if std::time::Instant::now() >= deadline {
                    println!(
                        "智能体仍在回复；稍后用 `teamai chat show {}` 查看",
                        thread.id
                    );
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        Some("rename") => {
            let id = args.pos(1).ok_or("用法：chat rename <会话id> <新标题>")?;
            let title = args.pos(2).ok_or("用法：chat rename <会话id> <新标题>")?;
            let thread = backend::find_thread(ctx, &id)?;
            let updated = ctx.rename_thread(thread.id, &title)?;
            println!("会话已改名 {} · {}", updated.id, updated.title);
            Ok(())
        }
        Some("rm") | Some("delete") => {
            let id = args.pos(1).ok_or("用法：chat rm <会话id>")?;
            let thread = backend::find_thread(ctx, &id)?;
            ctx.delete_thread(thread.id)?;
            println!("已删除会话 {}", thread.id);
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
        Some("stop") => {
            let id = args.pos(1).ok_or("用法：chat stop <会话id>")?;
            let thread = backend::find_thread(ctx, &id)?;
            if ctx.stop_thread(thread.id)? {
                println!("已请求停止私聊回复 {}", thread.id);
            } else {
                println!("这条会话当前没有进行中的回复");
            }
            Ok(())
        }
        Some(other) => Err(format!(
            "chat 不认识 {other}（可用 new|direct|ls|send|show|rename|rm|dispatch|stop）"
        )
        .into()),
    }
}

fn cmd_inbox(ctx: &Ctx, raw: &[String]) -> CliResult {
    if let Some(sub) = raw.first().map(String::as_str) {
        if matches!(sub, "read" | "unread" | "rm" | "delete") {
            let id = raw
                .get(1)
                .ok_or_else(|| format!("用法：teamai inbox {sub} <收件箱id>"))?;
            let id: InboxItemId = id
                .parse()
                .map_err(|_| format!("无法解析的收件箱编号：{id}"))?;
            match sub {
                "read" => {
                    ctx.mark_inbox_read(id)?;
                    println!("已读");
                }
                "unread" => {
                    ctx.mark_inbox_unread(id)?;
                    println!("已标为未读");
                }
                _ => {
                    ctx.delete_inbox(id)?;
                    println!("已删除通知");
                }
            }
            return Ok(());
        }
    }
    let args = Args::new(raw);
    let kind_raw = args.opt("--kind");
    if args.has("--count") {
        let n = ctx.unread_count_filtered(kind_raw.as_deref())?;
        println!("{n}");
        return Ok(());
    }
    if args.has("--read-all") {
        let n = match kind_raw {
            Some(raw) => {
                let mut kinds = Vec::new();
                for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    let kind = teamai_core::collab::InboxKind::parse(part)
                        .ok_or_else(|| format!("未知通知类型：{part}"))?;
                    if !kinds.contains(&kind) {
                        kinds.push(kind);
                    }
                }
                ctx.mark_inbox_kinds_read(&kinds)?
            }
            None => ctx.mark_all_inbox_read()?,
        };
        println!("已读 {n} 条");
        return Ok(());
    }
    if args.has("--clear-read") {
        let n = ctx.clear_read_inbox()?;
        println!("已清理 {n} 条已读通知");
        return Ok(());
    }
    let limit = match args.opt("--limit") {
        Some(raw) => raw
            .parse::<usize>()
            .map_err(|_| format!("limit 必须是正整数：{raw}"))?,
        None => 50,
    };
    let items = ctx.inbox_filtered(args.has("--unread"), kind_raw.as_deref(), limit)?;
    if items.is_empty() {
        println!("（收件箱是空的）");
        return Ok(());
    }
    for i in items {
        println!(
            "{} {} {}  {}  {}",
            if i.is_unread() { "●" } else { "○" },
            i.kind.icon(),
            i.kind.label(),
            i.title,
            i.id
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
    let issue = backend::find_issue(
        ctx,
        &args
            .pos(0)
            .ok_or("用法：teamai logs <KEY> [--run 运行id] [--kind 类型,类型]")?,
    )?;
    let run = match args.opt("--run") {
        Some(raw) => {
            let run_id = raw
                .parse::<teamai_core::ids::RunId>()
                .map_err(|_| format!("无法解析的运行编号：{raw}"))?;
            ctx.runs(issue.id, 500)?
                .into_iter()
                .find(|r| r.id == run_id)
                .ok_or("这个任务没有这次运行记录")?
        }
        None => ctx
            .runs(issue.id, 1)?
            .into_iter()
            .next()
            .ok_or("这个任务还没有运行记录")?,
    };
    println!("运行 {} · {}", run.id, run.status.label());
    let kind = args.opt("--kind");
    for log in ctx.run_logs_filtered(run.id, 0, 500, kind.as_deref())? {
        if let Some(line) = render_log(&log) {
            println!("{line}");
        }
    }
    Ok(())
}

fn cmd_events(ctx: &Ctx, raw: &[String]) -> CliResult {
    let args = Args::new(raw);
    let limit = args
        .opt("--limit")
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(30);
    let kind = args.opt("--kind");
    let events = match args.opt("--issue") {
        Some(key) => {
            let issue = backend::find_issue(ctx, &key)?;
            ctx.issue_events_kind(issue.id, limit, kind.as_deref())?
        }
        None => ctx.recent_events_kind(limit, kind.as_deref())?,
    };
    if events.is_empty() {
        println!("（没有事件）");
    }
    for e in events {
        println!(
            "{:>6}  {}  {}",
            e.seq,
            teamai_core::time::format_datetime(e.at),
            truncate(&e.kind.summary(), 120)
        );
    }
    Ok(())
}

fn cmd_state(ctx: &Ctx, raw: &[String]) -> CliResult {
    let args = Args::new(raw);
    match args.pos(0).as_deref() {
        None | Some("ls") | Some("list") => {
            for s in ctx.states()? {
                println!("{}  {}  {}  {}", s.id, s.name, s.category.label(), s.color);
            }
            Ok(())
        }
        Some("new") | Some("create") => {
            let name = args
                .pos(1)
                .ok_or("用法：teamai state new <名字> --category <backlog|todo|in_progress|in_review|done|cancelled> [--color #hex]")?;
            let category = args
                .opt("--category")
                .ok_or("缺少 --category（backlog/todo/in_progress/in_review/done/cancelled）")?;
            let category = StateCategory::parse(&category)
                .ok_or_else(|| format!("未知状态类别：{category}"))?;
            let color = args.opt("--color");
            let state = ctx.create_workflow_state(&name, category, color.as_deref())?;
            println!("{}  {}  {}  {}", state.id, state.name, state.category.label(), state.color);
            Ok(())
        }
        Some("rm") | Some("delete") => {
            let which = args
                .pos(1)
                .ok_or("用法：teamai state rm <列名|id>")?;
            let id = resolve_state_id(ctx, &which)?;
            ctx.delete_workflow_state(id)?;
            println!("已删除状态列：{which}");
            Ok(())
        }
        Some("edit") => {
            let which = args
                .pos(1)
                .ok_or("用法：teamai state edit <列名|id> [--name 名字] [--color #hex]")?;
            let id = resolve_state_id(ctx, &which)?;
            let name = args.opt("--name");
            let color = args.opt("--color");
            if name.is_none() && color.is_none() {
                return Err("至少提供 --name 或 --color".into());
            }
            let state = ctx.update_workflow_state(id, name.as_deref(), color.as_deref())?;
            println!("{}  {}  {}", state.id, state.name, state.color);
            Ok(())
        }
        Some("move") => {
            let which = args
                .pos(1)
                .ok_or("用法：teamai state move <列名|id> <up|down>")?;
            let direction = args
                .pos(2)
                .ok_or("用法：teamai state move <列名|id> <up|down>")?;
            let id = resolve_state_id(ctx, &which)?;
            let states = ctx.move_workflow_state(id, &direction)?;
            println!(
                "状态列顺序：{}",
                states
                    .iter()
                    .map(|s| s.name.clone())
                    .collect::<Vec<_>>()
                    .join(" · ")
            );
            Ok(())
        }
        Some(other) => Err(format!("未知子命令：state {other}（ls/new/edit/rm/move）").into()),
    }
}

fn cmd_usage(ctx: &Ctx, raw: &[String]) -> CliResult {
    let args = Args::new(raw);
    if args.has("--by-agent") {
        let rows = ctx.usage_by_agent()?;
        if rows.is_empty() {
            println!("（还没有智能体）");
        }
        for row in rows {
            println!(
                "{}  {}  {} tok  ${:.4}",
                row.agent_id,
                row.name,
                row.usage.total_tokens(),
                row.usage.cost_usd()
            );
        }
        return Ok(());
    }
    if args.has("--by-issue") {
        let limit = args
            .opt("--limit")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(10);
        let rows = ctx.usage_by_issue(limit)?;
        if rows.is_empty() {
            println!("（还没有运行用量）");
        }
        for row in rows {
            println!(
                "{}  {}  {} tok  ${:.4}",
                row.key,
                row.title,
                row.usage.total_tokens(),
                row.usage.cost_usd()
            );
        }
        return Ok(());
    }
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
    let stage = issue
        .stage
        .map(|stage| format!("  阶段 {stage}"))
        .unwrap_or_default();
    format!(
        "{:<10} {:<8} {:<4} {:<40} {}{}",
        lookup.issue_key(issue),
        lookup.state(issue.state_id),
        issue.priority.mark(),
        truncate(&issue.title, 40),
        lookup.member(issue.assignee),
        stage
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

fn parse_stage_flag(raw: &str) -> CliResult<Option<i32>> {
    let raw = raw.trim();
    if raw.is_empty() || raw == "none" || raw == "-" {
        return Ok(None);
    }
    let value: i64 = raw
        .parse()
        .map_err(|_| format!("阶段必须是正整数或 none：{raw}"))?;
    if !(1..=i32::MAX as i64).contains(&value) {
        return Err(format!("阶段必须是 1..2147483647 的整数：{raw}").into());
    }
    Ok(Some(value as i32))
}

fn parse_category(s: &str) -> Option<StateCategory> {
    StateCategory::parse(s)
}

fn resolve_state_id(ctx: &Ctx, raw: &str) -> CliResult<teamai_core::ids::StateId> {
    let states = ctx.states()?;
    if let Ok(id) = raw.parse::<teamai_core::ids::StateId>()
        && states.iter().any(|s| s.id == id)
    {
        return Ok(id);
    }
    if let Some(category) = parse_category(raw)
        && let Some(state) = states.iter().find(|s| s.category == category)
    {
        return Ok(state.id);
    }
    states
        .into_iter()
        .find(|s| s.name == raw || s.name.eq_ignore_ascii_case(raw))
        .map(|s| s.id)
        .ok_or_else(|| format!("找不到状态列：{raw}").into())
}

fn default_db_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join(".teamai").join("teamai.db")
}

fn print_help() {
    println!(
        r#"teamai —— 研发团队的 Agent 工作台

用法：teamai [--db <路径>] [--workspace <slug|编号>] <命令> [参数]

  ws [info]                       当前工作区总览
  ws ls                           列出所有工作区
  ws new <名字> [--slug 短名]     新建独立工作区（用 --workspace 选择）
  ws switch <slug|编号>           远程模式下切换服务端当前工作区
  ws rm <slug|编号>               删除非当前工作区（至少保留一个）
  ws edit <slug|编号> [--name 名字] [--slug 短名]
                                  修改工作区名字/短名（当前工作区立即生效）
  issue new [标题] [--body B] [--project 短码] [--state 列名|类别|编号] [--squad 小队] [--priority high] [--assignee 名字|none] [--parent KEY] [--stage N] [--due YYYY-MM-DD] [--estimate N] [--label 标签,标签] [--property 属性=值]
                                  标题可省略，由描述自动生成；--property 可重复
  issue ls [--view 视图id|名字|内置视图] [--open] [--overdue] [--blocked] [--unlabeled] [--no-due] [--no-estimate] [--due-before YYYY-MM-DD] [--due-after YYYY-MM-DD] [--created-before T] [--created-after T] [--updated-before T] [--updated-after T] [--state 列名|类别] [--search 关键词] [--project 短码|none] [--squad 小队|none] [--assignee 名字|none] [--creator 名字|我] [--parent KEY|none] [--priority P] [--label 标签,标签] [--property 属性=值] [--sort board|priority|due|created|updated|property:<属性>] [--limit N] [--offset N]
  issue show <KEY>
  issue edit <KEY> [--title 标题] [--body 正文] [--priority P] [--due YYYY-MM-DD|none] [--estimate N|none] [--stage N|none]
  issue batch <KEY> [<KEY> ...] [--state 列名|类别] [--priority P] [--assignee 名字|我|none] [--project 短码|none] [--squad 小队|none] [--stage N|none] [--add-label 标签] [--remove-label 标签]
  issue undo [批次id|last]   撤销批量编辑（省略或 last 撤销最近一批）
  issue batches [--limit N]  查看最近批量编辑记录
  issue subscribe <KEY>      订阅任务的评论与字段更新
  issue unsubscribe <KEY>    取消订阅任务
  issue subscribers <KEY>    查看任务订阅者
  issue move <KEY> <列名|类别|状态id>
  issue assign <KEY> <名字|none>
  issue comment <KEY> <正文> [--file 附件]...      评论可带附件
  issue attachment ls <KEY>
  issue attachment add <KEY> <文件> [--comment 评论id] [--name 名字] [--type 类型]
  issue attachment download <附件id> [--output 文件|目录|-]
  issue attachment rm <附件id>
  issue deliverables <KEY>
  issue comment-rm <KEY> <评论id>
  issue comment-edit <KEY> <评论id> <新正文>
  issue review <KEY> approve|changes|comment [--body 正文]
  issue dispatch <KEY> [--agent 名字]
  issue cancel <KEY>
  issue retry <KEY> [--run 运行id]   重试最近一次失败/已取消的运行（超时不会自动重试）
  issue rm <KEY>
  issue clone <KEY> [--title 新标题]   复制任务（保留正文/项目/优先级/负责人/父任务/小队/标签/截止/预估）
  issue prs <KEY> | issue pr-add <KEY> <provider> <number> <url> [--integration id]
  issue pr-status <KEY> <pr_id> <draft|open|merged|closed>
  issue pr-rm <KEY> <pr_id>
  issue rel-add <KEY> <目标KEY> [--kind blocks|blocked_by|relates|duplicates]
  issue rels <KEY> | issue rel-rm <KEY> <目标KEY> [--kind ...] | issue blockers <KEY>
  issue label-add <KEY> <标签id|名字> | issue label-rm <KEY> <标签id|名字>
  issue property ls <KEY>              查看任务自定义属性值
  issue property set <KEY> --name <属性> --value <值>
  issue property unset <KEY> --name <属性>
  issue parent <KEY> <父KEY|none> | issue subtasks <KEY>
  issue project <KEY> <项目短码|名字|编号|none>
  search <关键词> [--kind issues,docs,chat,comments,projects,agents,skills] [--limit N]   全局搜索

  agent new <名字> [--provider <provider>] [--model M] [--thinking 级别] [--mcp-config JSON]   用 provider ls 查看 31 个内置 CLI 预设
                                   [--model M] [--prompt P] [--concurrency N] [--runtime 运行时id|local]
  agent edit <名字|id> [--name N] [--provider P] [--model M|none] [--thinking 级别|none] [--mcp-config JSON|none] [--prompt P] [--concurrency N] [--runtime 运行时|local] [--enable|--disable]
  agent ls [--enabled|--disabled]
  provider ls [--acp] | provider show <name> | provider models <name>   查看 provider 目录、协议、启动命令与模型/thinking
  runtime ls                      查看本机与远程运行时
  state ls | state new <名字> --category <类别> [--color #hex] | state rm <列名|id> | state edit <列名|id> [--name 名字] [--color #hex] | state move <列名|id> up|down
                                  查看/新建/删除/编辑状态列，或调整状态列顺序
  runtime detect                  重新探测本机 provider CLI

  project new <名字> <短码> [--desc 描述] [--repo URL] [--branch 分支]
  project edit <项目> [--name 名字] [--key 短码] [--desc 描述] [--repo URL] [--branch 分支]
  project rm <项目短码|名字|id>
  project ls
  project docs <项目> [--source local|repo]  列出项目文档，可按来源过滤
  project doc-new <项目> <标题> --body <正文>
  project doc-show <文档id>
  project doc-edit <文档id> [--title 标题] [--body 正文] [--base-revision 版本] [--message 说明]
  project doc-history <文档id>
  project doc-restore <文档id> <版本号>
  project doc-comments <文档id>
  project doc-comment <文档id> <正文> [--quote 引用] [--reply 评论id]
  project doc-comment-edit <文档id> <评论id> <新正文>
  project doc-comment-rm <文档id> <评论id>
  project doc-resolve <文档id> <评论id> [--reopen]
  project doc-rm <文档id>
  project doc-sync <项目>            从仓库 .teamai/docs/*.md 同步项目文档
  project workflow <项目> [--states 状态1,状态2,...] [--reset]   查看/设置/重置项目工作流状态
  project access <项目> | project grant <项目> <成员> <read|write|admin> | project revoke <项目> <成员>
  member [ls] [--role 角色] [--kind human|agent]   成员列表
  member new <名字> [--email 邮箱] [--role member]
  member edit <成员id|名字> [--name 名字] [--email 邮箱] [--role 角色]
  member rm <成员id|名字>
  member invite <邮箱> [--role 角色] | member invitations
  member accept <邀请id> <名字> | member revoke <邀请id>
  token new <成员id|名字> [--name 说明] | token ls | token rm <令牌id>
  member agent-access <成员> | member allow-agent <成员> <智能体> | member deny-agent <成员> <智能体>
  integration new <名字> <github|gitlab|gitea|forgejo> [--base-url URL]
  integration ls [--enabled|--disabled] [--kind github|gitlab|gitea|forgejo] | integration edit <id> [--name] [--kind] [--base-url] [--enable|--disable]
  integration rm <id>
  channel new <名字> <slack|feishu|dingtalk|wecom|telegram|wechat|webhook> [--room 群/URL] [--enable]
  channel ls [--enabled|--disabled] [--kind slack|feishu|dingtalk|wecom|telegram|wechat|webhook] | channel edit <渠道id|名字> [--name] [--kind] [--room] [--enable|--disable]
  channel notify <渠道id|名字> <正文...> | channel rm <渠道id|名字>
  label new <名字> [--color #fff] | label ls | label edit <名字|id> [--name N] [--color C] | label rm <名字|id>
  property ls [--include-archived] | property show <名字|id>
  property new <名字> --type <类型> [--desc 说明] [--icon 图标] [--option Name[#color] ...]
  property edit <名字|id> [--name N] [--desc 说明] [--icon 图标] [--option Name[#color] ...]
  property archive|unarchive <名字|id>   归档不删除历史值；单选/多选选项按名字保留编号
  view ls [--scope workspace|my|project|all] [--project 短码] [--no-builtin]
  view show <视图id|名字|内置视图>
  view new <名字> [--scope workspace|my|project] [--project 短码] [--variant assigned|created|involved|any|members|agents] [--visibility private|workspace] [--query JSON] [--display JSON]
  view edit <视图id|名字> [--name N] [--visibility private|workspace] [--variant ...|none] [--query JSON] [--display JSON]
  view rm <视图id|名字>              内置视图不可改删；--view 可套用内置/保存视图
  skill new <名字> --body <正文> | skill ls [--source local|repo] [--enabled|--disabled] | skill edit <名字|id> [--name N] [--desc D] [--body B] [--tags a,b] [--enable|--disable]
  skill enable|disable <名字|id> | skill rm <名字|id> | skill sync
  squad new <名字> [--desc 描述] [--leader 成员]
  squad ls | squad show <小队>
  squad edit <小队> [--name 名字] [--desc 描述] [--leader 成员|none]
  squad rm <小队>
  squad add-member <小队> <成员> | squad rm-member <小队> <成员>
  squad dispatch <小队> <KEY>      把任务交给小队（队长是智能体则立刻派活）
  autopilot new <名字> --prompt P [--cron "0 9 * * *" | --webhook] [--agent 名字] [--project 短码] [--squad 小队]
  autopilot edit <id|名字> [--name N] [--prompt P] [--cron C|none] [--webhook|--manual] [--project 短码|none] [--agent 名字|none] [--squad 小队|none] [--enable|--disable]
  autopilot rotate-secret <id|名字>   重新生成 webhook 触发密钥
  autopilot ls [--enabled|--disabled] [--trigger manual|cron|webhook] | autopilot enable|disable <id|名字> | autopilot rm <id|名字> | autopilot fire <id> | autopilot fires <id> [--limit N]
  chat new <标题>
  chat ls
  chat send <会话id> <正文>
  chat show <会话id>
  chat rename <会话id> <新标题>
  chat rm <会话id>
  chat dispatch <会话id> <消息id> [--agent 名字]
  inbox [--unread] [--kind overdue,run_finished] [--limit N] | inbox --count [--kind overdue,run_finished] | inbox read|unread <收件箱id> | inbox rm <收件箱id> | inbox --read-all [--kind overdue,run_finished] | inbox --clear-read
  run <KEY> [--agent 名字]        前台跑一次并跟日志
  logs <KEY> [--run 运行id] [--kind text,tool,error]   打印最近一次或指定运行的日志（可按类型过滤）
  usage [--by-agent | --by-issue [--limit N]]
                                  累计用量 / 按智能体 / 按任务分析
  events [--limit N] [--issue KEY] [--kind issue_created,comment_added] 审计事件流（可按任务/事件类型过滤）
  mcp                             MCP 服务端（stdio），给 mcode/codex 等直接操作工作台
  serve [--addr 127.0.0.1:8787] [--token T]
                                  HTTP + WebSocket 服务端，给其他机器和 GUI 用
                                  令牌也可来自环境变量 TEAMAI_TOKEN
"#
    );
}
