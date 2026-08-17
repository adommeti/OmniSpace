//! The elevated process (ADR-015 decision 1).
//!
//! Launched by the non-elevated app with `ShellExecuteEx` and the `runas` verb,
//! bound to one root and one operation class by its command line, and gone as
//! soon as its task finishes. It exists only on Windows: elsewhere it parses its
//! arguments, refuses and exits, so that the crate stays compilable and testable
//! on a development machine (ADR-011, ADR-015 decision 11).
//!
//! Arguments are parsed here, before anything else happens, because that is
//! where this process's authority is fixed — one root, one class, one caller,
//! decided before the pipe exists (ADR-015 decision 6).
//!
//! Nothing this binary writes names the pipe or any path. The pipe name is on
//! the command line and is not a secret, but repeating it in output adds a place
//! for it to be captured for no benefit; and a path outside the pinned root has
//! no business appearing in the output of a process whose whole contract is that
//! it stays inside one.

use std::process::ExitCode;

use omnispace_helper::args::LaunchArgs;

fn main() -> ExitCode {
    let args = match LaunchArgs::from_env() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("omnispace-helper: {err}");
            // `as u8` is safe: every variant's exit code is a small positive int.
            return ExitCode::from(err.code().exit_code() as u8);
        }
    };

    #[cfg(windows)]
    {
        omnispace_helper::pipe::run(&args)
    }
    #[cfg(not(windows))]
    {
        // The arguments were still parsed, so a malformed launch is reported the
        // same way on every platform; what is missing here is anything to
        // elevate to.
        let _ = &args;
        eprintln!(
            "omnispace-helper only runs on Windows: elevation is a Win32 mechanism and there \
             is nothing here to elevate to on this platform."
        );
        ExitCode::from(omnispace_helper::protocol::ErrorCode::BadLaunchArguments.exit_code() as u8)
    }
}
