//! Process-local counts for the certified worker. Only closed sets of labels
//! can reach status or profiling output, even when reading an old status file.
use super::{coverage, repair};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CloneReason {
    FeedBehind,
    KeyLimit,
    Cut,
    Deadline,
    Gap,
    Namespace,
    MissingBase,
    Observation,
    UnsupportedChange,
    SameStamp,
    MixedChanges,
    PayloadLimit,
    Settlement,
    Proof,
    History,
    StageEvent,
    StageBarrier,
    StageDirectory,
    StageCoverage,
    StageVersion,
    Membership,
    IdleCoverage,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CensusReason {
    StreamStart,
    IndexChanged,
    Coverage,
    FeedRestart,
    MissingKeys,
    Settlement,
    Incomplete,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Started {
    Clone(CloneReason),
    Census(CensusReason),
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Accounting {
    worker_started_at: f64,
    cloned_rows: u64,
    clones: BTreeMap<CloneReason, u64>,
    censuses: BTreeMap<CensusReason, u64>,
}

impl Accounting {
    pub(super) fn new() -> Self {
        Self {
            worker_started_at: super::now(),
            cloned_rows: 0,
            clones: BTreeMap::new(),
            censuses: BTreeMap::new(),
        }
    }

    pub(super) fn record(&mut self, stats: &repair::Stats) {
        self.cloned_rows = self.cloned_rows.saturating_add(stats.cloned_rows as u64);
        let count = match stats.started {
            Some(Started::Clone(reason)) => self.clones.entry(reason).or_default(),
            Some(Started::Census(reason)) => self.censuses.entry(reason).or_default(),
            None => return,
        };
        *count = count.saturating_add(1);
    }

    pub(super) fn profile(&self, cut: Option<&coverage::Cut>) {
        let mut sample = serde_json::json!(self);
        sample["cut"] = serde_json::json!(cut);
        eprintln!("ZERUS_LISTING_ACCOUNTING={sample}");
    }
}
