// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value as J, json};
use weave_provider::process::{ControlMessage, ControlPeer, ServiceEndpoint};

use crate::{Control, PluginRpc, RpcError, Session, is_builtin_namespace, methods};

pub struct PluginControlSource {
    pub set: String,
    pub scopes: BTreeSet<String>,
    pub calls: Vec<String>,
    pub endpoint: ServiceEndpoint,
}

#[derive(Default)]
pub(crate) struct PluginControl {
    subscriptions: HashMap<u64, (ControlPeer, u64)>,
    pending: HashMap<(u64, u64), Pending>,
}

struct Pending {
    peer: ControlPeer,
    cancelled: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
}

impl PluginControl {
    pub(crate) fn poll(&mut self, control: &mut Control, session: &mut dyn Session) {
        self.pending.retain(|_, pending| {
            if !pending.peer.connected() {
                pending.cancelled.store(true, Ordering::Release);
                return false;
            }
            !pending.done.load(Ordering::Acquire)
        });
        for source in session.plugin_control_sources() {
            for frame in source.endpoint.take_control() {
                match frame {
                    ControlMessage::Request(peer, id, request) if peer.connected() => {
                        self.request(&source, peer, id, request, control, session);
                    }
                    ControlMessage::Cancel(peer, id) => {
                        if let Some(pending) = self.pending.get(&(peer.generation, id)) {
                            pending.cancelled.store(true, Ordering::Release);
                        }
                    }
                    ControlMessage::Request(..) => {}
                }
            }
        }
        let last = control.last_seq();
        self.subscriptions.retain(|_, (peer, since)| {
            if !peer.connected() {
                return false;
            }
            if *since < last {
                peer.event(json!({"jsonrpc":"2.0","method":"weave.events","params":{
                    "events":control.events_since(*since),"last":last,"dropped":control.dropped_since(*since),
                }}));
                *since = last;
            }
            true
        });
    }

    fn request(
        &mut self,
        source: &PluginControlSource,
        peer: ControlPeer,
        id: u64,
        request: J,
        control: &mut Control,
        session: &mut dyn Session,
    ) {
        let json_id = request["id"].clone();
        let Some(method) = request["method"].as_str().filter(|_| request["jsonrpc"] == "2.0") else {
            return peer.reply(
                id,
                failure(
                    json_id,
                    RpcError::new(RpcError::INVALID_REQUEST, "expected a weave-control JSON-RPC request"),
                ),
            );
        };
        if self.pending.contains_key(&(peer.generation, id)) {
            return;
        }
        let scope = required_scope(method);
        if !scope.is_some_and(|scope| source.scopes.contains(scope)) {
            return peer.reply(id, refusal(&source.set, json_id, method));
        }
        let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
        if matches!(method, "events.subscribe" | "events.unsubscribe") {
            let since = params["since"].as_u64().unwrap_or_else(|| control.last_seq());
            if method == "events.subscribe" {
                self.subscriptions.insert(peer.generation, (peer.clone(), since));
            } else {
                self.subscriptions.remove(&peer.generation);
            }
            peer.reply(id, success(json_id, json!({"since":since})));
            return;
        }
        if let Some((prefix, method_name)) = method.split_once('.')
            && !is_builtin_namespace(prefix)
        {
            let endpoint = if prefix == "node_dev" {
                session.namespace_handler(prefix).map(|call| {
                    let method_name = method_name.to_string();
                    Arc::new(move |_: &str, params: &J, _: &AtomicBool| call(&method_name, params))
                        as PluginRpc
                })
            } else if source.calls.iter().any(|allowed| allowed == prefix) {
                session.plugin_rpc(prefix)
            } else {
                return peer.reply(id, refusal(&source.set, json_id, method));
            };
            let Some(endpoint) = endpoint else {
                return peer.reply(
                    id,
                    failure(
                        json_id,
                        RpcError::new(RpcError::METHOD_NOT_FOUND, format!("no method {method:?}")),
                    ),
                );
            };
            self.forward(peer, id, json_id, method.to_string(), params, endpoint);
            return;
        }
        let result = control.call(session, method, &params);
        peer.reply(
            id,
            match result {
                Ok(value) => success(json_id, value),
                Err(error) => failure(json_id, error),
            },
        );
    }

    fn forward(
        &mut self,
        peer: ControlPeer,
        id: u64,
        json_id: J,
        method: String,
        params: J,
        endpoint: PluginRpc,
    ) {
        let key = (peer.generation, id);
        let done = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::new(AtomicBool::new(false));
        self.pending
            .insert(key, Pending { peer: peer.clone(), cancelled: cancelled.clone(), done: done.clone() });
        let target = peer.clone();
        forwarding_pool().spawn(move || {
            let result = endpoint(&method, &params, &cancelled);
            target.reply(
                id,
                match result {
                    Ok(value) => success(json_id, value),
                    Err(error) => failure(json_id, error),
                },
            );
            done.store(true, Ordering::Release);
        });
    }
}

fn forwarding_pool() -> &'static crate::work::WorkPool {
    static POOL: std::sync::OnceLock<crate::work::WorkPool> = std::sync::OnceLock::new();
    POOL.get_or_init(|| crate::work::WorkPool::new("weave-plugin-control", 16))
}

fn required_scope(method: &str) -> Option<&'static str> {
    let (prefix, _) = method.split_once('.')?;
    if prefix == "node_dev"
        || matches!(
            method,
            "plugins.list" | "plugins.load" | "plugins.reload" | "plugins.unload" | "document.reconcile"
        )
    {
        return Some("node_dev");
    }
    if !is_builtin_namespace(prefix) || matches!(method, "events.subscribe" | "events.unsubscribe") {
        return Some("read");
    }
    if methods::spec_of(method, true).is_some_and(|spec| spec.read_only)
        && matches!(prefix, "weave" | "graph" | "node" | "history" | "events" | "ops" | "types")
    {
        return Some("read");
    }
    match method {
        "graph.apply" | "node.add" | "node.remove" | "wire.connect" | "wire.disconnect" | "param.set"
        | "node.rename" | "node.set_state" | "node.move" | "node.resize" | "node.minimize" | "node.color"
        | "port.add" | "port.remove" | "group.create" | "group.remove" | "group.update"
        | "param.remember" | "param.drag" | "history.undo" | "history.redo" => Some("edit"),
        _ => None,
    }
}

fn refusal(set: &str, id: J, method: &str) -> J {
    failure(id, RpcError::new(RpcError::REFUSED, format!("{set} is not granted control access to {method}")))
}

fn success(id: J, result: J) -> J {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

fn failure(id: J, error: RpcError) -> J {
    json!({"jsonrpc":"2.0","id":id,"error":error.to_json()})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_answer_has_the_access_of_decision_resolve() {
        for namespace in ["silk", "otheragent"] {
            let resolve = format!("{namespace}.decision.resolve");
            let answer = format!("{namespace}.decision.answer");
            assert_eq!(required_scope(&answer), required_scope(&resolve), "{answer}");
        }
    }
}
