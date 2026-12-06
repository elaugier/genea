//! Application services for `genea`.
//!
//! This crate is the hexagon's inside: it coordinates the domain, storage
//! contracts, media and search. Interfaces (TUI, web, CLI, AI orchestrator,
//! extensions) depend on these services and never talk to `SQLite` directly.

#![forbid(unsafe_code)]

pub mod actor;
pub mod clock;
pub mod commands;
pub mod demo;
pub mod error;
pub mod gedcom;
pub mod gedcom_export;
pub mod json_import;
pub mod service;
pub mod types;
pub mod ui;

pub use actor::Actor;
pub use clock::{Clock, IdGenerator, SequenceIdGenerator, SystemClock, UuidGenerator};
pub use commands::{
    ArchiveEntity, DeletePerson, MediaMetadataChange, NewAssertion, NewEvent, NewMedia, NewPerson,
    NewRelationship, NewSource, PURGE_CONFIRMATION, ProposedMutation, PurgeEntity, RestoreEntity,
    StagedMedia, UpdateAssertion, UpdateEvent, UpdateMedia, UpdatePerson, UpdateRelationship,
    UpdateSource,
};
pub use error::{AppResult, ApplicationError};
pub use gedcom::{GedcomError, GedcomStats, ImportReport, ParsedGedcom, parse as parse_gedcom};
pub use gedcom_export::{GedcomExport, export as export_gedcom_text};
pub use json_import::{JsonImportReport, JsonImportStats, prepare as prepare_json_import};
pub use service::{Application, ExportBundle, ExportMedia, MediaGarbageReport, sniff_media_type};
pub use types::{
    EventView, PersonDetail, PersonSummary, ProposalView, RelationshipView, SearchHitView,
    SubjectDescription, TimelineEntry, TimelineView, TreeEdge, TreeNode, TreeView,
};
pub use ui::{UiBus, UiEvent};
