//! The command line, which is where this process's authority is fixed
//! (ADR-015 decision 6).
//!
//! Everything the helper is allowed to do is decided here, **before the pipe
//! exists and therefore before any attacker-influenced byte has been read**. One
//! root, one operation class, one caller. No later frame can widen any of it, so
//! this parser is the narrowest and most consequential piece of input handling
//! in the crate — and it is also pure string work, so all of it is tested on the
//! development platform (ADR-015 decision 11).
//!
//! The parser is deliberately unforgiving. There is no `--flag value` form, no
//! abbreviation, no `-r` short option, no positional argument, no repetition and
//! no default for anything. A missing, duplicated, malformed or unknown flag is
//! [`ErrorCode::BadLaunchArguments`] and the process exits; it never falls back
//! to a wider scope, because "no root given" must not be reachable as "every
//! root". That rigidity costs nothing: the only thing that ever writes this
//! command line is the app's own `ShellExecuteEx` call.
//!
//! What this module does **not** do is decide whether the root is an acceptable
//! path. That is [`crate::policy::check_path`]'s job and it runs at pin time, so
//! that one set of path rules applies to the root and to every later request
//! alike. Here the root is only checked for shape: present, bounded, and free of
//! the characters that would mean the caller had been mangled on the way in.

use crate::protocol::{ErrorCode, OpClass, MAX_PATH_CHARS, PROTOCOL_VERSION};

/// The 32 lowercase hex characters of CSPRNG output the app puts in the pipe
/// name (ADR-015 decision 3). The name is not a secret — it travels on a command
/// line any same-user process can read — so this check is not a defence. It is a
/// shape check: it makes "the app launched me" the only thing that parses, and
/// keeps a hand-typed or reused name from reaching `CreateNamedPipeW`.
const PIPE_NAME_PREFIX: &str = "omnispace-helper-";
const PIPE_NAME_HEX_CHARS: usize = 32;

/// Everything one elevation is authorised for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchArgs {
    /// Must equal [`PROTOCOL_VERSION`]. Checked twice — here and in the `Hello`
    /// frame — because the two arrive over different channels and a mismatch on
    /// the command line means a different build launched this binary.
    pub protocol: u32,
    /// The bare pipe name, without the `\\.\pipe\` prefix, which the server
    /// applies itself.
    pub pipe_name: String,
    /// The one directory this helper may touch. Validated as a path by
    /// [`crate::policy`] when it is pinned, not here.
    pub root: String,
    /// The one class of verb this helper may carry out.
    pub op_class: OpClass,
    /// The process the helper will accept a connection from.
    pub caller_pid: u32,
    /// The caller's creation time as a `FILETIME` collapsed into a `u64`. This
    /// is what defeats PID reuse: a PID alone names whichever process holds it
    /// now, and the window between launch and connect is long enough to matter
    /// (ADR-015 decision 4).
    pub caller_created: u64,
}

/// Why the launch arguments were not usable.
///
/// Every variant maps to [`ErrorCode::BadLaunchArguments`]; they are kept apart
/// so the message the helper writes to stderr says which flag was wrong without
/// echoing its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgError {
    /// An argument that is not `--name=value`.
    NotAFlag(String),
    /// A flag this build does not know.
    Unknown(String),
    /// The same flag given twice. Refused rather than last-one-wins, because
    /// last-one-wins is how a scope gets widened by an argument nobody read.
    Duplicate(&'static str),
    /// A required flag was absent.
    Missing(&'static str),
    /// The flag was recognised but its value was not usable.
    BadValue {
        flag: &'static str,
        reason: &'static str,
    },
}

impl ArgError {
    /// One code for all of them: the caller cannot act on the distinction, and
    /// a distinct exit code per flag would leak which one was probed.
    pub fn code(&self) -> ErrorCode {
        ErrorCode::BadLaunchArguments
    }

    fn bad(flag: &'static str, reason: &'static str) -> Self {
        Self::BadValue { flag, reason }
    }
}

impl std::fmt::Display for ArgError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // The argument itself is echoed only for the "this is not a flag"
            // case, where it is the caller's own literal and there is nothing
            // useful to say without it.
            Self::NotAFlag(arg) => write!(f, "expected --name=value, got `{arg}`"),
            Self::Unknown(name) => write!(f, "unknown launch flag `--{name}`"),
            Self::Duplicate(flag) => write!(f, "`--{flag}` was given more than once"),
            Self::Missing(flag) => write!(f, "`--{flag}` is required"),
            Self::BadValue { flag, reason } => write!(f, "`--{flag}` {reason}"),
        }
    }
}

impl std::error::Error for ArgError {}

impl LaunchArgs {
    /// Parse the arguments this process was launched with, excluding argv[0].
    pub fn from_env() -> Result<Self, ArgError> {
        Self::parse(std::env::args().skip(1))
    }

    /// Parse an argument list.
    ///
    /// Takes an iterator of already-split arguments rather than a single
    /// string, because the split is the kernel's job and re-splitting is how an
    /// argument's value turns into another argument. The test
    /// `an_argument_that_looks_like_two_is_one_value` pins that: a root whose
    /// text contains ` --op-class=mutate` sets the root to exactly that text and
    /// leaves the operation class unset.
    pub fn parse<I>(args: I) -> Result<Self, ArgError>
    where
        I: IntoIterator<Item = String>,
    {
        let mut protocol: Option<u32> = None;
        let mut pipe_name: Option<String> = None;
        let mut root: Option<String> = None;
        let mut op_class: Option<OpClass> = None;
        let mut caller_pid: Option<u32> = None;
        let mut caller_created: Option<u64> = None;

        for arg in args {
            // `--` alone, `-x`, `x` and `--flag` without a value all land here.
            // There is no "everything after -- is positional" rule, because
            // there are no positional arguments to have.
            let Some(body) = arg.strip_prefix("--") else {
                return Err(ArgError::NotAFlag(arg));
            };
            let Some((name, value)) = body.split_once('=') else {
                return Err(ArgError::NotAFlag(arg));
            };
            match name {
                "protocol" => {
                    set(&mut protocol, "protocol", parse_protocol(value)?)?;
                }
                "pipe" => {
                    set(&mut pipe_name, "pipe", parse_pipe_name(value)?)?;
                }
                "root" => {
                    set(&mut root, "root", parse_root(value)?)?;
                }
                "op-class" => {
                    let class = OpClass::parse(value).ok_or(ArgError::bad(
                        "op-class",
                        "must be exactly `enumerate` or `mutate`",
                    ))?;
                    set(&mut op_class, "op-class", class)?;
                }
                "caller-pid" => {
                    set(&mut caller_pid, "caller-pid", parse_pid(value)?)?;
                }
                "caller-created" => {
                    set(&mut caller_created, "caller-created", parse_created(value)?)?;
                }
                other => return Err(ArgError::Unknown(other.to_string())),
            }
        }

        Ok(Self {
            protocol: protocol.ok_or(ArgError::Missing("protocol"))?,
            pipe_name: pipe_name.ok_or(ArgError::Missing("pipe"))?,
            root: root.ok_or(ArgError::Missing("root"))?,
            op_class: op_class.ok_or(ArgError::Missing("op-class"))?,
            caller_pid: caller_pid.ok_or(ArgError::Missing("caller-pid"))?,
            caller_created: caller_created.ok_or(ArgError::Missing("caller-created"))?,
        })
    }

    /// The full Win32 object name of the pipe. Built here so the `\\.\pipe\`
    /// prefix is never something the caller supplied.
    pub fn pipe_path(&self) -> String {
        pipe_path_for(&self.pipe_name)
    }
}

/// The full Win32 object name for a bare pipe name.
///
/// Extracted so [`LaunchArgs::pipe_path`] and `client::pipe` build the exact
/// same string from the exact same name — the server and the client are
/// separately compiled artefacts, and a second `format!` here would be a
/// second place for the `\\.\pipe\` prefix to drift.
pub fn pipe_path_for(name: &str) -> String {
    format!(r"\\.\pipe\{name}")
}

/// Record a flag's value, refusing a second one.
fn set<T>(slot: &mut Option<T>, flag: &'static str, value: T) -> Result<(), ArgError> {
    if slot.is_some() {
        return Err(ArgError::Duplicate(flag));
    }
    *slot = Some(value);
    Ok(())
}

/// Version agreement is equality, on the command line exactly as it is on the
/// wire (ADR-015 decision 10). There is no range and nothing to negotiate.
fn parse_protocol(value: &str) -> Result<u32, ArgError> {
    let parsed = parse_u32(value).ok_or(ArgError::bad("protocol", "is not a decimal number"))?;
    if parsed != PROTOCOL_VERSION {
        return Err(ArgError::bad(
            "protocol",
            "names a version this build does not speak",
        ));
    }
    Ok(parsed)
}

fn parse_pipe_name(value: &str) -> Result<String, ArgError> {
    let Some(hex) = value.strip_prefix(PIPE_NAME_PREFIX) else {
        return Err(ArgError::bad(
            "pipe",
            "is not an omnispace helper pipe name",
        ));
    };
    if hex.len() != PIPE_NAME_HEX_CHARS {
        return Err(ArgError::bad(
            "pipe",
            "does not carry exactly 32 hex characters",
        ));
    }
    // Lowercase only, so one name has one spelling. Accepting both cases would
    // mean two strings naming the same kernel object, which is the confusion
    // this crate spends most of its effort avoiding.
    if !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(ArgError::bad(
            "pipe",
            "contains something other than lowercase hex",
        ));
    }
    Ok(value.to_string())
}

fn parse_root(value: &str) -> Result<String, ArgError> {
    if value.is_empty() {
        return Err(ArgError::bad("root", "is empty"));
    }
    if value.chars().count() > MAX_PATH_CHARS {
        return Err(ArgError::bad("root", "exceeds the maximum path length"));
    }
    if value.contains('\0') {
        return Err(ArgError::bad("root", "contains a NUL"));
    }
    // A root that arrives with whitespace on either end has been mangled by
    // something between the app and here. Trimming it would make the audit
    // record and the object disagree, so it is refused instead — the same
    // reasoning `policy::check_component` applies to trailing dots and spaces.
    if value.trim() != value {
        return Err(ArgError::bad("root", "has leading or trailing whitespace"));
    }
    if value.chars().any(|c| (c as u32) < 0x20) {
        return Err(ArgError::bad("root", "contains a control character"));
    }
    Ok(value.to_string())
}

fn parse_pid(value: &str) -> Result<u32, ArgError> {
    let parsed = parse_u32(value).ok_or(ArgError::bad("caller-pid", "is not a decimal number"))?;
    if parsed == 0 {
        // 0 is the System Idle Process; nothing connects from it, and treating
        // it as "unknown" is how a check gets skipped.
        return Err(ArgError::bad("caller-pid", "is not a process id"));
    }
    Ok(parsed)
}

fn parse_created(value: &str) -> Result<u64, ArgError> {
    if !is_plain_decimal(value) {
        return Err(ArgError::bad("caller-created", "is not a decimal number"));
    }
    let parsed = value
        .parse::<u64>()
        .map_err(|_| ArgError::bad("caller-created", "does not fit in 64 bits"))?;
    if parsed == 0 {
        return Err(ArgError::bad("caller-created", "is not a creation time"));
    }
    Ok(parsed)
}

fn parse_u32(value: &str) -> Option<u32> {
    if !is_plain_decimal(value) {
        return None;
    }
    value.parse::<u32>().ok()
}

/// `str::parse` already refuses `1 `, `+1` and `0x10`, but it accepts nothing
/// else about the shape, so the digit check is stated explicitly rather than
/// inferred from the parser's behaviour.
fn is_plain_decimal(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    const PIPE: &str = "omnispace-helper-0123456789abcdef0123456789abcdef";

    fn args(overrides: &[&str]) -> Vec<String> {
        let mut out: Vec<String> = vec![
            format!("--protocol={PROTOCOL_VERSION}"),
            format!("--pipe={PIPE}"),
            r"--root=C:\Users\bob".to_string(),
            "--op-class=enumerate".to_string(),
            "--caller-pid=4242".to_string(),
            "--caller-created=133000000000000000".to_string(),
        ];
        for over in overrides {
            let name = over.split('=').next().unwrap_or(over);
            out.retain(|existing| !existing.starts_with(&format!("{name}=")));
            out.push((*over).to_string());
        }
        out
    }

    fn parse(overrides: &[&str]) -> Result<LaunchArgs, ArgError> {
        LaunchArgs::parse(args(overrides))
    }

    fn rejected(overrides: &[&str]) -> ArgError {
        parse(overrides).expect_err("these arguments should have been refused")
    }

    #[test]
    fn a_complete_command_line_parses() {
        let parsed = parse(&[]).unwrap();
        assert_eq!(parsed.protocol, PROTOCOL_VERSION);
        assert_eq!(parsed.pipe_name, PIPE);
        assert_eq!(parsed.root, r"C:\Users\bob");
        assert_eq!(parsed.op_class, OpClass::Enumerate);
        assert_eq!(parsed.caller_pid, 4242);
        assert_eq!(parsed.caller_created, 133_000_000_000_000_000);
    }

    #[test]
    fn the_pipe_prefix_is_applied_here_not_by_the_caller() {
        assert_eq!(parse(&[]).unwrap().pipe_path(), format!(r"\\.\pipe\{PIPE}"));
    }

    #[test]
    fn pipe_path_for_builds_the_same_string_the_launch_args_method_does() {
        assert_eq!(pipe_path_for(PIPE), parse(&[]).unwrap().pipe_path());
    }

    #[test]
    fn argument_order_does_not_matter() {
        let mut reversed = args(&[]);
        reversed.reverse();
        assert_eq!(LaunchArgs::parse(reversed).unwrap(), parse(&[]).unwrap());
    }

    #[test]
    fn both_operation_classes_parse() {
        assert_eq!(
            parse(&["--op-class=mutate"]).unwrap().op_class,
            OpClass::Mutate
        );
        assert_eq!(
            parse(&["--op-class=enumerate"]).unwrap().op_class,
            OpClass::Enumerate
        );
    }

    // -- required, every one of them ----------------------------------------

    #[test]
    fn every_flag_is_required() {
        for flag in [
            "protocol",
            "pipe",
            "root",
            "op-class",
            "caller-pid",
            "caller-created",
        ] {
            let without: Vec<String> = args(&[])
                .into_iter()
                .filter(|arg| !arg.starts_with(&format!("--{flag}=")))
                .collect();
            assert_eq!(
                LaunchArgs::parse(without),
                Err(ArgError::Missing(flag)),
                "`--{flag}` must not have a default"
            );
        }
    }

    #[test]
    fn an_empty_command_line_is_refused_rather_than_defaulted() {
        assert_eq!(
            LaunchArgs::parse(Vec::<String>::new()),
            Err(ArgError::Missing("protocol"))
        );
    }

    #[test]
    fn every_flag_refuses_to_be_given_twice() {
        for flag in [
            "protocol",
            "pipe",
            "root",
            "op-class",
            "caller-pid",
            "caller-created",
        ] {
            let mut doubled = args(&[]);
            let original = doubled
                .iter()
                .find(|arg| arg.starts_with(&format!("--{flag}=")))
                .cloned()
                .unwrap();
            doubled.push(original);
            assert_eq!(
                LaunchArgs::parse(doubled),
                Err(ArgError::Duplicate(flag)),
                "a second `--{flag}` must not win"
            );
        }
    }

    /// Last-one-wins is the specific failure this guards against: an
    /// `--op-class=enumerate` prompt followed by an `--op-class=mutate` the user
    /// never saw.
    #[test]
    fn a_second_op_class_does_not_widen_the_first() {
        let mut widened = args(&[]);
        widened.push("--op-class=mutate".into());
        assert_eq!(
            LaunchArgs::parse(widened),
            Err(ArgError::Duplicate("op-class"))
        );
    }

    // -- shapes that are not flags ------------------------------------------

    #[test]
    fn anything_that_is_not_a_double_dash_flag_is_refused() {
        for stray in ["-r", "root=C:\\", "", "-", "/root:C:\\"] {
            let mut with_stray = args(&[]);
            with_stray.push(stray.into());
            assert_eq!(
                LaunchArgs::parse(with_stray),
                Err(ArgError::NotAFlag(stray.into())),
                "`{stray}` must not be accepted"
            );
        }
    }

    /// There is no `--flag value` form, so a bare `--` and a valueless flag are
    /// both refused rather than consuming whatever comes next.
    #[test]
    fn a_bare_double_dash_or_a_valueless_flag_is_refused() {
        for stray in ["--", "--root", "--op-class"] {
            let mut with_stray = args(&[]);
            with_stray.push(stray.into());
            assert!(
                matches!(LaunchArgs::parse(with_stray), Err(ArgError::NotAFlag(_))),
                "`{stray}` must not be accepted"
            );
        }
    }

    #[test]
    fn an_unknown_flag_ends_the_launch() {
        for unknown in ["verbose", "Root", "OP-CLASS", "exec", "elevate", "root2"] {
            let mut with_unknown = args(&[]);
            with_unknown.push(format!("--{unknown}=x"));
            assert_eq!(
                LaunchArgs::parse(with_unknown),
                Err(ArgError::Unknown(unknown.into())),
                "`--{unknown}` must not be accepted"
            );
        }
    }

    /// Arguments arrive already split by the kernel. If something ever
    /// re-splits them, this is the test that fails: text that looks like two
    /// flags is one value, and the flag it impersonates stays unset.
    #[test]
    fn an_argument_that_looks_like_two_is_one_value() {
        let injected = r"--root=C:\Users\bob --op-class=mutate";
        let without_class: Vec<String> = args(&[])
            .into_iter()
            .filter(|arg| !arg.starts_with("--root=") && !arg.starts_with("--op-class="))
            .chain(std::iter::once(injected.to_string()))
            .collect();
        assert_eq!(
            LaunchArgs::parse(without_class),
            Err(ArgError::Missing("op-class")),
            "an injected flag must not take effect"
        );

        let with_class: Vec<String> = args(&[])
            .into_iter()
            .filter(|arg| !arg.starts_with("--root="))
            .chain(std::iter::once(injected.to_string()))
            .collect();
        assert_eq!(
            LaunchArgs::parse(with_class).unwrap().root,
            r"C:\Users\bob --op-class=mutate",
            "the value must be taken verbatim, not re-split"
        );
    }

    // -- values --------------------------------------------------------------

    #[test]
    fn the_protocol_must_equal_this_builds_version() {
        for other in [0, PROTOCOL_VERSION + 1, 99] {
            assert!(matches!(
                rejected(&[&format!("--protocol={other}")]),
                ArgError::BadValue {
                    flag: "protocol",
                    ..
                }
            ));
        }
    }

    #[test]
    fn a_non_numeric_or_padded_number_is_refused() {
        for bad in [
            "--protocol=one",
            "--protocol= 1",
            "--protocol=1 ",
            "--protocol=+1",
            "--protocol=",
            "--caller-pid=abc",
            "--caller-pid=-1",
            "--caller-pid=0x10",
            "--caller-pid=4 242",
            "--caller-pid=4294967296",
            "--caller-created=1e18",
            "--caller-created=18446744073709551616",
        ] {
            assert!(
                matches!(rejected(&[bad]), ArgError::BadValue { .. }),
                "`{bad}` must not be accepted"
            );
        }
    }

    #[test]
    fn a_zero_pid_or_creation_time_is_not_an_identity() {
        assert!(matches!(
            rejected(&["--caller-pid=0"]),
            ArgError::BadValue {
                flag: "caller-pid",
                ..
            }
        ));
        assert!(matches!(
            rejected(&["--caller-created=0"]),
            ArgError::BadValue {
                flag: "caller-created",
                ..
            }
        ));
    }

    #[test]
    fn an_unknown_operation_class_is_refused_rather_than_defaulted() {
        for bad in [
            "--op-class=",
            "--op-class=all",
            "--op-class=Enumerate",
            "--op-class=enumerate ",
            "--op-class= mutate",
            "--op-class=mutate,enumerate",
            "--op-class=shell",
        ] {
            assert!(
                matches!(
                    rejected(&[bad]),
                    ArgError::BadValue {
                        flag: "op-class",
                        ..
                    }
                ),
                "`{bad}` must not be accepted"
            );
        }
    }

    #[test]
    fn a_pipe_name_that_is_not_this_apps_shape_is_refused() {
        for bad in [
            "--pipe=",
            "--pipe=omnispace-helper-",
            // 31 and 33 hex characters.
            "--pipe=omnispace-helper-0123456789abcdef0123456789abcde",
            "--pipe=omnispace-helper-0123456789abcdef0123456789abcdef0",
            // Uppercase hex: one object must have one spelling.
            "--pipe=omnispace-helper-0123456789ABCDEF0123456789abcdef",
            // Non-hex, and non-hex that is exactly the right length.
            "--pipe=omnispace-helper-0123456789abcdef0123456789abcdeg",
            "--pipe=omnispace-helper-zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            "--pipe=some-other-pipe",
        ] {
            assert!(
                matches!(rejected(&[bad]), ArgError::BadValue { flag: "pipe", .. }),
                "`{bad}` must not be accepted"
            );
        }
    }

    /// The caller supplies a name, never a path. A traversal in the name would
    /// otherwise reach a different object under `\\.\pipe\`.
    #[test]
    fn a_pipe_name_may_not_carry_a_path() {
        for bad in [
            r"--pipe=\\.\pipe\omnispace-helper-0123456789abcdef0123456789abcdef",
            r"--pipe=..\omnispace-helper-0123456789abcdef0123456789abcdef",
            "--pipe=omnispace-helper-0123456789abcdef0123456789abcdef\\evil",
        ] {
            assert!(
                matches!(rejected(&[bad]), ArgError::BadValue { flag: "pipe", .. }),
                "`{bad}` must not be accepted"
            );
        }
    }

    #[test]
    fn a_root_that_has_been_mangled_on_the_way_in_is_refused() {
        for bad in [
            "--root=",
            r"--root= C:\Users\bob",
            r"--root=C:\Users\bob ",
            "--root=C:\\Users\\bob\n",
            "--root=C:\\Users\\\u{0}bob",
        ] {
            assert!(
                matches!(rejected(&[bad]), ArgError::BadValue { flag: "root", .. }),
                "`{bad}` must not be accepted"
            );
        }
    }

    /// Path semantics belong to `policy::check_path`, which runs when the root
    /// is pinned. This parser deliberately passes an ugly root through so that
    /// one module owns those rules — the helper still refuses it, one step
    /// later, with the same reasons every request gets.
    #[test]
    fn path_policy_is_not_duplicated_here() {
        let parsed = parse(&[r"--root=\\.\PhysicalDrive0"]).unwrap();
        assert_eq!(parsed.root, r"\\.\PhysicalDrive0");
        assert!(crate::policy::check_path(&parsed.root).is_err());
    }

    #[test]
    fn a_root_with_spaces_in_it_is_ordinary() {
        assert_eq!(
            parse(&[r"--root=C:\Program Files\Common Files"])
                .unwrap()
                .root,
            r"C:\Program Files\Common Files"
        );
    }

    #[test]
    fn every_failure_is_one_launch_argument_error() {
        for bad in [
            ArgError::NotAFlag("x".into()),
            ArgError::Unknown("x".into()),
            ArgError::Duplicate("root"),
            ArgError::Missing("root"),
            ArgError::bad("root", "is empty"),
        ] {
            assert_eq!(bad.code(), ErrorCode::BadLaunchArguments);
            assert!(!bad.to_string().is_empty());
        }
    }
}
