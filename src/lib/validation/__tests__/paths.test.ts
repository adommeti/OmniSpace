import { describe, expect, it } from "vitest";

import { isSameOrInside, parseExclusions, parseWindowsPath } from "../paths";

function ok(input: string) {
  const result = parseWindowsPath(input);
  if (!result.ok) throw new Error(`expected ok for ${input}: ${result.message}`);
  return result.value;
}

function err(input: string) {
  const result = parseWindowsPath(input);
  if (result.ok) throw new Error(`expected error for ${input}`);
  return result;
}

describe("parseWindowsPath", () => {
  it("normalises drive roots and folders", () => {
    expect(ok("c:").displayPath).toBe("C:\\");
    expect(ok("C:\\")).toMatchObject({ displayPath: "C:\\", targetKind: "localVolume" });
    expect(ok(" d:/data/projects/ ")).toMatchObject({
      displayPath: "D:\\data\\projects",
      targetKind: "localFolder",
      driveLetter: "D",
    });
    expect(ok("Z:\\").targetKind).toBe("localVolume");
  });

  it("normalises UNC paths and flags administrative shares", () => {
    expect(ok("\\\\server\\share")).toMatchObject({
      displayPath: "\\\\server\\share",
      targetKind: "uncPath",
      server: "server",
      share: "share",
      administrativeShare: false,
    });
    expect(ok("//fs01.corp.example/engineering/cad/").displayPath).toBe(
      "\\\\fs01.corp.example\\engineering\\cad",
    );
    const admin = ok("\\\\host\\C$");
    expect(admin.administrativeShare).toBe(true);
    expect(admin.warnings).toHaveLength(1);
  });

  it("returns friendly errors for bad syntax", () => {
    expect(err("").code).toBe("EMPTY");
    expect(err("data\\projects").code).toBe("RELATIVE");
    expect(err("\\\\server").code).toBe("UNC_INCOMPLETE");
    expect(err("\\\\server\\").code).toBe("UNC_INCOMPLETE");
    expect(err("\\\\?\\C:\\").code).toBe("EXTENDED_PREFIX");
    expect(err("C:\\bad|name").code).toBe("INVALID_CHARS");
    expect(err("C:\\a\\..\\b").code).toBe("RELATIVE_SEGMENT");
    expect(err("C:\\trailing. ").code).toBe("TRAILING_SEPARATOR_CHARS");
    expect(err("\\\\bad server\\share").code).toBe("INVALID_CHARS");
  });
});

describe("parseExclusions", () => {
  it("splits, trims, dedupes and reports invalid entries", () => {
    const { values, errors } = parseExclusions("C:\\Windows\n\n*.tmp\nC:\\Windows\nbad|x");
    expect(values).toEqual(["C:\\Windows", "*.tmp"]);
    expect(errors).toHaveLength(1);
  });
});

describe("isSameOrInside", () => {
  it("matches case-insensitively across separators, mirroring fsops::is_same_or_inside", () => {
    expect(isSameOrInside("D:\\q", "d:/Q/2026-08-16/a.txt")).toBe(true);
    expect(isSameOrInside("D:\\q\\", "D:\\q")).toBe(true);
    expect(isSameOrInside("D:\\q", "D:\\qq\\a.txt")).toBe(false);
    expect(
      isSameOrInside(
        "\\\\fs01\\eng\\.omnispace-quarantine",
        "\\\\FS01\\ENG\\.omnispace-quarantine\\2026-01-01\\x",
      ),
    ).toBe(true);
  });
});
