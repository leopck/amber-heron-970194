//! The local copy of what the server said (SQLite), so a conversation opens at once and can be read offline.
//! Rows keep the server's JSON; the store is emptied when another person signs in.
use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use crate::error::Result;
use crate::sync::lock;

/// Bumped when the tables change; the store is only a copy, so an older one is dropped and filled again.
const SCHEMA_VERSION: i64 = 3;
const DROP_ALL: &str = "
DROP TABLE IF EXISTS settings; DROP TABLE IF EXISTS projects; DROP TABLE IF EXISTS conversations;
DROP TABLE IF EXISTS turns; DROP TABLE IF EXISTS histories; DROP TABLE IF EXISTS notifications;
";
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS projects (id TEXT PRIMARY KEY, updated_at INTEGER NOT NULL, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS conversations (
  id TEXT PRIMARY KEY, project_id TEXT NOT NULL, updated_at INTEGER NOT NULL, json TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS conversations_by_project ON conversations(project_id, updated_at DESC);
CREATE TABLE IF NOT EXISTS turns (
  id TEXT PRIMARY KEY, conversation_id TEXT NOT NULL, created_at INTEGER NOT NULL, weight INTEGER NOT NULL,
  status TEXT NOT NULL, json TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS turns_by_conversation ON turns(conversation_id, created_at, id);
-- Conversations whose whole history is stored (up to the newest turns seen then).
CREATE TABLE IF NOT EXISTS histories (conversation_id TEXT PRIMARY KEY);
-- Notifications the app was told about, with the status it was told.
CREATE TABLE IF NOT EXISTS notifications (id TEXT PRIMARY KEY, status TEXT NOT NULL);
";
const USER_KEY: &str = "user";

/// One turn in the index of a conversation.
pub(crate) struct IndexRow {
    pub(crate) id: String,
    pub(crate) created_at: i64,
    pub(crate) weight: u32,
    pub(crate) status: String,
}

/// Rows read from the store: JSON of turns, oldest first, and whether older ones are stored.
pub(crate) struct StoredTurns {
    pub(crate) turns: Vec<Value>,
    pub(crate) has_older: bool,
}

#[derive(Clone)]
pub(crate) struct Store {
    connection: Arc<Mutex<Connection>>,
}

fn parse_rows(rows: Vec<String>) -> Vec<Value> {
    rows.iter()
        .filter_map(|json| serde_json::from_str(json).ok())
        .collect()
}

fn int(value: &Value, key: &str) -> i64 {
    value.get(key).and_then(Value::as_i64).unwrap_or(0)
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

impl Store {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        Self::prepare(Connection::open(path)?)
    }

    #[cfg(test)]
    pub(crate) fn in_memory() -> Result<Self> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(connection: Connection) -> Result<Self> {
        connection.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        let version: i64 = connection.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version != SCHEMA_VERSION {
            connection.execute_batch(DROP_ALL)?;
            connection.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
        }
        connection.execute_batch(SCHEMA)?;
        Ok(Self {
            connection: Arc::new(Mutex::new(connection)),
        })
    }

    /// Empties the store when `user` is not the person whose data it holds. Returns whether it did.
    pub(crate) fn belongs_to(&self, user: &str) -> Result<bool> {
        let mut connection = lock(&self.connection);
        let owner: Option<String> = connection
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                [USER_KEY],
                |r| r.get(0),
            )
            .optional()?;
        if owner.as_deref() == Some(user) {
            return Ok(false);
        }
        let transaction = connection.transaction()?;
        transaction.execute_batch(
            "DELETE FROM projects; DELETE FROM conversations; DELETE FROM turns; DELETE FROM histories; DELETE FROM notifications;",
        )?;
        transaction.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
            params![USER_KEY, user],
        )?;
        transaction.commit()?;
        Ok(true)
    }

    pub(crate) fn clear(&self) -> Result<()> {
        lock(&self.connection).execute_batch(
            "DELETE FROM projects; DELETE FROM conversations; DELETE FROM turns; DELETE FROM histories; DELETE FROM notifications;
             DELETE FROM settings;",
        )?;
        Ok(())
    }

    pub(crate) fn save_projects(&self, projects: &[Value]) -> Result<()> {
        let mut connection = lock(&self.connection);
        let transaction = connection.transaction()?;
        transaction.execute("DELETE FROM projects", [])?;
        for project in projects {
            transaction.execute(
                "INSERT INTO projects (id, updated_at, json) VALUES (?1, ?2, ?3)",
                params![
                    text(project, "id"),
                    int(project, "updated_at"),
                    project.to_string()
                ],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub(crate) fn projects(&self) -> Result<Vec<Value>> {
        let connection = lock(&self.connection);
        let mut statement =
            connection.prepare_cached("SELECT json FROM projects ORDER BY updated_at DESC")?;
        let rows = statement
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(parse_rows(rows))
    }

    /// Replaces the list of a project's conversations.
    pub(crate) fn save_conversations(&self, project: &str, conversations: &[Value]) -> Result<()> {
        let mut connection = lock(&self.connection);
        let transaction = connection.transaction()?;
        transaction.execute("DELETE FROM conversations WHERE project_id = ?1", [project])?;
        for conversation in conversations {
            save_conversation_row(&transaction, conversation)?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub(crate) fn save_conversation(&self, conversation: &Value) -> Result<()> {
        save_conversation_row(&lock(&self.connection), conversation)
    }

    pub(crate) fn conversations(&self, project: &str) -> Result<Vec<Value>> {
        let connection = lock(&self.connection);
        let mut statement = connection.prepare_cached(
            "SELECT json FROM conversations WHERE project_id = ?1 ORDER BY updated_at DESC",
        )?;
        let rows = statement
            .query_map([project], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(parse_rows(rows))
    }

    pub(crate) fn save_turns(&self, turns: &[Value]) -> Result<()> {
        let mut connection = lock(&self.connection);
        let transaction = connection.transaction()?;
        for turn in turns {
            transaction.execute(
                "INSERT OR REPLACE INTO turns (id, conversation_id, created_at, weight, status, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    text(turn, "id"),
                    text(turn, "conversation_id"),
                    int(turn, "created_at"),
                    weight(turn),
                    text(turn, "status"),
                    turn.to_string()
                ],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// The newest `limit` turns of a conversation, or those before turn `before`.
    pub(crate) fn turns(
        &self,
        conversation: &str,
        before: Option<&str>,
        limit: usize,
    ) -> Result<StoredTurns> {
        let connection = lock(&self.connection);
        let anchor: Option<(i64, String)> = match before {
            None => None,
            Some(id) => connection
                .query_row(
                    "SELECT created_at, id FROM turns WHERE id = ?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?,
        };
        let (created_at, id) = anchor.unwrap_or((i64::MAX, String::new()));
        let mut statement = connection.prepare_cached(
            "SELECT json FROM turns WHERE conversation_id = ?1 AND (created_at < ?2 OR (created_at = ?2 AND id < ?3))
             ORDER BY created_at DESC, id DESC LIMIT ?4",
        )?;
        let mut rows = statement
            .query_map(
                params![conversation, created_at, id, limit as i64 + 1],
                |r| r.get(0),
            )?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        let has_older = rows.len() > limit;
        rows.truncate(limit);
        rows.reverse();
        Ok(StoredTurns {
            turns: parse_rows(rows),
            has_older,
        })
    }
}

impl Store {
    /// Every stored turn of a conversation, oldest first, without its content.
    pub(crate) fn index(&self, conversation: &str) -> Result<Vec<IndexRow>> {
        let connection = lock(&self.connection);
        let mut statement = connection.prepare_cached(
            "SELECT id, created_at, weight, status FROM turns WHERE conversation_id = ?1 ORDER BY created_at, id",
        )?;
        let rows = statement.query_map([conversation], |r| {
            Ok(IndexRow {
                id: r.get(0)?,
                created_at: r.get(1)?,
                weight: r.get(2)?,
                status: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The stored turns among `ids`, by id.
    pub(crate) fn turns_by_id(&self, ids: &[String]) -> Result<Vec<Value>> {
        let connection = lock(&self.connection);
        let mut statement = connection.prepare_cached("SELECT json FROM turns WHERE id = ?1")?;
        let mut found = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(json) = statement
                .query_row([id], |r| r.get::<_, String>(0))
                .optional()?
            {
                found.extend(parse_rows(vec![json]));
            }
        }
        Ok(found)
    }

    pub(crate) fn delete_conversation(&self, id: &str) -> Result<()> {
        let mut connection = lock(&self.connection);
        let transaction = connection.transaction()?;
        transaction.execute("DELETE FROM turns WHERE conversation_id = ?1", [id])?;
        transaction.execute("DELETE FROM conversations WHERE id = ?1", [id])?;
        transaction.execute("DELETE FROM histories WHERE conversation_id = ?1", [id])?;
        transaction.commit()?;
        Ok(())
    }

    /// Notes that the app was told about `id` in `status`. Returns false when it already was.
    pub(crate) fn note_notification(&self, id: &str, status: &str) -> Result<bool> {
        let connection = lock(&self.connection);
        let changed = connection.execute(
            "INSERT INTO notifications (id, status) VALUES (?1, ?2)
             ON CONFLICT(id) DO UPDATE SET status = excluded.status WHERE status != excluded.status",
            params![id, status],
        )?;
        Ok(changed > 0)
    }

    pub(crate) fn has_turn(&self, id: &str) -> Result<bool> {
        let connection = lock(&self.connection);
        Ok(connection
            .query_row("SELECT 1 FROM turns WHERE id = ?1", [id], |_| Ok(()))
            .optional()?
            .is_some())
    }

    pub(crate) fn is_history_complete(&self, conversation: &str) -> Result<bool> {
        let connection = lock(&self.connection);
        let found = connection
            .query_row(
                "SELECT 1 FROM histories WHERE conversation_id = ?1",
                [conversation],
                |_| Ok(()),
            )
            .optional()?;
        Ok(found.is_some())
    }

    pub(crate) fn mark_history_complete(&self, conversation: &str) -> Result<()> {
        lock(&self.connection).execute(
            "INSERT OR IGNORE INTO histories (conversation_id) VALUES (?1)",
            [conversation],
        )?;
        Ok(())
    }
}

/// Bytes of the prompt and of every text, thinking and tool output: a hint for a row's height before it is laid out.
fn weight(turn: &Value) -> i64 {
    let parts = turn
        .get("responses")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|r| r.get("parts")?.as_array())
        .flatten();
    let content: usize = parts
        .map(|p| {
            ["text", "output"]
                .iter()
                .map(|k| p.get(*k).and_then(Value::as_str).map_or(0, str::len))
                .sum::<usize>()
        })
        .sum();
    (text(turn, "prompt").len() + content) as i64
}

fn save_conversation_row(connection: &Connection, conversation: &Value) -> Result<()> {
    connection.execute(
        "INSERT OR REPLACE INTO conversations (id, project_id, updated_at, json) VALUES (?1, ?2, ?3, ?4)",
        params![text(conversation, "id"), text(conversation, "project_id"), int(conversation, "updated_at"), conversation.to_string()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn turn(id: &str, at: i64) -> Value {
        json!({"id": id, "conversation_id": "c", "created_at": at, "prompt": id})
    }

    #[test]
    fn pages_turns_newest_first_and_reports_older_ones() {
        let store = Store::in_memory().unwrap();
        store
            .save_turns(
                &(1..=5)
                    .map(|i| turn(&format!("t{i}"), i))
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        let newest = store.turns("c", None, 2).unwrap();
        let ids: Vec<_> = newest
            .turns
            .iter()
            .map(|t| t["id"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            (ids, newest.has_older),
            (vec!["t4".to_string(), "t5".to_string()], true)
        );
        let older = store.turns("c", Some("t2"), 5).unwrap();
        assert_eq!((older.turns.len(), older.has_older), (1, false));
    }

    #[test]
    fn tells_each_notification_once_per_status() {
        let store = Store::in_memory().unwrap();
        assert!(store.note_notification("n1", "unread").unwrap());
        assert!(!store.note_notification("n1", "unread").unwrap());
        assert!(store.note_notification("n1", "answered").unwrap());
    }

    #[test]
    fn indexes_turns_with_their_weight() {
        let store = Store::in_memory().unwrap();
        let mut answered = turn("t2", 2);
        answered["status"] = json!("done");
        answered["responses"] = json!([{"parts": [{"type": "text", "text": "12345"}, {"type": "tool", "output": "abc"}]}]);
        store.save_turns(&[turn("t1", 1), answered]).unwrap();
        let index = store.index("c").unwrap();
        let rows: Vec<_> = index
            .iter()
            .map(|r| (r.id.as_str(), r.weight, r.status.as_str()))
            .collect();
        assert_eq!(rows, [("t1", 2, ""), ("t2", 2 + 5 + 3, "done")]);
        let found = store
            .turns_by_id(&["t2".into(), "missing".into(), "t1".into()])
            .unwrap();
        assert_eq!(
            found
                .iter()
                .map(|t| t["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["t2", "t1"]
        );
    }

    #[test]
    fn forgets_everything_when_another_person_signs_in() {
        let store = Store::in_memory().unwrap();
        assert!(store.belongs_to("alice").unwrap());
        store.save_turns(&[turn("t1", 1)]).unwrap();
        assert!(!store.belongs_to("alice").unwrap());
        assert_eq!(store.turns("c", None, 10).unwrap().turns.len(), 1);
        assert!(store.belongs_to("bob").unwrap());
        assert!(store.turns("c", None, 10).unwrap().turns.is_empty());
    }
}
