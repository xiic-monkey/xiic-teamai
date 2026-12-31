//! 从项目仓库 `.teamai/docs/*.md` 同步项目文档。
//!
//! 文件名（去掉 `.md`）作为文档标题，整份 Markdown 作为正文。
//! 只更新/清理 `source = repo` 的文档，同名本地文档会跳过。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use teamai_core::doc::DocRevision;
use teamai_core::ids::ProjectId;
use teamai_core::project::{DocSource, ProjectDoc};
use teamai_core::time::now_ms;

use crate::{ServiceError, ServiceResult, Team};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectDocSyncReport {
    pub dir: String,
    pub created: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub skipped_local: usize,
}

impl Team {
    pub fn sync_repo_project_docs(
        &self,
        project_id: ProjectId,
    ) -> ServiceResult<ProjectDocSyncReport> {
        let _ = self.project(project_id)?;
        let dir = self.repo().join(".teamai").join("docs");
        let entries = std::fs::read_dir(&dir).map_err(|e| {
            ServiceError::invalid(format!("读不到文档目录 {}：{e}", dir.display()))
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
            let Some(title) = path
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
            files.push((title.to_string(), body));
        }
        files.sort_by(|a, b| a.0.cmp(&b.0));

        let existing = self.project_docs(project_id)?;
        let mut report = ProjectDocSyncReport {
            dir: dir.display().to_string(),
            created: 0,
            updated: 0,
            unchanged: 0,
            removed: 0,
            skipped_local: 0,
        };
        let mut present = HashSet::new();
        for (title, body) in files {
            present.insert(title.clone());
            if let Some(mut doc) = existing.iter().find(|d| d.title == title).cloned() {
                if doc.source != DocSource::Repo {
                    report.skipped_local += 1;
                    continue;
                }
                if doc.body.trim() == body {
                    report.unchanged += 1;
                    continue;
                }
                doc.body = body;
                doc.revision += 1;
                doc.updated_at = now_ms();
                let revision = DocRevision::new(&doc, None, "从仓库同步");
                let expected = doc.revision - 1;
                if !self
                    .store()
                    .update_project_doc_versioned(&doc, expected, &revision)?
                {
                    return Err(ServiceError::Conflict(format!(
                        "文档「{}」在同步时被修改，请稍后重试",
                        doc.title
                    )));
                }
                report.updated += 1;
            } else {
                let mut doc = ProjectDoc::new(project_id, title, body);
                doc.source = DocSource::Repo;
                let revision = DocRevision::new(&doc, None, "从仓库同步");
                self.store()
                    .insert_project_doc_versioned(&doc, &revision)?;
                report.created += 1;
            }
        }
        for doc in existing
            .iter()
            .filter(|d| d.source == DocSource::Repo && !present.contains(&d.title))
        {
            self.store().delete_project_doc(doc.id)?;
            report.removed += 1;
        }
        Ok(report)
    }
}
