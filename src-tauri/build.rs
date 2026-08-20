//! Build script. Its one non-default job is the Windows application manifest.
//!
//! `tauri_build::build()` embeds a default manifest that declares Common
//! Controls v6 and nothing else. That leaves the process without
//! `longPathAware`, which the Shell file-operation path in
//! `src/operations/windows.rs` genuinely needs -- see the commentary in
//! `windows/omnispace.manifest` and ADR-017.
//!
//! The `include_str!` is deliberately unconditional rather than behind a
//! `cfg(windows)`: a renamed or deleted manifest is then a compile error on
//! every developer machine, not a silent loss of the setting on the one
//! platform nobody builds locally (ADR-011).

fn main() {
    let windows = tauri_build::WindowsAttributes::new()
        .app_manifest(include_str!("windows/omnispace.manifest"));

    if let Err(error) =
        tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(windows))
    {
        // A build script has no error channel other than failing loudly, and
        // `expect` is lint-denied in this workspace.
        panic!("tauri-build failed: {error}");
    }
}
