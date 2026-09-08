# ADR-013: Synthetic provider client and OS-backed secret storage

- Status: accepted
- Date: 2026-08-16
- Phase: 12 (AI provider backend and secure configuration)

## Context

Phase 00 left `src-tauri/src/ai/mod.rs` holding a `ReadOnlyTool` trait, an empty
registry and an `AiConfigurationStatus` DTO nothing constructed, and
`src-tauri/src/security/mod.rs` holding a three-method `SecretStore` trait with
no implementation. There was no HTTP client in the dependency tree that this
crate owned, no credential storage, and the Settings page showed a hard-coded
"Not configured" badge.

The requirements are specific about the guarantee and quiet about the mechanism:
PRD FR-1102 says "a secure Rust-side store such as Tauri Stronghold or
OS-protected equivalent" and "frontend receives only `configured: true/false`";
SECURITY_AND_PRIVACY.md §5 adds "never write key to logs", "never include key in
exported scan", "clearing provider config must remove stored secret"; §11 says
HTTPS only "except explicit development override", with a UI warning for
non-HTTPS. FR-1101 additionally forbids hard-coding model ids that are expected
to rotate.

This phase builds the provider layer only. No tool registry is attached to the
model, so nothing the model can say reaches scan data yet — and by construction
never reaches `operations`.

## Decisions

1. **Endpoints come from the current Synthetic documentation, and the base URL
   stays configurable.** The default is `https://api.synthetic.new/openai/v1`
   with `/models` and `/chat/completions` beneath it, auth via
   `Authorization: Bearer`, streaming as `data:`-framed SSE terminated by
   `data: [DONE]` — all read from the reference bundled in
   Synthetic's published API reference (docs.synthetic.new; a local copy of the
   pages used lives outside version control). The default model is the alias
   `syn:large:text`,
   not a pinned `hf:` id: Synthetic's own "Available Models" page warns that
   pinned names start returning 404 when models rotate out. The four `syn:`
   aliases are shipped as _suggestions_; `/models` discovery supplies the rest,
   cached backend-side for ten minutes and dropped whenever the key or base URL
   changes.

2. **`keyring-core` + the platform store crate, not Tauri Stronghold.**
   Stronghold is a password-encrypted snapshot file: it needs a password from
   somewhere, and the only somewhere in a desktop app with no account system is
   either the user (a second secret to remember for a single API key) or a
   hard-coded/derived constant (which is not protection). The OS credential
   store already solves exactly this problem, per-user, with no extra prompt:
   Windows Credential Manager in production, macOS Keychain on developer
   machines. `keyring` 4.x is a thin shim over `keyring-core` 1.x plus a store
   crate, so the store crates are depended on directly and target-gated
   (`windows-native-keyring-store` on Windows, `apple-native-keyring-store` on
   macOS). Linux pulls in neither, so no build needs D-Bus/secret-service.

3. **Platforms with no supported store refuse rather than degrade.**
   `UnavailableSecretStore` fails every write with `SECRET_STORE_UNAVAILABLE`
   and reports nothing stored, and `AiStatus.secretStorageAvailable` tells the
   UI to say so plainly. Writing the key to a file "just for Linux dev" would
   turn a documented guarantee into a platform-dependent one; a build that
   cannot protect the key does not accept it.

4. **The key has exactly one direction of travel.** `set_ai_api_key` carries it
   in; `AiService` reads it back only inside `credentials()`, immediately before
   a request, wrapped in `SecretString` whose `Debug`/`Display` are redacted.
   No command returns it, no DTO has a field for it, and the catalog DB — plain
   unencrypted SQLite — stores base URL, model and the on/off switch only.
   Three tests enforce this from different angles: `AiStatus` serialisation is
   scanned for the value, every command payload is scanned for it, and a
   source-tree guard (`src/lib/__tests__/no-frontend-secret-persistence.test.ts`)
   fails if any frontend file that touches localStorage/sessionStorage/
   IndexedDB/cookies also mentions key material.

5. **Blocking HTTP on the existing `spawn_blocking` pool.** Every other service
   in this crate is synchronous and commands hop to the blocking pool; a second,
   async-only style for one module would buy nothing. `reqwest`'s blocking
   client gives per-request timeouts (10 s connect, 60 s discovery/non-streamed
   chat, 300 s streamed chat) and a `Read` body, so SSE frames are parsed line by
   line through a `Take` bounded at 256 KiB per line (a hostile host answering
   with a newline-free 200 body is refused as `AI_RESPONSE_TOO_LARGE` instead of
   buffered) and the cancellation flag is checked once per frame — a cancelled
   stream stops at the next chunk instead of at the end of the answer.
   `send()` itself has no abort handle, so it runs on a helper thread and the
   cancel flag is polled every 50 ms while headers are awaited; a body read
   that stalls between frames is ended only by the 300 s stream timeout.

6. **`native-tls`, not the `rustls` default.** reqwest 0.13's default TLS stack
   pulls `ring`/`rustls-platform-verifier`; `ring` needs NASM on Windows MSVC
   targets, and the Windows job is the one CI gate that cannot be reproduced
   locally (ADR-011). `native-tls` is schannel on Windows and Security.framework
   on macOS — no crypto toolchain — and Linux CI already installs `libssl-dev`.

7. **Provider text is untrusted.** Error bodies are read with a 64 KB cap,
   flattened, stripped of control characters and truncated to 300 characters
   before they land in `AppError.details`; assembled answers are capped at 1 MB
   and, upstream of that, each streamed SSE line is capped at 256 KiB before it
   is parsed;
   unparseable SSE frames are skipped rather than treated as fatal. Status codes
   map to stable codes (`AI_UNAUTHORIZED`, `AI_RATE_LIMITED`,
   `AI_PROVIDER_UNAVAILABLE`, `AI_TIMEOUT`, …) with `retryable` set, so the UI
   offers one remediation per class.

8. **Base URLs are validated, not just accepted.** `http://` is allowed (the
   documented development override) and reported as `insecureTransport` so both
   the card and the status badge warn. Non-`http(s)` schemes, embedded
   credentials, and query/fragment components are rejected: all three would be
   concatenated into every request path, and the second is a way to smuggle a
   secret into a field this build promises is not secret.

9. **Tests use the fake provider; the live test is opt-in.** `FakeProvider`
   backs every normal test and `AppState::new` (the headless constructor tests
   use), so `cargo test` opens no socket and never prompts for a keychain.
   `src-tauri/tests/synthetic_live.rs` runs against the real API only when
   `SYNTHETIC_API_KEY` is in the environment, and prints a SKIP line otherwise,
   per TEST_STRATEGY.md.

## Consequences

- The AI key is only as protected as the user's Windows account; that is the
  documented posture (SECURITY_AND_PRIVACY.md §5) and matches how the app reads
  files in the first place.
- Model discovery costs one HTTP round-trip per ten minutes of Settings use,
  and "Test connection" deliberately uses discovery rather than a chat call, so
  testing a key costs no tokens.
- `AiService::chat` exists and streams, but nothing calls it from a command yet:
  the analyst UI, the read-only tool registry and the grounding system prompt
  (PRD FR-1104…FR-1106) are the next phase.

## Windows validation required

Nothing in this phase is `#[cfg(windows)]`, but two things only exist on
Windows: the Credential Manager path through
`windows-native-keyring-store`, and the `native-tls`/schannel build. Both are
compiled and exercised only by the Windows CI job (ADR-011). Treat "the key
round-trips through Credential Manager" as unverified until that job is green.
