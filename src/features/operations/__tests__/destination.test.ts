import { describe, expect, it } from "vitest";

import { archiveFileName, pickerKindFor, pickerStartIn } from "@/features/operations/destination";

describe("pickerKindFor", () => {
  it("gives copy, move and quarantine a folder picker", () => {
    expect(pickerKindFor("copy")).toBe("folder");
    expect(pickerKindFor("move")).toBe("folder");
    expect(pickerKindFor("quarantine")).toBe("folder");
  });

  it("gives archive a save dialog", () => {
    expect(pickerKindFor("archiveZip")).toBe("archive");
  });

  it("gives rename nothing: a name is not a path", () => {
    expect(pickerKindFor("rename")).toBeNull();
    expect(pickerKindFor("recycle")).toBeNull();
    expect(pickerKindFor("permanentDelete")).toBeNull();
  });
});

describe("archiveFileName", () => {
  it("names a single item's archive after the item, without its extension", () => {
    expect(archiveFileName("D:\\data\\report.pdf", 1)).toBe("report.zip");
    expect(archiveFileName("/srv/data/photos", 1)).toBe("photos.zip");
    expect(archiveFileName("D:\\data\\photos\\", 1)).toBe("photos.zip");
  });

  it("keeps a leading dot: '.env' is a name, not an extension", () => {
    expect(archiveFileName("D:\\data\\.env", 1)).toBe(".env.zip");
  });

  it("falls back to selection.zip for many items or no path", () => {
    expect(archiveFileName("D:\\data\\report.pdf", 3)).toBe("selection.zip");
    expect(archiveFileName(undefined, 1)).toBe("selection.zip");
    expect(archiveFileName("", 1)).toBe("selection.zip");
  });
});

describe("pickerStartIn", () => {
  it("prefers what is typed over what was prefilled", () => {
    expect(pickerStartIn("folder", "D:\\typed", "D:\\default", "x.zip")).toBe("D:\\typed");
    expect(pickerStartIn("folder", "  D:\\typed  ", "D:\\default", "x.zip")).toBe("D:\\typed");
  });

  it("uses the prefilled default when the field is empty", () => {
    expect(pickerStartIn("folder", "", "D:\\default", "x.zip")).toBe("D:\\default");
    expect(pickerStartIn("folder", "   ", "D:\\default", "x.zip")).toBe("D:\\default");
  });

  it("sends nothing when there is neither, so the backend picks its own start", () => {
    expect(pickerStartIn("folder", "", "", "x.zip")).toBeNull();
  });

  it("appends the archive name to a folder so the save dialog has a default", () => {
    expect(pickerStartIn("archive", "D:\\out", "", "report.zip")).toBe("D:\\out\\report.zip");
    expect(pickerStartIn("archive", "D:\\out\\", "", "report.zip")).toBe("D:\\out\\report.zip");
    expect(pickerStartIn("archive", "", "/srv/out", "report.zip")).toBe("/srv/out/report.zip");
  });

  it("leaves a typed .zip path alone", () => {
    expect(pickerStartIn("archive", "D:\\out\\mine.zip", "", "report.zip")).toBe(
      "D:\\out\\mine.zip",
    );
    expect(pickerStartIn("archive", "D:\\out\\MINE.ZIP", "", "report.zip")).toBe(
      "D:\\out\\MINE.ZIP",
    );
  });

  it("sends just the archive name when no folder is known", () => {
    expect(pickerStartIn("archive", "", "", "report.zip")).toBe("report.zip");
  });
});
