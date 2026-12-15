//! `hgs delegate` and `hgs review`: hand a task to an agent from another
//! provider in this folder and get its result back as a message. Review is
//! delegate with a fixed read-only assignment. Both are the `hgs guide
//! delegate` recipe in one command and compose the public launch, inspect,
//! reference, `wait begin` and send contracts by running this same hgs, so
//! each step keeps its own guards and identities. They never answer a trust,
//! hook or update screen and never resend.
use crate::cli::{Error, Result};
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const DELEGATE_USAGE: &str = "usage: hgs delegate [--agent claude|codex|kimi] [--to SESSION] [--file PATH]... [--edit PATH]... [--timeout SECONDS] -- TASK";
const REVIEW_USAGE: &str = "usage: hgs review [--agent claude|codex|kimi] [--to SESSION] [--focus TEXT] [--timeout SECONDS] PATH...";
const FIRST_PROMPT: &str = "You work on a task for another session. Reply only: ready.";
const DEFAULT_FOCUS: &str = "correctness, gaps, contradictions, risks and unclear parts";
const TASK_LIMIT: usize = 16 * 1024;
const LABEL_LIMIT: usize = 240;
const POLL: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Delegate,
    Review,
}

impl Kind {
    fn command(self) -> &'static str {
        match self {
            Kind::Delegate => "delegate",
            Kind::Review => "review",
        }
    }
    fn usage(self) -> &'static str {
        match self {
            Kind::Delegate => DELEGATE_USAGE,
            Kind::Review => REVIEW_USAGE,
        }
    }
}

#[derive(Debug, PartialEq)]
struct Options {
    kind: Kind,
    agent: Option<String>,
    to: Option<String>,
    timeout: u64,
    /// Files to read; review takes them as its positional paths.
    files: Vec<String>,
    /// The only files the worker may change. Empty means read only.
    edit: Vec<String>,
    /// Delegate: the task after `--`. Review: its optional focus.
    task: Option<String>,
}

fn parse(kind: Kind, args: &[String]) -> Result<Options> {
    let usage = kind.usage();
    let mut options = Options {
        kind,
        agent: None,
        to: None,
        timeout: 600,
        files: Vec::new(),
        edit: Vec::new(),
        task: None,
    };
    let mut i = 0;
    while i < args.len() {
        let value = |i: usize| {
            args.get(i + 1)
                .filter(|value| !value.is_empty())
                .cloned()
                .ok_or_else(|| Error::new(1, format!("{} needs a value; {usage}", args[i])))
        };
        match (kind, args[i].as_str()) {
            (_, "--agent") => {
                let agent = value(i)?;
                if !["claude", "codex", "kimi"].contains(&agent.as_str()) {
                    return Err(Error::new(1, format!("unsupported agent {agent}; {usage}")));
                }
                options.agent = Some(agent);
                i += 1;
            }
            (_, "--to") => {
                options.to = Some(value(i)?);
                i += 1;
            }
            (_, "--timeout") => {
                options.timeout = value(i)?
                    .parse()
                    .ok()
                    .filter(|seconds| (1..=3600).contains(seconds))
                    .ok_or_else(|| Error::new(1, "--timeout needs 1 to 3600 seconds"))?;
                i += 1;
            }
            (Kind::Review, "--focus") => {
                options.task = Some(value(i)?);
                i += 1;
            }
            (Kind::Delegate, "--file") => {
                options.files.push(value(i)?);
                i += 1;
            }
            (Kind::Delegate, "--edit") => {
                options.edit.push(value(i)?);
                i += 1;
            }
            (Kind::Delegate, "--") => {
                let task = args[i + 1..].join(" ");
                if !task.trim().is_empty() {
                    options.task = Some(task);
                }
                break;
            }
            (_, option) if option.starts_with('-') => {
                return Err(Error::new(1, format!("unknown option {option}; {usage}")));
            }
            (Kind::Review, path) => options.files.push(path.into()),
            (Kind::Delegate, word) => {
                return Err(Error::new(
                    1,
                    format!("put the task after --, not {word}; {usage}"),
                ));
            }
        }
        i += 1;
    }
    match kind {
        Kind::Review if options.files.is_empty() => {
            return Err(Error::new(1, format!("name the files to review; {usage}")));
        }
        Kind::Delegate if options.task.is_none() => {
            return Err(Error::new(
                1,
                format!("describe the task after --; {usage}"),
            ));
        }
        _ => {}
    }
    if options
        .task
        .as_ref()
        .is_some_and(|task| task.len() > TASK_LIMIT)
    {
        return Err(Error::new(1, "the task is too long; put details in a file"));
    }
    if options.agent.is_some() && options.to.is_some() {
        return Err(Error::new(
            1,
            "--agent chooses a new worker; omit it with --to",
        ));
    }
    Ok(options)
}

/// A model from the other main provider, so the work sees with other eyes.
fn default_agent(provider: &str, usage: &str) -> Result<&'static str> {
    match provider {
        "claude" => Ok("codex"),
        "codex" | "kimi" => Ok("claude"),
        _ => Err(Error::new(
            1,
            format!("choose the agent with --agent; {usage}"),
        )),
    }
}

fn label(options: &Options) -> String {
    let mut label = match options.kind {
        Kind::Review => format!("Review {}", options.files.join(", ")),
        Kind::Delegate => options.task.as_deref().unwrap_or_default().to_owned(),
    };
    label = label.split_whitespace().collect::<Vec<_>>().join(" ");
    if label.len() > LABEL_LIMIT {
        let mut end = LABEL_LIMIT - 3;
        while !label.is_char_boundary(end) {
            end -= 1;
        }
        label.truncate(end);
        label.push_str("...");
    }
    label
}

fn list(paths: &[String]) -> String {
    paths.iter().map(|path| format!("- {path}\n")).collect()
}

/// What the caller does after the assignment is sent. Only a worker this
/// command launched is the caller's to retire; a reused --to session may be
/// one the caller did not start or the person uses.
fn next_steps(edit: bool, launched: bool) -> String {
    let mut next = String::from(if edit {
        "Leave the edit files alone until the result arrives. Then compare git status and git diff \
         with your state before delegating (an already changed file can hide further edits) and \
         report changes outside the edit files. Judge the result"
    } else {
        "The result arrives as a message. Judge it"
    });
    next += if launched {
        ", then retire the worker once it is idle (hgs guide delegate)."
    } else {
        "; keep the reused session unless you started it (hgs guide delegate)."
    };
    // A worker can stop mid-task on a permission or trust question that only
    // the person may answer; the caller only notices by looking.
    next += " If no result arrives, inspect the worker: a question waiting for the person \
             shows as its attention; ask the person to answer it.";
    next
}

fn assignment(options: &Options, ticket: &Value, host: &str, waiter: &str) -> String {
    let mut text = match options.kind {
        Kind::Review => format!(
            "Please review these files in this folder; uncommitted changes count:\n{}\n\
             Focus: {}.\n\n\
             Findings as a list, one per item: severity (blocker, major or minor), location \
             (file:line or section), problem, suggested fix. \"none\" is fine.\n\n",
            list(&options.files),
            options.task.as_deref().unwrap_or(DEFAULT_FOCUS),
        ),
        Kind::Delegate => {
            let mut text = format!(
                "Task, in this folder:\n{}\n\n",
                options.task.as_deref().unwrap_or_default()
            );
            if !options.files.is_empty() {
                text += &format!(
                    "Files to read; uncommitted changes count:\n{}\n",
                    list(&options.files)
                );
            }
            text
        }
    };
    if options.edit.is_empty() {
        text += "Read only: do not edit, create, stage or commit any file. Your result is your reply.\n\n";
    } else {
        text += &format!(
            "You may edit only these files:\n{}Do not edit, create or delete any other file, and do not \
             stage or commit. The waiting session leaves these files alone until your reply. Reply \
             with a short summary and the files you changed.\n\n",
            list(&options.edit),
        );
    }
    text += &format!(
        "Reply ticket: {ticket}\n\
         Waiter host: {host}. Waiter session: {waiter}.\n\
         Run hgs guide wait, acknowledge, send your result to my session, then finish.\n"
    );
    text
}

/// Runs this hgs and returns its standard output; a failure carries its
/// standard error so the caller sees the original refusal.
fn hgs(args: &[&str], stdin: Option<&Value>) -> Result<String> {
    let mut command = Command::new(crate::self_exec::current()?);
    command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut child = command.spawn()?;
    if let Some(input) = stdin {
        child
            .stdin
            .take()
            .expect("piped stdin")
            .write_all(input.to_string().as_bytes())?;
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(Error::new(
            1,
            format!("hgs {} failed: {}", args[0], error.trim()),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn hgs_json(args: &[&str], stdin: Option<&Value>) -> Result<Value> {
    let output = hgs(args, stdin)?;
    serde_json::from_str(&output)
        .map_err(|error| Error::new(1, format!("hgs {} printed no JSON: {error}", args[0])))
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

/// The worker reads the caller's relative paths only in the same checkout on
/// this computer. Inspect publishes the folder in this platform canonical form.
fn same_folder(session: &Value, folder: &Path) -> bool {
    let canonical = crate::platform::canonical(folder).unwrap_or_else(|_| folder.to_owned());
    let worker = text(session, "cwd_canonical");
    !worker.is_empty() && Path::new(worker) == canonical
}

fn launched_name(output: &str) -> Option<String> {
    output
        .lines()
        .find_map(|line| line.trim().strip_prefix("hgs: started ").map(str::to_owned))
}

fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Treat named files as relative to the selected checkout. Recheck after
/// startup, since a trust question can keep a worker waiting for minutes.
fn validate_paths(options: &Options, folder: &Path) -> Result<()> {
    let root = crate::platform::canonical(folder)?;
    let mut bytes = 0;
    for path in options.files.iter().chain(&options.edit) {
        bytes += path.len() + 3;
        let relative = Path::new(path);
        if bytes > TASK_LIMIT
            || path.chars().any(char::is_control)
            || relative.components().any(|c| {
                !matches!(
                    c,
                    std::path::Component::Normal(_) | std::path::Component::CurDir
                )
            })
        {
            return Err(Error::new(
                1,
                "name relative files inside this folder within 16 KiB",
            ));
        }
        let file = crate::platform::canonical(folder.join(relative))
            .map_err(|_| Error::new(1, format!("{path} does not exist in this folder")))?;
        if !file.starts_with(&root) || !file.is_file() {
            return Err(Error::new(
                1,
                format!("{path} must be a file inside this folder"),
            ));
        }
    }
    Ok(())
}

#[derive(Default)]
struct Worker {
    run: String,
    conversation: String,
}

impl Worker {
    fn observe(&mut self, session: &Value, launch: Option<&str>) -> Result<()> {
        let run = text(session, "run_id");
        let conversation = text(session, "conversation_id");
        if run.is_empty()
            || launch.is_some_and(|id| id != text(session, "launch_id"))
            || (!self.run.is_empty() && self.run != run)
            || (!self.conversation.is_empty() && self.conversation != conversation)
        {
            return Err(Error::new(
                1,
                "the worker changed during startup, inspect it before delegating",
            ));
        }
        self.run = run.to_owned();
        self.conversation = conversation.to_owned();
        Ok(())
    }
}

/// Poll only the current projection, within one deadline. No timeline or
/// process inventory is needed to tell whether this specific worker is ready.
fn ready(
    command: &str,
    name: &str,
    timeout: Duration,
    launch: Option<&str>,
    folder: &Path,
) -> Result<Value> {
    let deadline = Instant::now() + timeout;
    let mut reported = String::new();
    let mut worker = Worker::default();
    let timed_out = || {
        Error::new(
            1,
            format!("{name} is not ready. Once it is idle, run hgs {command} --to {name} again"),
        )
    };
    loop {
        if Instant::now() >= deadline {
            return Err(timed_out());
        }
        let mut inspect = Command::new(crate::self_exec::current()?);
        inspect.args([
            "inspect",
            name,
            "--after",
            &i64::MAX.to_string(),
            "--skip-processes",
        ]);
        let (status, out, err) =
            crate::platform::run_bounded(&mut inspect, [4 << 20, 64 << 10], deadline, &|| false)
                .map_err(|error| match error {
                    crate::platform::RunError::Stopped => timed_out(),
                    _ => Error::new(1, format!("could not inspect {name} ({error:?})")),
                })?;
        if !status.success() {
            return Err(Error::new(
                1,
                format!(
                    "could not inspect {name}. {}",
                    String::from_utf8_lossy(&err).trim()
                ),
            ));
        }
        let session: Value =
            serde_json::from_slice(&out).map_err(|_| Error::new(1, "invalid worker inspection"))?;
        worker.observe(&session, launch)?;
        if !same_folder(&session, folder) {
            return Err(Error::new(
                1,
                format!(
                    "{name} works in another folder. Paths are relative to {}",
                    folder.display()
                ),
            ));
        }
        if !worker.conversation.is_empty() && text(&session, "activity") == "idle" {
            return Ok(session);
        }
        let detail = text(&session, "activity_detail");
        if ["approval", "input"].contains(&text(&session, "phase"))
            && detail.contains(" is waiting for ")
            && detail != reported
        {
            eprintln!("hgs {command}: {name}: {detail}. Ask the person to answer it in Zerus.");
            reported = detail.into();
        }
        std::thread::sleep(POLL.min(deadline.saturating_duration_since(Instant::now())));
    }
}

pub(crate) fn dispatch(command: &str, args: &[String]) -> Result<i32> {
    let kind = if command == "review" {
        Kind::Review
    } else {
        Kind::Delegate
    };
    let options = parse(kind, args)?;
    let command = kind.command();
    let folder = std::env::current_dir()?;
    validate_paths(&options, &folder)?;
    if options.to.as_deref().is_some_and(|name| {
        !zerus_client_core::desktop::creation_launch::session_name(name)
            || name.starts_with(['-', '@'])
    }) {
        return Err(Error::new(1, "--to requires a local session name"));
    }
    let me = hgs_json(&["self", "--json"], None)?;
    if text(&me, "conversation_id").is_empty() {
        return Err(Error::new(
            1,
            format!("run hgs {command} inside a confirmed agent session"),
        ));
    }
    let (name, launch_id) = match &options.to {
        Some(name) if name == text(&me, "name") => {
            return Err(Error::new(1, "choose a worker other than the caller"))
        }
        Some(name) => (name.clone(), None),
        None => {
            let agent = match &options.agent {
                Some(agent) => agent.as_str(),
                None => default_agent(text(&me, "provider"), kind.usage())?,
            };
            let folder = folder.to_string_lossy();
            let launch_id = new_id();
            let output = hgs(
                &[
                    agent,
                    &folder,
                    "--new",
                    "-d",
                    "--launch-id",
                    &launch_id,
                    "--",
                    FIRST_PROMPT,
                ],
                None,
            )?;
            let name = launched_name(&output).ok_or_else(|| {
                Error::new(1, format!("hgs printed no session name: {}", output.trim()))
            })?;
            eprintln!("hgs {command}: started {name}");
            (name, Some(launch_id))
        }
    };
    let session = ready(
        command,
        &name,
        Duration::from_secs(options.timeout),
        launch_id.as_deref(),
        &folder,
    )?;
    validate_paths(&options, &folder)?;
    // A replaced worker refuses here, before any wait exists.
    let reference = hgs_json(
        &[
            "reference",
            &name,
            "--json",
            "--run",
            text(&session, "run_id"),
            "--conversation",
            text(&session, "conversation_id"),
        ],
        None,
    )?;
    if text(&reference, "machine_id").is_empty()
        || text(&reference, "machine_id") != text(&me, "machine_id")
    {
        return Err(Error::new(
            1,
            format!("{name} runs on another computer; use a worker on this computer"),
        ));
    }
    let mut declaration = json!({"request_id": new_id(), "producer_reference": text(&reference, "uri"),
        "label": label(&options)});
    // Without process ancestry, wait begin needs the caller's own reference.
    if text(&me, "identity_source") != "process" {
        declaration["waiter_reference"] = me["uri"].clone();
    }
    let begin = hgs_json(&["wait", "begin", "--json"], Some(&declaration))?;
    let wait_id = begin["wait"]["id"].clone();
    let host = match text(&begin, "reply_host") {
        "" => text(&me, "host"),
        host => host,
    };
    let message = assignment(&options, &begin["reply_ticket"], host, text(&me, "name"));
    let request_id = new_id();
    let sent = hgs_json(
        &["send", &name, "--json"],
        Some(
            &json!({"request_id": request_id, "expected_run_id": session["run_id"],
            "expected_conversation_id": session["conversation_id"], "text": message}),
        ),
    )
    .map_err(|error| {
        Error::new(
            1,
            format!(
                "{}; the wait {wait_id} stays open. Inspect {name} before anything else; \
                 never resend automatically (hgs guide wait)",
                error.message
            ),
        )
    })?;
    if text(&sent, "status") != "submitted" {
        return Err(Error::new(1, format!("Delivery to {name} is unconfirmed. Inspect wait {wait_id} and request {request_id} before taking any action. Never resend automatically.")));
    }
    let next = next_steps(!options.edit.is_empty(), options.to.is_none());
    println!(
        "{}",
        json!({"worker": name, "wait_id": wait_id, "send_request_id": request_id,
            "send_status": sent["status"], "edit": options.edit, "next": next})
    );
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).into()).collect()
    }

    #[test]
    fn parses_review_and_delegate() {
        let review = parse(
            Kind::Review,
            &args(&["docs/a.md", "--agent", "codex", "--focus", "risks", "b.rs"]),
        )
        .unwrap();
        assert_eq!(review.files, ["docs/a.md", "b.rs"]);
        assert_eq!(review.agent.as_deref(), Some("codex"));
        assert_eq!(review.task.as_deref(), Some("risks"));
        assert_eq!(review.timeout, 600);
        assert!(review.edit.is_empty());

        let delegate = parse(
            Kind::Delegate,
            &args(&[
                "--to",
                "codex/p/t",
                "--file",
                "a.md",
                "--edit",
                "b.md",
                "--",
                "add",
                "--comments",
            ]),
        )
        .unwrap();
        assert_eq!(delegate.to.as_deref(), Some("codex/p/t"));
        assert_eq!(delegate.files, ["a.md"]);
        assert_eq!(delegate.edit, ["b.md"]);
        assert_eq!(delegate.task.as_deref(), Some("add --comments"));
    }

    #[test]
    fn refuses_unclear_requests() {
        for bad in [
            &[][..],
            &["--agent", "codex"],
            &["a", "--agent", "sh"],
            &["a", "--agent"],
            &["a", "--focus", ""],
            &["a", "--timeout", "0"],
            &["a", "--timeout", "9999"],
            &["a", "--bogus"],
            &["a", "--edit", "b"],
            &["a", "--agent", "codex", "--to", "codex/p/t"],
        ] {
            assert!(parse(Kind::Review, &args(bad)).is_err(), "review {bad:?}");
        }
        let long = "x".repeat(TASK_LIMIT + 1);
        for bad in [
            &[][..],
            &["--"],
            &["--", " "],
            &["task"],
            &["--focus", "x", "--", "task"],
            &["--", long.as_str()],
        ] {
            assert!(
                parse(Kind::Delegate, &args(bad)).is_err(),
                "delegate {bad:?}"
            );
        }
    }

    #[test]
    fn default_worker_comes_from_another_provider() {
        assert_eq!(default_agent("claude", "").unwrap(), "codex");
        assert_eq!(default_agent("codex", "").unwrap(), "claude");
        assert_eq!(default_agent("kimi", "").unwrap(), "claude");
        assert!(default_agent("opencode", "").is_err());
    }

    #[test]
    fn label_stays_one_bounded_line() {
        let review = parse(Kind::Review, &args(&["a.md", "b.md"])).unwrap();
        assert_eq!(label(&review), "Review a.md, b.md");
        let delegate = parse(Kind::Delegate, &args(&["--", "fix\nthe\tdoc"])).unwrap();
        assert_eq!(label(&delegate), "fix the doc");
        let long = parse(Kind::Review, &[format!("{}.md", "\u{44f}".repeat(300))]).unwrap();
        let long = label(&long);
        assert!(long.len() <= LABEL_LIMIT && long.ends_with("..."));
    }

    #[test]
    fn only_a_launched_worker_is_retired() {
        assert!(next_steps(false, true).contains("retire the worker"));
        assert!(!next_steps(false, false).contains("retire"));
        assert!(next_steps(true, false).contains("git diff"));
        assert!(next_steps(false, true).contains("inspect the worker"));
    }

    #[test]
    fn assignment_carries_scope_ticket_and_reply_steps() {
        let ticket = json!({"wait_id": "w", "reply_token": "t"});
        let review = parse(Kind::Review, &args(&["docs/a.md"])).unwrap();
        let text = assignment(&review, &ticket, "box", "claude/p/t");
        for part in [
            "- docs/a.md",
            DEFAULT_FOCUS,
            "Read only:",
            "severity",
            "\"reply_token\":\"t\"",
            "Waiter host: box. Waiter session: claude/p/t.",
            "hgs guide wait",
        ] {
            assert!(text.contains(part), "{part}");
        }

        let delegate = parse(
            Kind::Delegate,
            &args(&[
                "--file",
                "a.md",
                "--edit",
                "b.md",
                "--",
                "add inline comments",
            ]),
        )
        .unwrap();
        let text = assignment(&delegate, &ticket, "box", "claude/p/t");
        for part in [
            "add inline comments",
            "Files to read",
            "- a.md",
            "You may edit only these files:\n- b.md",
            "files you changed",
            "hgs guide wait",
        ] {
            assert!(text.contains(part), "{part}");
        }
        assert!(!text.contains("Read only:") && !text.contains("severity"));
    }

    #[test]
    fn worker_must_share_the_folder() {
        let here = std::env::current_dir().unwrap();
        let canonical = crate::platform::canonical(&here).unwrap();
        assert!(same_folder(&json!({"cwd_canonical": canonical}), &here));
        assert!(!same_folder(&json!({"cwd_canonical": "/elsewhere"}), &here));
        assert!(!same_folder(&json!({}), &here));
    }

    #[test]
    fn pins_run_launch_and_first_confirmed_conversation_before_sending() {
        let mut worker = Worker::default();
        let mut row = json!({"run_id":"r","launch_id":"l"});
        assert!(worker.observe(&row, Some("other")).is_err());
        worker.observe(&row, Some("l")).unwrap();
        row["conversation_id"] = json!("c");
        worker.observe(&row, Some("l")).unwrap();
        row["run_id"] = json!("other");
        assert!(worker.observe(&row, None).is_err());
        row["run_id"] = json!("r");
        row["conversation_id"] = json!("new");
        assert!(worker.observe(&row, None).is_err());
    }

    #[test]
    fn reads_the_launched_session_name() {
        assert_eq!(
            launched_name("note\nhgs: started codex/p/review-1\n").as_deref(),
            Some("codex/p/review-1")
        );
        assert_eq!(launched_name("nothing"), None);
    }
}
