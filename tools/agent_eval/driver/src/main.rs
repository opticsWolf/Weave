// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! D0 harness driver: one Silk agent run over the graph toolbox against a
//! headless `weave-control` server.
//!
//! Silk's `silk-cli run` builds the runtime's native toolbox (files, search,
//! web) and never binds a `GraphSlot`, so there is no one-shot CLI path that
//! gives an agent the graph-authoring tools. This binary is the thinnest
//! driver that does: `silk_core::AgentLoop` + `silk_models::GraphEngine` +
//! `silk_tools::graph_tools` bound to a `WeaveControlClient` over a spawned
//! `weave-control` child.
//!
//! The driver records:
//! - every tool call/result event from the loop;
//! - every Weave control call (method, serialised result bytes, error), via
//!   an in-memory transport that proxies the real client;
//! - model-reported usage from the ChatClient stream (`ModelDelta::Usage`);
//! - the final graph: `graph.describe`, each `node.describe`, `graph.evaluate`
//!   and each output port's `node.request`.
//!
//! It is intentionally a measurement tool: no declarations, control methods
//! or Silk code are changed by anything here.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use futures::stream::BoxStream;
use futures::StreamExt;
use serde_json::{json, Map, Value as J};

use silk_core::engine::{CancelToken, ModelError};
use silk_core::{AgentLoop, ApprovalPolicy, RunIds, RunInput, RunOutcome, ToolBox};
use silk_models::client::{
    Capabilities, ChatClient, ChatRequest, ModelDelta, ToolSupport,
};
use silk_models::endpoint::{EndpointSpec, provider_for};
use silk_models::engine::{GraphEngine, ResolvedModel};
use silk_models::ModelRegistry;
use silk_tools::weave::{Transport, WeaveControlClient};
use silk_tools::{graph_tools, GraphBinding, GraphSlot, Whitelist};
use silk_wire::{RunId, StreamEvent};

const SYSTEM_PROMPT: &str = "You build node graphs in Weave using the provided graph tools. \
Use the tools to place nodes, configure them, wire them, evaluate the graph and read outputs. \
Only place node kinds that list_placeable_nodes returns. If the user asks for something that is \
not available in this session, say so clearly instead of inventing a node kind or pretending it \
worked. Do not write files except where the user asks. Finish with a short summary of what you \
built and the values you read.";

#[derive(Clone, Debug, Default)]
struct UsageRecord {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cached_tokens: Option<u64>,
    text_deltas: u64,
}

#[derive(Default)]
struct MeterState {
    requests: Vec<UsageRecord>,
}

#[derive(Clone, Default)]
struct Meter {
    state: Arc<Mutex<MeterState>>,
}

impl Meter {
    fn begin(&self) -> usize {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.requests.push(UsageRecord::default());
        st.requests.len() - 1
    }

    fn text(&self, idx: usize) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = st.requests.get_mut(idx) {
            r.text_deltas += 1;
        }
    }

    fn usage(
        &self,
        idx: usize,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        cached_tokens: Option<u64>,
    ) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = st.requests.get_mut(idx) {
            if let Some(n) = input_tokens {
                r.input_tokens = Some(n);
            }
            if let Some(n) = output_tokens {
                r.output_tokens = Some(n);
            }
            if let Some(n) = cached_tokens {
                r.cached_tokens = Some(n);
            }
        }
    }

    fn snapshot(&self) -> J {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let requests = st.requests.clone();
        let with_usage = requests
            .iter()
            .filter(|r| r.input_tokens.is_some() || r.output_tokens.is_some())
            .count();
        let input: u64 = requests.iter().filter_map(|r| r.input_tokens).sum();
        let output: u64 = requests.iter().filter_map(|r| r.output_tokens).sum();
        let cached: u64 = requests.iter().filter_map(|r| r.cached_tokens).sum();
        json!({
            "requests": requests.len(),
            "requests_with_usage": with_usage,
            "input_tokens": input,
            "output_tokens": output,
            "cached_tokens": cached,
            "per_request": requests.iter().map(|r| json!({
                "input_tokens": r.input_tokens,
                "output_tokens": r.output_tokens,
                "cached_tokens": r.cached_tokens,
                "text_deltas": r.text_deltas,
            })).collect::<Vec<_>>(),
        })
    }
}

/// `ChatClient` decorator that observes model-reported usage.
struct MeteredClient {
    inner: Arc<dyn ChatClient>,
    meter: Meter,
}

impl MeteredClient {
    fn new(inner: Arc<dyn ChatClient>, meter: Meter) -> Self {
        MeteredClient { inner, meter }
    }
}

#[async_trait]
impl ChatClient for MeteredClient {
    fn label(&self) -> String {
        self.inner.label()
    }

    fn base_url(&self) -> &str {
        self.inner.base_url()
    }

    fn capabilities(&self) -> &Capabilities {
        self.inner.capabilities()
    }

    fn headers(&self) -> BTreeMap<String, String> {
        self.inner.headers()
    }

    fn stream(
        &self,
        req: ChatRequest,
        cancel: CancelToken,
    ) -> BoxStream<'static, Result<ModelDelta, ModelError>> {
        let idx = self.meter.begin();
        let meter = self.meter.clone();
        self.inner
            .stream(req, cancel)
            .map(move |item| {
                if let Ok(delta) = &item {
                    match delta {
                        ModelDelta::Text(_) => meter.text(idx),
                        ModelDelta::Usage { input_tokens, output_tokens, cached_tokens } => {
                            meter.usage(idx, *input_tokens, *output_tokens, *cached_tokens);
                        }
                        _ => {}
                    }
                }
                item
            })
            .boxed()
    }

    async fn tokenize(&self, text: &str) -> Result<u32, ModelError> {
        self.inner.tokenize(text).await
    }
}

#[derive(Clone, Debug)]
struct CallRecord {
    seq: u64,
    method: String,
    bytes: usize,
    error: Option<(i64, String)>,
    params: Option<J>,
}

#[derive(Default)]
struct Recorder {
    next: u64,
    calls: Vec<CallRecord>,
}

impl Recorder {
    fn record(
        &mut self,
        method: &str,
        params: &J,
        bytes: usize,
        error: Option<(i64, String)>,
    ) {
        self.next += 1;
        let seq = self.next;
        self.calls.push(CallRecord {
            seq,
            method: method.to_string(),
            bytes,
            error: error.clone(),
            params: error.map(|_| params.clone()),
        });
    }
}

fn parse_args() -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if !arg.starts_with("--") {
            return Err(format!("unexpected argument {arg:?}"));
        }
        let key = arg.trim_start_matches("--").to_string();
        let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
        out.insert(key, value);
    }
    Ok(out)
}

fn need(args: &BTreeMap<String, String>, key: &str) -> Result<String, String> {
    args.get(key).cloned().ok_or_else(|| format!("missing --{key}"))
}

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("agent-eval-driver: {error}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), String> {
    let total_start = Instant::now();
    let args = parse_args()?;
    let weave_control = PathBuf::from(need(&args, "weave-control")?);
    let prompt = std::fs::read_to_string(need(&args, "prompt-file")?)
        .map_err(|e| format!("prompt file: {e}"))?;
    let out_path = PathBuf::from(need(&args, "out")?);
    let provider = need(&args, "provider")?;
    let model = need(&args, "model")?;
    let max_rounds: u32 =
        args.get("max-rounds").map(|s| s.parse().map_err(|_| "--max-rounds takes a number")).transpose()?
            .unwrap_or(32);
    let temperature: f64 = args
        .get("temperature")
        .map(|s| s.parse().map_err(|_| "--temperature takes a number"))
        .transpose()?
        .unwrap_or(0.2);
    let session = args.get("session").cloned().unwrap_or_else(|| "d0".to_string());

    // 1. Start headless weave-control on stdio and connect the real client.
    let setup_start = Instant::now();
    let transport = Transport::spawn(&weave_control, &[])
        .map_err(|e| format!("spawn {}: {e}", weave_control.display()))?;
    let real = WeaveControlClient::connect(transport, "d0-agent-eval")
        .map_err(|e| format!("weave.handshake: {e}"))?;
    let whitelist_names: Vec<String> = real
        .call_blocking("graph.kinds", json!({}))
        .map_err(|e| format!("graph.kinds: {e}"))?["kinds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| d["kind"].as_str().map(String::from))
        .collect();
    let whitelist = Whitelist::new(whitelist_names.clone());
    let setup_ms = setup_start.elapsed().as_millis() as u64;

    // 2. A recording proxy between the graph tools and the real client.
    let recorder = Arc::new(Mutex::new(Recorder::default()));
    let rec_for_proxy = recorder.clone();
    let real_for_proxy = real.clone();
    let proxy_transport = Transport::in_memory(move |method: &str, params: &J| {
        let result = real_for_proxy.call_blocking(method, params.clone());
        let (bytes, error) = match &result {
            Ok(value) => {
                let text = serde_json::to_string(value).unwrap_or_default();
                (text.len(), None)
            }
            Err(e) => (0, Some((e.code.unwrap_or(-32000), e.message.clone()))),
        };
        rec_for_proxy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record(method, params, bytes, error);
        result
    });
    let proxy = WeaveControlClient::connect(proxy_transport, "d0-agent-eval")
        .map_err(|e| format!("proxy handshake: {e}"))?;

    // 3. Tools: graph toolbox only, all loaded kinds whitelisted.
    let slot = GraphSlot::default();
    slot.bind(Some(GraphBinding::new(proxy.clone(), "")));
    let mut toolbox = ToolBox::new();
    for tool in graph_tools(whitelist, &slot) {
        toolbox.add(tool);
    }
    toolbox.approval = ApprovalPolicy::none();

    // 4. Model engine: Silk's model client through ModelRegistry/GraphEngine,
    //    wrapped to observe usage.
    let registry = ModelRegistry::new(Arc::new(silk_core::Secrets::from_home()));
    let mut spec = EndpointSpec::preset(provider_for(&provider).key);
    if let Some(url) = args.get("base-url") {
        spec.base_url = url.clone();
    }
    if let Some(name) = args.get("api-key-env") {
        spec.credential = name.clone();
    }
    let raw_client = registry
        .endpoint_client(&spec, &model)
        .map_err(|e| format!("model endpoint {}: {e}", spec.url()))?;
    let meter = Meter::default();
    let metered = Arc::new(MeteredClient::new(raw_client, meter.clone()));
    let mut resolved = ResolvedModel::new(metered);
    resolved.label = model.clone();
    resolved.backend = provider.clone();
    resolved.capabilities.tools = ToolSupport::Native;
    let engine = GraphEngine::new(vec![resolved])
        .with_session(format!("d0-eval-{session}"))
        .with_system(SYSTEM_PROMPT);
    let mut gen = Map::new();
    gen.insert("temperature".into(), json!(temperature));
    if spec.api == silk_models::endpoint::Api::OpenAi {
        // Ask OpenAI-compatible streams for the final usage chunk.
        gen.insert("stream_options".into(), json!({"include_usage": true}));
    }

    let lp = AgentLoop::new(Box::new(engine))
        .tools(Arc::new(toolbox))
        .max_rounds(max_rounds)
        .ids(RunIds {
            run_id: RunId::new(format!("d0-{session}")),
            agent: "d0-agent-eval".into(),
            agent_id: "d0".into(),
            worker: None,
        });

    // 5. Run and collect events.
    let run_start = Instant::now();
    let (task, mut events) = lp.spawn(RunInput { text: Some(prompt), gen });
    let mut tool_calls: Vec<J> = Vec::new();
    let mut call_index: HashMap<String, usize> = HashMap::new();
    let mut event_counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut event_errors: Vec<J> = Vec::new();
    let mut last_run_result: Option<J> = None;
    let mut last_final_result: Option<J> = None;
    let mut last_run_finished: Option<J> = None;

    while let Some(ev) = events.recv().await {
        let kind = ev.event.kind().to_string();
        *event_counts.entry(kind).or_default() += 1;
        match ev.event {
            StreamEvent::ToolCall { tool_name, tool_args, call_id } => {
                let idx = tool_calls.len();
                call_index.insert(call_id.clone(), idx);
                tool_calls.push(json!({
                    "seq": idx + 1,
                    "tool_name": tool_name,
                    "args": tool_args,
                    "call_id": call_id,
                    "result_seen": false,
                }));
            }
            StreamEvent::ToolResult { tool_name, result, call_id, error, error_message } => {
                let result_bytes = result.as_bytes().len();
                let parsed: Option<J> = serde_json::from_str(&result).ok();
                let parsed_ok = parsed.as_ref().and_then(|v| v.get("ok")).and_then(J::as_bool);
                let parsed_message = parsed
                    .as_ref()
                    .and_then(|v| v.get("message"))
                    .and_then(J::as_str)
                    .unwrap_or("")
                    .to_string();
                let refused = error || parsed_ok == Some(false);
                let preview: String = result.chars().take(600).collect();
                let idx = call_index.get(&call_id).copied().or_else(|| {
                    tool_calls.last().filter(|c| c["result_seen"].as_bool() != Some(true)).map(|_| tool_calls.len() - 1)
                });
                let entry = json!({
                    "seq": idx.map(|i| i + 1),
                    "tool_name": tool_name,
                    "args": idx.and(tool_calls.get(idx.unwrap_or(0))).and_then(|c| c.get("args")).cloned().unwrap_or(json!({})),
                    "call_id": call_id,
                    "result_seen": true,
                    "ok": !refused,
                    "refused": refused,
                    "transport_error": error,
                    "error_message": error_message,
                    "tool_message": parsed_message,
                    "result_bytes": result_bytes,
                    "result_preview": preview,
                });
                match idx {
                    Some(i) => tool_calls[i] = entry,
                    None => tool_calls.push(entry),
                }
            }
            StreamEvent::RunResult {
                text,
                tokens,
                input_tokens,
                tps,
                finish_reason,
                tool_calls: result_calls,
                tool_results: result_results,
                error,
                usage_stats,
                outcome,
            } => {
                last_run_result = Some(json!({
                    "text": text,
                    "tokens": tokens,
                    "input_tokens": input_tokens,
                    "tps": tps,
                    "finish_reason": finish_reason,
                    "tool_calls_count": result_calls.len(),
                    "tool_results_count": result_results.len(),
                    "error": error,
                    "usage_stats": usage_stats,
                    "outcome": outcome,
                }));
            }
            StreamEvent::FinalResult { text, tokens, input_tokens, tps, finish_reason, error } => {
                last_final_result = Some(json!({
                    "text": text, "tokens": tokens, "input_tokens": input_tokens,
                    "tps": tps, "finish_reason": finish_reason, "error": error,
                }));
            }
            StreamEvent::RunFinished { rounds, elapsed_s, chars, ending } => {
                last_run_finished = Some(json!({
                    "rounds": rounds, "elapsed_s": elapsed_s, "chars": chars, "ending": ending,
                }));
            }
            StreamEvent::Error { error, context, recoverable, kind } => {
                event_errors.push(json!({
                    "error": error, "context": context,
                    "recoverable": recoverable, "kind": kind,
                }));
            }
            _ => {}
        }
    }
    let joined = task.await.map_err(|e| format!("the run task failed: {e}"))?;
    let (_lp, outcome) = joined;
    let agent_ms = run_start.elapsed().as_millis() as u64;

    // 6. Final graph snapshot, using the real client (not counted as agent calls).
    let describe = real
        .call_blocking("graph.describe", json!({}))
        .unwrap_or_else(|e| json!({"error": e.message}));
    let mut nodes: Vec<J> = Vec::new();
    for node in describe["nodes"].as_array().into_iter().flatten() {
        if let Some(uid) = node["uid"].as_str() {
            if let Ok(d) = real.call_blocking("node.describe", json!({"uid": uid})) {
                nodes.push(d);
            }
        }
    }
    let evaluate = real
        .call_blocking("graph.evaluate", json!({}))
        .unwrap_or_else(|e| json!({"error": e.message}));
    let mut outputs = Map::new();
    for node in &nodes {
        let Some(uid) = node["uid"].as_str() else { continue };
        let mut ports = Map::new();
        for port in node["outputs"].as_array().into_iter().flatten() {
            let Some(name) = port["name"].as_str() else { continue };
            let result = real
                .call_blocking("node.request", json!({"uid": uid, "port": name}))
                .unwrap_or_else(|e| json!({"error": e.message}));
            ports.insert(name.to_string(), result);
        }
        outputs.insert(uid.to_string(), J::Object(ports));
    }
    let final_graph = json!({
        "describe": describe,
        "nodes": nodes,
        "evaluate": evaluate,
        "outputs": outputs,
    });

    // 7. Summaries of control calls.
    let (weave_calls, bytes_by_method, errors, invalid_param_errors, tool_refusals) = {
        let rec = recorder.lock().unwrap_or_else(|e| e.into_inner());
        let mut bytes_by = BTreeMap::<String, (u64, u64)>::new();
        let mut errors = Vec::new();
        let mut invalid = Vec::new();
        let mut calls = Vec::new();
        let mutating = [
            "node.add",
            "node.remove",
            "wire.connect",
            "wire.disconnect",
            "param.set",
            "graph.apply",
            "node.press",
            "node.trigger",
            "port.add",
            "port.remove",
        ];
        for c in &rec.calls {
            let entry = bytes_by.entry(c.method.clone()).or_insert((0, 0));
            entry.0 += 1;
            entry.1 += c.bytes as u64;
            let err_json = c.error.as_ref().map(|(code, message)| {
                json!({"code": code, "message": message, "params": c.params})
            });
            if let Some(e) = &err_json {
                errors.push(json!({"seq": c.seq, "method": c.method, "error": e}));
                if mutating.contains(&c.method.as_str()) {
                    invalid.push(json!({"seq": c.seq, "method": c.method, "error": e}));
                }
            }
            calls.push(json!({
                "seq": c.seq,
                "method": c.method,
                "bytes": c.bytes,
                "error": err_json,
            }));
        }
        let bytes_json: Map<String, J> = bytes_by
            .into_iter()
            .map(|(method, (calls, bytes))| (method, json!({"calls": calls, "bytes": bytes})))
            .collect();
        let refusals: Vec<J> = tool_calls
            .iter()
            .filter(|c| c["refused"].as_bool().unwrap_or(false))
            .map(|c| json!({
                "tool_name": c["tool_name"],
                "args": c["args"],
                "tool_message": c["tool_message"],
                "error_message": c["error_message"],
                "error": c["ok"] == false,
            }))
            .collect();
        (calls, bytes_json, errors, invalid, refusals)
    };

    let meter_json = meter.snapshot();
    let outcome_json = serde_json::to_value(&outcome).unwrap_or(J::Null);
    let final_text = match &outcome {
        RunOutcome::Final { text } => text.clone(),
        other => other.text().to_string(),
    };
    let total_ms = total_start.elapsed().as_millis() as u64;

    let result = json!({
        "model": {
            "provider": provider,
            "model": model,
            "base_url": spec.url(),
            "credential_name": spec.credential,
            "temperature": temperature,
        },
        "system_prompt": SYSTEM_PROMPT,
        "max_rounds": max_rounds,
        "whitelist_count": whitelist_names.len(),
        "outcome": outcome_json,
        "final_text": final_text,
        "wall_time": {
            "agent_ms": agent_ms,
            "setup_ms": setup_ms,
            "total_ms": total_ms,
        },
        "tokens": {
            "model_reported": meter_json,
            "run_result": last_run_result,
            "final_result": last_final_result,
            "run_finished": last_run_finished,
        },
        "tool_calls": tool_calls,
        "tool_refusals": tool_refusals,
        "weave_calls": weave_calls,
        "weave_bytes_by_method": bytes_by_method,
        "weave_errors": errors,
        "invalid_param_errors": invalid_param_errors,
        "events": {
            "counts": event_counts,
            "errors": event_errors,
        },
        "final_graph": final_graph,
    });
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    std::fs::write(&out_path, serde_json::to_string_pretty(&result).unwrap_or_default())
        .map_err(|e| format!("{}: {e}", out_path.display()))?;

    slot.bind(None);
    drop(proxy);
    drop(real);
    Ok(())
}
