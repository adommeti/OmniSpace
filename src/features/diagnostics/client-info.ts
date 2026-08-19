import { version as reactVersion } from "react";

import type { DiagnosticsClientInfo } from "@/lib/tauri";

/**
 * What the window can say about itself. Rust knows its own version, its target
 * and the Tauri build, but not which webview is rendering this page or which
 * React runtime is driving it -- and a rendering bug is usually a question
 * about exactly those (PRD FR-1400 "frontend versions").
 *
 * Nothing here is a secret or a path: it is a user agent string, a locale and
 * a window size. It is sanitised again on the Rust side before it is written,
 * because the webview is untrusted input to the backend by construction.
 */
export function collectClientInfo(backendKind: string): DiagnosticsClientInfo {
  return {
    reactVersion,
    userAgent: navigator.userAgent,
    locale: navigator.language,
    timeZone: safeTimeZone(),
    viewport: `${window.innerWidth}x${window.innerHeight} @${window.devicePixelRatio}x`,
    backendKind,
  };
}

function safeTimeZone(): string | undefined {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone;
  } catch {
    // A runtime without a resolvable zone is not worth failing an export over.
    return undefined;
  }
}
