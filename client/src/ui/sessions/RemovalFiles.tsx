import { For, Show, createSignal, onCleanup, onMount } from "solid-js";
import { terminationFolderFiles, terminationFolderSummary } from "../../bridge";
import { tr } from "../../i18n";
import { Dropdown } from "../lib/Dropdown";
import { Icon } from "../lib/icons";
import { TextInput } from "../lib/TextField";
import { formatDataSize } from "../screens/settings/files-size";
import type { FilePage, FileQuery, FolderPreview } from "./termination-offer";
import { InspectionDialog } from "./InspectionDialog";

/** Owned offers have a separate, time-sensitive program permit. An optional
 * summary must neither refresh nor retain that permit while files are read. */
export function OwnedFolderFiles(props: { id: string; path: string }) {
  const [data, setData] = createSignal<FolderPreview>();
  const [failed, setFailed] = createSignal(false);
  onMount(() => { void terminationFolderSummary(props.id).then(setData, () => setFailed(true)); });
  return <Show when={data()} fallback={<Show when={failed()} fallback={<p role="status">{tr("Checking local files…")}</p>}>
    <FileSummary id={props.id} path={props.path} />
  </Show>}>{v => <FileSummary id={props.id} path={props.path} data={v()} />}</Show>;
}

/** Short Git status groups entire ignored or untracked folders into one entry.
 * Never call these counts individual files. */
export function FileSummary(props: { data?: FolderPreview; id: string; path: string }) {
  const [open, setOpen] = createSignal(false);
  return <div class="removal-files">
    <Show when={props.data} fallback={<span class="warn">{tr("File counts unavailable")}</span>}>{v => <>
      <div class="removal-counts" aria-label={tr("Files and folders")} title={tr("Git counts a whole folder as one entry.")}>
        <span classList={{warn: !!v().changes}}>{tr("Changed")} <b>{v().changes}</b></span>
        <span classList={{warn: !!v().untracked}}>{tr("Untracked items")} <b>{v().untracked}</b></span>
        <span classList={{warn: !!v().ignored_count && !v().generated_only}}>
          <Show when={v().ignored_count && !v().generated_only}><Icon name="triangle-alert" size={13} /></Show>
          {v().generated_only && v().ignored_count ? tr("Generated") : tr("Ignored by Git")} <b>{v().ignored_count}</b>
          <Show when={v().ignored_count && !v().incomplete}> ({v().ignored_size})</Show>
        </span>
      </div>
      <Show when={v().incomplete}><span class="warn">{tr("File check incomplete")}</span></Show>
    </>}</Show>
    <button class="btn small" type="button" onClick={e => { e.currentTarget.focus({ preventScroll: true }); setOpen(true); }}>{tr("View files…")}</button>
    <Show when={open()}><FileInspector id={props.id} path={props.path} close={() => setOpen(false)} /></Show>
  </div>;
}

const kindLabel = (kind: string) => {
  switch (kind) {
    case "changed": return tr("Changed");
    case "untracked": return tr("Untracked items");
    case "ignored": return tr("Ignored by Git");
    case "mixed": return tr("Mixed");
    default: return tr("All types");
  }
};

export function FileInspector(props: { id: string; path: string; close(): void }) {
  const [query, setQuery] = createSignal<FileQuery>({ folder: "", kind: "all", sort: "name", search: "", flat: false, offset: 0 });
  const [page, setPage] = createSignal<FilePage>();
  const [error, setError] = createSignal("");
  const [search, setSearch] = createSignal("");
  let timer: ReturnType<typeof setTimeout> | undefined;
  let closed = false, running = false, queued = false;
  // A slow peer cannot build a queue of searches. Publish only the latest read.
  const read = async () => {
    if (running) { queued = true; return; }
    running = true;
    const request = query();
    try {
      const result = await terminationFolderFiles(props.id, request);
      if (closed || query() !== request) return;
      if ("changed" in result) setError(tr("Files changed. Refresh to start again."));
      else if (result.offset !== request.offset || result.limit !== 100 || !Number.isSafeInteger(result.total)
        || result.total < result.offset || result.total > 200_000 || !Array.isArray(result.items)
        || result.items.length !== Math.min(result.total - result.offset, result.limit)
        || !result.items.every(f => typeof f?.path === "string" && f.path && typeof f.folder === "boolean"
          && ["changed", "ignored", "untracked", "mixed"].includes(f.kind) && Number.isSafeInteger(f.files)
          && (f.bytes === null || typeof f.bytes === "number" && f.bytes >= 0))
        || !result.stamp || request.stamp && result.stamp !== request.stamp) throw Error();
      else setPage(result);
    } catch {
      if (!closed && query() === request) setError(tr("Could not read the file list. Refresh or check the folder on its computer."));
    } finally {
      running = false;
      if (queued && !closed) { queued = false; void read(); }
    }
  };
  function update(patch: Partial<FileQuery>, delay = 0) {
    clearTimeout(timer);
    queued = false;
    setError("");
    setPage(undefined);
    setQuery(q => ({ ...q, offset: 0, stamp: undefined, ...patch }));
    if (delay) timer = setTimeout(read, delay);
    else void read();
  }
  function navigate(folder: string) {
    setSearch("");
    update({ folder, search: "", flat: false });
  }
  onMount(() => void read());
  onCleanup(() => { closed = true; clearTimeout(timer); });
  const folder = () => query().folder;
  const flat = () => query().flat || !!query().search;
  const name = (path: string) => folder() ? path.slice(folder().length + 1) : path;
  return <InspectionDialog title={tr("Local changes and ignored files")} close={props.close}>
    <div class="ri-tools">
      <TextInput class="field" placeholder={tr("Search paths in this folder")} aria-label={tr("Search paths in this folder")}
        maxLength={240} value={search()} onInput={e => { setSearch(e.currentTarget.value); update({ search: search() }, 240); }} />
      <Dropdown class="field" aria-label={tr("File type")} value={query().kind} onChange={kind => update({ kind })}
        options={["all", "changed", "untracked", "ignored"].map(value => ({ value, label: kindLabel(value) }))} />
      <Dropdown class="field" aria-label={tr("Sort by")} value={query().sort} onChange={sort => update({ sort })}
        options={[{ value: "name", label: tr("Name") }, { value: "largest", label: tr("Largest first") }, { value: "smallest", label: tr("Smallest first") }]} />
    </div>
    <div class="ri-location">
      <button class="icon-btn" aria-label={tr("Up one level")} disabled={!folder()} onClick={() => navigate(folder().split("/").slice(0,-1).join("/"))}><Icon name="arrow-up" size={16} /></button>
      <button class="icon-btn" aria-label={tr("Worktree root")} title={props.path} onClick={() => navigate("")}><Icon name="folder" size={16} /></button>
      <bdi dir="auto" class="ell mono" title={props.path}>{folder() || props.path}</bdi>
      <button class="btn small" aria-pressed={flat()} disabled={!!query().search} onClick={() => update({flat: !query().flat})}>{flat() ? tr("Show folders") : tr("Show all files")}</button>
      <button class="icon-btn" aria-label={tr("Refresh")} onClick={() => update({})}><Icon name="refresh-cw" size={15} /></button>
    </div>
    <div class="ri-scroll" aria-busy={!error() && !page()}>
      <Show when={page()} keyed fallback={<p class="ri-empty" role="status">{error() || tr("Loading…")}</p>}>{result =>
        <Show when={result.items.length} fallback={<p class="ri-empty">{tr("No matching files.")}</p>}>
          <table><thead><tr><th>{tr("Path")}</th><th>{tr("State")}</th><th>{tr("Size")}</th></tr></thead>
          <tbody><For each={result.items}>{item => <tr>
            <td class="mono" title={item.path}><Show when={item.folder} fallback={<bdi>{name(item.path)}</bdi>}>
              <button type="button" class="ri-folder" onClick={() => navigate(item.path)}>
                <Icon name="folder" size={15} /><bdi>{name(item.path)}</bdi><span>({item.files})</span><Icon name="chevron-right" size={13} />
              </button>
            </Show></td>
            <td classList={{warn:item.kind !== "ignored"}}>{kindLabel(item.kind)}</td>
            <td>{item.bytes === null ? "—" : formatDataSize(item.bytes)}</td>
          </tr>}</For></tbody></table>
        </Show>
      }</Show>
    </div>
    <div class="dlg-foot">
      <span class="hint" role="status"><Show when={page()}>{p => tr("%1–%2 of %3", String(p().total ? p().offset + 1 : 0), String(p().offset + p().items.length), String(p().total))}</Show></span>
      <button class="icon-btn" aria-label={tr("Previous page")} disabled={!page()?.offset} onClick={() => update({offset: page()!.offset - page()!.limit, stamp: page()!.stamp})}><Icon name="chevron-left" size={16} /></button>
      <button class="icon-btn" aria-label={tr("Next page")} disabled={!page() || page()!.offset + page()!.limit >= page()!.total} onClick={() => update({offset: page()!.offset + page()!.limit, stamp: page()!.stamp})}><Icon name="chevron-right" size={16} /></button>
      <button class="btn primary" type="button" onClick={props.close}>{tr("Close")}</button>
    </div>
  </InspectionDialog>;
}
