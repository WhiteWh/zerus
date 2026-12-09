import { For, Show, createEffect, createMemo, createSignal } from "solid-js";
import {
  advisorBinding,
  clearAdvisor,
  inTauri,
  selectAdvisor,
  sessionReference,
  type AdvisorBinding,
} from "../../../bridge";
import { catalog, sessionRowId } from "../../../store/catalog";
import type { Session } from "../../sessions/types";
import { advisorFieldOf, advisorStateLabel, candidateScan, type CandidateCursor } from "../../sessions/advisor-view";
import { tr, trNoop } from "../../../i18n";
import { TextInput } from "../../lib/TextField";
import { Actions, Group, Row, SectionHead, Select, Status } from "./ui";

// Settings > Advisor: the per-computer advisor binding. It names the selected
// advisor session explicitly with the identity verified at its selection, never
// only an on/off switch. Resolution happens once on selection; the candidate
// list is a stably paged bounded read of the session catalog: new records
// arriving never shift the shown pages until the search or the computer
// changes. The binding's live state is the bounded catalog row of its exact
// durable session ID, never a full inspection per load.

/** The bounded number of candidate rows the picker shows per page. */
const CANDIDATE_PAGE = 50;
/** The bounded catalog read behind one page of the current search: the rows
 * a single scan page visits. "Show more" advances the cursor and reads the
 * next bounded page, so a match anywhere in the catalog is reachable page by
 * page; a sparse or no-match query still never visits more than this per
 * page. */
const CANDIDATE_SCAN = CANDIDATE_PAGE * 10;

export function AdvisorSection() {
  const [computer, setComputer] = createSignal("");
  // undefined is a failed or in-flight read; null is the explicit "none". The
  // two are never the same field value.
  const [binding, setBinding] = createSignal<AdvisorBinding | null | undefined>(undefined);
  const [loading, setLoading] = createSignal(true);
  const [query, setQuery] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  // The accumulated candidate pages, their shown slice and the scan cursor.
  const [candidates, setCandidates] = createSignal<Session[]>([]);
  const [shown, setShown] = createSignal(CANDIDATE_PAGE);
  /** The scan reached the end of the catalog: no further page adds a candidate. */
  const [scanDone, setScanDone] = createSignal(false);

  // The computers that hold sessions, beside this one. The scan reads the
  // catalog's arrival order directly: it collects a bounded set, never an
  // array of the whole catalog.
  const computers = createMemo(() => {
    const peers = new Set<string>();
    const rows = catalog.rows;
    for (const id of catalog.order) {
      const row = rows[id];
      if (row && row.computer) peers.add(row.computer);
    }
    return [...peers].sort();
  });

  // The load generation: a slow read or mutation of an older computer never
  // updates the fields after the computer selection changed.
  let generation = 0;

  const load = async (which: string) => {
    const mine = ++generation;
    // A new computer's read supersedes any in-flight mutation: the busy mark
    // belongs to the current read, never to an older computer's handler.
    setBinding(undefined);
    setBusy(false);
    setError("");
    if (!inTauri()) {
      setBinding(null);
      setLoading(false);
      return;
    }
    setLoading(true);
    try {
      const bound = await advisorBinding(which);
      if (mine === generation) setBinding(bound);
    } catch (cause) {
      // A failed read leaves the binding undefined: the field reports "Not
      // reported", never "none".
      if (mine === generation) setError(String(cause));
    } finally {
      if (mine === generation) setLoading(false);
    }
  };

  createEffect(() => {
    void load(computer());
  });

  // The scan cursor: the last catalog row id the scan read; undefined starts
  // at the catalog's beginning. `seenKeys` keeps first arrival across pages:
  // a cursor row the catalog no longer holds restarts the scan from its
  // beginning, and the accumulation keeps the already-shown rows in their
  // arrival place instead of repeating them.
  let after: CandidateCursor | undefined;
  let seenKeys = new Set<string>();

  // One bounded page of the current computer and search: the scan resumes
  // after the cursor, accumulates its matches behind the ones already shown
  // and stops at the catalog's end. The bound counts rows read, not matches
  // collected — a sparse or no-match query visits at most the bound's rows
  // per page, never the whole catalog. New records arriving are appended to
  // the catalog behind the cursor and never shift the shown pages.
  const scanNext = (which: string, needle: string) => {
    const page = candidateScan(catalog.order, catalog.rows, which, needle, CANDIDATE_SCAN, after);
    after = page.cursor;
    setScanDone(page.done);
    const fresh = page.rows.filter((row) => !seenKeys.has(row.key));
    if (!fresh.length) return;
    for (const row of fresh) seenKeys.add(row.key);
    setCandidates((current) => [...current, ...fresh]);
  };

  // The stable candidate snapshot: the catalog rows of the current computer
  // and search, taken once per change. New records arriving never shift the
  // shown pages; only a computer change, a search change, or the catalog's
  // first load re-snapshots. The loaded flag is tracked so the catalog's
  // first load re-snapshots, while the explicit comparison keeps later
  // catalog churn from shifting the shown pages.
  let snapWhich: string | null = null;
  let snapNeedle = "";
  let snapLoaded = false;
  createEffect(() => {
    const which = computer();
    const needle = query().trim().toLowerCase();
    const loaded = catalog.order.length > 0;
    if (which === snapWhich && needle === snapNeedle && loaded === snapLoaded) return;
    snapWhich = which;
    snapNeedle = needle;
    snapLoaded = loaded;
    // A new computer or search restarts the scan from the catalog's beginning.
    after = undefined;
    seenKeys = new Set();
    setScanDone(false);
    setCandidates([]);
    setShown(CANDIDATE_PAGE);
    scanNext(which, needle);
  });

  const choose = async (row: Session) => {
    const mine = generation;
    setBusy(true);
    setError("");
    try {
      const reference = await sessionReference(
        { computer: row.computer, name: row.name, run_id: row.runId || "", conversation_id: row.conversationId || "" },
        null,
      );
      const bound = await selectAdvisor(row.computer, reference);
      if (mine === generation) setBinding(bound);
    } catch (cause) {
      if (mine === generation) setError(String(cause));
    } finally {
      if (mine === generation) setBusy(false);
    }
  };

  const clear = async () => {
    const mine = generation;
    setBusy(true);
    setError("");
    try {
      await clearAdvisor(computer());
      if (mine === generation) setBinding(null);
    } catch (cause) {
      if (mine === generation) setError(String(cause));
    } finally {
      if (mine === generation) setBusy(false);
    }
  };

  // The advisor's live state is the bounded catalog row of its exact durable
  // session ID and its bound conversation — the same indexed read the session
  // cards use, so a changed conversation under the same ID is not resolved.
  // No row: the binding no longer resolves to a saved session.
  const advisorRow = createMemo(() => {
    const bound = binding();
    if (!bound) return undefined;
    // The catalog's durable-identity index holds this computer's row by its
    // exact session ID and bound conversation: one map read, never a scan of
    // the catalog. A changed conversation under the same ID is not resolved.
    const id = sessionRowId().get(
      `${computer()}\n${bound.advisor.session_id}\n${bound.advisor.conversation}`,
    );
    return id === undefined ? undefined : catalog.rows[id];
  });
  const field = createMemo(() =>
    advisorFieldOf(
      binding(),
      advisorRow()
        ? {
            identity: { name: advisorRow()!.name, agent: advisorRow()!.cmd, account: advisorRow()!.accountId || "" },
            processState: advisorRow()!.processState,
            activity: advisorRow()!.activity,
            run: advisorRow()!.runId || "",
            waits: [],
          }
        : null,
    ),
  );

  const visible = createMemo(() => candidates().slice(0, shown()));

  // "Show more" first reveals the accumulated matches beyond the shown slice,
  // then advances the scan cursor to read the next bounded page. The button
  // stays available while the scan has not reached the catalog's end, so an
  // exact match beyond the first page is reachable instead of being reported
  // as absent for good.
  const showMore = () => {
    if (visible().length < candidates().length) {
      setShown((count) => count + CANDIDATE_PAGE);
      return;
    }
    if (!scanDone()) scanNext(computer(), query().trim().toLowerCase());
  };

  return (
    <>
      <SectionHead title={trNoop("Advisor")} />
      <Group>
        <Actions>
          <Select
            value={computer()}
            label={trNoop("Computer")}
            onChange={setComputer}
            options={[{ value: "", label: tr("This computer") }, ...computers().map((peer) => ({ value: peer, label: peer }))]}
          />
        </Actions>
        <p class="set-group-hint">{tr("The advisor is an existing session on the owning computer. It is advisory: it changes no stage and satisfies no review. The connection is shown with its exact identity wherever it is used.")}</p>
        <Show when={loading()} fallback={
          <Show when={binding() !== undefined} fallback={<Row label={trNoop("advisor")}>{error() ? tr("Not reported") : tr("none")}</Row>}>
            <Row label={trNoop("advisor")}>{binding()?.advisor.name}</Row>
            <Row label={trNoop("agent")}>{binding()?.advisor.agent}</Row>
            <Row label={trNoop("account")}>{binding()?.advisor.account}</Row>
            <Row label={trNoop("state")}>{advisorStateLabel(field().state)}</Row>
          </Show>
        }>
          <Row label={trNoop("advisor")}>{tr("Reading this computer's advisor…")}</Row>
        </Show>
        <Actions>
          <button type="button" class="btn" disabled={!binding() || busy()} onClick={() => void clear()}>{tr("Clear advisor")}</button>
        </Actions>
        <Row label={trNoop("Choose an advisor")} stack wide>
          <TextInput class="field" type="search" maxLength={256} placeholder={tr("Search sessions on this computer")} value={query()} onInput={(event) => setQuery(event.currentTarget.value)} />
        </Row>
        <div class="set-advisor-candidates">
          <For each={visible()}>{(row) => (
            <button type="button" class="btn small" disabled={busy()} onClick={() => void choose(row)}>{row.name}</button>
          )}</For>
          {/* The empty claim is only the scan's own: it states that no row of
          the whole catalog matches once the cursor has reached its end,
          never while a bounded page could still hold a match. */}
          <Show when={!candidates().length && scanDone()}><p class="set-group-hint">{tr("No session on this computer matches.")}</p></Show>
          <Show when={candidates().length > visible().length || !scanDone()}>
            <button type="button" class="btn small" onClick={showMore}>{tr("Show more")}</button>
          </Show>
        </div>
        <Show when={error()}>{(text) => <Status kind="error">{text()}</Status>}</Show>
      </Group>
    </>
  );
}
