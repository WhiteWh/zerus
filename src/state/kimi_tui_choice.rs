//! Verified key navigation for native startup trust and Kimi context choices.
use super::*;
use std::time::{Duration, Instant};

/// Repository secret launchers can leave these exact notices above a native
/// startup panel. They never join the request identity; arbitrary output above
/// a panel is never skipped to find a quoted dialog.
pub(super) fn launcher_notices(rows: &[&str], agent: &str) -> bool {
    let prelude = rows.join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
    let launch = format!("run_{agent}: secrets unlocked → launching {agent}");
    let unlocked = "unlock: SOPS_AGE_KEY loaded for this session.";
    [
        format!("Bitwarden master password: {unlocked} {launch}"),
        format!("? Master password: [hidden] {unlocked} {launch}"),
        format!("run_{agent}: SOPS_AGE_KEY already set — reusing it. {launch}"),
    ]
    .contains(&prelude)
}

thread_local! {
    /// Plain screens captured during one read-only observation, by pane.
    static OBSERVED: std::cell::RefCell<Option<std::collections::BTreeMap<String, Vec<u8>>>> =
        const { std::cell::RefCell::new(None) };
}

pub(super) const PLAIN_SCREEN_LIMIT: usize = 512 << 10;

/// Runs a read-only status observation in which each pane is captured at most
/// once. A summary reads its pane for the effort footer and again for every
/// eligible terminal chooser; they now share one screen instead of starting a
/// `tmux capture-pane` each (zerus-604d.7). Nothing that sends keys, resizes a
/// pane or answers a chooser may run inside: those always capture afresh.
pub(super) fn observing<T>(observe: impl FnOnce() -> T) -> T {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            if self.0 {
                OBSERVED.with(|screens| screens.borrow_mut().take());
            }
        }
    }
    // A nested observation shares the outer one's screens.
    let outer = OBSERVED.with(|screens| {
        let mut screens = screens.borrow_mut();
        let outer = screens.is_none();
        if outer {
            *screens = Some(Default::default());
        }
        outer
    });
    let _reset = Reset(outer);
    observe()
}

/// The pane's plain screen; within `observing`, the one captured first.
/// Failures are not kept, so a later reader tries again.
pub(super) fn plain(pane: &str) -> Result<Vec<u8>> {
    let shared = OBSERVED.with(|screens| screens.borrow().as_ref().and_then(|screens| screens.get(pane).cloned()));
    if let Some(screen) = shared {
        return Ok(screen);
    }
    let screen = backend::current().capture(pane, backend::Capture::Plain)?;
    remember_plain(pane, screen.as_slice());
    Ok(screen)
}

/// Keep the first plain screen within the current read-only observation.
pub(super) fn remember_plain(pane: &str, screen: impl Into<Vec<u8>>) {
    OBSERVED.with(|screens| {
        if let Some(screens) = screens.borrow_mut().as_mut() {
            screens.entry(pane.to_owned()).or_insert_with(|| screen.into());
        }
    });
}

pub(super) fn capture(record: &Value) -> Result<String> {
    let out = plain(string(record, "pane"))?;
    if out.len() > PLAIN_SCREEN_LIMIT {
        return Err("Terminal snapshot is too large".into());
    }
    String::from_utf8(out).map_err(|_| "Invalid terminal text".into())
}
/// The session's current record, once its run is still the one the caller
/// read: the same process, pane, conversation and state. Whether the agent
/// owns its terminal is `identity`'s to check; a panel can be shown without it.
pub(super) fn identity_record(original: &Value) -> Result<Value> {
    let record = read_run(string(original, "name"), string(original, "run_id"))?
        .ok_or("Session run disappeared")?;
    terminating::check_mutation(&record)?;
    if [
        "pane",
        "pid",
        "process_start",
        "conversation_id",
        "expected_id",
        "launch_dir",
    ]
    .iter()
    .any(|key| record[*key] != original[*key])
        || !process_alive(&record)
        || !matches(&record, panes_of(&live()?, &record))
        || pause_active(&record)
        || !string(&record, "error").is_empty()
    {
        return Err("Session identity changed; open Terminal".into());
    }
    Ok(record)
}

pub(super) fn identity(original: &Value) -> Result<Value> {
    identity_record(original).and_then(|record| input::checked_terminal(&record, false).map(|()| record))
}
// Claude Code 2.1.319's shared permission dialog and auto-default nudge
// reject confirmation for 150 ms after first paint. Observe the SAME panel
// throughout this native guard before our ONE Enter. This does not promise
// that a future release accepts it: an unconfirmed selection stays uncertain
// and requires Terminal recovery, without replay.
pub(super) const CLAUDE_CONFIRMATION_GUARD: Duration = Duration::from_millis(150);

// The parser returns the exact question hash and highlighted option. A trust
// decline can legitimately exit the pinned process after Enter; other choices
// must observe the dialog disappear while the same process owns the terminal.
pub(super) fn answer(
    record: &Value,
    question: &Value,
    chosen: usize,
    option_count: usize,
    parse: fn(&Value, &str) -> Option<(Value, usize)>,
    acknowledged: fn(&str) -> bool,
    expect_exit: bool,
) -> Result<()> {
    navigate(record, question, chosen, option_count, parse, acknowledged, expect_exit, false, Duration::ZERO, None, Duration::ZERO, false)
        .map(drop)
}

// The frame of a universal card: Claude's confirmation guard applies, the
// agent may exit after the one Enter (a choice such as Quit ends it), the
// drivable state may be lost for a moment after it, and the next prompt
// acknowledges the one that was answered. A frame lists every row printed
// like an option; a label that wraps adds one the agent never highlights, so
// the highlight may skip a row of the list. Enter still follows only an
// observed highlight equal to the chosen index.
pub(super) fn answer_frame(
    record: &Value,
    question: &Value,
    chosen: usize,
    option_count: usize,
    parse: fn(&Value, &str) -> Option<(Value, usize)>,
    acknowledged: fn(&str) -> bool,
) -> Result<()> {
    navigate(record, question, chosen, option_count, parse, acknowledged, true, true, Duration::ZERO, None, CLAUDE_CONFIRMATION_GUARD, true)
        .map(drop)
}

/// A native chooser can render before its confirmation guard accepts Enter.
/// Start that guard at our first exact-panel observation, keep observing it,
/// then use the usual single Enter and unchanged acknowledgement rules.
pub(super) fn answer_after_observation(
    record: &Value,
    question: &Value,
    chosen: usize,
    option_count: usize,
    parse: fn(&Value, &str) -> Option<(Value, usize)>,
    acknowledged: fn(&str) -> bool,
    guard: Duration,
) -> Result<()> {
    navigate(
        record,
        question,
        chosen,
        option_count,
        parse,
        acknowledged,
        false,
        false,
        Duration::ZERO,
        None,
        guard,
        false,
    )
    .map(drop)
}

fn observed_guard(
    observed: Instant,
    guard: Duration,
    mut current: impl FnMut() -> Result<()>,
    mut now: impl FnMut() -> Instant,
    mut wait: impl FnMut(Duration),
) -> Result<()> {
    let until = observed + guard;
    loop {
        current()?;
        let remaining = until.saturating_duration_since(now());
        if remaining.is_zero() {
            return Ok(());
        }
        wait(remaining.min(Duration::from_millis(40)));
    }
}

/// Recognizes the agent's announcement that a handed-off command started.
type Started<'a> = &'a dyn Fn(&str) -> bool;

/// What a choice that hands the terminal to a native command observed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Handoff {
    /// The pinned process announced the command and still runs it.
    Running,
    /// The pinned process exited.
    Exited,
}

// Codex's Update now hands the terminal to an installer: Codex leaves raw mode
// and clears its picker at once, announces the command, runs it and exits. The
// verified input terminal that acknowledges other choices never returns, so
// after the single Enter the choice is delivered once the pinned process shows
// `started` or exits within `bound`. Past the usual 2 s, waiting continues only
// while the chooser is gone and the process no longer owns an input terminal.
// Nothing waits for the command itself, which continues in Terminal.
pub(super) fn answer_handoff(
    record: &Value,
    question: &Value,
    chosen: usize,
    option_count: usize,
    parse: fn(&Value, &str) -> Option<(Value, usize)>,
    started: Started<'_>,
    bound: Duration,
) -> Result<Handoff> {
    let handoff = Some((started, bound));
    navigate(record, question, chosen, option_count, parse, |_| false, false, false, Duration::ZERO, handoff, Duration::ZERO, false)?
        .ok_or_else(|| "delivery uncertain: The agent's selection did not finish".into())
}

// Claude shows queued tool approvals one after another, so the next complete
// approval may replace the answered one before any other screen is drawn.
// These approvals share the auto-default nudge's native confirmation guard,
// including when Yes is already highlighted and no arrow was needed.
pub(super) fn answer_queued(
    record: &Value,
    question: &Value,
    chosen: usize,
    option_count: usize,
    parse: fn(&Value, &str) -> Option<(Value, usize)>,
    acknowledged: fn(&str) -> bool,
    navigation_settle: Duration,
) -> Result<()> {
    navigate(record, question, chosen, option_count, parse, acknowledged, false, true, navigation_settle, None, CLAUDE_CONFIRMATION_GUARD, false)
        .map(drop)
}

// After the single Enter of a handoff choice: the agent's own announcement on
// the pinned pane, or the pinned process exiting, delivers it.
fn handed_off(
    record: &Value,
    parse: fn(&Value, &str) -> Option<(Value, usize)>,
    started: Started<'_>,
    sent: Instant,
    bound: Duration,
) -> Result<Handoff> {
    let acknowledgement = sent + Duration::from_secs(2);
    loop {
        // A longer wait for the handoff polls less often.
        std::thread::sleep(Duration::from_millis(if Instant::now() < acknowledgement { 40 } else { 200 }));
        let active = read_run(string(record, "name"), string(record, "run_id"))?
            .ok_or("Session disappeared after answer")?;
        if ["pane", "pid", "process_start"]
            .iter()
            .any(|key| active[*key] != record[*key])
        {
            return Err("Agent changed after answer".into());
        }
        if !process_alive(&active) {
            return Ok(Handoff::Exited);
        }
        let screen = match capture(&active) {
            Ok(screen) => screen,
            // The pane can end with the process between these checks; the
            // next poll then sees the exit.
            Err(_) if Instant::now() < sent + bound => continue,
            Err(error) => return Err(error),
        };
        if started(&screen) {
            return Ok(if process_alive(&active) { Handoff::Running } else { Handoff::Exited });
        }
        let now = Instant::now();
        if now >= sent + bound {
            return Err("The agent has not started the chosen command; inspect Terminal".into());
        }
        // Past the usual acknowledgement only a handoff in progress keeps the
        // wait open: a chooser still shown, or an agent back in input mode,
        // did not take the choice as expected.
        if now >= acknowledgement
            && (parse(&active, &screen).is_some() || input::checked_terminal(&active, false).is_ok())
        {
            return Err("The agent has not confirmed the selection; inspect Terminal".into());
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn navigate(
    record: &Value,
    question: &Value,
    chosen: usize,
    option_count: usize,
    parse: fn(&Value, &str) -> Option<(Value, usize)>,
    acknowledged: fn(&str) -> bool,
    expect_exit: bool,
    queued: bool,
    navigation_settle: Duration,
    handoff: Option<(Started<'_>, Duration)>,
    confirmation_guard: Duration,
    // Whether the highlight may skip a row of the list on one arrow.
    skips_rows: bool,
) -> Result<Option<Handoff>> {
    let mut touched = false;
    let mut first_observed = None;
    let result = (|| {
        // One verified arrow at a time: never apply a saved index to a different
        // dialog, or send Enter while an arrow is still being processed.
        for _ in 0..option_count {
            let active = identity(record)?;
            let screen = capture(&active)?;
            let panel = parse(&active, &screen).ok_or("The agent's dialog disappeared")?;
            if panel.0 != question["question_hash"] {
                return Err("The agent's dialog changed".into());
            }
            let observed = *first_observed.get_or_insert_with(Instant::now);
            let key = match panel.1.cmp(&chosen) {
                std::cmp::Ordering::Equal => "Enter",
                std::cmp::Ordering::Less => "Down",
                std::cmp::Ordering::Greater => "Up",
            };
            if key == "Enter" && !confirmation_guard.is_zero() {
                observed_guard(
                    observed,
                    confirmation_guard,
                    || {
                        let active = identity(record)?;
                        if parse(&active, &capture(&active)?) != Some(panel.clone()) {
                            return Err("Terminal changed during the native confirmation guard; nothing was submitted".into());
                        }
                        Ok(())
                    },
                    Instant::now,
                    std::thread::sleep,
                )?;
            }
            let active = identity(record)?;
            // Compare the complete parsed request and highlighted option.
            // Unrelated terminal repainting (for example a spinner above the
            // dialog) must not invalidate an otherwise identical decision.
            if parse(&active, &capture(&active)?) != Some(panel.clone()) {
                return Err("Terminal changed before the answer; inspect Terminal".into());
            }
            touched = true;
            backend::current().send(string(&active, "pane"), &[backend::Key::Named(key)])?;
            if let (Some((started, bound)), "Enter") = (handoff, key) {
                return handed_off(record, parse, started, Instant::now(), bound).map(Some);
            }
            let expected = if key == "Down" {
                panel.1 + 1
            } else {
                panel.1.saturating_sub(1)
            };
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                std::thread::sleep(Duration::from_millis(40));
                // A new-session choice can legitimately change conversation_id.
                let active = read_run(string(record, "name"), string(record, "run_id"))?
                    .ok_or("Session disappeared after answer")?;
                if ["pane", "pid", "process_start"]
                    .iter()
                    .any(|key| active[*key] != record[*key])
                {
                    return Err("Agent changed after answer".into());
                }
                if !process_alive(&active) {
                    if key == "Enter" && expect_exit {
                        return Ok(None);
                    }
                    return Err("Agent exited before confirming the answer".into());
                }
                // An expected exit can restore the terminal, end the pane or
                // even the tmux server between the liveness check above and
                // the terminal checks below. Keep polling the pinned process.
                let exiting = key == "Enter" && expect_exit && Instant::now() < deadline;
                // Native startup can briefly leave input mode after Enter
                // while replacing the trust dialog with its main screen.
                // Wait without sending more keys; acknowledge only after
                // the pinned process owns a verified input terminal again.
                // Task #466: the bypass-permissions warning is replaced by the
                // same main screen after its Enter.
                let settling = exiting
                    || (key == "Enter"
                        && ["claude_folder_trust", "claude_bypass_warning", agy_trust::SOURCE]
                            .contains(&string(question, "source"))
                        && Instant::now() < deadline);
                if let Err(error) = input::checked_terminal(&active, false) {
                    if settling {
                        continue;
                    }
                    return Err(error);
                }
                let screen = match capture(&active) {
                    Ok(screen) => screen,
                    Err(_) if exiting => continue,
                    Err(error) => return Err(error),
                };
                let next = parse(&active, &screen);
                if key == "Enter" {
                    // A clipped or partially redrawn chooser is not an acknowledgement.
                    // Elsewhere a different dialog may report a native failure.
                    let gone = match &next {
                        None => acknowledged(&screen),
                        Some(next) => queued && next.0 != question["question_hash"],
                    };
                    if gone {
                        // The agent can replace the dialog and leave input
                        // mode between the check above and this capture. Only
                        // a terminal verified after this screen acknowledges.
                        match input::checked_terminal(&active, false) {
                            Ok(()) => return Ok(None),
                            Err(_) if settling => continue,
                            Err(error) => return Err(error),
                        }
                    }
                } else if let Some(next) = next {
                    if next.0 != question["question_hash"] {
                        return Err("The agent's dialog changed after navigation".into());
                    }
                    let arrived = next.1 == expected
                        || (skips_rows && match key { "Down" => next.1 > panel.1, _ => next.1 < panel.1 });
                    if arrived {
                        // Claude's safety chooser ignores Enter arriving just
                        // after an arrow. Wait once, then the next iteration
                        // rechecks process, request and highlighted option
                        // before its single Enter. Other choosers use zero.
                        if !navigation_settle.is_zero() {std::thread::sleep(navigation_settle);}
                        break;
                    }
                } else {
                    return Err("The agent's dialog disappeared after navigation".into());
                }
                if Instant::now() >= deadline {
                    return Err("The agent has not confirmed the selection; inspect Terminal".into());
                }
            }
        }
        Err("The agent's selection did not finish".into())
    })();
    result.map_err(|e: String| {
        if touched {
            format!("delivery uncertain: {e}")
        } else {
            e
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    #[test]
    fn the_native_guard_uses_the_first_observation_not_navigation_completion() {
        let observed = Instant::now();
        let guard = Duration::from_millis(150);
        let elapsed = Cell::new(Duration::from_millis(60));
        let checked = Cell::new(0);
        let waits = Cell::new(0);
        observed_guard(
            observed,
            guard,
            || {
                checked.set(checked.get() + 1);
                Ok(())
            },
            || observed + elapsed.get(),
            |delay| {
                waits.set(waits.get() + 1);
                elapsed.set(elapsed.get() + delay);
            },
        )
        .unwrap();
        assert_eq!(elapsed.get(), guard);
        assert_eq!(waits.get(), 3);
        assert_eq!(checked.get(), 4);
        // An already old observation still needs a fresh check, but no wait.
        elapsed.set(Duration::from_millis(200));
        checked.set(0);
        observed_guard(
            observed,
            guard,
            || {
                checked.set(checked.get() + 1);
                Ok(())
            },
            || observed + elapsed.get(),
            |_| panic!("the native guard already elapsed"),
        )
        .unwrap();
        assert_eq!(checked.get(), 1);
    }

    #[test]
    fn a_changed_panel_or_identity_at_the_guard_boundary_refuses_confirmation() {
        let observed = Instant::now();
        let guard = Duration::from_millis(150);
        let elapsed = Cell::new(Duration::ZERO);
        let result = observed_guard(
            observed,
            guard,
            || {
                if elapsed.get() == guard {
                    return Err("the original panel or process changed".into());
                }
                Ok(())
            },
            || observed + elapsed.get(),
            |delay| elapsed.set(elapsed.get() + delay),
        );
        assert_eq!(elapsed.get(), guard);
        assert_eq!(result.unwrap_err(), "the original panel or process changed");
    }

    static CAPTURES: AtomicUsize = AtomicUsize::new(0);
    struct Counting;
    impl backend::TerminalBackend for Counting {
        fn capture(&self, pane: &str, _: backend::Capture) -> Result<Vec<u8>> {
            let n = CAPTURES.fetch_add(1, SeqCst);
            if pane == "%9" {
                return Err("no such pane".into());
            }
            Ok(format!("{pane} screen {n}").into_bytes())
        }
    }

    #[test]
    fn an_observation_captures_each_pane_once_and_nothing_else_shares() {
        let record = |pane: &str| json!({"pane": pane});
        backend::with_fake(&Counting, || {
            CAPTURES.store(0, SeqCst);
            // Outside an observation every read is fresh.
            assert_eq!(capture(&record("%1")).unwrap(), "%1 screen 0");
            assert_eq!(capture(&record("%1")).unwrap(), "%1 screen 1");
            let seen = observing(|| {
                let first = capture(&record("%1")).unwrap();
                // A nested observation, and the effort footer's reader, share it.
                let nested = observing(|| String::from_utf8(plain("%1").unwrap()).unwrap());
                let other = capture(&record("%2")).unwrap();
                // A failure is not kept: the next reader tries again.
                assert!(capture(&record("%9")).is_err());
                assert!(plain("%9").is_err());
                (first, nested, other, capture(&record("%1")).unwrap())
            });
            assert_eq!(seen, ("%1 screen 2".into(), "%1 screen 2".into(), "%2 screen 3".into(), "%1 screen 2".into()));
            assert_eq!(CAPTURES.load(SeqCst), 6);
            // The observation ended: reads are fresh again.
            assert_eq!(capture(&record("%1")).unwrap(), "%1 screen 6");
        });
    }
}
