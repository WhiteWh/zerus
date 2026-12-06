//! Pre-read ordinary compact-row screens within the original listing cut.
use super::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::mpsc::{self, Receiver},
    thread::{self, JoinHandle},
};

const WORKERS: usize = 4;

#[derive(Default)]
pub(super) struct Captures<'a> {
    screens: BTreeMap<&'a str, Receiver<Vec<u8>>>,
    workers: Vec<JoinHandle<()>>,
}

impl Captures<'_> {
    pub(super) fn take(&mut self, source: &str, until: Instant) -> Option<Vec<u8>> {
        self.screens
            .remove(source)?
            .recv_timeout(until.saturating_duration_since(Instant::now()))
            .ok()
    }
}

impl Drop for Captures<'_> {
    fn drop(&mut self) {
        // On refusal, close pending receivers before settling the workers.
        self.screens.clear();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

pub(super) fn capture<'a>(
    batch: &'a [(String, Value)],
    live: &[Value],
    snapshot: &Snapshot,
    archived: &[Value],
    until: Instant,
) -> Captures<'a> {
    let mut unclaimed: BTreeSet<_> = live.iter().map(|row| string(row, "name")).collect();
    let mut jobs = Vec::new();
    for (source, seed) in batch {
        let record = &seed["record"];
        if seed.get("damaged").is_some()
            || source.starts_with("dsh/")
            || source.starts_with("opencode/")
            || record["backend"] == "agy"
            || archive::equivalent(record, archived)
            || !matches(record, panes_of(snapshot, record))
            || !unclaimed.remove(terminal_name(record))
        {
            continue;
        }
        // A matched canonical row claims its terminal too, even though its
        // screen still belongs to the serial path.
        if record["_listing"]["live_public"] == true {
            jobs.push((source.as_str(), string(record, "pane")));
        }
    }
    let mut captures = Captures::default();
    if jobs.len() < 2 {
        return captures;
    }
    let mut stripes: [_; WORKERS] = std::array::from_fn(|_| Vec::new());
    for (index, (source, pane)) in jobs.into_iter().enumerate() {
        let (send, receive) = mpsc::channel();
        captures.screens.insert(source, receive);
        stripes[index % WORKERS].push((pane.to_owned(), send));
    }
    for jobs in stripes.into_iter().filter(|jobs| !jobs.is_empty()) {
        if let Ok(worker) = thread::Builder::new().spawn(move || {
            for (pane, send) in jobs.into_iter().take_while(|_| Instant::now() < until) {
                // A failed capture disconnects this row's receiver so it can
                // use the serial path inside the original cut.
                if let Ok(screen) = backend::current().capture_until(
                    &pane,
                    backend::Capture::Plain,
                    until,
                    kimi_tui_choice::PLAIN_SCREEN_LIMIT,
                ) {
                    if send.send(screen).is_err() {
                        break;
                    }
                }
            }
        }) {
            captures.workers.push(worker);
        }
    }
    captures
}
