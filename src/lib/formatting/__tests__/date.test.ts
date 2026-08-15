import { describe, expect, it } from "vitest";

import { formatDuration, formatRelative } from "../date";

const now = new Date("2026-08-15T12:00:00Z");

describe("formatRelative", () => {
  it("picks the largest whole unit", () => {
    expect(formatRelative("2026-08-15T11:59:50Z", now)).toBe("just now");
    expect(formatRelative("2026-08-15T09:00:00Z", now)).toMatch(/3 hours ago/);
    expect(formatRelative("2026-08-01T12:00:00Z", now)).toMatch(/2 weeks ago/);
    expect(formatRelative("garbage", now)).toBe("—");
  });
});

describe("formatDuration", () => {
  it("formats elapsed and completed durations", () => {
    expect(formatDuration("2026-08-15T11:58:30Z", undefined, now)).toBe("1m 30s");
    expect(formatDuration("2026-08-15T09:15:00Z", "2026-08-15T12:00:00Z")).toBe("2h 45m");
  });
});
