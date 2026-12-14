//! Keep the exact prior file under a reserved name before publishing an edit.
use super::*;

pub(super) struct Recovery {
    pub(super) previous: String,
    pub(super) proposed: String,
}

impl Recovery {
    pub(super) fn new(request: Uuid) -> Self {
        Self {
            previous: format!("{STAGE_PREFIX}{request}-previous"),
            proposed: format!("{STAGE_PREFIX}{request}-proposed"),
        }
    }

    pub(super) fn retain(
        &self,
        parent: &Directory,
        leaf: &str,
        original: &Snapshot,
    ) -> Decision<()> {
        native::publish(&original.file, parent, leaf, parent, &self.previous, false).map_err(
            |error| match error.kind() {
                io::ErrorKind::AlreadyExists => Refusal::FileConflict,
                _ => Refusal::OutcomeUnknown,
            },
        )?;
        unchanged(parent, &self.previous, original).map_err(|_| Refusal::OutcomeUnknown)
    }

    pub(super) fn retire(&self, parent: &Directory, original: &Snapshot) {
        if unchanged(parent, &self.previous, original).is_ok() {
            let _ = native::dispose(&original.file, parent, &self.previous);
        }
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static BEFORE_PUBLISH: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn before_publish() {
    if let Some(save) = BEFORE_PUBLISH.with(|slot| slot.borrow_mut().take()) {
        save();
    }
}
