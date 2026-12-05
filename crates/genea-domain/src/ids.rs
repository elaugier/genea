//! Stable identifiers.
//!
//! Identifiers are opaque strings. The application generates `UUIDv7` values,
//! but the domain does not prescribe a format beyond "non-empty, stable and
//! serialisable". Importers may therefore preserve identifiers from other
//! systems if they can guarantee stability.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::DomainError;

macro_rules! identifier {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        /// Deserialisation is a trust boundary: it applies the same rules
        /// as [`Self::new`], so an empty or oversized identifier is refused.
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                Self::new(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
            }
        }

        impl $name {
            /// Creates a validated identifier.
            pub fn new(value: impl Into<String>) -> Result<Self, DomainError> {
                let value = value.into();
                if value.trim().is_empty() {
                    return Err(DomainError::validation(concat!(
                        stringify!($name),
                        " must not be empty"
                    )));
                }
                if value.len() > 200 {
                    return Err(DomainError::validation(concat!(
                        stringify!($name),
                        " is longer than 200 bytes"
                    )));
                }
                Ok(Self(value))
            }

            /// Builds an identifier from already validated external data.
            ///
            /// Prefer [`Self::new`] at trust boundaries and when importing.
            #[must_use]
            pub fn from_trusted(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl FromStr for $name {
            type Err = DomainError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::new(s)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }
    };
}

identifier!(
    /// Stable identifier of a person.
    PersonId
);
identifier!(
    /// Stable identifier of an event.
    EventId
);
identifier!(
    /// Stable identifier of a relationship.
    RelationshipId
);
identifier!(
    /// Stable identifier of a source.
    SourceId
);
identifier!(
    /// Stable identifier of an assertion.
    AssertionId
);
identifier!(
    /// Stable identifier of a media object.
    MediaId
);

/// Kinds of entities that can be audited or searched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Person,
    Event,
    Relationship,
    Source,
    Assertion,
    Media,
    Conversation,
    Proposal,
    Extension,
}

impl EntityKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Event => "event",
            Self::Relationship => "relationship",
            Self::Source => "source",
            Self::Assertion => "assertion",
            Self::Media => "media",
            Self::Conversation => "conversation",
            Self::Proposal => "proposal",
            Self::Extension => "extension",
        }
    }
}

impl fmt::Display for EntityKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_reject_empty_values() {
        assert!(PersonId::new("  ").is_err());
        assert!(PersonId::new("p-1").is_ok());
    }

    #[test]
    fn identifiers_round_trip_json() {
        let id = PersonId::new("01JTEST").expect("valid id");
        let json = serde_json::to_string(&id).expect("serialise");
        assert_eq!(json, "\"01JTEST\"");
        assert_eq!(
            serde_json::from_str::<PersonId>(&json).expect("deserialise"),
            id
        );
    }

    #[test]
    fn deserialisation_applies_the_constructor_rules() {
        assert!(serde_json::from_str::<PersonId>(r#""""#).is_err());
        assert!(serde_json::from_str::<PersonId>(&format!("\"{}\"", "x".repeat(300))).is_err());
        assert_eq!(
            serde_json::from_str::<PersonId>(r#""p1""#)
                .expect("id")
                .as_str(),
            "p1"
        );
    }
}
