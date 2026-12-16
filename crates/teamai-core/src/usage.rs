use crate::ids::{AgentId, IssueId};
use serde::{Deserialize, Serialize};

/// Token 用量与成本。
///
/// 成本用 int64 ticks 表示，1 tick = 1e-10 USD。
/// 浮点在累加几十万次调用后会漂移，且难以做精确对账，因此一律用整数。
///
/// 字段语义（依据 ACP `session/update` 的 `usage_update` 与实测）：
/// - `context_tokens` 是**当前上下文占用**（ACP 的 `used`），不是本轮输入量；
/// - `input_tokens` / `output_tokens` 是**本轮**的输入/输出量，
///   只有 Agent 在 prompt 响应里回传逐轮用量时才有值。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// 本轮输入 token
    pub input_tokens: i64,
    /// 本轮输出 token
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    /// 当前上下文占用（ACP `usage_update.used`）
    pub context_tokens: i64,
    /// 上下文窗口上限（ACP `usage_update.size`）
    pub context_window: i64,
    /// 累计成本（ticks）
    pub cost_ticks: i64,
}

impl Usage {
    pub const TICKS_PER_USD: i64 = 10_000_000_000;

    /// 本轮 token 总量。
    pub fn total_tokens(&self) -> i64 {
        self.input_tokens + self.output_tokens
    }

    /// 成本换算为 USD，仅用于展示，不用于结算。
    pub fn cost_usd(&self) -> f64 {
        self.cost_ticks as f64 / Self::TICKS_PER_USD as f64
    }

    /// 从 USD 生成 ticks，四舍五入到最近 tick。
    pub fn ticks_from_usd(usd: f64) -> i64 {
        (usd * Self::TICKS_PER_USD as f64).round() as i64
    }

    pub fn merge(&mut self, other: &Usage) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
        self.cost_ticks += other.cost_ticks;
        // 上下文占用与窗口是瞬时值，不累加，取较新者。
        self.context_tokens = other.context_tokens;
        self.context_window = other.context_window;
    }

    /// 「12.3k / 256k」这类紧凑展示。
    pub fn context_label(&self) -> String {
        if self.context_window <= 0 {
            return "—".into();
        }
        format!(
            "{}/{}",
            compact(self.context_tokens),
            compact(self.context_window)
        )
    }
}

/// 单个智能体的累计用量。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentUsage {
    pub agent_id: AgentId,
    pub name: String,
    pub usage: Usage,
}

/// 单个任务的累计用量。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueUsage {
    pub issue_id: IssueId,
    pub key: String,
    pub title: String,
    pub usage: Usage,
}

fn compact(n: i64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}m", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_round_trips_without_drift() {
        let mut total = Usage::default();
        for _ in 0..100_000 {
            total.merge(&Usage {
                cost_ticks: 1_234,
                ..Default::default()
            });
        }
        assert_eq!(total.cost_ticks, 123_400_000);
    }

    #[test]
    fn context_is_replaced_not_summed() {
        let mut a = Usage {
            context_tokens: 100,
            context_window: 1000,
            ..Default::default()
        };
        a.merge(&Usage {
            context_tokens: 300,
            context_window: 1000,
            ..Default::default()
        });
        assert_eq!(a.context_tokens, 300);
        assert_eq!(a.context_label(), "300/1.0k");
    }
}
