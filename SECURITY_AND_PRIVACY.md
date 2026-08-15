# OmniSpace AI — Security and Privacy Requirements

## 1. Trust boundaries

1. React/WebView frontend.
2. Tauri command boundary.
3. Rust core.
4. privileged Windows helper.
5. local/SMB filesystem.
6. imported `.omniscan` package.
7. Synthetic API.

Treat each boundary explicitly.

## 2. Least privilege

- Main app starts non-elevated.
- Elevation is explicit and scoped.
- Do not expose a generic privileged shell.
- The privileged helper accepts only versioned allowlisted operations.
- Do not persist admin credentials or SMB passwords.

## 3. Tauri surface

- Use Tauri 2 capabilities and permissions.
- Grant only commands/plugins needed by the main window.
- Avoid broad filesystem plugin access from React.
- Backend performs privileged filesystem work.
- No arbitrary command execution command.
- No raw SQL command.

## 4. AI

Hard V1 invariant:
**AI cannot mutate the filesystem.**

Enforce in architecture, not only prompt text:

- mutation service is not registered as an AI tool;
- AI module does not receive `FileOperationService`;
- tool registry is read-only.

Privacy:

- metadata may include full filenames/paths/owners;
- file bytes never sent;
- duplicate hashes may be sent only if needed for an explicit analytical answer and should normally remain local;
- secrets never sent as prompt/context.

## 5. Synthetic API key

- Store Rust-side in Stronghold/OS-secure storage.
- Frontend gets only status/metadata.
- never write key to logs;
- never include key in exported scan;
- clearing provider config must remove stored secret.

## 6. File operations

Permanent deletion:

- explicit confirmation;
- item summary;
- changed-item revalidation;
- operation journal;
- no silent fallback from recycle/quarantine to permanent delete.

If Recycle Bin or quarantine is unavailable:

- stop;
- tell user;
- require choosing permanent delete separately.

## 7. TOCTOU

Before mutation:

- check path still exists;
- compare identity where available;
- compare size/mtime where appropriate;
- detect replacement;
- reject stale candidate and surface it.

Never assume scan-time object equals operation-time object.

## 8. Import security

`.omniscan` is hostile input.

Requirements:

- allowlist archive filenames;
- reject absolute paths;
- reject `..`;
- cap file count;
- cap uncompressed size;
- defend against compression bombs;
- extract into app-owned temp directory;
- verify manifest structure/version;
- verify checksum;
- open SQLite read-only for validation first;
- verify schema;
- copy atomically to app storage;
- imported DB cannot change app settings or secret store.

## 9. CSV/XLSX security

Prevent formula injection when exporting strings beginning with spreadsheet formula markers where appropriate. Preserve numeric cells as numbers.

## 10. Logging

Allowed:

- error code;
- path when diagnostics policy permits;
- scan ID;
- operation ID;
- timings.

Forbidden:

- API key;
- authorization headers;
- raw AI request with secrets;
- file contents;
- SMB credentials.

Provide a privacy-aware diagnostic export mode.

## 11. Network

- AI HTTPS only except explicit development override.
- Base URL override is allowed but UI warns for non-HTTPS.
- Do not bypass TLS validation.
- SMB access uses current Windows security context; no custom credential vault in V1.

## 12. Dependency security

- lock dependencies;
- run Rust and npm/pnpm audits in CI;
- prefer maintained libraries;
- avoid adding crates/packages for trivial functionality;
- document native/unsafe code usage.

## 13. Unsafe Rust

Default: forbidden.

If Windows FFI requires unsafe:

- isolate in the smallest Windows adapter module;
- document invariants;
- provide safe wrapper;
- add targeted tests;
- no unsafe blocks in domain/query/business modules.

## 14. Threat scenarios to test

- malicious `.omniscan` zip traversal;
- SQLite with malformed schema;
- huge compressed import;
- path containing shell metacharacters;
- UNC path with Unicode;
- symlink/junction cycle;
- file replaced between scan and delete;
- AI user asks model to delete files;
- prompt injection embedded in filename;
- API key accidentally serialized into frontend state;
- elevation helper receives unsupported operation.
