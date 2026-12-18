# Android chat after four hours offline

Reviewed on 2026-12-18 at `4454338d8`. The follow-up tested local changes based on `dffe1b230`. Scope is a live parent session at the latest message on a phone. The bot has a new answer when the person returns.

## Cold display follow-up

A second pass addressed the slow saved-text observation below. The client
prepares one recent encrypted entry while restoring the private index, avoids
a trip back to the UI thread between decryption and decoding for other rows,
and measures the opening position on the first layout. A restored Android
task can reopen one exact live parent via a digest of its target. The usual
selection, verification and read-position checks still apply.

In five interleaved pairs on the same emulator, the median time from row
selection to the first Compose draw of the saved answer fell from **567 ms
to 224 ms**. Draw times in run order were 518, 533, 567, 591 and 708 ms
with the previous cache path, and 218, 212, 224, 234 and 279 ms with early
preparation. Neither path waited for a live result to draw the cached reply.
The median list time from launch was 1,481 and 1,484 ms respectively.
The fixture logged a timestamp immediately after drawing the synthetic reply
and exercised the original accessibility check separately. The latter requires
walking the UI tree and reported medians of 964 and 850 ms. The median time
to fresh accessible text was 1,506 and 1,502 ms. Drawing a bubble and
accessibility finding it are different measurements.

## Initial follow-up results

**The median wait for a fresh reply in a retained chat fell from 3.92 s to 1.40 s.** The app starts a read on return, shares an in-flight check and can retry early when connectivity returns. A retained draft remains editable. Stale data loses its authority to send or answer. The current age is sampled on return. While typing, the navigation controls move off the last message.

| Simulated Android scenario | Baseline fresh reply | Updated fresh reply | Updated first membership GET | Updated first inspect POST |
| --- | ---: | ---: | ---: | ---: |
| Retained chat | 3,917 ms | 1,397 ms | 40 ms | 186 ms |
| First membership request fails once | 8,989 ms | 1,775 ms | 39 ms | 599 ms |
| Reopen row after process restart | 2,023 ms | 1,489 ms | 23 ms | 156 ms |
| Error already present before Home | 6,933 ms | 1,482 ms | 41 ms | 223 ms |
| Retained chat, slower transfer | 6,255 ms | 1,540 ms | 36 ms | 179 ms |
| Retained chat, older gateway response | 3,917 ms | 1,983 ms | 48 ms | 203 ms |

These are three-run medians for the first three rows and single controls thereafter. The retained fresh measurements were 1,397, 1,388 and 1,411 ms. Observing the prior text through accessibility took longer in the retained case (91 to 158 ms) and especially when reopening from disk (654 to 1,313 ms). In one disk run fresh verification had already arrived at the first successful text check. This check accepts either old or new text. It cannot establish the exact time of first paint. After process death the app still opens the list, which took a median 1,442 ms before opening a row. A faster cold display remains a separate opportunity.

**Replaying the same 28 reads reduced serialized encrypted results by 95.49%.** The [conditional inspection projector](../../services/mobile/connector/src/encrypted_runtime/chat_sync.rs) ran in order on the original receipts in memory. Both variants were sealed and opened with temporary V2 identities. The comparison used the same request ID length and envelope metadata sizes. No real messages went to the emulator. Each omitted stream was restored from the preceding reconstructed result and the result compared to the full input with the documented process inventory deferral. All 28 matched. The first read had an empty base. Later reads reused 125 of 135 possible fields.

| Same request count | Original | Conditional streams and compression |
| --- | ---: | ---: |
| Total compact receipt bytes | 14,860,473 | 655,188 |
| Total sealed envelope bytes | 19,834,956 | 894,574 |
| Median sealed envelope bytes | 707,616 | 13,035 |
| First sealed envelope bytes | 711,074 | 223,103 |

The [wire change](../../services/mobile/connector/README.md#conditional-chat-inspections) requires both endpoints. These totals exclude HTTP, membership, polling, retries and any separate process detail requests. They do not measure carrier usage. The connector still runs a full bounded native inspection and journals its result. The phone still reconciles the reconstructed view. A separate idle check observed three requests and nine receipt polls through ten seconds after the fresh reply, down from six requests and 18 polls. This reduction is excluded from the byte comparison.

The Android fixture kept the original request delays and four-hour clock step. A loopback helper applied the Rust projector to synthetic data before the test transport sealed it. The repetitive synthetic text compresses unusually well, so simulated body time used at least 37,291 bytes for a changed retained reply, 223,103 bytes for a cold read and 13,035 bytes for an idle check, based on the replay. The older gateway control used the original full body delay. In a separate test the emulator had airplane mode on at return, failed two reads and accepted typing. The first inspection POST followed disabling airplane mode by 1,379 ms. The same draft remained in the open editor when the fresh reply appeared. A separate demand check retrieved all 250 synthetic process rows. No test issued a mutation.

## Baseline measurements

The following sections describe the original review at `4454338d8`. Line numbers refer to that revision. The first delay was local. The first network check started at 2.03 s. One transient failure stretched the wait to 8.99 s. An immediate refresh through the existing API brought the median down to 2.14 s under the same simulated link.

Times below are milliseconds from requesting foreground return, or from opening a row for a new process. The first four rows use independent medians over three runs per condition. The remaining rows are individual controls. The app ran its Android V2 encrypted request and receipt paths against a local test transport.

| Scenario | Old text visible | First membership GET | First inspect POST | New text visible |
| --- | ---: | ---: | ---: | ---: |
| Retained chat | 91 | 2,030 | 2,147 | 3,917 |
| First membership request fails once | 217 | 2,033 | 7,211 | 8,989 |
| Reopen row after process restart | 654 | 28 | 161 | 2,023 |
| Retained chat, request refresh on resume | 298 | 106 | 291 | 2,143 |
| Error already present before Home, online at return | 126 | 5,036 | 5,158 | 6,933 |
| Retained chat, slower transfer | 134 | 2,032 | 2,150 | 6,255 |
| Slower transfer, immediate refresh | 241 | 91 | 226 | 4,319 |
| Retained large chat, immediate refresh with one new event only | 238 | 82 | 217 | 1,374 |
| Tiny two-message fixture, normal timer | 108 | 2,031 | 2,153 | 3,167 |
| Tiny fixture, immediate refresh | 175 | 91 | 226 | 1,402 |
| Immediate refresh, one failure, explicit retry after 190 ms | 466 | 88 | 541 | 2,375 |

- The normal retained runs took 3,915 to 4,058 ms. In one representative run the first membership call started at 2,027 ms, POST reached the fixture at 2,147 ms, the result body became available at 3,624 ms, the model included the new text by 3,857 ms and accessibility saw it at 3,917 ms. The median result verification/opening stage was 55 ms. This includes journal work. The UI and decoding deserve attention, especially after process death. The initial foreground wait alone exceeded the time spent after the response body arrived.
- The fresh-process fixture restored a list, with no row selected, in a median 1,580 ms from activity launch. Opening the row as soon as the list was visible gave a paired median of 2,289 ms to the saved message and 3,603 ms to the new reply from launch, excluding human selection time. Startup, opening an existing row and returning to a retained activity have distinct costs.
- The refresh control used `refreshActivity(explicit = true)` after resume. It still incurred the existing timer and the regular permission checks. Its first old-text observation was slower. A production change should prioritize displaying retained text and reset the next poll deadline to avoid a second check immediately after the first.
- The 1,374 ms run used the full old fixture but returned only one new message and synthetic metadata with a 1 ms body delay. This measures the potential benefit of a smaller response. The control does not implement a production delta protocol or prove it can reconcile all fields.
- An unchanged V2 chat left open for ten seconds after the fresh reply made five additional full requests. Including the initial read, six POSTs and 18 receipt GETs were observed in 14.1 s. The fixture logged no mutation or attachment reads.
- With plain V1 receipts and the same large fixture the retained, transient-error and row-reopen medians were 3,776, 8,811 and 1,864 ms. These are comparison runs with a different transport path. The experiment does not isolate a universal encryption overhead.

## Why the return feels unpredictable

All Android file references below are relative to [the app package](../../mobile/android/app/src/main/java/app/zerus/mobile).

1. **The read loop starts by waiting.** [MainActivity.kt, lines 231–268](../../mobile/android/app/src/main/java/app/zerus/mobile/MainActivity.kt#L231) restarts the STARTED collector, joins any retained read, then sleeps for the remainder of two seconds with a 200 ms minimum. On error it sleeps five seconds. An open native question takes the separate five-second path. Returning to the list also starts with a five-second timer. The selected chat has no connectivity-restored trigger. The six-second task refresh can already be reading the catalog before an errored chat retries.
2. **The same old text can have different controls.** A retained screen kept `activityVerified` through STOP and resume, including the period before the first request. The test saw an enabled send arrow. A disk reopen cleared verification and showed an information icon for the same draft. A failed read also clears verification. Typing worked and the draft survived the fresh result. [MainActivity.kt, lines 1586–1681](../../mobile/android/app/src/main/java/app/zerus/mobile/MainActivity.kt#L1586) explains the block only on tap. No real send, approval or queue operation was attempted. An enabled button alone says nothing about whether the server would accept a message.
3. **The status can lag behind the screen.** [ConversationStatusUi.kt, lines 61–78](../../mobile/android/app/src/main/java/app/zerus/mobile/ConversationStatusUi.kt#L61) samples time every 30 s. [LoadingGate.kt](../../mobile/android/app/src/main/java/app/zerus/mobile/LoadingGate.kt) delays ordinary progress for five seconds. On the accelerated four-hour clock step the previous age label could still say “Updated just now” during the return. When the Activity stayed stopped through a 32-second timer tick after the clock change, the correct “Updated 4 h ago” appeared. The shorter test therefore does not establish a stale time label after a real multi-hour sleep. A disk reopen instead showed “Refreshing…” over saved messages. With the keyboard open, navigation arrows covered part of the last bubble, and separate context and cache details sat between the answer and the editor. The context cache describes the model's state, a separate concept from the phone's stored messages.
4. **Opening a different screen is materially different.** [ZerusViewModel.kt, lines 3311–3375](../../mobile/android/app/src/main/java/app/zerus/mobile/ZerusViewModel.kt#L3311) already starts the cache read and the inspection independently. The display cache is bounded to 20 entries, 20 MiB in total, 1 MiB per raw entry and seven days. A four-hour gap alone does not expire it. The recent view does not automatically request full history. A saved older position can trigger an additional around-cursor read. Opening from a notification waits for catalog resolution at lines 3427 and 2934. That path was inspected in code only.

## Payload evidence

One bounded, read-only sample from the local connector journal contained **28 completed inspect records for one conversation in 73.6 seconds**. The client platform cannot be established from those records. The interval is between first and last request creation. Only aggregate values are retained.

| Metric | Observed value |
| --- | ---: |
| Median interval between requests | 2.40 s |
| Median encrypted journal creation to delivery marker | 660 ms |
| Median compact UTF-8 result | 530,054 B |
| Median stored encrypted envelope | 707,616 B |
| Sum of encrypted envelopes | 19,834,956 B |
| Adjacent pairs repeating all five message fields | 20 of 27 |
| Median proportion of compact result occupied by identical top-level values | 70.4% |

The delivery marker includes connector handling and result disposition. It can also be recorded for a dropped or refused result. Envelope sizes are stored serialized result sizes. Neither a phone download counter nor tap-to-screen network latency can be inferred from them. At a hypothetical 2 Mbit/s, 707,616 bytes alone take 2.83 seconds to transfer once.

Median compact sizes in that series were about 154 kB for processes, 109 kB for message events, 87 kB for events, 86 kB for provider messages, 67 kB for user message bodies and 13 kB for attachment messages. One response had 128 process rows with 63 kB of command strings. Process items varied across all 27 pairs. The five message fields were compared by parsed value. **One adjacent pair kept the event cursor while a separate message field changed.** Skipping all work on an unchanged event cursor would miss a real update.

The retained sample had attachment descriptors and no `attachment_read` records in the interval. No inline data URI for an image or long base64 string was found in the inspect data. [AttachmentViewer.kt, line 379](../../mobile/android/app/src/main/java/app/zerus/mobile/AttachmentViewer.kt#L379) opens ordinary attachments on tap. Video posters can be inline. The evidence supports keeping media independent of the text path. It gives no reason to prioritize parallel image downloads as the first fix.

A separate convenience sample used local `hgs 1.60.0` on 20 tracked live sessions (19 Codex, one Claude), in catalog order. Each read was sequential and results were measured as compact UTF-8 JSON. No user text or identifiers were exported. This is a CLI comparison before connector framing.

| Read | Median size | Median elapsed |
| --- | ---: | ---: |
| Current inspection | 340,162 B | 138 ms |
| Repeat, unchanged cursor | 340,161 B | 139 ms |
| Current inspection plus `--after` at that cursor | 285,495 B | 133.5 ms |
| Current inspection plus `--skip-processes` | 200,244 B | 42.5 ms |

The event list was empty in all 20 cursor reads. Other fields still dominated. Skipping processes was a diagnostic control. The product still needs the exact current background-work status and action evidence.

[RelayApi.kt, line 252](../../mobile/android/app/src/main/java/app/zerus/mobile/RelayApi.kt#L252) issues a fresh request ID and sends no cursor for a live parent. [The connector](../../services/mobile/connector/src/execute.rs#L1157) accepts an optional cursor and calls the current-read CLI when supported. [Inspection bounding](../../services/mobile/connector/src/inspection.rs#L88) limits oversized results. [ZerusViewModel.kt, line 1459](../../mobile/android/app/src/main/java/app/zerus/mobile/ZerusViewModel.kt#L1459) still parses, merges and serializes each result for accounting and schedules display-cache encoding. These operations already use background dispatchers. [EncryptedRelay.kt, lines 250 and 304](../../mobile/android/app/src/main/java/app/zerus/mobile/EncryptedRelay.kt#L250) checks membership before POST and overlaps receipt retrieval with fresh membership verification. The result remains protected until verified.

## Original recommendations and acceptance checks

1. **Start a single read on foreground return and network recovery.** Reuse a suitable in-flight read for that exact target. On a recovered network preempt the idle delay and the old error backoff. Debounce reconnects and schedule subsequent polls from the new check. Keep an older reading position, draft, cursor, selection and keyboard stable. Treat a network callback as an opportunity to verify. Require fresh target and question evidence for protected actions. Never replay a send of uncertain outcome. First goal on this fixture is a membership request within 200 ms of resume and a median fresh reply under 2.3 s on the normal link.
2. **Make unchanged reads small.** Add a negotiated, authenticated revision for the displayed conversation and independent versions for status, questions and the current-read evidence. Cover changes to provider replies, edits, queued sends, attachment metadata and removals, including updates without a new event cursor. A matching revision should allow a small unchanged result. A mismatch or gap should return bounded recent changes or a bounded replacement. Load detailed process rows on demand and retain the exact background status. Keep an explicit fallback for older peers. Avoid repeating full parsing and persistence on unchanged results. Use the existing result signal where available and adapt idle polling without slowing active replies.
3. **Restore the last chat locally and explain verification inline.** When restoring the same task and exact workspace, show the saved tail and its age as early as possible. Let the person type immediately. Update the age on resume. During verification explain the send state adjacent to the text, preserve the draft and make the transition to “Send” obvious. Keep process, model context and cache details behind a single disclosure. Move floating history controls away from the latest bubble with the keyboard open. Keep navigation through a notification safe if a session has changed identity.
4. **Validate on an actual Android release build.** Measure foreground to local text, first network operation, fresh text, usable send, payload bytes and duplicate reads separately. Exercise a long Doze interval, a process restart, a missing cache, an expired route, an input question, a burst beyond the retained window and a reconnect during typing. Check that a read never misattributes replies, drops messages or duplicates delivery. Compare p50 and p95 on physical devices before setting release targets.

## Method and limits

A dedicated API 35 x86_64 emulator ran a debug build at 1080 × 2400, 420 dpi, four vCPUs and 3 GiB RAM. The experiment extended `MobileActivityLatencySmokeInstrumentation` in a temporary copy. It kept the real Activity, view model, Compose, encrypted local store, V2 membership checks, Android crypto and receipt journal. An OkHttp interceptor served a synthetic workspace with one computer and one session. The test simulated a four-hour wall-clock gap while stopped or between seed and launch processes. This did not reproduce four hours of Android Doze, radio reconnection, TLS setup, route expiry, production server load or a physical phone's rendering speed.

The large fixture returned 506,583 ASCII characters of compact inspection data, including 100 event rows, 45 message-event rows, 100 provider rows and process-sized synthetic metadata. A queued receipt became available 660 ms after POST response, calibrated to the connector sample. Each HTTP exchange added 90 ms of delay. The final body added 566 ms or 2,830 ms, approximating 10 or 2 Mbit/s for the observed median envelope. A single failure returned an I/O error after 60 ms. The synthetic relay did not advertise the optional result stream, so the client used timed receipt polling. A representative warm run made one membership check before POST and three overlapping membership and receipt checks. The production stream may shorten polling.

A fresh reply counted only once present in the verified model and visible to Android accessibility. The old-text check used accessibility too. These are upper bounds on first paint. The test did not submit user messages. Screenshot runs with keyboard actions were separate from the timing medians. Small samples and debug overhead limit absolute predictions. The connector journal, CLI sample and synthetic Android timings answer different questions and must not be added together.
