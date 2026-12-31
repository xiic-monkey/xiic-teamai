use serde::{Deserialize, Serialize};
use std::fmt;
use uuid::Uuid;

// ID 的对外表示是「前缀 + 16 位十六进制」的短串（20 字符），方便人读、敲命令、
// 贴进聊天里。内部 UUID 只用前 8 字节承载随机性，后 8 字节固定为零，
// 因此 parse(&id.to_string()) == id 恒成立。
//
// 为什么是 8 字节而不是 4 字节：4 字节只有 2^32 个取值，十万条记录时
// 生日碰撞概率已经超过 100%，必然撞号。8 字节（2^64）在同一量级下
// 碰撞概率约 1e-10，可以忽略。
//
// 序列化也用短 ID，而不是 UUID：服务端接口、数据库、命令行三处必须是同一个
// 字符串，否则同一个成员在 API 里是一串 UUID、在 CLI 里是 `mbr_xxx`，
// 对不上号。解析端仍然兼容完整 UUID，老数据不受影响。
macro_rules! newtype_id {
    ($name:ident, $prefix:literal, $doc:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(Uuid);

        impl $name {
            /// 新 ID：前 8 字节随机，其余清零。
            pub fn new() -> Self {
                let mut bytes = *Uuid::new_v4().as_bytes();
                bytes[8..].fill(0);
                Self(Uuid::from_bytes(bytes))
            }

            /// 从任意 Uuid 构造，规范化为短 ID（保留前 8 字节，清零其余）。
            pub fn from_uuid(u: Uuid) -> Self {
                let mut bytes = *u.as_bytes();
                bytes[8..].fill(0);
                Self(Uuid::from_bytes(bytes))
            }

            pub fn as_uuid(&self) -> &Uuid {
                &self.0
            }

            /// 解析「前缀 + 16 位十六进制」短 ID；也兼容完整 UUID 字符串。
            pub fn parse(s: &str) -> Result<Self, uuid::Error> {
                let raw = s.strip_prefix($prefix).unwrap_or(s);
                let canonical = if raw.len() == 16 && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
                    format!(
                        "{}-{}-{}-0000-000000000000",
                        &raw[0..8],
                        &raw[8..12],
                        &raw[12..16]
                    )
                } else {
                    raw.to_string()
                };
                Ok(Self::from_uuid(Uuid::parse_str(&canonical)?))
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl std::str::FromStr for $name {
            type Err = uuid::Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::parse(s)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}{}", $prefix, &self.0.simple().to_string()[..16])
            }
        }

        impl Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(&self.to_string())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let raw = String::deserialize(d)?;
                Self::parse(&raw).map_err(serde::de::Error::custom)
            }
        }
    };
}

newtype_id!(WorkspaceId, "ws_", "工作区");
newtype_id!(MemberId, "mbr_", "成员（人 / 智能体）");
newtype_id!(TokenId, "tok_", "API 令牌");
newtype_id!(InvitationId, "inv_", "邀请");
newtype_id!(AgentId, "agt_", "智能体");
newtype_id!(RuntimeId, "rtm_", "运行时（执行 Agent 的机器）");
newtype_id!(ProjectId, "prj_", "项目");
newtype_id!(DocId, "doc_", "项目文档");
newtype_id!(StateId, "sts_", "工作流状态列");
newtype_id!(IssueId, "iss_", "任务");
newtype_id!(DocCommentId, "dcm_", "文档评论");
newtype_id!(LabelId, "lbl_", "标签");
newtype_id!(IssuePropertyId, "prp_", "任务自定义属性");
newtype_id!(CommentId, "cmt_", "评论");
newtype_id!(AttachmentId, "att_", "附件");
newtype_id!(ActivityId, "act_", "活动记录");
newtype_id!(SquadId, "sqd_", "小队");
newtype_id!(SkillId, "skl_", "技能");
newtype_id!(AutopilotId, "aut_", "自动驾驶（定时 / webhook 巡检）");
newtype_id!(ChatThreadId, "cht_", "会话");
newtype_id!(ChatMessageId, "msg_", "会话消息");
newtype_id!(RunId, "run_", "一次执行");
newtype_id!(FollowUpId, "fup_", "运行中追加消息");
newtype_id!(ReviewId, "rev_", "评审");
newtype_id!(InboxItemId, "inb_", "收件箱条目");
newtype_id!(IntegrationId, "itg_", "代码托管集成");
newtype_id!(PullRequestId, "pr_", "合并请求");
newtype_id!(ChannelId, "chn_", "外部渠道绑定");
newtype_id!(IssueViewId, "viw_", "保存的任务视图");
newtype_id!(BatchId, "bat_", "批量编辑记录");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_id_round_trips() {
        let id = IssueId::new();
        let s = id.to_string();
        assert!(s.starts_with("iss_"));
        assert_eq!(s.len(), 4 + 16);
        assert_eq!(IssueId::parse(&s).unwrap(), id);
        assert_eq!(IssueId::parse(&s[4..]).unwrap(), id); // 兼容不带前缀
    }

    #[test]
    fn from_uuid_normalizes() {
        let full = Uuid::new_v4();
        let id = ProjectId::from_uuid(full);
        assert_eq!(ProjectId::parse(&id.to_string()).unwrap(), id);
    }

    #[test]
    fn distinct_ids() {
        assert_ne!(MemberId::new(), MemberId::new());
    }
}
