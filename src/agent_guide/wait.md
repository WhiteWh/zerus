Wait for another session's result (hgs guide wait)

Declare a wait before assigning independent work. Prose, idleness and native
Stop never finish it. Use a fresh lowercase UUID for each operation.

Waiter
  Send request_id, producer_reference and label to hgs wait begin --json.
  Get the reference from hgs [@h] reference SESSION --json | jq -r .uri.
  Send the returned reply_ticket, your host and session name to the producer.
  Use the original request_id to recover the same declaration.

Producer
  Acknowledge with ticket fields + new request_id | hgs @WAITER_HOST wait ack --json.
  Deliver the result with hgs send (see hgs guide send).
  Finish with ticket fields + new request_id + the send's request_id as result_request_id |
    hgs @WAITER_HOST wait finish --json.

Check a missing result with hgs wait check-provider --json and wait_id on
its producer's computer. Use an acknowledged wait with the exact producer
run. A verified provider refusal records evidence and keeps the wait open.
An unreadable result cannot prove non-delivery.

A verified parent can read a fresh local Codex child's policy_advisory
with hgs parent CHILD --json and action "read", expected_run_id and
expected_conversation_id. This leaves the waits open.

Cancel an abandoned wait with hgs wait cancel --json and request_id,
wait_id, waiter_machine, expected_run_id and expected_conversation_id.
List with hgs wait list --json and expected_run_id and
expected_conversation_id. Pass next_cursor as before for older entries.

For Advisor, send the reserved advisor_request unchanged. The producer uses
its ticket's result_request_id for the guarded send. See docs/agent-coordination.md.

External CI, build and Ops results
  From the waiter, send request_id and label to hgs wait begin-external --json.
  Give only the reply_ticket to the job. Finish the turn or leave the job in the background.
  Publish ticket fields + result | hgs @WAITER_HOST wait publish-external --json.
  Send up to 2048 bytes of plain text. The exact conversation receives one
  guarded input. Repeating the same result reads its status.
  On budget_deferred, retain the result until usage refreshes, then retry it.
  On unconfirmed delivery, inspect the original before opening another wait.
