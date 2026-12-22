// The SDK's tests: no install, no build — `node --test tests/worker.test.mjs`.
//
// Two halves. The pure half checks the declaration builders and the wire
// codec. The other half starts examples/gain/nodes.ts as Weave would, over
// pipes, and speaks the protocol to it: hello, describe, compute, migrate,
// facts, structure, an unknown op and bye.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import {
  DECLARATION_FORMAT,
  FrameReader,
  INLINE_LIMIT,
  PayloadWriter,
  REVISION,
  declarationOf,
  defineNode,
  display,
  encodeFrame,
  float,
  integer,
  port,
  readValue,
  toggle,
} from "../src/index.ts";

const here = dirname(fileURLToPath(import.meta.url));
const example = join(here, "..", "examples", "gain", "nodes.ts");

/** A worker started as Weave starts it, with the frames it sends queued. */
function worker(file) {
  const child = spawn(process.execPath, [file], { stdio: ["pipe", "pipe", "pipe"] });
  const reader = new FrameReader();
  const queued = [];
  const waiters = [];
  let log = "";
  child.stderr.on("data", (chunk) => {
    log += chunk;
  });
  child.stdout.on("data", (chunk) => {
    for (const frame of reader.push(chunk)) {
      const waiter = waiters.shift();
      if (waiter) waiter(frame);
      else queued.push(frame);
    }
  });
  return {
    child,
    log: () => log,
    /** The next frame, or a failure that quotes the worker's log. */
    next() {
      const frame = queued.shift();
      if (frame) return Promise.resolve(frame);
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error(`no frame within 10s; log:\n${log}`)), 10_000);
        waiters.push((f) => {
          clearTimeout(timer);
          resolve(f);
        });
      });
    },
    send(header, payload) {
      child.stdin.write(encodeFrame(header, payload));
    },
    /** `bye`, then the exit status. */
    async end() {
      this.send({ op: "bye" });
      const [code] = await once(child, "exit");
      return code;
    },
  };
}

test("the worker says hello with the contract revision", async () => {
  const w = worker(example);
  const { header } = await w.next();
  assert.equal(header.op, "hello");
  assert.equal(header.revision, REVISION);
  assert.equal(header.revision, "weave-node 2.0");
  assert.equal(typeof header.pid, "number");
  assert.equal(await w.end(), 0);
});

test("service RPC and child control replies do not block the frame reader", async (t) => {
  const w = worker(join(here, "service.ts"));
  t.after(() => w.child.kill());
  assert.equal((await w.next()).header.revision, "weave-node 2.0");
  w.send({ op: "rpc", id: 1, method: "silk.wait", params: {} });
  const request = (await w.next()).header;
  assert.equal(request.op, "control");
  assert.equal(request.request.method, "craie.slow");
  w.send({ op: "rpc", id: 2, method: "silk.echo", params: { echo: true } });
  assert.deepEqual((await w.next()).header, { op: "rpc_result", id: 2, result: { echo: true } });
  w.send({ op: "rpc_cancel", id: 1 });
  assert.deepEqual((await w.next()).header, { op: "control_cancel", id: request.id });
  const cancelled = (await w.next()).header;
  assert.equal(cancelled.id, 1);
  assert.match(cancelled.error.message, /cancelled/);
  assert.equal(await w.end(), 0);
});

test("a control reply with a null error is a success", async (t) => {
  const w = worker(join(here, "service.ts"));
  t.after(() => w.child.kill());
  assert.equal((await w.next()).header.revision, "weave-node 2.0");
  w.send({ op: "rpc", id: 1, method: "silk.null_echo", params: { x: 1 } });
  const request = (await w.next()).header;
  assert.equal(request.op, "control");
  w.send({
    op: "control_result",
    id: request.id,
    response: { jsonrpc: "2.0", id: request.request.id, result: { ok: true }, error: null },
  });
  assert.deepEqual((await w.next()).header, { op: "rpc_result", id: 1, result: { ok: true } });
  assert.equal(await w.end(), 0);
});

test("control events run in arrival order on one chain", async (t) => {
  const w = worker(join(here, "service.ts"));
  t.after(() => w.child.kill());
  await w.next(); // hello
  w.send({ op: "control_event", event: { n: 1 } });
  w.send({ op: "control_event", event: { n: 2 } });
  const deadline = Date.now() + 8000;
  let seen = [];
  for (let id = 1; Date.now() < deadline; id++) {
    w.send({ op: "rpc", id, method: "events", params: {} });
    const reply = (await w.next()).header;
    assert.equal(reply.op, "rpc_result");
    assert.equal(reply.id, id);
    seen = reply.result;
    if (seen.length === 2) break;
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  assert.deepEqual(seen, [1, 2]);
  assert.equal(await w.end(), 0);
});

test("describe answers the kind's declaration", async () => {
  const w = worker(example);
  await w.next(); // hello
  w.send({ op: "describe" });
  const { header } = await w.next();
  assert.equal(header.op, "declarations");
  const [declaration] = header.declarations;
  assert.equal(declaration.format, DECLARATION_FORMAT);
  assert.equal(declaration.kind, "Gain");
  assert.equal(declaration.language, "typescript");
  assert.equal(declaration.provider, "process");
  assert.equal(declaration.source, undefined);
  assert.equal(declaration.execution, "active");
  assert.deepEqual(declaration.ports.inputs, [{ name: "x", type: "float", description: "The value to scale" }]);
  assert.deepEqual(declaration.ports.outputs, [{ name: "y", type: "float", description: "x times the gain" }]);
  assert.equal(declaration.controls[0].kind, "float");
  assert.equal(declaration.controls[0].name, "k");
  assert.equal(declaration.controls[0].default, 2);
  assert.equal(declaration.controls[1].kind, "display");
  assert.deepEqual(declaration.structure, { keys: [], dynamic: false });
  assert.deepEqual(declaration.state, { api: 2, signature: "" });
  assert.deepEqual(declaration.examples, [{ inputs: { x: 3 }, params: { k: 2 }, outputs: { y: 6 } }]);
  assert.equal(await w.end(), 0);
});

test("compute scales its input and shows it while it runs", async () => {
  const w = worker(example);
  await w.next(); // hello
  w.send({
    op: "compute",
    kind: "Gain",
    inputs: [["x", { float: 3 }]],
    params: { k: 2 },
    state: null,
  });
  const shown = await w.next();
  assert.equal(shown.header.op, "display");
  assert.equal(shown.header.name, "status");
  assert.deepEqual(shown.header.value, { text: "y = 6" });
  const { header } = await w.next();
  assert.equal(header.op, "result");
  assert.deepEqual(header.outputs, [["y", { float: 6 }]]);
  assert.equal(await w.end(), 0);
});

test("an int input and a fractional gain still cross", async () => {
  const w = worker(example);
  await w.next(); // hello
  w.send({ op: "compute", kind: "Gain", inputs: [["x", { int: 5 }]], params: { k: 0.5 }, state: null });
  await w.next(); // display
  const { header } = await w.next();
  assert.equal(header.op, "result");
  assert.deepEqual(header.outputs, [["y", { float: 2.5 }]]);
  assert.equal(await w.end(), 0);
});

test("migrate passes the state straight through", async () => {
  const w = worker(example);
  await w.next(); // hello
  w.send({ op: "migrate", kind: "Gain", from: 1, state: "{}" });
  const { header } = await w.next();
  assert.equal(header.op, "migrated");
  assert.equal(header.state, "{}");
  assert.equal(await w.end(), 0);
});

test("facts and structure answer with what the kind gives them", async () => {
  const w = worker(example);
  await w.next(); // hello
  w.send({ op: "facts", kind: "Gain", values: [["x", { float: 1 }]], state: null });
  const facts = await w.next();
  assert.equal(facts.header.op, "facts_result");
  assert.equal(facts.header.facts.x, 1);
  w.send({ op: "structure", kind: "Gain", facts: {}, state: null });
  const structure = await w.next();
  assert.equal(structure.header.op, "structure_result");
  assert.deepEqual(structure.header.structure, {});
  assert.equal(await w.end(), 0);
});

test("an op the protocol has no name for is an error, not a crash", async () => {
  const w = worker(example);
  await w.next(); // hello
  w.send({ op: "nope" });
  const { header } = await w.next();
  assert.equal(header.op, "error");
  assert.match(header.message, /unknown op nope/);
  // Still serving.
  w.send({ op: "describe" });
  assert.equal((await w.next()).header.op, "declarations");
  assert.equal(await w.end(), 0);
});

test("the declaration builders fill weave-declaration-2 in", () => {
  const def = defineNode({
    kind: "Echo",
    meta: { description: "Echoes its input." },
    inputs: [port("x", "text")],
    outputs: [port("y", "text")],
    controls: [float("k", { label: "Gain", default: 2, minimum: -1 }), integer("n", { default: 1 }), toggle("on"), display("status")],
    compute: (inputs) => ({ y: inputs.x }),
  });
  const declaration = declarationOf(def);
  assert.equal(declaration.format, "weave-declaration-2");
  assert.equal(declaration.kind, "Echo");
  assert.deepEqual(declaration.ports.inputs, [{ name: "x", type: "text" }]);
  assert.deepEqual(declaration.ports.outputs, [{ name: "y", type: "text" }]);
  assert.equal(declaration.provider, "process");
  assert.equal(declaration.meta.description, "Echoes its input.");
  assert.equal(declaration.meta.class, "Custom");
  assert.equal(declaration.meta.title, "Echo");
  assert.deepEqual(declaration.controls[0], {
    kind: "float",
    name: "k",
    label: "Gain",
    datatype: "float",
    persisted: true,
    default: 2,
    minimum: -1,
  });
  assert.equal(declaration.controls[1].kind, "int");
  assert.equal(declaration.controls[2].datatype, "bool");
  assert.equal(declaration.controls[3].role, "DISPLAY");
  assert.equal(declaration.state.api, 2);
  assert.throws(() => defineNode({ kind: "" }), /needs a kind/);
  assert.throws(() => defineNode({ kind: "Nope" }), /needs a compute/);
});

test("frames survive being split anywhere", () => {
  const payload = Buffer.from([1, 2, 3, 4, 5, 6, 7, 8]);
  const bytes = encodeFrame({ op: "result", outputs: [["y", { float: 2.5 }]] }, payload);
  const whole = new FrameReader().push(bytes);
  assert.equal(whole.length, 1);
  assert.deepEqual(whole[0].header, { op: "result", outputs: [["y", { float: 2.5 }]] });
  assert.deepEqual([...whole[0].payload], [...payload]);

  const split = new FrameReader();
  const seen = [];
  for (const byte of bytes) seen.push(...split.push(Buffer.from([byte])));
  assert.equal(seen.length, 1);
  assert.deepEqual([...seen[0].payload], [...payload]);

  // Two frames in one chunk, and a third half-arrived.
  const reader = new FrameReader();
  const first = encodeFrame({ op: "status", text: "a" });
  const second = encodeFrame({ op: "status", text: "b" });
  const frames = reader.push(Buffer.concat([first, second, first.subarray(0, 5)]));
  assert.deepEqual(
    frames.map((f) => f.header.text),
    ["a", "b"],
  );
  assert.equal(reader.push(first.subarray(5)).length, 1);
});

test("values cross the wire and come back", () => {
  const out = new PayloadWriter();
  const wire = {
    none: out.value(null),
    bool: out.value(true),
    int: out.value(3),
    float: out.value(0.5),
    nan: out.value(Number.NaN),
    inf: out.value(Number.POSITIVE_INFINITY),
    minusInf: out.value(Number.NEGATIVE_INFINITY),
    text: out.value("hello"),
    json: out.value('{"a": 1}', "json"),
  };
  const payload = out.payload();
  assert.deepEqual(wire.none, { none: null });
  assert.deepEqual(wire.bool, { bool: true });
  assert.deepEqual(wire.int, { float: 3 });
  assert.deepEqual(wire.nan, { float: "nan" });
  assert.deepEqual(wire.inf, { float: "inf" });
  assert.deepEqual(wire.minusInf, { float: "-inf" });
  assert.deepEqual(wire.text, { text: "hello" });
  assert.deepEqual(wire.json, { json: '{"a": 1}' });

  assert.equal(readValue(wire.none, payload), null);
  assert.equal(readValue(wire.bool, payload), true);
  assert.equal(readValue(wire.float, payload), 0.5);
  assert.ok(Number.isNaN(readValue(wire.nan, payload)));
  assert.equal(readValue(wire.inf, payload), Number.POSITIVE_INFINITY);
  assert.equal(readValue(wire.minusInf, payload), Number.NEGATIVE_INFINITY);
  assert.equal(readValue(wire.text, payload), "hello");
  assert.deepEqual(readValue(wire.json, payload), { a: 1 });
  assert.equal(payload.length, 0); // no arrays
});

test("a small array rides in the payload and a large one in a file", () => {
  const small = new PayloadWriter();
  const few = { dtype: "float64", shape: [3], data: new Float64Array([1, 2, 3]) };
  const smallWire = small.value(few);
  assert.equal(smallWire.array.dtype, "float64");
  assert.deepEqual(smallWire.array.shape, [3]);
  assert.equal(smallWire.array.len, 24);
  assert.equal(smallWire.array.offset, 0);
  assert.equal(small.payload().length, 24);
  const back = readValue(smallWire, small.payload());
  assert.equal(back.dtype, "float64");
  assert.deepEqual(back.shape, [3]);
  assert.deepEqual([...back.data], [1, 2, 3]);

  const big = new PayloadWriter();
  const many = new Float64Array(INLINE_LIMIT); // 32 KiB, over the limit
  const bigWire = big.value({ dtype: "float64", shape: [many.length], data: many });
  assert.equal(bigWire.array.offset, undefined);
  assert.equal(typeof bigWire.array.shm, "string");
  assert.ok(existsSync(bigWire.array.shm));
  const large = readValue(bigWire, big.payload());
  assert.equal(large.data.length, many.length);
  // The receiver unlinks what it mapped.
  assert.equal(existsSync(bigWire.array.shm), false);

  const bools = new PayloadWriter();
  const flags = bools.value({ dtype: "bool", shape: [3], data: [true, false, true] });
  assert.deepEqual([...readValue(flags, bools.payload()).data], [true, false, true]);
});
