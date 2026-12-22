use super::*;
use crate::composer::send::SendReply;
use crate::composer::send::tests::{Fake, ready, send_hub_on, send_hub_with, state};
use crate::composer::tests::{dir, drafts, hold, session, until};
use crate::composer::{ComposerView, Job, SessionRef, lock};
use serde_json::{Value, json};
use zerus_client_core::attachments::MAX_ATTACHMENTS;

fn target_session(agent: &str) -> SessionRef {
    SessionRef {
        name: format!("{agent}/sample-project/review"),
        ..session()
    }
}

#[test]
fn verified_clear_retires_waiting_head_and_keeps_same_editor_for_the_successor() {
    for restore in [true, false] {
        let root = dir("cleared-waiting");
        let store = drafts(&root);
        let (c, fake) = send_hub_on(&store);
        let original = SessionRef {
            computer: String::new(),
            session_id: Some("11111111-1111-4111-8111-111111111111".into()),
            ..target_session("codex")
        };
        lock(&fake.row).session_id.clone_from(&original.session_id);
        let editor = present(&c, &fake, &original, "codex");
        let queued = enqueue(&c, "Original waiting message");
        let request_id = &queued.waiting_in_zerus[0].request_id;
        let successor = SessionRef { conversation_id: "conv-after-clear".into(), ..original.clone() };
        {
            let mut row = lock(&fake.row);
            row.conversation_id = Some(successor.conversation_id.clone());
            row.phase = Some("idle".into());
        }
        c.open(Some(successor.clone()));
        let mut detail = details(&successor, "codex", false, Some(false));
        detail["conversation_id"] = json!(successor.conversation_id);
        detail["codex_clear_send"] = json!({
            "id": "22222222-2222-4222-8222-222222222222", "name": original.name,
            "session_id": original.session_id, "run_id": original.run_id,
            "predecessor": original.conversation_id, "reset": true, "successor": successor.conversation_id,
        });
        let mut observed = state(detail.clone());
        observed.activity[0].computer = zerus_client_core::ComputerId::local();
        c.observe(&observed);
        settle_next(&c, &fake, &store, detail.clone());
        settle_next(&c, &fake, &store, detail);

        assert_eq!(c.current().unwrap().handle, editor.handle);
        let view = c.current().unwrap();
        c.edit(view.handle, view.rev + 1, view.text_epoch, "New editor text".into(), 15, 15);
        store.flush();
        let view = c.current().unwrap();
        let binding = view.cleared_waiting.expect("verified waiting predecessor");
        let (tx, rx) = oneshot::channel();
        c.remove_waiting_intent(
            view.handle, request_id, Some(WaitingRemovalIntent::Cleared { binding, restore }), tx,
        );
        let resolved = rx.blocking_recv().unwrap().unwrap();
        assert_eq!(resolved.handle, editor.handle);
        assert!(resolved.waiting_in_zerus.is_empty());
        assert!(resolved.ordinary_send_block.is_none());
        assert_eq!(
            resolved.text,
            if restore { "New editor text\n\nOriginal waiting message" } else { "New editor text" }
        );
        assert!(lock(&fake.calls).is_empty(), "Restore and Remove send nothing");
        let target = successor.clone();
        *lock(&fake.outcome) = Box::new(move |_, id| Outcome::Done {
            receipt: json!({"status":"submitted","request_id":id, "name":target.name,
                "run_id":target.run_id, "conversation_id":target.conversation_id,"transport":"terminal"}),
            cleanup: None,
        });
        let reply = c.send_message(
            resolved.handle, resolved.rev + 1, resolved.text_epoch, resolved.text, 15, 15,
        );
        assert!(matches!(reply, SendReply::Accepted { waiting: false, .. }));
        let _ = until(&c, |view| view.waiting_in_zerus.is_empty());
        let calls = lock(&fake.calls);
        let sent: Vec<_> = calls.iter().filter(|(_, action, _)| matches!(action, Action::SendWhenIdle { .. })).collect();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0.conversation_id, successor.conversation_id);
        assert_ne!(sent[0].2, *request_id);
    }
}

fn details(target: &SessionRef, agent: &str, is_busy: bool, pending: Option<bool>) -> Value {
    let mut value = ready();
    value["name"] = json!(target.name);
    if let Some(id) = &target.session_id {
        value["session_id"] = json!(id);
    }
    value["agent"] = json!(agent);
    value["activity"] = json!(if is_busy { "busy" } else { "idle" });
    value["phase"] = json!(if is_busy { "tool" } else { "idle" });
    value["guarded_idle_send"] = json!(true);
    if agent == "claude" {
        value["claude_outbox_supported"] = json!(true);
    }
    if dsh_agent(agent) {
        value["dsh_outbox_supported"] = json!(true);
        value["dsh_outbox_ready"] = json!(!is_busy);
    }
    if let Some(pending) = pending {
        value["previous_message_pending"] = json!(pending);
    }
    value
}

fn native_queue_details(target: &SessionRef, agent: &str) -> Value {
    let mut value = details(target, agent, true, Some(true));
    if agent == "opencode" {
        value["opencode_busy_outbox_supported"] = json!(true);
    } else {
        value["dsh_busy_outbox_supported"] = json!(true);
        value["dsh_busy_outbox_ready"] = json!(true);
    }
    value["input_queue"] = json!({"id":"earlier-native"});
    value["pending_questions"] = json!([]);
    value
}

fn present(c: &Composers, fake: &Fake, target: &SessionRef, agent: &str) -> ComposerView {
    let mut row = lock(&fake.row);
    row.name.clone_from(&target.name);
    row.agent = if agent == "dsh" { "deepseek" } else { agent }.into();
    row.process_state = "running".into();
    row.phase = Some("tool".into());
    drop(row);
    c.open(Some(target.clone()));
    let mut observed = state(details(target, agent, true, Some(true)));
    if target.computer.is_empty() {
        observed.activity[0].computer = zerus_client_core::ComputerId::local();
    }
    c.observe(&observed);
    until(c, |view| view.loaded && view.offers_outbox)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn observe_unresolved(c: &Composers, fake: &Fake, held: &ComposerView) {
    lock(&fake.row).catalog_source = Some(("original".into(), 1, 1));
    let request = held.waiting_in_zerus[0].request_id.clone();
    assert_eq!(
        c.check_delivery(held.handle, &request, |_, _, _, _| None),
        DeliveryObservation::Unresolved
    );
    assert!(c.lock().composers[&held.key].delivery_check.is_some());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn restore_refused_unless_save_is_successful(
    c: &Composers,
    held: &ComposerView,
    original: &str,
    expected_text: &str,
) {
    use sha2::{Digest, Sha256};
    let folder = format!("{:x}", Sha256::digest(held.key.as_bytes()));
    let paths = [
        c.0.store.root().join(&folder).join("draft.json"),
        c.0.store.root().join("outbox").join(&folder).join("queue.json"),
    ];
    let snapshot = || {
        paths
            .iter()
            .map(|path| {
                (
                    std::fs::read(path).unwrap(),
                    std::fs::metadata(path).unwrap().modified().unwrap(),
                )
            })
            .collect::<Vec<_>>()
    };
    let before = snapshot();
    for (saving, failed) in [(true, false), (false, true)] {
        {
            let mut hub = c.lock();
            let composer = hub.composers.get_mut(&held.key).unwrap();
            composer.saving = saving;
            composer.save_failed = failed;
        }
        let binding = c.skip_waiting_binding(&c.lock()).unwrap();
        let (tx, rx) = oneshot::channel();
        c.remove_waiting_intent(
            held.handle,
            original,
            Some(WaitingRemovalIntent::SkipUnknown { binding, restore: true }),
            tx,
        );
        assert_eq!(rx.blocking_recv().unwrap().unwrap_err(), BUSY);
        c.0.store.flush();
        assert_eq!(snapshot(), before);
        let unchanged = c.current().unwrap();
        assert_eq!(unchanged.text, expected_text);
        assert_eq!(unchanged.waiting_in_zerus[0].request_id, original);
        assert_eq!(unchanged.waiting_in_zerus.len(), 2);
    }
    let mut hub = c.lock();
    let composer = hub.composers.get_mut(&held.key).unwrap();
    composer.saving = false;
    composer.save_failed = false;
}

fn enqueue(c: &Composers, text: &str) -> ComposerView {
    let view = c.current().unwrap();
    let reply = c.send_message(
        view.handle,
        view.rev + 1,
        view.text_epoch,
        text.into(),
        0,
        0,
    );
    let SendReply::Accepted {
        view,
        waiting: true,
    } = reply
    else {
        panic!("expected a draft accepted into the local queue");
    };
    *view
}

#[test]
fn queued_views_carry_complete_russian_and_english_text_beside_the_preview() {
    for (length, prefix, fill) in [
        (600, "English ", "x"),
        (6000, "English ", "x"),
        (600, "Русский ", "я"),
        (6000, "Русский ", "я"),
    ] {
        let text = format!("{prefix}{}", fill.repeat(length - prefix.chars().count()));
        let entry = Entry {
            request_id: "78456006-9c7c-4ee9-bab7-893489a3a29a".into(),
            queued_at: None,
            delivery_in_composer: false,
            target: Target {
                computer: String::new(),
                name: "codex/example".into(),
                run_id: "run".into(),
                conversation_id: "conversation".into(),
            },
            catalog_key: "catalog".into(),
            draft_key: "draft".into(),
            text: format!(" \n{text}\n "),
            attachments: Vec::new(),
            state: State::Waiting,
        };
        let expected_preview = format!("{}…", text.chars().take(240).collect::<String>());
        let mut composer = Composer::new(1, "draft".into());
        composer.outbox.push(entry.clone());
        let rows = view(&composer, "draft", None, 100.0, 0);
        assert!(rows[0].requires_confirmation);
        assert_eq!(rows[0].text, text);
        assert_eq!(rows[0].preview, expected_preview);
        let receipt = TerminalReceiptView::from_original(&entry, 100.0);
        assert_eq!(receipt.text, text);
        assert_eq!(receipt.preview, expected_preview);
    }
}

fn settle_next(
    c: &Composers,
    fake: &Fake,
    store: &zerus_client_core::drafts::DraftStore,
    inspected: Value,
) {
    *lock(&fake.inspected) = Some(inspected);
    let now = {
        let mut clock = lock(&fake.now);
        *clock += 4.0;
        *clock
    };
    c.tick_outbox(now);
    store.flush();
}

#[test]
fn attachment_refusal_is_cleared_on_enqueue() {
    let root = dir("outbox-attachment-refusal");
    let store = drafts(&root);
    let (c, fake) = send_hub_on(&store);
    let view = present(&c, &fake, &target_session("codex"), "codex");
    let files = (0..MAX_ATTACHMENTS)
        .map(|n| {
            let path = root.join(format!("{n}.txt"));
            std::fs::write(&path, format!("file {n}")).unwrap();
            path
        })
        .collect();
    c.attach_paths(view.handle, files, Default::default());
    let full = until(&c, |v| v.attachments.len() == MAX_ATTACHMENTS && !v.attaching);
    assert!(!full.status_error);
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01";
    c.paste_image(view.handle, png.to_vec(), Default::default());
    let draft = until(&c, |v| !v.attaching);
    assert!(draft.status_error);
    assert_eq!(draft.status, "Attach up to 32 files per message.");

    let send = |epoch| c.send_message(draft.handle, draft.rev, epoch, draft.text.clone(), 0, 0);
    assert!(matches!(send(draft.text_epoch - 1), SendReply::Busy));
    let unchanged = c.current().unwrap();
    assert_eq!(unchanged.status, draft.status);
    assert_eq!(unchanged.attachments.len(), MAX_ATTACHMENTS);

    let SendReply::Accepted { view, .. } = send(unchanged.text_epoch) else {
        panic!("expected all accepted files to be queued");
    };
    assert_eq!(view.waiting_in_zerus[0].attachments.len(), MAX_ATTACHMENTS);
    assert!(view.attachments.is_empty() && view.text.is_empty());
    assert!(!view.status_error, "{}", view.status);
    assert_ne!(view.status, draft.status);
    assert!(!c.current().unwrap().status_error);
}

#[test]
fn sending_only_text_clears_a_failed_paste_without_any_attached_files() {
    let root = dir("outbox-failed-paste");
    let (c, fake) = send_hub_on(&drafts(&root));
    let view = present(&c, &fake, &target_session("codex"), "codex");
    c.paste_image(view.handle, Vec::new(), Default::default());
    let draft = until(&c, |v| !v.attaching);
    assert!(draft.status_error && draft.attachments.is_empty());
    let SendReply::Accepted { view, .. } = c.send_message(
        draft.handle,
        draft.rev + 1,
        draft.text_epoch,
        "text only".into(),
        0,
        0,
    ) else {
        panic!("expected the text to be queued");
    };
    assert_eq!(view.waiting_in_zerus[0].text, "text only");
    assert!(!view.status_error, "{}", view.status);
    assert_ne!(view.status, draft.status);
}

#[test]
fn ordinary_send_accepts_a_busy_draft_without_native_input() {
    for agent in ["codex", "kimi", "opencode", "claude", "dsh"] {
        let root = dir("ordinary-send-busy");
        let (c, fake) = send_hub_on(&drafts(&root));
        let target = target_session(agent);
        let view = present(&c, &fake, &target, agent);
        c.send_message(
            view.handle,
            view.rev + 1,
            view.text_epoch,
            "queued by Send".into(),
            0,
            0,
        );
        c.0.store.flush();
        let saved = zerus_client_core::drafts::read_draft(c.0.store.root(), &view.key);
        assert_eq!(saved.draft.outbox.len(), 1);
        assert_eq!(saved.draft.outbox[0].text, "queued by Send");
        assert_eq!(saved.draft.outbox[0].target.name, target.name);
        assert!(saved.draft.draft.text.is_empty());
        assert!(lock(&fake.calls).is_empty());
    }
}

#[test]
fn ordinary_terminal_send_offers_while_working_and_never_overtakes_an_unknown_head() {
    for agent in ["claude", "kimi"] {
        let root = dir("busy-native-terminal-outbox");
        let store = drafts(&root);
        let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
        let target = target_session(agent);
        present(&c, &fake, &target, agent);
        let mut inspect = details(&target, agent, true, Some(false));
        inspect["terminal_native_accept_supported"] = json!(true);
        inspect["input_queue"] = json!({"id":"native-earlier"});
        let mut idle = inspect.clone();
        idle["activity"] = json!("idle");
        assert_eq!(terminal_native_route(agent, &idle), agent == "claude");
        c.observe(&state(inspect.clone()));
        *lock(&fake.outcome) = Box::new(|_, _| Outcome::Uncertain {
            detail: "The original acknowledgement was lost".into(),
        });
        let editor = c.current().unwrap();
        c.edit(editor.handle, editor.rev + 1, editor.text_epoch, "Offer now".into(), 9, 9);
        let before = until(&c, |view| view.offers_native_queue && view.can_send);
        assert!(matches!(c.send_message(before.handle, before.rev + 1, before.text_epoch,
            "Offer now".into(), 0, 0), SendReply::Accepted { waiting: false, .. }));
        let held = until(&c, |view| view.waiting_in_zerus[0].state == State::Unknown);
        let request = held.waiting_in_zerus[0].request_id.clone();
        assert!(held.text.is_empty());
        let later = enqueue(&c, "After the uncertain original");
        assert_eq!(later.waiting_in_zerus[1].state, State::Waiting);
        settle_next(&c, &fake, &store, inspect);
        let calls = lock(&fake.calls);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].2, request);
        assert!(matches!(&calls[0].1, Action::SendWhenNativeAccepts { text, .. } if text == "Offer now"));
    }
}

#[test]
fn guarded_claude_send_keeps_terminal_commands_in_the_exact_editor_draft() {
    let root = dir("guarded-claude-terminal-command");
    let store = drafts(&root);
    let (c, fake) = send_hub_on(&store);
    let target = target_session("claude");
    let view = present(&c, &fake, &target, "claude");
    let mut inspect = details(&target, "claude", true, Some(false));
    inspect["terminal_native_accept_supported"] = json!(true);
    c.observe(&state(inspect));
    let file = root.join("context.txt");
    std::fs::write(&file, b"synthetic attachment").unwrap();
    c.attach_paths(view.handle, vec![file], Default::default());
    let attached = until(&c, |v| v.attachments.len() == 1 && v.can_send);
    let files = c.lock().composers[&attached.key].draft.attachments.clone();
    let reference = &files[0].reference;
    let name = target.name.clone();
    *lock(&fake.outcome) = Box::new(move |_, id| Outcome::Done {
        receipt: json!({"status":"submitted","request_id":id,"name":name,
            "run_id":"run-1","conversation_id":"conv-1"}),
        cleanup: None,
    });

    for command in ["  /fixture-review", "\t!fixture-shell"] {
        let before = c.current().unwrap();
        let text = format!("{command} {reference}");
        let response = c.send_message(before.handle, before.rev + 1, before.text_epoch,
            text.clone(), 12, 3);
        assert!(matches!(response, SendReply::Notice { text, error: true }
            if text.contains("in Terminal")), "terminal command must be refused before queue admission");
        let after = c.current().unwrap();
        assert_eq!((&after.text, after.position, after.anchor), (&text, 12, 3));
        assert_eq!(after.text_epoch, before.text_epoch + 1);
        assert_eq!(after.attachments, attached.attachments);
        assert!(after.waiting_in_zerus.is_empty());
        store.flush();
        let saved = zerus_client_core::drafts::read_draft(store.root(), &after.key);
        assert_eq!(saved.draft.draft.text, text);
        assert_eq!(saved.draft.draft.attachments, files);
        assert!(saved.draft.outbox.is_empty());
        assert!(lock(&fake.calls).is_empty());
    }

    // A nested absolute path is ordinary message text, not a slash command.
    let plain = format!("/work/example/context.txt uses {reference}");
    let before = c.current().unwrap();
    let response = c.send_message(before.handle, before.rev + 1, before.text_epoch,
        plain.clone(), 0, 0);
    let SendReply::Accepted { view, waiting: false } = response else {
        panic!("expected the normal guarded offer for the replacement draft");
    };
    let original = &view.waiting_in_zerus[0];
    until(&c, |v| v.waiting_in_zerus.is_empty());
    let calls = lock(&fake.calls);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].2, original.request_id);
    assert!(matches!(&calls[0].1, Action::SendWhenNativeAccepts { text, attachments }
        if text == &plain && attachments == &files));
}

#[test]
fn skipping_unknown_head_preserves_followers_without_reoffering_original() {
    let root = dir("skip-unknown-head");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let target = target_session("claude");
    present(&c, &fake, &target, "claude");
    let mut inspected = details(&target, "claude", true, Some(false));
    inspected["terminal_native_accept_supported"] = json!(true);
    c.observe(&state(inspected.clone()));
    *lock(&fake.outcome) = Box::new(|_, _| Outcome::Uncertain {
        detail: "The original acknowledgement was lost".into(),
    });
    let editor = c.current().unwrap();
    c.edit(editor.handle, editor.rev + 1, editor.text_epoch, "Same text".into(), 9, 9);
    let before = until(&c, |view| view.offers_native_queue && view.can_send);
    c.send_message(before.handle, before.rev + 1, before.text_epoch, "Same text".into(), 0, 0);
    let held = until(&c, |view| view.waiting_in_zerus.first().is_some_and(|row| row.state == State::Unknown));
    let original = held.waiting_in_zerus[0].request_id.clone();
    let later = enqueue(&c, "Same text");
    let follower = later.waiting_in_zerus[1].request_id.clone();
    let draft = c.current().unwrap();
    c.edit(draft.handle, draft.rev + 1, draft.text_epoch, "Editable next draft".into(), 4, 4);
    store.flush();
    let binding = c.skip_waiting_binding(&c.lock()).unwrap();
    // Model an already-settled transition before the delayed confirmation reaches Rust.
    // Use the real durable queue writer; the rejected action must perform no write.
    let mut waiting = c.lock().composers[&held.key].outbox.clone();
    waiting[0].state = State::Waiting;
    let (saved, saved_rx) = oneshot::channel();
    store.save_outbox(&held.key, waiting.clone(), move |result| { let _ = saved.send(result); });
    saved_rx.blocking_recv().unwrap().unwrap();
    {
        let mut hub = c.lock();
        let current = hub.composers.get_mut(&held.key).unwrap();
        current.outbox = waiting.clone();
        current.outbox_revision += 1;
    }
    store.flush();
    use sha2::{Digest, Sha256};
    let folder = format!("{:x}", Sha256::digest(held.key.as_bytes()));
    let paths = [store.root().join(&folder).join("draft.json"),
        store.root().join("outbox").join(&folder).join("queue.json")];
    let snapshot = || paths.iter().map(|path| (
        std::fs::read(path).unwrap(), std::fs::metadata(path).unwrap().modified().unwrap()
    )).collect::<Vec<_>>();
    let files_before = snapshot();
    let changes_before = c.0.changes.load(std::sync::atomic::Ordering::SeqCst);
    let check_before = c.lock().composers[&held.key].queue_check_at;
    let revision_before = c.lock().composers[&held.key].outbox_revision;
    let (tx, rx) = oneshot::channel();
    c.remove_waiting_intent(held.handle, &original,
        Some(WaitingRemovalIntent::SkipUnknown { binding, restore: false }), tx);
    assert!(rx.blocking_recv().unwrap().is_err());
    store.flush();
    assert_eq!(c.lock().composers[&held.key].outbox, waiting);
    assert_eq!(snapshot(), files_before, "a refused Skip wrote queue/draft data");
    assert_eq!(c.0.changes.load(std::sync::atomic::Ordering::SeqCst), changes_before,
        "a refused Skip woke the changed/outbox notification path");
    assert_eq!(c.lock().composers[&held.key].queue_check_at, check_before);
    assert_eq!(c.lock().composers[&held.key].outbox_revision, revision_before);
    assert_eq!(lock(&fake.calls).len(), 1);
    assert_eq!(c.current().unwrap().text, "Editable next draft");

    // A fresh explicit confirmation of the exact Unknown head uses the same save/ticker.
    waiting[0].state = State::Unknown;
    let (saved, saved_rx) = oneshot::channel();
    store.save_outbox(&held.key, waiting.clone(), move |result| { let _ = saved.send(result); });
    saved_rx.blocking_recv().unwrap().unwrap();
    {
        let mut hub = c.lock();
        let current = hub.composers.get_mut(&held.key).unwrap();
        current.outbox = waiting;
        current.outbox_revision += 1;
    }
    let binding = c.skip_waiting_binding(&c.lock()).unwrap();
    let (tx, rx) = oneshot::channel();
    c.remove_waiting_intent(held.handle, &original,
        Some(WaitingRemovalIntent::SkipUnknown { binding, restore: false }), tx);
    let removed = rx.blocking_recv().unwrap().unwrap();
    assert_eq!(removed.waiting_in_zerus.len(), 1);
    assert_eq!(removed.waiting_in_zerus[0].request_id, follower);
    assert_eq!(removed.text, "Editable next draft");
    assert_eq!(lock(&fake.calls).len(), 1);
    store.flush();
    let saved = zerus_client_core::drafts::read_draft(store.root(), &removed.key);
    assert_eq!(saved.draft.outbox.len(), 1);
    assert_eq!(saved.draft.outbox[0].request_id, follower);
    let name = target.name.clone();
    *lock(&fake.outcome) = Box::new(move |_, id| Outcome::Done {
        receipt: json!({"status":"submitted","request_id":id,"name":name,"run_id":"run-1",
            "conversation_id":"conv-1","queued":true}), cleanup: None,
    });
    settle_next(&c, &fake, &store, inspected);
    until(&c, |view| view.waiting_in_zerus.is_empty());
    let calls = lock(&fake.calls);
    assert_eq!(calls.iter().map(|call| call.2.as_str()).collect::<Vec<_>>(), vec![original.as_str(), follower.as_str()]);
    assert_eq!(c.current().unwrap().text, "Editable next draft");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn skip_and_restore_appends_the_original_without_reusing_its_request_or_sending() {
    let root = dir("skip-restore-draft");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let target = SessionRef { computer: String::new(), ..target_session("claude") };
    present(&c, &fake, &target, "claude");
    let mut inspected = details(&target, "claude", true, Some(false));
    inspected["terminal_native_accept_supported"] = json!(true);
    let mut observation = state(inspected);
    observation.activity[0].computer = zerus_client_core::ComputerId::local();
    c.observe(&observation);
    *lock(&fake.outcome) = Box::new(|_, _| Outcome::Uncertain {
        detail: "The original acknowledgement was lost".into(),
    });
    let original_path = root.join("original.txt");
    std::fs::write(&original_path, b"original file").unwrap();
    let initial = c.current().unwrap();
    c.attach_paths(initial.handle, vec![original_path], Default::default());
    let attached = until(&c, |view| view.attachments.len() == 1);
    let original_text = format!("Original request {}", attached.attachments[0].reference);
    let before = until(&c, |view| view.offers_native_queue && view.can_send);
    c.send_message(before.handle, before.rev + 1, before.text_epoch, original_text, 0, 0);
    let held = until(&c, |view| view.waiting_in_zerus.first().is_some_and(|row| row.state == State::Unknown));
    let original = held.waiting_in_zerus[0].request_id.clone();
    let later = enqueue(&c, "Later queued message");
    let follower = later.waiting_in_zerus[1].request_id.clone();
    let existing_path = root.join("existing.txt");
    std::fs::write(&existing_path, b"existing file").unwrap();
    c.attach_paths(later.handle, vec![existing_path], Default::default());
    let existing = until(&c, |view| view.attachments.len() == 1);
    let existing_text = format!("Keep current {}", existing.attachments[0].reference);
    c.edit(
        existing.handle,
        existing.rev + 1,
        existing.text_epoch,
        existing_text.clone(),
        0,
        0,
    );
    store.flush();
    observe_unresolved(&c, &fake, &held);
    restore_refused_unless_save_is_successful(&c, &held, &original, &existing_text);
    let binding = c.skip_waiting_binding(&c.lock()).unwrap();
    let (tx, rx) = oneshot::channel();
    c.remove_waiting_intent(held.handle, &original,
        Some(WaitingRemovalIntent::SkipUnknown { binding, restore: true }), tx);
    let restored = rx.blocking_recv().unwrap().unwrap();
    assert_eq!(
        restored.text,
        "Keep current [File #1]\n\nOriginal request [File #2]"
    );
    assert_eq!(restored.attachments.len(), 2);
    assert_eq!(restored.attachments[0].bytes, 13);
    assert_eq!(restored.attachments[1].bytes, 13);
    assert_eq!(restored.waiting_in_zerus.len(), 1);
    assert_eq!(restored.waiting_in_zerus[0].request_id, follower);
    assert_eq!(lock(&fake.calls).len(), 1);
    store.flush();
    let saved = zerus_client_core::drafts::read_draft(store.root(), &restored.key);
    assert_eq!(saved.draft.draft.text, restored.text);
    assert_eq!(saved.draft.draft.attachments.len(), 2);
    assert_eq!(saved.draft.outbox.len(), 1);
    assert_eq!(saved.draft.outbox[0].request_id, follower);

    let sent = enqueue(&c, &restored.text);
    let replacement = sent.waiting_in_zerus[1].request_id.clone();
    assert_ne!(replacement, original);
    assert_ne!(replacement, follower);
    assert_eq!(sent.waiting_in_zerus[1].attachments.len(), 2);
    assert_eq!(lock(&fake.calls).len(), 1);
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[test]
fn restore_without_native_delivery_checks_is_explicitly_refused() {
    let root = dir("skip-restore-unsupported");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let target = target_session("claude");
    present(&c, &fake, &target, "claude");
    let mut inspected = details(&target, "claude", true, Some(false));
    inspected["terminal_native_accept_supported"] = json!(true);
    c.observe(&state(inspected));
    *lock(&fake.outcome) = Box::new(|_, _| Outcome::Uncertain {
        detail: "The original acknowledgement was lost".into(),
    });
    let before = until(&c, |view| view.offers_native_queue);
    c.send_message(before.handle, before.rev + 1, before.text_epoch, "Original".into(), 0, 0);
    let held = until(&c, |view| view.waiting_in_zerus.first().is_some_and(|row| row.state == State::Unknown));
    let original = held.waiting_in_zerus[0].request_id.clone();
    enqueue(&c, "Follower");
    let binding = c.skip_waiting_binding(&c.lock()).unwrap();
    let (tx, rx) = oneshot::channel();
    c.remove_waiting_intent(
        held.handle,
        &original,
        Some(WaitingRemovalIntent::SkipUnknown { binding, restore: true }),
        tx,
    );
    assert_eq!(rx.blocking_recv().unwrap().unwrap_err(), RESTORE_UNAVAILABLE);
    assert_eq!(c.current().unwrap().waiting_in_zerus.len(), 2);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn skip_and_restore_rejects_an_oversized_combined_manifest_without_changes() {
    let root = dir("skip-restore-oversized-draft");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let target = SessionRef { computer: String::new(), ..target_session("claude") };
    present(&c, &fake, &target, "claude");
    let mut inspected = details(&target, "claude", true, Some(false));
    inspected["terminal_native_accept_supported"] = json!(true);
    let mut observation = state(inspected);
    observation.activity[0].computer = zerus_client_core::ComputerId::local();
    c.observe(&observation);
    *lock(&fake.outcome) = Box::new(|_, _| Outcome::Uncertain {
        detail: "The original acknowledgement was lost".into(),
    });
    let before = until(&c, |view| view.offers_native_queue);
    c.send_message(
        before.handle,
        before.rev + 1,
        before.text_epoch,
        "o".repeat(40 * 1024),
        0,
        0,
    );
    let held = until(&c, |view| {
        view.waiting_in_zerus.first().is_some_and(|row| row.state == State::Unknown)
    });
    let original = held.waiting_in_zerus[0].request_id.clone();
    let later = enqueue(&c, "Later queued message");
    let follower = later.waiting_in_zerus[1].request_id.clone();
    let current = c.current().unwrap();
    let current_text = "d".repeat(1000 * 1024);
    c.edit(
        current.handle,
        current.rev + 1,
        current.text_epoch,
        current_text.clone(),
        0,
        0,
    );
    store.flush();
    use sha2::{Digest, Sha256};
    let folder = format!("{:x}", Sha256::digest(held.key.as_bytes()));
    let paths = [
        store.root().join(&folder).join("draft.json"),
        store.root().join("outbox").join(&folder).join("queue.json"),
    ];
    let snapshot = || {
        paths
            .iter()
            .map(|path| {
                (
                    std::fs::read(path).unwrap(),
                    std::fs::metadata(path).unwrap().modified().unwrap(),
                )
            })
            .collect::<Vec<_>>()
    };
    let files_before = snapshot();
    let binding = c.skip_waiting_binding(&c.lock()).unwrap();
    let (tx, rx) = oneshot::channel();
    c.remove_waiting_intent(
        held.handle,
        &original,
        Some(WaitingRemovalIntent::SkipUnknown { binding, restore: true }),
        tx,
    );
    let error = rx.blocking_recv().unwrap().unwrap_err();
    assert_eq!(error, BUSY, "Restore did not require a native Check");
    store.flush();
    assert_eq!(snapshot(), files_before, "Restore without Check changed stored data");

    observe_unresolved(&c, &fake, &held);
    let binding = c.skip_waiting_binding(&c.lock()).unwrap();
    let (tx, rx) = oneshot::channel();
    c.remove_waiting_intent(
        held.handle,
        &original,
        Some(WaitingRemovalIntent::SkipUnknown { binding, restore: true }),
        tx,
    );
    let error = rx.blocking_recv().unwrap().unwrap_err();
    assert!(error.contains("1 MiB") && error.contains("original"), "{error}");
    store.flush();
    assert_eq!(snapshot(), files_before, "a refused Restore changed stored data");
    let unchanged = c.current().unwrap();
    assert_eq!(unchanged.text, current_text);
    assert_eq!(unchanged.waiting_in_zerus.len(), 2);
    assert_eq!(unchanged.waiting_in_zerus[0].request_id, original);
    assert_eq!(unchanged.waiting_in_zerus[1].request_id, follower);
    let saved = zerus_client_core::drafts::read_draft(store.root(), &held.key);
    assert!(saved.storage_error.is_none());
    assert_eq!(saved.draft.draft.text, current_text);
    assert_eq!(saved.draft.outbox.len(), 2);
    assert_eq!(saved.draft.outbox[0].request_id, original);
    assert_eq!(saved.draft.outbox[1].request_id, follower);
}

#[test]
fn ordinary_send_starts_the_exact_guarded_offer_before_the_busy_native_turn_ends() {
    for agent in ["opencode", "dsh"] {
        let root = dir("native-queue-ordinary-send");
        let store = drafts(&root);
        let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
        let target = target_session(agent);
        present(&c, &fake, &target, agent);
        c.observe(&state(native_queue_details(&target, agent)));
        let view = until(&c, |view| view.offers_native_queue);
        assert!(view.offers_outbox);
        let name = target.name.clone();
        *lock(&fake.outcome) = Box::new(move |_, id| Outcome::Done {
            receipt: json!({"status":"submitted","request_id":id,"name":name,"run_id":"run-1",
                "conversation_id":"conv-1","queued":true}),
            cleanup: None,
        });
        let SendReply::Accepted { view, waiting: false } = c.send_message(
            view.handle, view.rev + 1, view.text_epoch, "Native next turn".into(), 0, 0,
        ) else {
            panic!("ordinary Send waited for idle despite exact native queue admission");
        };
        let original = &view.waiting_in_zerus[0];
        assert_eq!(original.state, State::Reserved);
        until(&c, |view| view.waiting_in_zerus.is_empty());
        let calls = lock(&fake.calls);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].2, original.request_id);
        assert_eq!(calls[0].0.name, target.name);
        assert!(matches!(&calls[0].1, Action::SendToNativeQueue { text, .. } if text == "Native next turn"));
    }
}

#[test]
fn older_saved_fifo_and_file_can_use_the_busy_native_route_after_restart() {
    for agent in ["opencode", "dsh"] {
        let root = dir("native-queue-saved-fifo");
        let store = drafts(&root);
        let (first, fake) = send_hub_on(&store);
        let target = target_session(agent);
        let view = present(&first, &fake, &target, agent);
        let mut legacy = details(&target, agent, true, Some(true));
        legacy["attachments_supported"] = json!(true);
        first.observe(&state(legacy));
        until(&first, |view| view.attachments_available);
        let path = root.join("input.txt");
        std::fs::write(&path, b"original file before restart").unwrap();
        first.attach_paths(view.handle, vec![path.clone()], Default::default());
        let attached = until(&first, |view| view.attachments.len() == 1 && !view.attaching);
        let one = enqueue(&first, &attached.text).waiting_in_zerus[0].request_id.clone();
        let view = enqueue(&first, "two");
        let two = view.waiting_in_zerus[1].request_id.clone();
        first.edit(view.handle, view.rev + 1, view.text_epoch, "separate draft".into(), 0, 0);
        first.flush();
        store.flush();
        drop(first);
        drop(store);
        std::fs::remove_file(path).unwrap();

        let store = drafts(&root);
        let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
        present(&c, &fake, &target, agent);
        until(&c, |view| view.waiting_in_zerus.len() == 2);
        let ready = native_queue_details(&target, agent);
        for (key, value) in [
            ("pending_questions", json!([{"question_id":"real-question"}])),
            ("pending_questions_complete", json!(false)),
            ("conversation_id", json!("foreign-conversation")),
            ("run_id", json!("foreign-run")),
        ] {
            let mut blocked = ready.clone();
            blocked[key] = value;
            settle_next(&c, &fake, &store, blocked);
            assert!(lock(&fake.calls).is_empty(), "{agent} {key}");
        }
        let name = target.name.clone();
        *lock(&fake.outcome) = Box::new(move |_, id| Outcome::Done {
            receipt: json!({"status":"submitted","request_id":id,"name":name,"run_id":"run-1",
                "conversation_id":"conv-1","queued":true}),
            cleanup: None,
        });
        settle_next(&c, &fake, &store, ready);
        assert_eq!(until(&c, |view| view.waiting_in_zerus.is_empty()).text, "separate draft");
        let calls = lock(&fake.calls);
        assert_eq!(calls.iter().map(|call| &call.2).collect::<Vec<_>>(), [&one, &two]);
        assert!(matches!(&calls[0].1, Action::SendToNativeQueue { attachments, .. }
            if attachments.len() == 1 && attachments[0].bytes.as_ref() == b"original file before restart"));
        assert!(matches!(&calls[1].1, Action::SendToNativeQueue { text, .. } if text == "two"));
    }
}

#[test]
fn manual_send_to_a_working_codex_uses_ordinary_send_and_keeps_file_identity() {
    manual_turn_route(false);
}

#[test]
fn fresh_manual_send_uses_host_ordering_after_local_fifo_settlement() {
    manual_turn_route(true);
}

fn manual_turn_route(ordered: bool) {
    let root = dir(if ordered { "ordered-codex-turn" } else { "manual-codex-turn" });
    let store = drafts(&root);
    let (c, fake) = send_hub_on(&store);
    let session = target_session("codex");
    let view = present(&c, &fake, &session, "codex");
    let path = root.join("fixture.txt");
    std::fs::write(&path, b"current turn file").unwrap();
    c.attach_paths(view.handle, vec![path], Default::default());
    until(&c, |v| v.attachments.len() == 1);
    let mut busy = details(&session, "codex", true, Some(false));
    busy["codex_busy_outbox_supported"] = json!(true);
    busy["codex_manual_turn_send"] = json!(true);
    busy["codex_ordered_manual_turn_send"] = json!(ordered);
    busy["pending_questions_complete"] = json!(true);
    busy["pending_questions"] = json!([]);
    c.observe(&state(busy));
    let view = until(&c, |v| !v.offers_outbox && v.can_send);
    c.send_message(view.handle, view.rev + 1, view.text_epoch, "manual turn".into(), 0, 0);
    crate::composer::send::tests::eventually(|| !lock(&fake.calls).is_empty());
    let calls = lock(&fake.calls);
    assert_eq!(calls.len(), 1);
    let (target, action, request) = &calls[0];
    let (text, attachments) = match action {
        Action::SendToOrderedCodexTurn { text, attachments } if ordered => (text, attachments),
        Action::Send { text, attachments, .. } if !ordered => (text, attachments),
        other => panic!("unexpected manual Send route: {other:?}"),
    };
    assert_eq!(text, "manual turn");
    assert_eq!(attachments[0].bytes.as_ref(), b"current turn file");
    assert_eq!(target.run_id, "run-1");
    assert_eq!(target.conversation_id, "conv-1");
    assert!(uuid::Uuid::parse_str(request).is_ok());
    if !ordered { assert!(c.current().unwrap().waiting_in_zerus.is_empty()); }
}

#[test]
fn busy_single_codex_uses_guarded_terminal_and_recovers_the_exact_fifo_head() {
    let root = dir("busy-codex-terminal-admission");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let session = target_session("codex");
    let view = present(&c, &fake, &session, "codex");
    let file = root.join("context.txt");
    std::fs::write(&file, b"busy turn attachment").unwrap();
    c.attach_paths(view.handle, vec![file], Default::default());
    let attached = until(&c, |v| v.attachments.len() == 1);
    let mut busy = details(&session, "codex", true, Some(false));
    busy["codex_busy_outbox_supported"] = json!(true);
    busy["codex_manual_turn_send"] = json!(true);
    busy["codex_idle_outbox_supported"] = json!(false);
    busy["terminal_native_accept_supported"] = json!(true);
    busy["pending_questions_complete"] = json!(true);
    busy["pending_questions"] = json!([]);
    busy["phase"] = json!("working");
    c.observe(&state(busy.clone()));
    let name = session.name.clone();
    *lock(&fake.outcome) = Box::new(move |_, id| Outcome::Done {
        receipt: json!({"status":"waiting_for_idle","proof":"native_input_lock",
            "request_id":id,"name":name,"run_id":"run-1","conversation_id":"conv-1"}),
        cleanup: None,
    });
    let SendReply::Accepted { view, waiting: false } = c.send_message(
        attached.handle, attached.rev + 1, attached.text_epoch, attached.text.clone(), 0, 0,
    ) else {
        panic!("a busy single Codex session should receive a guarded terminal offer");
    };
    let first = view.waiting_in_zerus[0].request_id.clone();
    until(&c, |v| v.waiting_in_zerus.first().is_some_and(|row| row.state == State::Waiting));
    let second = enqueue(&c, "next").waiting_in_zerus[1].request_id.clone();
    assert_ne!(first, second);
    for (field, value) in [
        ("phase", json!("compacting")),
        ("activity", json!("unknown")),
        ("pending_questions_complete", Value::Null),
        ("pending_questions", json!([{"question_id":"pending"}])),
        ("previous_message_pending", json!(true)),
        ("input_queue", json!({"id":"other"})),
        ("run_id", json!("other-run")),
        ("conversation_id", json!("other-conversation")),
    ] {
        let mut blocked = busy.clone();
        blocked[field] = value;
        settle_next(&c, &fake, &store, blocked);
        assert_eq!(lock(&fake.calls).len(), 1, "{field}");
    }
    *lock(&fake.outcome) = Box::new(|_, _| Outcome::Uncertain { detail: "lost receipt".into() });
    settle_next(&c, &fake, &store, busy.clone());
    until(&c, |v| v.waiting_in_zerus[0].state == State::Unknown);
    let response = std::sync::Arc::new(std::sync::Mutex::new(json!({
        "status":"submitted","transport":"terminal","request_id":first,"name":session.name,
        "run_id":"other-run","conversation_id":"conv-1"
    })));
    let status = response.clone();
    c.set_outbox_status(std::sync::Arc::new(move |_, _, _| Some(lock(&status).clone())));
    settle_next(&c, &fake, &store, busy.clone());
    assert_eq!(c.current().unwrap().waiting_in_zerus.len(), 2);
    lock(&response)["run_id"] = json!("run-1");
    settle_next(&c, &fake, &store, busy.clone());
    until(&c, |v| v.waiting_in_zerus.len() == 1);
    assert_eq!(lock(&fake.calls).len(), 2);
    settle_next(&c, &fake, &store, busy);
    crate::composer::send::tests::eventually(|| lock(&fake.calls).len() == 3);
    let calls = lock(&fake.calls);
    assert_eq!(calls.iter().map(|call| &call.2).collect::<Vec<_>>(), [&first, &first, &second]);
    for call in &calls[..2] {
        assert!(matches!(&call.1, Action::SendWhenNativeAccepts { text, attachments }
            if text == &attached.text && attachments.len() == 1
                && attachments[0].bytes.as_ref() == b"busy turn attachment"));
    }
    assert!(matches!(&calls[2].1, Action::SendWhenNativeAccepts { text, .. } if text == "next"));
}

#[test]
fn interrupted_codex_queues_require_exact_positive_native_readiness() {
    let root = dir("interrupted-codex-queued-input");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let target = target_session("codex");
    present(&c, &fake, &target, "codex");
    let original = enqueue(&c, "queued").waiting_in_zerus[0].request_id.clone();
    lock(&fake.row).phase = Some("interrupted".into());
    let mut ready = details(&target, "codex", false, Some(false));
    ready["phase"] = json!("interrupted");
    ready["activity"] = json!("unknown");
    ready["interrupted_message_can_send"] = json!(true);
    ready["codex_interrupted_outbox_supported"] = json!(true);
    ready["pending_questions_complete"] = json!(true);
    ready["pending_questions"] = json!([]);
    for (field, value) in [
        ("interrupted_message_can_send", json!(false)),
        ("codex_interrupted_outbox_supported", Value::Null),
        ("previous_message_pending", json!(true)),
        ("pending_questions_complete", Value::Null),
        ("pending_questions", json!([{"question_id":"q"}])),
        ("input_queue", json!({"id":"native-queue"})),
        ("run_id", json!("other-run")),
    ] {
        let mut blocked = ready.clone();
        blocked[field] = value;
        settle_next(&c, &fake, &store, blocked);
        assert!(lock(&fake.calls).is_empty(), "{field}");
    }
    settle_next(&c, &fake, &store, ready);
    until(&c, |_| !lock(&fake.calls).is_empty());
    assert_eq!(lock(&fake.calls)[0].2, original);
}

#[test]
fn busy_codex_waits_for_exact_native_queue_support_then_offers_the_closed_editors_original() {
    let root = dir("busy-codex-native-outbox");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let session = target_session("codex");
    present(&c, &fake, &session, "codex");
    let mut observed = details(&session, "codex", true, Some(true));
    observed["codex_manual_turn_send"] = json!(false);
    observed["codex_busy_outbox_supported"] = json!(true);
    observed["codex_idle_outbox_supported"] = json!(true);
    c.observe(&state(observed));
    let offered = enqueue(&c, "first");
    assert!(!offered.waiting_in_zerus[0].delivery_in_composer);
    let original = offered.waiting_in_zerus[0].request_id.clone();
    let offered = enqueue(&c, "first");
    assert!(!offered.waiting_in_zerus[1].delivery_in_composer);
    let second = offered.waiting_in_zerus[1].request_id.clone();
    c.open(None);
    lock(&fake.row).phase = Some("idle".into());
    settle_next(&c, &fake, &store, details(&session, "codex", false, Some(false)));
    assert!(lock(&fake.calls).is_empty(), "a peer missing the queue route must not fall back to Terminal");
    lock(&fake.row).phase = Some("tool".into());
    assert!(c.current().is_none());
    let mut busy = details(&session, "codex", true, Some(false));
    busy["codex_busy_outbox_supported"] = json!(true);
    busy["pending_questions"] = json!([]);
    busy["pending_questions_complete"] = json!(true);
    for (field, value) in [
        ("codex_busy_outbox_supported", Value::Null), ("pending_questions_complete", Value::Null),
        ("pending_questions", json!([{"question_id":"question"}])), ("input_queue", json!({"id":"queued"})),
        ("previous_message_pending", json!(true)), ("activity", json!("unknown")),
        ("phase", json!("approval")), ("conversation_id", json!("other")), ("run_id", json!("other")),
    ] {
        let mut blocked = busy.clone();
        blocked[field] = value;
        settle_next(&c, &fake, &store, blocked);
        assert!(lock(&fake.calls).is_empty(), "{field}");
    }
    let name = session.name.clone();
    let first_request = original.clone();
    let native_ids = ["00000001-2222-4444-8888-000000000001", "00000002-2222-4444-8888-000000000002"];
    *lock(&fake.outcome) = Box::new(move |_, id| Outcome::Done {
        receipt: json!({"status":"submitted","transport":"codex_queue","codex_outbox":true,"request_id":id,"name":name,
            "run_id":"run-1","conversation_id":"conv-1","native_queued_message_id":native_ids[usize::from(id != first_request)]}),
        cleanup: None,
    });
    // The catalog and inspect may observe different substates of the same turn.
    // One tick and no artificial clock advance must suffice for both native offers.
    lock(&fake.row).phase = Some("compacting".into());
    busy["phase"] = json!("working");
    settle_next(&c, &fake, &store, busy.clone());
    crate::composer::send::tests::eventually(|| lock(&fake.calls).len() == 2);
    assert!(c.current().is_none());
    let calls = lock(&fake.calls);
    assert!(calls.iter().all(|call| matches!(&call.1, Action::SendToCodexQueue { .. })));
    assert_eq!(calls.iter().map(|call| call.2.clone()).collect::<Vec<_>>(), [original.clone(), second.clone()]);
    drop(calls);
    c.open(Some(session));
    c.observe(&state(busy));
    let view = until(&c, |v| v.waiting_in_zerus.is_empty() && v.local.len() == 2);
    assert_ne!(view.status, "Queued in Codex");
    for ((row, id), native) in view.local.iter().zip([original, second]).zip(native_ids) {
        assert_eq!(row.source.as_deref(), Some("zerus_codex_queue"));
        assert_eq!(row.id, id);
        assert_eq!(row.message_id.as_deref(), Some(native));
        assert_eq!(row.text, "first");
    }
}

#[test]
fn deepseek_waits_for_native_idle_and_offers_only_the_exact_original_head() {
    let root = dir("deepseek-ordinary-queue-drain");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let target = target_session("dsh");
    present(&c, &fake, &target, "dsh");
    let original = enqueue(&c, "first").waiting_in_zerus[0].request_id.clone();
    enqueue(&c, "second");
    lock(&fake.row).phase = Some("idle".into());
    let idle = details(&target, "dsh", false, None);
    let mut still_queued = idle.clone();
    still_queued["dsh_outbox_ready"] = json!(false);
    settle_next(&c, &fake, &store, still_queued);
    let mut wrong = idle.clone();
    wrong["conversation_id"] = json!("different-conversation");
    settle_next(&c, &fake, &store, wrong);
    assert!(lock(&fake.calls).is_empty());

    *lock(&fake.outcome) = Box::new(|_, _| Outcome::Uncertain {
        detail: "Lost acknowledgement".into(),
    });
    settle_next(&c, &fake, &store, idle.clone());
    let held = until(&c, |view| view.waiting_in_zerus[0].state == State::Unknown);
    assert!(!held.waiting_in_zerus[0].can_check_terminal);
    assert_eq!(held.waiting_in_zerus[1].state, State::Waiting);
    settle_next(&c, &fake, &store, idle);
    let calls = lock(&fake.calls);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0.name, target.name);
    assert_eq!(calls[0].2, original);
}

#[test]
fn ordinary_ready_send_attempts_immediately_and_a_proven_busy_result_keeps_the_original() {
    for agent in ["codex", "kimi"] {
        let root = dir("ordinary-send-ready-race");
        let store = drafts(&root);
        let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
        let target = target_session(agent);
        let view = present(&c, &fake, &target, agent);
        let idle = details(&target, agent, false, Some(false));
        lock(&fake.row).phase = Some("idle".into());
        let mut selected = idle.clone();
        selected["codex_idle_outbox_supported"] = json!(agent == "codex");
        selected["pending_questions_complete"] = json!(true);
        selected["pending_questions"] = json!([]);
        c.observe(&state(selected));
        let name = target.name.clone();
        *lock(&fake.outcome) = Box::new(move |_, id| Outcome::Done {
            receipt: json!({"status":"waiting_for_idle", "proof":"native_input_lock",
                "request_id":id, "name":name, "run_id":"run-1", "conversation_id":"conv-1"}),
            cleanup: None,
        });
        let reply = c.send_message(
            view.handle,
            view.rev + 1,
            view.text_epoch,
            "first".into(),
            0,
            0,
        );
        let SendReply::Accepted {
            view,
            waiting: false,
        } = reply
        else {
            panic!("ready Send should start its attempt without waiting for the ticker");
        };
        let original = &view.waiting_in_zerus[0];
        assert_eq!(original.state, State::Reserved);
        let waiting = until(&c, |v| {
            v.waiting_in_zerus
                .first()
                .is_some_and(|m| m.state == State::Waiting)
        });
        assert_eq!(waiting.waiting_in_zerus[0].request_id, original.request_id);
        assert_eq!(waiting.waiting_in_zerus[0].queued_at, original.queued_at);
        assert_eq!(lock(&fake.calls).len(), 1);
        assert!(matches!(
            lock(&fake.calls)[0].1,
            Action::SendWhenIdle { .. }
        ));

        let next = enqueue(&c, "second");
        assert_ne!(next.waiting_in_zerus[1].request_id, original.request_id);
        assert_eq!(
            lock(&fake.calls).len(),
            1,
            "backlog keeps the second message waiting"
        );

        let name = target.name.clone();
        *lock(&fake.outcome) = Box::new(move |_, id| Outcome::Done {
            receipt: json!({"status":"submitted","request_id":id,"name":name,
                "run_id":"run-1","conversation_id":"conv-1"}),
            cleanup: None,
        });
        settle_next(&c, &fake, &store, idle.clone());
        until(&c, |v| v.waiting_in_zerus.len() == 1);
        store.flush();
        settle_next(&c, &fake, &store, idle);
        until(&c, |v| v.waiting_in_zerus.is_empty());
        let calls = lock(&fake.calls);
        assert_eq!(calls[1].2, original.request_id);
        assert_eq!(calls[2].2, next.waiting_in_zerus[1].request_id);
        assert!(c.current().unwrap().waiting_in_zerus.is_empty());
    }
}

#[test]
fn ordinary_send_never_pastes_a_busy_unsupported_or_mismatched_target() {
    for (agent, reason) in [
        ("claude", QUEUE_OLD_HOST),
        ("dsh", QUEUE_OLD_HOST),
        ("codex", QUEUE_TARGET_CHANGED),
    ] {
        let root = dir("single-send-unsupported");
        let (c, fake) = send_hub_on(&drafts(&root));
        let session = target_session(agent);
        {
            let mut row = lock(&fake.row);
            row.name = session.name.clone();
            row.agent = agent.into();
            row.process_state = "running".into();
            row.phase = Some("tool".into());
        }
        let mut busy = details(&session, agent, true, Some(false));
        if reason == QUEUE_TARGET_CHANGED {
            busy["run_id"] = json!("replacement-run");
        }
        if reason == QUEUE_OLD_HOST {
            let capability = if dsh_agent(agent) { "dsh_outbox_supported" } else { "claude_outbox_supported" };
            busy.as_object_mut().unwrap().remove(capability);
            busy.as_object_mut().unwrap().remove("dsh_outbox_ready");
        }
        c.open(Some(session));
        c.observe(&state(busy));
        let view = until(&c, |v| v.loaded);
        assert_eq!(view.ordinary_send_block.as_deref(), Some(reason));
        assert!(matches!(
            c.send_message(view.handle, view.rev + 1, view.text_epoch, "keep draft".into(), 0, 0),
            SendReply::Notice { text, .. } if text == reason
        ));
        let view = c.current().unwrap();
        assert_eq!(view.text, "keep draft");
        assert!(view.waiting_in_zerus.is_empty());
        assert!(lock(&fake.calls).is_empty());
    }
}


#[test]
fn ordinary_send_keeps_the_older_hosts_ready_route_and_preserves_its_busy_draft() {
    let root = dir("single-send-old-host");
    let store = drafts(&root);
    let (c, fake) = send_hub_on(&store);
    let session = target_session("codex");
    let view = present(&c, &fake, &session, "codex");
    let mut busy = details(&session, "codex", true, Some(false));
    busy.as_object_mut().unwrap().remove("guarded_idle_send");
    c.observe(&state(busy));
    assert!(matches!(
        c.send_message(view.handle, view.rev + 1, view.text_epoch, "old draft".into(), 0, 0),
        SendReply::Notice { text, .. } if text == QUEUE_OLD_HOST
    ));
    assert!(lock(&fake.calls).is_empty());
    let kept = c.current().unwrap();
    assert_eq!(kept.text, "old draft");
    assert!(kept.waiting_in_zerus.is_empty());

    let mut idle = details(&session, "codex", false, Some(false));
    idle.as_object_mut().unwrap().remove("guarded_idle_send");
    lock(&fake.row).phase = Some("idle".into());
    c.observe(&state(idle));
    assert_eq!(
        c.send_message(
            kept.handle,
            kept.rev + 1,
            kept.text_epoch,
            "old draft".into(),
            0,
            0
        ),
        SendReply::Sending
    );
    until(&c, |v| !v.sending);
    let calls = lock(&fake.calls);
    assert_eq!(calls.len(), 1);
    assert!(matches!(&calls[0].1, Action::Send { text, .. } if text == "old draft"));
    assert!(c.current().unwrap().waiting_in_zerus.is_empty());
}

fn watch_reconnecting() -> zerus_client_core::Batch {
    let mut batch = state(Value::Null);
    batch.activity[0].kind = "connection".into();
    batch.activity[0].payload = json!({
        "ready": false, "pending": true, "code": "watch_reconnecting"
    });
    batch
}

#[test]
fn first_native_send_after_reconnect_needs_the_current_unbound_run() {
    let root = dir("first-native-after-reconnect");
    let (c, fake) = send_hub_on(&drafts(&root));
    let target = target_session("codex");
    let view = present(&c, &fake, &target, "codex");
    {
        let mut row = lock(&fake.row);
        row.conversation_id = None;
        row.session_id = Some("test-session".into());
        row.account_binding_reported = true;
        row.account_id = "fixture-account".into();
        row.phase = Some("unknown".into());
    }
    c.observe(&watch_reconnecting());
    let mut first = details(&target, "codex", false, None);
    first["conversation_id"] = Value::Null;
    first["session_id"] = json!("test-session");
    first["account_id"] = json!("fixture-account");
    first["phase"] = json!("unknown");
    first["activity"] = json!("unknown");
    first["first_message_can_send"] = json!(true);
    for (field, value) in [("run_id", json!("older-run")), ("name", json!("codex/another")),
        ("session_id", json!("another-session")), ("account_id", json!("other-account")),
        ("agent", json!("kimi")), ("first_message_can_send", json!(false)),
        ("conversation_id", json!("previous-conversation"))] {
        let mut wrong = first.clone();
        wrong[field] = value;
        c.observe(&state(wrong));
        assert!(c.current().unwrap().ordinary_send_block.is_some(), "{field}");
        assert!(lock(&fake.calls).is_empty());
    }
    c.observe(&state(first.clone()));
    assert!(c.current().unwrap().ordinary_send_block.is_none());

    // A row replacement after a valid read cannot reuse the old first prompt.
    lock(&fake.row).run_id = Some("replacement-run".into());
    assert!(c.current().unwrap().ordinary_send_block.is_some());
    lock(&fake.row).run_id = Some("run-1".into());
    c.observe(&watch_reconnecting());
    assert!(c.current().unwrap().ordinary_send_block.is_some());
    c.observe(&state(first));
    let current = c.current().unwrap();
    assert_eq!(current.ordinary_send_block, None);
    assert_eq!(c.send_message(view.handle, current.rev + 1, current.text_epoch,
        "first message".into(), 0, 0), SendReply::Sending);
    until(&c, |v| !v.sending);
    let calls = lock(&fake.calls);
    assert!(matches!(calls.as_slice(), [(target, Action::Send { text, .. }, _)]
        if target.run_id == "run-1" && target.conversation_id.is_empty() && text == "first message"));
    assert!(c.current().unwrap().waiting_in_zerus.is_empty());
}

#[test]
fn same_key_watch_recovery_needs_a_new_exact_owning_host_read() {
    for use_stream in [true, false] {
        let root = dir("single-send-watch-replaced");
        let store = drafts(&root);
        let (c, fake) = send_hub_on(&store);
        let session = target_session("codex");
        let view = present(&c, &fake, &session, "codex");
        let idle = details(&session, "codex", false, Some(false));
        lock(&fake.row).phase = Some("idle".into());
        c.observe(&state(idle.clone()));

        // The successor catalog has caught up for this same run before
        // its first Activity update. An old-positive read never crosses loss.
        c.observe(&watch_reconnecting());
        let mut wrong = idle.clone();
        wrong["conversation_id"] = json!("other-conversation");
        let check_block = || {
            let current = c.current().unwrap();
            let blocked = c.send_message(
                current.handle,
                current.rev + 1,
                current.text_epoch,
                "draft across reconnect".into(),
                0,
                0,
            );
            assert!(matches!(blocked, SendReply::Notice { .. }));
            let kept = c.current().unwrap();
            assert_eq!(kept.handle, view.handle);
            assert_eq!(kept.text, "draft across reconnect");
            assert!(kept.waiting_in_zerus.is_empty());
            assert!(lock(&fake.calls).is_empty());
        };
        check_block();
        c.observe(&state(wrong));
        check_block();

        let mut older = idle;
        older.as_object_mut().unwrap().remove("guarded_idle_send");
        if use_stream {
            c.observe(&state(older));
        } else {
            *lock(&fake.inspected) = Some(older);
            c.refresh_details();
        }
        let kept = until(&c, |v| v.ordinary_send_block.is_none() && v.can_send);
        assert_eq!(
            c.send_message(kept.handle, kept.rev + 1, kept.text_epoch, kept.text, 0, 0),
            SendReply::Sending
        );
        until(&c, |v| !v.sending);
        assert!(matches!(
            &lock(&fake.calls).as_slice(),
            [(_, Action::Send { .. }, _)]
        ));
        assert!(c.current().unwrap().waiting_in_zerus.is_empty());
    }
}

#[test]
fn a_route_loss_before_the_guarded_offer_keeps_the_same_head_waiting() {
    for immediate in [true, false] {
        let root = dir("single-send-route-while-reserved");
        let store = drafts(&root);
        let jobs = std::sync::Arc::new(std::sync::Mutex::new(
            std::collections::VecDeque::<Job>::new(),
        ));
        let paused = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (c, fake) = send_hub_with(
            &store,
            std::sync::Arc::new({
                let (jobs, paused) = (jobs.clone(), paused.clone());
                move |job| {
                    if paused.load(std::sync::atomic::Ordering::SeqCst) {
                        lock(&jobs).push_back(job);
                    } else {
                        job();
                    }
                }
            }),
        );
        let session = target_session("codex");
        let view = present(&c, &fake, &session, "codex");
        let head = if immediate {
            None
        } else {
            Some(enqueue(&c, "original").waiting_in_zerus[0].clone())
        };
        let idle = details(&session, "codex", false, Some(false));
        lock(&fake.row).phase = Some("idle".into());
        c.observe(&state(idle.clone()));
        paused.store(true, std::sync::atomic::Ordering::SeqCst);
        if immediate {
            assert!(matches!(
                c.send_message(
                    view.handle,
                    view.rev + 1,
                    view.text_epoch,
                    "original".into(),
                    0,
                    0
                ),
                SendReply::Accepted { waiting: false, .. }
            ));
        } else {
            *lock(&fake.inspected) = Some(idle);
            c.tick_outbox(1_793_000_104.0);
            let inspect = lock(&jobs).pop_front().unwrap();
            inspect();
        }
        store.flush();
        let reserved = c.current().unwrap().waiting_in_zerus[0].clone();
        assert_eq!(reserved.state, State::Reserved);
        if let Some(head) = head {
            assert_eq!(reserved.request_id, head.request_id);
        }
        c.observe(&watch_reconnecting());
        let offer = lock(&jobs).pop_front().unwrap();
        offer();
        store.flush();
        let waiting = c.current().unwrap().waiting_in_zerus[0].clone();
        assert_eq!(waiting.state, State::Waiting);
        assert_eq!(waiting.request_id, reserved.request_id);
        assert_eq!(waiting.queued_at, reserved.queued_at);
        assert!(lock(&fake.calls).is_empty());
    }
}

#[test]
fn a_route_change_inside_the_dispatcher_blocks_the_original_child() {
    let root = dir("single-send-route-in-dispatcher");
    let store = drafts(&root);
    let (c, fake) = send_hub_on(&store);
    let session = target_session("codex");
    let view = present(&c, &fake, &session, "codex");
    lock(&fake.row).phase = Some("idle".into());
    c.observe(&state(details(&session, "codex", false, Some(false))));
    let invoked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    c.set_outbox_dispatch(std::sync::Arc::new({
        let invoked = std::sync::Arc::clone(&invoked);
        move |target, action, id, admission| {
            assert!(matches!(action, Action::SendWhenIdle { .. }));
            lock(&invoked).push((target, id.clone()));
            // The dispatcher is already selected. The host changes during
            // its read-only preparation, before trying the original child.
            admission.composers.observe(&watch_reconnecting());
            Ok(admission.spawn(|| panic!("a stale offer must not start a child")))
        }
    }));
    let SendReply::Accepted {
        view,
        waiting: false,
    } = c.send_message(
        view.handle,
        view.rev + 1,
        view.text_epoch,
        "original".into(),
        0,
        0,
    )
    else {
        panic!("ready Send must reserve before the dispatcher runs");
    };
    let reserved = &view.waiting_in_zerus[0];
    let waiting = until(&c, |v| v.waiting_in_zerus[0].state == State::Waiting);
    assert_eq!(waiting.waiting_in_zerus[0].request_id, reserved.request_id);
    assert_eq!(waiting.waiting_in_zerus[0].queued_at, reserved.queued_at);
    let calls = lock(&invoked);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0.name, session.name);
    assert_eq!(calls[0].1, reserved.request_id);
    assert!(lock(&fake.calls).is_empty());
}

#[test]
fn three_busy_composer_enqueues_survive_restart_and_drain_in_order_to_the_frozen_run() {
    for agent in ["codex", "kimi"] {
        let root = dir(&format!("outbox-{agent}"));
        let store = drafts(&root);
        let (c, fake) = send_hub_on(&store);
        let target = target_session(agent);
        let view = present(&c, &fake, &target, agent);
        assert_eq!(view.previous_message_pending, Some(true));
        let ids: Vec<_> = ["same", "same", "last"]
            .into_iter()
            .map(|text| {
                let reply = enqueue(&c, text);
                assert!(reply.text.is_empty());
                assert!(!reply.can_send);
                reply.waiting_in_zerus.last().unwrap().request_id.clone()
            })
            .collect();
        assert_ne!(ids[0], ids[1]);
        assert!(
            lock(&fake.calls).is_empty(),
            "nothing touched native input on enqueue"
        );
        assert!(lock(&fake.inspected_targets).is_empty());
        let view = c.current().unwrap();
        c.edit(
            view.handle,
            view.rev + 1,
            view.text_epoch,
            "later edit".into(),
            0,
            0,
        );
        c.flush();
        drop(c);

        let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
        let loaded = present(&c, &fake, &target, agent);
        assert_eq!(loaded.text, "later edit");
        assert_eq!(loaded.waiting_in_zerus.len(), 3);
        let other = SessionRef {
            key: "run:other".into(),
            name: format!("{agent}/sample-project/other"),
            ..target.clone()
        };
        c.open(Some(other));
        assert!(until(&c, |view| view.loaded).waiting_in_zerus.is_empty());

        lock(&fake.row).phase = Some("idle".into());
        let ready = details(&target, agent, false, Some(false));
        for invalid in [
            details(&target, agent, false, None),
            details(&target, agent, false, Some(true)),
            {
                let mut older = ready.clone();
                older.as_object_mut().unwrap().remove("guarded_idle_send");
                older
            },
            {
                let mut wrong = ready.clone();
                wrong["run_id"] = json!("other");
                wrong
            },
            {
                let mut queued = ready.clone();
                queued["input_queue"] = json!({"id": "native"});
                queued
            },
        ] {
            settle_next(&c, &fake, &store, invalid);
            assert!(lock(&fake.calls).is_empty());
        }
        let name = target.name.clone();
        *lock(&fake.outcome) = Box::new(move |_, id| Outcome::Done {
            receipt: json!({"status":"submitted","request_id":id,"name":name,"run_id":"run-1","conversation_id":"conv-1"}),
            cleanup: None,
        });
        for (index, text) in ["same", "same", "last"].into_iter().enumerate() {
            settle_next(&c, &fake, &store, ready.clone());
            // The reservation's callback schedules dispatch, whose settlement
            // is another durable writer job.
            store.flush();
            let calls = lock(&fake.calls);
            assert_eq!(calls.len(), index + 1);
            let (bound, action, id) = &calls[index];
            assert_eq!(
                (
                    &bound.name,
                    bound.run_id.as_str(),
                    bound.conversation_id.as_str()
                ),
                (&target.name, "run-1", "conv-1")
            );
            assert_eq!(id, &ids[index]);
            assert!(matches!(action, Action::SendWhenIdle { text: actual, .. } if actual == text));
        }
        let again = present(&c, &fake, &target, agent);
        assert!(again.waiting_in_zerus.is_empty());
        assert_eq!(again.text, "later edit");
    }
}

#[test]
fn restart_with_an_original_reservation_blocks_the_next_item_without_replay() {
    let root = dir("outbox-crash");
    let store = drafts(&root);
    let (jobs_tx, jobs_rx) = std::sync::mpsc::channel::<Job>();
    let (c, fake) = send_hub_with(
        &store,
        std::sync::Arc::new(move |job| {
            jobs_tx.send(job).unwrap();
        }),
    );
    let target = target_session("codex");
    present(&c, &fake, &target, "codex");
    let first = enqueue(&c, "original").waiting_in_zerus[0].clone();
    enqueue(&c, "later");
    lock(&fake.row).phase = Some("idle".into());
    *lock(&fake.inspected) = Some(details(&target, "codex", false, Some(false)));
    let before_save = hold(&store);
    c.tick_outbox(*lock(&fake.now));
    jobs_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap()();
    assert!(
        jobs_rx.try_recv().is_err(),
        "no dispatch before durable reservation"
    );
    before_save.send(()).unwrap();
    // Stop after reservation but before the scheduled native call.
    drop(
        jobs_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap(),
    );
    c.flush();
    assert!(lock(&fake.calls).is_empty());
    drop(c);

    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let view = present(&c, &fake, &target, "codex");
    assert_eq!(view.waiting_in_zerus[0].request_id, first.request_id);
    assert_eq!(view.waiting_in_zerus[0].queued_at, first.queued_at);
    assert_eq!(view.waiting_in_zerus[0].state, State::Unknown);
    lock(&fake.row).phase = Some("idle".into());
    settle_next(
        &c,
        &fake,
        &store,
        details(&target, "codex", false, Some(false)),
    );
    assert!(lock(&fake.calls).is_empty());
    assert_eq!(c.current().unwrap().waiting_in_zerus.len(), 2);
}

#[test]
fn a_definite_refusal_or_unmatched_receipt_keeps_the_original_and_later_draft() {
    for failed in [true, false] {
        let root = dir(if failed {
            "outbox-failed"
        } else {
            "outbox-wrong-receipt"
        });
        let store = drafts(&root);
        let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
        let target = target_session("kimi");
        present(&c, &fake, &target, "kimi");
        let first = enqueue(&c, "first").waiting_in_zerus[0].request_id.clone();
        enqueue(&c, "next");
        *lock(&fake.outcome) = Box::new(move |_, _| {
            if failed {
                Outcome::Failed {
                    detail: "native refusal".into(),
                }
            } else {
                Outcome::Done {
                    receipt: json!({"request_id":"other"}),
                    cleanup: None,
                }
            }
        });
        lock(&fake.row).phase = Some("idle".into());
        settle_next(
            &c,
            &fake,
            &store,
            details(&target, "kimi", false, Some(false)),
        );
        let updated = until(&c, |v| {
            v.waiting_in_zerus[0].state
                == if failed {
                    State::Failed
                } else {
                    State::Unknown
                }
        });
        assert_eq!(updated.waiting_in_zerus[0].request_id, first);
        assert_eq!(updated.waiting_in_zerus[1].preview, "next");
        settle_next(
            &c,
            &fake,
            &store,
            details(&target, "kimi", false, Some(false)),
        );
        assert_eq!(lock(&fake.calls).len(), 1);
    }
}

#[test]
fn terminal_delivery_status_follows_the_queue_write_and_keeps_file_metadata() {
    use crate::composer::send::tests::{held_spawn, next_job};

    let root = dir("outbox-activity-settlement");
    let store = drafts(&root);
    let (spawn, jobs) = held_spawn();
    let (c, fake) = send_hub_with(&store, spawn);
    let session = target_session("codex");
    let view = present(&c, &fake, &session, "codex");
    let path = root.join("fixture.txt");
    std::fs::write(&path, b"queued file").unwrap();
    c.attach_paths(view.handle, vec![path], Default::default());
    next_job(&jobs)();
    let draft = until(&c, |view| view.attachments.len() == 1);
    let queued = enqueue(&c, &draft.text);
    let original = &queued.waiting_in_zerus[0];
    assert_eq!(original.attachments[0].name, "fixture.txt");
    assert_eq!(original.attachments[0].bytes, 11);
    let projected = serde_json::to_value(original).unwrap();
    assert!(projected["attachments"][0].get("data_base64").is_none());
    assert!(projected["attachments"][0].get("path").is_none());

    lock(&fake.row).phase = Some("idle".into());
    *lock(&fake.inspected) = Some(details(&session, "codex", false, Some(false)));
    let name = session.name.clone();
    *lock(&fake.outcome) = Box::new(move |_, request| Outcome::Done {
        receipt: json!({"status": "submitted", "transport": "terminal", "request_id": request, "name": name,
            "run_id": "run-1", "conversation_id": "conv-1", "submitted_at": 1_793_000_104.5}),
        cleanup: None,
    });
    c.tick_outbox(1_793_000_104.0);
    next_job(&jobs)();
    store.flush();
    let release = hold(&store);
    next_job(&jobs)();
    let writing = c.current().unwrap();
    assert!(writing.local.is_empty());
    assert_eq!(writing.waiting_in_zerus[0].state, State::Reserved);
    assert_eq!(writing.waiting_in_zerus[0].request_id, original.request_id);

    release.send(()).unwrap();
    store.flush();
    let sent = c.current().unwrap();
    assert!(sent.waiting_in_zerus.is_empty());
    assert!(sent.local.is_empty());
    let [receipt] = sent.terminal_only_outbox.as_slice() else { panic!("expected the original terminal delivery status") };
    assert_eq!(receipt.request_id, original.request_id);
    assert_eq!(receipt.run_id, original.run_id);
    assert_eq!(receipt.conversation_id, original.conversation_id);
    assert_eq!(receipt.queued_at, original.queued_at);
    assert!(receipt.delivery_in_composer);
    assert_eq!(receipt.attachments[0].name, "fixture.txt");
    let projected = serde_json::to_value(receipt).unwrap();
    assert_eq!(projected["attachments"][0]["bytes"], 11);
    assert!(projected["attachments"][0].get("path").is_none());
    assert!(projected["attachments"][0].get("data_base64").is_none());
}

#[test]
fn a_submitted_text_only_outbox_row_waits_for_exact_history_identity() {
    let root = dir("outbox-equal-text-history");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let session = target_session("codex");
    present(&c, &fake, &session, "codex");
    let text = "equal text sent on an earlier turn too";
    let view = enqueue(&c, text);
    let id = view.waiting_in_zerus[0].request_id.clone();
    let name = session.name.clone();
    *lock(&fake.outcome) = Box::new(move |_, request| Outcome::Done {
        receipt: json!({"status": "submitted", "request_id": request, "name": name,
            "run_id": "run-1", "conversation_id": "conv-1", "submitted_at": 1_793_000_104.5}),
        cleanup: None,
    });
    lock(&fake.row).phase = Some("idle".into());
    settle_next(&c, &fake, &store, details(&session, "codex", false, Some(false)));
    let sent = until(&c, |view| view.waiting_in_zerus.is_empty() && view.local.len() == 1);
    let same_text = json!({"type": "UserPromptSubmit", "detail": text, "seq": 41, "at": 1_793_000_103.5});
    let session_details = details(&session, "codex", false, Some(false));
    let mut hub = c.lock();
    let ignored = hub.local.reconcile(&sent.key, &session_details, std::slice::from_ref(&same_text));
    assert_eq!(ignored.removed, 0, "an earlier equal-text prompt is not the FIFO receipt");
    assert_eq!(hub.local.rows(&sent.key)[0].id, id);
    assert_eq!(hub.local.rows(&sent.key)[0].source.as_deref(), Some("zerus_outbox"));

    let mut exact = same_text;
    exact["source"] = json!("hgs_delivery");
    exact["message_id"] = json!(id);
    exact["run_id"] = json!("unrelated-run");
    assert_eq!(hub.local.reconcile(&sent.key, &session_details, std::slice::from_ref(&exact)).removed, 0);
    exact["run_id"] = json!("run-1");
    exact["conversation_id"] = json!("conv-1");
    assert_eq!(hub.local.reconcile(&sent.key, &session_details, &[exact]).removed, 1);
}

#[test]
fn a_codex_terminal_acknowledgement_is_status_until_native_history_arrives() {
    outbox_transport("codex", "terminal", true);
}

#[test]
fn the_native_codex_queue_and_kimi_keep_their_outgoing_rows() {
    outbox_transport("codex", "codex_queue", false);
    outbox_transport("kimi", "terminal", false);
}

fn outbox_transport(agent: &str, transport: &'static str, terminal_status: bool) {
    let root = dir("outbox-terminal-handoff");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let session = target_session(agent);
    present(&c, &fake, &session, agent);
    let offered = enqueue(&c, "Synthetic native prompt");
    let entry = &offered.waiting_in_zerus[0];
    assert_eq!(entry.delivery_in_composer, agent == "codex");
    let original = entry.request_id.clone();
    let name = session.name.clone();
    *lock(&fake.outcome) = Box::new(move |_, request| Outcome::Done {
        receipt: json!({"status":"submitted", "transport":transport, "request_id":request,
            "name":name, "run_id":"run-1", "conversation_id":"conv-1"}),
        cleanup: None,
    });
    lock(&fake.row).phase = Some("idle".into());
    settle_next(&c, &fake, &store, details(&session, agent, false, Some(false)));
    let view = until(&c, |view| view.waiting_in_zerus.is_empty());
    assert_eq!(view.local.len(), usize::from(!terminal_status));
    if terminal_status {
        let [receipt] = view.terminal_only_outbox.as_slice() else { panic!("expected one transport-only receipt") };
        assert_eq!((&receipt.request_id, receipt.run_id.as_str(), receipt.conversation_id.as_str()), (&original, "run-1", "conv-1"));
        assert_eq!(receipt.preview, "Synthetic native prompt");
        assert!(receipt.delivery_in_composer);
        assert!(receipt.queued_at.is_some());
    } else {
        assert!(view.terminal_only_outbox.is_empty());
    }
    assert_ne!(view.status, "Submitted to terminal");
    assert!(!view.status_error);
    assert_eq!(lock(&fake.calls).len(), 1);
    if terminal_status {
        lock(&fake.row).conversation_id = Some("successor".into());
        assert!(
            c.current().unwrap().terminal_only_outbox.is_empty(),
            "a new catalog conversation must not show the old acknowledgement"
        );
    }
}

#[test]
fn acknowledgement_loss_on_enqueue_cannot_duplicate_a_saved_message_or_its_files() {
    let root = dir("outbox-lost-ack-files");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let session = target_session("codex");
    let view = present(&c, &fake, &session, "codex");
    let path = root.join("fixture.txt");
    std::fs::write(&path, b"saved attachment").unwrap();
    c.attach_paths(view.handle, vec![path], Default::default());
    let view = until(&c, |v| v.attachments.len() == 1);
    let rx = c
        .offer_manual_send(
            &mut c.lock(),
            view.handle,
            view.rev,
            view.text_epoch,
            &view.text,
        )
        .unwrap()
        .unwrap();
    drop(rx);
    let saved = until(&c, |v| v.waiting_in_zerus.len() == 1);
    assert!(saved.attachments.is_empty());
    assert!(matches!(
        c.send_message(
            view.handle,
            view.rev,
            view.text_epoch,
            view.text.clone(),
            0,
            0
        ),
        SendReply::Busy
    ));
    drop(c);

    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let view = present(&c, &fake, &session, "codex");
    assert_eq!(view.waiting_in_zerus.len(), 1);
    lock(&fake.row).phase = Some("idle".into());
    lock(&fake.row).run_id = Some("replacement".into());
    let inspected = details(&session, "codex", false, Some(false));
    settle_next(&c, &fake, &store, inspected.clone());
    assert!(
        lock(&fake.calls).is_empty(),
        "the original name cannot substitute for the run"
    );

    lock(&fake.row).run_id = Some("run-1".into());
    let bound = Target {
        computer: session.computer.clone(),
        name: session.name.clone(),
        run_id: "run-1".into(),
        conversation_id: "conv-1".into(),
    };
    *lock(&fake.outcome) = Box::new(move |action, id| {
        let call = zerus_client_core::actions::invocation(&bound, action, id).unwrap();
        let stdin: Value = serde_json::from_slice(call.stdin.as_deref().unwrap()).unwrap();
        assert_eq!(stdin["expected_run_id"], "run-1");
        assert_eq!(stdin["expected_conversation_id"], "conv-1");
        assert_eq!(stdin["request_id"], id);
        assert_eq!(stdin["attachments"][0]["name"], "fixture.txt");
        zerus_client_core::actions::classify(
            &bound,
            action,
            &call,
            zerus_client_core::Exit::TimedOut,
        )
    });
    settle_next(&c, &fake, &store, inspected);
    let view = until(&c, |v| v.waiting_in_zerus[0].state == State::Unknown);
    assert_eq!(view.waiting_in_zerus.len(), 1);
    let calls = lock(&fake.calls);
    let Action::SendWhenIdle { attachments, .. } = &calls[0].1 else {
        panic!("expected guarded Send");
    };
    assert_eq!(attachments[0].bytes.as_ref(), b"saved attachment");
    assert_eq!(calls[0].2, view.waiting_in_zerus[0].request_id);
}

#[test]
fn waiting_messages_require_individual_confirmation_at_fifteen_minutes_for_every_agent() {
    for agent in ["codex", "claude", "kimi", "opencode", "dsh"] {
        let root = dir("outbox-confirmation-age");
        let store = drafts(&root);
        let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
        let target = target_session(agent);
        let editor = present(&c, &fake, &target, agent);
        let original = enqueue(&c, "first").waiting_in_zerus[0].clone();
        let second = enqueue(&c, "second").waiting_in_zerus[1].clone();
        let at = original.queued_at.unwrap();
        *lock(&fake.now) = at + 899.99;
        assert!(!c.current().unwrap().waiting_in_zerus[0].requires_confirmation);
        assert!(c.confirm_waiting(editor.handle, &original.request_id).is_err());
        *lock(&fake.now) = at + 900.0;
        c.tick_outbox(at + 900.0);
        assert!(c.current().unwrap().waiting_in_zerus.iter().all(|row| row.requires_confirmation));
        assert_eq!(fake.inspects.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(c.confirm_waiting(editor.handle, &second.request_id).is_err());
        assert!(c.confirm_waiting(editor.handle + 1, &original.request_id).is_err());
        let approved = c.confirm_waiting(editor.handle, &original.request_id).unwrap();
        assert!(!approved.waiting_in_zerus[0].requires_confirmation);
        assert!(approved.waiting_in_zerus[1].requires_confirmation);
        assert_eq!(approved.waiting_in_zerus[0].queued_at, original.queued_at);
        assert!(c.confirm_waiting(editor.handle, &original.request_id).is_err());
        *lock(&fake.now) = at + 1800.0;
        assert!(c.current().unwrap().waiting_in_zerus[0].requires_confirmation);
        c.confirm_waiting(editor.handle, &original.request_id).unwrap();
        c.flush();
        drop(c);
        let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
        *lock(&fake.now) = at + 1801.0;
        let restored = present(&c, &fake, &target, agent);
        assert!(restored.waiting_in_zerus[0].requires_confirmation);
        assert_eq!(restored.waiting_in_zerus[0].queued_at, original.queued_at);
        lock(&fake.row).phase = Some("idle".into());
        let idle = details(&target, agent, false, Some(false));
        settle_next(&c, &fake, &store, idle.clone());
        assert!(lock(&fake.calls).is_empty());
        let name = target.name.clone();
        *lock(&fake.outcome) = Box::new(move |_, request| Outcome::Done {
            receipt: json!({"status":"submitted","request_id":request,"name":name,
                "run_id":"run-1","conversation_id":"conv-1"}),
            cleanup: None,
        });
        c.confirm_waiting(restored.handle, &original.request_id).unwrap();
        settle_next(&c, &fake, &store, idle.clone());
        let held = until(&c, |view| view.waiting_in_zerus.len() == 1);
        assert_eq!(held.waiting_in_zerus[0].request_id, second.request_id);
        assert!(held.waiting_in_zerus[0].requires_confirmation);
        settle_next(&c, &fake, &store, idle);
        let calls = lock(&fake.calls);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].2, original.request_id);
    }
}

#[test]
fn an_expired_head_cannot_start_a_child_after_dispatch_preparation() {
    let root = dir("outbox-expiry-before-spawn");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let session = target_session("codex");
    present(&c, &fake, &session, "codex");
    let first = enqueue(&c, "original").waiting_in_zerus[0].clone();
    lock(&fake.row).phase = Some("idle".into());
    let clock = fake.clone();
    c.set_outbox_dispatch(std::sync::Arc::new(move |_, _, _, admission| {
        *lock(&clock.now) += 900.0;
        Ok(admission.spawn(|| panic!("an expired offer must never reach the terminal")))
    }));
    settle_next(&c, &fake, &store, details(&session, "codex", false, Some(false)));
    let view = until(&c, |v| v.waiting_in_zerus[0].requires_confirmation);
    let held = &view.waiting_in_zerus[0];
    assert_eq!(held.state, State::Waiting);
    assert_eq!(held.request_id, first.request_id);
    assert_eq!(held.queued_at, first.queued_at);
    assert!(lock(&fake.calls).is_empty());
}

#[test]
fn invalid_timestamps_do_not_auto_offer_or_allow_confirming_uncertain_delivery() {
    let root = dir("outbox-invalid-enqueue-clock");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let session = target_session("codex");
    let editor = present(&c, &fake, &session, "codex");
    let first = enqueue(&c, "original").waiting_in_zerus[0].clone();
    let now = first.queued_at.unwrap();
    for at in [None, Some(0.0), Some(-1.0), Some(f64::NAN), Some(f64::INFINITY), Some(now + 60.0)] {
        c.lock().composers.get_mut(&editor.key).unwrap().outbox[0].queued_at = at;
        c.tick_outbox(now);
        assert!(c.current().unwrap().waiting_in_zerus[0].requires_confirmation);
    }
    assert_eq!(fake.inspects.load(std::sync::atomic::Ordering::SeqCst), 0);
    for state in [State::Reserved, State::Unknown, State::Failed] {
        c.lock().composers.get_mut(&editor.key).unwrap().outbox[0].state = state;
        assert!(!c.current().unwrap().waiting_in_zerus[0].requires_confirmation);
        assert!(c.confirm_waiting(editor.handle, &first.request_id).is_err());
    }
}

#[test]
fn enqueue_time_is_saved_with_the_request_and_survives_queue_edits_and_reopen() {
    use sha2::{Digest, Sha256};

    const ENQUEUED: f64 = 1_793_000_200.25;
    const AFTER_WRITE: f64 = ENQUEUED + 20.0;
    let root = dir("outbox-enqueue-time");
    let store = drafts(&root);
    let (c, fake) = send_hub_on(&store);
    let target = target_session("codex");
    let view = present(&c, &fake, &target, "codex");
    let rev = view.rev + 1;
    c.edit(view.handle, rev, view.text_epoch, "same".into(), 4, 4);
    let release = hold(&store);
    *lock(&fake.now) = ENQUEUED;
    let rx = c
        .offer_manual_send(&mut c.lock(), view.handle, rev, view.text_epoch, "same")
        .unwrap()
        .unwrap();
    *lock(&fake.now) = AFTER_WRITE;
    release.send(()).unwrap();
    let SendReply::Accepted {
        view,
        waiting: true,
    } = rx.blocking_recv().unwrap()
    else {
        panic!("queue write did not settle");
    };
    let first = view.waiting_in_zerus[0].clone();
    assert_eq!(first.queued_at, Some(ENQUEUED));

    let second = enqueue(&c, "remove this").waiting_in_zerus[1].clone();
    assert_eq!(second.queued_at, Some(AFTER_WRITE));
    // A wall-clock correction cannot reorder the FIFO or change its saved times.
    *lock(&fake.now) = ENQUEUED - 3.0;
    let third = enqueue(&c, "same").waiting_in_zerus[2].clone();
    assert_ne!(first.request_id, third.request_id);
    assert_eq!(third.queued_at, Some(ENQUEUED - 3.0));

    let (tx, rx) = oneshot::channel();
    let binding = c.current().unwrap().queue_binding.unwrap();
    c.remove_waiting_intent(view.handle, &second.request_id,
        Some(WaitingRemovalIntent::Change { binding, action: QueueAction::Remove }), tx);
    let shortened = rx.blocking_recv().unwrap().unwrap();
    assert_eq!(shortened.waiting_in_zerus, vec![EntryView { requires_confirmation: true, ..first }, third]);
    c.flush();
    drop(c);

    let (c, fake) = send_hub_on(&store);
    *lock(&fake.now) = ENQUEUED - 3.0;
    let reopened = present(&c, &fake, &target, "codex");
    assert_eq!(reopened.waiting_in_zerus, shortened.waiting_in_zerus);
    c.flush();
    drop(c);

    // Simulate the previous manifest shape by removing just the new
    // optional field from a genuine saved entry.
    let key = &reopened.key;
    let folder = format!("{:x}", Sha256::digest(key.as_bytes()));
    let path = store.root().join("outbox").join(folder).join("queue.json");
    let mut raw: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(raw["entries"][0]["queued_at"], json!(ENQUEUED));
    raw["entries"][0]
        .as_object_mut()
        .unwrap()
        .remove("queued_at");
    std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();

    let (c, fake) = send_hub_on(&store);
    *lock(&fake.now) = ENQUEUED - 3.0;
    let legacy = present(&c, &fake, &target, "codex");
    assert_eq!(legacy.waiting_in_zerus[0].queued_at, None);
    assert!(legacy.waiting_in_zerus[0].requires_confirmation);
    assert_eq!(
        legacy.waiting_in_zerus[0].request_id,
        reopened.waiting_in_zerus[0].request_id
    );
    assert_eq!(legacy.waiting_in_zerus[1], reopened.waiting_in_zerus[1]);
    enqueue(&c, "later");
    let raw: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(raw["entries"][0].get("queued_at").is_none());
    assert_eq!(raw["entries"][1]["queued_at"], json!(ENQUEUED - 3.0));
}

#[test]
fn host_busy_after_the_observation_releases_only_the_exact_pre_input_reservation() {
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let root = dir("outbox-idle-admission");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let session = target_session("codex");
    present(&c, &fake, &session, "codex");
    let original = enqueue(&c, "first").waiting_in_zerus[0].clone();
    enqueue(&c, "later");
    lock(&fake.row).phase = Some("idle".into());
    let target = Target {
        computer: session.computer.clone(),
        name: session.name.clone(),
        run_id: "run-1".into(),
        conversation_id: "conv-1".into(),
    };
    let offers = AtomicUsize::new(0);
    *lock(&fake.outcome) = Box::new(move |action, id| {
        let inv = zerus_client_core::actions::invocation(&target, action, id).unwrap();
        assert!(
            inv.args
                .windows(2)
                .any(|pair| pair == ["--when-idle", "--json"])
        );
        let input = inv.stdin.as_deref().unwrap();
        let request: Value = serde_json::from_slice(input).unwrap();
        assert_eq!(request["only_when_idle"], true);
        let mut reply = json!({
            "schema":1, "status":"submitted", "request_id":id, "name":target.name,
            "run_id":target.run_id, "conversation_id":target.conversation_id,
        });
        if offers.fetch_add(1, Ordering::SeqCst) == 0 {
            reply["status"] = json!("waiting_for_idle");
            reply["proof"] = json!("native_input_lock");
            reply["input_sha256"] = json!(format!("{:x}", Sha256::digest(input)));
        }
        zerus_client_core::actions::classify(
            &target,
            action,
            &inv,
            zerus_client_core::Exit::Code {
                code: 0,
                stdout: serde_json::to_vec(&reply).unwrap(),
                stderr: String::new(),
            },
        )
    });
    let inspected = details(&session, "codex", false, Some(false));
    settle_next(&c, &fake, &store, inspected.clone());
    store.flush();
    let waiting = c.current().unwrap().waiting_in_zerus;
    assert_eq!(waiting[0], original);
    assert_eq!(lock(&fake.calls).len(), 1);
    settle_next(&c, &fake, &store, inspected);
    store.flush();
    let waiting = c.current().unwrap().waiting_in_zerus;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].preview, "later");
    let calls = lock(&fake.calls);
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].2, original.request_id);
    assert_eq!(calls[1].2, original.request_id);
}

#[test]
fn opencode_lost_acknowledgement_advances_only_on_exact_receipt_after_reopen() {
    let root = dir("opencode-outbox-lost-acknowledgement");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let session = target_session("opencode");
    present(&c, &fake, &session, "opencode");
    let queued = enqueue(&c, "same");
    let first = queued.waiting_in_zerus[0].request_id.clone();
    let queued = enqueue(&c, "same");
    let second = queued.waiting_in_zerus[1].request_id.clone();
    assert_ne!(first, second);
    *lock(&fake.outcome) = Box::new(|_, _| Outcome::Uncertain { detail: "lost stdout".into() });
    lock(&fake.row).phase = Some("idle".into());
    let idle = details(&session, "opencode", false, Some(false));
    settle_next(&c, &fake, &store, idle.clone());
    until(&c, |v| v.waiting_in_zerus.first().is_some_and(|m| m.state == State::Unknown));
    assert_eq!(lock(&fake.calls).iter().map(|call| call.2.as_str()).collect::<Vec<_>>(), [first.as_str()]);
    drop(c);

    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    present(&c, &fake, &session, "opencode");
    let reply = std::sync::Arc::new(std::sync::Mutex::new(None::<Value>));
    let reply_for_status = reply.clone();
    c.set_outbox_status(std::sync::Arc::new(move |target, action, id| {
        use zerus_client_core::actions::{outbox_receipt, outbox_status};
        let query = outbox_status(target, action, id).ok()?;
        let input: Value = serde_json::from_slice(query.stdin.as_deref()?).ok()?;
        let mut response = lock(&reply_for_status).clone()?;
        if response["input_sha256"].is_null() {
            response["input_sha256"] = input["input_sha256"].clone();
        }
        outbox_receipt(target, &query, zerus_client_core::Exit::Code {
            code: 0, stdout: serde_json::to_vec(&response).unwrap(), stderr: String::new(),
        })
    }));
    let accepted = json!({"schema": 1, "status": "submitted", "transport": "native_opencode",
        "proof": "native_opencode_receipt", "name": session.name, "native_message_id": "msg_Original",
        "run_id": "run-1", "conversation_id": "conv-1", "request_id": first});
    let mut wrong = accepted.clone();
    wrong["conversation_id"] = json!("replacement");
    *lock(&reply) = Some(wrong);
    settle_next(&c, &fake, &store, idle.clone());
    let mut wrong = accepted.clone();
    wrong["input_sha256"] = json!("wrong input");
    *lock(&reply) = Some(wrong);
    settle_next(&c, &fake, &store, idle.clone());
    assert_eq!(c.current().unwrap().waiting_in_zerus.len(), 2);
    assert!(lock(&fake.calls).is_empty());

    *lock(&reply) = Some(accepted);
    settle_next(&c, &fake, &store, details(&session, "opencode", true, Some(true)));
    let remaining = until(&c, |v| v.waiting_in_zerus.len() == 1);
    assert_eq!(remaining.waiting_in_zerus[0].request_id, second);
    assert!(lock(&fake.calls).is_empty(), "the accepted turn is still working");

    lock(&fake.row).phase = Some("idle".into());
    let name = session.name.clone();
    *lock(&fake.outcome) = Box::new(move |_, request| Outcome::Done {
        receipt: json!({"status": "submitted", "transport": "native_opencode", "request_id": request,
            "name": name, "run_id": "run-1", "conversation_id": "conv-1", "native_message_id": "msg_Second"}),
        cleanup: None,
    });
    settle_next(&c, &fake, &store, idle);
    until(&c, |v| v.waiting_in_zerus.is_empty());
    assert_eq!(lock(&fake.calls).iter().map(|call| call.2.as_str()).collect::<Vec<_>>(), [second.as_str()]);
}

#[test]
fn claude_fifo_waits_for_native_queue_and_reconciles_one_lost_acknowledgement() {
    let root = dir("claude-outbox-receipt");
    let store = drafts(&root);
    let (composers, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let session = target_session("claude");
    present(&composers, &fake, &session, "claude");
    let first = enqueue(&composers, "same").waiting_in_zerus[0].request_id.clone();
    let second = enqueue(&composers, "same").waiting_in_zerus[1].request_id.clone();
    let idle = details(&session, "claude", false, Some(false));
    let mut before = idle.clone();
    before["input_queue"] = json!({"id":"native-existing-queue"});
    lock(&fake.row).phase = Some("idle".into());
    settle_next(&composers, &fake, &store, before);
    assert!(lock(&fake.calls).is_empty());
    *lock(&fake.outcome) = Box::new(|_, _| Outcome::Uncertain { detail: "lost stdout".into() });
    settle_next(&composers, &fake, &store, idle.clone());
    let held = until(&composers, |view| view.waiting_in_zerus[0].state == State::Unknown);
    assert_eq!(held.waiting_in_zerus[0].request_id, first);
    assert_eq!(lock(&fake.calls).len(), 1);

    let prompt = "937ff07b-b157-401f-8c90-4ecfc308744e";
    let native_row = "abba57d9-57a4-441d-a81d-e0278da2eaf8";
    let original = first.clone();
    composers.set_outbox_status(std::sync::Arc::new(move |target, action, request| {
        let query = zerus_client_core::actions::outbox_status(target, action, request).unwrap();
        assert_eq!(request, original);
        let input: Value = serde_json::from_slice(query.stdin.as_deref().unwrap()).unwrap();
        let receipt = json!({"schema":1,"status":"submitted","proof":"native_claude_receipt",
            "claude_outbox":true,"transport":"terminal","native":"transcript","native_input":{
                "prompt_id":prompt,"uuid":native_row},
            "request_id":request,"name":target.name,"run_id":target.run_id,
            "conversation_id":target.conversation_id,"input_sha256":input["input_sha256"]});
        zerus_client_core::actions::outbox_receipt(target, &query, zerus_client_core::Exit::Code {
            code:0, stdout:serde_json::to_vec(&receipt).unwrap(), stderr:String::new(),
        })
    }));
    settle_next(&composers, &fake, &store, idle);
    let waiting = until(&composers, |view| view.waiting_in_zerus.len() == 1);
    assert_eq!(waiting.waiting_in_zerus[0].request_id, second);
    assert_eq!(waiting.local[0].id, first);
    assert_eq!(waiting.local[0].message_id.as_deref(), Some(prompt));
    assert_eq!(lock(&fake.calls).len(), 1);
}

#[test]
fn an_unknown_claude_head_is_confirmed_late_from_the_transcript_and_the_queue_moves_on() {
    // A slow prompt hook under load held Claude's queue entry back past the
    // settle window: the head stays unknown until the transcript records it.
    let root = dir("claude-outbox-late-confirm");
    let store = drafts(&root);
    let (composers, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    // Only this computer's sessions are checked late.
    let session = SessionRef { computer: String::new(), ..target_session("claude") };
    present(&composers, &fake, &session, "claude");
    let first = enqueue(&composers, "first").waiting_in_zerus[0].request_id.clone();
    let second = enqueue(&composers, "second").waiting_in_zerus[1].request_id.clone();
    let idle = details(&session, "claude", false, Some(false));
    lock(&fake.row).phase = Some("idle".into());
    *lock(&fake.outcome) = Box::new(|_, _| Outcome::Uncertain { detail: "Claude recorded no submission of this message".into() });
    settle_next(&composers, &fake, &store, idle.clone());
    until(&composers, |view| view.waiting_in_zerus[0].state == State::Unknown);

    let confirmed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let read = confirmed.clone();
    let original = first.clone();
    composers.set_outbox_status(std::sync::Arc::new(move |target, action, request| {
        if !read.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        let query = zerus_client_core::actions::outbox_status(target, action, request).unwrap();
        assert_eq!(request, original);
        let input: Value = serde_json::from_slice(query.stdin.as_deref().unwrap()).unwrap();
        let receipt = json!({"schema":1,"status":"submitted","proof":"native_claude_receipt",
            "claude_outbox":true,"transport":"terminal","native":"queue","native_input":null,
            "request_id":request,"name":target.name,"run_id":target.run_id,
            "conversation_id":target.conversation_id,"input_sha256":input["input_sha256"]});
        zerus_client_core::actions::outbox_receipt(target, &query, zerus_client_core::Exit::Code {
            code:0, stdout:serde_json::to_vec(&receipt).unwrap(), stderr:String::new(),
        })
    }));
    // Nothing recorded yet: the late check answers no, and waits its pause.
    *lock(&fake.outcome) = Box::new(|_, _| Outcome::Failed { detail: "delivery uncertain".into() });
    lock(&fake.calls).clear();
    settle_next(&composers, &fake, &store, idle.clone());
    let checks = || lock(&fake.calls).iter().filter(|call| call.1 == Action::ConfirmSend).count();
    until(&composers, |_| checks() == 1);
    settle_next(&composers, &fake, &store, idle.clone());
    assert_eq!(checks(), 1, "the next late check waits for its pause");
    assert_eq!(composers.current().unwrap().waiting_in_zerus[0].request_id, first);

    // Claude recorded it: the late check confirms the original, which then
    // reads as submitted, and the next message is offered.
    let flag = confirmed.clone();
    let name = session.name.clone();
    *lock(&fake.outcome) = Box::new(move |action, request| {
        if *action == Action::ConfirmSend {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        Outcome::Done {
            receipt: json!({"status":"submitted","request_id":request,"name":name,"run_id":"run-1",
                "conversation_id":"conv-1","transport":"terminal","native":"queue"}),
            cleanup: None,
        }
    });
    *lock(&fake.now) += super::LATE_CONFIRM_FIRST;
    settle_next(&composers, &fake, &store, idle.clone());
    let waiting = until(&composers, |view| view.waiting_in_zerus.first().is_none_or(|m| m.request_id != first));
    assert!(waiting.waiting_in_zerus.iter().all(|m| m.request_id != first));
    assert!(lock(&fake.calls).iter().any(|call| call.1 == Action::ConfirmSend && call.2 == first));
    let _ = second;
}

#[test]
fn saved_outbox_follows_the_session_id_through_rename_and_old_name_reuse() {
    use std::sync::Arc;

    let root = dir("outbox-rename");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, Arc::new(|job| job()));
    let original = SessionRef {
        session_id: Some("11111111-1111-4111-8111-111111111111".into()),
        ..target_session("claude")
    };
    lock(&fake.row).session_id.clone_from(&original.session_id);
    let editor = present(&c, &fake, &original, "claude");
    let file = root.join("fixture.txt");
    std::fs::write(&file, b"original attachment").unwrap();
    c.attach_paths(editor.handle, vec![file], Default::default());
    until(&c, |v| v.attachments.len() == 1);
    let queued = enqueue(&c, "the queued original");
    let id = queued.waiting_in_zerus[0].request_id.clone();
    c.edit(
        queued.handle,
        queued.rev + 1,
        queued.text_epoch,
        "separate draft".into(),
        0,
        0,
    );

    // The name lookup fallback can see a replacement. Even giving that row
    // the same run and conversation cannot substitute its different session ID.
    lock(&fake.row).session_id = Some("22222222-2222-4222-8222-222222222222".into());
    lock(&fake.row).phase = Some("idle".into());
    settle_next(&c, &fake, &store, details(&original, "claude", false, Some(false)));
    assert!(lock(&fake.calls).is_empty());

    let renamed = SessionRef {
        name: "claude/sample-project/renamed".into(),
        ..original.clone()
    };
    {
        let mut row = lock(&fake.row);
        row.name.clone_from(&renamed.name);
        row.session_id.clone_from(&renamed.session_id);
    }
    c.open(Some(renamed.clone()));
    c.observe(&state(details(&renamed, "claude", false, Some(false))));
    assert!(!c.current().unwrap().waiting_in_zerus[0].target_changed);
    let current_name = renamed.name.clone();
    *lock(&fake.outcome) = Box::new(move |_, request| Outcome::Done {
        receipt: json!({
            "request_id": request,
            "name": current_name,
            "run_id": "run-1",
            "conversation_id": "conv-1",
            "status": "submitted",
            "transport": "terminal",
        }),
        cleanup: None,
    });
    settle_next(&c, &fake, &store, details(&renamed, "claude", false, Some(false)));
    let drained = until(&c, |v| v.waiting_in_zerus.is_empty());
    assert_eq!(drained.key, queued.key);
    assert_eq!(drained.text, "separate draft");
    let calls = lock(&fake.calls);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0.name, renamed.name);
    assert_eq!(calls[0].2, id);
    assert!(matches!(&calls[0].1, Action::SendWhenIdle { text, attachments }
        if text == "the queued original" && attachments[0].bytes.as_ref() == b"original attachment"));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn check_delivery_observes_only_the_exact_unknown_claude_head() {
    use sha2::{Digest, Sha256};
    use std::sync::{Arc, Mutex};
    use zerus_client_core::actions::{invocation, outbox_receipt, outbox_status};

    let root = dir("claude-check-delivery");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, Arc::new(|job| job()));
    let session = SessionRef {
        computer: String::new(),
        session_id: Some("11111111-1111-4111-8111-111111111111".into()),
        ..target_session("claude")
    };
    lock(&fake.row).session_id.clone_from(&session.session_id);
    lock(&fake.row).catalog_source = Some(("original".into(), 1, 1));
    {
        let mut row = lock(&fake.row);
        row.name.clone_from(&session.name);
        row.process_state = "running".into();
        row.phase = Some("tool".into());
    }
    c.open(Some(session.clone()));
    let mut observation = state(details(&session, "claude", true, Some(true)));
    observation.activity[0].computer = zerus_client_core::ComputerId::local();
    c.observe(&observation);
    let initial = until(&c, |v| v.loaded && v.offers_outbox);
    let path = root.join("file.txt");
    std::fs::write(&path, b"original bytes").unwrap();
    c.attach_paths(initial.handle, vec![path.clone()], Default::default());
    until(&c, |v| v.attachments.len() == 1);
    let head_id = enqueue(&c, "same").waiting_in_zerus[0].request_id.clone();
    let queued = enqueue(&c, "same");
    let follower_id = queued.waiting_in_zerus[1].request_id.clone();
    c.edit(queued.handle, queued.rev + 1, queued.text_epoch, "next draft".into(), 0, 0);
    lock(&fake.row).phase = Some("idle".into());
    *lock(&fake.outcome) = Box::new(|_, _| Outcome::Uncertain { detail: "lost reply".into() });
    settle_next(&c, &fake, &store, details(&session, "claude", false, Some(false)));
    let held = until(&c, |v| v.waiting_in_zerus[0].state == State::Unknown);
    assert_eq!(held.text, "next draft");
    assert_eq!(held.waiting_in_zerus[0].preview, held.waiting_in_zerus[1].preview);
    assert_eq!(held.waiting_in_zerus[0].attachments.len(), 1);
    assert!(held.waiting_in_zerus[0].can_check_delivery);
    assert!(!held.waiting_in_zerus[1].can_check_delivery);
    let digest = {
        let calls = lock(&fake.calls);
        assert_eq!(calls.len(), 1);
        let (target, action, id) = &calls[0];
        format!("{:x}", Sha256::digest(invocation(target, action, id).unwrap().stdin.unwrap()))
    };
    lock(&fake.calls).clear();
    let renamed = SessionRef { name: "claude/sample-project/renamed".into(), ..session.clone() };
    lock(&fake.row).name.clone_from(&renamed.name);
    c.open(Some(renamed.clone()));
    let mut renamed_details = state(details(&renamed, "claude", false, Some(false)));
    renamed_details.activity[0].computer = zerus_client_core::ComputerId::local();
    c.observe(&renamed_details);
    let held = c.current().unwrap();
    assert!(held.waiting_in_zerus[0].can_check_delivery, "Rename hid Check delivery");
    assert!(!held.waiting_in_zerus[0].target_changed);
    std::fs::remove_file(path).unwrap();
    store.flush();
    let before = zerus_client_core::drafts::read_draft(store.root(), &held.key).draft;
    let schedule = || {
        let hub = c.lock();
        let composer = &hub.composers[&held.key];
        (composer.queue_check_at, hub.outbox_probe, hub.outbox_route_revision,
         composer.queue_writing, composer.queue_editing, composer.outbox.clone(), composer.draft.clone())
    };
    let schedule_before = schedule();
    let response = Arc::new(Mutex::new(Value::Null));
    let reads = Arc::new(Mutex::new(0));
    let (reply, count) = (response.clone(), reads.clone());
    let (exact_digest, exact_id, computer) = (digest.clone(), head_id.clone(), session.computer.clone());
    let change_route = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (changing, observation_host) = (change_route.clone(), fake.clone());
    c.set_outbox_status(Arc::new(|_, _, _| panic!("explicit check used the scheduler callback")));
    let reader = move |target: &Target, action: &Action, id: &str, source: &(String, u64, u64)| {
        assert_eq!(source, &("original".to_owned(), 1, 1));
        *lock(&count) += 1;
        assert_eq!(id, exact_id);
        assert_eq!(target.computer, computer);
        assert_eq!(target.name, "claude/sample-project/review", "read the original offer");
        let query = outbox_status(target, action, id).unwrap();
        assert!(query.args.windows(2).any(|args| args == ["delivery", "outbox-status"]));
        let input: Value = serde_json::from_slice(query.stdin.as_deref().unwrap()).unwrap();
        assert_eq!(input["input_sha256"], exact_digest);
        if changing.load(std::sync::atomic::Ordering::Relaxed) {
            lock(&observation_host.row).catalog_source = Some(("replacement".into(), 1, 1));
        }
        outbox_receipt(target, &query, zerus_client_core::Exit::Code {
            code: 0, stdout: serde_json::to_vec(&*lock(&reply)).unwrap(), stderr: String::new(),
        })
    };
    assert_eq!(c.check_delivery(held.handle, &follower_id, &reader), DeliveryObservation::Unresolved);
    assert_eq!(c.check_delivery(held.handle + 1, &head_id, &reader), DeliveryObservation::Unresolved);
    let source = lock(&fake.row).catalog_source.take();
    assert_eq!(c.check_delivery(held.handle, &head_id, &reader), DeliveryObservation::Unresolved);
    lock(&fake.row).catalog_source = source;
    assert_eq!(*lock(&reads), 0);
    let positive = json!({"schema":1,"status":"submitted","proof":"native_claude_receipt",
        "claude_outbox":true,"transport":"terminal","native":"queue",
        "request_id":head_id,"name":session.name,"run_id":"run-1",
        "conversation_id":"conv-1","input_sha256":digest});
    let mut negative = positive.clone();
    negative["status"] = json!("not_offered");
    negative["proof"] = json!("native_input_lock");
    let mut wrong = positive.clone();
    wrong["input_sha256"] = json!("wrong");
    let mut wrong_run = positive.clone();
    wrong_run["run_id"] = json!("previous-run");
    for (index, (receipt, expected)) in [
        (positive.clone(), DeliveryObservation::Accepted),
        (negative, DeliveryObservation::NoInput),
        (wrong, DeliveryObservation::Unresolved),
        (wrong_run, DeliveryObservation::Unresolved),
    ].into_iter().enumerate() {
        *lock(&response) = receipt;
        assert_eq!(c.check_delivery(held.handle, &head_id, &reader), expected);
        assert_eq!(*lock(&reads), index + 1);
        assert!(lock(&fake.calls).is_empty());
        assert_eq!(schedule(), schedule_before);
        assert_eq!(
            c.lock().composers[&held.key].delivery_check.as_ref().map(|check| check.observation),
            Some(expected)
        );
        let after = zerus_client_core::drafts::read_draft(store.root(), &held.key).draft;
        assert_eq!(after.outbox, before.outbox);
        assert_eq!(after.draft, before.draft);
    }
    *lock(&response) = positive.clone();
    change_route.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(c.check_delivery(held.handle, &head_id, &reader), DeliveryObservation::Unresolved);
    assert_eq!(*lock(&reads), 5);
    assert!(lock(&fake.calls).is_empty());
    assert_eq!(schedule(), schedule_before);
    assert!(c.lock().composers[&held.key].delivery_check.is_none());

    lock(&fake.row).catalog_source = Some(("original".into(), 1, 1));
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let stale = c.clone();
    let stale_head = head_id.clone();
    let stale_thread = std::thread::spawn(move || {
        stale.check_delivery(held.handle, &stale_head, move |_, _, _, _| {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            None
        })
    });
    started_rx.recv().unwrap();
    assert_eq!(
        c.check_delivery(held.handle, &head_id, |_, _, _, _| Some(positive)),
        DeliveryObservation::Accepted
    );
    release_tx.send(()).unwrap();
    assert_eq!(stale_thread.join().unwrap(), DeliveryObservation::Unresolved);
    assert_eq!(
        c.lock().composers[&held.key].delivery_check.as_ref().map(|check| check.observation),
        Some(DeliveryObservation::Accepted)
    );
}

#[test]
fn codex_refused_before_input_recovers_the_original_file_and_fifo_after_restart() {
    use sha2::{Digest, Sha256};
    use zerus_client_core::actions::{invocation, outbox_receipt, outbox_status};

    let root = dir("codex-refused-outbox-restart");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let session = target_session("codex");
    let view = present(&c, &fake, &session, "codex");
    let path = root.join("file.txt");
    std::fs::write(&path, b"original bytes").unwrap();
    c.attach_paths(view.handle, vec![path.clone()], Default::default());
    let file = until(&c, |v| v.attachments.len() == 1);
    let first = enqueue(&c, &file.text).waiting_in_zerus[0].clone();
    let queued = enqueue(&c, "second");
    let second = queued.waiting_in_zerus[1].clone();
    c.edit(queued.handle, queued.rev + 1, queued.text_epoch, "next draft".into(), 0, 0);
    lock(&fake.row).phase = Some("idle".into());
    let idle = details(&session, "codex", false, Some(false));
    *lock(&fake.outcome) = Box::new(|_, _| Outcome::Uncertain { detail: "lost reply".into() });
    settle_next(&c, &fake, &store, idle.clone());
    until(&c, |v| v.waiting_in_zerus[0].state == State::Unknown);
    let input = {
        let calls = lock(&fake.calls);
        assert_eq!(calls.len(), 1);
        let (target, action, id) = &calls[0];
        invocation(target, action, id).unwrap().stdin.unwrap()
    };
    c.flush();
    drop(c);
    std::fs::remove_file(path).unwrap();

    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let restored = present(&c, &fake, &session, "codex");
    assert_eq!(restored.text, "next draft");
    assert_eq!(restored.waiting_in_zerus[0].state, State::Unknown);
    assert_eq!(restored.waiting_in_zerus[1], second);
    let response = std::sync::Arc::new(std::sync::Mutex::new(None::<Value>));
    let for_status = response.clone();
    c.set_outbox_status(std::sync::Arc::new(move |target, action, id| {
        let query = outbox_status(target, action, id).ok()?;
        let value = lock(&for_status).clone()?;
        outbox_receipt(target, &query, zerus_client_core::Exit::Code {
            code: 0, stderr: String::new(), stdout: serde_json::to_vec(&value).unwrap(),
        })
    }));
    let receipt = json!({
        "schema": 1, "status": "waiting_for_idle", "transport": "terminal", "proof": "native_input_lock",
        "request_id": first.request_id, "name": session.name, "run_id": "run-1",
        "conversation_id": "conv-1", "input_sha256": format!("{:x}", Sha256::digest(&input)),
    });
    settle_next(&c, &fake, &store, idle.clone());
    assert_eq!(c.current().unwrap().waiting_in_zerus[0].state, State::Unknown);
    for (key, wrong) in [
        ("request_id", second.request_id.as_str()), ("conversation_id", "other"),
        ("input_sha256", "wrong"), ("status", "unknown"),
    ] {
        let mut invalid = receipt.clone();
        invalid[key] = json!(wrong);
        *lock(&response) = Some(invalid);
        settle_next(&c, &fake, &store, idle.clone());
        assert_eq!(c.current().unwrap().waiting_in_zerus[0].state, State::Unknown);
    }
    *lock(&response) = Some(receipt);
    settle_next(&c, &fake, &store, idle.clone());
    let waiting = until(&c, |v| v.waiting_in_zerus[0].state == State::Waiting);
    assert_eq!(waiting.waiting_in_zerus, vec![first.clone(), second.clone()]);
    settle_next(&c, &fake, &store, details(&session, "codex", true, Some(true)));
    assert!(lock(&fake.calls).is_empty(), "a receipt check never dispatches");

    let name = session.name.clone();
    *lock(&fake.outcome) = Box::new(move |_, id| Outcome::Done {
        receipt: json!({"status":"submitted","transport":"terminal","request_id":id,
            "name":name,"run_id":"run-1","conversation_id":"conv-1"}),
        cleanup: None,
    });
    lock(&fake.row).phase = Some("idle".into());
    settle_next(&c, &fake, &store, idle.clone());
    until(&c, |v| v.waiting_in_zerus.len() == 1);
    settle_next(&c, &fake, &store, idle);
    assert_eq!(until(&c, |v| v.waiting_in_zerus.is_empty()).text, "next draft");
    let calls = lock(&fake.calls);
    assert_eq!(calls.len(), 2);
    let (target, action, id) = &calls[0];
    assert_eq!(id, &first.request_id);
    assert!(matches!(action, Action::SendWhenIdle { .. }));
    assert_eq!(invocation(target, action, id).unwrap().stdin.unwrap(), input);
    assert_eq!(calls[1].2, second.request_id);
}

#[test]
fn cold_start_drains_saved_fifo_without_opening_a_composer() {
    cold_start_idle_fifo(false);
}

#[test]
fn cold_start_prefers_the_native_codex_queue_on_a_capable_idle_host() {
    cold_start_idle_fifo(true);
}

fn cold_start_idle_fifo(native: bool) {
    use zerus_client_core::drafts::read_draft;
    let root = dir(if native { "outbox-native-restart" } else { "outbox-background-restart" });
    let store = drafts(&root);
    let (first, fake) = send_hub_on(&store);
    let session = target_session("codex");
    let view = present(&first, &fake, &session, "codex");
    let path = root.join("original.txt");
    std::fs::write(&path, b"queued attachment").unwrap();
    first.attach_paths(view.handle, vec![path.clone()], Default::default());
    // The file is visible before end_attach unlocks the composer.
    let attached = until(&first, |v| v.attachments.len() == 1 && !v.attaching);
    let one = enqueue(&first, &attached.text).waiting_in_zerus[0].request_id.clone();
    let view2 = enqueue(&first, "two");
    let two = view2.waiting_in_zerus[1].request_id.clone();
    first.edit(view2.handle, view2.rev + 1, view2.text_epoch, "independent".into(), 0, 0);
    first.flush();
    store.flush();
    drop(first);
    drop(store);
    std::fs::remove_file(path).unwrap();
    let store = drafts(&root);

    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    {
        let mut row = lock(&fake.row);
        row.name.clone_from(&session.name);
        row.agent = "codex".into();
        row.process_state = "running".into();
        row.phase = Some("idle".into());
    }
    let name = session.name.clone();
    *lock(&fake.outcome) = Box::new(move |_, id| Outcome::Done {
        receipt: json!({"status":"submitted","transport":if native { "codex_queue" } else { "terminal" },
            "codex_outbox":native,"native_queued_message_id":id,"request_id":id,"name":name,
            "run_id":"run-1","conversation_id":"conv-1"}),
        cleanup: None,
    });
    let mut idle = details(&session, "codex", false, Some(false));
    // Hosts supporting only busy native handoff retain their guarded idle path.
    idle["codex_busy_outbox_supported"] = json!(true);
    let blocked = if native {
        idle["codex_idle_outbox_supported"] = json!(true);
        idle["pending_questions_complete"] = json!(true);
        idle["pending_questions"] = json!([]);
        let mut question = idle.clone();
        question["pending_questions"] = json!([{"question_id":"dialog"}]);
        question
    } else {
        details(&session, "codex", true, Some(true))
    };
    // Follow app startup on a second store without ever opening the editor.
    // A tick driven by the test would conceal a missed wake-up on restart.
    struct Ticker<'a>(&'a Composers);
    impl Drop for Ticker<'_> {
        fn drop(&mut self) {
            self.0.flush();
        }
    }
    let _ticker = Ticker(&c);
    *lock(&fake.inspected) = Some(blocked);
    c.start_ticker(true);
    crate::composer::send::tests::eventually(|| {
        fake.inspects.load(std::sync::atomic::Ordering::SeqCst) > 0 && !c.lock().outbox_probe
    });
    assert_eq!(c.lock().composers[&view.key].outbox[0].state, State::Waiting);
    assert!(c.current().is_none());
    assert!(lock(&fake.calls).is_empty());
    *lock(&fake.inspected) = Some(idle);
    let expected_counts: &[usize] = if native { &[0] } else { &[1, 0] };
    for &remaining in expected_counts {
        *lock(&fake.now) += 4.0;
        crate::composer::send::tests::eventually(|| {
            let hub = c.lock();
            hub.composers.get(&view.key).is_some_and(|composer| {
                !composer.queue_writing && composer.outbox.len() == remaining
            })
        });
    }
    let calls = lock(&fake.calls);
    assert_eq!(calls.iter().map(|call| &call.2).collect::<Vec<_>>(), [&one, &two]);
    assert!(calls.iter().all(|call| match &call.1 {
        Action::SendToCodexQueue { .. } => native,
        Action::SendWhenIdle { .. } => !native,
        _ => false,
    }));
    let (Action::SendToCodexQueue { attachments, .. } | Action::SendWhenIdle { attachments, .. }) = &calls[0].1 else {
        unreachable!()
    };
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0].bytes.as_ref(), b"queued attachment");
    assert!(c.current().is_none());
    let saved = read_draft(store.root(), &view.key);
    assert_eq!(saved.draft.draft.text, "independent");
    assert!(saved.draft.outbox.is_empty());
}

fn change(
    c: &Composers,
    before: &ComposerView,
    index: usize,
    action: QueueAction,
) -> Result<ComposerView, String> {
    let (tx, rx) = oneshot::channel();
    c.remove_waiting_intent(
        before.handle,
        &before.waiting_in_zerus[index].request_id,
        Some(WaitingRemovalIntent::Change {
            binding: before.queue_binding.clone().unwrap(),
            action,
        }),
        tx,
    );
    rx.blocking_recv().unwrap()
}

fn discard(c: &Composers, before: &ComposerView, index: usize) -> Result<ComposerView, String> {
    let (tx, rx) = oneshot::channel();
    c.remove_waiting_intent(
        before.handle,
        &before.waiting_in_zerus[index].request_id,
        Some(WaitingRemovalIntent::Discard {
            binding: before.discard_binding.clone().unwrap(),
        }),
        tx,
    );
    rx.blocking_recv().unwrap()
}

#[test]
fn stopped_claude_queue_can_be_removed_in_either_order_without_replaying_or_losing_the_draft() {
    for first in [0, 1] {
        let root = dir("stopped-claude-queue");
        let store = drafts(&root);
        let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
        let target = SessionRef {
            session_id: Some("11111111-1111-4111-8111-111111111111".into()),
            ..target_session("claude")
        };
        lock(&fake.row).session_id.clone_from(&target.session_id);
        present(&c, &fake, &target, "claude");
        let mut live = details(&target, "claude", true, Some(false));
        live["terminal_native_accept_supported"] = json!(true);
        c.observe(&state(live));
        *lock(&fake.outcome) = Box::new(|_, _| Outcome::Uncertain {
            detail: "No acknowledgement".into(),
        });
        let editor = c.current().unwrap();
        c.send_message(editor.handle, editor.rev + 1, editor.text_epoch, "first".into(), 5, 5);
        until(&c, |v| v.waiting_in_zerus.first().is_some_and(|e| e.state == State::Unknown));
        let queued = enqueue(&c, "second");
        c.edit(queued.handle, queued.rev + 1, queued.text_epoch, "new draft".into(), 9, 9);
        let file = root.join("draft.txt");
        std::fs::write(&file, b"keep this file").unwrap();
        c.attach_paths(queued.handle, vec![file], Default::default());
        let draft = until(&c, |v| v.attachments.len() == 1);
        store.flush();
        c.flush();
        drop(c);

        let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
        {
            let mut row = lock(&fake.row);
            row.session_id.clone_from(&target.session_id);
            row.state = "stopped".into();
            row.process_state = "exited".into();
            row.resumable = true;
        }
        let mut stopped = details(&target, "claude", false, Some(false));
        stopped["runtime_state"] = json!("stopped");
        stopped["process_state"] = json!("exited");
        stopped["terminal_supported"] = json!(false);
        c.open(Some(target.clone()));
        c.observe(&state(stopped.clone()));
        let held = until(&c, |v| v.loaded && v.waiting_in_zerus.len() == 2);
        assert_eq!(held.status, STOPPED_QUEUE);
        assert_eq!(held.ordinary_send_block.as_deref(), Some(STOPPED_QUEUE));
        assert!(!held.can_send && held.queue_binding.is_none() && held.skip_waiting.is_none());
        assert!(held.waiting_in_zerus.iter().all(|e| !e.can_check_terminal && !e.can_check_delivery));
        assert!(matches!(c.send_message(held.handle, held.rev + 1, held.text_epoch,
            held.text.clone(), 9, 9), SendReply::Notice { text, .. } if text == STOPPED_QUEUE));
        let kept = discard(&c, &held, first).unwrap();
        assert_eq!(kept.waiting_in_zerus, [held.waiting_in_zerus[1 - first].clone()]);
        assert_eq!(discard(&c, &held, 1 - first).unwrap_err(), QUEUE_CHANGED);
        settle_next(&c, &fake, &store, stopped);
        let empty = discard(&c, &kept, 0).unwrap();
        assert!(empty.waiting_in_zerus.is_empty() && empty.discard_binding.is_none());
        assert_eq!(empty.text, draft.text);
        assert_eq!(empty.attachments[0].name, "draft.txt");
        assert!(empty.can_send && empty.ordinary_send_block.is_none());
        assert!(matches!(c.send_message(empty.handle, empty.rev + 1, empty.text_epoch,
            empty.text, 9, 9), SendReply::Start { .. }));
        assert!(lock(&fake.calls).is_empty());
    }
}

#[test]
fn local_discard_cannot_cross_a_resume_or_a_session_replacement() {
    let root = dir("queue-discard-resume");
    let store = drafts(&root);
    let (c, fake) = send_hub_on(&store);
    let target = SessionRef {
        session_id: Some("11111111-1111-4111-8111-111111111111".into()),
        ..target_session("claude")
    };
    lock(&fake.row).session_id.clone_from(&target.session_id);
    present(&c, &fake, &target, "claude");
    assert!(enqueue(&c, "original").discard_binding.is_none());
    {
        let mut row = lock(&fake.row);
        row.state = "paused".into();
        row.process_state = "exited".into();
    }
    let paused = c.current().unwrap();
    assert!(paused.queue_binding.is_none());
    {
        let mut row = lock(&fake.row);
        row.state = "running".into();
        row.process_state = "running".into();
        row.run_id = Some("run-2".into());
    }
    assert_eq!(discard(&c, &paused, 0).unwrap_err(), QUEUE_CHANGED);
    let current = c.current().unwrap();
    assert!(current.queue_binding.is_none());
    assert_eq!(current.ordinary_send_block.as_deref(), Some(PREVIOUS_QUEUE));
    lock(&fake.row).session_id = Some("22222222-2222-4222-8222-222222222222".into());
    assert!(c.current().unwrap().discard_binding.is_none());
    assert_eq!(discard(&c, &current, 0).unwrap_err(), QUEUE_CHANGED);
    lock(&fake.row).session_id.clone_from(&target.session_id);
    assert!(discard(&c, &current, 0).unwrap().waiting_in_zerus.is_empty());
    assert!(lock(&fake.calls).is_empty());
}

#[test]
fn waiting_changes_preserve_files_draft_and_fifo_across_restart() {
    use crate::composer::files::waiting_file;
    let root = dir("outbox-modify");
    let store = drafts(&root);
    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let target = target_session("codex");
    let view = present(&c, &fake, &target, "codex");
    let path = root.join("original.txt");
    std::fs::write(&path, b"original file").unwrap();
    c.attach_paths(view.handle, vec![path], Default::default());
    let file = until(&c, |v| v.attachments.len() == 1);
    let text = format!("  first {}\n", file.attachments[0].reference);
    let first = enqueue(&c, &text);
    let original = &first.waiting_in_zerus[0];
    assert_eq!(original.original_text.as_ref(), Some(&text));
    assert_eq!(original.previews[0].excerpt.as_deref(), Some("original file"));
    let preview = format!("{}/{}/0", first.handle, original.request_id);
    assert_eq!(waiting_file(&c, &preview).unwrap().as_ref(), b"original file");
    assert!(waiting_file(&c, &format!("{preview}/1")).is_none());
    enqueue(&c, "second");
    enqueue(&c, "third");
    let draft = root.join("draft.txt");
    std::fs::write(&draft, b"keep me").unwrap();
    c.attach_paths(view.handle, vec![draft], Default::default());
    let draft = until(&c, |v| v.attachments.len() == 1);
    c.edit(draft.handle, draft.rev + 1, draft.text_epoch, "continue here".into(), 5, 2);
    store.flush();
    let before = c.current().unwrap();
    assert!(change(&c, &first, 0, QueueAction::Remove).is_err());
    assert!(change(&c, &before, 0, QueueAction::Earlier).is_err());
    assert!(change(&c, &before, 1, QueueAction::Edit { text: " ".into() }).is_err());
    assert!(change(&c, &before, 1, QueueAction::Edit { text: "x".repeat(MAX_TEXT_BYTES + 1) }).is_err());
    let moved = change(&c, &before, 0, QueueAction::Later).unwrap();
    assert_eq!(moved.waiting_in_zerus[1], *original);
    assert!(change(&c, &before, 0, QueueAction::Remove).is_err());
    let edited = change(&c, &moved, 1, QueueAction::Edit { text: "revised [File #1]".into() }).unwrap();
    let replacement = &edited.waiting_in_zerus[1];
    assert_ne!(replacement.request_id, original.request_id);
    assert_eq!(replacement.queued_at, original.queued_at);
    assert_eq!(replacement.attachments, original.attachments);
    assert!(waiting_file(&c, &preview).is_none());
    let removed = change(&c, &edited, 2, QueueAction::Remove).unwrap();
    assert_eq!(removed.text, before.text);
    assert_eq!((removed.anchor, removed.position), (before.anchor, before.position));
    assert_eq!(removed.attachments, before.attachments);
    assert!(lock(&fake.calls).is_empty());
    c.flush();
    drop(c);

    let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
    let reopened = present(&c, &fake, &target, "codex");
    assert_eq!(reopened.waiting_in_zerus, removed.waiting_in_zerus);
    assert_eq!(reopened.text, "continue here");
    assert_eq!(reopened.attachments[0].name, "draft.txt");
    let name = target.name.clone();
    *lock(&fake.outcome) = Box::new(move |_, id| Outcome::Done {
        receipt: json!({"status":"submitted","request_id":id,"name":name,"run_id":"run-1","conversation_id":"conv-1"}),
        cleanup: None,
    });
    lock(&fake.row).phase = Some("idle".into());
    for _ in 0..2 {
        settle_next(&c, &fake, &store, details(&target, "codex", false, Some(false)));
        store.flush();
    }
    let calls = lock(&fake.calls);
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].2, before.waiting_in_zerus[1].request_id);
    assert_eq!(calls[1].2, replacement.request_id);
    assert!(matches!(&calls[1].1, Action::SendWhenIdle { text, attachments }
        if text == "revised [File #1]" && attachments[0].bytes.as_ref() == b"original file"));
}

#[test]
fn inspection_and_durable_reservation_fence_a_competing_edit_in_both_orders() {
    use crate::composer::send::tests::{held_spawn, next_job};
    let root = dir("outbox-edit-race");
    let store = drafts(&root);
    let (spawn, jobs) = held_spawn();
    let (c, fake) = send_hub_with(&store, spawn);
    let session = target_session("codex");
    present(&c, &fake, &session, "codex");
    let before = enqueue(&c, "entered");
    lock(&fake.row).phase = Some("idle".into());
    *lock(&fake.inspected) = Some(details(&session, "codex", false, Some(false)));
    let name = session.name.clone();
    *lock(&fake.outcome) = Box::new(move |_, id| Outcome::Done {
        receipt: json!({"status":"waiting_for_idle","proof":"native_input_lock","request_id":id,
            "name":name,"run_id":"run-1","conversation_id":"conv-1"}),
        cleanup: None,
    });
    c.tick_outbox(1_793_000_100.0);
    let probe = next_job(&jobs);
    let edited = change(&c, &before, 0, QueueAction::Edit { text: "edited".into() }).unwrap();
    probe();
    store.flush();
    assert!(lock(&jobs).is_empty());
    assert!(lock(&fake.calls).is_empty());

    c.tick_outbox(1_793_000_110.0);
    next_job(&jobs)();
    store.flush();
    let reserved = c.current().unwrap();
    assert!(reserved.queue_binding.is_none());
    assert_eq!(reserved.waiting_in_zerus[0].state, State::Reserved);
    assert!(change(&c, &edited, 0, QueueAction::Edit { text: "late".into() }).is_err());
    assert!(change(&c, &edited, 0, QueueAction::Remove).is_err());
    next_job(&jobs)();
    store.flush();
    let returned = c.current().unwrap();
    assert_eq!(returned.waiting_in_zerus, edited.waiting_in_zerus);
    assert!(change(&c, &edited, 0, QueueAction::Remove).is_err(), "ABA through Reserved");
    let after = change(&c, &returned, 0, QueueAction::Edit { text: "after busy".into() }).unwrap();
    assert_ne!(after.waiting_in_zerus[0].request_id, lock(&fake.calls)[0].2);
    assert_eq!(lock(&fake.calls).len(), 1);
    let mut stale = after.clone();
    stale.queue_binding.as_mut().unwrap().target.run_id = "another".into();
    assert!(change(&c, &stale, 0, QueueAction::Remove).is_err());
    lock(&fake.row).conversation_id = Some("successor".into());
    assert!(change(&c, &after, 0, QueueAction::Remove).is_err());
}

#[test]
fn waiting_actions_cannot_rewrite_or_cross_delivery_barriers() {
    let root = dir("outbox-barriers");
    let store = drafts(&root);
    let (c, fake) = send_hub_on(&store);
    let target = target_session("claude");
    present(&c, &fake, &target, "claude");
    enqueue(&c, "one");
    let before = enqueue(&c, "two");
    assert!(change(&c, &before, 0, QueueAction::Edit { text: "/clear".into() }).is_err());
    for state in [State::Unknown, State::Failed] {
        let mut entries = c.lock().composers[&before.key].outbox.clone();
        entries[0].state = state;
        assert!(change_waiting(&mut entries, 0, QueueAction::Edit { text: "late".into() }).is_err());
        assert!(change_waiting(&mut entries, 0, QueueAction::Later).is_err());
        assert!(change_waiting(&mut entries, 1, QueueAction::Earlier).is_err());
    }
    let (tx, rx) = oneshot::channel();
    c.remove_waiting_intent(before.handle, &before.waiting_in_zerus[0].request_id, None, tx);
    assert!(rx.blocking_recv().unwrap().is_err());
}

#[test]
fn cold_queue_requires_its_own_choice_for_each_ready_claude_message() {
    use crate::composer::send::Answer;
    use zerus_client_core::cache::ColdAction::*;
    for action in [Send, Compact, Clear] {
        let root = dir("cold-claude-queue");
        let store = drafts(&root);
        let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
        let target = target_session("claude");
        present(&c, &fake, &target, "claude");
        let first = enqueue(&c, "first").waiting_in_zerus[0].request_id.clone();
        let second = enqueue(&c, "second").waiting_in_zerus[1].request_id.clone();
        let v = c.current().unwrap();
        c.edit(
            v.handle,
            v.rev + 1,
            v.text_epoch,
            "other draft".into(),
            0,
            0,
        );
        store.flush();
        let mut idle = details(&target, "claude", false, Some(false));
        idle["cache_hint"] = json!({"status":"cold"});
        idle["pending_questions_complete"] = json!(true);
        idle["pending_questions"] = json!([{"source":"claude_permission_mode"}]);
        lock(&fake.row).phase = Some("idle".into());
        c.observe(&state(idle.clone()));
        settle_next(&c, &fake, &store, idle.clone());
        assert!(c.current().unwrap().cold_queue.is_none());
        idle["pending_questions"] = json!([]);
        c.observe(&state(idle.clone()));
        settle_next(&c, &fake, &store, idle.clone());
        let offer = c.current().unwrap().cold_queue.expect("one cold offer");
        assert_eq!(offer.request_id, first);
        assert!(offer.prompt.choices.iter().all(|choice| choice.enabled));
        assert!(lock(&fake.calls).is_empty());
        settle_next(&c, &fake, &store, idle.clone());
        assert_eq!(c.current().unwrap().cold_queue.unwrap().token, offer.token);
        *lock(&fake.outcome) = Box::new(move |_, id| Outcome::Done {
            receipt: json!({"request_id":id, "name":target.name, "run_id":"run-1",
                "conversation_id":"conv-1", "status":"submitted"}),
            cleanup: None,
        });
        let reply = c.answer(offer.token, Answer::Cold { action });
        store.flush();
        if action == Clear {
            assert!(matches!(reply, SendReply::ClearContext { .. }));
            assert!(lock(&fake.calls).is_empty());
            assert_eq!(c.current().unwrap().waiting_in_zerus.len(), 2);
            continue;
        }
        if action == Compact {
            until(&c, |v| v.queue_compacting);
            let id = lock(&fake.calls)[0].2.clone();
            assert!(matches!(lock(&fake.calls)[0].1, Action::CompactContext));
            idle["compact_context_request"] = json!({"request_id":"other","status":"completed"});
            settle_next(&c, &fake, &store, idle.clone());
            assert_eq!(lock(&fake.calls).len(), 1);
            idle["compact_context_request"]["request_id"] = json!(id);
            settle_next(&c, &fake, &store, idle.clone());
            assert!(matches!(&lock(&fake.calls)[1].1, Action::Send {
                expected_compaction_id:Some(command), text, .. } if command == &id && text=="first"));
        }
        let v = until(&c, |v| v.waiting_in_zerus.len() == 1);
        assert_eq!(v.waiting_in_zerus[0].request_id, second);
        assert_eq!(v.text, "other draft");
        assert_eq!(lock(&fake.calls).last().unwrap().2, first);
        settle_next(&c, &fake, &store, idle.clone());
        let next = c.current().unwrap().cold_queue.unwrap();
        assert_ne!(next.token, offer.token);
        c.answer(offer.token, Answer::Cold { action: Send });
        assert_eq!(
            lock(&fake.calls).len(),
            if action == Compact { 2 } else { 1 }
        );
        assert_eq!(next.request_id, second);
    }
}

#[test]
fn cold_queue_rechecks_selection_input_and_compaction_before_delivery() {
    use crate::composer::send::Answer;
    use zerus_client_core::cache::ColdAction;
    for change in [
        "cancel",
        "background",
        "selection",
        "new question",
        "unconfirmed",
        "failed",
        "timeout",
    ] {
        let root = dir("cold-queue-stale");
        let store = drafts(&root);
        let (c, fake) = send_hub_with(&store, std::sync::Arc::new(|job| job()));
        let target = target_session("claude");
        present(&c, &fake, &target, "claude");
        let queued = enqueue(&c, "original");
        let original = &queued.waiting_in_zerus[0].request_id;
        let mut idle = details(&target, "claude", false, Some(false));
        idle["session_usage"] = json!({"prompt_cache":{"status":"warm","expires_at":1.0}});
        idle["pending_questions_complete"] = json!(true);
        idle["pending_questions"] = json!([]);
        lock(&fake.row).phase = Some("idle".into());
        c.observe(&state(idle.clone()));
        if change == "background" {
            c.open(None);
            settle_next(&c, &fake, &store, idle);
            assert!(lock(&fake.calls).is_empty());
            assert!(c.lock().queue_prompt.is_none());
            continue;
        }
        settle_next(&c, &fake, &store, idle.clone());
        let token = c.current().unwrap().cold_queue.unwrap().token;
        let send = Answer::Cold {
            action: ColdAction::Send,
        };
        match change {
            "cancel" => {
                c.answer(token, Answer::Cancel);
                assert_ne!(c.current().unwrap().cold_queue.unwrap().token, token);
                c.answer(token, send);
            }
            "selection" => {
                c.open(None);
                c.answer(token, send);
            }
            "new question" | "unconfirmed" => {
                if change == "new question" {
                    idle["pending_questions"] = json!([{"source":"hook"}]);
                } else {
                    idle["previous_message_pending"] = json!(true);
                }
                // The selected view has not caught up yet. The fresh inspection
                // after reservation still prevents a native send.
                *lock(&fake.inspected) = Some(idle);
                c.answer(token, send);
                until(&c, |v| v.waiting_in_zerus[0].state == State::Waiting);
            }
            _ => {
                c.answer(
                    token,
                    Answer::Cold {
                        action: ColdAction::Compact,
                    },
                );
                until(&c, |v| v.queue_compacting);
                let id = lock(&fake.calls)[0].2.clone();
                if change == "timeout" {
                    *lock(&fake.now) += 601.;
                } else {
                    idle["compact_context_request"] = json!({"request_id":id,"status":"failed"});
                }
                settle_next(&c, &fake, &store, idle.clone());
                let v = until(&c, |v| v.waiting_in_zerus[0].state == State::Failed);
                assert_eq!(&v.waiting_in_zerus[0].request_id, original);
                idle["session_usage"] = Value::Null;
                settle_next(&c, &fake, &store, idle);
                assert_eq!(lock(&fake.calls).len(), 1);
                assert!(matches!(lock(&fake.calls)[0].1, Action::CompactContext));
                continue;
            }
        }
        store.flush();
        assert!(lock(&fake.calls).is_empty(), "{change}");
        let draft = zerus_client_core::drafts::read_draft(store.root(), &queued.key).draft;
        assert_eq!(&draft.outbox[0].request_id, original);
        assert_eq!(draft.outbox[0].state, State::Waiting);
    }
}
