//! Records shared by the file-operation service, its journal and the UI
//! (ARCHITECTURE.md §16, PRD FR-900).
//!
//! Nothing here executes anything. The types exist so a plan, its preview and
//! its journal entry all describe the same operation in the same words.

use serde::{Deserialize, Serialize};

/// What a plan does to every item in it.
///
/// Internally tagged so the frontend gets a discriminated union and a new
/// variant cannot be mistaken for an existing one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum OperationKind {
    Copy {
        destination: String,
    },
    Move {
        destination: String,
    },
    /// Single item only; the plan is rejected otherwise.
    Rename {
        new_name: String,
    },
    /// Create a ZIP. Originals are never removed (ARCHITECTURE.md §17).
    ArchiveZip {
        destination: String,
    },
    /// Windows Recycle Bin. Refused, never downgraded, where unsupported.
    Recycle,
    Quarantine {
        quarantine_root: String,
    },
    PermanentDelete,
}

impl OperationKind {
    /// Stable discriminator for the journal and for log lines.
    pub fn tag(&self) -> &'static str {
        match self {
            OperationKind::Copy { .. } => "copy",
            OperationKind::Move { .. } => "move",
            OperationKind::Rename { .. } => "rename",
            OperationKind::ArchiveZip { .. } => "archiveZip",
            OperationKind::Recycle => "recycle",
            OperationKind::Quarantine { .. } => "quarantine",
            OperationKind::PermanentDelete => "permanentDelete",
        }
    }

    /// The operation removes the source object from where the user left it.
    /// Drives revalidation strictness and the confirmation the UI demands.
    pub fn removes_originals(&self) -> bool {
        matches!(
            self,
            OperationKind::Move { .. }
                | OperationKind::Recycle
                | OperationKind::Quarantine { .. }
                | OperationKind::PermanentDelete
        )
    }

    /// Irreversible by any affordance OmniSpace offers.
    pub fn is_permanent_delete(&self) -> bool {
        matches!(self, OperationKind::PermanentDelete)
    }

    /// Destination directory or file the plan writes into, when it has one.
    pub fn destination(&self) -> Option<&str> {
        match self {
            OperationKind::Copy { destination }
            | OperationKind::Move { destination }
            | OperationKind::ArchiveZip { destination } => Some(destination),
            OperationKind::Quarantine { quarantine_root } => Some(quarantine_root),
            OperationKind::Rename { .. }
            | OperationKind::Recycle
            | OperationKind::PermanentDelete => None,
        }
    }
}

/// What to do when the destination name is already taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CollisionPolicy {
    /// Leave both files alone and report the item as skipped.
    #[default]
    Skip,
    /// Write next to it under a suffixed name.
    KeepBoth,
    /// Replace the existing object. Never chosen for the user.
    Overwrite,
}

/// Lifecycle of one operation. Terminal states are final; an operation is
/// never re-run under the same id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OperationState {
    /// Previewed and confirmed-pending; nothing has been touched.
    Ready,
    Running,
    Completed,
    /// Finished, but at least one item was skipped or failed.
    CompletedWithErrors,
    Cancelled,
    /// The batch itself could not run (bad destination, journal failure).
    Failed,
}

impl OperationState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            OperationState::Completed
                | OperationState::CompletedWithErrors
                | OperationState::Cancelled
                | OperationState::Failed
        )
    }
}

/// What happened to one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ItemOutcome {
    /// Not reached yet (cancelled batch, or still queued).
    Pending,
    Succeeded,
    /// Deliberately not touched: the object changed, or a collision was left
    /// alone. Skipping is a result, never a silent omission.
    Skipped,
    Failed,
}

/// Why an item was skipped or failed. Kept separate from the outcome so the UI
/// can explain "not deleted because it changed" without parsing a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ItemIssue {
    /// Gone since the scan indexed it.
    Missing,
    /// Still there, but its size or modification time moved.
    Changed,
    /// Same path, different object: the file identity or the object type
    /// changed under the path.
    Replaced,
    /// Could not be opened or read.
    Inaccessible,
    /// The destination name is taken and the policy said leave it alone.
    Collision,
    /// The operation is not available for this item on this target.
    Unsupported,
    /// The filesystem refused the mutation.
    FailedIo,
    /// A cross-volume move copied the item but could not remove the original,
    /// so both now exist. The copy is kept: it is the user's data.
    CopiedNotRemoved,
    /// The batch was cancelled before this item was reached.
    Cancelled,
}

/// Live counters for one operation. Bytes are logical source bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationProgress {
    pub total_items: u64,
    pub processed_items: u64,
    pub succeeded: u64,
    pub skipped: u64,
    pub failed: u64,
    pub total_bytes: u64,
    pub bytes_done: u64,
}

impl OperationProgress {
    /// The state a finished run lands in, given what its items did.
    pub fn terminal_state(&self, cancelled: bool) -> OperationState {
        if cancelled {
            OperationState::Cancelled
        } else if self.failed > 0 || self.skipped > 0 {
            OperationState::CompletedWithErrors
        } else {
            OperationState::Completed
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn kinds_declare_whether_they_remove_the_original() {
        assert!(!OperationKind::Copy {
            destination: "D:\\out".into()
        }
        .removes_originals());
        assert!(!OperationKind::ArchiveZip {
            destination: "D:\\out.zip".into()
        }
        .removes_originals());
        assert!(OperationKind::Recycle.removes_originals());
        assert!(OperationKind::PermanentDelete.removes_originals());
        assert!(OperationKind::PermanentDelete.is_permanent_delete());
        assert!(!OperationKind::Recycle.is_permanent_delete());
    }

    #[test]
    fn kinds_serialise_as_a_discriminated_union() {
        let json = serde_json::to_value(OperationKind::Quarantine {
            quarantine_root: "\\\\srv\\share".into(),
        })
        .expect("serialises");
        assert_eq!(json["kind"], "quarantine");
        assert_eq!(json["quarantineRoot"], "\\\\srv\\share");
    }

    #[test]
    fn a_skipped_item_keeps_the_batch_out_of_plain_completed() {
        let progress = OperationProgress {
            total_items: 2,
            processed_items: 2,
            succeeded: 1,
            skipped: 1,
            ..OperationProgress::default()
        };
        assert_eq!(
            progress.terminal_state(false),
            OperationState::CompletedWithErrors
        );
        assert_eq!(progress.terminal_state(true), OperationState::Cancelled);

        let clean = OperationProgress {
            total_items: 1,
            processed_items: 1,
            succeeded: 1,
            ..OperationProgress::default()
        };
        assert_eq!(clean.terminal_state(false), OperationState::Completed);
    }
}
