import { For, Show, createEffect, createMemo, createResource, createSignal, on } from "solid-js";
import { tr, uiLanguage, type UiLanguage } from "../../i18n";
import { validEmoji } from "../../store/accountMarks";
import { Icon } from "../lib/icons";
import { TextInput } from "../lib/TextField";

type Entry = { glyph: string; label: string; terms: string; group: number };
const normalize = (text: string) => text.trim().toLowerCase().replaceAll("ё", "е");
const favorites = Array.from("🚀💻🛠🧠⚡🔥✨🎯🤖👾🐱🦊🐶🐼🐙🦁🦉🐳🐝🦋🌱🌵🌻🌈🌙⭐🌍🍋🍉🍇🍀☕🎨🎧🎮🎸📚💡🔑🧩💎🏠💼👑🎲💜💚🧡💙🤍");
const [recent, setRecent] = createSignal<string[]>([]);

// Only remember committed choices during this desktop run.
export function rememberEmoji(value: string) {
  if (value) setRecent(list => [value, ...list.filter(item => item !== value)].slice(0, 10));
}

// Only the active language is loaded, from the application bundle. Native
// glyphs do not depend on a CDN or expose typed searches to a service.
const catalogs = new Map<UiLanguage, Entry[]>();
async function loadEntries(language: UiLanguage): Promise<Entry[]> {
  const cached = catalogs.get(language);
  if (cached) return cached;
  const { default: data } = language === "ru" ? await import("emojibase-data/ru/compact.json") : await import("emojibase-data/en/compact.json");
  const entries = data.flatMap(({ unicode, label, tags, group }) =>
    group === undefined || group === 2 || !validEmoji(unicode) ? [] :
      [{ glyph: unicode, label, group, terms: normalize([label, ...(tags ?? [])].join(" ")) }]);
  catalogs.set(language, entries);
  return entries;
}

const groups = () => [
  { id: -1, icon: "⭐", label: tr("Quick picks") },
  { id: 0, icon: "🙂", label: tr("Smileys") },
  { id: 1, icon: "👋", label: tr("People") },
  { id: 3, icon: "🐻", label: tr("Animals and nature") },
  { id: 4, icon: "🍎", label: tr("Food and drink") },
  { id: 5, icon: "🚀", label: tr("Travel and places") },
  { id: 6, icon: "⚽", label: tr("Activities") },
  { id: 7, icon: "💡", label: tr("Objects") },
  { id: 8, icon: "💙", label: tr("Symbols") },
  { id: 9, icon: "🏁", label: tr("Flags") },
];

export default function AccountEmojiPicker(props: { value: string; busy: boolean; pick(value: string): void }) {
  const [catalog] = createResource(uiLanguage, loadEntries);
  // Reading a pending Solid resource would suspend the enclosing dialog,
  // detach it from the top layer and lose its native modal state.
  const entries = () => catalog.state === "ready" ? catalog() : [];
  const [query, setQuery] = createSignal("");
  const [group, setGroup] = createSignal(-1);
  const [focus, setFocus] = createSignal("");
  const initial = props.value;
  let grid!: HTMLDivElement;
  const quick = createMemo(() => {
    const byGlyph = new Map(entries().map(item => [item.glyph, item]));
    return [...new Set([initial, ...recent(), ...favorites].filter(Boolean))].map(glyph =>
      byGlyph.get(glyph) ?? { glyph, label: glyph, terms: "", group: -1 });
  });
  const results = createMemo(() => {
    const term = normalize(query());
    const all = entries();
    if (!term) return group() === -1 ? quick() : all.filter(item => item.group === group());
    if (validEmoji(term)) return [all.find(item => item.glyph === term) ?? { glyph: term, label: term, terms: "", group: -1 }];
    const words = term.split(/\s+/);
    // The first result is also the Enter shortcut. Prefer the actual name
    // over a keyword on another emoji (rocket vs astronaut, for example).
    const rank = (item: Entry) => normalize(item.label) === term ? 0 : item.terms.startsWith(term) ? 1 : 2;
    return all.filter(item => words.every(word => item.terms.includes(word))).sort((a, b) => rank(a) - rank(b));
  });
  const tabStop = createMemo(() => {
    const rows = results();
    return [focus(), props.value].find(value => rows.some(item => item.glyph === value)) ?? rows[0]?.glyph;
  });
  createEffect(on([query, group], () => {
    setFocus("");
    grid.scrollTop = 0;
  }));
  function move(event: KeyboardEvent) {
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    const buttons = [...grid.querySelectorAll<HTMLButtonElement>("button")];
    const index = buttons.findIndex(item => item === event.target);
    if (index < 0) return;
    const columns = Math.max(1, buttons.filter(item => item.offsetTop === buttons[0].offsetTop).length);
    const target = { ArrowLeft: index - 1, ArrowRight: index + 1, ArrowUp: index - columns,
      ArrowDown: index + columns, Home: 0, End: buttons.length - 1 }[event.key];
    if (target === undefined) return;
    event.preventDefault();
    buttons[Math.min(buttons.length - 1, Math.max(0, target))]?.focus();
  }
  return <div class="am-picker">
    <div class="am-search">
      <Icon name="search" size={15} />
      <TextInput class="field" id="am-emoji" type="search" value={query()} disabled={props.busy}
        placeholder={tr("Search or paste an emoji")} aria-label={tr("Search or paste an emoji")} maxLength={64}
        onInput={e => setQuery(e.currentTarget.value)}
        onKeyDown={e => {
          if (e.isComposing) return;
          if (e.key === "ArrowDown" || e.key === "Enter") {
            e.preventDefault();
            const first = grid.querySelector<HTMLButtonElement>("button");
            if (e.key === "Enter") first?.click();
            else first?.focus();
          } else if (e.key === "Escape" && query()) { e.preventDefault(); e.stopPropagation(); setQuery(""); }
        }} />
    </div>
    <div class="am-categories" role="group" aria-label={tr("Emoji categories")}>
      <For each={groups()}>{category =>
        <button type="button" class="am-category" disabled={props.busy} aria-pressed={!query().trim() && group() === category.id}
          aria-label={category.label} title={category.label} onClick={() => { setQuery(""); setGroup(category.id); }}>
          {category.icon}
        </button>}
      </For>
    </div>
    <div class="am-grid" ref={grid} role="listbox" aria-label={tr("Emoji")} onKeyDown={move}>
      <For each={results()} fallback={<span class="am-none muted" role="status">{catalog.loading ? tr("Loading…") : tr("No matching emoji")}</span>}>
        {item => <button type="button" class="am-option" role="option" aria-selected={props.value === item.glyph}
          aria-label={item.label} title={item.label} disabled={props.busy} tabIndex={tabStop() === item.glyph ? 0 : -1}
          onFocus={() => setFocus(item.glyph)} onClick={() => props.pick(item.glyph)}>{item.glyph}</button>}
      </For>
    </div>
    <Show when={catalog.error}><span class="muted">{tr("Emoji catalog unavailable. Paste an emoji in the search field.")}</span></Show>
  </div>;
}
