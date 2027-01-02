// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

const fs = require("node:fs");
const args = process.argv.slice(2);
const kinds = ["M5Counter", "M5Second", "M5Stream", "M5Wait"];
const detached = new Set();
const calls = new Set();
let rpcCancellations = 0;
const controls = new Map();
const outgoing = new Map();
let nextControl = 1;
const events = [];
const failRelaunch = args.includes("--fail-relaunch");
const record = args.find(arg => arg.startsWith("--record="))?.slice("--record=".length);
const crashMarker = `${__filename}.crashed`;
if (failRelaunch && fs.existsSync(crashMarker)) {
    frame({op: "error", message: "fixture refused to start after crash"});
    process.exit(19);
}
let grandchild;
if (process.env.WEAVE_M5_TEST_ORPHAN_HOST) {
    const { spawn } = require("node:child_process");
    grandchild = spawn(process.execPath, ["-e", "setTimeout(() => {}, 120000)"], {stdio: "ignore", detached: true});
    grandchild.unref();
}

function frame(header) {
    const text = Buffer.from(JSON.stringify(header));
    const size = Buffer.alloc(4);
    size.writeUInt32LE(text.length);
    fs.writeSync(1, Buffer.concat([size, text, Buffer.alloc(8)]));
}

function describe(kind) {
    return {
        format: "weave-declaration-2",
        kind,
        resident: true,
        execution: "threaded",
        meta: {name: kind, class: "Test", description: "Service fixture."},
        ports: {
            inputs: [],
            outputs: [
                {name: "pid", type: "int"},
                {name: "count", type: "int"},
                {name: "arg", type: "string"},
                {name: "uid", type: "string"},
                {name: "hook_uid", type: "string"},
            ],
        },
        controls: [],
        capabilities: [],
        examples: [],
        structure: {keys: [], dynamic: false},
        state: {api: 2},
    };
}

function control(method, params, receive) {
    const id = nextControl++;
    controls.set(id, receive);
    frame({op: "control", id, request: {jsonrpc: "2.0", id, method, params}});
    return id;
}

function rpcResult(id, result) {
    frame({op: "rpc_result", id, result});
}

let hookUid = "";

function handle(request) {
    switch (request.op) {
        case "describe":
            frame({op: "declarations", declarations: args.includes("--rpc-only") ? [] : kinds.map(describe)});
            break;
        case "compute": {
            if (request.state === "crash") {
                if (failRelaunch) fs.writeFileSync(crashMarker, "");
                process.exit(17);
            }
            if (request.can_detach && request.kind === "M5Stream") {
                frame({op: "detached", instance: request.instance});
                for (let index = 0; index < 10000; index++) {
                    frame({op: "stream", instance: request.instance, port: "arg", value: {text: `Δ${index}\r\n`}});
                }
                frame({op: "pulse", instance: request.instance, port: "done"});
                frame({op: "progress", instance: request.instance, done: 1});
                frame({op: "finished", instance: request.instance, outputs: [["count", {int: 10000}]]});
                break;
            }
            if (request.can_detach && request.kind === "M5Wait") {
                detached.add(request.instance);
                frame({op: "detached", instance: request.instance});
                frame({op: "display", instance: request.instance, name: "status", value: {text: "waiting"}});
                break;
            }
            const count = Number(request.state ?? 0) + 1;
            frame({op: "set_state", state: String(count)});
            frame({op: "result", outputs: [
                ["pid", {int: process.pid}],
                ["count", {int: count}],
                ["arg", {text: grandchild ? String(grandchild.pid) : args[0]}],
                ["uid", {text: request.params["$uid"] ?? ""}],
                ["hook_uid", {text: hookUid}],
            ]});
            break;
        }
        case "bye":
            process.exit(0);
            break;
        case "on_finished":
            hookUid = request.params["$uid"] ?? "";
            frame({op: "hook_result", effects: []});
            break;
        case "cancel":
            if (detached.delete(request.instance)) {
                frame({op: "finished", instance: request.instance,
                    error: {code: "cancelled", message: "fixture received cancel"}});
            }
            break;
        case "rpc":
            if (request.method === "m5.wait") {
                calls.add(request.id);
            } else if (request.method === "craie.slow") {
                calls.add(request.id);
                setTimeout(() => {
                    if (calls.delete(request.id)) rpcResult(request.id, "wait complete");
                }, 5000).unref();
            } else if (request.method === "silk.slow") {
                const id = control("craie.slow", {}, response => {
                    outgoing.delete(request.id);
                    rpcResult(request.id, response);
                });
                outgoing.set(request.id, id);
            } else if (request.method === "m5.null-error") {
                frame({op: "rpc_result", id: request.id, result: {params: request.params, ok: true}, error: null});
            } else if (request.method === "silk.control") {
                control(request.params.method, request.params.params, response => rpcResult(request.id, response));
            } else if (request.method === "silk.events") {
                rpcResult(request.id, events);
            } else if (request.method === "silk.delta") {
                for (const instance of detached) {
                    frame({op: "stream", instance, port: "arg", value: {text: request.params.text}});
                }
                rpcResult(request.id, detached.size);
            } else if (request.method.endsWith(".decision.list")) {
                if (record) {
                    fs.appendFileSync(record, JSON.stringify({
                        method: request.method,
                        params: request.params,
                        pid: process.pid,
                    }) + "\n");
                }
                rpcResult(request.id, {decisions: []});
            } else {
                rpcResult(request.id, {params: request.params, waiting: calls.size,
                    cancellations: rpcCancellations, pid: process.pid});
            }
            break;
        case "rpc_cancel":
            if (calls.delete(request.id)) rpcCancellations++;
            if (outgoing.has(request.id)) {
                frame({op: "control_cancel", id: outgoing.get(request.id)});
                outgoing.delete(request.id);
            }
            break;
        case "control_result":
            controls.get(request.id)?.(request.response);
            controls.delete(request.id);
            break;
        case "control_event":
            events.push(...request.event.params.events);
            break;
    }
}

let buffered = Buffer.alloc(0);
process.stdin.on("data", chunk => {
    buffered = Buffer.concat([buffered, chunk]);
    while (buffered.length >= 4) {
        const header = buffered.readUInt32LE();
        if (buffered.length < 12 + header) return;
        const payload = Number(buffered.readBigUInt64LE(4 + header));
        if (buffered.length < 12 + header + payload) return;
        const request = JSON.parse(buffered.toString("utf8", 4, 4 + header));
        buffered = buffered.subarray(12 + header + payload);
        handle(request);
    }
});
if (process.env.WEAVE_M5_TEST_ORPHAN_HOST) {
    // The test isolates OS supervision from the normal EOF shutdown path.
    setInterval(() => {}, 60000);
} else {
    process.stdin.on("end", () => process.exit(0));
}
const contracts = {};
const craieRpc = args.find(arg => arg.startsWith("--craie-rpc="));
if (craieRpc) contracts["craie-rpc"] = craieRpc.slice("--craie-rpc=".length);
frame({op: "hello", revision: "weave-node 2.0", pid: process.pid, contracts});
