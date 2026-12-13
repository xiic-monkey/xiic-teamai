//! 权限请求的查询与回复。
//!
//! 这是远程链路的命门：Agent 在 ACP 里发起 `session/request_permission` 后会**挂起等回复**。
//! 服务端把 `entry_id` 暴露给客户端，客户端 POST 一个选项，
//! [`teamai_service::PermissionBroker::decide`] 把决定送进 runner 等的 oneshot，运行才继续。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use teamai_core::event::PermissionChoice;
use teamai_service::PendingPermission;

use crate::error::ApiError;
use crate::state::AppState;

#[derive(Debug, serde::Serialize)]
pub struct PermView {
    pub entry_id: i64,
    pub request_id: String,
    pub run_id: teamai_core::ids::RunId,
    pub issue_id: teamai_core::ids::IssueId,
    pub title: String,
    pub detail: Option<String>,
    pub options: Vec<PermissionChoice>,
    /// 界面该高亮哪个按钮：优先「允许一次」
    pub recommended: Option<String>,
}

impl From<&PendingPermission> for PermView {
    fn from(p: &PendingPermission) -> Self {
        Self {
            entry_id: p.entry_id,
            request_id: p.request_id.clone(),
            run_id: p.run_id,
            issue_id: p.issue_id,
            title: p.title.clone(),
            detail: p.detail.clone(),
            options: p.options.clone(),
            recommended: p.recommended().map(|c| c.id.clone()),
        }
    }
}

pub async fn list(State(st): State<AppState>) -> Json<Vec<PermView>> {
    let items: Vec<PermView> = st.team.perms().pending().iter().map(PermView::from).collect();
    Json(items)
}

#[derive(Debug, Deserialize)]
pub struct DecideReq {
    pub option_id: String,
}

pub async fn decide(
    State(st): State<AppState>,
    Path(entry): Path<i64>,
    Json(req): Json<DecideReq>,
) -> Result<Json<Value>, ApiError> {
    if st.team.perms().decide(entry, &req.option_id) {
        Ok(Json(json!({ "resolved": true, "entry_id": entry })))
    } else {
        Err(ApiError::not_found(format!(
            "权限请求 {entry} 不存在，或选项 {} 不属于它",
            req.option_id
        )))
    }
}

pub async fn cancel(
    State(st): State<AppState>,
    Path(entry): Path<i64>,
) -> Result<StatusCode, ApiError> {
    if st.team.perms().cancel(entry) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found(format!("权限请求 {entry} 不存在")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use teamai_core::event::PermissionChoiceKind;
    use teamai_core::ids::{IssueId, RunId};

    #[test]
    fn view_marks_allow_once_as_recommended() {
        let p = PendingPermission {
            entry_id: 3,
            request_id: "1".into(),
            run_id: RunId::new(),
            issue_id: IssueId::new(),
            title: "写文件".into(),
            detail: None,
            options: vec![
                PermissionChoice {
                    id: "always".into(),
                    label: "总是允许".into(),
                    kind: PermissionChoiceKind::AllowAlways,
                },
                PermissionChoice {
                    id: "once".into(),
                    label: "允许一次".into(),
                    kind: PermissionChoiceKind::AllowOnce,
                },
            ],
        };
        let view = PermView::from(&p);
        assert_eq!(view.recommended.as_deref(), Some("once"));
        assert_eq!(view.entry_id, 3);
        assert_eq!(view.run_id, p.run_id, "运行编号原样透出，方便客户端直接回查");
    }
}
