use super::*;

#[test]
fn public_readiness_returns_phase_and_node_data_without_writes() {
    let mut h = Harness::new();
    let node = h.add(&person(), 1);
    let before = h.store.team(TEAM).unwrap();
    let events = h.store.journal(TEAM, 200, None).unwrap();
    let changes: u64 = h
        .store
        .db
        .as_ref()
        .unwrap()
        .query_row("SELECT total_changes()", [], |r| r.get(0))
        .unwrap();
    let view = super::super::readiness(&h.store, TEAM).unwrap();
    assert_eq!(view.nodes, vec![h.node(node)]);
    assert_eq!(view.phases, h.store.phases(TEAM, 200, None).unwrap().rows);
    assert_eq!(h.store.team(TEAM).unwrap(), before);
    assert_eq!(h.store.journal(TEAM, 200, None).unwrap(), events);
    assert_eq!(
        h.store
            .db
            .as_ref()
            .unwrap()
            .query_row("SELECT total_changes()", [], |r| r.get::<_, u64>(0))
            .unwrap(),
        changes
    );
}

#[test]
fn public_readiness_uses_archived_dependencies_and_stage_targets_as_leaves() {
    let mut h = Harness::new();
    h.settings(|s| s.integration = Integration::None);
    for id in 1..=3 {
        let node = h.add(&person(), id);
        let mut op = route(node);
        if id > 1 {
            if let Operation::Route { deps, .. } = &mut op {
                deps.push(Dep {
                    node: id - 1,
                    kind: DepKind::Hard,
                });
            }
        }
        h.run(&person(), op).unwrap();
        h.observe(node, TaskStage::Done);
    }
    let live = h.add(&person(), 4);
    let stage = h.add(&person(), 5);
    let mut op = route(live);
    if let Operation::Route { deps, .. } = &mut op {
        deps.push(Dep {
            node: 3,
            kind: DepKind::Hard,
        });
    }
    h.run(&person(), op).unwrap();
    let mut n = h.node(stage);
    n.kind = NodeKind::Stage;
    n.stage_of = Some(2);
    h.store
        .db
        .as_ref()
        .unwrap()
        .execute(
            "UPDATE nodes SET data=?3 WHERE team=?1 AND id=?2",
            params![TEAM, stage, rows::node_payload(&n).unwrap()],
        )
        .unwrap();
    let view = super::super::readiness(&h.store, TEAM).unwrap();
    assert_eq!(
        view.nodes.iter().map(|n| n.id).collect::<Vec<_>>(),
        vec![2, 3, 4, 5]
    );
    assert!(view.nodes[0].deps.is_empty() && view.nodes[1].deps.is_empty());
    assert_eq!(
        view.nodes[2].deps,
        vec![Dep {
            node: 3,
            kind: DepKind::Hard
        }]
    );
    assert_eq!(view.nodes[3].stage_of, Some(2));
}

#[test]
fn public_readiness_refuses_unknown_teams_and_preview_off_without_initializing() {
    let h = Harness::empty();
    refused(super::super::readiness(&h.store, TEAM), code::NOT_FOUND);
    assert!(!h.temp.path().join("teams/teams-v1.sqlite3").exists());
    std::fs::remove_file(h.temp.path().join("teams/preview")).unwrap();
    refused(
        super::super::readiness(&h.store, TEAM),
        code::TEAMS_INACTIVE,
    );
    let h = Harness::new();
    refused(super::super::readiness(&h.store, TEAM_B), code::NOT_FOUND);
}

#[test]
fn public_readiness_refuses_oversized_phase_node_and_byte_views() {
    let mut h = Harness::new();
    let phase = h.store.phases(TEAM, 1, None).unwrap().rows[0].clone();
    for n in 1..=200 {
        let mut p = phase.clone();
        p.n = n;
        h.store
            .db
            .as_ref()
            .unwrap()
            .execute(
                "INSERT INTO phases(team,n,data) VALUES(?1,?2,?3)",
                params![TEAM, n, encode(&p).unwrap()],
            )
            .unwrap();
    }
    refused(super::super::readiness(&h.store, TEAM), code::OVER_CAP);
    h = Harness::new();
    seed_nodes(&mut h, 601, 0);
    refused(super::super::readiness(&h.store, TEAM), code::OVER_CAP);
    h = Harness::new();
    seed_nodes(&mut h, 130, 65_536);
    refused(super::super::readiness(&h.store, TEAM), code::OVER_CAP);
}
fn seed_nodes(h: &mut Harness, count: u32, text_bytes: usize) {
    let first = h.add(&person(), 1);
    let mut n = h.node(first);
    let tx = h.store.db.as_mut().unwrap().transaction().unwrap();
    n.text = "x".repeat(text_bytes);
    for id in 2..=count {
        n.id = id;
        n.task = Some(task(id));
        tx.execute("INSERT INTO node_identity(team,id,task_project,task_uuid) VALUES(?1,?2,'example-project',?3)",params![TEAM,id,task(id).uuid]).unwrap();
        tx.execute("INSERT INTO nodes(team,id,data,rank,admitted,routed,task_revision,task_stage,task_cancelled) VALUES(?1,?2,?3,'',1,1,'fixture','todo',0)",params![TEAM,id,rows::node_payload(&n).unwrap()]).unwrap();
    }
    tx.commit().unwrap();
}

#[test]
fn only_an_explicit_lead_assignment_without_a_higher_gate_can_be_scheduled() {
    use zerus_team_plan::ready::{self, MemberView, PlanView};
    let mut h = Harness::new();
    let lead = h.bind("lead");
    let node = h.add(&person(), 1);
    let mut op = route(node);
    if let Operation::Route { assignee, .. } = &mut op {
        *assignee = Some("lead".into());
    }
    assert!(h.run(&lead, op.clone()).is_err());
    h.settings(|s| s.delegations.autonomy = Some(Autonomy::NEW_TEAM));
    h.run(&lead, op).unwrap();
    let team = h.store.team(TEAM).unwrap().unwrap();
    let r = super::super::readiness(&h.store, TEAM).unwrap();
    let members = [MemberView {
        id: "lead".into(),
        role: "lead".into(),
        state: MemberState::Active,
        free: true,
    }];
    let view = PlanView {
        phases: &r.phases,
        nodes: &r.nodes,
        members: &members,
        lead: &team.lead,
        integration: team.settings.integration,
    };
    assert!(ready::handouts(&view).is_empty());
    let scheduled = ready::team_handouts(&view, Some(&team));
    assert_eq!(scheduled.len(), 1);
    assert_eq!(scheduled[0].member, "lead");
    for gate in 0..10 {
        let mut t = team.clone();
        let mut nodes = r.nodes.clone();
        match gate {
            0 => t.settings.delegations.autonomy = None,
            1 => t.settings.delegations.accept_results = false,
            2 => t.settings.delegations.merge_accepted = false,
            3 => t.bundle.pipelines[0].stages = fixture().team.bundle.pipelines[0].stages.clone(),
            4 => t.bundle.pipelines[0].accept = Acceptance::Person,
            5 => t.settings.phase_acceptance = Acceptance::Person,
            6 => nodes[0].kind = NodeKind::Stage,
            7 => nodes[0].source = NodeSource::Planned,
            8 => nodes[0].assignee = None,
            _ => t.status = TeamStatus::Paused,
        }
        assert!(
            ready::team_handouts(
                &PlanView {
                    nodes: &nodes,
                    ..view
                },
                Some(&t)
            )
            .is_empty(),
            "gate {gate}"
        );
    }
    let mut old = team.settings;
    old.delegations.autonomy = None;
    old.delegations.answer_members = false;
    assert!(h
        .run(&person(), Operation::ChangeSettings { settings: old })
        .is_err());
}

#[test]
fn template_or_partial_settings_cannot_grant_new_authority() {
    let mut h = Harness::empty();
    let mut create = create();
    if let Operation::Create { bundle, .. } = &mut create {
        bundle.template.settings.delegations.autonomy = Some(Autonomy::NEW_TEAM);
    }
    h.run(&person(), create).unwrap();
    assert_eq!(
        h.store
            .team(TEAM)
            .unwrap()
            .unwrap()
            .settings
            .delegations
            .autonomy,
        None
    );
    assert!(serde_json::from_str::<Autonomy>(r#"{"lead_self_accept":true}"#).is_err());
}

#[test]
fn the_lead_cannot_remove_a_required_review_before_self_assignment() {
    let mut h = Harness::empty();
    let mut create = create();
    if let Operation::Create {
        bundle,
        delegations,
        ..
    } = &mut create
    {
        let mut direct = bundle.pipelines[0].clone();
        direct.id = "direct".into();
        direct.name = "Direct".into();
        direct.stages.clear();
        bundle.pipelines.push(direct);
        *delegations = Some(Delegations {
            autonomy: Some(Autonomy::NEW_TEAM),
            ..Default::default()
        });
    }
    h.run(&person(), create).unwrap();
    let lead = h.bind("lead");
    let node = h.add(&person(), 1);
    h.run(&person(), route(node)).unwrap();
    let mut direct = route(node);
    if let Operation::Route { pipeline, .. } = &mut direct {
        *pipeline = "direct".into();
    }
    assert!(h.run(&lead, direct.clone()).is_err());
    h.run(&person(), direct).unwrap();
}
