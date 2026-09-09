//! The OmniSpace privileged helper (ARCHITECTURE.md §11, ADR-015).
//!
//! This crate is deliberately small and deliberately separate. It is not linked
//! against `omnispace_lib`, and therefore not against `tauri`, `reqwest`,
//! `keyring-core` or `rusqlite`. "Never pass API keys to helper" is not a rule
//! anyone has to follow here — there is no type in scope that could hold one
//! (ADR-015 decision 2).
//!
//! What the elevated process may be asked to do is entirely described by
//! [`protocol::Op`], which in a default build has exactly one variant. The
//! write verbs require the `elevated-writes` feature, which stays off until the
//! binary is signed and installed machine-wide (ADR-015 decision 5).
//!
//! Layout:
//!
//! * `args`     — the launch command line, which fixes this process's
//!   authority before the pipe exists (all platforms);
//! * `protocol` — frames, codec, schema, version negotiation (all platforms);
//! * `policy`   — syntactic path rejection and root containment (all platforms);
//! * `state`    — the session state machine (all platforms);
//! * `fs`       — the `PrivilegedFs` seam and an in-memory fake;
//! * `exec`     — the dispatcher: allowlisting, containment, every refusal;
//! * `fixture`  — what kind of account this process runs as (pure
//!   classification everywhere; the token/registry probe is Windows);
//! * `pipe_access` — the one constant naming the access a pipe client is
//!   granted and therefore must request, shared by `pipe` and
//!   `client::pipe` so the two can never drift apart (all platforms);
//! * `pipe`     — named-pipe server, security descriptor, peer auth (Windows);
//! * `winfs`    — handle-based path resolution (Windows);
//! * `client`   — the app's side of the conversation: `Conversation`, the
//!   breadth-first walk and `EntrySink` (all platforms); `client::pipe` is the
//!   one Windows-specific piece (named-pipe connect, the PID assertion,
//!   overlapped I/O) and, per ADR-011, is the whole reason this crate is a
//!   separate workspace member — it cross-compiles and lints on macOS even
//!   though the app crate that calls it does not.
//!
//! Everything except the last two is a pure function over bytes and strings and
//! is tested on the development platform. If a function in `policy` or `state`
//! ever needs a `#[cfg]`, the abstraction is in the wrong place
//! (ADR-015 decision 11).

pub mod args;
pub mod client;
pub mod exec;
pub mod fixture;
pub mod fs;
pub mod pipe_access;
pub mod policy;
pub mod protocol;
pub mod state;

#[cfg(windows)]
pub mod pipe;
#[cfg(windows)]
pub mod winfs;
