//! Minimal forward-only migration runner keyed on SQLite `user_version`.

use rusqlite::Connection;

use crate::error::{AppError, AppResult};

/// One schema step. `version` values must be strictly increasing starting at 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Migration {
    pub version: i64,
    pub name: &'static str,
    pub sql: &'static str,
}

/// Read the schema version recorded in the database (0 for a fresh file).
pub fn current_version(conn: &Connection) -> AppResult<i64> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    Ok(version)
}

/// Apply every migration newer than the current version, each in its own
/// transaction, bumping `user_version` on success. Returns the resulting version.
pub fn apply_migrations(conn: &mut Connection, migrations: &[Migration]) -> AppResult<i64> {
    validate_sequence(migrations)?;
    let start = current_version(conn)?;
    let mut version = start;
    for migration in migrations.iter().filter(|m| m.version > start) {
        let tx = conn.transaction()?;
        tx.execute_batch(migration.sql).map_err(|e| {
            AppError::database(
                "MIGRATION_FAILED",
                format!(
                    "Migration {} ({}) failed",
                    migration.version, migration.name
                ),
            )
            .with_details(e.to_string())
        })?;
        tx.pragma_update(None, "user_version", migration.version)?;
        tx.commit()?;
        version = migration.version;
    }
    Ok(version)
}

fn validate_sequence(migrations: &[Migration]) -> AppResult<()> {
    for (index, m) in migrations.iter().enumerate() {
        let expected = index as i64 + 1;
        if m.version != expected {
            return Err(AppError::internal(
                "MIGRATION_SEQUENCE_INVALID",
                format!(
                    "Migration versions must be contiguous from 1; found {} where {} was expected",
                    m.version, expected
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const V1: Migration = Migration {
        version: 1,
        name: "create_items",
        sql: "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL);",
    };
    const V2: Migration = Migration {
        version: 2,
        name: "add_size",
        sql: "ALTER TABLE items ADD COLUMN size INTEGER NOT NULL DEFAULT 0;",
    };

    #[test]
    fn applies_in_order_and_is_idempotent() {
        let mut conn = Connection::open_in_memory().unwrap();
        assert_eq!(current_version(&conn).unwrap(), 0);
        assert_eq!(apply_migrations(&mut conn, &[V1]).unwrap(), 1);
        assert_eq!(apply_migrations(&mut conn, &[V1, V2]).unwrap(), 2);
        // Re-running is a no-op.
        assert_eq!(apply_migrations(&mut conn, &[V1, V2]).unwrap(), 2);
        conn.execute("INSERT INTO items (name, size) VALUES (?1, ?2)", ("a", 3))
            .unwrap();
    }

    #[test]
    fn rejects_non_contiguous_versions() {
        let mut conn = Connection::open_in_memory().unwrap();
        let bad = Migration { version: 3, ..V2 };
        let err = apply_migrations(&mut conn, &[V1, bad]).unwrap_err();
        assert_eq!(err.code, "MIGRATION_SEQUENCE_INVALID");
    }

    #[test]
    fn failed_migration_rolls_back_and_keeps_version() {
        let mut conn = Connection::open_in_memory().unwrap();
        let broken = Migration {
            version: 2,
            name: "broken",
            sql: "CREATE TABLE ok (id INTEGER); THIS IS NOT SQL;",
        };
        let err = apply_migrations(&mut conn, &[V1, broken]).unwrap_err();
        assert_eq!(err.code, "MIGRATION_FAILED");
        assert_eq!(current_version(&conn).unwrap(), 1);
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name = 'ok'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }
}
