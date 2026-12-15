# Desktop settings

Open Settings from the rail or with the Open Settings command. The catalog
groups pages by what you want to change. Group headings do not add another
level to click through.

| Group | Sections in order | Where to look |
| --- | --- | --- |
| Interface | Appearance, Keyboard, Voice input | Language, theme, widths, usage indicator, motion, shortcuts, microphone and recognition providers |
| Workspace | Sessions, Worktrees, Processes, Mobile connection | List behavior, account labels, child sessions, questions, cleanup rules, process refresh intervals and phone pairing |
| Agents and models | Agents, Agent Teams, Model servers, Claude Code backend | Agent previews, teams, server connections and the optional backend |
| Automation | Automatic approvals, Automatic recovery | Approval rules and journal, failure handling and retry delays |
| System | Storage, Background service, Updates, About | Analytics and downloaded files, service controls and diagnostics, release channel and installed versions |

**Search settings** matches section and group names, common control labels
and aliases. For example, search for `Qwen`, `microphone`, `token budget` or
`migration`. English terms also work in the Russian interface. Enter opens
the first result. Down moves to the results, and Escape clears the query.
A result for a specific group scrolls to it and outlines it. In Keyboard,
the separate search matches commands and their assigned shortcuts.

Use Up, Down, Home and End to move between sections, then Enter or Space to
open one. Browsing the catalog leaves the active page and its drafts in place.
Switching pages can close an editor. Apply changes before leaving a page that
has an Apply or Save button.

## Scope and compatibility

The catalog does not change where a setting is saved. For example, Worktrees
uses the selected computer, while motion preferences apply to this desktop.
The phone notification policy remains shared. Windows startup is under
Background service. A macOS login item repair, when offered, appears in
Updates. The rail version opens About, which also links to Background service.

## Review and maintenance

The previous list had 16 entries in inherited Qt order. It put service actions
inside About, used Workspace as the heading of Mobile connection, and separated
two related motion controls. Moving focus through the list could also start
reads on intermediate pages. The new catalog has 17 pages in five groups.
Background service has its own page, and both motion controls are in Appearance.

Keep route IDs, labels, order and search topics together in
[`sections.ts`](../client/src/ui/screens/settings/sections.ts). The search
index uses static labels and aliases only. It never reads settings values,
credentials, session history or remote catalogs. Initial reads belong to the
mounted page. An explicit request to reopen the active page can refresh it.
Selecting a search match on that page preserves its form.

Existing section IDs remain valid. The legacy `analytics` and `antigravity`
section parameters resolve to Storage and Agents respectively. An unknown
section opens Appearance. The [client checks](../client/README.md#desktop-settings-catalog)
cover navigation, search, section headings and layout.
