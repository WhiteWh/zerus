Start a session (hgs guide launch)

  hgs [@h] AGENT DIRECTORY --new -n TAG -d --launch-id "$(uuidgen)" -- "first prompt"

- AGENT is claude, codex or kimi. DIRECTORY is an absolute path there
  or a project from hgs [@h] project ls. For dsh or opencode omit -- and
  the prompt. These API sessions print a ready message and open in Zerus.
- Inside a session, -d (detach) is required. Terminals print "hgs: started NAME".
  Without --new a name may be reused. Resume never adopts the launcher.
- New sessions use a fresh identity and the target's default AGENT account
  or --account ID. Resume never replays text after --. Kimi gets one guarded
  send after startup. Review stopped or uncertain launch_prompt in inspect.
- Early exits appear in hgs [@h] ls --json under ended_launches with launch_id,
  exit code and last screen lines. Answer a folder or hook trust prompt only
  at the person's request (a standing one counts) or for a member of a team
  whose confirm_trust setting is on.
- Settings > Automatic approvals > Child sessions on the target computer
  defaults to Trusted startup with no folders selected. For selected
  folders the launcher can confirm folder trust and, in Trusted startup,
  Codex's installed Zerus hooks. Remote launches need
  mutual configured peers and reverse SSH. This choice never authorizes
  you to answer any remaining prompt, including a project hook review.
- A proven live terminal caller becomes the parent of local launches
  (including API agents) and terminal forks. To adopt a local child, get RUN
  and CONVERSATION from hgs inspect SESSION and run
    jq -n --arg run RUN --arg conv CONVERSATION \
      '{expected_run_id:$run, expected_conversation_id:$conv, action:"adopt"}' |
      hgs parent SESSION --json
  "read" shows the link, "clear" removes it. Adopt defaults to process proof.
- DeepSeek/OpenCode shells may claim a parent on new launches with
  --parent "$(hgs self --json | jq -c .parent_identity)" or pass that object
  as parent on adopt. Durable ID, run and conversation must match a live local
  session. "claimed" grants no authority. --parent refuses existing sessions.
  Peers need claimed-parent-v1 and a parent live there.

  hgs [@h] resume SESSION -d          restore a Saved conversation
  hgs [@h] fork SESSION -n TAG -d     branch into a new conversation
