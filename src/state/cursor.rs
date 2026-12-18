//! A supervised native ACP client with a terminal front end. One process owns
//! one native conversation. The private run record is a bounded mailbox, never
//! a socket accepting arbitrary RPC, filesystem operations or shell commands.
use super::*;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

mod protocol;
use crate::cursor::Dialect;
use protocol::Protocol;
pub(super) use protocol::SOURCE;

pub(super) fn wrapped(argv: &[String]) -> Result<Vec<String>> {
    let mut result = vec![
        std::env::current_exe()
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .into_owned(),
        "--cursor-native".into(),
    ];
    result.extend_from_slice(argv);
    Ok(result)
}

fn own(name: &str, run: &str) -> Result<Value> {
    let record = read_own_run(name, run)?.ok_or("Cursor run no longer exists")?;
    if record["agent"] != "cursor" || record["pid"].as_u64() != Some(u64::from(std::process::id()))
    {
        return Err("Cursor bridge does not own this run".into());
    }
    terminating::check_mutation(&record)?;
    Ok(record)
}

fn save(name: &str, run: &str, update: impl FnOnce(&mut Value) -> Result<()>) -> Result<()> {
    let _guard = lock(None)?;
    let mut record = own(name, run)?;
    update(&mut record)?;
    write(&mut record)
}

fn event(name: &str, run: &str, event: Value) -> Result<()> {
    save(name, run, |record| {
        journal::update_activity(record, &event);
        if event["hook_event_name"] == "StopFailure" {
            record["activity"] = json!("error");
            record["phase"] = json!("error");
        }
        if event["hook_event_name"] == "AgentMessage" {
            return Ok(());
        }
        journal::log_event(record, &event)
    })
}

// Two fixed per-machine files. Listing accounts never launches an agent or
// scans sessions for a model catalog.
fn remember_models(account: &str, state: &Value) -> Result<()> {
    if state["availableModels"]
        .as_array()
        .is_none_or(Vec::is_empty)
    {
        return Ok(());
    }
    let path = storage::absolute_root()?.join(format!("{account}-models.json"));
    storage::atomic_private(&path, &state["availableModels"].to_string())
}

pub(crate) fn account_models(root: &Path, account: &str) -> Value {
    let rows = if matches!(account, crate::cursor::CURSOR | crate::cursor::GROK) {
        labels::read_file(&root.join(format!("{account}-models.json")), 32 * 1024)
            .ok()
            .flatten()
            .and_then(|b| serde_json::from_slice::<Vec<Value>>(&b).ok())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let models = rows
        .iter()
        .take(128)
        .filter_map(|m| {
            let id = m["modelId"]
                .as_str()
                .filter(|id| protocol::token(id) && !id.starts_with('-') && id.len() <= 120)?;
            Some(json!({"id":id,"label":m["name"].as_str().unwrap_or(id),"effort_options":[]}))
        })
        .collect::<Vec<_>>();
    json!({"models":models,"catalog_unavailable":models.is_empty(),"truncated":false,
           "reason":if models.is_empty() {"Open a signed-in session to discover this CLI's models."} else {""}})
}

fn publish(name: &str, run: &str, p: &Protocol) -> Result<()> {
    save(name, run, |record| {
        record["cursor_questions"] = json!(p.pending.values().collect::<Vec<_>>());
        record["cursor_busy"] = json!(p.busy);
        if record["cursor_reply"].as_str() != Some(p.reply.as_str()) {
            record["last_event_at"] = json!(now());
        }
        record["cursor_reply"] = json!(if p.busy { p.reply.as_str() } else { "" });
        record["cursor_model_state"] = p.models.clone();
        if let Some(model) = p.models["currentModelId"]
            .as_str()
            .filter(|s| s.len() <= 240)
        {
            record["model"] = json!(model);
        }
        Ok(())
    })
}

/// Refreshing a card cannot mint response authority. The exact record, process,
/// connection epoch and complete card must still be the same.
pub(super) fn available(record: &Value, card: &Value) -> Result<()> {
    ready(record, false)?;
    if !record["cursor_questions"]
        .as_array()
        .is_some_and(|cards| cards.contains(card))
    {
        return Err("Cursor question changed; refresh before answering".into());
    }
    Ok(())
}

pub(super) fn ready(record: &Value, idle: bool) -> Result<()> {
    if record["agent"] != "cursor" || record["cursor_transport"] != SOURCE {
        return Err(crate::cursor::FALLBACK.into());
    }
    if string(record, "conversation_id").is_empty() {
        return Err("Cursor is starting. Open Terminal to finish sign-in.".into());
    }
    if !process_alive(record) || pause_active(record) || !string(record, "error").is_empty() {
        return Err("The Cursor process is no longer available".into());
    }
    if record["cursor_mailbox"].is_object() {
        return Err("A Cursor operation is already in progress".into());
    }
    if idle
        && (record["cursor_busy"] == true
            || record["cursor_questions"]
                .as_array()
                .is_some_and(|q| !q.is_empty()))
    {
        return Err("Cursor is busy or waiting for an answer".into());
    }
    Ok(())
}

pub(super) fn cards(record: &Value) -> Vec<Value> {
    let live = ready(record, false).is_ok();
    record["cursor_questions"]
        .as_array()
        .into_iter()
        .flatten()
        .take(16)
        .map(|c| {
            let mut card = c.clone();
            card["can_answer"] = json!(live);
            if !live {
                card["answer_unavailable_reason"] =
                    json!("The Cursor request is no longer available. Refresh or open Terminal.");
            }
            card
        })
        .collect()
}

/// Caller holds the state lock. Claim once before delivery. A crash or timeout
/// leaves the claim in place; no lookup of a newer run or automatic replay.
fn enqueue(record: &Value, id: &str, command: Value) -> Result<()> {
    let mut current = read_own_run(string(record, "name"), string(record, "run_id"))?
        .ok_or("Cursor run changed")?;
    if current["conversation_id"] != record["conversation_id"]
        || current["cursor_epoch"] != record["cursor_epoch"]
    {
        return Err("Cursor connection changed".into());
    }
    ready(&current, false)?;
    current["cursor_mailbox"] = json!({"id":id,"command":command,"epoch":current["cursor_epoch"],"conversation_id":current["conversation_id"]});
    write(&mut current)
}

/// The file stamp is only a wake-up hint. Periodically re-read the binding
/// even on coarse filesystems, and follow renames through the run identity.
/// Only a freshly checked, locked record can authorize delivery.
struct MailboxPoll {
    next: Instant,
    refresh: Instant,
    path: PathBuf,
    stamp: Option<(std::time::SystemTime, u64)>,
}

impl MailboxPoll {
    fn new(record: &Value) -> Result<Self> {
        let now = Instant::now();
        Ok(Self {
            next: now,
            refresh: now,
            path: own_path(record)?,
            stamp: None,
        })
    }

    fn claim(&mut self, name: &str, run: &str, now: Instant) -> Result<Option<Value>> {
        // A stream of ACP chunks must not turn into one state read per token.
        if now < self.next {
            return Ok(None);
        }
        self.next = now + Duration::from_millis(100);
        let stamp = std::fs::symlink_metadata(&self.path)
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        if now < self.refresh && stamp.is_some() && self.stamp == stamp {
            return Ok(None);
        }
        self.stamp = stamp;
        self.refresh = now + Duration::from_secs(1);
        // An empty mailbox needs no writer lock. A concurrent rename can
        // invalidate this optimistic read, so recheck errors under the lock.
        if let Ok(record) = own(name, run) {
            if let Ok(path) = own_path(&record) {
                if path != self.path {
                    self.path = path;
                    self.stamp = None;
                }
            }
            if !Self::pending(&record) {
                return Ok(None);
            }
        }
        let _guard = lock(None)?;
        let mut record = own(name, run)?;
        if !Self::pending(&record) {
            return Ok(None);
        }
        // Reserve consumption before touching the native pipe. A crash
        // here leaves the operation uncertain and it must never be replayed.
        let mailbox = record["cursor_mailbox"].take();
        record["cursor_mailbox"] = json!({"id":mailbox["id"],"consuming":true});
        write(&mut record)?;
        Ok(Some(mailbox))
    }

    fn pending(record: &Value) -> bool {
        let mailbox = &record["cursor_mailbox"];
        mailbox.is_object() && mailbox["consuming"] != true
    }
}

fn acknowledged(record: &Value, id: &str, kind: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        let current = read_own_run(string(record, "name"), string(record, "run_id"))?
            .ok_or("delivery uncertain: Cursor run disappeared")?;
        if current["cursor_epoch"] != record["cursor_epoch"] {
            break;
        }
        if let Some(ack) = current["cursor_acks"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|ack| {
                ack["id"] == id && ack["kind"] == kind && ack["epoch"] == record["cursor_epoch"]
            })
        {
            if let Some(error) = ack["error"].as_str() {
                return Err(error.into());
            }
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    Err("delivery uncertain: Cursor did not acknowledge this operation; do not resend automatically".into())
}

pub(super) fn answer(record: &Value, card: &Value, answers: &Value, request: &str) -> Result<()> {
    let option = answers[0]["selected_option_ids"][0].as_str().unwrap_or("");
    {
        let _guard = lock(None)?;
        let current = read_own_run(string(record, "name"), string(record, "run_id"))?
            .ok_or("Cursor run changed")?;
        available(&current, card)?;
        enqueue(
            &current,
            request,
            json!({"kind":"answer","card":card,"option":option,"answers":answers}),
        )?;
    }
    acknowledged(record, request, "answer")
}

/// The generic send path validates message size, controls and request UUID
/// before entering here. Preserve its durable receipt and exact target contract.
pub(super) fn send(
    name: &str,
    bytes: &[u8],
    admit: &mut dyn FnMut() -> Result<()>,
) -> Result<Value> {
    use sha2::{Digest, Sha256};
    let request: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let id = uuid::Uuid::parse_str(string(&request, "request_id"))
        .map_err(|_| "Invalid request identity")?
        .to_string();
    let digest = format!("{:x}", Sha256::digest(bytes));
    let path = absolute_root()?
        .join("input_receipts")
        .join(format!("{id}.json"));
    let (record, mut receipt) = {
        let _guard = lock(None)?;
        if let Some(bytes) = labels::read_file(&path, 256 * 1024).map_err(|e| e.to_string())? {
            let prior: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            if prior["digest"] != digest || prior["name"] != name {
                return Err("Request ID was used for different content".into());
            }
            if prior["status"] == "submitted" {
                return Ok(prior);
            }
            return Err("delivery uncertain: this Cursor message was already attempted".into());
        }
        let record = input::checked_input(
            name,
            string(&request, "expected_run_id"),
            string(&request, "expected_conversation_id"),
            input::InputAdmission::Working,
        )?;
        ready(&record, true)?;
        if string(&request, "expected_conversation_id").is_empty() {
            return Err("The exact Cursor conversation is required; refresh before sending".into());
        }
        if !string(&request, "expected_compaction_id").is_empty() {
            return Err("Cursor compaction is available only in the native terminal".into());
        }
        if request["attachments"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
        {
            return Err("Cursor attachments are not available in this adapter. Use Terminal with a file path.".into());
        }
        admit()?;
        recovery::cancel_for_input(&record)?;
        let receipt = json!({"request_id":id,"name":name,"run_id":record["run_id"],"conversation_id":record["conversation_id"],
            "digest":digest,"submitted_at":now(),"submitted_text":request["text"],"text":request["text"],"attachments":[],"status":"in_progress","transport":SOURCE});
        receipt_index::persist(&path, &receipt)?;
        enqueue(
            &record,
            &id,
            json!({"kind":"prompt","text":request["text"]}),
        )?;
        (record, receipt)
    };
    acknowledged(&record, &id, "prompt")?;
    receipt["status"] = json!("submitted");
    receipt["delivery"] = json!("submitted");
    receipt_index::persist(&path, &receipt).map_err(|e| format!("delivery uncertain: {e}"))?;
    Ok(receipt)
}

/// Reserve under the original turn lock, then let the bridge take it to
/// deliver the cancellation. Submission does not mean the turn has ended.
pub(super) fn interrupt(record: &Value, request: &str, guard: storage::Guard) -> Result<()> {
    enqueue(
        record,
        request,
        json!({"kind":"cancel","turn_started":record["turn_started"]}),
    )?;
    drop(guard);
    acknowledged(record, request, "cancel")
}

struct Native(Child);
impl Drop for Native {
    fn drop(&mut self) {
        // This is the child we created, never a shared leader or another CLI.
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

fn write_frame(out: &mut ChildStdin, frame: &Value) -> Result<()> {
    writeln!(out, "{frame}")
        .and_then(|_| out.flush())
        .map_err(|e| format!("delivery uncertain: ACP pipe failed: {e}"))
}

fn reader(input: impl std::io::Read + Send + 'static) -> Receiver<Result<Value>> {
    let (tx, rx) = mpsc::sync_channel(32);
    std::thread::spawn(move || {
        let mut input = BufReader::new(input);
        loop {
            let mut line = Vec::new();
            let read = std::io::Read::take(&mut input, protocol::MAX_FRAME as u64 + 1)
                .read_until(b'\n', &mut line);
            let item = match read {
                Ok(0) => break,
                Ok(n) if n <= protocol::MAX_FRAME => {
                    serde_json::from_slice(&line).map_err(|_| "Invalid ACP JSON frame".into())
                }
                _ => Err("ACP frame exceeds the bounded transport".into()),
            };
            let failed = item.is_err();
            if tx.send(item).is_err() || failed {
                break;
            }
        }
    });
    rx
}

fn reply(rx: &Receiver<Result<Value>>, id: &Value) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let frame = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| "Cursor initialization timed out or disconnected")??;
        if frame.get("method").is_none() && &frame["id"] == id {
            if frame.get("error").is_some() {
                return Err("The native CLI rejected ACP initialization. Check the selected CLI and its sign-in in Terminal.".into());
            }
            return Ok(frame["result"].clone());
        }
        // Initialization must not request client-side filesystem or execution.
        if frame.get("method").is_some() && frame.get("id").is_some() {
            return Err("Unsupported ACP startup interaction; use the native terminal".into());
        }
    }
}

fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

fn terminal_input() -> Receiver<String> {
    let (tx, rx) = mpsc::sync_channel(4);
    std::thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        loop {
            let mut line = String::new();
            match std::io::Read::take(&mut stdin, 65537).read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) if line.len() > 65536 => break,
                _ => {
                    if tx
                        .send(line.trim_end_matches(['\n', '\r']).to_owned())
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
    });
    rx
}

fn command(
    p: &mut Protocol,
    command: &Value,
    out: &mut ChildStdin,
    name: &str,
    run: &str,
) -> Result<()> {
    match string(command, "kind") {
        "prompt" => {
            let text = string(command, "text");
            let frame = p.prompt(text)?;
            write_frame(out, &frame)?;
            event(
                name,
                run,
                json!({"hook_event_name":"UserPromptSubmit","prompt":text}),
            )?;
        }
        "answer" => {
            let frame = if protocol::question_method(&command["card"]["rpc_method"]) {
                p.answer_questions(&command["card"], &command["answers"])?
            } else {
                p.answer(&command["card"], string(command, "option"))?
            };
            write_frame(out, &frame)?;
            event(name, run, json!({"hook_event_name":"PermissionResult"}))?;
        }
        "cancel" => {
            write_frame(out, &p.cancel()?)?;
        }
        _ => return Err("Unsupported Cursor operation".into()),
    }
    publish(name, run, p)
}

fn run_acp(argv: &[String], name: &str, run: &str, version: &str, dialect: Dialect) -> Result<i32> {
    let mut resume = String::new();
    let mut model = None;
    let mut prompt = String::new();
    let mut args = argv.iter().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--resume" | "-r" => resume=args.next().ok_or("--resume requires an exact session ID")?.clone(),
            a if a.starts_with("--model=") => model=Some(a[8..].to_owned()),
            "--model" | "-m" => model=Some(args.next().ok_or("--model requires an ID")?.clone()),
            "--" => { prompt=args.cloned().collect::<Vec<_>>().join(" ");break; }
            a if a.starts_with('-') => return Err(format!("Unsupported Cursor adapter option {a}. Use --zerus-terminal for native CLI options.")),
            _ => { if !prompt.is_empty(){prompt.push(' ');} prompt.push_str(arg); }
        }
    }
    let mut native = vec![argv[0].clone()];
    if dialect == Dialect::Grok {
        native.extend(["agent".into(), "--no-leader".into()]);
    }
    if let Some(model) = model {
        if model.starts_with('-') || !protocol::token(&model) {
            return Err("Invalid model ID".into());
        }
        native.extend(["--model".into(), model]);
    }
    native.push(
        if dialect == Dialect::Cursor {
            "acp"
        } else {
            "stdio"
        }
        .into(),
    );
    let mut cmd = crate::cursor::command(&native)?;
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let mut child =
        Native(zerus_client_core::child_environment::spawn(&mut cmd).map_err(|e| e.to_string())?);
    let mut out = child.0.stdin.take().ok_or("Missing ACP input")?;
    let rx = reader(child.0.stdout.take().ok_or("Missing ACP output")?);
    let mut p = Protocol::new();
    let init = p.initialize();
    write_frame(&mut out, &init)?;
    p.initialized(&reply(&rx, &init["id"])?)?;
    // Use existing CLI sign-in only. ACP authenticate can open a browser.
    let account = if dialect == Dialect::Cursor {
        "native-cursor"
    } else {
        "native-grok"
    };
    let account = nonempty_env("HGS_ACCOUNT_ID")
        .filter(|id| matches!(id.as_str(), "native-cursor" | "native-grok"))
        .unwrap_or_else(|| account.to_owned());
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let open = p.open(&cwd.to_string_lossy(), &resume)?;
    write_frame(&mut out, &open)?;
    // During load, replay notifications are admitted only for the requested ID.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let frame = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| "Cursor session startup timed out")??;
        if frame.get("method").is_none() && frame["id"] == open["id"] {
            if frame.get("error").is_some() {
                return Err(if frame["error"]["code"] == -32000 {
                    format!(
                        "Sign in with hgs account login {account} in Terminal, then start again."
                    )
                } else {
                    "The native CLI refused to open the requested session. Check the selected account and session ID.".into()
                });
            }
            p.opened(&frame["result"])?;
            break;
        }
        if frame["method"] == "session/update" && !resume.is_empty() {
            // Existing Zerus journal is retained; don't duplicate replay on every resume.
            if let Some(e) = p.update(&frame["params"])? {
                print!("{}", clean(string(&e, "response")));
            }
        } else if frame.get("id").is_some() {
            return Err("Unsupported Cursor startup request; use the native terminal".into());
        }
    }
    // Zerus's shared conversation contract currently requires canonical UUIDs.
    if !session_id::canonical(&p.session) {
        return Err(
            "This CLI returned an unsupported session identity. Use the native terminal.".into(),
        );
    }
    save(name, run, |r| {
        if !string(r, "expected_id").is_empty() && r["expected_id"] != p.session {
            return Err("Cursor resumed a different conversation".into());
        }
        r["conversation_id"] = json!(p.session);
        r["conversation_state"] = json!("active");
        r["cursor_transport"] = json!(SOURCE);
        r["cursor_version"] = json!(version);
        r["cursor_epoch"] = json!(uuid::Uuid::new_v4().to_string());
        r["cursor_questions"] = json!([]);
        r["cursor_busy"] = json!(false);
        for key in [
            "expected_id",
            "requested_id",
            "session_end",
            "cursor_mailbox",
            "cursor_acks",
        ] {
            r.as_object_mut().unwrap().remove(key);
        }
        r["activity"] = json!("idle");
        r["phase"] = json!("idle");
        r["main_done"] = json!(true);
        // Persist the native identity before retiring a restore's archive,
        // as the other adapters do on an admitted SessionStart.
        write(r)?;
        archive::confirm_restore(r)?;
        journal::log_event(
            r,
            &json!({"hook_event_name":"SessionStart","session_id":p.session}),
        )
    })?;
    publish(name, run, &p)?;
    let _ = remember_models(&account, &p.models);
    println!("Cursor / Grok Build {version}\nACP session {}\nType a message. /stop cancels the current turn; /quit closes this terminal.\nPermission answers require /answer QUESTION_ID OPTION_ID, or the exact card in Activity.",p.session);
    let terminal = terminal_input();
    if !prompt.is_empty() {
        command(
            &mut p,
            &json!({"kind":"prompt","text":prompt}),
            &mut out,
            name,
            run,
        )?;
    }
    let mut streaming = false;
    let mut last_stream_publish = Instant::now();
    let mut mailbox_poll = MailboxPoll::new(&own(name, run)?)?;
    loop {
        if streaming && last_stream_publish.elapsed() >= Duration::from_millis(100) {
            publish(name, run, &p)?;
            last_stream_publish = Instant::now();
            streaming = false;
        }
        if crate::platform::shutdown_signal() != 0 {
            return Ok(130);
        }
        if let Some(status) = child.0.try_wait().map_err(|e| e.to_string())? {
            return Err(format!("Cursor ACP process exited: {status}"));
        }
        if let Ok(line) = terminal.try_recv() {
            if line == "/quit" {
                return Ok(0);
            }
            let action = if line == "/stop" {
                json!({"kind":"cancel"})
            } else if let Some(answer) = line.strip_prefix("/answer ") {
                let mut fields = answer.split_whitespace();
                let id = fields.next().unwrap_or("");
                let option = fields.next().unwrap_or("");
                let card = p
                    .pending
                    .values()
                    .find(|c| c["question_id"] == id)
                    .cloned()
                    .unwrap_or(Value::Null);
                json!({"kind":"answer","card":card,"option":option})
            } else {
                json!({"kind":"prompt","text":line})
            };
            if let Err(error) = command(&mut p, &action, &mut out, name, run) {
                eprintln!("{}", clean(&error));
            }
        }
        if let Some(mailbox) = mailbox_poll.claim(name, run, Instant::now())? {
            let current = own(name, run)?;
            let result = if mailbox["epoch"] != current["cursor_epoch"]
                || mailbox["conversation_id"] != current["conversation_id"]
            {
                Err("Cursor connection changed".into())
            } else if mailbox["command"]["kind"] == "cancel"
                && mailbox["command"]["turn_started"] != current["turn_started"]
            {
                Err("Cursor turn changed".into())
            } else {
                command(&mut p, &mailbox["command"], &mut out, name, run)
            };
            save(name, run, |r| {
                let mut ack = json!({"id":mailbox["id"],"kind":mailbox["command"]["kind"],"epoch":r["cursor_epoch"]});
                if let Err(error) = &result {
                    ack["error"] = json!(error);
                }
                // A bounded acknowledgement window. An evicted or unknown
                // result remains uncertain; the durable original receipt
                // prevents replay even after this bridge has gone away.
                let mut acks = r["cursor_acks"].as_array().cloned().unwrap_or_default();
                if acks.len() >= 32 {
                    acks.remove(0);
                }
                acks.push(ack);
                r["cursor_acks"] = json!(acks);
                r.as_object_mut().unwrap().remove("cursor_mailbox");
                Ok(())
            })?;
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(frame) => {
                let frame = frame?;
                if let Some(done) = p.finish(&frame) {
                    event(name, run, done)?;
                    publish(name, run, &p)?;
                    println!("\nReady");
                } else if frame["method"] == "session/update" {
                    if let Some(e) = p.update(&frame["params"])? {
                        if e["hook_event_name"] == "AgentMessage" {
                            print!("{}", clean(string(&e, "response")));
                            let _ = io::stdout().flush();
                            streaming = true;
                        } else {
                            if !string(&e, "tool_name").is_empty() {
                                println!("\n{}", clean(string(&e, "tool_name")));
                            }
                            event(name, run, e)?;
                            publish(name, run, &p)?;
                        }
                    } else if matches!(
                        frame["params"]["update"]["sessionUpdate"].as_str(),
                        Some("current_model_update" | "config_option_update")
                    ) {
                        if frame["params"]["update"]["sessionUpdate"] == "config_option_update" {
                            let _ = remember_models(&account, &p.models);
                        }
                        publish(name, run, &p)?;
                    }
                } else if protocol::question_method(&frame["method"]) {
                    match p.question(&frame, run, &p.session.clone()) {
                        Ok(card) => {
                            println!(
                                "\nCursor asks a question. Answer the exact card in Activity: {}",
                                card["question_id"]
                            );
                            event(
                                name,
                                run,
                                json!({"hook_event_name":"PermissionRequest","tool_name":"AskUserQuestion"}),
                            )?;
                            publish(name, run, &p)?;
                        }
                        Err(error) => {
                            write_frame(&mut out, &protocol::cancel_question(&frame))?;
                            eprintln!(
                                "{}. Use --zerus-terminal for this native question.",
                                clean(&error)
                            );
                        }
                    }
                } else if frame["method"] == "session/request_permission" {
                    match p.permission(&frame, run, &p.session.clone()) {
                        Ok(card) => {
                            println!(
                                "\n{}\n{}",
                                clean(string(&card["questions"][0], "question")),
                                card["question_id"]
                            );
                            for choice in card["questions"][0]["options"].as_array().unwrap() {
                                println!("{}: {}", choice["id"], clean(string(choice, "label")));
                            }
                            event(
                                name,
                                run,
                                json!({"hook_event_name":"PermissionRequest","tool_name":frame["params"]["toolCall"]["title"]}),
                            )?;
                            publish(name, run, &p)?;
                        }
                        Err(error) => {
                            // An unsupported permission is cancelled, never allowed.
                            write_frame(
                                &mut out,
                                &json!({"jsonrpc":"2.0","id":frame["id"],"result":{"outcome":{"outcome":"cancelled"}}}),
                            )?;
                            eprintln!("{}", clean(&error));
                        }
                    }
                } else if frame.get("method").is_some() && frame.get("id").is_some() {
                    write_frame(
                        &mut out,
                        &json!({"jsonrpc":"2.0","id":frame["id"],"error":{"code":-32601,"message":"Unsupported client interaction. Use the native terminal."}}),
                    )?;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("Cursor ACP disconnected".into())
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

pub(crate) fn run(argv: &[String]) -> Result<i32> {
    let name = nonempty_env("HGS_SESSION").ok_or("Missing HGS_SESSION")?;
    let run = nonempty_env("HGS_RUN_ID").ok_or("Missing HGS_RUN_ID")?;
    let program = argv.first().ok_or("Missing Cursor executable")?;
    // The supervisor publishes its child PID before the bridge can mutate state.
    let deadline = Instant::now() + Duration::from_secs(5);
    while own(&name, &run).is_err() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    own(&name, &run)?;
    let _signals = crate::platform::ShutdownGuard::install().map_err(|e| e.to_string())?;
    let (dialect, version) = crate::cursor::discover(program).unwrap_or((
        crate::cursor::Dialect::Unknown,
        "Capability probe unavailable".into(),
    ));
    if dialect == Dialect::Unknown
        || argv
            .iter()
            .take_while(|a| *a != "--")
            .any(|a| a == "--zerus-terminal")
    {
        let reason = if dialect != Dialect::Unknown {
            "Native terminal mode selected. Activity and UI answers are unavailable."
        } else {
            crate::cursor::FALLBACK
        };
        save(&name, &run, |r| {
            r["cursor_transport"] = json!("terminal");
            r["cursor_version"] = json!(version);
            r["cursor_reason"] = json!(reason);
            Ok(())
        })?;
        eprintln!("{reason}");
        let mut argv = argv.to_vec();
        if let Some(i) = argv
            .iter()
            .take_while(|a| *a != "--")
            .position(|a| a == "--zerus-terminal")
        {
            argv.remove(i);
        }
        let mut command = crate::cursor::command(&argv)?;
        let mut child = Native(
            zerus_client_core::child_environment::spawn(&mut command).map_err(|e| e.to_string())?,
        );
        crate::platform::forward_shutdown(&child.0);
        return child
            .0
            .wait()
            .map(|s| crate::platform::ExitInfo::of(s).exit_code())
            .map_err(|e| e.to_string());
    }
    let result = run_acp(argv, &name, &run, &version, dialect);
    if matches!(result, Ok(0)) {
        let _ = save(&name, &run, |r| {
            r["session_end"] = json!({"run_id":r["run_id"],"conversation_id":r["conversation_id"],"reason":"cursor_close","at":now()});
            r["conversation_state"] = json!("ended");
            journal::log_event(
                r,
                &json!({"hook_event_name":"SessionEnd","reason":"cursor_close"}),
            )
        });
    }
    let _ = save(&name, &run, |r| {
        r["cursor_questions"] = json!([]);
        r["cursor_transport"] = json!("closed");
        Ok(())
    });
    if let Err(error) = &result {
        let _ = event(
            &name,
            &run,
            json!({"hook_event_name":"StopFailure","error_message":error}),
        );
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_polls_need_no_writer_and_one_command_can_only_be_claimed_once() {
        let dir = tempfile::tempdir().unwrap();
        with_test_state_root(dir.path(), || {
            let name = "cursor/example/idle";
            let run = "fixture-run";
            let mut record = json!({
                "version":1,"name":name,"agent":"cursor","run_id":run,
                "pid":std::process::id(),"session_id":uuid::Uuid::new_v4().to_string(),
                "cursor_epoch":"connection","conversation_id":"conversation"
            });
            let path = label_record_path(name);
            std::fs::write(&path, record.to_string()).unwrap();
            let mut poll = MailboxPoll::new(&record).unwrap();
            let start = Instant::now();
            for millis in [0, 1, 100, 1200] {
                assert!(poll
                    .claim(name, run, start + Duration::from_millis(millis))
                    .unwrap()
                    .is_none());
            }
            assert!(!dir.path().join(".lock").exists());
            let mailbox = json!({"id":"request","epoch":"connection",
                "conversation_id":"conversation","command":{"kind":"prompt","text":"hello"}});
            record["cursor_mailbox"] = mailbox.clone();
            std::fs::write(&path, record.to_string()).unwrap();
            assert_eq!(
                poll.claim(name, run, start + Duration::from_millis(1300))
                    .unwrap(),
                Some(mailbox)
            );
            assert_eq!(
                own(name, run).unwrap()["cursor_mailbox"],
                json!({"id":"request","consuming":true})
            );
            assert!(poll
                .claim(name, run, start + Duration::from_secs(3))
                .unwrap()
                .is_none());
        });
    }

    #[test]
    fn an_answer_cannot_reuse_a_prompt_acknowledgement() {
        let dir = tempfile::tempdir().unwrap();
        with_test_state_root(dir.path(), || {
            let name = "cursor/example/bound";
            let record = json!({
                "version":1,"name":name,"agent":"cursor","run_id":"run","cursor_epoch":"current",
                "cursor_acks":[
                    {"id":"shared","epoch":"current","kind":"prompt"},
                    {"id":"shared","epoch":"previous","kind":"answer"},
                    {"id":"shared","epoch":"current","kind":"answer","error":"question retired"}
                ]
            });
            std::fs::write(label_record_path(name), record.to_string()).unwrap();
            assert!(acknowledged(&record, "shared", "prompt").is_ok());
            assert_eq!(
                acknowledged(&record, "shared", "answer").unwrap_err(),
                "question retired"
            );
        });
    }
}
