// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `events.*`: what the engine and the history did since a sequence number.
use crate::*;

pub(crate) fn events_take(c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    c.collect_events(s);
    let since = p.int("since")?.unwrap_or(0).max(0) as u64;
    // `dropped`: the log no longer holds every event after
    // `since` (it keeps the newest); a client reads the graph.
    Ok(json!({"events": c.events_since(since), "last": c.seq,
              "dropped": c.dropped_since(since)}))
}
