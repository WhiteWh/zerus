use super::*;

fn reply(component: &str, operation: &str, present: bool) -> Value {
    let mut value = json!({"schema":1,"operation":operation,"configuration":"a".repeat(64),
        "registered":present,"changed":operation=="install","started":false,"stopped":false});
    if component == TASK {
        value["task_name"] = "hgs-desktop-S-1-5-21-1000".into();
        value["selected_mode"] = if present {
            "passive".into()
        } else {
            Value::Null
        };
        for key in ["running_mode", "pending_transition", "first_choice_lost"] {
            value[key] = Value::Null;
        }
    } else {
        value["abi"] = TOAST.into();
    }
    value
}

fn view(task: bool, alerts: bool) -> View {
    View::read(
        &reply(TASK, "status", task),
        &reply(ALERTS, "status", alerts),
        None,
        false,
    )
    .unwrap()
}

#[test]
fn fresh_setup_registers_passive_task_before_toasts_and_reads_both_back() {
    let mut calls = vec![];
    let before = view(false, false);
    assert!(before.permits(Action::Install));
    assert!(!before.permits(Action::Connect));
    install(&before, |component, op| {
        calls.push(format!("{component} {op}"));
        Ok(reply(component, op, true))
    })
    .unwrap();
    assert_eq!(
        calls,
        [
            "registration install",
            "registration status",
            "notification-registration install",
            "notification-registration status"
        ]
    );
    assert!(!view(true, true).permits(Action::Install));
    assert!(view(true, true).permits(Action::Connect));
    assert!(!view(true, true).permits(Action::Forget));
}

#[test]
fn existing_background_task_is_never_reinstalled_to_restore_toasts() {
    let mut task = reply(TASK, "status", true);
    task["selected_mode"] = "background".into();
    task["running_mode"] = "background".into();
    let before = View::read(
        &task,
        &reply(ALERTS, "status", false),
        Some(&"a".repeat(64)),
        true,
    )
    .unwrap();
    assert!(before.running && before.selected && before.permits(Action::Forget));
    install(&before, |component, op| {
        assert_eq!(component, ALERTS);
        Ok(reply(component, op, true))
    })
    .unwrap();
}

#[test]
fn ambiguous_install_or_readback_stops_before_toasts_and_never_retries() {
    for step in [0, 1] {
        let mut calls = 0;
        assert!(install(&view(false, false), |component, op| {
            assert_eq!(component, TASK);
            calls += 1;
            if calls == step + 1 {
                return Err(UNAVAILABLE);
            }
            Ok(reply(component, op, true))
        })
        .is_err());
        assert_eq!(calls, step + 1);
    }
    for field in [
        "configuration",
        "registered",
        "stopped",
        "started",
        "task_name",
        "operation",
    ] {
        assert!(install(&view(false, false), |component, op| {
            assert_eq!((component, op), (TASK, "install"));
            let mut r = reply(component, op, true);
            r[field] = Value::Null;
            Ok(r)
        })
        .is_err());
    }
}

#[test]
fn inconsistent_or_pending_state_has_no_setup_action() {
    let task = reply(TASK, "status", true);
    let alerts = reply(ALERTS, "status", true);
    for field in [
        "first_choice_lost",
        "pending_transition",
        "running_mode",
        "changed",
        "registered",
        "configuration",
    ] {
        let mut invalid = task.clone();
        invalid[field] = json!({});
        assert!(View::read(&invalid, &alerts, None, false).is_err());
    }
    for field in [
        "abi",
        "previous_image",
        "registered",
        "configuration",
        "changed",
    ] {
        let mut invalid = alerts.clone();
        invalid[field] = "b".repeat(64).into();
        assert!(View::read(&task, &invalid, None, false).is_err());
    }
    assert!(View::read(&task, &alerts, Some(&"b".repeat(64)), false).is_err());
}

#[test]
fn startup_requires_the_selected_configuration_and_an_owned_task() {
    let choice = "a".repeat(64);
    let mut task = reply(TASK, "status", true);
    assert!(selected_task(&task, &choice));
    assert!(!selected_task(&task, &"b".repeat(64)));
    assert!(!selected_task(&reply(TASK, "status", false), &choice));
    assert!(!selected_task(&reply(TASK, "install", true), &choice));
    task["pending_transition"] = json!({"request_id":"pending"});
    assert!(selected_task(&task, &choice));
    assert!(task_status(&task).is_err());
    task["task_name"] = "foreign".into();
    assert!(!selected_task(&task, &choice));
}

#[cfg(windows)]
#[test]
#[ignore = "read-only check against an isolated Windows HGS_TEST_BIN"]
fn installed_cli_registration_status_uses_the_real_pinned_transport() {
    native::probe_fixture(PathBuf::from(std::env::var_os("HGS_TEST_BIN").unwrap()));
}

#[test]
fn legacy_ownership_only_offers_repair_and_checks_the_exact_receipt() {
    let value = json!({"schema":1,"configuration":"a".repeat(64),"review":"b".repeat(64),
        "folders":[r"C:\Users\example\.local\state\hgs\sessions"]});
    let review = Recovery::read(value.clone()).unwrap();
    let panel = Panel::Recovery(review.clone());
    assert_eq!(panel.configuration(), view(false, false).configuration);
    assert!(panel.permits(Action::Repair));
    for action in [Action::Install, Action::Connect, Action::Forget] {
        assert!(!panel.permits(action));
    }
    assert!(!Panel::Registration(view(false, false)).permits(Action::Repair));
    let mut receipt =
        json!({"schema":1,"configuration":review.configuration,"repaired":review.review});
    assert_eq!(review.verify(&receipt), Ok(()));
    for field in ["configuration", "repaired"] {
        receipt[field] = "c".repeat(64).into();
        assert!(review.verify(&receipt).is_err());
        receipt[field] = if field == "configuration" {
            review.configuration.clone()
        } else {
            review.review.clone()
        }
        .into();
    }
    for (field, invalid) in [
        ("schema", json!(2)),
        ("folders", json!([])),
        ("folders", json!(["bad\npath"])),
        ("review", json!("")),
        ("task", json!(false)),
    ] {
        let mut bad = value.clone();
        bad[field] = invalid;
        assert!(Recovery::read(bad).is_err());
    }
}

#[cfg(windows)]
#[test]
#[ignore = "read-only check against an explicitly selected legacy Windows profile and HGS_TEST_BIN"]
fn legacy_profile_can_review_folders_through_the_pinned_transport() {
    native::recovery_fixture(PathBuf::from(std::env::var_os("HGS_TEST_BIN").unwrap()));
}
