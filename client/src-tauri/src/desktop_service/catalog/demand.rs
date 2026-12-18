//! Share the baseline cursor. New filters replace queued work, never rows.
//! Even continuously changing input leaves a guaranteed sequential page.
use super::*;
use crate::pump::{CatalogDemand, Pump};

#[derive(Default)]
pub(super) struct Windows {
    supported: bool,
    demand: Option<Arc<CatalogDemand>>,
    delivered: usize,
    offset: usize,
    exhausted: bool,
    burst: usize,
    pending_names: usize,
}

impl Windows {
    pub(super) fn prepare(&mut self, pump: &Pump, computer: &str, request: &mut Value) {
        if !self.supported || self.burst >= 4 || request.get("preferred").is_some() {
            return;
        }
        let Some(demand) = pump.demand() else { return };
        if self
            .demand
            .as_ref()
            .is_none_or(|old| !Arc::ptr_eq(old, &demand))
        {
            if self.demand.as_ref().is_none_or(|old| {
                old.window != demand.window
                    || old.machines != demand.machines
                    || old.projects != demand.projects
            }) {
                self.delivered = 0;
                self.offset = 0;
                self.exhausted = false;
            }
            self.demand = Some(demand.clone());
        }
        if self.exhausted || self.delivered >= demand.limit {
            return;
        }
        let Some(window) = pump.window_for(&demand, computer, self.offset) else {
            self.exhausted = true;
            return;
        };
        self.pending_names = window.names.len();
        request["window"] = json!(window);
        if request.to_string().len() + 1 > zerus_watch_protocol::CONTROL_LINE_BYTES {
            request.as_object_mut().unwrap().remove("window");
            self.exhausted = true;
        }
    }

    pub(super) fn observe(&mut self, response: &Value) {
        self.supported = response["window_limit"] == 48;
        if let Some(more) = response["window_more"].as_bool() {
            self.burst += 1;
            self.delivered += response["items"].as_array().map_or(0, Vec::len);
            self.offset += self.pending_names;
            self.exhausted = !more && self.pending_names < 48;
        } else {
            self.burst = 0;
            // A miss on a growing prefix says nothing about later rows.
            // Keep the walk and its budgets. Never rewind a project list.
            if response["loading"] == true
                && response["loading_advanced"] == true
                && self
                    .demand
                    .as_ref()
                    .is_some_and(|d| d.projects.is_empty() && !d.window.query.is_empty())
            {
                self.exhausted = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(pump: &Pump, query: &str, limit: usize) {
        pump.set_demand(Some(CatalogDemand {
            window: service::CatalogWindow {
                query: query.into(),
                ..Default::default()
            },
            machines: vec!["peer".into()],
            projects: Vec::new(),
            limit,
        }));
    }

    #[test]
    fn a_search_miss_retries_only_after_loading_progress() {
        let pump = Pump::default();
        let mut windows = Windows::default();
        set(&pump, "later", 48);
        let searching = |w: &mut Windows| {
            let mut r = json!({});
            w.prepare(&pump, "peer", &mut r);
            r["window"]["query"] == "later"
        };
        windows.observe(&json!({"loading":true,"window_limit":48}));
        assert!(searching(&mut windows));
        windows.observe(&json!({"loading":true,"window_limit":48,"window_more":false,"items":[]}));
        assert!(!searching(&mut windows));
        windows.observe(&json!({"loading":true,"window_limit":48,"items":[]}));
        assert!(!searching(&mut windows));
        windows.observe(&json!({"loading":true,"window_limit":48,"loading_advanced":true}));
        assert!(searching(&mut windows));
        windows.observe(
            &json!({"loading":true,"window_limit":48,"window_more":false,"items":vec![0;48]}),
        );
        windows.observe(&json!({"loading":true,"window_limit":48,"loading_advanced":true}));
        assert!(!searching(&mut windows));
    }

    #[test]
    fn old_peers_stay_plain_and_busy_input_cannot_starve_the_baseline() {
        let pump = Pump::default();
        let mut windows = Windows::default();
        let request = |w: &mut Windows| {
            let mut r = json!({});
            w.prepare(&pump, "peer", &mut r);
            r
        };
        set(&pump, "one", 48);
        windows.observe(&json!({"next_cursor":"opaque"}));
        assert!(request(&mut windows).get("window").is_none());
        windows.observe(&json!({"window_limit":48}));
        for q in ["one", "two", "three", "four"] {
            set(&pump, q, 48);
            assert_eq!(request(&mut windows)["window"]["query"], q);
            windows.observe(&json!({"window_limit":48,"window_more":true,"items":[]}));
        }
        set(&pump, "five", 48);
        assert!(request(&mut windows).get("window").is_none());
        windows.observe(&json!({"window_limit":48}));
        assert_eq!(request(&mut windows)["window"]["query"], "five");
        windows.observe(&json!({"window_limit":48,"window_more":true,"items":vec![0;48]}));
        assert!(request(&mut windows).get("window").is_none());
        set(&pump, "five", 96);
        assert_eq!(request(&mut windows)["window"]["query"], "five");
        pump.set_demand(None);
        assert!(request(&mut windows).get("window").is_none());
    }
}
