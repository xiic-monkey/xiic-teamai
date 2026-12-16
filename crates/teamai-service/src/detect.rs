//! 本机 runtime 的 provider 探测。
//!
//! 只检查命令行的第一个可执行文件是否存在于 `PATH`，不启动 CLI、
//! 不耗 token；做完后把结果写入 `runtime_apps`，并把已经不存在的旧记录清掉。
//! 真正的“能不能登录、能不能跑”仍由运行时报错兜底。

use crate::{ServiceResult, Team};
use std::path::{Path, PathBuf};
use teamai_acp::ProviderSpec;
use teamai_core::agent::RuntimeApp;
use teamai_core::time::now_ms;

impl Team {
    /// 重新探测本机可用的 provider CLI，返回本机 runtime 当前的探测记录。
    pub fn detect_local_runtime_apps(&self) -> ServiceResult<Vec<RuntimeApp>> {
        let runtime = self.store().ensure_local_runtime(self.workspace().id)?;
        let mut specs = ProviderSpec::all_builtin();
        let builtin_names: Vec<String> = specs.iter().map(|s| s.name.clone()).collect();
        for (key, value) in std::env::vars() {
            let Some(suffix) = key.strip_prefix("TEAMAI_PROVIDER_") else {
                continue;
            };
            if suffix.is_empty() || value.trim().is_empty() {
                continue;
            }
            let name = suffix.to_ascii_lowercase().replace('_', "-");
            if builtin_names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                continue;
            }
            specs.push(ProviderSpec::new(name, value));
        }

        let now = now_ms();
        let mut found = Vec::new();
        for spec in specs {
            let Some(program) = spec.command.split_whitespace().next() else {
                continue;
            };
            let program = program.trim_matches(['"', '\'']);
            if let Some(path) = find_executable(program) {
                let app = RuntimeApp {
                    runtime_id: runtime.id,
                    provider: spec.name,
                    version: "available".into(),
                    path: Some(path.to_string_lossy().to_string()),
                    detected_at: now,
                };
                self.store().upsert_runtime_app(&app)?;
                found.push(app);
            }
        }
        let keep: Vec<String> = found.iter().map(|a| a.provider.clone()).collect();
        self.store().prune_runtime_apps(runtime.id, &keep)?;
        Ok(found)
    }
}

fn find_executable(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    find_executable_in(program, &path)
}

fn find_executable_in(program: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    if program.contains('/') || program.contains('\\') {
        let path = PathBuf::from(program);
        return is_executable(&path).then_some(path);
    }
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(program);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        return meta.permissions().mode() & 0o111 != 0;
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_only_executable_files_in_path() {
        let dir = std::env::temp_dir().join(format!(
            "teamai-detect-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("fake-agent-cli");
        let bad = dir.join("not-executable");
        std::fs::write(&good, b"#!/bin/sh\n").unwrap();
        std::fs::write(&bad, b"plain").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&good, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let path = std::ffi::OsString::from(dir.as_os_str());
        assert_eq!(
            find_executable_in("fake-agent-cli", &path),
            Some(good.clone())
        );
        assert_eq!(find_executable_in("not-executable", &path), None);
        assert_eq!(find_executable_in("no-such-cli", &path), None);
        let absolute = good.to_string_lossy().to_string();
        assert_eq!(find_executable_in(&absolute, &path), Some(good));
        let _ = std::fs::remove_dir_all(dir);
    }
}
