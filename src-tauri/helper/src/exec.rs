//! The dispatcher: the one place a request becomes filesystem work
//! (ADR-015 decisions 6 and 7).
//!
//! The order of checks is the security property, so it is stated once here and
//! never varied:
//!
//! 1. syntactic policy on every path in the request ([`crate::policy`]);
//! 2. **open a handle**, and ask the kernel what was opened;
//! 3. refuse reparse points, which are never followed;
//! 4. containment against the pinned root — by canonical name *and* by volume
//!    serial, not by the caller's string;
//! 5. only then, act — and act on the handle, not the path.
//!
//! Steps 1 and 4 look like they could be merged into one string check. They
//! cannot: step 1 sees what the caller sent, step 4 sees what the filesystem
//! resolved, and the entire junction/symlink attack class lives in the gap
//! between the two.

use crate::fs::{PrivilegedFs, Resolved};
use crate::policy;
use crate::protocol::{Op, OpClass, OpResult, RefusalCode, MAX_ENTRIES_PER_RESPONSE};

/// A helper bound to one root and one operation class for its whole life.
#[derive(Debug)]
pub struct Executor<F: PrivilegedFs> {
    fs: F,
    root: Resolved,
    class: OpClass,
}

/// Why the helper could not start at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinError {
    /// The root failed syntactic policy.
    RootRejected(&'static str),
    /// The root could not be opened.
    RootUnavailable(RefusalCode),
    /// The root resolved to something that cannot be a root: a file, a reparse
    /// point, or a location no user should be asked to authorise wholesale.
    RootUnsuitable(&'static str),
}

impl<F: PrivilegedFs> Executor<F> {
    /// Open and pin the root before any request is read.
    ///
    /// A helper that cannot pin its root exits rather than falling back to a
    /// wider scope — there is no "no root means everything" path, by
    /// construction.
    pub fn pin(mut fs: F, root_raw: &str, class: OpClass) -> Result<Self, PinError> {
        let checked = policy::check_path(root_raw).map_err(|r| PinError::RootRejected(r.reason))?;
        let root = fs
            .pin_root(checked.as_str())
            .map_err(PinError::RootUnavailable)?;
        if !root.is_dir {
            return Err(PinError::RootUnsuitable("the root is not a directory"));
        }
        if root.is_reparse {
            return Err(PinError::RootUnsuitable("the root is a reparse point"));
        }
        if policy::is_forbidden_root(&root.canonical.to_ascii_uppercase()) {
            return Err(PinError::RootUnsuitable(
                "this location is never offered as an elevation scope",
            ));
        }
        Ok(Self { fs, root, class })
    }

    pub fn root(&self) -> &Resolved {
        &self.root
    }

    pub fn op_class(&self) -> OpClass {
        self.class
    }

    /// Carry out one already-admitted request.
    ///
    /// Returns an [`OpResult`] rather than an error: a refusal is a normal
    /// answer that the app records against one item, and the session survives
    /// it. Only protocol-level faults end a session, and those are decided in
    /// [`crate::state`] before anything reaches here.
    pub fn run(&self, op: &Op) -> OpResult {
        if op.class() != self.class {
            return refused(
                RefusalCode::WrongOpClass,
                "this helper was not elevated for that kind of work",
            );
        }
        match op {
            Op::EnumerateDir { path } => self.enumerate(path),
            #[cfg(feature = "elevated-writes")]
            Op::Delete { path } => self.delete(path),
            #[cfg(feature = "elevated-writes")]
            Op::Rename { path, new_name } => self.rename(path, new_name),
            #[cfg(feature = "elevated-writes")]
            Op::Move {
                path,
                dest_dir,
                dest_name,
            } => self.transfer(path, dest_dir, dest_name, Transfer::Move),
            #[cfg(feature = "elevated-writes")]
            Op::Copy {
                path,
                dest_dir,
                dest_name,
            } => self.transfer(path, dest_dir, dest_name, Transfer::Copy),
        }
    }

    /// Steps 1 to 4, which every verb runs before it does anything.
    fn admit(&self, raw: &str) -> Result<Resolved, OpResult> {
        let checked = policy::check_path(raw).map_err(|r| refused(r.code, r.reason))?;
        let resolved = self
            .fs
            .resolve(checked.as_str())
            .map_err(|code| refused(code, "the path could not be opened"))?;
        if resolved.is_reparse {
            return Err(refused(
                RefusalCode::ReparsePoint,
                "the target is a reparse point and is never followed",
            ));
        }
        if resolved.volume_serial != self.root.volume_serial {
            return Err(refused(
                RefusalCode::OutsideRoot,
                "the target is on a different volume from the elevated root",
            ));
        }
        if !policy::is_within_root(&self.root.canonical, &resolved.canonical) {
            return Err(refused(
                RefusalCode::OutsideRoot,
                "the target resolved outside the elevated root",
            ));
        }
        Ok(resolved)
    }

    fn enumerate(&self, path: &str) -> OpResult {
        let resolved = match self.admit(path) {
            Ok(resolved) => resolved,
            Err(result) => return result,
        };
        if !resolved.is_dir {
            return refused(RefusalCode::Failed, "the target is not a directory");
        }
        match self.fs.read_dir(&resolved, MAX_ENTRIES_PER_RESPONSE) {
            Ok((entries, truncated)) => OpResult::Entries { entries, truncated },
            Err(code) => refused(code, "the directory could not be read"),
        }
    }

    #[cfg(feature = "elevated-writes")]
    fn delete(&self, path: &str) -> OpResult {
        let resolved = match self.admit(path) {
            Ok(resolved) => resolved,
            Err(result) => return result,
        };
        if resolved.is_same_object(&self.root) {
            return refused(
                RefusalCode::OutsideRoot,
                "the elevated root itself is never a target",
            );
        }
        match self.fs.delete(&resolved) {
            Ok(()) => OpResult::Done,
            Err(code) => refused(code, "the item could not be removed"),
        }
    }

    #[cfg(feature = "elevated-writes")]
    fn rename(&self, path: &str, new_name: &str) -> OpResult {
        if let Err(rejection) = policy::check_bare_name(new_name) {
            return refused(rejection.code, rejection.reason);
        }
        let resolved = match self.admit(path) {
            Ok(resolved) => resolved,
            Err(result) => return result,
        };
        if resolved.is_same_object(&self.root) {
            return refused(
                RefusalCode::OutsideRoot,
                "the elevated root itself is never a target",
            );
        }
        match self.fs.rename(&resolved, new_name) {
            Ok(()) => OpResult::Done,
            Err(code) => refused(code, "the item could not be renamed"),
        }
    }

    #[cfg(feature = "elevated-writes")]
    fn transfer(&self, path: &str, dest_dir: &str, dest_name: &str, how: Transfer) -> OpResult {
        if let Err(rejection) = policy::check_bare_name(dest_name) {
            return refused(rejection.code, rejection.reason);
        }
        let source = match self.admit(path) {
            Ok(resolved) => resolved,
            Err(result) => return result,
        };
        if source.is_same_object(&self.root) {
            return refused(
                RefusalCode::OutsideRoot,
                "the elevated root itself is never a target",
            );
        }
        let destination = match self.admit(dest_dir) {
            Ok(resolved) => resolved,
            Err(result) => return result,
        };
        if !destination.is_dir {
            return refused(RefusalCode::Failed, "the destination is not a directory");
        }
        let outcome = match how {
            Transfer::Move => self.fs.move_into(&source, &destination, dest_name),
            Transfer::Copy => self.fs.copy_into(&source, &destination, dest_name),
        };
        match outcome {
            Ok(()) => OpResult::Done,
            Err(code) => refused(code, "the item could not be transferred"),
        }
    }
}

#[cfg(feature = "elevated-writes")]
#[derive(Debug, Clone, Copy)]
enum Transfer {
    Move,
    Copy,
}

fn refused(code: RefusalCode, message: &str) -> OpResult {
    OpResult::Refused {
        code,
        message: message.into(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::fs::FakeFs;

    const ROOT: &str = r"\\?\Volume{1}\Users\bob";

    fn tree() -> FakeFs {
        FakeFs::new()
            .dir(r"C:\Users\bob", ROOT)
            .with_children(r"C:\Users\bob", &["a.txt", "b.txt"])
            .dir(r"C:\Users\bob\docs", r"\\?\Volume{1}\Users\bob\docs")
            .file(r"C:\Users\bob\a.txt", r"\\?\Volume{1}\Users\bob\a.txt")
            // A junction: the caller's string sits under the root, but the
            // object it opens does not.
            .reparse(r"C:\Users\bob\link", r"\\?\Volume{1}\Windows\System32")
            // A sibling whose name merely extends the root's.
            .dir(r"C:\Users\bobEVIL", r"\\?\Volume{1}\Users\bobEVIL")
            // A path that resolves out of the root without being a reparse
            // point, which is what a already-swapped directory looks like.
            .file(
                r"C:\Users\bob\escape.txt",
                r"\\?\Volume{1}\Windows\evil.dll",
            )
    }

    fn executor() -> Executor<FakeFs> {
        Executor::pin(tree(), r"C:\Users\bob", OpClass::Enumerate).unwrap()
    }

    fn refusal(result: &OpResult) -> RefusalCode {
        match result {
            OpResult::Refused { code, .. } => *code,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_directory_under_the_root_enumerates() {
        let result = executor().run(&Op::EnumerateDir {
            path: r"C:\Users\bob".into(),
        });
        match result {
            OpResult::Entries { entries, truncated } => {
                assert_eq!(entries.len(), 2);
                assert!(!truncated);
            }
            other => panic!("expected entries, got {other:?}"),
        }
    }

    #[test]
    fn a_path_that_fails_syntactic_policy_never_reaches_the_filesystem() {
        for path in [
            r"\\.\PhysicalDrive0",
            r"C:\Users\bob\..\administrator",
            r"C:\Users\bob\file.txt::$DATA",
            r"\\?\C:\Users\bob",
        ] {
            let result = executor().run(&Op::EnumerateDir { path: path.into() });
            assert_eq!(refusal(&result), RefusalCode::PathRejected, "{path}");
        }
    }

    /// The junction case. The caller's string is impeccable; the object is not.
    #[test]
    fn a_reparse_point_is_refused_rather_than_followed() {
        let result = executor().run(&Op::EnumerateDir {
            path: r"C:\Users\bob\link".into(),
        });
        assert_eq!(refusal(&result), RefusalCode::ReparsePoint);
    }

    /// Containment is decided on what the kernel resolved, not on what was
    /// asked for — which is the whole reason step 4 exists after step 2.
    #[test]
    fn a_path_that_resolves_outside_the_root_is_refused() {
        let result = executor().run(&Op::EnumerateDir {
            path: r"C:\Users\bob\escape.txt".into(),
        });
        assert_eq!(refusal(&result), RefusalCode::OutsideRoot);
    }

    #[test]
    fn a_sibling_that_merely_extends_the_root_name_is_refused() {
        let result = executor().run(&Op::EnumerateDir {
            path: r"C:\Users\bobEVIL".into(),
        });
        assert_eq!(refusal(&result), RefusalCode::OutsideRoot);
    }

    #[test]
    fn an_object_on_another_volume_is_refused_even_if_the_name_matches() {
        let fs = tree().on_volume(r"C:\Users\bob\docs", 99);
        let executor = Executor::pin(fs, r"C:\Users\bob", OpClass::Enumerate).unwrap();
        let result = executor.run(&Op::EnumerateDir {
            path: r"C:\Users\bob\docs".into(),
        });
        assert_eq!(refusal(&result), RefusalCode::OutsideRoot);
    }

    #[test]
    fn a_missing_path_is_reported_rather_than_invented() {
        let result = executor().run(&Op::EnumerateDir {
            path: r"C:\Users\bob\nothing-here".into(),
        });
        assert_eq!(refusal(&result), RefusalCode::NotFound);
    }

    #[test]
    fn enumerating_a_file_is_refused() {
        let result = executor().run(&Op::EnumerateDir {
            path: r"C:\Users\bob\a.txt".into(),
        });
        assert_eq!(refusal(&result), RefusalCode::Failed);
    }

    // -- pinning ------------------------------------------------------------

    #[test]
    fn a_root_that_is_a_file_or_a_link_is_refused() {
        assert!(matches!(
            Executor::pin(tree(), r"C:\Users\bob\a.txt", OpClass::Enumerate),
            Err(PinError::RootUnsuitable(_))
        ));
        assert!(matches!(
            Executor::pin(tree(), r"C:\Users\bob\link", OpClass::Enumerate),
            Err(PinError::RootUnsuitable(_))
        ));
    }

    #[test]
    fn a_root_that_fails_policy_is_refused_before_it_is_opened() {
        assert!(matches!(
            Executor::pin(tree(), r"\\.\PhysicalDrive0", OpClass::Enumerate),
            Err(PinError::RootRejected(_))
        ));
    }

    #[test]
    fn a_system_location_is_never_a_root() {
        let fs = FakeFs::new().dir(r"C:\Windows\System32", r"\\?\Volume{1}\Windows\System32");
        assert!(matches!(
            Executor::pin(fs, r"C:\Windows\System32", OpClass::Enumerate),
            Err(PinError::RootUnsuitable(_))
        ));
    }

    #[test]
    fn a_root_that_cannot_be_opened_stops_the_helper() {
        assert!(matches!(
            Executor::pin(tree(), r"C:\Users\nobody", OpClass::Enumerate),
            Err(PinError::RootUnavailable(RefusalCode::NotFound))
        ));
    }

    // -- write verbs --------------------------------------------------------

    #[cfg(feature = "elevated-writes")]
    fn write_executor() -> Executor<FakeFs> {
        Executor::pin(tree(), r"C:\Users\bob", OpClass::Mutate).unwrap()
    }

    #[cfg(feature = "elevated-writes")]
    #[test]
    fn an_enumerate_helper_refuses_a_write_verb() {
        let result = executor().run(&Op::Delete {
            path: r"C:\Users\bob\a.txt".into(),
        });
        assert_eq!(refusal(&result), RefusalCode::WrongOpClass);
    }

    #[cfg(feature = "elevated-writes")]
    #[test]
    fn a_write_verb_inside_the_root_succeeds() {
        assert_eq!(
            write_executor().run(&Op::Delete {
                path: r"C:\Users\bob\a.txt".into()
            }),
            OpResult::Done
        );
    }

    #[cfg(feature = "elevated-writes")]
    #[test]
    fn the_root_itself_is_never_deleted_or_renamed() {
        let executor = write_executor();
        for op in [
            Op::Delete {
                path: r"C:\Users\bob".into(),
            },
            Op::Rename {
                path: r"C:\Users\bob".into(),
                new_name: "gone".into(),
            },
        ] {
            assert_eq!(refusal(&executor.run(&op)), RefusalCode::OutsideRoot);
        }
    }

    /// The same identity refusal for the two verbs that take a destination.
    /// `is_within_root` admits the root by design, so containment alone would
    /// let `move` or `copy` be asked of the pinned directory itself.
    #[cfg(feature = "elevated-writes")]
    #[test]
    fn the_root_itself_is_never_moved_or_copied() {
        let executor = write_executor();
        for op in [
            Op::Move {
                path: r"C:\Users\bob".into(),
                dest_dir: r"C:\Users\bob\docs".into(),
                dest_name: "x".into(),
            },
            Op::Copy {
                path: r"C:\Users\bob".into(),
                dest_dir: r"C:\Users\bob\docs".into(),
                dest_name: "x".into(),
            },
        ] {
            assert_eq!(refusal(&executor.run(&op)), RefusalCode::OutsideRoot);
        }
    }

    /// The root as *destination* is the ordinary case and stays admitted.
    #[cfg(feature = "elevated-writes")]
    #[test]
    fn the_root_is_a_legitimate_destination_directory() {
        let executor = write_executor();
        for op in [
            Op::Move {
                path: r"C:\Users\bob\a.txt".into(),
                dest_dir: r"C:\Users\bob".into(),
                dest_name: "b.txt".into(),
            },
            Op::Copy {
                path: r"C:\Users\bob\a.txt".into(),
                dest_dir: r"C:\Users\bob".into(),
                dest_name: "b.txt".into(),
            },
        ] {
            assert_eq!(executor.run(&op), OpResult::Done);
        }
    }

    /// The destination is a directory plus a name. A name that tries to be a
    /// path is refused before anything is opened — this is what stops `move`
    /// from writing into `System32`.
    #[cfg(feature = "elevated-writes")]
    #[test]
    fn a_destination_name_may_not_be_a_path() {
        let executor = write_executor();
        for name in [
            r"..\..\Windows\System32\evil.dll",
            r"sub\evil.dll",
            "evil.dll:stream",
            "..",
        ] {
            let result = executor.run(&Op::Move {
                path: r"C:\Users\bob\a.txt".into(),
                dest_dir: r"C:\Users\bob\docs".into(),
                dest_name: name.into(),
            });
            assert_eq!(refusal(&result), RefusalCode::PathRejected, "{name}");
        }
    }

    #[cfg(feature = "elevated-writes")]
    #[test]
    fn a_destination_directory_outside_the_root_is_refused() {
        let result = write_executor().run(&Op::Copy {
            path: r"C:\Users\bob\a.txt".into(),
            dest_dir: r"C:\Users\bobEVIL".into(),
            dest_name: "a.txt".into(),
        });
        assert_eq!(refusal(&result), RefusalCode::OutsideRoot);
    }
}
