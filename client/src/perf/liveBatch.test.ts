import { expect, it, vi } from "vitest";
import { rowOut } from "../store/testing";
import { emptyBatch } from "../types";
import { LiveBatch } from "./liveBatch";

it("attributes timings only to matching rows during synchronous application", () => {
  const timing = new LiveBatch();
  const clock = vi.spyOn(Date, "now");
  try {
    clock.mockReturnValue(10);
    timing.receive();
    clock.mockReturnValue(12);
    timing.decode();
    const b = emptyBatch();
    b.upserts.push(rowOut("remote", 1));
    b.replaces.push({ computer: "", rows: [rowOut("", 2)] });
    expect(timing.observation("remote\nrun:1")).toBeUndefined();
    clock.mockReturnValue(20);
    timing.begin(b);
    const stamp = { received: 10, decoded: 12, applying: 20 };
    expect(timing.observation("remote\nrun:1")).toEqual(stamp);
    expect(timing.observation("\nrun:2")).toEqual(stamp);
    expect(timing.observation("\nrun:1")).toBeUndefined();
    expect(timing.observation("remote\nrun:2")).toBeUndefined();
    timing.end();
    expect(timing.observation("remote\nrun:1")).toBeUndefined();
  } finally {
    clock.mockRestore();
  }
});
