//! Static review of the elevation boundary (ADR-015 decisions 2, 5 and 10;
//! ARCHITECTURE.md §11; SECURITY_AND_PRIVACY.md §14 "elevation helper receives
//! unsupported operation"; phase requirement 5 "keep AI/provider/secrets out of
//! helper").
//!
//! **What is load-bearing and what is only a tripwire.** Two of the assertions
//! below are the real guarantee and the rest are early warning, and the
//! difference matters when one of them fails.
//!
//! Load-bearing:
//!
//! * `the_helper_manifest_names_no_forbidden_dependency` — this *is* phase
//!   requirement 5. The helper cannot leak an API key to a provider because
//!   `reqwest` is not in its dependency graph; it cannot read the credential
//!   store because `keyring-core` is not either; it cannot reach the index
//!   because `rusqlite` is not, and it cannot reach any of them transitively
//!   through `omnispace_lib` because it does not depend on that. There is no
//!   `use` that could name a secret, so "never pass API keys to helper" is a
//!   property of the build rather than a rule a reviewer has to remember
//!   (ADR-015 decision 2). Cargo enforces it; this test only states it, and
//!   states it at the manifest so the failure message says *why*.
//! * `a_default_build_of_the_helper_has_no_privileged_write_verb` — this is
//!   ADR-015 decision 5 as the app actually links it. A `delete` request
//!   against a default build does not fail an authorisation check, it fails to
//!   deserialise, because the variant is not in the binary.
//!
//! Tripwires. The scans of `helper/src/**`, `src/elevation/**` and `src/ai/**`
//! prove only that no file *names* a forbidden symbol. They cannot prove
//! unreachability through a trait object, and a reader should not mistake them
//! for a proof that does. They exist to catch the first step of a future change
//! — the `use` line — long before the type system or the linker would have to.
//!
//! This mirrors `tests/ai_isolation.rs`, which does the same job for ADR-014
//! decision 2's read-only tool context, and the frontend precedent at
//! `src/lib/__tests__/no-frontend-secret-persistence.test.ts` (ADR-013
//! decision 4).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};

use omnispace_helper::protocol::Op;

// ---------------------------------------------------------------------------
// Locations
// ---------------------------------------------------------------------------

fn crate_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn helper_manifest() -> PathBuf {
    crate_root().join("helper/Cargo.toml")
}

fn helper_src_dir() -> PathBuf {
    crate_root().join("helper/src")
}

fn elevation_dir() -> PathBuf {
    crate_root().join("src/elevation")
}

fn ai_dir() -> PathBuf {
    crate_root().join("src/ai")
}

fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).expect("read source dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            found.extend(rust_files(&path));
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            found.push(path);
        }
    }
    found
}

// ---------------------------------------------------------------------------
// Crude source filters
// ---------------------------------------------------------------------------

/// Strip `//` comments so a module's own prose about the thing it must not
/// depend on does not trip the check it describes. Crude on purpose: a `//`
/// inside a string literal loses the rest of that line, which can only make
/// these tests stricter, never laxer.
fn code_only(source: &str) -> String {
    source
        .lines()
        .map(|line| match line.find("//") {
            Some(index) => &line[..index],
            None => line,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// [`code_only`], and then everything from the first `#[cfg(test)]` onwards is
/// dropped.
///
/// This is the one filter here that is deliberately *laxer* rather than
/// stricter, so the reason is recorded rather than left to be rediscovered. The
/// helper's own protocol tests refuse a request that names `cmd.exe` or
/// `powershell` — `protocol.rs::no_request_can_carry_a_command_line` is exactly
/// SECURITY_AND_PRIVACY.md §14's scenario — so those strings appear in the
/// crate as *refusal fixtures*, which is the opposite of a violation. A unit
/// test module is also not linked into the shipped `omnispace-helper.exe`, so
/// an execution primitive that existed only there would not be an execution
/// primitive the elevated process has.
///
/// It relies on `#[cfg(test)]` marking a trailing `mod tests` block, which is
/// the convention every file in this crate follows. A `#[cfg(test)]` item in
/// the middle of a file would hide the rest of that file from this scan; if
/// that ever becomes a real pattern here, this filter needs replacing with a
/// brace-matching one rather than adjusting.
fn shipped_code_only(source: &str) -> String {
    let code = code_only(source);
    match code.find("#[cfg(test)]") {
        Some(index) => code[..index].to_string(),
        None => code,
    }
}

/// Strip `#` comments from a TOML manifest. Same crudeness, same direction: a
/// `#` inside a string value would truncate that line, which can only make the
/// manifest look more innocent than it is — so the dependency-key walk below
/// is the assertion that matters and the whole-file sweep is the backstop.
fn toml_code_only(source: &str) -> String {
    source
        .lines()
        .map(|line| match line.find('#') {
            Some(index) => &line[..index],
            None => line,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------------------
// (a) The helper's manifest names no forbidden dependency
// ---------------------------------------------------------------------------

/// A dependency whose *name contains* any of these has reached something the
/// helper must not be able to touch: `tauri` (the whole app surface and its
/// plugins), `reqwest` (the provider transport, and therefore an API key),
/// `keyring` (the OS credential store, matching `keyring-core` and every
/// platform backing crate) and `rusqlite` (the index).
const FORBIDDEN_DEPENDENCY_SUBSTRINGS: &[&str] = &["tauri", "reqwest", "keyring", "rusqlite"];

/// A dependency *equal* to one of these would be the transitive route to all
/// four at once: the helper linking the application library, or the root
/// package, back into itself. Substring matching cannot be used here because
/// the helper's own package is `omnispace-helper`.
const FORBIDDEN_DEPENDENCY_NAMES: &[&str] = &[
    "omnispace",
    "omnispace-lib",
    "omnispace_lib",
    "omnispace-helper",
];

/// Every `key = ...` under a `[...dependencies]` table, paired with the table
/// it was found in. Handles the two shapes this manifest can take: keys inside
/// `[dependencies]` / `[dev-dependencies]` / `[build-dependencies]` /
/// `[target."...".dependencies]`, and a `[dependencies.name]` sub-table whose
/// header carries the dependency name itself.
fn dependency_names(manifest: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut section = String::new();
    for line in manifest.lines() {
        let trimmed = line.trim();
        if let Some(header) = trimmed.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            section = header.to_string();
            // `[dependencies.serde]` and `[target."cfg(windows)".dependencies.windows]`
            // name the dependency in the header rather than in a key.
            if let Some((_, name)) = header.rsplit_once("dependencies.") {
                found.push((section.clone(), name.trim_matches('"').to_string()));
            }
            continue;
        }
        if !section.ends_with("dependencies") {
            continue;
        }
        let Some((key, _)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim().trim_matches('"');
        if !key.is_empty() {
            found.push((section.clone(), key.to_string()));
        }
    }
    found
}

/// **The load-bearing assertion for phase requirement 5** (ADR-015 decision 2).
///
/// Requirement 5 is "keep AI/provider/secrets out of helper", and it is met by
/// the helper being a separate crate whose dependency graph cannot reach any of
/// them — not by anyone remembering not to write the import. This test reads
/// the manifest, because that is where the property is decided.
#[test]
fn the_helper_manifest_names_no_forbidden_dependency() {
    let raw = fs::read_to_string(helper_manifest()).expect("read helper/Cargo.toml");
    let manifest = toml_code_only(&raw);

    let deps = dependency_names(&manifest);
    assert!(
        deps.len() >= 3,
        "found only {} dependency entries in helper/Cargo.toml — the walker \
         stopped seeing the manifest, so this test is asserting nothing",
        deps.len()
    );
    assert!(
        deps.iter().any(|(_, name)| name == "serde"),
        "expected `serde` among the helper's dependencies; the walker is broken"
    );

    for (section, name) in &deps {
        let normalised = name.to_ascii_lowercase().replace('_', "-");
        for forbidden in FORBIDDEN_DEPENDENCY_SUBSTRINGS {
            assert!(
                !normalised.contains(forbidden),
                "helper/Cargo.toml `[{section}]` depends on `{name}`, which \
                 reaches `{forbidden}`. The helper is a separate crate \
                 precisely so that the provider, the credential store, the \
                 index and Tauri are unreachable from it (ADR-015 decision 2, \
                 ARCHITECTURE.md §11 \"never pass API keys to helper\"). If \
                 this is deliberate it needs a new ADR and a change to the \
                 security invariants, not a change to this test."
            );
        }
        for forbidden in FORBIDDEN_DEPENDENCY_NAMES {
            assert!(
                &normalised != forbidden,
                "helper/Cargo.toml `[{section}]` depends on `{name}`. The \
                 dependency direction is one-way: `omnispace_lib` may use the \
                 helper's protocol types, and the helper may never name \
                 `omnispace_lib` (ADR-015 decision 2). Depending on it here \
                 would pull `tauri`, `reqwest`, `keyring-core` and `rusqlite` \
                 into the elevated process transitively."
            );
        }
    }

    // A path dependency that climbs out of `helper/` is the other way to reach
    // the root crate without naming it, so it is refused on sight.
    for line in manifest.lines() {
        let compact = line.replace(' ', "");
        assert!(
            !compact.contains("path=\".."),
            "helper/Cargo.toml has a path dependency escaping the crate \
             directory: {line}"
        );
    }

    // Backstop: even a form the walker above does not understand — a
    // `[workspace.dependencies]` inheritance, say — would still have to write
    // one of these names somewhere in the file.
    for forbidden in [
        "tauri",
        "reqwest",
        "keyring",
        "rusqlite",
        "omnispace_lib",
        "omnispace-lib",
    ] {
        assert!(
            !manifest.contains(forbidden),
            "helper/Cargo.toml mentions `{forbidden}` outside a comment"
        );
    }
}

// ---------------------------------------------------------------------------
// (b) The dependency direction is one-way
// ---------------------------------------------------------------------------

/// Cargo already makes this impossible while (a) holds — you cannot `use` a
/// crate you do not depend on. This is the tripwire that fires on the `use`
/// line, one edit before someone reaches for the manifest.
#[test]
fn no_helper_source_file_names_the_application_library() {
    let files = rust_files(&helper_src_dir());
    assert!(
        files.len() > 4,
        "found suspiciously few helper source files ({})",
        files.len()
    );

    for path in files {
        let source = fs::read_to_string(&path).expect("read source");
        let code = code_only(&source);
        assert!(
            !code.contains("omnispace_lib"),
            "{} names `omnispace_lib`. The dependency direction is one-way \
             (ADR-015 decision 2): the app may use the helper's protocol \
             types; the helper may never name the app.",
            path.display()
        );
    }
}

// ---------------------------------------------------------------------------
// (c) The helper has no execution primitive
// ---------------------------------------------------------------------------

/// ARCHITECTURE.md §11 states it twice — "do not create a general privileged
/// command runner" — and SECURITY_AND_PRIVACY.md §2 repeats it as "do not
/// expose a generic privileged shell". `protocol::Op` makes it true of the wire
/// schema; this makes it true of the crate, which is the part a schema cannot
/// cover: a helper that spawned a process on its own initiative would satisfy
/// every protocol test in the tree.
///
/// Scanned in the elevated crate only. The *app* legitimately calls
/// `ShellExecuteEx` to launch the helper (ADR-015 decision 1), and that lives
/// in `src/elevation/`, which this test deliberately does not look at.
const EXECUTION_PRIMITIVES: &[&str] = &[
    "Command",
    "std::process::Command",
    "CreateProcess",
    "ShellExecute",
    "WinExec",
    "system(",
    "cmd.exe",
    "powershell",
    "LoadLibrary",
];

#[test]
fn no_helper_source_file_contains_a_process_execution_primitive() {
    let files = rust_files(&helper_src_dir());
    assert!(
        files.len() > 4,
        "found suspiciously few helper source files ({})",
        files.len()
    );

    for path in files {
        let source = fs::read_to_string(&path).expect("read source");
        let code = shipped_code_only(&source);
        let name = path.display();
        for symbol in EXECUTION_PRIMITIVES {
            assert!(
                !code.contains(symbol),
                "{name} names `{symbol}`. The elevated process has no way to \
                 run anything: ARCHITECTURE.md §11 \"do not create a general \
                 privileged command runner\", SECURITY_AND_PRIVACY.md §2 \"do \
                 not expose a generic privileged shell\". The helper is \
                 launched by the app, and never launches anything itself."
            );
        }
    }
}

// ---------------------------------------------------------------------------
// (d) A default build has no privileged write verb
// ---------------------------------------------------------------------------

/// ADR-015 decision 5, asserted from the side that matters: not "the helper
/// crate can be compiled without write verbs", but "the configuration this
/// repository actually links has none".
///
/// There is no `#[cfg]` gate on this test, deliberately. `elevated-writes` is a
/// feature of `omnispace-helper`, not of `omnispace`, so a
/// `#[cfg(not(feature = "elevated-writes"))]` written here would name a feature
/// the root crate does not have: always true, and flagged by `unexpected_cfgs`
/// under `-D warnings`. So the assertion is made against `Op`'s public surface
/// instead. The root crate depends on the helper with default features and
/// nothing in the workspace turns the feature on, which is precisely the
/// property being asserted — if someone enables `elevated-writes` for the app
/// before the signing and installer work exists, this test fails, and that is
/// the intended outcome rather than a bug in the test.
#[test]
fn a_default_build_of_the_helper_has_no_privileged_write_verb() {
    for json in [
        r#"{"kind":"delete","path":"C:\\Windows\\System32\\drivers\\etc\\hosts"}"#,
        r#"{"kind":"rename","path":"C:\\Windows\\x","newName":"y"}"#,
        r#"{"kind":"move","path":"C:\\Windows\\x","destDir":"C:\\Windows","destName":"y"}"#,
        r#"{"kind":"copy","path":"C:\\Windows\\x","destDir":"C:\\Windows","destName":"y"}"#,
    ] {
        assert!(
            serde_json::from_str::<Op>(json).is_err(),
            "the build this app links deserialised a privileged write verb: \
             {json}. An unsigned binary in a user-writable directory must \
             never also be the binary that can delete as administrator \
             (ADR-015 decision 5)."
        );
    }

    let read = serde_json::from_str::<Op>(r#"{"kind":"enumerateDir","path":"C:\\Windows"}"#)
        .expect("`enumerateDir` is the one verb a default build must still accept");
    assert!(
        !read.mutates(),
        "the only verb in a default build reports itself as mutating"
    );
    assert_eq!(read.tag(), "enumerateDir");
}

// ---------------------------------------------------------------------------
// (e) Elevation and AI cannot reach each other
// ---------------------------------------------------------------------------

/// ADR-015's consequences, last-but-one bullet: "Elevation is not, and must not
/// become, reachable from the AI module." The analyst is read-only by type
/// (ADR-014 decision 2); an elevation client in its reach would be a way around
/// that which the tool registry's name filter would not catch.
const AI_SYMBOLS_FORBIDDEN_IN_ELEVATION: &[&str] = &["ai::", "AiService", "analyst"];

const ELEVATION_SYMBOLS_FORBIDDEN_IN_AI: &[&str] = &["elevation", "ElevationClient"];

#[test]
fn no_elevation_source_file_names_the_ai_module() {
    let dir = elevation_dir();
    // `src/elevation/` lands with the rest of phase 14. Until it does there is
    // nothing to scan, and this test reports that honestly rather than passing
    // as though it had checked something. It becomes load-bearing — in the
    // tripwire sense the module docs describe — the moment the module exists.
    if !dir.exists() {
        eprintln!(
            "SKIP: {} does not exist yet; this assertion is inert until the \
             elevation module lands.",
            dir.display()
        );
        return;
    }

    let files = rust_files(&dir);
    assert!(
        !files.is_empty(),
        "{} exists but holds no Rust source",
        dir.display()
    );

    for path in files {
        let source = fs::read_to_string(&path).expect("read source");
        let code = code_only(&source);
        let name = path.display();
        for symbol in AI_SYMBOLS_FORBIDDEN_IN_ELEVATION {
            assert!(
                !code.contains(symbol),
                "{name} references `{symbol}`. Adding an elevation capability \
                 to AI would require a new ADR and a change to the security \
                 invariants (ADR-015 consequences; ADR-001 §3)."
            );
        }
    }
}

#[test]
fn no_ai_source_file_names_the_elevation_module() {
    let files = rust_files(&ai_dir());
    assert!(
        files.len() > 5,
        "found suspiciously few AI source files ({})",
        files.len()
    );

    for path in files {
        let source = fs::read_to_string(&path).expect("read source");
        let code = code_only(&source);
        let name = path.display();
        for symbol in ELEVATION_SYMBOLS_FORBIDDEN_IN_AI {
            assert!(
                !code.contains(symbol),
                "{name} references `{symbol}`. The AI module holds read \
                 handles only (ADR-014 decision 2) and must not acquire a \
                 route to a privileged process (ADR-015 consequences)."
            );
        }
    }
}

// ---------------------------------------------------------------------------
// (f) SECURITY_AND_PRIVACY.md §14: "elevation helper receives unsupported
//     operation"
// ---------------------------------------------------------------------------

/// The named scenario, asserted at the layer where it is actually decided.
///
/// `Op` is internally tagged with `deny_unknown_fields` and closed (ADR-015
/// decision 10), so an unsupported verb is not refused by a check that could be
/// forgotten — there is no variant for the tag to select, and deserialisation
/// fails before the dispatcher is reached. `recycle` is in the list because it
/// is refused at *every* feature combination, including a signed build with
/// `elevated-writes` on: `IFileOperation` re-parses a string and reintroduces
/// the TOCTOU that handle-based validation exists to remove (ADR-015
/// decision 8).
#[test]
fn an_unsupported_operation_is_refused_by_the_protocol() {
    for tag in ["runShell", "exec", "setAcl", "elevate", "recycle"] {
        let json = format!(r#"{{"kind":"{tag}","path":"C:\\Windows"}}"#);
        assert!(
            serde_json::from_str::<Op>(&json).is_err(),
            "`{tag}` deserialised into an operation. The schema is the \
             allowlist (ADR-015 decision 10); an unknown tag is an error, \
             never an ignored value."
        );
    }

    // The same refusal one level up, where the app actually sends it: a
    // well-formed frame carrying an unsupported operation is still refused.
    for json in [
        r#"{"id":1,"op":{"kind":"runShell","command":"cmd"}}"#,
        r#"{"id":1,"op":{"kind":"enumerateDir","path":"C:\\Windows"},"elevate":true}"#,
    ] {
        assert!(
            serde_json::from_str::<omnispace_helper::protocol::Request>(json).is_err(),
            "a request carrying an unsupported operation was accepted: {json}"
        );
    }
}
