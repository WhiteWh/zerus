Work in an agent team (hgs guide team)

Zerus assigns ready tasks to free members. Read notices with {} | hgs team inbox --json.
Work only on your hgs team current task. Other task numbers are references.
Send JSON on stdin. Use a fresh lowercase UUID as request_id and reuse it on retry.

Report once when done. Describe changes and checks. A progress line is interim.
  {"request_id":"UUID","team":"ID","task":N,"attempt":"ATTEMPT","text":"..."} |
    hgs @LEAD team report --json

With Project Tools, run hgs team current --json with team and attempt. Read
messages[0].text and use the report template with hgs team report --json (no @LEAD).
After a lost reply, check current before resending. For hgs team recover --json
give team, attempt, a fresh request_id and original_request_id.
Attach a job from the reported revision with result_job. Owners, reviewers and QA
use hgs team result --json with team, task, attempt, request_id, result (the report
request ID) and kind (diff, log or artifact). Include the relative path for an
artifact. Its bytes are in data_base64.

Clean up only your own temporary builds, extra CARGO_TARGET_DIRs, worktrees and
packages. Keep your target. Use rmdir for a node_modules junction.

A question goes through hgs team ask, never a report. Your attempt stays open.
  {"request_id":"UUID","team":"ID","attempt":"ATTEMPT","text":"..."} | hgs team ask --json
  {"request_id":"UUID","to":"lead","text":"...","urgent":true} | hgs team message --json
Park for CI, installs or cards (hgs guide team-park). Never poll or sleep.
  {"label":"x","minutes":15} | hgs team expect --json
Report a job past its estimate with expect. Pulse for the lead (500 characters per part):
  {"attempt":"ATTEMPT","done":"...","next":"...","blocked":"..."} | hgs team note --json

Start with hgs team lore find and hgs guide code. See hgs guide team-run and team-tests
for builds and tests, hgs guide team-lead for planning.
With QA operate rights and an owner rule, use hgs team create --json under scratch_root
(default <team folder>/.qa-scratch). You lead under parent caps without a plan card.
Zerus stops the scratch team when the task is decided.
Performance comparisons alternate binaries. Open an archive stub to read one report.
