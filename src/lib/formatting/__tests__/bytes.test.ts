import { describe, expect, it } from "vitest";

import { formatBytes } from "../bytes";

describe("formatBytes", () => {
  it("uses binary units", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(1023)).toBe("1023 B");
    expect(formatBytes(1024)).toBe("1.0 KiB");
    expect(formatBytes(1536, 2)).toBe("1.50 KiB");
    expect(formatBytes(1024 ** 3 * 2.5)).toBe("2.5 GiB");
  });

  it("never substitutes a value for unknown allocation", () => {
    expect(formatBytes(null)).toBe("Unavailable");
    expect(formatBytes(undefined)).toBe("Unavailable");
  });

  it("guards against invalid numbers", () => {
    expect(formatBytes(-1)).toBe("—");
    expect(formatBytes(Number.NaN)).toBe("—");
  });
});
