// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

const fs = require("node:fs");
const args = process.argv.slice(2);
const kinds = ["M5Counter", "M5Second"];

function frame(header) {
    const text = Buffer.from(JSON.stringify(header));
    const size = Buffer.alloc(4);
    size.writeUInt32LE(text.length);
    fs.writeSync(1, Buffer.concat([size, text, Buffer.alloc(8)]));
}

function describe(kind) {
    return {
        format: "weave-declaration-1",
        kind,
        resident: true,
        execution: "threaded",
        meta: {name: kind, class: "Test", description: "Service fixture."},
        state: {api: 1},
        outputs: [
            {name: "pid", datatype: "int"},
            {name: "count", datatype: "int"},
            {name: "arg", datatype: "string"},
        ],
    };
}

function handle(request) {
    switch (request.op) {
        case "describe":
            frame({op: "declarations", declarations: kinds.map(describe)});
            break;
        case "compute": {
            if (request.state === "crash") process.exit(17);
            const count = Number(request.state ?? 0) + 1;
            frame({op: "set_state", state: String(count)});
            frame({op: "result", outputs: [
                ["pid", {int: process.pid}],
                ["count", {int: count}],
                ["arg", {text: args[0]}],
            ]});
            break;
        }
        case "bye":
            process.exit(0);
            break;
        case "on_finished":
            frame({op: "hook_result", effects: []});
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
process.stdin.on("end", () => process.exit(0));
frame({op: "hello", revision: "weave-node 1.4", pid: process.pid});
