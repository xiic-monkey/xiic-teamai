//! git worktree 隔离。
//!
//! 每个任务一个独立工作目录 + 独立分支，避免多个任务互相污染。
//! 进程/资源清理遵循「不 kill -9、只关 stdin → SIGTERM → SIGKILL」的顺序。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum WorktreeError {
    #[error("git 命令失败: {cmd}\n{stderr}")]
    Git { cmd: String, stderr: String },
    #[error("路径错误: {0}")]
    Path(String),
    #[error("worktree 已存在: {0}")]
    Exists(String),
}

/// 一个隔离工作区。
#[derive(Debug, Clone)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
    pub repo: PathBuf,
}

impl Worktree {
    /// 为一次运行创建 worktree。
    ///
    /// 分支名固定为 `teamai/<key>-<slug>`；若分支已存在则复用。
    /// `key` 由调用方给（通常是任务对外编号，如 `TEAM-12`），
    /// 这样 worktree 不需要认识领域内任何 ID 类型。
    pub fn create(
        repo: &Path,
        worktree_root: &Path,
        key: &str,
        title: &str,
    ) -> Result<Option<Worktree>, WorktreeError> {
        if !repo.join(".git").exists() && !repo.join("HEAD").exists() {
            // 不是 git 仓库，退化为直接在仓库里跑。
            return Ok(None);
        }

        let slug = slugify(title);
        let safe_key = slugify(key);
        let branch = format!("teamai/{safe_key}-{slug}");
        let path = worktree_root.join(format!("{safe_key}-{slug}"));

        if path.exists() {
            return Ok(Some(Worktree {
                path,
                branch,
                repo: repo.to_path_buf(),
            }));
        }

        std::fs::create_dir_all(worktree_root)
            .map_err(|e| WorktreeError::Path(format!("{}: {e}", worktree_root.display())))?;

        // 分支已存在（重跑同一任务）则直接 checkout 到该分支。
        // 注意：`git branch --list <name>` 命中时输出分支名，未命中时输出为空。
        let branch_exists = git(repo, &["branch", "--list", &branch])
            .map(|s| !s.trim().is_empty())
            .map_err(|_| WorktreeError::Path(format!("无法检查分支 {branch}")))?;
        if branch_exists {
            git(
                repo,
                &["worktree", "add", path.to_str().unwrap_or_default(), &branch],
            )?;
        } else {
            git(
                repo,
                &[
                    "worktree",
                    "add",
                    "-b",
                    &branch,
                    path.to_str().unwrap_or_default(),
                ],
            )?;
        }

        Ok(Some(Worktree {
            path,
            branch,
            repo: repo.to_path_buf(),
        }))
    }

    /// 变更摘要（短格式）。
    pub fn diff_stat(&self) -> Result<String, WorktreeError> {
        let out = git(&self.repo, &["-C", self.path.to_str().unwrap_or_default(), "diff", "--shortstat"])?;
        Ok(out.trim().to_string())
    }

    /// 当前分支上的提交列表。
    pub fn commits(&self) -> Result<Vec<String>, WorktreeError> {
        let out = git(
            &self.repo,
            &[
                "-C",
                self.path.to_str().unwrap_or_default(),
                "log",
                "--oneline",
                "--max-count=20",
            ],
        )?;
        Ok(out.lines().map(|s| s.to_string()).collect())
    }

    /// 移除 worktree（只删工作目录，保留分支以便合并）。
    pub fn remove(&self) -> Result<(), WorktreeError> {
        git(
            &self.repo,
            &["worktree", "remove", "--force", self.path.to_str().unwrap_or_default()],
        )?;
        Ok(())
    }
}

/// 执行 git 命令；失败时带上 stderr 便于定位。
fn git(repo: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let out = Command::new("git")
        .args(args)
        .current_dir(repo)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| WorktreeError::Git {
            cmd: format!("git {}", args.join(" ")),
            stderr: e.to_string(),
        })?;

    if !out.status.success() {
        return Err(WorktreeError::Git {
            cmd: format!("git {}", args.join(" ")),
            stderr: String::from_utf8_lossy(&out.stderr).to_string(),
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// 生成安全的分支名片段：小写字母数字与连字符。
pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut last_dash = true;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        "task".to_string()
    } else {
        out.chars().take(40).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_is_safe() {
        // 中文等非 ASCII 字符被跳过，只保留 ASCII 片段
        assert_eq!(slugify("修复 登录 Bug!"), "bug");
        assert_eq!(slugify("修复登录"), "task");
        assert_eq!(slugify(""), "task");
        assert_eq!(slugify("///"), "task");
        assert_eq!(slugify("Fix Login Bug!"), "fix-login-bug");
    }

    #[test]
    fn create_worktree_on_fresh_repo_and_reuse() {
        fn run_git(dir: &Path, args: &[&str]) -> String {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .stdin(Stdio::null())
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {} 失败: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).to_string()
        }

        let base = std::env::temp_dir().join(format!("teamai-wt-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let repo = base.join("repo");
        let root = base.join("worktrees");
        std::fs::create_dir_all(&repo).unwrap();

        run_git(&repo, &["init", "-q"]);
        run_git(
            &repo,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "--allow-empty",
                "-qm",
                "init",
            ],
        );

        let wt = Worktree::create(&repo, &root, "TEAM-1", "测试任务")
            .unwrap()
            .unwrap();
        assert!(wt.path.exists(), "worktree 目录应被创建");
        assert!(wt.branch.starts_with("teamai/"));
        let branches = run_git(&repo, &["branch", "--list", &wt.branch]);
        assert!(
            !branches.trim().is_empty(),
            "worktree 分支应真实存在: {}",
            wt.branch
        );

        // 二次调用应复用同一目录，而不是报错
        let wt2 = Worktree::create(&repo, &root, "TEAM-1", "测试任务")
            .unwrap()
            .unwrap();
        assert_eq!(wt2.path, wt.path);

        let _ = std::fs::remove_dir_all(&base);
    }
}
