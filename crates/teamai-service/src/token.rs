//! 成员访问令牌：签发、列表、吊销与认证。
//!
//! 令牌只在签发时返回一次明文；库里只存 SHA-256 哈希。

use crate::{ServiceError, ServiceResult, Team};
use sha2::{Digest, Sha256};
use teamai_core::ids::{MemberId, TokenId};
use teamai_core::org::{Member, MemberToken};

fn hash_token(raw: &str) -> String {
    let digest = Sha256::digest(raw.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

impl Team {
    pub fn member_tokens(&self) -> ServiceResult<Vec<MemberToken>> {
        Ok(self.store().list_member_tokens(self.workspace().id)?)
    }

    /// 给人类成员签一个新令牌，返回 (元数据, 明文令牌)。
    pub fn create_member_token(
        &self,
        member_id: MemberId,
        name: impl Into<String>,
    ) -> ServiceResult<(MemberToken, String)> {
        let member = self.member(member_id)?;
        if member.is_agent() {
            return Err(ServiceError::invalid("只能给人类成员签发访问令牌"));
        }
        let name = name.into().trim().to_string();
        if name.is_empty() {
            return Err(ServiceError::invalid("令牌名称不能为空"));
        }
        let raw = format!("tmt_{}", uuid::Uuid::new_v4().simple());
        let token = MemberToken {
            id: TokenId::new(),
            workspace_id: self.workspace().id,
            member_id,
            name,
            token_hash: hash_token(&raw),
            created_at: teamai_core::time::now_ms(),
            last_used_at: None,
        };
        self.store().insert_member_token(&token)?;
        Ok((token, raw))
    }

    pub fn revoke_member_token(&self, id: TokenId) -> ServiceResult<()> {
        if !self.store().delete_member_token(id)? {
            return Err(ServiceError::not_found("访问令牌", id));
        }
        Ok(())
    }

    /// 用明文令牌换成员；令牌不存在、不属于当前工作区或成员是智能体都返回 None。
    pub fn authenticate_token(&self, raw: &str) -> ServiceResult<Option<Member>> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Ok(None);
        }
        let Some(token) = self.store().get_member_token_by_hash(&hash_token(raw))? else {
            return Ok(None);
        };
        if token.workspace_id != self.workspace().id {
            return Ok(None);
        }
        let Some(member) = self.store().get_member(token.member_id)? else {
            return Ok(None);
        };
        if member.is_agent() {
            return Ok(None);
        }
        let _ = self
            .store()
            .touch_member_token(token.id, teamai_core::time::now_ms());
        Ok(Some(member))
    }
}
