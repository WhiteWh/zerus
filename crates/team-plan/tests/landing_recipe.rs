use zerus_team_plan::{
    builtin,
    catalog::{StageKind, TemplateBundle},
    model::Caps,
    validate_bundle,
};

#[test]
fn the_opt_in_landing_example_uses_the_existing_schema_without_standing_delegations() {
    let bundle: TemplateBundle = serde_json::from_str(include_str!(
        "../../../docs/examples/team-landing-bundle.json"
    ))
    .unwrap();
    assert!(validate_bundle(&bundle, &Caps::default()).is_empty());
    assert!(bundle.template.settings.land_allowed);
    let delegated = &bundle.template.settings.delegations;
    assert!(!delegated.accept_results);
    assert!(!delegated.answer_members);
    assert!(!delegated.confirm_trust);
    assert!(!delegated.resume_exited);
    assert!(!delegated.merge_accepted);
    let pipeline = &bundle.pipelines[0];
    let landing = pipeline.stages.last().unwrap();
    assert_eq!(landing.kind, StageKind::Land);
    assert_ne!(landing.role, pipeline.implementer);
    assert_eq!(landing.role, "requalifier");
    assert!(bundle.roles.iter().any(|role| role.id == landing.role));
    assert!(builtin().templates.iter().all(|t| !t.settings.land_allowed));
    assert!(bundle
        .template
        .lead
        .rules
        .contains("Never build, test, merge or push"));
}
