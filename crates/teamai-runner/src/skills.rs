//! 技能原生注入：把启用的技能写成 provider 原生目录下的 `SKILL.md`。
//!
//! 每个技能写到 `<workdir>/<provider 原生 skills 目录>/<slug>/SKILL.md`，
//! 目录里带一个 `.teamai-skill` 标记。运行结束后清理这些目录；如果上次
//! 运行异常退出留下文件，下次写入前会先按标记清理，避免技能串到别的任务。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use teamai_core::org::SkillContext;

const MARKER: &str = ".teamai-skill";

/// 一个已经写到磁盘的技能文件。
#[derive(Debug, Clone)]
pub struct SkillFile {
    /// 原生技能名（目录名）。
    pub slug: String,
    pub description: String,
    /// 相对工作区的 SKILL.md 路径，展示在提示词里。
    pub relative_path: String,
}

/// 一次运行写出的技能文件；Drop 时自动清理。
pub struct MaterializedSkills {
    dirs: Vec<PathBuf>,
    pub files: Vec<SkillFile>,
}

impl MaterializedSkills {
    /// 清理旧的受管技能目录，再写入本次技能。`skills` 为空时也会清理旧文件。
    pub fn materialize(
        workdir: &Path,
        provider: &str,
        skills: &[SkillContext],
    ) -> Result<Self, String> {
        let relative_dir = teamai_acp::native_skills_dir(provider);
        let root = workdir.join(relative_dir);
        let mut out = Self {
            dirs: Vec::new(),
            files: Vec::new(),
        };
        cleanup_managed(&root)?;
        if skills.is_empty() {
            return Ok(out);
        }
        fs::create_dir_all(&root)
            .map_err(|e| format!("创建技能目录 {} 失败：{e}", root.display()))?;
        let mut used = HashSet::new();
        for skill in skills {
            let slug = allocate_slug(&root, &skill.name, &mut used);
            let dir = root.join(&slug);
            fs::create_dir_all(&dir)
                .map_err(|e| format!("创建技能目录 {} 失败：{e}", dir.display()))?;
            out.dirs.push(dir.clone());
            fs::write(dir.join(MARKER), skill.name.trim())
                .map_err(|e| format!("写技能标记 {} 失败：{e}", dir.display()))?;
            let description = skill_description(skill, &slug);
            let markdown = render_skill_markdown(skill, &slug, &description);
            fs::write(dir.join("SKILL.md"), markdown)
                .map_err(|e| format!("写技能文件 {} 失败：{e}", dir.display()))?;
            out.files.push(SkillFile {
                slug: slug.clone(),
                description,
                relative_path: format!("{relative_dir}/{slug}/SKILL.md"),
            });
        }
        Ok(out)
    }

    /// 提示词里的技能清单。技能正文由 Agent 按原生方式加载或读取 SKILL.md。
    pub fn prompt_block(&self) -> String {
        if self.files.is_empty() {
            return String::new();
        }
        let mut out = String::from(
            "# 可用技能（原生 SKILL.md）\n\n以下技能已写入工作区的原生技能目录，可通过技能名调用，或直接读取对应文件：\n\n",
        );
        for file in &self.files {
            out.push_str(&format!("- `{}`", file.slug));
            if !file.description.is_empty() {
                out.push_str(&format!("：{}", file.description));
            }
            out.push_str(&format!("（`{}`）\n", file.relative_path));
        }
        out.push('\n');
        out
    }
}

impl Drop for MaterializedSkills {
    fn drop(&mut self) {
        for dir in &self.dirs {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

fn cleanup_managed(root: &Path) -> Result<(), String> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("读取技能目录 {} 失败：{e}", root.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|e| format!("遍历技能目录 {} 失败：{e}", root.display()))?;
        let path = entry.path();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir && path.join(MARKER).is_file() {
            fs::remove_dir_all(&path)
                .map_err(|e| format!("清理旧技能目录 {} 失败：{e}", path.display()))?;
        }
    }
    Ok(())
}

fn allocate_slug(root: &Path, name: &str, used: &mut HashSet<String>) -> String {
    let base = sanitize_slug(name);
    let mut suffix = 1;
    loop {
        let slug = if suffix == 1 {
            base.clone()
        } else {
            format!("{base}-{suffix}")
        };
        let occupied = used.contains(&slug) || fs::symlink_metadata(root.join(&slug)).is_ok();
        if !occupied {
            used.insert(slug.clone());
            return slug;
        }
        suffix += 1;
    }
}

fn sanitize_slug(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in name.trim().to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() { "skill".to_string() } else { out }
}

fn skill_description(skill: &SkillContext, slug: &str) -> String {
    let explicit = one_line(&skill.description);
    if !explicit.is_empty() {
        return explicit;
    }
    let body = strip_frontmatter(&skill.body);
    let line = body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .trim_start_matches('#')
        .trim();
    if line.is_empty() {
        format!("Instructions for the {slug} skill.")
    } else {
        line.chars().take(120).collect()
    }
}

fn one_line(text: &str) -> String {
    text.chars()
        .map(|ch| if ch == '\n' || ch == '\r' { ' ' } else { ch })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn render_skill_markdown(skill: &SkillContext, slug: &str, description: &str) -> String {
    let body = strip_frontmatter(&skill.body);
    let body = if body.trim().is_empty() {
        skill.body.trim()
    } else {
        body.trim_start()
    };
    let mut out = format!(
        "---\nname: {slug}\ndescription: {}\n---\n\n",
        yaml_quote(description)
    );
    out.push_str(body.trim_end());
    out.push('\n');
    out
}

fn yaml_quote(text: &str) -> String {
    let escaped = one_line(text).replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// 去掉作者自带的 frontmatter（未闭合时保留原样），由我们统一生成。 
fn strip_frontmatter(body: &str) -> &str {
    let body = body.strip_prefix('\u{feff}').unwrap_or(body);
    let mut lines = body.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return body;
    };
    if first.trim_end_matches(['\r', '\n']).trim() != "---" {
        return body;
    }
    let mut consumed = first.len();
    for line in lines {
        consumed += line.len();
        if line.trim_end_matches(['\r', '\n']).trim() == "---" {
            return &body[consumed..];
        }
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "teamai-skills-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn 写入provider原生目录并生成提示词列表() {
        let dir = temp_dir("native");
        let skills = vec![SkillContext {
            name: "Review Code".into(),
            description: "检查代码".into(),
            body: "---\nname: old\ndescription: old\n---\n\n# 步骤\n\n先读 diff".into(),
        }];
        let materialized =
            MaterializedSkills::materialize(&dir, "claude", &skills).unwrap();
        let file = dir.join(".claude/skills/review-code/SKILL.md");
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("---\nname: review-code\ndescription: \"检查代码\"\n---\n\n"));
        assert!(text.contains("# 步骤"));
        assert!(!text.contains("name: old"));
        assert!(dir.join(".claude/skills/review-code/.teamai-skill").exists());

        let block = materialized.prompt_block();
        assert!(block.contains("`review-code`"));
        assert!(block.contains("检查代码"));
        assert!(block.contains("`.claude/skills/review-code/SKILL.md`"));

        drop(materialized);
        assert!(!dir.join(".claude/skills/review-code").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn 用户同名目录不会被覆盖() {
        let dir = temp_dir("collision");
        let user_dir = dir.join(".claude/skills/review-code");
        fs::create_dir_all(&user_dir).unwrap();
        fs::write(user_dir.join("notes.txt"), "mine").unwrap();
        let skills = vec![SkillContext {
            name: "Review Code".into(),
            description: String::new(),
            body: "检查".into(),
        }];
        let materialized =
            MaterializedSkills::materialize(&dir, "claude", &skills).unwrap();
        assert_eq!(
            materialized.files[0].relative_path,
            ".claude/skills/review-code-2/SKILL.md"
        );
        assert_eq!(fs::read_to_string(user_dir.join("notes.txt")).unwrap(), "mine");
        drop(materialized);
        assert!(user_dir.join("notes.txt").exists());
        assert!(!dir.join(".claude/skills/review-code-2").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn 上次残留的受管技能会先清理掉() {
        let dir = temp_dir("stale");
        let first = MaterializedSkills::materialize(
            &dir,
            "cursor",
            &[SkillContext {
                name: "Old Skill".into(),
                description: String::new(),
                body: "旧".into(),
            }],
        )
        .unwrap();
        std::mem::forget(first);
        assert!(dir.join(".cursor/skills/old-skill/SKILL.md").exists());

        let second = MaterializedSkills::materialize(
            &dir,
            "cursor",
            &[SkillContext {
                name: "New Skill".into(),
                description: String::new(),
                body: "新".into(),
            }],
        )
        .unwrap();
        assert!(!dir.join(".cursor/skills/old-skill").exists());
        assert!(dir.join(".cursor/skills/new-skill/SKILL.md").exists());
        drop(second);
        let _ = fs::remove_dir_all(dir);
    }
}
