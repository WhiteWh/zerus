import { For, Show, createMemo } from "solid-js";
import { tr } from "../../i18n";
import { machineCards } from "../../store/machines";
import { computerFresh } from "../../store/catalog";
import { machineFilter, stateFilter } from "../../store/ui";

/** Machine diagnostics stay outside the session/action/selection model. */
export function ListingIssues() {
  const entries = createMemo(() => {
    if (stateFilter() === "archived") return [];
    const selected = new Set(machineFilter());
    const rows: { machine: string; file: string }[] = [];
    for (const [computer, meta] of Object.entries(machineCards)) {
      const machine = computer || meta.host || "this computer";
      if (!computerFresh(computer) || (selected.size && !selected.has(machine))) continue;
      for (const issue of meta.session_issues ?? []) {
        if (issue.code !== "invalid_json" || issue.file.length > 256) continue;
        rows.push({ machine: computer || meta.host || tr("This machine"), file: issue.file });
        if (rows.length === 16) return rows;
      }
    }
    return rows;
  });
  return <Show when={entries().length}>
    <aside class="sp-listing-issues sp-reveal-notice" role="status" aria-label={tr("Damaged session data")}>
      <strong>{tr("Some saved session data is damaged. Other sessions remain available.")}</strong>
      <ul><For each={entries()}>{(entry) => <li><span>{entry.machine}</span>: <code>{entry.file}</code></li>}</For></ul>
    </aside>
  </Show>;
}
