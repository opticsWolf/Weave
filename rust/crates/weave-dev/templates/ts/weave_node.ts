// weave_node.ts -- weave-node 1.3's child-process binding, for Node.js.
//
// Written by `weave-dev scaffold ts`; the protocol is
// contracts/weave-node/1.3/process.md. A node file lists its kinds with
// `defineNode` and calls `serve(...)`. Weave starts it as `node FILE`
// (Node 23.6 or later runs .ts by stripping the types), says `describe`,
// then sends computes and hooks one at a time.
//
// Standard output is the protocol: console.log is sent to standard error
// (the log) before any node code runs. Never write to process.stdout.

import { readFileSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

export const REVISION = "weave-node 1.3";

console.log = console.error;
console.info = console.error;

/** An N-D array: row-major elements, little-endian. */
export type NdArray = {
  dtype: string;
  shape: number[];
  data: ArrayLike<number> | ArrayLike<bigint> | ArrayLike<boolean>;
};

/** A port or control value: none, bool, number, text, JSON or an array. */
export type Value = unknown;

export type Port = { name: string; datatype: string; description?: string };
export type Control = { kind: string; name?: string; [key: string]: unknown };

/** What a running compute can tell Weave. */
export interface Ctx {
  /** The node's parameters (its controls' values). */
  params: Record<string, unknown>;
  /** The state the node saved, or null. */
  state: string | null;
  /** A one-line status on the node. */
  status(text: string): void;
  /** How far it is, 0 to 1, with an optional label. */
  progress(done: number, message?: string): void;
  /** Show *value* in the display control *name* while it runs. */
  display(name: string, value: Value): void;
  /** Send a value on output *port* before the compute returns. */
  stream(port: string, value: Value): void;
  /** Fire the exec output *port*. */
  pulse(port: string): void;
  /** Replace the state the node saves. */
  setState(state: string): void;
  /** Whether Weave asked this compute to stop. */
  cancelled(): boolean;
}

/** What a hook (on_action, on_finished) can change on the node. */
export interface Ui {
  params: Record<string, unknown>;
  cached: Record<string, Value>;
  display(name: string, value: Value): void;
  set(name: string, value: Value): void;
  setEnabled(name: string, enabled: boolean): void;
  setLabel(name: string, text: string): void;
  setBusy(busy: boolean): void;
  pulse(port: string, value?: Value): void;
  /** Run the node again. */
  execute(): void;
}

export type Structure = { inputs?: Port[]; outputs?: Port[]; controls?: Control[] };

/** One node kind: its declaration and its code. */
export interface NodeDef {
  kind: string;
  meta?: { name?: string; class?: string; description?: string; [key: string]: unknown };
  inputs?: Port[];
  outputs?: Port[];
  controls?: Control[];
  /** Conformance cases: {inputs, params, outputs[, tolerance]}. */
  examples?: unknown[];
  /** The controls whose values change the node's ports (dynamic kinds). */
  structureKeys?: string[];
  stateApi?: number;
  compute(inputs: Record<string, Value>, ctx: Ctx): Record<string, Value> | Promise<Record<string, Value>>;
  facts?(values: Record<string, Value>, state: string | null): Record<string, unknown>;
  structure?(facts: Record<string, unknown>, state: string | null): Structure;
  actions?: Record<string, (ui: Ui) => void | Promise<void>>;
  onFinished?(ui: Ui): void | Promise<void>;
  migrate?(from: number, state: string): string;
}

/** A kind, with its declaration filled in (weave-declaration-1). */
export function defineNode(def: NodeDef): NodeDef {
  return def;
}

function declaration(def: NodeDef): Record<string, unknown> {
  const meta = { name: def.kind, class: "Custom", description: "", ...(def.meta ?? {}) };
  return {
    format: "weave-declaration-1",
    kind: def.kind,
    module: def.kind,
    language: "typescript",
    provider: "process",
    source: "definition",
    meta: { title: meta.name, tags: [], supersedes: [], ...meta },
    execution: "active",
    inputs: def.inputs ?? [],
    outputs: def.outputs ?? [],
    controls: def.controls ?? [],
    structure: { keys: def.structureKeys ?? [], dynamic: Boolean(def.structure) },
    capabilities: [],
    examples: def.examples ?? [],
    state: { api: def.stateApi ?? 1, signature: "" },
  };
}

// ── values ───────────────────────────────────────────────────────────────

const INLINE = 4096;

function typedFor(dtype: string, buf: ArrayBuffer): ArrayLike<number> | ArrayLike<bigint> {
  switch (dtype) {
    case "float64": case "complex128": return new Float64Array(buf);
    case "float32": case "complex64": return new Float32Array(buf);
    case "int64": return new BigInt64Array(buf);
    case "uint64": return new BigUint64Array(buf);
    case "int32": return new Int32Array(buf);
    case "uint32": return new Uint32Array(buf);
    case "int16": return new Int16Array(buf);
    case "uint16": return new Uint16Array(buf);
    case "int8": return new Int8Array(buf);
    case "uint8": case "bool": return new Uint8Array(buf);
    default: throw new Error(`unsupported array dtype ${dtype}`);
  }
}

function floatOut(x: number): unknown {
  if (Number.isFinite(x)) return x;
  return Number.isNaN(x) ? "nan" : x > 0 ? "inf" : "-inf";
}

function floatIn(x: unknown): number {
  if (x === "nan") return NaN;
  if (x === "inf") return Infinity;
  if (x === "-inf") return -Infinity;
  return Number(x);
}

/** A value from its wire form (and the frame's payload). */
function readValue(v: Record<string, unknown>, payload: Buffer): Value {
  if ("none" in v) return null;
  if ("bool" in v) return Boolean(v.bool);
  if ("int" in v) return Number(v.int);
  if ("float" in v) return floatIn(v.float);
  if ("text" in v) return String(v.text);
  if ("json" in v) return JSON.parse(String(v.json));
  if ("array" in v) {
    const a = v.array as { dtype: string; shape: number[]; offset?: number; len: number; shm?: string };
    let bytes: Buffer;
    if (a.shm) {
      bytes = readFileSync(a.shm);
      try { unlinkSync(a.shm); } catch { /* the sender's to clean */ }
    } else {
      bytes = payload.subarray(a.offset ?? 0, (a.offset ?? 0) + a.len);
    }
    const own = new ArrayBuffer(bytes.length);
    new Uint8Array(own).set(bytes);
    let data: ArrayLike<number> | ArrayLike<bigint> | ArrayLike<boolean> = typedFor(a.dtype, own);
    if (a.dtype === "bool") data = Array.from(data as Uint8Array, (b) => b !== 0);
    return { dtype: a.dtype, shape: a.shape, data } satisfies NdArray;
  }
  throw new Error(`unknown value ${JSON.stringify(v)}`);
}

function isNdArray(v: unknown): v is NdArray {
  return typeof v === "object" && v !== null && "dtype" in v && "shape" in v && "data" in v;
}

function arrayBytes(a: NdArray): Buffer {
  const d = a.data as ArrayLike<number> & { buffer?: ArrayBuffer; byteOffset?: number; byteLength?: number };
  if (d.buffer instanceof ArrayBuffer && d.byteLength !== undefined) {
    return Buffer.from(d.buffer, d.byteOffset ?? 0, d.byteLength);
  }
  if (a.dtype === "bool") return Buffer.from(Array.from(a.data as ArrayLike<boolean>, (b) => (b ? 1 : 0)));
  const plain = Array.from(a.data as ArrayLike<number>);
  const big = a.dtype === "int64" || a.dtype === "uint64";
  const typed = typedFor(a.dtype, new ArrayBuffer(plain.length * sizeOf(a.dtype))) as unknown as {
    [i: number]: number | bigint; buffer: ArrayBuffer;
  };
  plain.forEach((x, i) => { typed[i] = big ? BigInt(x) : x; });
  return Buffer.from(typed.buffer);
}

function sizeOf(dtype: string): number {
  return ({ float64: 8, complex128: 8, int64: 8, uint64: 8, float32: 4, complex64: 4, int32: 4, uint32: 4,
            int16: 2, uint16: 2 } as Record<string, number>)[dtype] ?? 1;
}

let shmCount = 0;

/** Writes values into one frame: headers here, array bytes in the payload. */
class Out {
  parts: Buffer[] = [];
  size = 0;

  value(v: Value, datatype?: string): unknown {
    if (v === null || v === undefined) return { none: null };
    if (isNdArray(v)) {
      const bytes = arrayBytes(v);
      if (bytes.length < INLINE) {
        const offset = this.size;
        this.parts.push(bytes);
        this.size += bytes.length;
        return { array: { dtype: v.dtype, shape: v.shape, offset, len: bytes.length } };
      }
      const path = join(tmpdir(), `weave-node-ts-${process.pid}-${shmCount++}.bin`);
      writeFileSync(path, bytes);
      return { array: { dtype: v.dtype, shape: v.shape, shm: path, len: bytes.length } };
    }
    switch (typeof v) {
      case "boolean": return { bool: v };
      case "bigint": return { int: Number(v) };
      case "string": return datatype === "json" ? { json: v } : { text: v };
      case "number":
        if (datatype === "int" && Number.isInteger(v)) return { int: v };
        if (datatype === "bool") return { bool: v !== 0 };
        return { float: floatOut(v) };
      default: return { json: JSON.stringify(v) };
    }
  }

  payload(): Buffer {
    return Buffer.concat(this.parts, this.size);
  }
}

// ── frames ───────────────────────────────────────────────────────────────

function send(header: Record<string, unknown>, payload: Buffer = Buffer.alloc(0)): void {
  const h = Buffer.from(JSON.stringify(header), "utf8");
  const frame = Buffer.alloc(4 + h.length + 8 + payload.length);
  frame.writeUInt32LE(h.length, 0);
  h.copy(frame, 4);
  frame.writeBigUInt64LE(BigInt(payload.length), 4 + h.length);
  payload.copy(frame, 12 + h.length);
  process.stdout.write(frame);
}

function sendOut(header: Record<string, unknown>, out: Out): void {
  send(header, out.payload());
}

type Frame = { header: Record<string, any>; payload: Buffer };

// ── serving ──────────────────────────────────────────────────────────────

/** Serve *nodes* over standard input and output until Weave says bye. */
export function serve(...nodes: NodeDef[]): void {
  const byKind = new Map(nodes.map((n) => [n.kind, n]));
  const queue: Frame[] = [];
  let pending = Buffer.alloc(0);
  let cancelled = false;
  let busy = false;

  const kindOf = (h: Record<string, any>): NodeDef => {
    const def = byKind.get(String(h.kind));
    if (!def) throw new Error(`no kind ${h.kind} here (${[...byKind.keys()].join(", ")})`);
    return def;
  };
  const named = (pairs: [string, Record<string, unknown>][] | undefined, payload: Buffer): Record<string, Value> => {
    const out: Record<string, Value> = {};
    for (const [name, v] of pairs ?? []) out[name] = readValue(v, payload);
    return out;
  };
  const datatypeOf = (def: NodeDef, port: string): string | undefined =>
    def.outputs?.find((p) => p.name === port)?.datatype;

  async function compute({ header: h, payload }: Frame): Promise<void> {
    const def = kindOf(h);
    cancelled = false;
    const ctx: Ctx = {
      params: h.params ?? {},
      state: h.state ?? null,
      status: (text) => send({ op: "status", text: String(text) }),
      progress: (done, message) => {
        const header: Record<string, unknown> = { op: "progress", done: Math.max(0, Math.min(1, done)) };
        if (message !== undefined) header.message = String(message);
        send(header);
      },
      display: (name, value) => { const o = new Out(); sendOut({ op: "display", name, value: o.value(value) }, o); },
      stream: (port, value) => {
        const o = new Out();
        sendOut({ op: "stream", port, value: o.value(value, datatypeOf(def, port)) }, o);
      },
      pulse: (port) => send({ op: "pulse", port }),
      setState: (state) => send({ op: "set_state", state: String(state) }),
      cancelled: () => cancelled,
    };
    const outputs = await def.compute(named(h.inputs, payload), ctx);
    const o = new Out();
    const pairs = Object.entries(outputs ?? {}).map(([n, v]) => [n, o.value(v, datatypeOf(def, n))]);
    sendOut({ op: "result", outputs: pairs }, o);
  }

  async function hook({ header: h, payload }: Frame, run: (def: NodeDef, ui: Ui) => void | Promise<void>): Promise<void> {
    const def = kindOf(h);
    const o = new Out();
    const effects: Record<string, unknown>[] = [];
    const params: Record<string, unknown> = { ...(h.params ?? {}) };
    const ui: Ui = {
      params,
      cached: named(h.cached, payload),
      display: (name, value) => { effects.push({ kind: "display", name, value: o.value(value) }); },
      set: (name, value) => { params[name] = value; effects.push({ kind: "set", name, value: o.value(value) }); },
      setEnabled: (name, enabled) => { effects.push({ kind: "enabled", name, enabled }); },
      setLabel: (name, text) => { effects.push({ kind: "label", name, text }); },
      setBusy: (b) => { effects.push({ kind: "busy", busy: b }); },
      pulse: (port, value) => { effects.push({ kind: "pulse", port, value: o.value(value ?? null) }); },
      execute: () => { effects.push({ kind: "execute" }); },
    };
    await run(def, ui);
    sendOut({ op: "hook_result", effects, state: h.state ?? null }, o);
  }

  async function handle(frame: Frame): Promise<void> {
    const h = frame.header;
    switch (h.op) {
      case "describe":
        return send({ op: "declarations", declarations: nodes.map(declaration) });
      case "threads":
      case "release":
        return;
      case "compute":
        return compute(frame);
      case "migrate": {
        const def = kindOf(h);
        const state = def.migrate ? def.migrate(Number(h.from), String(h.state)) : String(h.state);
        return send({ op: "migrated", state });
      }
      case "facts": {
        const def = kindOf(h);
        const values = named(h.values, frame.payload);
        return send({ op: "facts_result", facts: def.facts ? def.facts(values, h.state ?? null) : values });
      }
      case "structure": {
        const def = kindOf(h);
        return send({ op: "structure_result", structure: def.structure ? def.structure(h.facts ?? {}, h.state ?? null) : {} });
      }
      case "on_action":
        return hook(frame, async (def, ui) => {
          const run = def.actions?.[String(h.action)];
          if (!run) throw new Error(`${def.kind} has no action ${h.action}`);
          await run(ui);
        });
      case "on_finished":
        return hook(frame, async (def, ui) => { await def.onFinished?.(ui); });
      case "bye":
        process.stdout.end(() => process.exit(0));
        return;
      default:
        throw new Error(`unknown op ${h.op}`);
    }
  }

  async function pump(): Promise<void> {
    if (busy) return;
    busy = true;
    while (queue.length > 0) {
      const frame = queue.shift()!;
      try {
        await handle(frame);
      } catch (e) {
        send({ op: "error", message: e instanceof Error ? e.message : String(e) });
      }
    }
    busy = false;
  }

  process.stdin.on("data", (chunk: Buffer) => {
    pending = pending.length ? Buffer.concat([pending, chunk]) : chunk;
    for (;;) {
      if (pending.length < 4) break;
      const hlen = pending.readUInt32LE(0);
      if (pending.length < 4 + hlen + 8) break;
      const plen = Number(pending.readBigUInt64LE(4 + hlen));
      const end = 12 + hlen + plen;
      if (pending.length < end) break;
      const header = JSON.parse(pending.subarray(4, 4 + hlen).toString("utf8"));
      const payload = Buffer.from(pending.subarray(12 + hlen, end));
      pending = pending.subarray(end);
      // A cancel arrives while a compute runs: it is answered at once.
      if (header.op === "cancel") cancelled = true;
      else queue.push({ header, payload });
    }
    void pump();
  });
  process.stdin.on("end", () => process.exit(0));

  send({ op: "hello", revision: REVISION, pid: process.pid });
}
