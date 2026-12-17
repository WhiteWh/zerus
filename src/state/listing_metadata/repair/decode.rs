//! A small read-ahead window for the cold census. Helpers parse and project
//! already verified bytes. File access, routing and all database changes
//! stay on the publisher thread in cursor order.
use super::{Key, Seed};
use serde_json::Value;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};

pub(super) struct Prepared {
    pub name: Value,
    pub shadow: bool,
    pub seed: anyhow::Result<String>,
}

type Parsed = serde_json::Result<Prepared>;
type Reply = (Vec<u8>, Parsed);
type Work = (Key, Vec<u8>, SyncSender<Reply>);
pub(super) type ResultSlot = Receiver<Reply>;

pub(super) fn prepare(key: &Key, bytes: &[u8]) -> Parsed {
    let mut record: Value = serde_json::from_slice(bytes)?;
    // Keep projection errors separate. The publisher must still check the
    // legacy route and its I/O budget before accepting any projection.
    let seed = Seed::encode(key, &record);
    Ok(Prepared {
        name: record.get_mut("name").map(Value::take).unwrap_or_default(),
        shadow: record["rename_shadow"] == true,
        seed,
    })
}

pub(super) const WINDOW: usize = 4;
const HELPERS: usize = 2;
const MAX_INPUT: usize = 384 << 10;
const INPUT: std::ops::RangeInclusive<usize> = 64 << 10..=MAX_INPUT;

#[derive(Default)]
pub(super) struct Pool {
    workers: Vec<(SyncSender<Work>, JoinHandle<()>)>,
    buffers: Vec<Vec<u8>>,
    started: bool,
    next: usize,
}

impl Pool {
    // Borrow one raw buffer per read-ahead slot. Return it with the result,
    // including parse errors. Abandoned slots drop their own buffers.
    pub(super) fn buffer(&mut self, length: usize) -> Vec<u8> {
        if INPUT.contains(&length) {
            self.buffers.pop().unwrap_or_else(|| Vec::with_capacity(MAX_INPUT))
        } else {
            Vec::with_capacity(length)
        }
    }

    pub(super) fn receive(&mut self, slot: ResultSlot) -> Result<Parsed, mpsc::RecvError> {
        let (mut bytes, parsed) = slot.recv()?;
        if self.buffers.len() < WINDOW && bytes.capacity() <= MAX_INPUT {
            bytes.clear();
            self.buffers.push(bytes);
        }
        Ok(parsed)
    }

    pub(super) fn submit(&mut self, key: &Key, bytes: Vec<u8>) -> Result<ResultSlot, Vec<u8>> {
        // Keep small rows inline. Avoid retaining multiple expanded
        // outliers while waiting for earlier results.
        if !INPUT.contains(&bytes.len()) {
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
                        while let Ok((key, bytes, reply)) = receive.recv() {
                            let parsed = prepare(&key, &bytes);
                            let _ = reply.send((bytes, parsed));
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
        match worker.0.send((key.clone(), bytes, reply)) {
            Ok(()) => Ok(result),
            Err(mpsc::SendError((_, bytes, _))) => Err(bytes),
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
