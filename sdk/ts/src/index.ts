// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

/**
 * `@opticswolf/weave-node` — `weave-node 2.0`'s child-process binding, for
 * TypeScript and JavaScript.
 *
 * A node file lists its kinds with {@link defineNode} and calls
 * {@link serve}. Weave starts the file with `node FILE` (Node 23.6 or later
 * runs `.ts` by stripping the types), reads its `hello`, then sends computes
 * and hooks one at a time. The protocol is
 * `crates/weave-contracts/contracts/weave-node/2.0/process.md`; this module is
 * that document in TypeScript, with no dependencies beyond Node's own
 * standard library.
 *
 * ```ts
 * import { defineNode, float, port, serve } from "@opticswolf/weave-node";
 *
 * serve(defineNode({
 *   kind: "Gain",
 *   inputs: [port("x", "float", "The value to scale")],
 *   outputs: [port("y", "float", "x times the gain")],
 *   controls: [float("k", { label: "Gain", default: 2, minimum: -100, maximum: 100 })],
 *   compute: (inputs, ctx) => ({ y: Number(inputs.x ?? 0) * Number(ctx.params.k ?? 2) }),
 * }));
 * ```
 *
 * Standard output is the protocol, so this module points `console.log` at
 * standard error before any node code runs. Never write to `process.stdout`.
 */

import { readFileSync, statSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

/** The contract revision this module speaks. */
export const REVISION = "weave-node 2.0";

/** The contract revision a declaration names. */
export const DECLARATION_FORMAT = "weave-declaration-2";

// Standard output is the wire: anything a node prints is its log instead.
console.log = console.error;
console.info = console.error;

// ── values ───────────────────────────────────────────────────────────────

/**
 * An N-D array: row-major elements, little-endian, booleans one byte each,
 * complex numbers a (real, imaginary) pair of floats — Arrow's values buffer.
 */
export type NdArray = {
  dtype: Dtype;
  shape: number[];
  data: ArrayLike<number> | ArrayLike<bigint> | ArrayLike<boolean>;
};

/** The dtypes the contract carries. */
export type Dtype =
  | "bool"
  | "int8"
  | "int16"
  | "int32"
  | "int64"
  | "uint8"
  | "uint16"
  | "uint32"
  | "uint64"
  | "float32"
  | "float64"
  | "complex64"
  | "complex128";

/** A port or control value: none, bool, number, text, JSON, or an array. */
export type Value = unknown;

/** A port of the declaration. */
export type PortDecl = {
  name: string;
  type: string;
  /** Whether an input must be connected or backed by a control; absent is true. */
  required?: boolean;
  /** Where an unconnected input's value comes from (`control:<name>`). */
  fallback?: string;
  description?: string;
};

/** The control kinds the declaration contract has. */
export type ControlKind =
  | "float"
  | "int"
  | "bool"
  | "choice"
  | "text"
  | "path"
  | "markdown"
  | "code"
  | "tree"
  | "table"
  | "list"
  | "permission_tree"
  | "display"
  | "progress"
  | "action"
  | "separator"
  | "heading"
  | "dynamic"
  | "widget";

/** What a control's value does in the node. */
export type ControlRole = "BIDIRECTIONAL" | "INTERNAL" | "DISPLAY" | "ACTION";

/** One row of the control schema (`weave-declaration-2`'s `$defs/control`). */
export type ControlDecl = {
  kind: ControlKind;
  /** Absent for a layout row (a separator, a heading). */
  name?: string;
  label?: string;
  description?: string;
  role?: ControlRole;
  datatype?: string;
  /** Saved with the node and handed to compute. */
  persisted?: boolean;
  default?: Value;
  show_when?: { control: string; values: Value[] };
  minimum?: number;
  maximum?: number;
  step?: number;
  decimals?: number;
  suffix?: string;
  text?: string;
  options?: { label: string; value?: Value; doc?: string; children?: unknown[] }[];
  placeholder?: string;
  multiline?: boolean;
  mode?: "file" | "folder" | "save_file";
  filters?: string[];
  history?: number;
  debounce_ms?: number;
  muted?: boolean;
  format?: "plain" | "markdown" | "code" | "diff" | "table" | "plot";
  language?: string;
  columns?: string[];
  editable?: boolean;
  checkable?: boolean;
  on_click?: string;
  effect?: string;
  enabled?: boolean;
};

/** What a running compute can tell Weave. */
export interface Ctx {
  /** The node's parameters: its persisted controls' values. */
  params: Record<string, Value>;
  /** The state the node saved, or `null`. */
  state: string | null;
  /** A one-line status on the node. */
  status(text: string): void;
  /** How far it is, 0 to 1, with an optional label. */
  progress(done: number, message?: string): void;
  /** Show `value` in the control `name` while it runs. */
  display(name: string, value: Value): void;
  /** Send a value on output `port` before the compute returns. */
  stream(port: string, value: Value): void;
  /** Fire the exec output `port`. */
  pulse(port: string): void;
  /** Replace the state the node saves. */
  setState(state: string): void;
  /** Whether Weave asked this compute to stop. */
  cancelled(): boolean;
}

/** What a hook (`on_action`, `on_finished`) can change on the node. */
export interface Ui {
  /** The parameters, as they are when the hook runs. */
  params: Record<string, Value>;
  /** `on_action`'s payload: the value the input ports carried. */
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

/** What {@link NodeDef.structure} returns: a shape decided by a value. */
export type Structure = {
  inputs?: PortDecl[];
  outputs?: PortDecl[];
  controls?: ControlDecl[];
};

/** One node kind: its declaration and its code. */
export interface NodeDef {
  /** The node kind: the class name graph files save. */
  kind: string;
  meta?: {
    name?: string;
    title?: string;
    class?: string;
    subclass?: string;
    description?: string;
    tags?: string[];
    icon?: string;
    supersedes?: string[];
    [key: string]: unknown;
  };
  inputs?: PortDecl[];
  outputs?: PortDecl[];
  controls?: ControlDecl[];
  /** Conformance cases: `{inputs, params, outputs[, tolerance]}`. */
  examples?: Record<string, unknown>[];
  /** The inputs and controls whose values decide the node's shape. */
  structureKeys?: string[];
  /** The node's saved-state api: bump it when what it saves changes shape. */
  stateApi?: number;
  /** What it asks the host for (`fs`, `net`, `secrets`, ...). */
  capabilities?: string[];
  /** The node's instance lives on between computes (`weave-node 1.2`). */
  resident?: boolean;
  compute(
    inputs: Record<string, Value>,
    ctx: Ctx,
  ): Record<string, Value> | Promise<Record<string, Value>>;
  /** What the shape depends on, from the values that reached the node. */
  facts?(values: Record<string, Value>, state: string | null): Record<string, unknown>;
  /** The shape those facts decide. */
  structure?(facts: Record<string, unknown>, state: string | null): Structure;
  /** The node's buttons, by `on_click` name. */
  actions?: Record<string, (ui: Ui) => void | Promise<void>>;
  onFinished?(ui: Ui): void | Promise<void>;
  /** Bring state saved under `from` to `stateApi`. */
  migrate?(from: number, state: string): string;
}

/** A `weave-declaration-2` object, as Weave reads it. */
export type Declaration = {
  format: typeof DECLARATION_FORMAT;
  kind: string;
  module: string;
  language: string;
  provider: string;
  meta: Record<string, unknown>;
  execution: string;
  resident?: boolean;
  ports: { inputs: PortDecl[]; outputs: PortDecl[] };
  controls: ControlDecl[];
  structure: { keys: string[]; dynamic: boolean };
  capabilities: string[];
  examples: Record<string, unknown>[];
  state: { api: number; signature: string };
};

// ── builders ─────────────────────────────────────────────────────────────

/** A port declaration: `port("x", "float", "The value to scale")`. */
export function port(name: string, datatype: string, description?: string): PortDecl {
  const decl: PortDecl = { name, type: datatype };
  if (description !== undefined) decl.description = description;
  return decl;
}

/** The fields every numeric control takes. */
export type NumberOptions = {
  label?: string;
  description?: string;
  role?: ControlRole;
  persisted?: boolean;
  default?: number;
  minimum?: number;
  maximum?: number;
  step?: number;
  decimals?: number;
  suffix?: string;
  show_when?: { control: string; values: Value[] };
};

/** A `float` control row. */
export function float(name: string, options: NumberOptions = {}): ControlDecl {
  return numberControl("float", name, options);
}

/** An `int` control row. */
export function integer(name: string, options: NumberOptions = {}): ControlDecl {
  return numberControl("int", name, options);
}

function numberControl(kind: "float" | "int", name: string, options: NumberOptions): ControlDecl {
  const decl: ControlDecl = { kind, name, datatype: kind, persisted: true };
  if (options.default !== undefined) decl.default = options.default;
  for (const key of ["label", "description", "role", "persisted", "minimum", "maximum", "step", "decimals", "suffix", "show_when"] as const) {
    const value = options[key];
    if (value !== undefined) (decl as Record<string, unknown>)[key] = value;
  }
  return decl;
}

/** A `bool` control row: a checkbox. */
export function toggle(name: string, options: { label?: string; text?: string; default?: boolean; persisted?: boolean; role?: ControlRole } = {}): ControlDecl {
  const decl: ControlDecl = { kind: "bool", name, datatype: "bool", persisted: options.persisted ?? true };
  if (options.label !== undefined) decl.label = options.label;
  if (options.text !== undefined) decl.text = options.text;
  if (options.role !== undefined) decl.role = options.role;
  if (options.default !== undefined) decl.default = options.default;
  return decl;
}

/** A `text` control row: one line, or a box when `multiline`. */
export function text(name: string, options: { label?: string; default?: string; placeholder?: string; multiline?: boolean; persisted?: boolean; role?: ControlRole } = {}): ControlDecl {
  const decl: ControlDecl = { kind: "text", name, datatype: "text", persisted: options.persisted ?? true };
  if (options.label !== undefined) decl.label = options.label;
  if (options.default !== undefined) decl.default = options.default;
  if (options.placeholder !== undefined) decl.placeholder = options.placeholder;
  if (options.multiline !== undefined) decl.multiline = options.multiline;
  if (options.role !== undefined) decl.role = options.role;
  return decl;
}

/** A `choice` control row: one of a fixed list. */
export function choice(
  name: string,
  values: (string | number)[],
  options: { label?: string; default?: string | number; persisted?: boolean; role?: ControlRole } = {},
): ControlDecl {
  const decl: ControlDecl = {
    kind: "choice",
    name,
    datatype: "text",
    persisted: options.persisted ?? true,
    options: values.map((value) => ({ label: String(value), value })),
  };
  if (options.label !== undefined) decl.label = options.label;
  if (options.default !== undefined) decl.default = options.default;
  if (options.role !== undefined) decl.role = options.role;
  return decl;
}

/** A `display` control row: what {@link Ctx.display} writes into. */
export function display(name: string, options: { label?: string; format?: ControlDecl["format"]; language?: string } = {}): ControlDecl {
  const decl: ControlDecl = { kind: "display", name, role: "DISPLAY" };
  if (options.label !== undefined) decl.label = options.label;
  if (options.format !== undefined) decl.format = options.format;
  if (options.language !== undefined) decl.language = options.language;
  return decl;
}

/** An `action` control row: a button that calls the node's action `on_click`. */
export function button(name: string, options: { label?: string; on_click?: string; enabled?: boolean } = {}): ControlDecl {
  const decl: ControlDecl = { kind: "action", name, role: "ACTION", on_click: options.on_click ?? name };
  if (options.label !== undefined) decl.label = options.label;
  if (options.enabled !== undefined) decl.enabled = options.enabled;
  return decl;
}

/** A `separator` layout row. */
export function separator(label?: string): ControlDecl {
  const decl: ControlDecl = { kind: "separator" };
  if (label !== undefined) decl.label = label;
  return decl;
}

/**
 * A kind, with the defaults its declaration fills in. The argument is a
 * {@link NodeDef} and so is the result; `defineNode` exists to check it where
 * it is written.
 */
export function defineNode(def: NodeDef): NodeDef {
  if (!def || typeof def.kind !== "string" || def.kind.length === 0) {
    throw new Error("defineNode: a node kind needs a kind");
  }
  if (typeof def.compute !== "function") {
    throw new Error(`defineNode: ${def.kind} needs a compute`);
  }
  return def;
}

/** The `weave-declaration-2` object Weave reads for `def`. */
export function declarationOf(def: NodeDef, options: { provider?: string; language?: string } = {}): Declaration {
  const meta = { name: def.kind, class: "Custom", description: "", ...(def.meta ?? {}) };
  const decl: Declaration = {
    format: DECLARATION_FORMAT,
    kind: def.kind,
    module: def.kind,
    language: options.language ?? "typescript",
    provider: options.provider ?? "process",
    meta: { tags: [], supersedes: [], ...meta, title: meta.title ?? meta.name },
    execution: "active",
    ports: { inputs: def.inputs ?? [], outputs: def.outputs ?? [] },
    controls: def.controls ?? [],
    structure: { keys: def.structureKeys ?? [], dynamic: Boolean(def.structure) },
    capabilities: def.capabilities ?? [],
    examples: def.examples ?? [],
    state: { api: def.stateApi ?? 2, signature: "" },
  };
  if (def.resident) decl.resident = true;
  return decl;
}

// ── the wire's values ────────────────────────────────────────────────────

/** Arrays at least this many bytes travel in a shared-memory file. */
export const INLINE_LIMIT = 4096;

const BYTES: Record<string, number> = {
  float64: 8,
  complex128: 8,
  int64: 8,
  uint64: 8,
  float32: 4,
  complex64: 4,
  int32: 4,
  uint32: 4,
  int16: 2,
  uint16: 2,
};

/** How many bytes one element of `dtype` takes. */
export function sizeOf(dtype: string): number {
  return BYTES[dtype] ?? 1;
}

/** `dtype`'s elements, over `buffer`. */
function typedFor(dtype: string, buffer: ArrayBuffer): ArrayLike<number> | ArrayLike<bigint> {
  switch (dtype) {
    case "float64":
    case "complex128":
      return new Float64Array(buffer);
    case "float32":
    case "complex64":
      return new Float32Array(buffer);
    case "int64":
      return new BigInt64Array(buffer);
    case "uint64":
      return new BigUint64Array(buffer);
    case "int32":
      return new Int32Array(buffer);
    case "uint32":
      return new Uint32Array(buffer);
    case "int16":
      return new Int16Array(buffer);
    case "uint16":
      return new Uint16Array(buffer);
    case "int8":
      return new Int8Array(buffer);
    case "uint8":
    case "bool":
      return new Uint8Array(buffer);
    default:
      throw new Error(`unsupported array dtype ${dtype}`);
  }
}

/** A float on the wire: a number, or one of the three spellings of a non-finite one. */
function floatOut(x: number): number | string {
  if (Number.isFinite(x)) return x;
  return Number.isNaN(x) ? "nan" : x > 0 ? "inf" : "-inf";
}

function floatIn(x: unknown): number {
  if (x === "nan") return NaN;
  if (x === "inf") return Infinity;
  if (x === "-inf") return -Infinity;
  return Number(x);
}

/** Whether `v` is an {@link NdArray} rather than a plain object. */
export function isNdArray(v: Value): v is NdArray {
  return typeof v === "object" && v !== null && "dtype" in v && "shape" in v && "data" in v;
}

/** Where a sender writes the shared-memory files it hands over. */
export function shmDir(): string {
  try {
    // /dev/shm where it exists — the contract's first choice.
    if (statSync("/dev/shm").isDirectory()) return "/dev/shm";
  } catch {
    // Not Linux: the temporary directory instead.
  }
  return tmpdir();
}

/** An array's elements, as the bytes of its values buffer. */
function arrayBytes(array: NdArray): Buffer {
  const data = array.data as ArrayLike<number> & { buffer?: ArrayBuffer; byteOffset?: number; byteLength?: number };
  if (data.buffer instanceof ArrayBuffer && data.byteLength !== undefined) {
    return Buffer.from(data.buffer, data.byteOffset ?? 0, data.byteLength);
  }
  if (array.dtype === "bool") {
    return Buffer.from(Array.from(array.data as ArrayLike<boolean>, (b) => (b ? 1 : 0)));
  }
  const plain = Array.from(array.data as ArrayLike<number>);
  const wide = array.dtype === "int64" || array.dtype === "uint64";
  const typed = typedFor(array.dtype, new ArrayBuffer(plain.length * sizeOf(array.dtype))) as unknown as {
    [i: number]: number | bigint;
    buffer: ArrayBuffer;
  };
  plain.forEach((x, i) => {
    typed[i] = wide ? BigInt(x) : x;
  });
  return Buffer.from(typed.buffer);
}

/** A frame's payload, as header writers append to it. */
export class PayloadWriter {
  private readonly parts: Buffer[] = [];
  private size = 0;
  private count = 0;

  /**
   * `value`'s one-key wire form. Array elements are appended to this payload,
   * or written to a shared-memory file when they are large.
   */
  value(value: Value, datatype?: string): Record<string, unknown> {
    if (value === null || value === undefined) return { none: null };
    if (isNdArray(value)) {
      const bytes = arrayBytes(value);
      if (bytes.length < INLINE_LIMIT) {
        const offset = this.size;
        this.parts.push(bytes);
        this.size += bytes.length;
        return { array: { dtype: value.dtype, shape: value.shape, offset, len: bytes.length } };
      }
      const path = join(shmDir(), `weave-node-ts-${process.pid}-${this.count++}-${Math.random().toString(16).slice(2)}.bin`);
      writeFileSync(path, bytes);
      return { array: { dtype: value.dtype, shape: value.shape, shm: path, len: bytes.length } };
    }
    switch (typeof value) {
      case "boolean":
        return { bool: value };
      case "bigint":
        return { int: Number(value) };
      case "string":
        return datatype === "json" ? { json: value } : { text: value };
      case "number":
        if (datatype === "int" && Number.isInteger(value)) return { int: value };
        if (datatype === "bool") return { bool: value !== 0 };
        return { float: floatOut(value) };
      default:
        return { json: JSON.stringify(value) };
    }
  }

  /** The bytes {@link PayloadWriter.value} set aside, in order. */
  payload(): Buffer {
    return Buffer.concat(this.parts, this.size);
  }
}

/**
 * The value a one-key wire form names, its array elements taken from
 * `payload` or from the shared-memory file it points at (which this reads and
 * unlinks, as the contract asks the receiver to).
 */
export function readValue(v: Record<string, unknown>, payload: Buffer): Value {
  if ("none" in v) return null;
  if ("bool" in v) return Boolean(v.bool);
  if ("int" in v) return Number(v.int);
  if ("float" in v) return floatIn(v.float);
  if ("text" in v) return String(v.text);
  if ("json" in v) return JSON.parse(String(v.json));
  if (!("array" in v)) throw new Error(`unknown value ${JSON.stringify(v)}`);
  const array = v.array as {
    dtype: Dtype;
    shape: number[];
    offset?: number;
    len: number;
    shm?: string;
  };
  let bytes: Buffer;
  if (array.shm) {
    bytes = readFileSync(array.shm);
    try {
      unlinkSync(array.shm);
    } catch {
      // The sender's to clean up, if it survives us.
    }
  } else {
    const offset = array.offset ?? 0;
    bytes = payload.subarray(offset, offset + array.len);
  }
  // A view into the frame would be freed under a kernel that keeps it.
  const own = new ArrayBuffer(bytes.length);
  new Uint8Array(own).set(bytes);
  let data: ArrayLike<number> | ArrayLike<bigint> | ArrayLike<boolean> = typedFor(array.dtype, own);
  if (array.dtype === "bool") data = Array.from(data as Uint8Array, (b) => b !== 0);
  return { dtype: array.dtype, shape: array.shape, data } satisfies NdArray;
}

// ── frames ───────────────────────────────────────────────────────────────

/** One message: a header and the payload its array values point into. */
export type Frame = {
  header: Record<string, any>;
  payload: Buffer;
};

/** One message as bytes: `u32` header length, header, `u64` payload length, payload. */
export function encodeFrame(header: Record<string, unknown>, payload: Buffer = Buffer.alloc(0)): Buffer {
  const head = Buffer.from(JSON.stringify(header), "utf8");
  const frame = Buffer.alloc(4 + head.length + 8 + payload.length);
  frame.writeUInt32LE(head.length, 0);
  head.copy(frame, 4);
  frame.writeBigUInt64LE(BigInt(payload.length), 4 + head.length);
  payload.copy(frame, 12 + head.length);
  return frame;
}

/** The frame reader: whole frames out of whatever chunks arrive. */
export class FrameReader {
  private pending: Buffer = Buffer.alloc(0);

  /** The frames `chunk` completed: none (`[]`) until one is wholly here. */
  push(chunk: Buffer): Frame[] {
    this.pending = this.pending.length > 0 ? Buffer.concat([this.pending, chunk]) : chunk;
    const frames: Frame[] = [];
    for (;;) {
      if (this.pending.length < 12) break;
      const headerLength = this.pending.readUInt32LE(0);
      if (this.pending.length < 4 + headerLength + 8) break;
      const payloadLength = Number(this.pending.readBigUInt64LE(4 + headerLength));
      const end = 12 + headerLength + payloadLength;
      if (this.pending.length < end) break;
      const header = JSON.parse(this.pending.subarray(4, 4 + headerLength).toString("utf8"));
      const payload = Buffer.from(this.pending.subarray(12 + headerLength, end));
      this.pending = this.pending.subarray(end);
      frames.push({ header, payload });
    }
    return frames;
  }
}

// ── serving ──────────────────────────────────────────────────────────────

function send(header: Record<string, unknown>, payload: Buffer = Buffer.alloc(0)): void {
  process.stdout.write(encodeFrame(header, payload));
}

function sendWith(header: Record<string, unknown>, out: PayloadWriter): void {
  send(header, out.payload());
}

/** A failed hook or compute's reply: the host turns it into a finding. */
function sendError(e: unknown): void {
  send({ op: "error", message: e instanceof Error ? e.message : String(e) });
}

/**
 * Serve `nodes` over standard input and output until Weave says `bye`.
 *
 * One message is handled at a time, in the order it arrives; a `cancel` is
 * noticed as it arrives, even while a compute runs, so `ctx.cancelled()` can
 * honour it. The kinds' `resident` instances are not kept: every compute
 * starts from the state the host sends, which is what a pure function node
 * wants. A kind that needs an instance belongs in the Rust SDK.
 */
export function serve(...nodes: NodeDef[]): void {
  serveNodes(nodes);
}

export interface ServiceOptions {
  contracts?: Record<string, string>;
  rpc(method: string, params: unknown, signal: AbortSignal,
      control: (method: string, params: unknown) => Promise<unknown>): unknown | Promise<unknown>;
  event?(value: unknown): void | Promise<void>;
}

export function serveService(nodes: NodeDef[], options: ServiceOptions): void {
  serveNodes(nodes, options);
}

function serveNodes(nodes: NodeDef[], service?: ServiceOptions): void {
  const byKind = new Map<string, NodeDef>(nodes.map((node) => [node.kind, node]));
  const queue: Frame[] = [];
  const reader = new FrameReader();
  const pendingRpcs = new Map<number, AbortController>();
  const rpcQueue: { header: Record<string, any>; abort: AbortController }[] = [];
  let rpcActive = 0;
  const RPC_LIMIT = 8;
  let eventTail: Promise<void> = Promise.resolve();
  const pendingControl = new Map<number, (response: Record<string, any>) => void>();
  let nextControl = 0;
  let cancelled = false;
  let busy = false;

  const kindOf = (header: Record<string, any>): NodeDef => {
    const def = byKind.get(String(header.kind));
    if (!def) throw new Error(`no kind ${header.kind} here (${[...byKind.keys()].join(", ")})`);
    return def;
  };

  const named = (pairs: [string, Record<string, unknown>][] | undefined, payload: Buffer): Record<string, Value> => {
    const values: Record<string, Value> = {};
    for (const [name, value] of pairs ?? []) values[name] = readValue(value, payload);
    return values;
  };

  const datatypeOf = (def: NodeDef, portName: string): string | undefined =>
    def.outputs?.find((p) => p.name === portName)?.type;

  async function compute(frame: Frame): Promise<void> {
    const header = frame.header;
    const def = kindOf(header);
    cancelled = false;
    const ctx: Ctx = {
      params: header.params ?? {},
      state: header.state ?? null,
      status: (line) => send({ op: "status", text: String(line) }),
      progress: (done, message) => {
        const out: Record<string, unknown> = { op: "progress", done: Math.max(0, Math.min(1, Number(done))) };
        if (message !== undefined) out.message = String(message);
        send(out);
      },
      display: (name, value) => {
        const out = new PayloadWriter();
        sendWith({ op: "display", name, value: out.value(value) }, out);
      },
      stream: (portName, value) => {
        const out = new PayloadWriter();
        sendWith({ op: "stream", port: portName, value: out.value(value, datatypeOf(def, portName)) }, out);
      },
      pulse: (portName) => send({ op: "pulse", port: portName }),
      setState: (state) => send({ op: "set_state", state: String(state) }),
      cancelled: () => cancelled,
    };
    const outputs = await def.compute(named(header.inputs, frame.payload), ctx);
    const out = new PayloadWriter();
    const pairs = Object.entries(outputs ?? {}).map(([name, value]) => [name, out.value(value, datatypeOf(def, name))]);
    sendWith({ op: "result", outputs: pairs }, out);
  }

  async function hook(frame: Frame, run: (def: NodeDef, ui: Ui) => void | Promise<void>): Promise<void> {
    const header = frame.header;
    const def = kindOf(header);
    const out = new PayloadWriter();
    const effects: Record<string, unknown>[] = [];
    const params: Record<string, Value> = { ...(header.params ?? {}) };
    const ui: Ui = {
      params,
      cached: named(header.cached, frame.payload),
      display: (name, value) => {
        effects.push({ kind: "display", name, value: out.value(value) });
      },
      set: (name, value) => {
        params[name] = value;
        effects.push({ kind: "set", name, value: out.value(value) });
      },
      setEnabled: (name, enabled) => {
        effects.push({ kind: "enabled", name, enabled });
      },
      setLabel: (name, text) => {
        effects.push({ kind: "label", name, text });
      },
      setBusy: (b) => {
        effects.push({ kind: "busy", busy: b });
      },
      pulse: (portName, value) => {
        effects.push({ kind: "pulse", port: portName, value: out.value(value ?? null) });
      },
      execute: () => {
        effects.push({ kind: "execute" });
      },
    };
    await run(def, ui);
    sendWith({ op: "hook_result", effects, state: header.state ?? null }, out);
  }

  async function handle(frame: Frame): Promise<void> {
    const header = frame.header;
    switch (header.op) {
      case "describe":
        return send({ op: "declarations", declarations: nodes.map((def) => declarationOf(def)) });
      case "threads":
      case "release":
        // No pool to size; no instance kept.
        return;
      case "compute":
        return compute(frame);
      case "migrate": {
        const def = kindOf(header);
        const state = def.migrate ? def.migrate(Number(header.from), String(header.state)) : String(header.state);
        return send({ op: "migrated", state });
      }
      case "facts": {
        const def = kindOf(header);
        const values = named(header.values, frame.payload);
        return send({ op: "facts_result", facts: def.facts ? def.facts(values, header.state ?? null) : values });
      }
      case "structure": {
        const def = kindOf(header);
        const structure = def.structure ? def.structure(header.facts ?? {}, header.state ?? null) : {};
        return send({ op: "structure_result", structure });
      }
      case "on_action":
        return hook(frame, async (def, ui) => {
          const action = def.actions?.[String(header.action)];
          if (!action) throw new Error(`${def.kind} has no action ${header.action}`);
          await action(ui);
        });
      case "on_finished":
        return hook(frame, async (def, ui) => {
          await def.onFinished?.(ui);
        });
      case "bye":
        process.stdout.end(() => process.exit(0));
        return;
      default:
        throw new Error(`unknown op ${header.op}`);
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
        sendError(e);
      }
    }
    busy = false;
  }

  async function rpc(header: Record<string, any>, abort: AbortController): Promise<void> {
    if (!service) return;
    const id = header.id;
    try {
      const result = await service.rpc(String(header.method), header.params, abort.signal,
        (method, params) => control(method, params, abort.signal));
      send({ op: "rpc_result", id, result: result ?? null });
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      send({ op: "rpc_result", id, error: { code: -32603, message } });
    } finally {
      pendingRpcs.delete(id);
    }
  }

  function pumpRpc(): void {
    while (rpcActive < RPC_LIMIT && rpcQueue.length > 0) {
      const job = rpcQueue.shift()!;
      rpcActive++;
      void rpc(job.header, job.abort).finally(() => {
        rpcActive--;
        pumpRpc();
      });
    }
  }

  function enqueueRpc(header: Record<string, any>): void {
    if (!service || !Number.isSafeInteger(header.id) || pendingRpcs.has(header.id)) return;
    const abort = new AbortController();
    pendingRpcs.set(header.id, abort);
    rpcQueue.push({ header, abort });
    pumpRpc();
  }

  function control(method: string, params: unknown, signal: AbortSignal): Promise<unknown> {
    return new Promise((resolve, reject) => {
      if (signal.aborted) {
        reject(new Error("plugin control call cancelled"));
        return;
      }
      const id = ++nextControl;
      const finish = () => {
        pendingControl.delete(id);
        clearTimeout(timer);
        signal.removeEventListener("abort", cancel);
      };
      const cancel = () => {
        finish();
        send({ op: "control_cancel", id });
        reject(new Error("plugin control call cancelled or timed out"));
      };
      const timer = setTimeout(cancel, 30000);
      signal.addEventListener("abort", cancel, { once: true });
      pendingControl.set(id, response => {
        finish();
        if (response.error) reject(new Error(response.error.message));
        else resolve(response.result);
      });
      send({ op: "control", id, request: { jsonrpc: "2.0", id, method, params } });
    });
  }

  process.stdin.on("data", (chunk: Buffer) => {
    for (const frame of reader.push(chunk)) {
      // A cancel arrives while a compute runs: it is noticed at once.
      if (frame.header.op === "cancel") cancelled = true;
      else if (frame.header.op === "rpc" && service) enqueueRpc(frame.header);
      else if (frame.header.op === "rpc_cancel" && service) pendingRpcs.get(frame.header.id)?.abort();
      else if (frame.header.op === "control_result" && service) pendingControl.get(frame.header.id)?.(frame.header.response);
      else if (frame.header.op === "control_event" && service?.event) {
        const handler = service.event;
        const value = frame.header.event;
        eventTail = eventTail.then(async () => {
          try {
            await handler(value);
          } catch (error) {
            console.error(error);
          }
        });
      }
      else queue.push(frame);
    }
    void pump();
  });
  process.stdin.on("end", () => process.exit(0));

  send({ op: "hello", revision: REVISION, pid: process.pid,
    contracts: service?.contracts });
}
