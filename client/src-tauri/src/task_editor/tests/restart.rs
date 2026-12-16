//! Exit after the durable handoff, before the editor can see the reply.
//! The transport is a fixture. The editor, outbox and draft files are real.
use super::*;
use zerus_client_core::{desktop::task_message as wire, task_feedback::Delivery};

const CHILD: &str = "ZERUS_TEST_TASK_EDITOR_EXIT";
const EPOCH: &str = "22222222-2222-4222-8222-222222222222";

#[test]
fn queue_then_exit() {
    let Some(directory) = std::env::var_os(CHILD) else {
        return;
    };
    let store = Arc::new(DraftStore::open(PathBuf::from(directory).join("drafts")));
    let (hub, _) = crate::composer::tests::hub_on(&store);
    let mut slot = slot(Mode::Note);
    let mut attachment = file(42);
    attachment.bytes = Arc::from(vec![42; 150_000]);
    slot.stored.draft.attachments.push(attachment);
    let mut task = detail("");
    task["stage_at"] = json!(123);
    let delivery = Delivery {
        mode: "queue".into(),
        stage_at: 123,
        dispatch_id: String::new(),
        review: None,
    };
    let route = Route {
        send: &|_, outbox| {
            (outbox.handoff)().unwrap();
            std::process::exit(0);
        },
        check: &no_check,
    };
    let unexpected = submitted_with_delivery(
        &mut slot,
        &hub,
        task,
        false,
        Some(&delivery),
        Some(&route),
        &no_direct,
    );
    panic!("expected an exit at handoff, got {unexpected:?}");
}

#[test]
fn reopened_attachment_uses_only_the_original_receipt() {
    let root = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "task_editor::tests::restart::queue_then_exit"])
        .env(CHILD, root.path())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("editor failed to exit at handoff");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(child.wait().unwrap().success());

    let store = Arc::new(DraftStore::open(root.path().join("drafts")));
    let (hub, _) = crate::composer::tests::hub_on(&store);
    let mut reopened = open_slot(
        &TaskEditor::default(),
        &hub,
        "example".into(),
        ID.into(),
        Mode::Note,
        |_, _| panic!("no refresh of the original"),
        no_files,
    )
    .unwrap();
    assert!(reopened.recovery);
    let record = outbox::pending(store.root(), "example", ID)
        .unwrap()
        .unwrap();
    assert!(outbox::handed_off(store.root(), "example", ID, &record).unwrap());
    let (projection, blobs) = tasks_write::references::project(&record).unwrap();
    assert_eq!(blobs, [vec![42; 150_000]]);
    let id = record["id"].as_str().unwrap();
    let verified = wire::Intent {
        scope: wire::Scope {
            configuration: "a".repeat(64),
            service_epoch: EPOCH.into(),
        },
        project: "example".into(),
        task_id: ID.into(),
        request_id: id.into(),
        original: projection.to_string(),
        form: wire::Form::ReferenceV1,
    }
    .verify()
    .unwrap();
    let mut receipt = wire::Receipt {
        binding: verified.binding,
        admission_epoch: EPOCH.into(),
        revision: 3,
        phase: wire::Phase::Recorded,
        drained: false,
        code: String::new(),
        outcome: Some(wire::Outcome {
            request_id: id.into(),
            mode: "queue".into(),
            dispatch_id: String::new(),
            state: "queued".into(),
        }),
    };
    let submit = |slot: &mut Slot, recover, receipt: &wire::Receipt| {
        let route = Route {
            send: &|_, _| panic!("a handed-off message must never be resubmitted"),
            check: &|original| {
                assert_eq!(original, &record);
                task_message::settled(receipt, &verified.plan)
            },
        };
        submitted_with_delivery(
            slot,
            &hub,
            detail(""),
            recover,
            None,
            Some(&route),
            &no_direct,
        )
    };
    assert!(submit(&mut reopened, false, &receipt).is_err());
    assert_eq!(
        submit(&mut reopened, true, &receipt),
        Err(HANDED_OFF_OPEN.into())
    );
    assert_eq!(
        reopened.stored.draft.attachments[0].bytes.as_ref(),
        blobs[0]
    );
    receipt.drained = true;
    let mut other = receipt.clone();
    other.outcome.as_mut().unwrap().request_id = uuid::Uuid::new_v4().to_string();
    assert_eq!(
        submit(&mut reopened, true, &other),
        Err(HANDED_OFF_OPEN.into())
    );
    assert!(outbox::handed_off(store.root(), "example", ID, &record).unwrap());
    assert!(submit(&mut reopened, true, &receipt).unwrap());
    assert!(outbox::pending(store.root(), "example", ID)
        .unwrap()
        .is_none());
    assert!(load(&store, &reopened.key())
        .unwrap()
        .draft
        .draft
        .attachments
        .is_empty());
}
