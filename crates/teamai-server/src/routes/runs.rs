//! 运行：把任务派给智能体（本机或远程 runtime）、读日志、取消。

use axum::Json;
use axum::Extension;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use teamai_core::agent::RuntimeStatus;
use teamai_core::exec::{Run, RunLogEntry};
use teamai_core::ids::{AgentId, IssueId, RunId, RuntimeId};
use teamai_core::wire::ServerToRuntime;

use crate::error::{ApiError, parse_id};
use crate::auth::CurrentMember;
use crate::routes::{clamp_limit, non_empty, non_empty_str};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct DispatchReq {
    pub agent_id: String,
    /// 指定远程 runtime 就派到那台机器；不传还是本机跑。
    /// 远程是可选路径，两者共用同一套状态机与事件。
    pub runtime_id: Option<String>,
}

/// 派活：立刻返回运行编号，实际执行异步进行，
/// 过程与结果都从 `/ws` 事件流推给客户端。
pub async fn dispatch(
    State(st): State<AppState>,
    Extension(actor): Extension<CurrentMember>,
    Path(id): Path<String>,
    Json(req): Json<DispatchReq>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let issue_id: IssueId = parse_id(&id, "任务")?;
    let raw = non_empty_str(&req.agent_id).ok_or_else(|| ApiError::bad_request("需要 agent_id"))?;
    let agent_id: AgentId = parse_id(raw, "智能体")?;
    if !st.team.member_can_run_agent(&actor.0, agent_id)? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            format!("该成员没有被授予运行智能体 {agent_id} 的权限"),
        ));
    }

    if let Some(rt_raw) = non_empty(&req.runtime_id) {
        return remote(&st, issue_id, agent_id, rt_raw);
    }

    let local = st.team.store().ensure_local_runtime(st.team.workspace().id)?;
    let bound_remote = st
        .team
        .store()
        .get_agent(agent_id)?
        .and_then(|a| a.runtime_id)
        .filter(|rt| *rt != local.id);
    let run_id = st.team.dispatch(issue_id, agent_id)?;
    let runtime = bound_remote
        .map(|rt| Value::String(rt.to_string()))
        .unwrap_or_else(|| json!("local"));
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "issue_id": issue_id,
            "run_id": run_id,
            "runtime": runtime,
        })),
    ))
}

/// 远程分支：校验 runtime 在线、provider 匹配，然后把运行规格推过去。
fn remote(
    st: &AppState,
    issue_id: IssueId,
    agent_id: AgentId,
    rt_raw: &str,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let runtime_id: RuntimeId = parse_id(rt_raw, "运行时")?;
    let providers = st.hub.providers(runtime_id).ok_or_else(|| {
        ApiError::bad_request(format!("运行时 {runtime_id} 未连接，不能派活"))
    })?;

    let agent = st
        .team
        .store()
        .get_agent(agent_id)?
        .ok_or_else(|| ApiError::not_found(format!("智能体 {agent_id} 不存在")))?;
    // 对面跑不了这个 provider 就先说清楚，别等它连 ACP 时才失败
    if !providers.is_empty() && !providers.iter().any(|p| p == &agent.provider) {
        return Err(ApiError::bad_request(format!(
            "运行时 {runtime_id} 不能跑 provider「{}」，它支持：{}",
            agent.provider,
            providers.join("、")
        )));
    }

    let request = st.team.prepare_remote_run(issue_id, agent_id, runtime_id)?;
    let run_id = request.run_id;
    if !st
        .hub
        .send(runtime_id, ServerToRuntime::StartRun(request))
    {
        // 连接刚好断了：把运行收成失败，别让任务永远卡在「执行中」
        let _ = st.team.mark_runtime(runtime_id, RuntimeStatus::Offline);
        let _ = st
            .team
            .fail_pending_run(run_id, "远程 runtime 连接已断开，任务未送达");
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "远程 runtime 连接已断开",
        ));
    }

    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "issue_id": issue_id,
            "run_id": run_id,
            "runtime": runtime_id,
        })),
    ))
}

#[derive(Debug, Default, Deserialize)]
pub struct LogQuery {
    /// 只取 seq 大于它的日志，客户端断线重连时用来续读
    pub after_seq: Option<i64>,
    pub limit: Option<usize>,
    /// 日志类型过滤（逗号多选）：text/thought/tool/permission/usage/system/error
    pub kind: Option<String>,
}

/// 在跑（或还没收尾）的运行：全局视角，客户端据此显示「谁在忙」。
pub async fn active(State(st): State<AppState>) -> Result<Json<Vec<Run>>, ApiError> {
    Ok(Json(st.team.active_runs()?))
}

pub async fn logs(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<LogQuery>,
) -> Result<Json<Vec<RunLogEntry>>, ApiError> {
    let run_id: RunId = parse_id(&id, "运行")?;
    let limit = clamp_limit(q.limit, 200, 5000);
    Ok(Json(
        st.team.run_logs_filtered(
            run_id,
            q.after_seq.unwrap_or(0),
            limit,
            q.kind.as_deref(),
        )?,
    ))
}

pub async fn cancel(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let run_id: RunId = parse_id(&id, "运行")?;

    // 远程运行得把取消送到它所属的那台机器
    if let Some(runtime_id) = st.team.runtime_of_run(run_id)
        && st.hub.is_connected(runtime_id)
        && st.hub.send(runtime_id, ServerToRuntime::CancelRun { run_id })
    {
        return Ok(Json(json!({ "cancelled": true, "runtime": runtime_id })));
    }

    let cancelled = st.team.cancel_run(run_id);
    Ok(Json(json!({ "cancelled": cancelled })))
}

/// 手动重试一次失败或已取消的运行，按同任务同智能体新开一条运行。
pub async fn retry(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let run_id: RunId = parse_id(&id, "运行")?;
    let new_run = st.team.retry_run(run_id)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "run_id": new_run })),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_query_defaults_are_sane() {
        let q = LogQuery::default();
        assert_eq!(q.after_seq, None);
        assert_eq!(clamp_limit(q.limit, 200, 5000), 200);
    }
}
