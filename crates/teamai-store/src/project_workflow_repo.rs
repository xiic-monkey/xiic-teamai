//! 项目级工作流：项目可显式挑选并排序本工作区的一部分状态列。

use crate::{Store, StoreResult, collect, read_id};
use rusqlite::params;
use teamai_core::ids::{ProjectId, StateId};

impl Store {
    /// 项目工作流状态编号，按 position 升序；未配置时为空。
    pub fn list_project_workflow_ids(&self, project_id: ProjectId) -> StoreResult<Vec<StateId>> {
        let conn = self.db();
        let mut stmt = conn.prepare(
            "SELECT state_id FROM project_workflow_states
             WHERE project_id=?1 ORDER BY position ASC",
        )?;
        let rows = stmt.query_map(params![project_id.to_string()], |row| {
            read_id::<StateId>(&row.get::<_, String>(0)?, 0)
        })?;
        collect(rows)
    }

    /// 整体替换项目工作流状态顺序；传空切片等价于重置为工作区默认。
    pub fn set_project_workflow(
        &self,
        project_id: ProjectId,
        state_ids: &[StateId],
    ) -> StoreResult<()> {
        let mut conn = self.db();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM project_workflow_states WHERE project_id=?1",
            params![project_id.to_string()],
        )?;
        for (position, state_id) in state_ids.iter().enumerate() {
            tx.execute(
                "INSERT INTO project_workflow_states(project_id, state_id, position)
                 VALUES (?1, ?2, ?3)",
                params![
                    project_id.to_string(),
                    state_id.to_string(),
                    position as i64
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}
