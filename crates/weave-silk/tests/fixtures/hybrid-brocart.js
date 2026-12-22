// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Minimal weave-node 2.0 service fixture for the Silk + Brocart port-type
//! adoption test. Its declaration kind is argv[2]; it only needs to answer
//! `describe` and `bye`.

const fs = require("node:fs");
const kind = process.argv[2] || "brocart.knowledge_graph";

function frame(header) {
    const text = Buffer.from(JSON.stringify(header));
    const size = Buffer.alloc(4);
    size.writeUInt32LE(text.length);
    fs.writeSync(1, Buffer.concat([size, text, Buffer.alloc(8)]));
}

function describe() {
    return {
        format: "weave-declaration-2",
        kind,
        execution: "threaded",
        meta: {
            name: kind,
            class: "Brocart",
            description: "Hybrid test fixture.",
        },
        ports: {
            inputs: [],
            outputs: [{name: "knowledge", type: "okf_graph", description: ""}],
        },
        controls: [],
        capabilities: [],
        examples: [],
        structure: {keys: [], dynamic: false},
        state: {api: 2},
    };
}

function handle(request) {
    switch (request.op) {
        case "describe":
            frame({op: "declarations", declarations: [describe()]});
            break;
        case "bye":
            process.exit(0);
            break;
    }
}

let buffered = Buffer.alloc(0);
process.stdin.on("data", chunk => {
    buffered = Buffer.concat([buffered, chunk]);
    while (buffered.length >= 4) {
        const header = buffered.readUInt32LE(0);
        if (buffered.length < 12 + header) return;
        const payload = Number(buffered.readBigUInt64LE(4 + header));
        if (buffered.length < 12 + header + payload) return;
        const request = JSON.parse(buffered.toString("utf8", 4, 4 + header));
        buffered = buffered.subarray(12 + header + payload);
        handle(request);
    }
});
process.stdin.on("end", () => process.exit(0));
frame({op: "hello", revision: "weave-node 2.0", pid: process.pid, contracts: {}});
