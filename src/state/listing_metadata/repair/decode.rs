//! A small read-ahead window for the cold census. Helpers only parse
//! already verified bytes. File access, routing and all database changes
//! stay on the publisher thread in cursor order.
use serde_json::Value;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};

type Parsed = serde_json::Result<Value>;
type Work = (Vec<u8>, SyncSender<Parsed>);
pub(super) type ResultSlot = Receiver<Parsed>;

pub(super) const WINDOW: usize = 4;
const HELPERS: usize = 2;

#[derive(Default)]
pub(super) struct Pool {
    workers: Vec<(SyncSender<Work>, JoinHandle<()>)>,
    started: bool,
    next: usize,
}

impl Pool {
    pub(super) fn submit(&mut self, bytes: Vec<u8>) -> Result<ResultSlot, Vec<u8>> {
        // Keep small rows inline. Avoid retaining multiple expanded
        // outliers while waiting for earlier results.
        if !(64 << 10..=384 << 10).contains(&bytes.len()) {
            return Err(bytes);
        }
        if !self.started {
            self.started = true;
            let spare = thread::available_parallelism().map_or(0, |n| n.get() - 1);
            for _ in 0..HELPERS.min(spare) {
                let (send, receive) = mpsc::sync_channel::<Work>(WINDOW);
                let worker = thread::Builder::new()
                    .name("catalog-json".into())
                    .spawn(move || {
                        while let Ok((bytes, reply)) = receive.recv() {
                            let _ = reply.send(serde_json::from_slice(&bytes));
                        }
                    });
                let Ok(handle) = worker else { break };
                self.workers.push((send, handle));
            }
        }
        if self.workers.is_empty() {
            return Err(bytes);
        }
        let (reply, result) = mpsc::sync_channel(1);
        let worker = &self.workers[self.next];
        self.next = (self.next + 1) % self.workers.len();
        match worker.0.send((bytes, reply)) {
            Ok(()) => Ok(result),
            Err(mpsc::SendError((bytes, _))) => Err(bytes),
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        for (send, handle) in self.workers.drain(..) {
            drop(send);
            let _ = handle.join();
        }
    }
}
