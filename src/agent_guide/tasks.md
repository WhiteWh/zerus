Tasks (hgs guide tasks)

REF: T-xxxxxx or PROJECT/T-xxxxxx. Text on stdin.

  hgs task list --stage S --limit 1..200 [--query TEXT] [--after CURSOR]
  hgs task get REF
  hgs task add [--backlog] [--position N] [--start] [--title TEXT [--request-id UUID]]
  hgs task start REF
  hgs task begin-attempt REF --attempt UUID
  hgs task control plan|execute|status --json
  hgs task report [--progress|--blocked]|comment REF
  hgs task report-attempt REF --attempt UUID [--progress|--ready|--blocked] [--considered REV]
  hgs task rename|edit REF
  hgs task move REF --position N
  hgs task stage REF todo|backlog|done
  hgs task target REF SESSION|any [--host ALIAS]
  hgs task send REF [--session SESSION [--host ALIAS]]
  hgs task handoff REF --session SESSION [--host ALIAS]
  hgs task cancel-attempt REF --attempt UUID [--reason TEXT]

Add queues. Start never resends. Accept only on person request.
For reviewed work with a missing local executor, only on person request:
  hgs task recover-execution REF --json (done, docs/reference.md)
add-reviewed requires personal review.
hgs task add-technical --start --criterion 'Acceptance check' for technical review.
ACK once as prompted. Managed: begin-attempt then pinned report UUID.
Legacy start prints report command. History-only: saved, never retry.
Success closes unless review is required. --blocked requests review. --progress updates.
Cancel/abandon only if asked. Never replay unknown delivery.
Submission transfers ownership. Plans launch none. Bind live ID to receipt.
Children never report as parent. No Pause.

Edit To do/Backlog. UUID binds original input. Files: --content-json; get first.
  hgs task review-owner REF person|technical|unspecified
Backlog/To do. Criterion on stdin except unspecified.

hgs task message REF --request-id UUID --mode queue|send|reopen|note
  --expect-dispatch ID --content-json
Get dispatch_id/executor. Queue waits for Start. Reopen leaves
Review/Done on submission. Same UUID/mode/anchor/content: receipt lookup only.
Coordinator receipts never prove child ownership.
Submitted means transport only. Unknown stays unknown.

Reviewers check scope, report and criterion.
hgs task quick-review REF --json with op verify,
history_revision, report_id, observation and evidence_reference records an
independent verdict and Done together. Ready alone cannot pass technical review.
