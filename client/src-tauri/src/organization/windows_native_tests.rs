//! Exercise the real Windows layout writer without a Unix fake CLI or a live catalog.
use super::*;
use folders::{Change as Edit, Place};
use zerus_client_core::{ComputerId, ComputerStatus, MachineMeta};

#[test]
fn windows_folder_actions_keep_local_paths_out_of_shared_edits() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("project folder");
    std::fs::create_dir(&path).unwrap();
    let drive = dunce::canonicalize(path)
        .unwrap()
        .to_string_lossy()
        .to_string();
    let mut paths = vec![drive.clone()];
    // Explicit private PC check. Standard CI has no administrative share.
    if std::env::var("ZERUS_TEST_WINDOWS_LOOPBACK").as_deref() == Ok("1") {
        paths.push(format!(r"\\localhost\{}${}", &drive[..1], &drive[2..]));
    }
    let node = "10000000-0000-4000-8000-000000000001";
    let pump = Pump::default();
    let layout = root.path().join("layout.json");
    pump.push(Change::Machine {
        computer: ComputerId::local(),
        machine: MachineMeta {
            machine_id: Some(node.into()),
            host: Some("pc".into()),
            platform: Some("windows".into()),
            ok: Some(true),
            ..Default::default()
        },
    });
    let status = |status| {
        pump.push(Change::Computer {
            computer: ComputerId::local(),
            status,
        })
    };
    status(ComputerStatus::Live);
    let org = Organization::new(
        pump.clone(),
        root.path().join("unused.exe"),
        true,
        layout.clone(),
        root.path().join("draft.json"),
        false,
    );
    let base = json!({"version":2,"default_project":"ungrouped","projects":[
        {"id":"alpha","name":"Alpha","color":"#3fb950","accessible":true,"folders":[],"sessions":[]},
        {"id":"beta","name":"Beta","color":"#3fb950","accessible":true,"folders":[],"sessions":[]},
        {"id":"ungrouped","name":"Inbox","color":"#8d9baa","accessible":true,"folders":[],"sessions":[]}]});
    let snapshot = OrganizationSnapshot {
        node_id: node.into(),
        swarm_id: "catalog".into(),
        digest: "d1".into(),
        base: base.clone(),
        versions: json!({}),
    };
    org.replace_source(Arc::new(move || Some(snapshot.clone())), false);
    org.observe(&Change::Organization {computer:ComputerId::local(),update:OrganizationUpdate::State{
        membership:Arc::new(swarm::members(&base)),digest:"d1".into(),
        value:Arc::new(json!({"schema":1,"node_id":node,"swarm_id":"catalog","digest":"d1","initialized":true,
        "machines":[],"peers":{},"conflicts":[],"organization":base})),
    }});
    let place = Place {
        computer: String::new(),
        host: "pc".into(),
        machine_id: Some(node.into()),
    };
    let apply = |project: &str, change| {
        let reply = folders::change(
            org.clone(),
            project.into(),
            change,
            uuid::Uuid::new_v4().to_string(),
        );
        let reply = serde_json::to_value(reply).unwrap();
        assert_eq!(reply["outcome"], "done", "{reply}");
    };
    for path in paths {
        assert!(Path::new(&path).is_dir());
        apply(
            "alpha",
            Edit::Add {
                place: place.clone(),
                path: path.clone(),
                name: "project".into(),
            },
        );
        let folder = org.project_folders("alpha").remove(0);
        assert!(Path::new(&folder.path).is_dir());
        apply(
            "alpha",
            Edit::Edit {
                original: folder,
                place: place.clone(),
                path,
                name: "edited".into(),
            },
        );
        let original = org.project_folders("alpha").remove(0);
        assert_eq!(original.name, "edited");
        apply(
            "alpha",
            Edit::Transfer {
                original,
                destination: "beta".into(),
                copy: false,
            },
        );
        let saved: Value = serde_json::from_slice(&std::fs::read(&layout).unwrap()).unwrap();
        assert_eq!(
            saved["local_windows_folders"]["projects"]["beta"][0]["machine_id"],
            node
        );
        let original = org.project_folders("beta").remove(0);
        status(ComputerStatus::Polled);
        assert!(matches!(
            folders::local_edit(
                &org,
                "beta",
                &Edit::Remove {
                    original: original.clone()
                },
                ""
            ),
            Some(EditOutcome::Refused { .. })
        ));
        status(ComputerStatus::Live);
        apply("beta", Edit::Remove { original });
        assert!(org.project_folders("beta").is_empty());
        assert_eq!(org.swarm_snapshot().unwrap()["organization"], base);
    }
    let runs = org.runs_writer();
    let shared = Arc::downgrade(&org.0);
    drop(org);
    let until = Instant::now() + Duration::from_secs(8);
    while shared.strong_count() > 0 {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(20));
    }
    runs.stop();
}

#[test]
#[ignore = "private Windows desktop with an operator selecting both fixture directories"]
fn windows_native_folder_picker_and_opener() {
    // Loopback only. No configured peer or real project is used.
    let temp = tempfile::tempdir().unwrap();
    let drive = dunce::canonicalize(temp.path())
        .unwrap()
        .to_string_lossy()
        .to_string();
    let unc = format!(r"\\localhost\{}${}", &drive[..1], &drive[2..]);
    let mut selected = Vec::new();
    for (index, path) in [drive, unc].into_iter().enumerate() {
        let path = Path::new(&path);
        assert!(path.is_dir());
        let title = format!("Zerus folder fixture {index} {}", std::process::id());
        let picked = rfd::FileDialog::new()
            .set_title(title)
            .set_directory(path)
            .pick_folder()
            .expect("choose the offered folder");
        assert_eq!(
            dunce::canonicalize(&picked).unwrap(),
            dunce::canonicalize(path).unwrap()
        );
        eprintln!("Selected matching folder {index}");
        selected.push(picked);
    }
    for (index, picked) in selected.iter().enumerate() {
        eprintln!("Opening matching folder {index}");
        crate::external_open::windows_folder(picked).unwrap();
        eprintln!("Dispatched to the file manager {index}");
    }
}
