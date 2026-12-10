// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The event log: what a host asked to be told, and what it is told.
//!
//! A host records events for a while ([`Engine::record_events`]) and drains
//! them in order ([`Engine::take_events`]).  A filter (`set_event_kinds`)
//! keeps the queue short for a host that makes some kinds happen itself.

use super::*;

/// The engine's event queue and the kinds it keeps.
#[derive(Default)]
pub(super) struct EventLog {
    /// The queue while it is recording (`None` while it is not).
    events: Option<Vec<Event>>,
    /// Record only these kinds (`None`: every kind).
    kinds: Option<Vec<&'static str>>,
}

impl EventLog {
    /// Start (or stop) recording; what was queued is kept.
    pub(super) fn record_events(&mut self, on: bool) {
        self.events = if on { Some(self.events.take().unwrap_or_default()) } else { None };
    }

    pub(super) fn set_event_kinds(&mut self, kinds: Option<Vec<&'static str>>) {
        self.kinds = kinds;
    }

    pub(super) fn take_events(&mut self) -> Vec<Event> {
        self.events.as_mut().map(std::mem::take).unwrap_or_default()
    }

    pub(super) fn emit(&mut self, event: Event) {
        if let Some(events) = self.events.as_mut() {
            if self.kinds.as_ref().is_none_or(|kinds| kinds.contains(&event.kind())) {
                events.push(event);
            }
        }
    }
}
