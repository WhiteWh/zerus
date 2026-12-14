use super::*;
use std::{collections::BTreeMap, process::Command};

pub(in crate::project_tool) struct Fixture {
    _temp: tempfile::TempDir,
    pub(in crate::project_tool) config: Config,
    pub(in crate::project_tool) root: PathBuf,
    extra: PathBuf,
    pub(in crate::project_tool) session: SessionRef,
    pub(in crate::project_tool) signer: Grant,
    challenge: Challenge,
}

impl Fixture {
    pub(in crate::project_tool) fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let config = Config {
            home: String::new(),
            dir: temp.path().join("config"),
            state: temp.path().join("state"),
            selves: vec!["executor".into()],
            peers: vec!["agent".into()],
            base_peers: vec![],
            peers_from_environment: false,
            machines: BTreeMap::new(),
            tab: false,
            tab_colors: String::new(),
        };
        platform::owner_only_dir(&config.dir).unwrap();
        let root = temp.path().join("working");
        let extra = temp.path().join("extra");
        for directory in [&root, &extra] {
            fs::create_dir(directory).unwrap();
        }
        let root = platform::canonical(root).unwrap();
        let extra = platform::canonical(extra).unwrap();
        fs::write(extra.join("note.txt"), b"extra scope\n").unwrap();
        let machine = Uuid::new_v4();
        let peer = Uuid::new_v4();
        let id = "file-fixture";
        swarm::fixture_project(&config, &machine.to_string(), id);
        let key = STANDARD.encode([43; 32]);
        let project = Project {
            id: id.into(),
            root: root.to_str().unwrap().into(),
        };
        let mut file = platform::private_open(fs::OpenOptions::new().create_new(true).write(true))
            .open(config.dir.join(CONFIG_FILE))
            .unwrap();
        serde_json::to_writer(&mut file, &json!({"schema":1,"inbound":[{
            "peer_alias":"agent","peer_machine_id":peer,"project":project,"key":key,"managed":true
        }]})).unwrap();
        drop(file);
        let session = SessionRef {
            machine_id: peer,
            name: "qwen/fixture/session".into(),
            run_id: "fixture-run".into(),
            conversation_id: "fixture-conversation".into(),
        };
        profile::fixture_file_profile(
            &config,
            json!({
                "project_id":id,"checkout":root,"primary_root":root,"extra_roots":{"notes":extra},
                "file_access":{"primary":{"read":true,"write":true,"delete":true},"notes":{"read":true}}
            }),
            &session,
        );
        let signer = Grant {
            peer_alias: "executor".into(),
            peer_machine_id: machine,
            project,
            tools: vec![],
            managed: true,
            key,
        };
        Self {
            _temp: temp,
            config,
            root,
            extra,
            session,
            signer,
            challenge: Challenge {
                schema: SCHEMA,
                machine_id: machine,
                nonce: Uuid::new_v4(),
            },
        }
    }

    pub(in crate::project_tool) fn servers(&self, mcp: Value) {
        self.capabilities(mcp, json!({}));
    }

    pub(in crate::project_tool) fn capabilities(&self, mcp: Value, cli: Value) {
        self.capabilities_with_apps(mcp, cli, json!({}));
    }

    pub(in crate::project_tool) fn capabilities_with_apps(
        &self,
        mcp: Value,
        cli: Value,
        applications: Value,
    ) {
        profile::fixture_file_profile(
            &self.config,
            json!({"project_id":self.signer.project.id,"checkout":self.root,
                "primary_root":self.root,"extra_roots":{"notes":self.extra},
                "file_access":{"primary":{"read":true}},"mcp":mcp,"cli":cli,"applications":applications}),
            &self.session,
        );
    }

    pub(in crate::project_tool) fn mcp(&self, method: &str, params: Value) -> Decision<Value> {
        self.mcp_as(method, params, false, false, MAX_MCP_RESULT)
    }

    pub(in crate::project_tool) fn mcp_as(
        &self,
        method: &str,
        params: Value,
        stale: bool,
        foreign: bool,
        limit: usize,
    ) -> Decision<Value> {
        let mut session = self.session.clone();
        if !providers::Method::parse(method).unwrap().invokes() {
            session.conversation_id.clear();
        }
        if stale {
            session.run_id = "old-run".into();
        }
        let mut project = self.signer.wire_project();
        if foreign {
            project.id = "foreign-project".into();
        }
        let starts_job = method == "tools/call" && params["name"] == jobs::START;
        let starts_app = method == "tools/call"
            && params["name"] == apps::START
            && params["arguments"].get("request_id").is_some();
        let request_id = if starts_job || starts_app {
            jobs::request_id(&params["arguments"]["request_id"])?
        } else {
            Uuid::new_v4()
        };
        self.dispatch(Call {
            schema: SCHEMA,
            request_id,
            project,
            session,
            operation: Operation::Mcp,
            tool: method.into(),
            arguments: params,
            limits: Limits {
                timeout_ms: MAX_MCP_TIMEOUT_MS,
                max_bytes: limit,
            },
        })
    }

    fn invoke(&self, tool: &str, args: Value) -> Decision<Value> {
        self.invoke_id(Uuid::new_v4(), tool, args)
    }

    fn invoke_id(&self, id: Uuid, tool: &str, args: Value) -> Decision<Value> {
        let mut session = self.session.clone();
        let op = if tool.is_empty() {
            session.conversation_id.clear();
            Operation::Discover
        } else {
            Operation::Call
        };
        let call = Call {
            schema: SCHEMA,
            request_id: id,
            project: self.signer.wire_project(),
            session,
            operation: op,
            tool: tool.into(),
            arguments: args,
            limits: Limits {
                timeout_ms: 5_000,
                max_bytes: MAX_RESULT,
            },
        };
        self.dispatch(call)
    }

    fn dispatch(&self, call: Call) -> Decision<Value> {
        let proof = STANDARD.encode(
            self.signer
                .mac(&self.challenge, &call)
                .unwrap()
                .finalize()
                .into_bytes(),
        );
        authorize_and_dispatch(
            &self.config,
            "agent",
            &self.challenge,
            &SignedCall { call, proof },
            |approved| profile::execute(&self.config, approved),
        )
    }

    pub(in crate::project_tool) fn git(&self, args: &[&str]) {
        let mut git = Command::new("git");
        git.current_dir(&self.root)
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.root.join("empty-config"));
        let output = git.output().unwrap();
        assert!(
            output.status.success(),
            "fixture Git operation failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        providers::retire_fixture(&self.config);
    }
}

#[test]
fn project_tool_files_keep_code_edits_and_receipts_in_the_registered_root() {
    let fixture = Fixture::new();
    let discovery = fixture.invoke("", json!({})).unwrap();
    let visible = mcp::visible_tools(&discovery, &[], true).unwrap();
    let tools = visible["tools"].as_array().unwrap();
    assert_eq!(tools.len(), TOOL_COUNT + context::TOOL_COUNT);
    assert!(
        tools
            .iter()
            .any(|entry| entry["name"] == "file_edit"
                && entry["annotations"]["readOnlyHint"] == false)
    );

    fs::create_dir(fixture.root.join("src")).unwrap();
    fs::write(
        fixture.root.join("src/example.rs"),
        b"// example\nfn original_symbol() {}\n// end\n",
    )
    .unwrap();
    fixture.git(&["init", "-q"]);
    fixture.git(&["add", "src/example.rs"]);
    fixture.git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "-qm",
        "Fixture",
    ]);
    let listed = fixture
        .invoke("file_list", json!({"root":"primary","path":"."}))
        .unwrap();
    assert_eq!(
        listed["entries"],
        json!([{"path":"src","kind":"directory"}])
    );
    let search = fixture.invoke("file_search", json!({
        "root":"primary","path":".","pattern":"**/*.rs","query":"original_symbol","context":1
    })).unwrap();
    assert_eq!(search["matches"][0]["path"], "src/example.rs");
    assert_eq!(search["matches"][0]["line"], 2);
    assert_eq!(search["matches"][0]["before"], json!(["// example"]));
    let observed = fixture
        .invoke(
            "file_read",
            json!({
                "root":"primary","path":"src/example.rs","start_line":2,"line_count":1
            }),
        )
        .unwrap();
    assert_eq!(observed["text"], "fn original_symbol() {}\n");
    let revision = observed["revision"].as_str().unwrap();
    let request = Uuid::new_v4();
    let edit = json!({"root":"primary","path":"src/example.rs","revision":revision,"old":"original_symbol","new":"updated_symbol"});
    let updated = fixture
        .invoke_id(request, "file_edit", edit.clone())
        .unwrap();
    assert_eq!(updated["status"], "completed");
    assert_eq!(updated["request_id"], json!(request));
    assert_ne!(updated["revision"], revision);
    #[cfg(windows)]
    assert!(!fixture
        .root
        .join("src")
        .join(windows_edit::Recovery::new(request).previous)
        .exists());
    assert_eq!(
        fixture.invoke_id(request, "file_edit", edit.clone()),
        Err(Refusal::DuplicateRequest)
    );
    assert_eq!(
        fixture.invoke("file_edit", edit),
        Err(Refusal::FileConflict)
    );
    assert_eq!(
        fixture
            .invoke(
                "file_receipt",
                json!({"root":"primary","request_id":request})
            )
            .unwrap(),
        updated
    );
    let regex = fixture
        .invoke(
            "file_search",
            json!({
                "root":"primary","path":"src","pattern":"*.rs","query":"updated_[a-z]+","regex":true
            }),
        )
        .unwrap();
    assert_eq!(regex["matches"][0]["line"], 2);
    let diff = fixture
        .invoke(
            "file_diff",
            json!({"root":"primary","path":"src/example.rs"}),
        )
        .unwrap();
    let text = diff["diff"].as_str().unwrap();
    assert!(text.contains("-fn original_symbol() {}") && text.contains("+fn updated_symbol() {}"));
    assert!(!text.contains("empty-config"));
    let created = fixture
        .invoke(
            "file_create",
            json!({"root":"primary","path":"new.txt","text":"new\n"}),
        )
        .unwrap();
    assert_eq!(created["status"], "completed");
    assert_eq!(
        fixture.invoke(
            "file_create",
            json!({"root":"primary","path":"new.txt","text":"overwrite"})
        ),
        Err(Refusal::FileConflict)
    );
    let renamed = fixture.invoke("file_rename", json!({
        "root":"primary","path":"new.txt","to":"src/renamed.txt","revision":created["revision"]
    })).unwrap();
    assert_eq!(renamed["to"], "src/renamed.txt");
    let removed = fixture
        .invoke(
            "file_delete",
            json!({
                "root":"primary","path":"src/renamed.txt","revision":renamed["revision"]
            }),
        )
        .unwrap();
    assert_eq!(removed["deleted_revision"], renamed["revision"]);
    assert!(!fixture.root.join("src/renamed.txt").exists());
    assert_eq!(
        fixture
            .invoke(
                "file_receipt",
                json!({"root":"primary","request_id":removed["request_id"]})
            )
            .unwrap(),
        removed
    );
    let extra = fixture
        .invoke("file_read", json!({"root":"notes","path":"note.txt"}))
        .unwrap();
    assert_eq!(extra["text"], "extra scope\n");
    assert_eq!(
        fixture.invoke(
            "file_delete",
            json!({"root":"notes","path":"note.txt","revision":extra["revision"]})
        ),
        Err(Refusal::ToolNotGranted)
    );
    assert_eq!(
        fixture.invoke(
            "file_edit",
            json!({"root":"notes","path":"note.txt","revision":extra["revision"],
        "old":"extra","new":"edited"})
        ),
        Err(Refusal::ToolNotGranted)
    );
}

#[test]
fn project_tool_files_refuse_traversal_and_an_escaping_link() {
    let fixture = Fixture::new();
    let link = fixture.root.join("escape");
    #[cfg(windows)]
    {
        let result = Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&link)
            .arg(&fixture.extra)
            .output()
            .unwrap();
        assert!(result.status.success(), "junction fixture creation failed");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&fixture.extra, &link).unwrap();
    let via_link = fixture.invoke(
        "file_read",
        json!({"root":"primary","path":"escape/note.txt"}),
    );
    let via_write = fixture.invoke(
        "file_create",
        json!({"root":"primary","path":"escape/new.txt","text":"escaped"}),
    );
    #[cfg(windows)]
    fs::remove_dir(&link).unwrap();
    #[cfg(unix)]
    fs::remove_file(&link).unwrap();
    assert_eq!(via_link, Err(Refusal::FileUnavailable));
    assert_eq!(via_write, Err(Refusal::FileUnavailable));
    for path in [
        "../extra/note.txt",
        "escape/../note.txt",
        "C:/outside.txt",
        "file.txt:stream",
        "aux.txt",
        "\\outside",
    ] {
        assert_eq!(
            fixture.invoke("file_read", json!({"root":"primary","path":path})),
            Err(Refusal::InvalidRequest)
        );
    }
    assert!(!fixture.extra.join("new.txt").exists());
}

#[test]
fn project_tool_files_keep_uncertain_mutation_intent_without_replaying() {
    let fixture = Fixture::new();
    let request = Uuid::new_v4();
    let args = json!({"root":"primary","path":"uncertain.txt","text":"written once"});
    receipt::FAIL_COMPLETION.set(true);
    assert_eq!(
        fixture.invoke_id(request, "file_create", args.clone()),
        Err(Refusal::OutcomeUnknown)
    );
    assert_eq!(
        fs::read(fixture.root.join("uncertain.txt")).unwrap(),
        b"written once"
    );
    assert_eq!(
        fixture.invoke_id(request, "file_create", args),
        Err(Refusal::DuplicateRequest)
    );
    let pending = fixture
        .invoke(
            "file_receipt",
            json!({"root":"primary","request_id":request}),
        )
        .unwrap();
    assert_eq!(pending["status"], "unknown");
    assert_eq!(pending["path"], "uncertain.txt");
}

#[test]
fn project_tool_files_guard_a_renamed_ancestor() {
    let fixture = Fixture::new();
    let ancestor = fixture.root.join("ancestor");
    let nested = ancestor.join("nested");
    fs::create_dir_all(&nested).unwrap();
    let pinned = Directory::open(&nested).unwrap();
    let moved = fs::rename(&ancestor, fixture.extra.join("moved"));
    #[cfg(windows)]
    {
        assert!(
            moved.is_err(),
            "the retained parent allowed an ancestor rename"
        );
        pinned.verify().unwrap();
    }
    #[cfg(unix)]
    {
        moved.unwrap();
        assert!(pinned.verify().is_err());
    }
}

#[cfg(windows)]
#[test]
fn project_tool_windows_edit_preserves_an_external_save_at_publication() {
    let fixture = Fixture::new();
    let folder = fixture.root.join("src");
    fs::create_dir(&folder).unwrap();
    let target = folder.join("example.rs");
    let competing_stage = folder.join("editor-save.tmp");
    let previous = b"fn previous_symbol() {}\n";
    let newest = b"fn editor_symbol() {}\n";
    let proposed = b"fn zerus_symbol() {}\n";
    fs::write(&target, previous).unwrap();
    fs::write(&competing_stage, newest).unwrap();
    let mut contents = fixture
        .invoke(
            "file_read",
            json!({"root":"primary","path":"src/example.rs"}),
        )
        .unwrap();
    let revision = contents["revision"].take();

    let editor_target = target.clone();
    windows_edit::BEFORE_PUBLISH.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move || {
            // This editor participates only through the OS and takes no Zerus lock.
            std::thread::spawn(move || editor_atomic_save(&competing_stage, &editor_target))
                .join()
                .unwrap()
                .unwrap();
        }))
    });

    let id = Uuid::new_v4();
    let edit = json!({"root":"primary","path":"src/example.rs","revision":revision,
        "old":"previous_symbol","new":"zerus_symbol"});
    assert_eq!(
        fixture.invoke_id(id, "file_edit", edit.clone()),
        Err(Refusal::FileConflict)
    );
    assert_eq!(fs::read(&target).unwrap(), newest);

    let receipt = fixture
        .invoke("file_receipt", json!({"root":"primary","request_id":id}))
        .unwrap();
    assert_eq!(receipt["status"], "refused");
    assert_eq!(receipt["code"], "file_conflict");
    assert_eq!(receipt["recovery"]["previous_revision"], revision);
    let previous_path = receipt["recovery"]["previous_path"].as_str().unwrap();
    let proposed_path = receipt["recovery"]["proposed_path"].as_str().unwrap();
    assert_eq!(
        fs::read(fixture.root.join(previous_path)).unwrap(),
        previous
    );
    assert_eq!(
        fs::read(fixture.root.join(proposed_path)).unwrap(),
        proposed
    );
    assert_eq!(
        fixture.invoke(
            "file_read",
            json!({
                "root":"primary","path":previous_path.to_ascii_uppercase()
            })
        ),
        Err(Refusal::InvalidRequest)
    );

    assert_eq!(
        fixture.invoke_id(id, "file_edit", edit),
        Err(Refusal::DuplicateRequest)
    );
    assert_eq!(fs::read(&target).unwrap(), newest);
}

// A separate native save uses an already opened source and a target basename.
// A pathname MoveFileEx opens the parent for writing and would instead be
// refused by the directory pins before it could race the publication.
#[cfg(windows)]
fn editor_atomic_save(stage: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::{
        Wdk::Storage::FileSystem::{
            FileRenameInformationEx, NtSetInformationFile, FILE_RENAME_INFORMATION,
        },
        Win32::{
            Foundation::{RtlNtStatusToDosError, GENERIC_READ},
            Storage::FileSystem::{DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ},
            System::IO::IO_STATUS_BLOCK,
        },
    };
    assert_eq!(stage.parent(), target.parent());
    let source = fs::OpenOptions::new()
        .access_mode(GENERIC_READ | DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .share_mode(FILE_SHARE_READ)
        .open(stage)?;
    let name: Vec<_> = target.file_name().unwrap().encode_wide().collect();
    let length = std::mem::size_of::<FILE_RENAME_INFORMATION>() + name.len() * 2;
    let mut storage = vec![0u64; length.div_ceil(8)];
    let info = storage.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: the synchronous DELETE handle and checked same-directory fixture
    // basename stay valid. The initialized buffer contains the complete name.
    let result = unsafe {
        (*info).Anonymous.Flags = 0x1 | 0x2; // Replace existing with POSIX semantics.
        (*info).FileNameLength = (name.len() * 2) as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            std::ptr::addr_of_mut!((*info).FileName).cast::<u16>(),
            name.len(),
        );
        NtSetInformationFile(
            source.as_raw_handle(),
            &mut status,
            info.cast(),
            length as u32,
            FileRenameInformationEx,
        )
    };
    if result < 0 {
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(result) } as i32,
        ));
    }
    Ok(())
}
