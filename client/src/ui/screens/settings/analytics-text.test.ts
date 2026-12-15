import { describe, expect, it } from "vitest";
import {
  defaultRange, measure, timeText, COUNTERS, PROVIDERS, SPEECH_COUNTERS,
} from "./analytics-text";

import contract from "./fixtures/text-contracts.json";

// Protocol identifiers are frozen independently of the retired Qt UI.
// Display formatting below is exercised against synthetic report data.
const EN = "en-US";

describe("Private analytics texts", () => {
  it("keeps the analytics response identifiers", () => {
    expect(PROVIDERS).toEqual(contract.analytics.providers);
    expect(COUNTERS).toEqual(contract.analytics.agentCounters);
    expect(SPEECH_COUNTERS).toEqual(contract.analytics.speechCounters);
  });

  it("groups counts and keeps short durations distinct from zero", () => {
    expect(measure({ turn_completed: 12345 }, "turn_completed", EN)).toBe("12,345");
    expect(measure({ work_ms: 90_000 }, "work_ms", EN)).toBe("1.50 min");
    expect(measure({ queue_ms: 45 }, "queue_ms", EN)).toBe("45 ms");
    expect(measure({ processing_ms: 1170 }, "processing_ms", EN)).toBe("1.17 s");
    expect(measure({}, "work_ms", EN)).toBe("Unavailable");
    expect(timeText(1_767_312_000.999)).toBe("2026-01-02 00:00:00 UTC");
    expect(timeText(null)).toBe("Unknown");
  });

  it("uses the last 30 UTC days across month boundaries", () => {
    expect(defaultRange(Date.UTC(2026, 2, 1, 23, 30))).toEqual({ from: "2026-01-31", through: "2026-03-01" });
  });
});
