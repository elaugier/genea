use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::page::{Page, PageRequest};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    Pending,
    /// Claimed by one approver; the mutation is being applied.
    Applying,
    Accepted,
    Rejected,
    Failed,
}

impl ProposalStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Applying => "applying",
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
            Self::Failed => "failed",
        }
    }

    pub fn from_code(code: &str) -> Result<Self> {
        Ok(match code {
            "pending" => Self::Pending,
            "applying" => Self::Applying,
            "accepted" => Self::Accepted,
            "rejected" => Self::Rejected,
            "failed" => Self::Failed,
            other => {
                return Err(crate::error::StorageError::invalid(format!(
                    "unknown proposal status {other}"
                )));
            }
        })
    }
}

/// A proposed change, typically produced by the AI layer, awaiting explicit
/// human confirmation. The payload is application-defined but must be
/// serialisable and reviewable before execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    pub id: String,
    pub conversation_id: Option<String>,
    pub title: String,
    pub rationale: String,
    pub payload: serde_json::Value,
    pub status: ProposalStatus,
    pub actor: String,
    pub created_at: DateTime<Utc>,
    pub decided_at: Option<DateTime<Utc>>,
}

#[async_trait]
pub trait ProposalStore: Send + Sync {
    async fn save_proposal(&self, proposal: &Proposal) -> Result<()>;
    async fn get_proposal(&self, id: &str) -> Result<Option<Proposal>>;
    async fn list_proposals(
        &self,
        status: Option<ProposalStatus>,
        page: PageRequest,
    ) -> Result<Page<Proposal>>;
    /// Compare-and-set transition: succeeds only while the stored status is
    /// still `expected`, and returns `Conflict` otherwise, so two concurrent
    /// decisions cannot both win.
    async fn set_proposal_status(
        &self,
        id: &str,
        expected: ProposalStatus,
        status: ProposalStatus,
        decided_at: DateTime<Utc>,
    ) -> Result<()>;
}
