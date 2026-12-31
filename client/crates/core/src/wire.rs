//! The server's JSON for people, accounts, projects, conversations and search, as [`crate::api`] types.
use serde_json::Value;

use crate::api::{Account, Conversation, Effort, Meta, Model, Project, Role, SearchHit, User};
use crate::error::{Error, Result};
use crate::turns::str_field;

fn string(value: &Value, key: &str) -> String {
    str_field(value, key).unwrap_or_default()
}

fn int(value: &Value, key: &str) -> i64 {
    value.get(key).and_then(Value::as_i64).unwrap_or(0)
}

fn count(value: &Value, key: &str) -> Option<u32> {
    value.get(key).and_then(Value::as_u64).map(|n| n as u32)
}

fn required(value: &Value, key: &str, what: &str) -> Result<String> {
    str_field(value, key).ok_or_else(|| Error::Protocol(format!("{what} without {key}")))
}

fn list<T>(value: &Value, convert: impl Fn(&Value) -> Result<T>) -> Result<Vec<T>> {
    value
        .as_array()
        .ok_or_else(|| Error::Protocol("expected a list".into()))?
        .iter()
        .map(convert)
        .collect()
}

pub(crate) fn user(value: &Value) -> Result<User> {
    let username = required(value, "username", "a person")?;
    Ok(User {
        id: required(value, "id", "a person")?,
        display_name: str_field(value, "displayName").unwrap_or_else(|| username.clone()),
        username,
        role: if value.get("role").and_then(Value::as_str) == Some("admin") {
            Role::Admin
        } else {
            Role::Member
        },
        timezone: string(value, "timezone"),
        must_change_password: value
            .get("mustChangePassword")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// A model entry: an object as `accountModels` makes it (server/src/accounts.js), or a bare name.
fn model(value: &Value) -> Option<Model> {
    if let Some(name) = value.as_str() {
        return Some(Model {
            id: name.into(),
            name: name.into(),
            description: String::new(),
            is_default: false,
            efforts: Vec::new(),
        });
    }
    let id = str_field(value, "id")?;
    let efforts = value.get("efforts").and_then(Value::as_array).map(|list| {
        list.iter()
            .filter_map(|e| {
                let id = str_field(e, "id")?;
                Some(Effort {
                    name: str_field(e, "name").unwrap_or_else(|| id.clone()),
                    id,
                })
            })
            .collect()
    });
    Some(Model {
        name: str_field(value, "name")
            .or_else(|| str_field(value, "label"))
            .unwrap_or_else(|| id.clone()),
        description: string(value, "description"),
        is_default: value
            .get("isDefault")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        efforts: efforts.unwrap_or_default(),
        id,
    })
}

pub(crate) fn account(value: &Value) -> Result<Account> {
    let models = value
        .get("models")
        .and_then(Value::as_array)
        .map(|m| m.iter().filter_map(model).collect())
        .unwrap_or_default();
    Ok(Account {
        id: required(value, "id", "an account")?,
        provider: string(value, "provider"),
        label: str_field(value, "label")
            .or_else(|| str_field(value, "name"))
            .unwrap_or_default(),
        model: str_field(value, "model").filter(|m| !m.is_empty()),
        models,
    })
}

pub(crate) fn meta(value: &Value) -> Result<Meta> {
    let user = match value.get("user") {
        Some(Value::Null) | None => None,
        Some(user_value) => Some(user(user_value)?),
    };
    Ok(Meta {
        needs_setup: value
            .get("needsSetup")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        user,
        accounts: value
            .get("accounts")
            .map(|a| list(a, account))
            .transpose()?
            .unwrap_or_default(),
        site_name: str_field(value, "siteName"),
        house: value.get("house").and_then(Value::as_bool).unwrap_or(false),
        unread_notifications: count(value, "unreadNotifications").unwrap_or(0),
    })
}

pub(crate) fn project(value: &Value) -> Result<Project> {
    Ok(Project {
        id: required(value, "id", "a project")?,
        name: string(value, "name"),
        description: string(value, "description"),
        color: string(value, "color"),
        updated_at: int(value, "updated_at"),
        conversation_count: count(value, "conversationCount").unwrap_or(0),
    })
}

pub(crate) fn conversation(value: &Value) -> Result<Conversation> {
    Ok(Conversation {
        id: required(value, "id", "a conversation")?,
        project_id: string(value, "project_id"),
        title: string(value, "title"),
        created_at: int(value, "created_at"),
        updated_at: int(value, "updated_at"),
        turn_count: count(value, "turnCount"),
        last_prompt: str_field(value, "lastPrompt"),
    })
}

pub(crate) fn search_hit(value: &Value) -> Result<SearchHit> {
    Ok(SearchHit {
        conversation_id: required(value, "id", "a search result")?,
        title: string(value, "title"),
        project_id: string(value, "project_id"),
        project_name: string(value, "projectName"),
        color: string(value, "color"),
        updated_at: int(value, "updated_at"),
    })
}

pub(crate) fn projects(value: &Value) -> Result<Vec<Project>> {
    list(value, project)
}

pub(crate) fn conversations(value: &Value) -> Result<Vec<Conversation>> {
    list(value, conversation)
}

pub(crate) fn search_hits(value: &Value) -> Result<Vec<SearchHit>> {
    list(value, search_hit)
}
