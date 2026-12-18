import type { Section } from "./sections";

export interface SettingsResult {
  section: Section;
  topic?: string;
  anchor?: string;
}

const normalize = (value: string) => value.toLowerCase().replaceAll("ё", "е").replace(/[^\p{L}\p{N}]+/gu, " ").trim();

/** One result per destination. Keep English names searchable in a translated
 * UI, prefer direct labels and use the sidebar order to break ties. */
export function settingsIndex(sections: readonly Section[], translate: (label: string) => string) {
  const words = (value: string) => normalize(value + " " + translate(value));
  const index = sections.map(section => ({
    section, group: words(section.group), label: words(section.label),
    topics: section.topics.filter(topic => !topic.visible || topic.visible()).map(topic => ({
      topic, label: words(topic.label), aliases: topic.aliases ? words(topic.aliases) : "",
      names: [normalize(topic.label), normalize(translate(topic.label))],
    })),
  }));
  return (query: string): SettingsResult[] => {
    const normalized = normalize(query);
    if (!normalized) return [];
    const tokens = normalized.split(" ");
    const matches = (text: string) => tokens.every(t => text.includes(t));
    const direct: SettingsResult[] = [], exact: SettingsResult[] = [], named: SettingsResult[] = [], related: SettingsResult[] = [];
    for (const { section, label, group, topics } of index) {
      if (matches(label)) { direct.push({ section }); continue; }
      const seen = new Set<string | undefined>();
      // Prefer Analytics itself over Analytics width, and a control's label
      // over another control's alias in the same group.
      for (const rank of [exact, named, related]) for (const entry of topics) {
        const { anchor } = entry.topic;
        if (seen.has(anchor)) continue;
        if (rank === exact ? !entry.names.includes(normalized)
          : !matches(label + " " + entry.label + (rank === related ? " " + entry.aliases : ""))) continue;
        seen.add(anchor);
        rank.push({ section, topic: entry.topic.label, anchor });
      }
      if (!seen.size && matches(group)) related.push({ section });
    }
    return [...direct, ...exact, ...named, ...related];
  };
}
