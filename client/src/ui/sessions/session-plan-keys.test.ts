import { expect, it } from "vitest";
import { planChoices, planScope, withPlanChoice } from "./session-plan-keys";

it("keeps limits local to a computer and conversation across resumes, with a way back to the default", () => {
  const first = planScope("studio", "ses_one", "run-1");
  const second = planScope("studio", "ses_two");
  const saved = withPlanChoice(withPlanChoice("", first, "legacy"), second, "abcd1234eeee");
  expect(planChoices(saved).get(planScope("studio", "ses_one", "run-2"))).toBe("legacy");
  expect(planChoices(saved).has(planScope("other", "ses_one"))).toBe(false);
  expect([...planChoices(withPlanChoice(saved, first, ""))]).toEqual([[second, "abcd1234eeee"]]);
  expect(withPlanChoice(saved, second, "--unexpected")).toBe(saved);
  expect(planChoices("bad").size).toBe(0);
  expect(planChoices(JSON.stringify(Array.from({ length: 600 }, (_, i) => [String(i), "legacy"]))).size).toBe(512);
});
