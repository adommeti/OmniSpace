import { useEffect, useRef, useState } from "react";

interface RouteAnnouncerProps {
  /** Title of the page currently on screen — the command bar `<h1>` text. */
  title: string;
}

/**
 * Tells screen-reader users that client-side navigation happened (issue #35).
 *
 * The hash router swaps the `<h1>` and moves `aria-current` on the nav rail,
 * but neither is announced: focus stays on the nav button the user activated,
 * which is the correct behaviour (WAI-ARIA APG, "single-page apps"), so the
 * only cue is the one this polite live region provides.
 *
 * The region is mounted empty and only filled on a *change* of title. Filling
 * it on first render would double-announce the page a user just opened, and
 * assistive technology does not reliably announce content a live region was
 * created with anyway.
 */
export function RouteAnnouncer({ title }: RouteAnnouncerProps) {
  const [message, setMessage] = useState("");
  const previous = useRef(title);

  useEffect(() => {
    if (previous.current === title) return;
    previous.current = title;
    setMessage(`${title} page`);
  }, [title]);

  return (
    <div role="status" aria-live="polite" aria-label="Current page" className="sr-only">
      {message}
    </div>
  );
}
