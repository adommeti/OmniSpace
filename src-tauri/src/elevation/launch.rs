//! Where the app is willing to launch an elevated helper from, and what it
//! names the pipe when it does.
//!
//! This module is the whole of ADR-015 decision 5's "mitigations that are
//! available without signing". The threat it addresses is precise and is *not*
//! addressed by any amount of IPC hardening: an unsigned helper in a
//! user-writable directory can be overwritten by anything already running as
//! the user, and the next UAC prompt then obtains the user's consent to run
//! *that* payload as administrator. The substitution happens before the pipe
//! exists, so the pipe cannot defend against it. What can be done without a
//! signature is to refuse the directories where such a swap is cheapest, and to
//! insist the helper is the one that shipped beside the app.
//!
//! Two deliberate implementation choices.
//!
//! **No `std::path::Path`.** On the development platform `Path` has POSIX
//! semantics: `\` is an ordinary character, `C:\a\b` is one component, and
//! every test here would pass while asserting nothing. The lexer below works on
//! `&str` and treats `\` and `/` as separators unconditionally, which is what
//! ADR-015 decision 11 requires of anything that is not a Win32 call.
//!
//! **Containment is compared at component boundaries.** A raw prefix test would
//! let `C:\Users\bobEVIL` pass a `C:\Users\bob` base (ADR-015 decision 7). Every
//! comparison here is over split components, case-folded, never over substrings.
//!
//! The Win32 launch itself lives in [`windows`], is the only Windows-specific
//! code in the `elevation` module, and every function above it is a pure
//! function over strings that runs in `cargo test` on macOS.

/// File name of the privileged helper, as built by the `omnispace-helper`
/// binary target in the workspace member crate.
pub const HELPER_FILE_NAME: &str = "omnispace-helper.exe";

/// Every pipe name this build will generate or accept.
pub const PIPE_NAME_PREFIX: &str = "omnispace-helper-";

/// Hex characters of randomness in a pipe name: 32 chars, 128 bits.
const PIPE_NAME_HEX_CHARS: usize = 32;

/// Why a candidate helper path was refused.
///
/// Each variant is a *stated* reason rather than a bool, because the UI has to
/// tell the user why elevation is unavailable and "no" is not an explanation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperPathRefusal {
    /// Empty, relative, or not rooted at a drive.
    NotAbsolute,
    /// Embedded NUL, a trailing dot or space, or a reserved DOS device name —
    /// the syntactic reject list from ADR-015 decision 7.
    MalformedComponent,
    /// `\\.\`, `\??\`, `\Device\`, `GLOBALROOT`, or a caller-supplied `\\?\`.
    DeviceNamespace,
    /// A UNC path. The helper is never launched across a share: the bytes come
    /// from a machine whose administrator is not necessarily this user.
    NetworkPath,
    /// Contains a `.` or `..` component.
    RelativeComponent,
    /// Not in the same directory as the running application binary.
    NotSiblingOfApp,
    /// Under `%TEMP%` / `%TMP%`.
    UnderTemp,
    /// Under `%LOCALAPPDATA%`.
    UnderLocalAppData,
    /// Has a `Downloads` component anywhere in it.
    UnderDownloads,
    /// A component has the shape of a Windows 8.3 short name, so the name we
    /// were given may not be the name the directory bans above compared
    /// against.
    ShortNameComponent,
    /// On a removable, optical or mapped volume.
    RemovableVolume,
}

impl HelperPathRefusal {
    /// Human-readable, safe to show, and specific enough to act on.
    pub fn reason(self) -> &'static str {
        match self {
            Self::NotAbsolute => {
                "The helper path is not an absolute path rooted at a drive letter."
            }
            Self::MalformedComponent => {
                "The helper path contains a component Windows resolves ambiguously (a reserved \
                 device name, a trailing dot or space, or an embedded NUL)."
            }
            Self::DeviceNamespace => {
                "The helper path reaches into the device namespace, where the string-to-object \
                 mapping is not the one the user sees."
            }
            Self::NetworkPath => {
                "The helper is on a network path. OmniSpace will not run a remote binary as \
                 administrator."
            }
            Self::RelativeComponent => {
                "The helper path contains a relative component, so it does not name one fixed \
                 file."
            }
            Self::NotSiblingOfApp => {
                "The helper is not in the application's own directory. An unsigned build will \
                 only elevate the helper that shipped beside it."
            }
            Self::UnderTemp => {
                "The helper is under the temporary directory, which any process running as this \
                 user can overwrite before the UAC prompt is answered."
            }
            Self::UnderLocalAppData => {
                "The helper is under the per-user application data directory, which any process \
                 running as this user can overwrite before the UAC prompt is answered."
            }
            Self::UnderDownloads => {
                "The helper is under a Downloads folder, which is the least trustworthy place a \
                 binary can be run from."
            }
            Self::ShortNameComponent => {
                "The helper path contains an 8.3 short file name, which can stand for a \
                 different, longer directory name than the one it displays."
            }
            Self::RemovableVolume => {
                "The helper is on a removable or mapped volume, whose contents can change between \
                 the check and the launch."
            }
        }
    }
}

/// The directories and volumes this machine considers untrustworthy to launch
/// from, supplied to the checker rather than read inside it.
///
/// Everything here is data, so the policy function stays pure and every rule is
/// table-testable on a platform that has no `%LOCALAPPDATA%` and no drive
/// letters. `non_fixed_drives` in particular is filled from
/// [`crate::locations::volumes::volume_for_letter`], which is the project's
/// existing `GetDriveTypeW` seam — this module adds no new Win32 surface to ask
/// a question that is already answered elsewhere.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchPolicy {
    /// `%TEMP%` and `%TMP%`, in whatever form the environment gave them.
    pub temp_dirs: Vec<String>,
    /// `%LOCALAPPDATA%`.
    pub local_app_data: Vec<String>,
    /// Drive letters that are not fixed disks.
    pub non_fixed_drives: Vec<char>,
}

impl LaunchPolicy {
    /// Read the environment-derived half. Deliberately does not probe volumes:
    /// enumerating drives can block on a stale mapped drive (issue #18), and a
    /// capability probe must not hang. Callers that want the volume rule fill
    /// `non_fixed_drives` for the one drive letter they are about to use.
    pub fn from_env() -> Self {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        Self {
            temp_dirs: ["TEMP", "TMP"].iter().filter_map(|n| var(n)).collect(),
            local_app_data: var("LOCALAPPDATA").into_iter().collect(),
            non_fixed_drives: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Path lexing: `&str` only, `\` and `/` are always separators
// ---------------------------------------------------------------------------

/// Case-folded path components, separators collapsed.
///
/// Full Unicode lowercasing rather than ASCII: directory names come from the
/// user's profile and are not guaranteed ASCII, and folding less than Windows
/// does would make a comparison miss.
fn components(path: &str) -> Vec<String> {
    path.split(['\\', '/'])
        .filter(|c| !c.is_empty())
        .map(|c| c.to_lowercase())
        .collect()
}

/// `base` is a prefix of `path` at component boundaries. An empty `base` is
/// never a match: an unset environment variable must not ban the whole disk.
fn is_under(path: &[String], base: &str) -> bool {
    let base = components(base);
    !base.is_empty() && path.len() > base.len() && path[..base.len()] == base[..]
}

/// The single ASCII drive letter a path is rooted at, if it is rooted at one.
fn drive_letter(path: &str) -> Option<char> {
    let mut chars = path.chars();
    let letter = chars.next()?;
    if chars.next()? != ':' || !letter.is_ascii_alphabetic() {
        return None;
    }
    match chars.next() {
        Some('\\') | Some('/') => Some(letter.to_ascii_lowercase()),
        _ => None,
    }
}

/// Reserved DOS device names. `CON.exe` still resolves to the console device,
/// so the stem is what is compared, not the whole component.
const RESERVED_DOS_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

fn component_is_malformed(component: &str) -> bool {
    if component.contains('\0') || component.ends_with('.') || component.ends_with(' ') {
        return true;
    }
    let stem = component.split('.').next().unwrap_or(component);
    RESERVED_DOS_NAMES.contains(&stem)
}

/// Whether `component` has the shape of a Windows 8.3 "short" file name: a
/// stem of up to 8 characters ending in `~` and one or more digits, optionally
/// followed by an extension (`DOWNLO~1`, `PROGRA~1.EXE`).
///
/// `std::env::current_exe` wraps `GetModuleFileNameW`, which hands back the
/// path exactly as the process was launched rather than its canonical long
/// form. A launch via an old shortcut, a scheduled task, or a script can
/// therefore produce a component like `downlo~1` for a real `Downloads`
/// directory, and that string never equals the literal `downloads` the check
/// above compares against — the location bans go dark without ever failing
/// loudly. Refusing the shape outright is the fail-safe direction: a genuine
/// directory that happens to be named `REPORT~1` gets refused too, which is a
/// far cheaper mistake than a Downloads folder sailing through under a name
/// that never matches.
fn component_has_short_name_shape(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or(component);
    if stem.is_empty() || stem.len() > 8 {
        return false;
    }
    let Some(tilde) = stem.find('~') else {
        return false;
    };
    let digits = &stem[tilde + 1..];
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

// ---------------------------------------------------------------------------
// The policy
// ---------------------------------------------------------------------------

/// Decide whether `helper_path` may be launched with `runas`, given the
/// directory the running application binary lives in.
///
/// The order of the checks decides only which reason a doubly-bad path reports;
/// the location bans run before the sibling rule so that a helper sitting in
/// `%TEMP%` says so, rather than the vaguer "not beside the app".
pub fn check_helper_path(
    app_dir: &str,
    helper_path: &str,
    policy: &LaunchPolicy,
) -> Result<(), HelperPathRefusal> {
    if helper_path.contains('\0') || app_dir.contains('\0') {
        return Err(HelperPathRefusal::MalformedComponent);
    }

    let lowered = helper_path.to_lowercase();
    // `\\?\` is refused even though it is the *correct* prefix to use: the
    // helper applies it itself after its own normalisation, so a caller
    // supplying one is either confused or trying to skip a check
    // (ADR-015 decision 7).
    if lowered.starts_with("\\\\?\\")
        || lowered.starts_with("\\\\.\\")
        || lowered.starts_with("\\??\\")
        || lowered.starts_with("\\device\\")
        || lowered.contains("globalroot")
    {
        return Err(HelperPathRefusal::DeviceNamespace);
    }
    if lowered.starts_with("\\\\") || lowered.starts_with("//") {
        return Err(HelperPathRefusal::NetworkPath);
    }

    let Some(drive) = drive_letter(helper_path) else {
        return Err(HelperPathRefusal::NotAbsolute);
    };
    if drive_letter(app_dir).is_none() {
        return Err(HelperPathRefusal::NotAbsolute);
    }

    let parts = components(helper_path);
    if parts.iter().any(|c| c == "." || c == "..") {
        return Err(HelperPathRefusal::RelativeComponent);
    }
    if parts.iter().any(|c| component_is_malformed(c)) {
        return Err(HelperPathRefusal::MalformedComponent);
    }
    if parts.len() < 2 {
        // A bare `C:\` names a volume, not a file.
        return Err(HelperPathRefusal::NotAbsolute);
    }

    if policy.non_fixed_drives.contains(&drive) {
        return Err(HelperPathRefusal::RemovableVolume);
    }
    for temp in &policy.temp_dirs {
        if is_under(&parts, temp) {
            return Err(HelperPathRefusal::UnderTemp);
        }
    }
    for local in &policy.local_app_data {
        if is_under(&parts, local) {
            return Err(HelperPathRefusal::UnderLocalAppData);
        }
    }
    // By component name rather than by `%USERPROFILE%\Downloads`: a redirected
    // or OneDrive-backed Downloads folder is the same hazard under a different
    // absolute path, and the env-var form would miss it.
    if parts.iter().any(|c| c == "downloads") {
        return Err(HelperPathRefusal::UnderDownloads);
    }
    // The backstop for all three location bans above: an 8.3 short name
    // component means the string we were handed may not be the string those
    // literal comparisons needed to see. See `component_has_short_name_shape`.
    if parts.iter().any(|c| component_has_short_name_shape(c)) {
        return Err(HelperPathRefusal::ShortNameComponent);
    }

    // Sibling, not descendant: `app\bin\helper.exe` is refused too. A
    // subdirectory is one more place an installer or an updater could be
    // talked into writing.
    if parts[..parts.len() - 1] != components(app_dir)[..] {
        return Err(HelperPathRefusal::NotSiblingOfApp);
    }
    Ok(())
}

/// The helper that would sit beside `app_exe`, as a string.
///
/// String concatenation rather than `Path::join` for the reason at the top of
/// this module: on macOS `Path::join` would produce `/`-separated nonsense that
/// the checker above would then have to accept.
pub fn helper_path_beside(app_exe: &str) -> Option<String> {
    let cut = app_exe.rfind(['\\', '/'])?;
    let dir = &app_exe[..cut];
    if dir.is_empty() {
        return None;
    }
    Some(format!("{dir}\\{HELPER_FILE_NAME}"))
}

/// The directory part of `app_exe`.
pub fn parent_dir(app_exe: &str) -> Option<&str> {
    let cut = app_exe.rfind(['\\', '/'])?;
    let dir = &app_exe[..cut];
    (!dir.is_empty()).then_some(dir)
}

// ---------------------------------------------------------------------------
// Pipe names
// ---------------------------------------------------------------------------

/// A fresh pipe name: `omnispace-helper-` followed by 128 bits of CSPRNG
/// output as 32 lowercase hex characters, as ADR-015 decision 3 states.
///
/// The bits are a direct draw from the platform CSPRNG. No security property
/// rests on that: the name travels on the helper's command line and is
/// therefore *not* a secret. Unguessability only defends against an attacker
/// who cannot read command lines; the DACL and `FILE_FLAG_FIRST_PIPE_INSTANCE`
/// on the helper's side defend against one who can. The name's real job is
/// collision avoidance between concurrent launches. The draw is a CSPRNG one
/// so that the ADR's description and the code agree, not because a weaker
/// source would be unsafe.
pub fn new_pipe_name() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).unwrap_or_else(|err| panic!("the OS CSPRNG is unavailable: {err}"));
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{PIPE_NAME_PREFIX}{hex}")
}

/// Whether `name` is one this build would have produced. Used to assert the
/// generator, and to refuse a name that arrived from anywhere else.
pub fn is_valid_pipe_name(name: &str) -> bool {
    let Some(hex) = name.strip_prefix(PIPE_NAME_PREFIX) else {
        return false;
    };
    hex.len() == PIPE_NAME_HEX_CHARS
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Build the helper's command line — the whole of its authority, fixed before
/// the pipe exists (ADR-015 decision 6).
///
/// The shape is not a matter of taste: `omnispace_helper::args` accepts only
/// `--name=value`, requires all six flags, and rejects a repeat, an unknown
/// name and a space-separated value. Keeping the two in one tested function is
/// what stops them drifting, since they are separately compiled artefacts that
/// only meet at runtime on Windows — where neither this machine nor CI can
/// actually run them (ADR-011).
///
/// `caller_pid` and `caller_created` are not diagnostics. They are what lets
/// the helper defeat PID reuse when it authenticates its client: a pid alone
/// names whatever process holds that number now, and the creation time is what
/// pins it to the process that actually launched the helper (ADR-015
/// decision 4).
pub fn helper_command_line(
    pipe_name: &str,
    root: &str,
    op_class: &str,
    caller_pid: u32,
    caller_created: u64,
) -> Result<String, &'static str> {
    let args = helper_arguments(pipe_name, root, op_class, caller_pid, caller_created)?;
    // Only the root can contain a space, and a quote inside it was refused
    // above, so wrapping in `"` is enough — with one exception. The CRT argv
    // rule the helper's `std::env::args()` applies treats an odd run of
    // backslashes before `"` as a literal quote, so a run that ends the
    // value is doubled before the closing quote (`C:\Program Files\` ->
    // `"C:\Program Files\\"`). Interior backslashes need nothing.
    Ok(args
        .iter()
        .map(|arg| match arg.split_once('=') {
            Some((name, value)) if value.contains(' ') => {
                let trailing = value.len() - value.trim_end_matches('\\').len();
                format!("{name}=\"{value}{}\"", "\\".repeat(trailing))
            }
            _ => arg.clone(),
        })
        .collect::<Vec<_>>()
        .join(" "))
}

/// The same six flags as `argv` rather than as one string.
///
/// This is the form `omnispace_helper::args::LaunchArgs::parse` consumes, which
/// is what lets the drift between the two crates be tested here rather than
/// discovered on a user's machine.
pub fn helper_arguments(
    pipe_name: &str,
    root: &str,
    op_class: &str,
    caller_pid: u32,
    caller_created: u64,
) -> Result<Vec<String>, &'static str> {
    if !is_valid_pipe_name(pipe_name) {
        return Err("the pipe name was not produced by this build");
    }
    // The root is the only argument that can contain arbitrary user text, and
    // it is quoted below. A quote inside it would end that quoting early, so it
    // is refused rather than stripped: stripping would change which object the
    // path names, and the helper would then open something the user never saw
    // in the prompt. Refusing is the same discipline the helper's own path
    // policy applies (ADR-015 decision 7).
    if root.contains('"') {
        return Err("a path containing a quotation mark cannot be elevated");
    }
    if root.is_empty() || root.contains('\0') {
        return Err("the root is not a usable path");
    }
    Ok(vec![
        format!(
            "--protocol={}",
            omnispace_helper::protocol::PROTOCOL_VERSION
        ),
        format!("--pipe={pipe_name}"),
        format!("--op-class={op_class}"),
        format!("--caller-pid={caller_pid}"),
        format!("--caller-created={caller_created}"),
        format!("--root={root}"),
    ])
}

// ---------------------------------------------------------------------------
// The Win32 launch
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub mod windows {
    //! `ShellExecuteEx` with the `runas` verb — the one Windows-specific piece
    //! of the `elevation` module (ADR-015 decision 1).
    //!
    //! `runas` is what raises the UAC prompt; there is no safe-Rust equivalent,
    //! and none of the alternatives weighed in decision 1 (a long-lived helper,
    //! a service, the COM elevation moniker) avoid unsafe either — they add an
    //! administrative installer on top of it. `SEE_MASK_NOCLOSEPROCESS` is set
    //! so the app keeps `hProcess`: without it there is nothing to wait on and
    //! nothing to compare a serving pipe's process id against.
    //!
    //! User cancellation arrives as `ERROR_CANCELLED` (1223) and is returned as
    //! `Ok(None)` — a normal outcome, not an error (ADR-015 decision 1).
    #![allow(unsafe_code)]

    use std::ffi::{c_void, OsStr};
    use std::os::windows::ffi::OsStrExt;

    use windows::core::{HRESULT, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::Storage::FileSystem::GetLongPathNameW;
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, TerminateProcess, WaitForSingleObject, INFINITE,
    };
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};

    use crate::error::{AppError, AppResult, ErrorCategory};

    fn wide(value: &str) -> Vec<u16> {
        OsStr::new(value).encode_wide().chain(Some(0)).collect()
    }

    /// Longest path this call will accept back from Windows. Generous rather
    /// than exact: the point is to never truncate a real answer, not to size
    /// the buffer tightly.
    const LONG_PATH_BUFFER_LEN: usize = 32_768;

    /// Resolve `path` to its long form (`BOB~1` back to `Bob Smith`).
    ///
    /// `std::env::current_exe` wraps `GetModuleFileNameW`, which returns the
    /// path exactly as the process was launched rather than its canonical
    /// form — a shortcut, a scheduled task, or an old script can hand this
    /// build an 8.3 short name. [`check_helper_path`]'s own short-name refusal
    /// is the backstop for when this call is skipped or its result discarded;
    /// it is not a substitute for calling this first, because that backstop
    /// cannot tell a short-named `Downloads` folder from a directory that is
    /// legitimately named `REPORT~1` — normalising first is what lets a real
    /// launch still succeed.
    ///
    /// Failure is returned rather than papered over: proceeding with the
    /// unnormalised string would reopen exactly the hole this exists to close.
    pub fn to_long_path_name(path: &str) -> Result<String, String> {
        let wide_path = wide(path);
        let mut buffer = vec![0u16; LONG_PATH_BUFFER_LEN];
        // SAFETY: `wide_path` is NUL-terminated and outlives the call; `buffer`
        // is a live, uniquely-owned slice, and its length is what is passed as
        // the buffer size.
        let len = unsafe { GetLongPathNameW(PCWSTR(wide_path.as_ptr()), Some(&mut buffer)) };
        if len == 0 {
            return Err(format!(
                "The helper path could not be resolved to its long form: {}",
                std::io::Error::last_os_error()
            ));
        }
        let len = len as usize;
        if len >= buffer.len() {
            // The buffer above is sized for any path this build supports; a
            // real answer that does not fit it is refused, not retried with a
            // bigger one.
            return Err(
                "The helper path's long form is longer than this build supports.".to_string(),
            );
        }
        Ok(String::from_utf16_lossy(&buffer[..len]))
    }

    /// This process's id and creation time, to be passed to the helper so it
    /// can authenticate its client without trusting a pid alone.
    ///
    /// A pid names whichever process holds that number at the moment it is
    /// read, and Windows reuses them freely. The creation time is what makes
    /// the pair an identity: the helper re-reads both through
    /// `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` + `GetProcessTimes` and
    /// refuses a peer whose creation time does not match (ADR-015 decision 4).
    ///
    /// The `GetProcessTimes` call itself lives in
    /// `omnispace_helper::client::pipe::current_process_identity` — the
    /// helper crate needs the exact same identity for the client-side half of
    /// the PID assertion, and that copy is cross-compiled and clippy-clean on
    /// macOS (ADR-011), which this file, being part of the app crate, is not.
    /// This is a thin delegate rather than a second implementation.
    pub fn caller_identity() -> AppResult<(u32, u64)> {
        omnispace_helper::client::pipe::current_process_identity().map_err(|err| {
            AppError::new(
                ErrorCategory::Internal,
                "ELEVATION_CALLER_IDENTITY_FAILED",
                "Could not read this process's own identity to hand to the helper.",
            )
            .with_details(err.to_string())
        })
    }

    /// A live elevated helper. The handle is kept as a `usize` so the value is
    /// `Send + Sync` without an `unsafe impl`: a process handle is process-wide
    /// and thread-agnostic, and storing the integer says so without asserting
    /// anything the compiler cannot check.
    pub struct ElevatedProcess {
        handle: usize,
    }

    impl ElevatedProcess {
        fn handle(&self) -> HANDLE {
            HANDLE(self.handle as *mut c_void)
        }

        /// The raw handle, for `omnispace_helper::client::pipe::ServerProcess`.
        /// THE PID ASSERTION (ADR-015 decision 4) needs `GetProcessId` on this
        /// exact handle — the one `ShellExecuteEx` returned — not a pid read
        /// some other way. Never closed through this accessor: ownership and
        /// the matching `CloseHandle` stay with `Drop`, below.
        pub fn raw_handle(&self) -> usize {
            self.handle
        }

        /// Block until the helper exits; the process exit code comes back.
        /// The helper's codes are the `protocol::ErrorCode` table, so a
        /// non-zero code is diagnosable even when the pipe never opened.
        pub fn wait(&self) -> AppResult<u32> {
            // SAFETY: `handle` came from `ShellExecuteExW` with
            // `SEE_MASK_NOCLOSEPROCESS` and is closed only in `Drop`, so it is
            // open for the whole of this call.
            let waited = unsafe { WaitForSingleObject(self.handle(), INFINITE) };
            if waited != WAIT_OBJECT_0 {
                return Err(launch_error("Waiting for the elevated helper failed."));
            }
            let mut code = 0u32;
            // SAFETY: same handle; `code` is a live local for the call.
            unsafe { GetExitCodeProcess(self.handle(), &mut code) }
                .map_err(|e| launch_error(e.message()))?;
            Ok(code)
        }

        /// Stop the helper. Terminating is the only lever the app has here: the
        /// pipe is the helper's object, and a medium-integrity process cannot
        /// signal a high-integrity one any other way.
        pub fn terminate(&self) {
            // SAFETY: same handle. A failure means it already exited.
            let _ = unsafe { TerminateProcess(self.handle(), 1) };
        }
    }

    impl Drop for ElevatedProcess {
        fn drop(&mut self) {
            // SAFETY: closing a handle this type exclusively owns, once.
            let _ = unsafe { CloseHandle(self.handle()) };
        }
    }

    /// Raise the UAC prompt for `helper_path` with `args`.
    ///
    /// `Ok(None)` means the user declined. `args` is a command line, but every
    /// byte of it is composed by the caller from validated values — a root, an
    /// operation class and a generated pipe name — never from anything the
    /// helper or the webview supplied (ADR-015 decision 6).
    pub fn launch_elevated(helper_path: &str, args: &str) -> AppResult<Option<ElevatedProcess>> {
        let file = wide(helper_path);
        let params = wide(args);
        let verb = wide("runas");
        let mut info = SHELLEXECUTEINFOW {
            cbSize: u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>())
                .map_err(|_| launch_error("SHELLEXECUTEINFOW is not addressable."))?,
            fMask: SEE_MASK_NOCLOSEPROCESS,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(params.as_ptr()),
            nShow: 0,
            ..Default::default()
        };
        // SAFETY: every pointer in `info` addresses a NUL-terminated buffer
        // that outlives the call, and `cbSize` is the size of the struct being
        // passed.
        match unsafe { ShellExecuteExW(&mut info) } {
            Ok(()) => Ok(Some(ElevatedProcess {
                handle: info.hProcess.0 as usize,
            })),
            // The one comparison this whole path turns on: a dismissed prompt
            // is `ERROR_CANCELLED`, mapped into the HRESULT space the `windows`
            // crate reports errors in (ADR-015 decision 1).
            Err(err) if err.code() == HRESULT::from_win32(ERROR_CANCELLED.0) => Ok(None),
            Err(err) => Err(launch_error(err.message())),
        }
    }

    fn launch_error(details: impl Into<String>) -> AppError {
        AppError::new(
            ErrorCategory::Permission,
            "ELEVATION_LAUNCH_FAILED",
            "The elevated helper could not be started.",
        )
        .with_details(details)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    const APP_DIR: &str = "C:\\Program Files\\OmniSpace";
    const HELPER: &str = "C:\\Program Files\\OmniSpace\\omnispace-helper.exe";

    fn policy() -> LaunchPolicy {
        LaunchPolicy {
            temp_dirs: vec!["C:\\Users\\bob\\AppData\\Local\\Temp".into()],
            local_app_data: vec!["C:\\Users\\bob\\AppData\\Local".into()],
            non_fixed_drives: vec!['e', 'z'],
        }
    }

    fn refusal(path: &str) -> HelperPathRefusal {
        check_helper_path(APP_DIR, path, &policy()).expect_err("must be refused")
    }

    #[test]
    fn the_helper_beside_the_app_is_accepted() {
        assert_eq!(check_helper_path(APP_DIR, HELPER, &policy()), Ok(()));
    }

    #[test]
    fn casing_and_separator_style_do_not_change_the_answer() {
        for path in [
            "c:\\program files\\omnispace\\omnispace-helper.exe",
            "C:/Program Files/OmniSpace/omnispace-helper.exe",
            "C:\\Program Files\\\\OmniSpace\\omnispace-helper.exe",
        ] {
            assert_eq!(
                check_helper_path(APP_DIR, path, &policy()),
                Ok(()),
                "{path}"
            );
        }
    }

    /// The primary rule of ADR-015 decision 5.
    #[test]
    fn a_helper_outside_the_app_directory_is_refused() {
        assert_eq!(
            refusal("C:\\Program Files\\Other\\omnispace-helper.exe"),
            HelperPathRefusal::NotSiblingOfApp
        );
    }

    /// Sibling means sibling. A subdirectory is one more writable place.
    #[test]
    fn a_helper_in_a_subdirectory_of_the_app_is_not_a_sibling() {
        assert_eq!(
            refusal("C:\\Program Files\\OmniSpace\\bin\\omnispace-helper.exe"),
            HelperPathRefusal::NotSiblingOfApp
        );
    }

    /// The component-boundary test: a raw prefix comparison passes this.
    #[test]
    fn a_sibling_directory_with_the_app_directory_as_a_string_prefix_is_refused() {
        assert_eq!(
            refusal("C:\\Program Files\\OmniSpaceEVIL\\omnispace-helper.exe"),
            HelperPathRefusal::NotSiblingOfApp
        );
    }

    #[test]
    fn the_banned_directories_are_each_refused_by_name() {
        let cases = [
            (
                "C:\\Users\\bob\\AppData\\Local\\Temp\\omnispace-helper.exe",
                HelperPathRefusal::UnderTemp,
            ),
            (
                "C:\\Users\\bob\\AppData\\Local\\OmniSpace\\omnispace-helper.exe",
                HelperPathRefusal::UnderLocalAppData,
            ),
            (
                "C:\\Users\\bob\\Downloads\\omnispace-helper.exe",
                HelperPathRefusal::UnderDownloads,
            ),
            (
                "E:\\OmniSpace\\omnispace-helper.exe",
                HelperPathRefusal::RemovableVolume,
            ),
        ];
        for (path, expected) in cases {
            assert_eq!(refusal(path), expected, "{path}");
        }
    }

    /// A redirected or OneDrive-backed Downloads folder is the same hazard at a
    /// different absolute path, which `%USERPROFILE%\Downloads` would miss.
    #[test]
    fn a_relocated_downloads_folder_is_still_downloads() {
        assert_eq!(
            refusal("C:\\Users\\bob\\OneDrive\\Downloads\\omnispace-helper.exe"),
            HelperPathRefusal::UnderDownloads
        );
    }

    /// The bypass this module exists to close: `GetModuleFileNameW` (what
    /// `std::env::current_exe` wraps) returns the path exactly as launched, so
    /// a shortcut or scheduled task naming an 8.3 short form hands the checks
    /// above a `downlo~1` that never equals their literal `downloads`. Both
    /// Both `app_dir` and `helper_path` carry the short form here, as they
    /// would from a real launch: that is what makes this a bypass of the
    /// `Downloads` ban specifically, rather than a path that would be caught
    /// anyway by `NotSiblingOfApp`.
    #[test]
    fn a_short_name_downloads_component_is_still_downloads() {
        let app_dir = "C:\\Users\\bob\\DOWNLO~1\\OmniSpace";
        let helper = "C:\\Users\\bob\\DOWNLO~1\\OmniSpace\\omnispace-helper.exe";
        assert_eq!(
            check_helper_path(app_dir, helper, &policy()),
            Err(HelperPathRefusal::ShortNameComponent)
        );
    }

    /// Refusing the shape catches a legitimately named directory too. That is
    /// accepted as the cheaper mistake: see `component_has_short_name_shape`.
    #[test]
    fn a_component_shaped_like_a_short_name_is_refused_even_when_it_is_the_real_name() {
        assert_eq!(
            refusal("C:\\Program Files\\OmniSpace\\REPORT~1\\omnispace-helper.exe"),
            HelperPathRefusal::ShortNameComponent
        );
    }

    /// The extension is not part of the shape being matched: a component can
    /// carry one, or not, without changing the answer.
    #[test]
    fn a_short_name_shape_is_recognised_with_or_without_an_extension() {
        for path in [
            "C:\\Program Files\\OmniSpace\\PROGRA~1\\omnispace-helper.exe",
            "C:\\Program Files\\OmniSpace\\PROGRA~1.EXE\\omnispace-helper.exe",
        ] {
            assert_eq!(
                refusal(path),
                HelperPathRefusal::ShortNameComponent,
                "{path}"
            );
        }
    }

    /// A tilde alone does not make a short name: there must be at least one
    /// digit after it, and nothing but digits.
    #[test]
    fn a_tilde_without_trailing_digits_is_not_a_short_name() {
        assert_eq!(check_helper_path(APP_DIR, HELPER, &policy()), Ok(()));
        for path in [
            "C:\\Program Files\\OmniSpace\\Vendor~Notes\\omnispace-helper.exe",
            "C:\\Program Files\\OmniSpace\\Trailing~\\omnispace-helper.exe",
        ] {
            assert_eq!(
                check_helper_path(APP_DIR, path, &policy()),
                Err(HelperPathRefusal::NotSiblingOfApp),
                "{path}"
            );
        }
    }

    #[test]
    fn network_paths_are_refused_in_both_separator_styles() {
        for path in [
            "\\\\fileserver\\share\\omnispace-helper.exe",
            "//fileserver/share/omnispace-helper.exe",
        ] {
            assert_eq!(refusal(path), HelperPathRefusal::NetworkPath, "{path}");
        }
    }

    #[test]
    fn the_device_namespace_is_refused_including_the_prefix_we_would_use_ourselves() {
        for path in [
            "\\\\?\\C:\\Program Files\\OmniSpace\\omnispace-helper.exe",
            "\\\\.\\C:\\Program Files\\OmniSpace\\omnispace-helper.exe",
            "\\??\\C:\\Program Files\\OmniSpace\\omnispace-helper.exe",
            "\\Device\\HarddiskVolume3\\omnispace-helper.exe",
            "\\\\?\\GLOBALROOT\\Device\\HarddiskVolume3\\omnispace-helper.exe",
        ] {
            assert_eq!(refusal(path), HelperPathRefusal::DeviceNamespace, "{path}");
        }
    }

    #[test]
    fn relative_and_unrooted_paths_are_refused() {
        assert_eq!(
            refusal("C:\\Program Files\\OmniSpace\\..\\Evil\\omnispace-helper.exe"),
            HelperPathRefusal::RelativeComponent
        );
        for path in ["omnispace-helper.exe", "", "C:", "C:omnispace-helper.exe"] {
            assert_eq!(refusal(path), HelperPathRefusal::NotAbsolute, "{path:?}");
        }
    }

    #[test]
    fn a_bare_volume_root_does_not_name_a_file() {
        assert_eq!(refusal("C:\\"), HelperPathRefusal::NotAbsolute);
    }

    #[test]
    fn syntactically_ambiguous_components_are_refused() {
        for path in [
            "C:\\Program Files\\OmniSpace \\omnispace-helper.exe",
            "C:\\Program Files\\OmniSpace.\\omnispace-helper.exe",
            "C:\\Program Files\\OmniSpace\\nul.exe",
            "C:\\Program Files\\OmniSpace\\omnispace-helper.exe\0",
        ] {
            assert_eq!(
                refusal(path),
                HelperPathRefusal::MalformedComponent,
                "{path}"
            );
        }
    }

    /// An unset `%TEMP%` must ban the temp directory, not the whole disk.
    #[test]
    fn an_empty_policy_entry_does_not_ban_everything() {
        let empty = LaunchPolicy {
            temp_dirs: vec![String::new()],
            local_app_data: vec![String::new()],
            non_fixed_drives: Vec::new(),
        };
        assert_eq!(check_helper_path(APP_DIR, HELPER, &empty), Ok(()));
    }

    /// A directory is not "under" itself, so a `%TEMP%` that happens to equal
    /// the app directory still fails on the file, not on the directory.
    #[test]
    fn containment_is_strict() {
        let parts = components("C:\\a\\b");
        assert!(!is_under(&parts, "C:\\a\\b"));
        assert!(is_under(&parts, "C:\\a"));
        assert!(!is_under(&parts, "C:\\ab"));
    }

    #[test]
    fn every_refusal_states_a_reason() {
        for refusal in [
            HelperPathRefusal::NotAbsolute,
            HelperPathRefusal::MalformedComponent,
            HelperPathRefusal::DeviceNamespace,
            HelperPathRefusal::NetworkPath,
            HelperPathRefusal::RelativeComponent,
            HelperPathRefusal::NotSiblingOfApp,
            HelperPathRefusal::UnderTemp,
            HelperPathRefusal::UnderLocalAppData,
            HelperPathRefusal::UnderDownloads,
            HelperPathRefusal::ShortNameComponent,
            HelperPathRefusal::RemovableVolume,
        ] {
            let reason = refusal.reason();
            assert!(reason.len() > 30, "{refusal:?} has no usable explanation");
            assert!(reason.ends_with('.'), "{refusal:?}");
        }
    }

    #[test]
    fn the_helper_path_is_derived_beside_the_app_binary() {
        assert_eq!(
            helper_path_beside("C:\\Program Files\\OmniSpace\\omnispace.exe").as_deref(),
            Some(HELPER)
        );
        assert_eq!(
            parent_dir("C:\\Program Files\\OmniSpace\\omnispace.exe"),
            Some(APP_DIR)
        );
        assert_eq!(helper_path_beside("omnispace.exe"), None);
        assert_eq!(parent_dir("omnispace.exe"), None);
    }

    #[test]
    fn a_derived_helper_path_passes_the_check_it_will_be_given() {
        let path = helper_path_beside("C:\\Program Files\\OmniSpace\\omnispace.exe").unwrap();
        assert_eq!(check_helper_path(APP_DIR, &path, &policy()), Ok(()));
    }

    #[test]
    fn pipe_names_match_the_documented_shape() {
        for _ in 0..64 {
            let name = new_pipe_name();
            assert!(is_valid_pipe_name(&name), "{name}");
            assert_eq!(name.len(), PIPE_NAME_PREFIX.len() + PIPE_NAME_HEX_CHARS);
        }
    }

    #[test]
    fn pipe_names_do_not_repeat() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..512 {
            assert!(seen.insert(new_pipe_name()), "a pipe name repeated");
        }
    }

    #[test]
    fn a_name_from_anywhere_else_is_not_accepted() {
        for name in [
            "omnispace-helper-",
            "omnispace-helper-0123456789abcdef0123456789abcdeF",
            "omnispace-helper-0123456789abcdef0123456789abcde",
            "omnispace-helper-0123456789abcdef0123456789abcdef0",
            "omnispace-helper-0123456789abcdef0123456789abcdeg",
            "helper-0123456789abcdef0123456789abcdef",
            "..\\omnispace-helper-0123456789abcdef0123456789abcdef",
        ] {
            assert!(!is_valid_pipe_name(name), "{name}");
        }
    }

    #[test]
    fn the_environment_policy_never_invents_a_drive_probe() {
        // `from_env` must stay hang-free: no volume enumeration (issue #18).
        assert!(LaunchPolicy::from_env().non_fixed_drives.is_empty());
    }

    // -- the command line the helper actually has to parse -------------------

    /// The drift guard. The app and the helper are separately compiled
    /// artefacts that only meet at runtime on Windows, where neither this
    /// machine nor CI can run them (ADR-011) — so the one place the contract
    /// can be proven is here, by handing what this side emits to the parser the
    /// other side uses.
    #[test]
    fn the_helper_parses_the_command_line_this_module_builds() {
        let pipe = new_pipe_name();
        let args = helper_arguments(
            &pipe,
            r"C:\Users\bob\Documents",
            "enumerate",
            4321,
            133_000_000,
        )
        .expect("a plain path should be launchable");
        let parsed = omnispace_helper::args::LaunchArgs::parse(args)
            .expect("the helper must accept what we send it");

        assert_eq!(
            parsed.protocol,
            omnispace_helper::protocol::PROTOCOL_VERSION
        );
        assert_eq!(parsed.pipe_name, pipe);
        assert_eq!(parsed.root, r"C:\Users\bob\Documents");
        assert_eq!(
            parsed.op_class,
            omnispace_helper::protocol::OpClass::Enumerate
        );
        assert_eq!(parsed.caller_pid, 4321);
        assert_eq!(parsed.caller_created, 133_000_000);
    }

    #[test]
    fn both_operation_classes_round_trip() {
        for (class, expected) in [
            ("enumerate", omnispace_helper::protocol::OpClass::Enumerate),
            ("mutate", omnispace_helper::protocol::OpClass::Mutate),
        ] {
            let args = helper_arguments(&new_pipe_name(), r"D:\data", class, 1, 1).unwrap();
            let parsed = omnispace_helper::args::LaunchArgs::parse(args).unwrap();
            assert_eq!(parsed.op_class, expected);
        }
    }

    /// A path with spaces is the common case, not the exotic one.
    #[test]
    fn a_root_containing_spaces_survives_the_round_trip() {
        let root = r"C:\Program Files\Some Vendor\data folder";
        let args = helper_arguments(&new_pipe_name(), root, "enumerate", 7, 9).unwrap();
        let parsed = omnispace_helper::args::LaunchArgs::parse(args).unwrap();
        assert_eq!(parsed.root, root);
    }

    /// Refused, not silently repaired: stripping the quote would change which
    /// object the path names, and the helper would open something the user
    /// never saw in the UAC prompt.
    #[test]
    fn a_root_containing_a_quote_is_refused_rather_than_stripped() {
        let result = helper_arguments(&new_pipe_name(), "C:\\a\"b", "enumerate", 1, 1);
        assert_eq!(
            result,
            Err("a path containing a quotation mark cannot be elevated")
        );
    }

    #[test]
    fn a_pipe_name_from_anywhere_else_is_refused() {
        assert!(helper_arguments("not-our-pipe", r"C:\a", "enumerate", 1, 1).is_err());
    }

    #[test]
    fn an_unusable_root_is_refused() {
        for root in ["", "C:\\a\0b"] {
            assert!(
                helper_arguments(&new_pipe_name(), root, "enumerate", 1, 1).is_err(),
                "{root:?}"
            );
        }
    }

    #[test]
    fn the_command_line_quotes_only_what_needs_it() {
        let line = helper_command_line(
            &new_pipe_name(),
            r"C:\Program Files\data",
            "enumerate",
            1,
            2,
        )
        .unwrap();
        assert!(line.contains(r#"--root="C:\Program Files\data""#), "{line}");
        assert!(line.contains("--caller-pid=1"), "{line}");
        assert!(!line.contains(r#""--caller-pid"#), "{line}");
    }

    /// The CRT argv rule: an odd run of backslashes before `"` is a literal
    /// quote, not a delimiter. A quoted root that ends in `\` therefore needs
    /// that run doubled, or the helper decodes `C:\Program Files"`.
    #[test]
    fn a_quoted_root_ending_in_a_backslash_escapes_it_before_the_closing_quote() {
        let line =
            helper_command_line(&new_pipe_name(), r"C:\Program Files\", "enumerate", 1, 2).unwrap();
        assert!(line.ends_with(r#"--root="C:\Program Files\\""#), "{line}");
        let two = helper_command_line(&new_pipe_name(), r"C:\Program Files\\", "enumerate", 1, 2)
            .unwrap();
        assert!(two.ends_with(r#"--root="C:\Program Files\\\\""#), "{two}");
    }

    #[test]
    fn a_root_without_a_trailing_backslash_is_quoted_unchanged() {
        let line = helper_command_line(
            &new_pipe_name(),
            r"C:\Program Files\data",
            "enumerate",
            1,
            2,
        )
        .unwrap();
        assert!(
            line.ends_with(r#"--root="C:\Program Files\data""#),
            "{line}"
        );
        // Unquoted values are not touched: no space, no quote, no escaping.
        let bare = helper_command_line(&new_pipe_name(), r"D:\data\", "enumerate", 1, 2).unwrap();
        assert!(bare.ends_with(r"--root=D:\data\"), "{bare}");
    }
}
