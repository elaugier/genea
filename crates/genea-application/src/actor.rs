use serde::{Deserialize, Serialize};

/// Origin of an operation, persisted in the audit log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Actor(String);

impl Actor {
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    #[must_use]
    pub fn user() -> Self {
        Self("user".to_owned())
    }

    #[must_use]
    pub fn ai(provider: &str) -> Self {
        Self(format!("ai:{provider}"))
    }

    #[must_use]
    pub fn extension(id: &str) -> Self {
        Self(format!("extension:{id}"))
    }

    /// Actor recorded when a human approves an AI proposal. Both origins remain
    /// visible in the audit trail.
    #[must_use]
    pub fn approval(proposer: &str, proposal_id: &str) -> Self {
        Self(format!("user-approved:{proposer}:{proposal_id}"))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Actor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
