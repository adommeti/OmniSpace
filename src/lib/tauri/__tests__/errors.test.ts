import { describe, expect, it } from "vitest";

import { AppErrorException, isAppError, toAppError } from "../errors";

describe("isAppError", () => {
  it("accepts a well-formed DTO", () => {
    expect(
      isAppError({
        code: "SCAN_NOT_FOUND",
        category: "validation",
        message: "no such scan",
        retryable: false,
      }),
    ).toBe(true);
  });

  it("rejects unknown categories and missing fields", () => {
    expect(isAppError({ code: "X", category: "bogus", message: "m", retryable: false })).toBe(
      false,
    );
    expect(isAppError({ code: "X", category: "internal" })).toBe(false);
    expect(isAppError(null)).toBe(false);
    expect(isAppError("string")).toBe(false);
  });
});

describe("toAppError", () => {
  it("passes through DTOs and exceptions", () => {
    const dto = { code: "A", category: "network" as const, message: "m", retryable: true };
    expect(toAppError(dto)).toEqual(dto);
    expect(toAppError(new AppErrorException(dto))).toEqual(dto);
  });

  it("wraps Error and unknown values as internal errors", () => {
    expect(toAppError(new Error("boom"))).toMatchObject({
      code: "IPC_ERROR",
      category: "internal",
      message: "boom",
    });
    expect(toAppError(42)).toMatchObject({ code: "UNKNOWN_ERROR", category: "internal" });
    expect(toAppError("nope").message).toBe("nope");
  });
});
