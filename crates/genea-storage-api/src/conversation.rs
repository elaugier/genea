use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::page::{Page, PageRequest};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub metadata: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub conversation_id: String,
    pub role: MessageRole,
    pub content: String,
    /// Native tool calls emitted by a model, or tool call metadata.
    #[serde(default)]
    pub tool_calls: serde_json::Value,
    pub tool_call_id: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl Message {
    #[must_use]
    pub fn user(
        id: impl Into<String>,
        conversation_id: impl Into<String>,
        content: impl Into<String>,
        created_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id: id.into(),
            conversation_id: conversation_id.into(),
            role: MessageRole::User,
            content: content.into(),
            tool_calls: serde_json::Value::Null,
            tool_call_id: None,
            created_at,
        }
    }
}

/// Conversation history is separate from genealogical data: losing the
/// history never loses the genealogy.
#[async_trait]
pub trait ConversationStore: Send + Sync {
    async fn create_conversation(&self, conversation: &Conversation) -> Result<()>;
    async fn get_conversation(&self, id: &str) -> Result<Option<Conversation>>;
    async fn list_conversations(&self, page: PageRequest) -> Result<Page<Conversation>>;
    async fn rename_conversation(
        &self,
        id: &str,
        title: &str,
        updated_at: DateTime<Utc>,
    ) -> Result<()>;
    async fn delete_conversation(&self, id: &str) -> Result<()>;
    async fn append_message(&self, message: &Message) -> Result<()>;
    async fn list_messages(
        &self,
        conversation_id: &str,
        page: PageRequest,
    ) -> Result<Page<Message>>;
    async fn all_messages(&self, conversation_id: &str) -> Result<Vec<Message>>;
}
