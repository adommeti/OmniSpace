use serde::{Deserialize, Serialize};

use super::NodeId;

/// Filesystem object classification stored as a small integer in SQLite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[repr(u8)]
pub enum ObjectType {
    File = 0,
    Directory = 1,
    /// Reparse point (symlink, junction, mount point, ...) not traversed by default.
    ReparsePoint = 2,
    Other = 3,
}

impl ObjectType {
    pub fn from_db(value: i64) -> Self {
        match value {
            0 => ObjectType::File,
            1 => ObjectType::Directory,
            2 => ObjectType::ReparsePoint,
            _ => ObjectType::Other,
        }
    }

    pub fn to_db(self) -> i64 {
        self as i64
    }
}

/// One enumerated filesystem object emitted by a `Scanner`.
///
/// `allocated_size` is optional by design: not every target/API combination
/// yields equivalent semantics and the UI must show "Unavailable" rather than
/// substitute logical size (ARCHITECTURE.md §13).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileRecord {
    pub node_id: NodeId,
    pub parent_id: Option<NodeId>,
    /// Distance from the scan root (root = 0). Supplied by the scanner so
    /// directory rollups can run bottom-up in SQL without recursion.
    pub depth: u32,
    pub name: String,
    pub display_path: String,
    pub object_type: ObjectType,
    pub logical_size: u64,
    pub allocated_size: Option<u64>,
    /// Unix milliseconds.
    pub created_at: Option<i64>,
    /// Unix milliseconds.
    pub modified_at: Option<i64>,
    /// Raw Win32 file attribute bits where available.
    pub attributes: Option<u32>,
    pub reparse_tag: Option<u32>,
    pub owner_sid: Option<String>,
    /// Volume-scoped identity (e.g. NTFS file id) used for hard-link/cycle detection.
    pub file_identity: Option<Vec<u8>>,
    pub hard_link_count: Option<u32>,
}

/// An error encountered during scanning. Errors are preserved, never dropped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanErrorRecord {
    pub node_id: Option<NodeId>,
    pub path: String,
    pub phase: String,
    pub os_code: Option<i32>,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_type_round_trips_through_db_integer() {
        for ty in [
            ObjectType::File,
            ObjectType::Directory,
            ObjectType::ReparsePoint,
            ObjectType::Other,
        ] {
            assert_eq!(ObjectType::from_db(ty.to_db()), ty);
        }
        assert_eq!(ObjectType::from_db(99), ObjectType::Other);
    }
}
