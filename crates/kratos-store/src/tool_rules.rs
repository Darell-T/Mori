use kratos_protocol::{SavedToolRule, SetToolRule, ToolRule};
use rusqlite::params;

use crate::columns::enum_column;
use crate::{Store, StoreError};

impl Store {
    pub fn tool_rules(&self) -> Result<Vec<SavedToolRule>, StoreError> {
        let mut statement = self
            .connection
            .prepare_cached("SELECT tool, rule FROM tool_rules ORDER BY tool")?;
        let rules = statement.query_map([], |row| {
            Ok(SavedToolRule {
                tool: row.get(0)?,
                rule: enum_column(row, 1, ToolRule::ALL, ToolRule::as_str, "tool rule")?,
            })
        })?;
        Ok(rules.collect::<Result<_, _>>()?)
    }

    pub fn set_tool_rule(&self, request: &SetToolRule) -> Result<Vec<SavedToolRule>, StoreError> {
        let tool = request.tool.as_str();
        match request.rule {
            Some(rule) => self.connection.execute(
                "INSERT INTO tool_rules (tool, rule) VALUES (?1, ?2)
                 ON CONFLICT (tool) DO UPDATE SET rule = excluded.rule",
                params![tool, rule.as_str()],
            )?,
            None => self
                .connection
                .execute("DELETE FROM tool_rules WHERE tool = ?1", params![tool])?,
        };
        self.tool_rules()
    }
}
