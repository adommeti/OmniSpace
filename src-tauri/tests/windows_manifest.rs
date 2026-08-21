//! The embedded Windows application manifest is a shipped artefact, not a
//! comment, and it has exactly one consumer: the side-by-side loader, which
//! reads it while the process is starting and refuses to start the process at
//! all if it does not like what it finds.
//!
//! That happened. The first version of this file asserted every property the
//! manifest was supposed to have, passed, and shipped a manifest whose prose
//! contained `--` inside an XML comment — which XML forbids. The loader could
//! not parse it, `CreateActCtx` failed, and every Windows binary in the
//! workspace died at start-up with
//!
//! ```text
//! The application has failed to start because its side-by-side configuration
//! is incorrect. (os error 14001)
//! ```
//!
//! So these tests come in two halves. The structural half is about the manifest
//! being loadable at all, and exists because a manifest that asserts the right
//! things and cannot be parsed is worse than no manifest. The content half is
//! about it saying what ADR-017 says it says.
//!
//! Both run on every platform, deliberately: this is Windows-only
//! configuration that a macOS or Linux developer can break with no local signal
//! (ADR-011), and whose failures otherwise surface only on a user's machine.
//!
//! There is no XML parser here on purpose. Pulling one in for a single
//! forty-line file would be a dependency for one assertion; the checks below
//! target the specific ways this file has actually been broken.

/// The manifest text exactly as `build.rs` hands it to
/// `tauri_build::WindowsAttributes::app_manifest`.
const MANIFEST: &str = include_str!("../windows/omnispace.manifest");

/// `build.rs` itself, so an orphaned manifest is caught too.
const BUILD_SCRIPT: &str = include_str!("../build.rs");

/// The bodies of every `<!-- ... -->` comment, in order.
fn comments(xml: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<!--") {
        let after = &rest[start + "<!--".len()..];
        match after.find("-->") {
            Some(end) => {
                found.push(&after[..end]);
                rest = &after[end + "-->".len()..];
            }
            None => {
                // Unterminated. Record the remainder so the assertion below has
                // something to fail on rather than silently seeing no comments.
                found.push(after);
                break;
            }
        }
    }
    found
}

/// Strip comments, then collapse every run of whitespace to a single space, so
/// content assertions are about markup and not about wrapping or prose. XML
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
            None => "",
        };
    }
    markup.push_str(rest);
    markup.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------------------
// Structural: can the side-by-side loader read this at all
// ---------------------------------------------------------------------------

#[test]
fn no_comment_contains_a_double_hyphen() {
    // XML forbids `--` inside a comment. It is an easy thing to type as an
    // em dash and an expensive one to discover: the manifest is embedded
    // without complaint, and the failure appears as os error 14001 when the
    // binary is run on Windows — which, for this project, means after a
    // forty-minute CI job.
    for (index, comment) in comments(MANIFEST).iter().enumerate() {
        assert!(
            !comment.contains("--"),
            "comment {index} contains `--`, which XML forbids inside a \
             comment. The side-by-side loader will refuse the manifest and the \
             process will fail to start with os error 14001. Use an em dash. \
             Comment text: {comment}"
        );
    }
}

#[test]
fn every_comment_is_terminated() {
    for (index, comment) in comments(MANIFEST).iter().enumerate() {
        assert!(
            !comment.contains("<!--"),
            "comment {index} is unterminated or nested; either makes the \
             manifest malformed"
        );
    }
}

#[test]
fn the_first_subelement_of_assembly_is_the_assembly_identity() {
    // "Its first subelement must be a noInherit or assemblyIdentity element.
    // Required." — the Win32 application-manifest reference. A full
    // application manifest without an identity does not produce an activation
    // context.
    let xml = flattened(MANIFEST);
    let Some(assembly) = xml.find("<assembly ") else {
        panic!("the manifest has no <assembly> root element");
    };
    let after_root = xml[assembly..]
        .find('>')
        .map(|offset| &xml[assembly + offset + 1..])
        .unwrap_or_default();
    let first = after_root.trim_start();
    assert!(
        first.starts_with("<assemblyIdentity"),
        "the first subelement of <assembly> is not <assemblyIdentity>; it \
         starts with: {}",
        &first[..first.len().min(60)]
    );
}

#[test]
fn the_assembly_identity_tracks_the_crate_version() {
    // The manifest version is a four-part Windows version; the crate version is
    // three-part, optionally with a prerelease or build suffix. They drift
    // silently otherwise, and a shipped binary that identifies itself as a
    // different version than it is is a support problem nobody can diagnose
    // from the outside.
    //
    // Only the numeric core is comparable. A Windows assembly version is four
    // numeric parts, so `1.0.0-rc.1` cannot be represented and identifies as
    // `1.0.0.0` -- the same as the release it precedes. That is a real and
    // accepted limitation of the format, not an oversight: the manifest is not
    // where a release candidate is distinguished from its release.
    let full = env!("CARGO_PKG_VERSION");
    let core = match full.find(['-', '+']) {
        Some(cut) => &full[..cut],
        None => full,
    };
    let expected = format!(r#"version="{core}.0""#);
    let xml = flattened(MANIFEST);
    let identity_end = xml
        .find("</assembly")
        .map(|end| &xml[..end])
        .unwrap_or(&xml);
    let identity = identity_end
        .find("<assemblyIdentity")
        .map(|start| &identity_end[start..])
        .unwrap_or_default();
    let identity = &identity[..identity.find("/>").map(|e| e + 2).unwrap_or(identity.len())];
    assert!(
        identity.contains(&expected),
        "the manifest's own assemblyIdentity does not carry {expected} \
         (crate version is {full}, numeric core {core}); found: {identity}"
    );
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

// ---------------------------------------------------------------------------
// Content: does it say what ADR-017 says it says
// ---------------------------------------------------------------------------

#[test]
fn the_process_is_declared_long_path_aware() {
    let xml = flattened(MANIFEST);

    // The setting is namespace-scoped. `longPathAware` in the wrong namespace
    // is silently ignored by the loader, which is the failure mode worth
    // pinning: it looks correct in a diff and does nothing at runtime.
    assert!(
        xml.contains(r#"xmlns:ws2="http://schemas.microsoft.com/SMI/2016/WindowsSettings""#),
        "the manifest no longer binds the SMI/2016/WindowsSettings namespace, \
         so longPathAware below it means nothing"
    );
    assert!(
        xml.contains("<ws2:longPathAware>true</ws2:longPathAware>"),
        "the manifest no longer declares longPathAware. \
         SHCreateItemFromParsingName in src/operations/windows.rs cannot use a \
         \\\\?\\ prefix, so copy/move/rename/recycle would silently regain a \
         MAX_PATH ceiling"
    );

    // Only honoured from Windows 10 1607, and only when the binary declares
    // Windows 10 compatibility.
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
    // runtime — on Windows only, where the pickers are actually used.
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
