//! An isolated session host for the real Windows Claude tab test. Build with
//! `cargo rustc --example windows_send_witness -- --cfg zerus_tab_fixture`.
//! The regular hgs.exe still launches Claude, sends the message and checks its
//! receipt. Only this executable can observe the requests its own host receives.

#[cfg(not(all(windows, zerus_tab_fixture)))]
fn main() {
    eprintln!("the Windows tab test host needs --cfg zerus_tab_fixture");
    std::process::exit(2);
}

#[cfg(all(windows, zerus_tab_fixture))]
include!("../src/main.rs");

#[cfg(all(windows, zerus_tab_fixture))]
fn observe_tab(
    op: &host::protocol::Op,
    pane: &host::protocol::PaneDetails,
    capture: impl FnOnce() -> String,
) {
    use host::protocol::{Key, Op};
    use serde_json::json;
    use std::{fs::OpenOptions, io::Write};

    if pane.session_name != "claude/project/literal-tab" || !host::gate::test_session() {
        return;
    }
    let Ok(run) = uuid::Uuid::parse_str(&pane.run_marker) else {
        return;
    };
    // Only the case creates this specific file, after the prompt is ready.
    // The host never creates a trace for any other pane, run or host process.
    let path = state::host_state_root().join(format!(
        "tab-{}-{run}-{}.jsonl",
        std::process::id(),
        pane.pane
    ));
    let Ok(mut file) = OpenOptions::new().append(true).open(path) else {
        return;
    };
    // No text from unexpected inputs. The fixed-size pane capture immediately
    // before Enter is the host's own decoded ConPTY frame.
    let event = match op {
        Op::Paste { text, .. } if text == "zerus-left\tzerus-right" => {
            json!({"request": op, "bracketed_paste": pane.bracketed_paste})
        }
        Op::SendKeys { keys, .. }
            if matches!(keys.as_slice(), [Key::Named(key)] if key == "Enter")
                && pane.width <= 256
                && pane.height <= 128 =>
        {
            json!({"request": op, "cursor_y": pane.cursor_y, "screen": capture()})
        }
        _ => json!({"unexpected_input": true}),
    };
    let mut line = event.to_string();
    if line.len() > 64 * 1024 {
        line = r#"{"oversized":true}"#.to_owned();
    }
    line.push('\n');
    // Keep an extra input visible as a failure while bounding the evidence.
    if file.metadata().is_ok_and(|info| info.len() < 128 * 1024) {
        file.write_all(line.as_bytes())
            .expect("write fixture input");
    }
}
