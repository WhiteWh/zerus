// Session Workflow step kinds as the tab shows them: icon and name.
import { trNoop } from "../../../i18n";
import type { KindName } from "../../../store/sessionWorkflow";

export const KIND: Record<KindName, { icon: string; label: string }> = {
  start: { icon: "play", label: trNoop("Start") },
  agent: { icon: "bot", label: trNoop("Agent") },
  command: { icon: "square-terminal", label: trNoop("Command") },
  decision: { icon: "split", label: trNoop("Decision") },
  review: { icon: "user-check", label: trNoop("Review") },
  loop: { icon: "repeat", label: trNoop("Loop") },
  for_each: { icon: "list-checks", label: trNoop("For each") },
  finish: { icon: "flag", label: trNoop("Finish") },
};

/** The palette's order. */
export const PALETTE_ORDER = ["agent", "command", "decision", "review", "loop", "for_each", "finish"] as const;
export type PaletteKind = (typeof PALETTE_ORDER)[number];
