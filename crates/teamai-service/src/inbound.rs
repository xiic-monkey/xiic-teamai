//! 通用 Webhook 渠道入站：外部消息变成工作区任务。
//!
//! 只有显式启用、类型为 `Webhook`、且在 `config.secret` 配置了入站密钥的渠道
//! 才能接收；`config.project` 可指定项目（短码/名字/编号），`config.agent`
//! 可指定接手机器人，创建任务后立刻派发。

use std::sync::Arc;

use serde_json::{Value, json};
use teamai_core::ids::{ChannelId, RunId};
use teamai_core::integration::{Channel, ChannelKind};
use teamai_core::issue::Issue;

use crate::{NewIssue, ServiceError, ServiceResult, Team};

impl Team {
    /// 入站事件是否重复（各平台用事件 ID/消息 ID 去重）。
    pub(crate) fn duplicate_inbound(
        &self,
        channel_id: ChannelId,
        event_key: Option<&str>,
    ) -> ServiceResult<bool> {
        let Some(key) = event_key.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(false);
        };
        Ok(self.store().inbound_event_seen(channel_id, key)?)
    }

    pub(crate) fn remember_inbound(
        &self,
        channel_id: ChannelId,
        event_key: Option<&str>,
    ) -> ServiceResult<()> {
        if let Some(key) = event_key.map(str::trim).filter(|s| !s.is_empty()) {
            self.store()
                .remember_inbound_event(channel_id, key, teamai_core::time::now_ms())?;
        }
        Ok(())
    }

    pub fn ingest_channel_message(
        self: &Arc<Self>,
        channel_id: ChannelId,
        secret: &str,
        text: &str,
    ) -> ServiceResult<(Issue, Option<RunId>)> {
        let channel = self.authorized_webhook_channel(channel_id, secret)?;
        self.ingest_channel_text(&channel, text)
    }

    /// 通用 Webhook 入站：支持可选 `event_id` 去重，并返回统一结果结构。
    pub fn ingest_channel_webhook_event(
        self: &Arc<Self>,
        channel_id: ChannelId,
        secret: &str,
        text: &str,
        event_id: Option<&str>,
    ) -> ServiceResult<Value> {
        let channel = self.authorized_webhook_channel(channel_id, secret)?;
        if self.duplicate_inbound(channel_id, event_id)? {
            return Ok(json!({
                "ok": true,
                "ignored": true,
                "reason": "重复事件，已忽略",
            }));
        }
        let (issue, run) = self.ingest_channel_text(&channel, text)?;
        self.remember_inbound(channel_id, event_id)?;
        let key = self
            .projects()?
            .into_iter()
            .find(|p| Some(p.id) == issue.project_id)
            .map(|p| p.issue_key(issue.number))
            .unwrap_or_else(|| format!("#{}", issue.number));
        Ok(json!({
            "ok": true,
            "ignored": false,
            "issue_id": issue.id.to_string(),
            "key": key,
            "title": issue.title,
            "run_id": run.map(|r| r.to_string()),
        }))
    }

    fn authorized_webhook_channel(
        &self,
        channel_id: ChannelId,
        secret: &str,
    ) -> ServiceResult<Channel> {
        let channel = self.channel(channel_id)?;
        if channel.kind != ChannelKind::Webhook {
            return Err(ServiceError::invalid(
                "入站 Webhook 目前只支持通用 Webhook 渠道",
            ));
        }
        if !channel.enabled {
            return Err(ServiceError::Forbidden("渠道已停用，不能接收消息".into()));
        }
        let expected = channel
            .config
            .get("secret")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ServiceError::Forbidden("渠道未配置入站密钥（config.secret）".into())
            })?;
        if !secret_matches(expected, secret.trim()) {
            return Err(ServiceError::Forbidden("Webhook 密钥不正确".into()));
        }
        Ok(channel)
    }

    /// 把渠道消息落成任务（可选按配置派给智能体）；Slack 入站等复用这段。
    pub(crate) fn ingest_channel_text(
        self: &Arc<Self>,
        channel: &Channel,
        text: &str,
    ) -> ServiceResult<(Issue, Option<RunId>)> {
        let text = text.trim();
        if text.is_empty() {
            return Err(ServiceError::invalid("消息内容不能为空"));
        }
        let project_id = match channel
            .config
            .get("project")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => {
                let projects = self.projects()?;
                let project = projects
                    .iter()
                    .find(|p| {
                        p.id.to_string() == raw
                            || p.key.eq_ignore_ascii_case(raw)
                            || p.name == raw
                    })
                    .ok_or_else(|| {
                        ServiceError::invalid(format!("入站渠道配置找不到项目：{raw}"))
                    })?;
                Some(project.id)
            }
            None => self.projects()?.into_iter().next().map(|p| p.id),
        };
        let agent = match channel
            .config
            .get("agent")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => {
                let agents = self.agents()?;
                let agent = if let Ok(id) = raw.parse::<teamai_core::ids::AgentId>() {
                    agents.iter().find(|a| a.id == id).cloned()
                } else {
                    agents.iter().find(|a| a.name == raw).cloned()
                };
                Some(agent.ok_or_else(|| {
                    ServiceError::invalid(format!("入站渠道配置找不到智能体：{raw}"))
                })?)
            }
            None => None,
        };

        let mut new = NewIssue::new(first_line(text)).body(text);
        new.project_id = project_id;
        let issue = self.create_issue(new)?;
        let run = if let Some(agent) = agent {
            match self.dispatch(issue.id, agent.id) {
                Ok(run) => Some(run),
                Err(error) => {
                    let _: ServiceResult<()> = self.delete_issue(issue.id);
                    return Err(error);
                }
            }
        } else {
            None
        };
        Ok((issue, run))
    }
}

fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let mut out: String = line.chars().take(80).collect();
    if line.chars().count() > 80 {
        out.push('…');
    }
    if out.is_empty() {
        "来自渠道的消息".into()
    } else {
        out
    }
}

pub(crate) fn secret_matches(want: &str, got: &str) -> bool {
    let want = want.as_bytes();
    let got = got.as_bytes();
    if want.len() != got.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in want.iter().zip(got) {
        diff |= a ^ b;
    }
    diff == 0
}
