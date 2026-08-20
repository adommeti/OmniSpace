//! The embedded Windows application manifest is a shipped artefact, not a
//! comment. Nothing else in the tree fails if `longPathAware` disappears from
//! it: the app still compiles, the Windows job still goes green, and the loss
//! shows up as `IFileOperation` refusing paths past MAX_PATH on a customer's
//! deep tree months later (ADR-017).
//!
//! So the manifest is asserted here, from the same `include_str!` the build
//! script uses, and these assertions run on every platform -- which matters,
//! because the manifest is the one piece of Windows-specific configuration a
//! macOS or Linux developer can break without any local signal (ADR-011).

/// The manifest text exactly as `build.rs` hands it to
/// `tauri_build::WindowsAttributes::app_manifest`.
const MANIFEST: &str = include_str!("../windows/omnispace.manifest");

/// `build.rs` itself, so an orphaned manifest is caught too.
const BUILD_SCRIPT: &str = include_str!("../build.rs");

/// Strip `<!-- ... -->` comments, then collapse every run of whitespace to a
/// single space, so assertions are about the manifest's markup and not about
/// how its attributes happen to be wrapped or what its prose says. XML
/// attribute order is preserved; only the gaps change.
///
/// Dropping comments is load-bearing, not tidiness: the manifest explains in
/// prose why it does *not* request `requireAdministrator`, and a naive
/// substring search for that word finds the explanation.
fn flattened(xml: &str) -> String {
    let mut markup = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(start) = rest.find("<!--") {
        markup.push_str(&rest[..start]);
        rest = match rest[start..].find("-->") {
            Some(end) => &rest[start + end + "-->".len()..],
            // An unterminated comment is malformed XML; keep nothing, so the
            // content assertions fail loudly rather than passing on prose.
            None => "",
        };
    }
    markup.push_str(rest);
    markup.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn the_build_script_embeds_this_manifest() {
    assert!(
        BUILD_SCRIPT.contains(r#"include_str!("windows/omnispace.manifest")"#),
        "build.rs no longer embeds windows/omnispace.manifest, so nothing this \
         file asserts reaches the shipped binary"
    );
    assert!(
        BUILD_SCRIPT.contains("app_manifest"),
        "build.rs reads the manifest but no longer passes it to \
         WindowsAttributes::app_manifest"
    );
}

#[test]
fn the_process_is_declared_long_path_aware() {
    let xml = flattened(MANIFEST);

    // The setting is namespace-scoped. `<longPathAware>` in the wrong namespace
    // is silently ignored by the loader, which is the failure mode worth
    // pinning: it looks correct in a diff and does nothing at runtime.
    assert!(
        xml.contains(
            r#"<longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>"#
        ),
        "the manifest no longer declares longPathAware in the \
         SMI/2016/WindowsSettings namespace; SHCreateItemFromParsingName in \
         src/operations/windows.rs cannot use a \\\\?\\ prefix, so copy/move/\
         rename/recycle would silently regain a MAX_PATH ceiling"
    );

    // `longPathAware` is only honoured from Windows 10 1607, and only when the
    // binary declares Windows 10 compatibility.
    assert!(
        xml.contains(r#"<supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}" />"#),
        "the manifest no longer declares Windows 10/11 compatibility, without \
         which longPathAware is not honoured"
    );
}

#[test]
fn native_file_dialogs_keep_their_common_controls_dependency() {
    let xml = flattened(MANIFEST);

    // Replacing tauri-build's default manifest drops this unless it is copied
    // across, and the symptom is native file pickers failing to open at
    // runtime -- on Windows only, where the pickers are actually used.
    assert!(
        xml.contains(r#"name="Microsoft.Windows.Common-Controls""#)
            && xml.contains(r#"version="6.0.0.0""#)
            && xml.contains(r#"publicKeyToken="6595b64144ccf1df""#),
        "the manifest no longer depends on Common Controls v6, which \
         tauri-plugin-dialog's native pickers require"
    );
}

#[test]
fn the_app_never_asks_for_administrator() {
    let xml = flattened(MANIFEST);

    assert!(
        xml.contains(r#"<requestedExecutionLevel level="asInvoker" uiAccess="false" />"#),
        "the manifest no longer pins the execution level to asInvoker"
    );

    // The whole of ADR-015 rests on the app being unprivileged and elevation
    // being a separate, per-operation, separately-consented process. An
    // auto-elevating main binary would make the helper's entire threat model
    // pointless.
    for forbidden in ["requireAdministrator", "highestAvailable"] {
        assert!(
            !xml.contains(forbidden),
            "the manifest requests {forbidden}: the application process must \
             never run elevated, because elevation is the privileged helper's \
             job and its own consent prompt (ADR-015)"
        );
    }
}
