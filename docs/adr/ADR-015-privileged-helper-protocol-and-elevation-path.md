# ADR-015: The privileged helper protocol, its verb set, and what elevation is not

- Status: accepted (Windows validation pending)
- Date: 2026-08-17
- Phase: 14 (administrator/elevation path)

## Context

Every phase so far has run as one non-elevated process. That is why
`scan_errors` exists: `src/scan/windows/enumerate.rs:261` records a denied
directory and continues, and `ErrorCategory::for_os_code` (`src/error.rs:50`)
already maps Win32 `5` to `Permission`. The index therefore knows exactly which
paths the current token could not read — it just has no way to go back and read
them.

ARCHITECTURE.md §11 has specified the answer since before the code existed: the
default process stays non-elevated, an explicit elevated task request goes to a
separate privileged helper, and that helper offers a "restricted scan/operation
contract" over authenticated local IPC with a version handshake, allowlisted
operations, path and operation-type validation, no API keys, and canonical UNC
for network paths. It states the prohibition twice — "do not create a general
privileged command runner" — and SECURITY_AND_PRIVACY.md §2 repeats it as "do
not expose a generic privileged shell". SECURITY_AND_PRIVACY.md §1 already
counts the privileged Windows helper as trust boundary 4, and §14 already names
the test: "elevation helper receives unsupported operation". PRD §11 adds
"elevation only for explicitly requested privileged scan/operation scopes" and
"all paths validated and represented as opaque filesystem inputs rather than
interpolated command strings". CLAUDE.md invariants 7 and 8 restate the same two
rules as absolutes.

So the shape was never in question. Four things were, and this ADR settles them:
which Windows mechanism actually elevates, which side owns the IPC object, what
the wire protocol accepts and — the decision that reorganised the phase — which
verbs may exist at all in a build that is not code-signed.

The framing that governs the rest of this document: Microsoft does not treat
same-desktop elevation as a security boundary, and UAC bypasses do not meet MSRC
servicing criteria. A local attacker already executing as the user can, in the
general case, reach high integrity whenever an elevated process exists in the
session. Elevation here therefore buys **consent, scope and auditability** — the
user sees a prompt, the prompt is tied to one folder and one class of work, and
the journal records what happened. It does not buy defence against local
malware, and no decision below should be read as claiming otherwise.

## Decisions

1. **Elevation is a per-task child process launched with `ShellExecuteEx` and
   the `runas` verb, which exits when its task completes.** The alternatives were
   weighed and rejected. A long-lived elevated helper contradicts ARCHITECTURE
   §11's "helper exits when task/session is complete" and, worse, decouples
   consent from action: one prompt would authorise every later operation in the
   session, leaving a standing privilege oracle in the logon session. A Windows
   service needs an administrative installer, runs when the app does not, and
   removes the per-action prompt that is the entire point. The COM elevation
   moniker requires an `HKLM` CLSID registration with `Elevation\Enabled = 1`,
   so it needs the same installer plus COM plumbing, and needs a signed
   component to display a publisher at all. `ShellExecuteEx` needs no install
   step, bounds the helper's lifetime naturally, and produces exactly one UAC
   prompt per privileged action. The launch passes `SEE_MASK_NOCLOSEPROCESS` so
   the app keeps `hProcess`; user cancellation arrives as `ERROR_CANCELLED`
   (1223) and is a normal outcome, not an error.

2. **The helper is a separate crate whose dependency graph cannot reach the
   provider, the secret store, or the AI module.** `src-tauri/Cargo.toml` becomes
   a workspace root with one member, `src-tauri/helper/`. The helper depends on
   `serde`, `serde_json` and — on Windows only — `windows`. It does not depend on
   `omnispace_lib`, and therefore cannot depend on `tauri`, `reqwest`,
   `keyring-core`, or `rusqlite`. ARCHITECTURE §11's "never pass API keys to
   helper" and requirement 5 of this phase ("keep AI/provider/secrets out of
   helper") become properties of the build rather than review conventions: there
   is no `use` that could reach a secret, because the crate is not linked against
   anything that holds one. This mirrors ADR-014 decision 2, where the AI tool
   context was narrowed to three read handles so the mutation executor was
   unreachable by type. The dependency direction is one-way and asserted:
   `omnispace_lib` may use the helper crate's protocol types; the helper crate
   may never name `omnispace_lib`.

3. **The helper is the named-pipe server; the app is the client.** This is the
   one decision most likely to be got backwards, so the reasoning is recorded in
   full. Creating the pipe is the security-sensitive act — the creator sets the
   DACL and owns the object — and it belongs on the high-integrity side. If the
   app were the server, an elevated helper would be taking commands from an
   object created at medium integrity, and a squatter that won the race would be
   feeding requests to an administrator process: direct escalation. With the
   helper as server, a squatter instead causes the helper's `CreateNamedPipeW` to
   fail with `FILE_FLAG_FIRST_PIPE_INSTANCE` and abort — the failure mode is
   denial of service, not privilege escalation. It also keeps impersonation
   pointed the safe way: a pipe server can impersonate its client, and here the
   client is the _less_ privileged side.

   The server flags are `PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE |
FILE_FLAG_OVERLAPPED` with `PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE |
PIPE_REJECT_REMOTE_CLIENTS` and `nMaxInstances = 1`. The name carries 128 bits
   of CSPRNG output; it travels on the helper's command line and is therefore
   _not_ treated as a secret — unguessability only defends against an attacker
   who cannot read command lines, and the DACL plus `FIRST_PIPE_INSTANCE` defend
   against one who can.

   Two details in the security descriptor are recorded because getting either
   wrong produces a pipe that works perfectly and is wrong. First, the DACL
   grants the user SID the exact mask `0x00100183` and **not**
   `FILE_GENERIC_WRITE`: `FILE_APPEND_DATA` and `FILE_CREATE_PIPE_INSTANCE` are
   the same bit (`0x0004`), so granting generic write would let any same-user
   medium-integrity process create a second instance of the pipe. Second, an
   object created by a high-integrity process is labelled High, and the default
   `NO_WRITE_UP` mandatory policy would deny a medium-integrity client's writes
   _regardless of the DACL_, so an explicit medium mandatory label
   (`S:(ML;;NW;;;ME)`) is required. Omitting it yields a helper that works only
   where UAC is off.

   The client opens with `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`,
   because `SecurityImpersonation` is the default when no SQOS flags are given —
   connecting to a rogue server without these flags would hand it a usable
   impersonation token for the user.

   **Addendum (issue #27, closing the app-side gap this ADR left open).** The
   decisions above describe the server; for a full phase cycle the app never
   actually implemented the client, so an elevated scan enumerated real data on
   the helper's side and reported zero entries back. The client transport
   (`Transport`, `Conversation`, the breadth-first walk, and — the one
   Windows-specific piece — `client::pipe`, which opens the pipe with the SQOS
   flags above and performs decision 4's `GetNamedPipeServerProcessId`
   assertion) lives in `omnispace_helper::client`, in the **helper** crate,
   beside the server it talks to, rather than in the app crate the client
   conceptually belongs to. This is a deliberate exception to decision 2's
   dependency direction, made for the reason ADR-011 exists: the app crate
   cannot be cross-compiled to `x86_64-pc-windows-msvc` on the maintainers'
   macOS machines (`libsqlite3-sys` needs an MSVC C toolchain, and
   `tauri-build` compiles the Windows icon resource before type-checking
   anything), so `cfg(windows)` code placed there is compiled for the first
   time by the Windows CI job, roughly twenty minutes per attempt. The helper
   crate depends on nothing but `serde`, `serde_json` and — Windows-only —
   `windows`, so it cross-compiles cleanly, and
   `cargo clippy -p omnispace-helper --target x86_64-pc-windows-msvc
--all-targets -- -D warnings` type-checks every Win32 signature in
   `client::pipe` — the PID assertion included — on a developer's own machine,
   in seconds, before anything is pushed. The dependency direction from
   decision 2 is unchanged: the app crate calls into the helper crate's public
   `client` API (`enumerate_over_pipe`, `ServerProcess`, `CancelSignal`), and
   the helper crate still never names `omnispace_lib`. What actually reaches
   the app crate is deliberately kept small and boring — constructing a
   `ServerProcess` from the handle `ShellExecuteEx` already returned, building
   a `CancelSignal`, and mapping the `Result` `enumerate_over_pipe` hands
   back — because that is the one piece of this feature the Windows job
   compiles for the first time.

4. **Both ends authenticate, and the limits of that are stated rather than
   glossed.** The helper checks its client with `GetNamedPipeClientProcessId`,
   then defeats PID reuse by comparing `GetProcessTimes` creation time against a
   value passed on the command line; then session equality via
   `GetNamedPipeClientSessionId`; then user-SID equality by
   `ImpersonateNamedPipeClient` → `OpenThreadToken` → `GetTokenInformation`,
   with `RevertToSelf` in a `Drop` guard so it cannot be skipped on an error
   path. ~~then the peer image path via `QueryFullProcessImageNameW`.~~ That
   fifth step was never built: `Server::authenticate`
   (`src-tauri/helper/src/pipe.rs`) returns `Ok(())` as soon as the user-SID
   check above passes, and the four checks in this paragraph are the whole of
   authentication as it exists today. The struck clause is left visible
   rather than deleted because a reader who remembers "and the image path"
   should be able to land here and see that this ADR described a step before
   it was written, not after. Capturing the image path is real work, not a
   check this design lacks by oversight: it buys nothing on its own, since
   the PID plus creation-time check above already pins the process instance
   uniquely, and a captured value with no consumer is dead code. It becomes
   necessary as part of issue #26's prerequisite 3 (Authenticode signer
   pinning, which needs a resolved image path before it can verify a
   signature) and prerequisite 4 (the audit record), and belongs there, with
   its consumer, rather than here as something already shipped. The app
   checks the helper by asserting `GetNamedPipeServerProcessId` equals
   `GetProcessId(hProcess)` from its own `ShellExecuteEx` call, which is what
   closes the residual squat window.

   What a medium-integrity process **cannot** do is recorded so that nobody
   later designs around a check that does not exist: it cannot open the helper's
   token, so it cannot confirm the helper is actually elevated; it cannot read
   its memory; and it cannot bind the on-disk image to the running image, so any
   signature check is of a file at a different time. The strongest honest claim
   is "I launched this path with `runas`, the call did not return
   `ERROR_CANCELLED`, and the serving PID is the process handle I hold."

5. **The write verbs do not exist in an unsigned build.** This is the phase's "if
   blocked" clause being exercised, and the blocker is precise:
   `src-tauri/tauri.conf.json` carries no signing configuration, no NSIS or WiX
   block, and no machine-wide install location. An unsigned helper in a
   user-writable directory can be overwritten by any code already running as the
   user; the next UAC prompt then obtains the user's consent to run _that_
   payload as administrator, and the prompt shows "Unknown publisher" because
   there is no signature to name one. No IPC hardening addresses this, because
   the substitution happens before the pipe exists.

   The response is structural rather than procedural. The operation enum is
   compiled from the `elevated-writes` Cargo feature, which is **off by
   default**. In a default build the enum has exactly one variant,
   `EnumerateDir`; a `Delete` request does not fail a permission check, it fails
   to deserialise, because the variant is not in the binary. "The unsigned binary
   in a user-writable directory" and "the binary that can delete as
   administrator" are therefore never the same file. Enabling the feature is
   gated on signing and a `%ProgramFiles%` installer existing, which is a
   separate phase.

   Until then the app applies the mitigations that are available without
   signing: the helper must sit in the app's own directory, the app refuses to
   launch it from `%TEMP%`, `%LOCALAPPDATA%`, `Downloads`, a removable volume or
   a network path, and the UI says the build is unsigned and the prompt will show
   an unknown publisher.

6. **Authority is bounded at launch, not by the protocol.** Each invocation is
   fixed to one root and one operation class on the command line — before the
   pipe exists, and therefore before any attacker-influenced byte is read. One
   elevation is one root, one prompt the user can actually read, and one scope
   the journal can record. A second root needs a second prompt. No protocol
   frame can widen the root, change the verb set, or alter validation policy.

7. **Paths are validated by interrogating handles, never by inspecting
   strings.** "Validate the string, then open it" is wrong because the
   string-to-object mapping is many-to-one and mutable: `C:\a\b`, `\\?\C:\a\b`,
   `\??\C:\a\b`, `\\?\GLOBALROOT\Device\HarddiskVolume3\a\b`, `C:\a\PROGRA~1\b`
   and `C:\a\b::$DATA` can all reach the same or a substituted object, and any
   component can become a junction between the check and the open. This is the
   shape of the known arbitrary-delete-as-SYSTEM bugs, and it is not fixable in
   a string checker.

   So the helper pins its root once at startup with `FILE_FLAG_BACKUP_SEMANTICS
| FILE_FLAG_OPEN_REPARSE_POINT`, canonicalises it with
   `GetFinalPathNameByHandleW(FILE_NAME_NORMALIZED | VOLUME_NAME_GUID)` and
   records `FILE_ID_INFO`. The volume-GUID form is required rather than
   preferred: drive letters are per-logon-session symbolic links, so the DOS
   device map the elevated token sees is not the one the user sees.
   `FILE_NAME_NORMALIZED` is also what collapses 8.3 short names, which no
   hand-rolled normaliser does reliably. Each request repeats the open-then-ask
   pattern, refuses reparse points, and tests containment at `\` component
   boundaries — a raw prefix test would let `C:\Users\bobEVIL` pass a
   `C:\Users\bob` root — with volume-serial equality alongside.

   A syntactic reject list runs first, before any open: device namespaces
   (`\\.\`, `\??\`, `\Device\`, `GLOBALROOT`), any colon past the drive position
   (alternate data streams), reserved DOS names, `..`, trailing dots or spaces,
   embedded NUL, and — deliberately — a caller-supplied `\\?\` prefix, since the
   helper applies that itself after its own normalisation.

8. **`Recycle` is never an elevated verb, and elevation never becomes a
   fallback.** `IFileOperation` takes an `IShellItem` built by
   `SHCreateItemFromParsingName`, which re-parses a string and reintroduces
   precisely the TOCTOU that decision 7 eliminates. Recycling into a protected
   location's `$Recycle.Bin` is also semantically odd. So recycle stays an
   unelevated-only verb; where a target needs administrator rights the UI offers
   permanent deletion as a separate explicit choice. This is the same rule
   ADR-010 decision 2 already applies in the other direction — a refused recycle
   never silently becomes a delete — and it keeps a verb out of the helper
   entirely.

9. **The elevated path reaches file operations as a third `FileMutator`, not as
   a bypass.** `FileMutator` (`src/operations/fsops.rs:22`) is already a closed
   five-verb trait with, in its own words, "no 'run this' and no generic escape
   hatch", and `OperationManager::with_mutator` (`src/operations/service.rs:108`)
   already exists to inject one. An elevated mutator that forwards those verbs
   inherits the allowlist ARCHITECTURE §11 asks for at no cost, and every
   invariant above it — preview-before-execute, revalidation, the journal,
   `MAX_ACTIVE_OPERATIONS = 1` — continues to hold unchanged. `ArchiveBuilder`
   writes outside the trait, so ZIP creation is explicitly not elevatable.

10. **The wire protocol rejects rather than negotiates.** Frames are
    length-prefixed (`u32` length, `u8` type, payload) with a 64 KiB ceiling, and
    the length is checked before anything is allocated. Payloads are JSON with
    `#[serde(deny_unknown_fields)]` and an internally tagged, closed operation
    enum: an unknown field or unknown tag is an error, never an ignored value.
    The protocol version must match a single compiled-in constant exactly —
    there is no range, no "highest common version" and no capability bitmap,
    because negotiation is downgrade surface and the app and helper ship as one
    unit. Request IDs are monotonic, exactly one request may be in flight, and a
    violation closes the pipe and exits with a distinct code. Destinations are
    expressed as a validated directory reference plus a name, never a free-form
    path — that single choice is what stops `Move` and `Copy` from being an
    arbitrary-write primitive. There are no wildcards, no recursion flags (the
    app walks and issues one request per item), no follow-symlink flags, no
    streaming or compression, and no field anywhere in the schema that could
    carry a key, token or provider setting.

11. **Everything that is not a Win32 call is platform-neutral and tested on
    macOS.** The frame codec, the serde schema, version negotiation, the protocol
    state machine, the syntactic path policy, the containment comparison, verb
    allowlisting and every refusal path are pure functions over bytes and
    strings, with no `#[cfg(windows)]` in them; if a policy function needs a
    `cfg`, the abstraction is in the wrong place. The path lexer works over
    `&str`/`&[u16]` and deliberately does **not** use `std::path::Path`, which
    has POSIX semantics on the development platform and would silently mislead
    every test. The Win32 surface sits behind one narrow trait with a real
    implementation on Windows and an in-memory fake elsewhere.

## Consequences

- The repository gains a Cargo workspace. `cargo` invocations that should cover
  the helper need `--workspace`, and CI is updated accordingly. This is the
  first multi-crate structure in the project and it exists for one reason: to
  make decision 2 a build property instead of a convention.
- A default build ships an elevation path that can read but cannot write. That
  is a deliberate shortfall against requirement 2(b) of the phase brief, taken
  under the brief's own "do not weaken the boundary just to complete the phase"
  clause. The write verbs are implemented and tested behind `elevated-writes`;
  what is missing is the signing and installer work that would make enabling
  them safe, and that is now the gating item rather than an unexamined risk.
- Because authority is fixed per launch, scanning two protected roots means two
  UAC prompts. Batching them into one elevation would be more convenient and
  would break the property that a prompt describes what it authorises.
- No recursion flag means deleting a protected tree is many requests rather than
  one. That is chatty by design: it is the difference between deleting one wrong
  file and deleting one wrong tree.
- The app cannot prove the helper is elevated, only that it launched it and is
  talking to that process. Any future feature that wants a stronger claim needs
  code signing first; it cannot be obtained by adding checks on the app side.
- Elevation is not, and must not become, reachable from the AI module. The tool
  registry already rejects names containing `elevate` and `admin`
  (`src/ai/tools/mod.rs`), and the AI context still holds only read handles
  (ADR-014 decision 2). Adding an elevation capability to AI would require a new
  ADR and a change to the security invariants, exactly as ADR-001 says.
- Issue #18 (volume probing can hang on a stale mapped drive) is adjacent to
  decision 7's UNC handling but is not fixed here.

## Windows validation required

Almost all of this phase's _behaviour_ is Windows-only, and per ADR-011 the
Windows CI job is the only place `#[cfg(windows)]` code compiles at all. Nothing
below may be claimed as working until that job is green, and some of it cannot
be claimed even then.

The Windows job must prove: that `FILE_FLAG_FIRST_PIPE_INSTANCE` genuinely fails
when the name is taken; that the DACL is right, by connecting and then asserting
a second `CreateNamedPipeW` from the same token returns `ERROR_ACCESS_DENIED`
— the `FILE_APPEND_DATA`/`FILE_CREATE_PIPE_INSTANCE` bit collision produces a
pipe that otherwise works flawlessly with a hole in it; that the medium
mandatory label is present, since omitting it passes every macOS test and fails
only on a real user's machine; that `GetFinalPathNameByHandleW` resolves through
a junction when `FILE_FLAG_OPEN_REPARSE_POINT` is absent and returns the link
when it is present; and that the identification-level token from
`ImpersonateNamedPipeClient` cannot open a securable object.

Two things CI cannot establish and which are therefore manual-test items, stated
here rather than left to be discovered. The UAC prompt itself cannot be driven
headlessly, so CI exercises the protocol and authentication with both sides at
medium integrity and never actually elevates. And the linked-token logon-SID
comparison only exists under a split-token administrator account with UAC
enabled; a runner that is a plain administrator with UAC off would pass tests
that fail for real users, so the runner's UAC configuration is part of the
fixture and is asserted at test start rather than assumed. The manual items
are scripted in `docs/manual-tests/uac-elevation.md`; the runner fixture is
asserted by `helper/tests/uac_fixture.rs`, gated on
`OMNISPACE_ASSERT_SPLIT_TOKEN_RUNNER` (see
`.github/runner-setup/README.md`), and stays a SKIP until the Windows runner
is that fixture.

Mapped-drive divergence between linked tokens needs a real share and a real
split-token session, and 8.3 short-name normalisation needs a volume with 8.3
enabled — disabled by default on non-system volumes in current Windows. Both are
coverage gaps, recorded as gaps rather than papered over.

`helper/tests/pipe_client.rs` (issue #27) joins this list: it spawns the real
`omnispace-helper` binary directly (never through `ShellExecuteEx`/`runas` —
elevation itself is still never exercised in CI) and drives the real client
against it over a real named pipe — the full handshake and enumeration, THE
PID ASSERTION both ways (the process the app launched is accepted; a distinct
process claiming to be it is refused before a `Hello` is ever sent), both
routes into a protocol mismatch, a directory that vanishes mid-session,
cancelling a blocked read, and a clean shutdown with no requests sent. Like
`client::pipe` itself, the file is cross-compiled and clippy-clean on macOS;
the Windows job is its first _execution_, not its first compile, and there is
no SKIP path for it — unlike the split-token fixture above, both ends here run
at whatever integrity the test process itself has, so nothing in it depends on
being elevated.
