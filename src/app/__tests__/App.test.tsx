import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";

import { createMockBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";
import { installMatchMedia, setViewportWidth } from "@/test/match-media";

import { App as RawApp } from "../App";

/** App with a paused simulated backend so nothing ticks during assertions. */
function App() {
  return (
    <RawApp backend={createMockBackend({ tickMs: null, latencyMs: 0, storage: memoryStorage() })} />
  );
}

describe("App shell", () => {
  it("renders primary navigation, command bar and the home page", async () => {
    render(<App />);
    const nav = screen.getByRole("navigation", { name: "Primary" });
    expect(nav).toBeInTheDocument();
    expect(within(nav).getByRole("button", { name: "Home" })).toHaveAttribute(
      "aria-current",
      "page",
    );
    expect(screen.getByRole("banner")).toBeInTheDocument();
    expect(
      await screen.findByRole("heading", { level: 2, name: "Storage overview" }),
    ).toBeVisible();
    expect(screen.getByRole("button", { name: "Add location" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Import scan" })).toBeVisible();
  });

  it("skip link is the first Tab stop and moves focus to main content", async () => {
    const user = userEvent.setup();
    render(<App />);

    await user.tab();
    const skipLink = screen.getByRole("link", { name: "Skip to main content" });
    expect(skipLink).toHaveFocus();

    await user.keyboard("{Enter}");
    expect(screen.getByRole("main")).toHaveFocus();
  });

  it("navigates between routes and toggles theme via keyboard", async () => {
    const user = userEvent.setup();
    render(<App />);

    const aiNav = screen.getByRole("navigation", { name: "Primary" });
    const aiButton = within(aiNav).getByRole("button", { name: "AI Analyst" });
    aiButton.focus();
    await user.keyboard("{Enter}");
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("AI Analyst");
    expect(aiButton).toHaveAttribute("aria-current", "page");

    await user.click(screen.getByRole("button", { name: /switch to dark theme/i }));
    expect(document.documentElement).toHaveClass("dark");
    await user.click(screen.getByRole("button", { name: /switch to light theme/i }));
    expect(document.documentElement).not.toHaveClass("dark");
  });

  it("announces route changes politely without stealing focus from the nav (#35)", async () => {
    const user = userEvent.setup();
    render(<App />);

    // Nothing is announced for the initial page: the user chose it, and the
    // route heading is already the first thing a screen reader lands on.
    const region = screen.getByRole("status", { name: "Current page" });
    expect(region).toHaveAttribute("aria-live", "polite");
    expect(region).toHaveTextContent("");

    const nav = screen.getByRole("navigation", { name: "Primary" });
    const settings = within(nav).getByRole("button", { name: "Settings" });
    settings.focus();
    await user.keyboard("{Enter}");
    expect(region).toHaveTextContent("Settings page");
    // Focus staying on the activated nav item is correct (issue #35).
    expect(settings).toHaveFocus();

    await user.click(within(nav).getByRole("button", { name: "Diagnostics" }));
    expect(region).toHaveTextContent("Diagnostics page");
  });

  it("collapses navigation to an icon rail at 1024px and expands at 1200px", () => {
    installMatchMedia(1024);
    render(<App />);
    const nav = screen.getByRole("navigation", { name: "Primary" });
    expect(nav).toHaveAttribute("data-expanded", "false");
    // Icon-only: labels are not rendered as text, but names remain accessible.
    expect(within(nav).getByRole("button", { name: "Duplicates" })).toBeInTheDocument();
    expect(within(nav).queryByText("Duplicates")).not.toBeInTheDocument();
    expect(within(nav).getByRole("button", { name: "Expand navigation" })).toHaveAttribute(
      "aria-expanded",
      "false",
    );

    // Growing the window to the standard tier (UX_SPEC.md §3: 1200-1599px) expands
    // the rail (no user override yet).
    setViewportWidth(1200);
    return screen.findByText("Duplicates").then((label) => {
      expect(label).toBeVisible();
      expect(nav).toHaveAttribute("data-expanded", "true");
    });
  });

  it("user override of navigation persists across viewport changes", async () => {
    const user = userEvent.setup();
    installMatchMedia(1440);
    render(<App />);
    const nav = screen.getByRole("navigation", { name: "Primary" });
    await user.click(within(nav).getByRole("button", { name: "Collapse navigation" }));
    expect(nav).toHaveAttribute("data-expanded", "false");
    expect(window.localStorage.getItem("omnispace.nav.expanded")).toBe("0");
    // Ctrl+B toggles back.
    await user.keyboard("{Control>}b{/Control}");
    expect(nav).toHaveAttribute("data-expanded", "true");
  });

  it("opens the AI panel as a slide-over below 1600px and inline above", async () => {
    const user = userEvent.setup();
    installMatchMedia(1280);
    render(<App />);
    const toggle = screen.getByRole("button", { name: "AI Analyst", pressed: false });
    await user.click(toggle);
    const dialog = await screen.findByRole("dialog", { name: "AI Analyst" });
    expect(dialog).toHaveAttribute("data-mode", "sheet");
    expect(screen.getByRole("form", { name: "Ask the AI Analyst" })).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    setViewportWidth(1600);
    await user.click(screen.getByRole("button", { name: "AI Analyst", pressed: false }));
    const aside = await screen.findByRole("complementary", { name: "AI Analyst" });
    expect(aside).toHaveAttribute("data-mode", "inline");
    expect(screen.getByRole("button", { name: "AI Analyst", pressed: true })).toBeInTheDocument();
  });
});
