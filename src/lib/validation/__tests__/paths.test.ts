import { describe, expect, it } from "vitest";

import type { VolumeKind } from "@/lib/tauri";

import { isSameOrInside, parseExclusions, parseWindowsPath, recycleBinFor } from "../paths";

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

describe("recycleBinFor", () => {
  const kind = (letter: string): VolumeKind => {
    const table: Record<string, VolumeKind> = {
      C: "fixed",
      E: "removable",
      Z: "mapped",
      F: "optical",
    };
    return table[letter] ?? "unknown";
  };

  it("is present on a local fixed or removable volume, mirroring recycle::recycle_bin_for", () => {
    expect(recycleBinFor("C:\\Users\\a.txt", kind)).toBe("present");
    expect(recycleBinFor("\\\\?\\C:\\Users\\a.txt", kind)).toBe("present");
    expect(recycleBinFor("E:\\a.txt", kind)).toBe("present");
    expect(recycleBinFor("c:\\lower.txt", kind)).toBe("present");
  });

  it("is absent on a share, a mapped drive or a device path", () => {
    expect(recycleBinFor("\\\\fs01\\eng\\a.txt", kind)).toBe("absent");
    expect(recycleBinFor("\\\\?\\UNC\\fs01\\eng\\a.txt", kind)).toBe("absent");
    expect(recycleBinFor("Z:\\archive\\a.txt", kind)).toBe("absent");
    expect(recycleBinFor("F:\\iso\\a.txt", kind)).toBe("absent");
    expect(recycleBinFor("G:\\a.txt", kind)).toBe("absent");
    expect(recycleBinFor("\\\\.\\PhysicalDrive0", kind)).toBe("absent");
    expect(recycleBinFor("\\\\?\\Volume{0000}\\a.txt", kind)).toBe("absent");
  });

  it("says nothing about a path with no Windows shape", () => {
    expect(recycleBinFor("relative\\a.txt", kind)).toBe("unknown");
    expect(recycleBinFor("/tmp/a.txt", kind)).toBe("unknown");
  });
});
