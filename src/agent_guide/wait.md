Wait for another session's result (hgs guide wait)

Declare a wait when your work depends on a result from an independent
session. Prose, an idle agent or a native Stop never completes one. Requests
need a lowercase canonical UUID: uuidgen | tr A-F a-f.

Waiter, before sending the assignment:
  echo '{"request_id":"UUID","producer_reference":"zerus://...","label":"Review the patch"}' |
    hgs wait begin --json
  The producer reference comes from hgs [@h] reference SESSION --json | jq -r .uri
  Keep request_id to retry the same declaration. Send the producer the
  response's reply_ticket, your host and your session name with the task.

Producer, after receiving a ticket:
  acknowledge:  ticket fields + new request_id | hgs @WAITER_HOST wait ack --json
  deliver the result with hgs send to the waiter's session (hgs guide send),
  then finish:  ticket fields + new request_id + result_request_id (that
                send's request_id) | hgs @WAITER_HOST wait finish --json

Check a missing result from the waiting session on the producer's computer:
  hgs wait check-provider --json with the wait_id.
  Use an acknowledged wait with an exact producer run. A verified provider
  policy refusal records one observation for the parent. The wait stays open
  for its original result. Preserve prior results and continue independent work.
  A transient error or an unreadable result cannot prove non-delivery.

For a fresh, locally supervised Codex child, its verified parent can read one
session-level policy_advisory with hgs parent CHILD --json and
action "read", expected_run_id and expected_conversation_id for the child.
The advisory identifies a native event. It leaves all waits as they are.

Cancel an abandoned wait: hgs wait cancel --json with request_id, wait_id,
waiter_machine, expected_run_id and expected_conversation_id.
List open and settled waits: hgs wait list --json with expected_run_id and
expected_conversation_id; pass next_cursor as before for older entries.

External CI, build and Ops results:
  From the waiting session, send request_id and a short label to
  hgs wait begin-external --json. Give only the reply_ticket to the job.
  Finish the turn or leave the job in the background. The job waits for
  completion or a meaningful change outside the model.
  Publish once: ticket fields + result | hgs @WAITER_HOST wait publish-external --json
  Result is plain text, at most 2048 bytes. The exact active conversation
  receives one guarded input. Repeating the same result reads its status.
  On budget_deferred, retain the result and publish again after usage refresh.
  On unconfirmed delivery, inspect the original before opening another wait.
