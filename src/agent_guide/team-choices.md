Team choices (hgs guide team-choices)

A lead can ask the owner about reversible presentation choices for an active
team task. Keep working on independent tasks while waiting.

  hgs team evidence --team TEAM --node 7 --json

Use revision and active_attempt (generation, attempt) from that read.
Use a fresh request UUID. Send JSON on stdin to hgs team ask-owner --json

  {"team":"TEAM","request_id":"UUID","expected_revision":42,
   "node":7,"generation":1,"attempt":"ATTEMPT_UUID",
   "question":{"mode":"routine","kind":"placement","subject":"saved cards",
    "options":[
     {"id":"tab","value":{"style":"separate_tab"}},
     {"id":"above_form","value":{"style":"above","target":"the new card form"}}
    ],"recommended":"above_form"}}

The card asks "Where should saved cards appear?" The owner can choose a
separate tab or placement above the new card form. The latter is recommended.
Supply two to four distinct alternatives. Use short lower-case IDs with
underscores and simple noun phrases. The service builds all display text.

  placement  above/below/inside with target, separate_tab, sidebar
  ordering   ascending/descending with field
  grouping   group_by with field, ungrouped
  layout     list, grid, table

Use mode manual to wait for the person. Only mode routine with an exact
recommended ID and explicit team delegation can have a policy deadline.
Never put sensitive data, permission, trust, irreversible actions or personal
approvals here. A choice is a design preference only. Never run option text.

  hgs team choices --pending --json
  hgs team choices --limit 20 --json
  hgs team inbox
  hgs team current

The lead reads chosen_id and source (person or team_policy). The holder
sees choices in current. Check the task and attempt. Superseded means
no answer. A deadline alone is never an answer. Do not decide a card for
the owner or infer a recommendation. Review and acceptance still apply.
