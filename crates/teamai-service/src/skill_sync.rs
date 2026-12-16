//! 从项目仓库 `.teamai/skills/*.md` 同步技能。
//!
//! 文件名（去掉 `.md`）就是技能名，正文是整份 Markdown；第一行（去掉开头的
//! `#`）作为描述。同名本地技能不会被覆盖，会记入 `skipped_local`。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use teamai_core::org::{Skill, SkillSource};
use teamai_core::time::now_ms;

use crate::{ServiceError, ServiceResult, Team};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillSyncReport {
    pub dir: String,
    pub created: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub skipped_local: usize,
}

impl Team {
    pub fn sync_repo_skills(&self) -> ServiceResult<SkillSyncReport> {
        let dir = self.repo().join(".teamai").join("skills");
        let entries = std::fs::read_dir(&dir).map_err(|e| {
            ServiceError::invalid(format!("读不到技能目录 {}：{e}", dir.display()))
        })?;
        let mut files: Vec<(String, String)> = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| {
                ServiceError::invalid(format!("读取 {} 失败：{e}", dir.display()))
            })?;
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|s| s.to_str()) != Some("md") {
                continue;
            }
            let Some(name) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let body = std::fs::read_to_string(&path)
                .map_err(|e| ServiceError::invalid(format!("读取 {} 失败：{e}", path.display())))?
                .trim()
                .to_string();
            if body.is_empty() {
                continue;
            }
            files.push((name.to_string(), body));
        }
        files.sort_by(|a, b| a.0.cmp(&b.0));

        let existing = self.skills()?;
        let mut report = SkillSyncReport {
            dir: dir.display().to_string(),
            created: 0,
            updated: 0,
            unchanged: 0,
            removed: 0,
            skipped_local: 0,
        };
        let mut present = HashSet::new();
        for (name, body) in files {
            present.insert(name.clone());
            let description = skill_description(&body);
            if let Some(mut skill) = existing.iter().find(|s| s.name == name).cloned() {
                if skill.source != SkillSource::Repo {
                    report.skipped_local += 1;
                    continue;
                }
                if skill.body.trim() == body && skill.description == description {
                    report.unchanged += 1;
                    continue;
                }
                skill.body = body;
                skill.description = description;
                skill.version = skill.version.saturating_add(1);
                skill.updated_at = now_ms();
                self.store().update_skill(&skill)?;
                report.updated += 1;
            } else {
                let mut skill = Skill::new(self.workspace().id, name, body);
                skill.description = description;
                skill.source = SkillSource::Repo;
                self.store().insert_skill(&skill)?;
                report.created += 1;
            }
        }
        for skill in existing
            .iter()
            .filter(|s| s.source == SkillSource::Repo && !present.contains(&s.name))
        {
            self.store().delete_skill(skill.id)?;
            report.removed += 1;
        }
        Ok(report)
    }
}

fn skill_description(body: &str) -> String {
    let line = body.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    line.trim()
        .trim_start_matches('#')
        .trim()
        .chars()
        .take(120)
        .collect()
}
