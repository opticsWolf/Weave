/*
 * weave_node.h -- weave-node 2.0, the native library binding.
 *
 * A native library provides node kinds by exporting the 1.1 functions
 * (and the 1.3 hooks/resident functions and 2.0 declarations) with C
 * linkage. Only C types cross: pointers, lengths, numbers and the Arrow
 * C Data Interface structs. Five rules keep two builds made by different
 * compilers interoperable:
 *
 *  1. No language types cross. Values are WeaveValue; arrays are Arrow
 *     C Data Interface structs; text is UTF-8 bytes with a length.
 *  2. Memory is freed by the side that allocated it. The host frees what
 *     it passes in after the call returns; the library frees a WeaveResult
 *     in weave_node_release. An Arrow struct is released by whoever holds
 *     it last, through its own release callback (Arrow's rule): a side that
 *     keeps one moves it out (copies the struct and sets the source's
 *     release to NULL).
 *  3. Nothing unwinds out of a call. A failure is a WeaveResult with ok 0
 *     and the message in text.
 *  4. The host loads each build under a new file name and never unloads a
 *     library, so a library may keep threads and thread-locals.
 *  5. weave_node_revision names the revision the library was built
 *     against; the host binds that one or refuses the library.
 *
 * Calls may come from any host thread, one compute per thread at a time,
 * several at once.
 */
#ifndef WEAVE_NODE_H
#define WEAVE_NODE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define WEAVE_NODE_REVISION "weave-node 2.0"

#ifndef ARROW_C_DATA_INTERFACE
#define ARROW_C_DATA_INTERFACE

#define ARROW_FLAG_DICTIONARY_ORDERED 1
#define ARROW_FLAG_NULLABLE 2
#define ARROW_FLAG_MAP_KEYS_SORTED 4

struct ArrowSchema {
  const char* format;
  const char* name;
  const char* metadata;
  int64_t flags;
  int64_t n_children;
  struct ArrowSchema** children;
  struct ArrowSchema* dictionary;
  void (*release)(struct ArrowSchema*);
  void* private_data;
};

struct ArrowArray {
  int64_t length;
  int64_t null_count;
  int64_t offset;
  int64_t n_buffers;
  int64_t n_children;
  const void** buffers;
  struct ArrowArray** children;
  struct ArrowArray* dictionary;
  void (*release)(struct ArrowArray*);
  void* private_data;
};

#endif /* ARROW_C_DATA_INTERFACE */

/* UTF-8 text (or raw bytes where said), not NUL-terminated. */
typedef struct WeaveBytes {
  const uint8_t* ptr;
  size_t len;
} WeaveBytes;

/* WeaveValue.tag */
#define WEAVE_NONE 0u
#define WEAVE_BOOL 1u   /* integer: 0 or 1 */
#define WEAVE_INT 2u    /* integer */
#define WEAVE_FLOAT 3u  /* number */
#define WEAVE_TEXT 4u   /* text */
#define WEAVE_JSON 5u   /* text: a JSON document */
#define WEAVE_ARRAY 6u  /* schema and array: an array as Weave writes it to
                           Arrow (a primitive array for one dimension, the
                           arrow.fixed_shape_tensor extension for more;
                           complex numbers a trailing axis of two floats
                           tagged weave.dtype in the field metadata) */

typedef struct WeaveValue {
  uint32_t tag;
  int64_t integer;
  double number;
  WeaveBytes text;
  struct ArrowSchema schema;
  struct ArrowArray array;
} WeaveValue;

typedef struct WeaveNamed {
  WeaveBytes name;
  WeaveValue value;
} WeaveNamed;

/* What the host gives a running kernel (1.1); valid for the call only. */
typedef struct WeaveHost {
  void* ctx;
  void (*status)(void* ctx, WeaveBytes text);
  void (*progress)(void* ctx, float done);
  bool (*cancelled)(void* ctx);
  /* Replace the state the node saves (see host.wit, set-state). */
  void (*set_state)(void* ctx, WeaveBytes state);
} WeaveHost;

/* Extended host callbacks (1.3); valid for the call only. */
typedef struct WeaveHost13 {
  WeaveHost base;
  void (*display)(void* ctx, WeaveBytes name, WeaveValue* value);
  void (*progress_labeled)(void* ctx, float done, WeaveBytes message);
  void (*stream)(void* ctx, WeaveBytes port, WeaveValue* value);
  void (*pulse)(void* ctx, WeaveBytes port);
} WeaveHost13;

/* What a call returns. The library owns it until weave_node_release. */
typedef struct WeaveResult {
  /* 1: success; 0: failure, the message in text. */
  int32_t ok;
  /* compute: the outputs. The host moves the arrays out. */
  WeaveNamed* outputs;
  size_t count;
  /* declarations: a JSON list of weave-declaration-2 objects;
     migrate: the migrated state;
     facts / structure / on_action / on_finished: JSON payload;
     failure: the message. */
  WeaveBytes text;
  /* The library's own bookkeeping. */
  void* owner;
} WeaveResult;

/* The revision this library was built against: "weave-node 2.0". */
const char* weave_node_revision(void);

/* Every kind's declaration, as text. */
void weave_node_declarations(WeaveResult* out);

/* One evaluation of `kind`. `inputs` holds the node's inputs (the library
   may move their arrays out); `params` its parameters as a JSON object;
   `state` its saved state, or NULL. */
void weave_node_compute(WeaveBytes kind, WeaveNamed* inputs, size_t count, WeaveBytes params,
                        const WeaveBytes* state, const WeaveHost* host, WeaveResult* out);

/* Bring `state`, saved by `kind` under state api `from`, to the current
   api (see node.wit, migrate). */
void weave_node_migrate(WeaveBytes kind, uint32_t from, WeaveBytes state, WeaveResult* out);

/* The library's thread allowance: it sizes its pools to `threads`, and
   the host reserves that many threads of its budget while it computes.
   Called once after loading, before any compute. */
void weave_node_set_threads(uint32_t threads);

/* Free what a call returned (and release any array the host left). */
void weave_node_release(WeaveResult* result);

/* 1.3 resident evaluation with extended host callbacks. `instance` == 0
   creates a fresh ephemeral instance. */
void weave_node_compute_13(uint64_t instance, WeaveBytes kind, WeaveNamed* inputs, size_t count,
                           WeaveBytes params, const WeaveBytes* state, const WeaveHost13* host,
                           WeaveResult* out);

/* 1.3 dynamic structure facts hook: returns JSON facts in out->text. */
void weave_node_facts(WeaveBytes kind, WeaveNamed* values, size_t count,
                      const WeaveBytes* state, WeaveResult* out);

/* 1.3 dynamic structure hook: returns Structure JSON in out->text. */
void weave_node_structure(WeaveBytes kind, WeaveBytes facts_json,
                          const WeaveBytes* state, WeaveResult* out);

/* 1.3 action hook: returns {"effects": [...], "state": ...} JSON in out->text
   with any WEAVE_ARRAY payloads in out->outputs. */
void weave_node_on_action(WeaveBytes kind, uint64_t instance, WeaveBytes action,
                          WeaveBytes params, WeaveNamed* cached, size_t cached_count,
                          const WeaveBytes* state, WeaveResult* out);

/* 1.3 finished hook: returns {"effects": [...], "state": ...} JSON in out->text
   with any WEAVE_ARRAY payloads in out->outputs. */
void weave_node_on_finished(WeaveBytes kind, uint64_t instance, WeaveBytes params,
                            WeaveNamed* cached, size_t cached_count,
                            const WeaveBytes* state, WeaveResult* out);

/* 1.3 release a resident instance kept under `instance`. */
void weave_node_release_instance(uint64_t instance);

#ifdef __cplusplus
}
#endif

#endif /* WEAVE_NODE_H */
