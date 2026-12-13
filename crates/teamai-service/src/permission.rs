//! 权限中介：把 runner 的权限请求变成「可等待的用户决定」。
//!
//! 关键点：编号必须是**全局递增**的。ACP 的 `request_id` 每个会话从 1 开始，
//! 并发跑两个任务时一定会撞号，UI 上点 A 的按钮会误批 B 的请求。
//! 所以这里自己发号，并记住每条请求属于哪个运行／任务。

use std::collections::HashMap;
use std::sync::Mutex;
use teamai_acp::PermissionDecision;
use teamai_core::event::{PermissionChoice, PermissionPrompt};
use teamai_core::ids::{IssueId, RunId};
use tokio::sync::oneshot;

/// 界面上要展示的一条待确认请求。
#[derive(Debug, Clone)]
pub struct PendingPermission {
    pub entry_id: i64,
    pub request_id: String,
    pub run_id: RunId,
    pub issue_id: IssueId,
    pub title: String,
    pub detail: Option<String>,
    pub options: Vec<PermissionChoice>,
}

impl PendingPermission {
    /// 默认推荐哪个选项：优先「允许一次」，没有就取第一个。
    ///
    /// 不默认「总是允许」——把决定权留在人手上，是这个功能的初衷。
    pub fn recommended(&self) -> Option<&PermissionChoice> {
        self.options
            .iter()
            .find(|o| o.kind == teamai_core::event::PermissionChoiceKind::AllowOnce)
            .or_else(|| self.options.first())
    }
}

#[derive(Default)]
struct Inner {
    next_entry: i64,
    pending: HashMap<i64, (PendingPermission, oneshot::Sender<PermissionDecision>)>,
}

/// 线程安全的中介。`Arc<PermissionBroker>` 在 runner 回调与 UI 之间共享。
#[derive(Default)]
pub struct PermissionBroker {
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for PermissionBroker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PermissionBroker")
            .field("pending", &self.pending().len())
            .finish()
    }
}

impl PermissionBroker {
    /// 登记一条请求，返回 `(entry_id, 等用户决定的接收端)`。
    pub fn offer(
        &self,
        prompt: &PermissionPrompt,
    ) -> (i64, oneshot::Receiver<PermissionDecision>) {
        let (tx, rx) = oneshot::channel();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.next_entry += 1;
        let entry_id = inner.next_entry;
        let pending = PendingPermission {
            entry_id,
            request_id: prompt.request_id.clone(),
            run_id: prompt.run_id,
            issue_id: prompt.issue_id,
            title: prompt.title.clone(),
            detail: prompt.detail.clone(),
            options: prompt.options.clone(),
        };
        inner.pending.insert(entry_id, (pending, tx));
        (entry_id, rx)
    }

    /// 用户点了某个选项。返回是否真的找到了这条请求。
    pub fn decide(&self, entry_id: i64, option_id: &str) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some((pending, tx)) = inner.pending.remove(&entry_id) else {
            return false;
        };
        // 选项必须属于这条请求，否则是 UI 传错了编号
        if !pending.options.iter().any(|o| o.id == option_id) {
            // 放回去，让用户重新点，而不是静默取消
            inner.pending.insert(entry_id, (pending, tx));
            return false;
        }
        let _ = tx.send(PermissionDecision::Select(option_id.to_string()));
        true
    }

    /// 直接取消某条（UI 上点「忽略」）。
    pub fn cancel(&self, entry_id: i64) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match inner.pending.remove(&entry_id) {
            Some((_, tx)) => {
                let _ = tx.send(PermissionDecision::Cancel);
                true
            }
            None => false,
        }
    }

    /// 当前所有待确认，按登记顺序。
    pub fn pending(&self) -> Vec<PendingPermission> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<PendingPermission> =
            inner.pending.values().map(|(p, _)| p.clone()).collect();
        out.sort_by_key(|p| p.entry_id);
        out
    }

    pub fn has_any(&self) -> bool {
        !self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .is_empty()
    }

    pub fn count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .len()
    }

    /// 运行结束时清掉它残留的请求，避免界面一直挂着已死运行的卡片。
    pub fn discard_run(&self, run_id: RunId) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let dead: Vec<i64> = inner
            .pending
            .iter()
            .filter(|(_, (p, _))| p.run_id == run_id)
            .map(|(id, _)| *id)
            .collect();
        for id in dead {
            if let Some((_, tx)) = inner.pending.remove(&id) {
                let _ = tx.send(PermissionDecision::Cancel);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use teamai_core::event::PermissionChoiceKind;

    fn prompt(title: &str) -> PermissionPrompt {
        PermissionPrompt {
            entry_id: 0,
            request_id: "1".into(),
            run_id: RunId::new(),
            issue_id: IssueId::new(),
            title: title.into(),
            detail: None,
            options: vec![
                PermissionChoice {
                    id: "allow".into(),
                    label: "允许一次".into(),
                    kind: PermissionChoiceKind::AllowOnce,
                },
                PermissionChoice {
                    id: "reject".into(),
                    label: "拒绝".into(),
                    kind: PermissionChoiceKind::RejectOnce,
                },
            ],
        }
    }

    #[test]
    fn entry_ids_are_global_and_never_collide() {
        let b = PermissionBroker::default();
        let (a, _ra) = b.offer(&prompt("A"));
        let (c, _rc) = b.offer(&prompt("B"));
        assert_ne!(a, c, "并发请求不能拿到同一个编号");
        assert_eq!(a + 1, c);
    }

    #[test]
    fn decide_rejects_foreign_option() {
        let b = PermissionBroker::default();
        let (entry, _rx) = b.offer(&prompt("A"));
        assert!(!b.decide(entry, "not-an-option"));
        // 拒绝后请求还在，用户可以重新点
        assert_eq!(b.count(), 1);
        assert!(b.decide(entry, "allow"));
        assert_eq!(b.count(), 0);
    }

    #[test]
    fn recommended_prefers_allow_once() {
        let p = PendingPermission {
            entry_id: 1,
            request_id: "1".into(),
            run_id: RunId::new(),
            issue_id: IssueId::new(),
            title: "x".into(),
            detail: None,
            options: prompt("x").options,
        };
        assert_eq!(p.recommended().unwrap().id, "allow");
    }

    #[test]
    fn discard_run_clears_only_that_run() {
        let b = PermissionBroker::default();
        let p1 = prompt("A");
        let p2 = prompt("B");
        let run1 = p1.run_id;
        let (a, _ra) = b.offer(&p1);
        let (c, _rc) = b.offer(&p2);
        b.discard_run(run1);
        let left = b.pending();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].entry_id, c);
        assert_ne!(a, c);
    }
}
