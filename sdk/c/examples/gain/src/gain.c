/*
 * Gain: one node kind as a native library (weave-node 1.3, weave_node.h).
 *
 * Weave loads the shared library this file builds and calls the
 * weave_node_* functions from its own threads. The declaration below is what
 * the palette and the node form read; compute_gain is the kernel.
 *
 * Build it with CMake (see CMakeLists.txt and ../../README.md), or by hand
 * from the set's folder:
 *
 *   cc -shared -fPIC -I ../../include src/gain.c -o bin/weave-gain     # Linux
 *   clang -shared -I ../../include src/gain.c -o bin/weave-gain        # macOS
 *   cl /nologo /LD /I ..\..\include src\gain.c /Fe:bin\weave-gain      # Windows
 *
 * Standard output belongs to Weave's control API when it serves over stdio:
 * log to stderr, and show text on the node with host->status (WL541).
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "weave_node.h"

/* On Windows a library exports nothing unless it says so: weave-dev passes
   /EXPORT for each weave_node_* function, and this example marks them
   __declspec(dllexport) so a plain cl /LD build works too. Elsewhere the
   build hides everything but the marked symbols (-fvisibility=hidden). */
#if defined(_WIN32)
#define WEAVE_EXPORT __declspec(dllexport)
#else
#define WEAVE_EXPORT __attribute__((visibility("default")))
#endif

#define KIND "Gain"

/* The kind's declaration: weave-declaration-1, the same JSON the Python and
   Rust SDKs emit. `execution` is active, so Weave pulls it when an output is
   wanted; `caps` are what the set's manifest grants, not this string. */
static const char DECLARATIONS[] =
    "[{"
    "\"format\": \"weave-declaration-1\","
    "\"kind\": \"" KIND "\","
    "\"module\": \"" KIND "\","
    "\"language\": \"c\","
    "\"provider\": \"native\","
    "\"source\": \"definition\","
    "\"meta\": {"
    "\"name\": \"" KIND "\","
    "\"title\": \"" KIND "\","
    "\"class\": \"Custom\","
    "\"description\": \"Multiplies its input by a gain.\","
    "\"tags\": [],"
    "\"supersedes\": []"
    "},"
    "\"execution\": \"active\","
    "\"inputs\": ["
    "{\"name\": \"x\", \"datatype\": \"float\", \"description\": \"The value to scale\"}"
    "],"
    "\"outputs\": ["
    "{\"name\": \"y\", \"datatype\": \"float\", \"description\": \"x times the gain\"}"
    "],"
    "\"controls\": [{"
    "\"kind\": \"float\", \"name\": \"k\", \"label\": \"Gain\", \"role\": \"INTERNAL\","
    " \"datatype\": \"float\", \"persisted\": true, \"default\": 2.0,"
    " \"minimum\": -100.0, \"maximum\": 100.0, \"step\": 0.5, \"decimals\": 3"
    "}],"
    "\"structure\": {\"keys\": [], \"dynamic\": false},"
    "\"capabilities\": [],"
    "\"examples\": ["
    "{\"inputs\": {\"x\": 3.0}, \"params\": {\"k\": 2.0}, \"outputs\": {\"y\": 6.0}}"
    "],"
    "\"state\": {\"api\": 1, \"signature\": \"\"}"
    "}]";

/* A hook that changes nothing: the shape action and finish hooks return. */
static const char NO_EFFECTS[] = "{\"effects\": [], \"state\": null}";

/* ── helpers ────────────────────────────────────────────────────────── */

static WeaveBytes text_of(const char *s) {
    WeaveBytes b;
    b.ptr = (const uint8_t *)s;
    b.len = strlen(s);
    return b;
}

static int same(WeaveBytes a, const char *b) {
    size_t n = strlen(b);
    return a.len == n && memcmp(a.ptr, b, n) == 0;
}

static void ok_text(WeaveResult *out, const char *text) {
    memset(out, 0, sizeof *out);
    out->ok = 1;
    out->text = text_of(text);
}

/* A failure whose message the library owns: weave_node_release frees it
   through `owner`. */
static void fail(WeaveResult *out, const char *message) {
    size_t n = strlen(message);
    char *copy = (char *)malloc(n + 1);
    memset(out, 0, sizeof *out);
    if (copy) {
        memcpy(copy, message, n + 1);
        out->text.ptr = (const uint8_t *)copy;
        out->text.len = n;
        out->owner = copy;
    }
    out->ok = 0;
}

/* A number input: a float or an int. */
static int number_in(const WeaveNamed *inputs, size_t count, const char *name, double *value) {
    size_t i;
    for (i = 0; i < count; i++) {
        if (!same(inputs[i].name, name)) {
            continue;
        }
        if (inputs[i].value.tag == WEAVE_FLOAT) {
            *value = inputs[i].value.number;
            return 1;
        }
        if (inputs[i].value.tag == WEAVE_INT) {
            *value = (double)inputs[i].value.integer;
            return 1;
        }
        return 0;
    }
    return 0;
}

/* The number under "name" in the params JSON object, else *fallback*. The
   params arrive as JSON text; a node with more than a couple of controls
   should link a JSON parser instead of scanning it like this. */
static double number_param(WeaveBytes params, const char *name, double fallback) {
    char key[128];
    char buf[512];
    const char *at;
    char *end = NULL;
    double v;
    size_t n = params.len < sizeof buf - 1 ? params.len : sizeof buf - 1;
    if (params.len > 0) {
        memcpy(buf, params.ptr, n);
    }
    buf[n] = 0;
    snprintf(key, sizeof key, "\"%s\"", name);
    at = strstr(buf, key);
    if (!at) {
        return fallback;
    }
    at = strchr(at + strlen(key), ':');
    if (!at) {
        return fallback;
    }
    v = strtod(at + 1, &end);
    return end == at + 1 ? fallback : v;
}

/* ── the kernel ─────────────────────────────────────────────────────── */

/* y = x * k. Every input is a WeaveValue; the outputs are WeaveNamed values
   the library allocates and weave_node_release frees. */
static void compute_gain(const WeaveNamed *inputs, size_t count, WeaveBytes params, const WeaveHost *host,
                         WeaveResult *out) {
    double x = 0.0;
    double k;
    WeaveNamed *outputs;
    if (!number_in(inputs, count, "x", &x)) {
        fail(out, "x: a number is needed");
        return;
    }
    k = number_param(params, "k", 2.0);
    outputs = (WeaveNamed *)calloc(1, sizeof(WeaveNamed));
    if (!outputs) {
        fail(out, "out of memory");
        return;
    }
    outputs[0].name = text_of("y");
    outputs[0].value.tag = WEAVE_FLOAT;
    outputs[0].value.number = x * k;
    memset(out, 0, sizeof *out);
    out->ok = 1;
    out->outputs = outputs;
    out->count = 1;
    out->owner = outputs;
    /* A one-line status on the node: the callbacks are valid for this call
       only, and may be NULL. */
    if (host && host->status) {
        char line[64];
        snprintf(line, sizeof line, "y = %g", x * k);
        host->status(host->ctx, text_of(line));
    }
}

/* ── weave_node.h ───────────────────────────────────────────────────── */

WEAVE_EXPORT const char *weave_node_revision(void) { return WEAVE_NODE_REVISION; }

WEAVE_EXPORT void weave_node_declarations(WeaveResult *out) { ok_text(out, DECLARATIONS); }

WEAVE_EXPORT void weave_node_set_threads(uint32_t threads) { (void)threads; }

WEAVE_EXPORT void weave_node_compute(WeaveBytes kind, WeaveNamed *inputs, size_t count, WeaveBytes params,
                                     const WeaveBytes *state, const WeaveHost *host, WeaveResult *out) {
    (void)state;
    if (!same(kind, KIND)) {
        fail(out, "no such kind in this library");
        return;
    }
    compute_gain(inputs, count, params, host, out);
}

/* 1.3's resident entry point. This kind keeps no instance, so it is the
   1.1 call with the 1.3 host callbacks. */
WEAVE_EXPORT void weave_node_compute_13(uint64_t instance, WeaveBytes kind, WeaveNamed *inputs, size_t count,
                                        WeaveBytes params, const WeaveBytes *state, const WeaveHost13 *host,
                                        WeaveResult *out) {
    (void)instance;
    weave_node_compute(kind, inputs, count, params, state, host ? &host->base : NULL, out);
}

/* State api 1 is the only one: a graph saved by a version with another has
   nothing to bring forward. */
WEAVE_EXPORT void weave_node_migrate(WeaveBytes kind, uint32_t from, WeaveBytes state, WeaveResult *out) {
    (void)kind;
    (void)from;
    (void)state;
    fail(out, "state api 1 is the only one");
}

/* The kind's shape does not depend on values. */
WEAVE_EXPORT void weave_node_facts(WeaveBytes kind, WeaveNamed *values, size_t count, const WeaveBytes *state,
                                   WeaveResult *out) {
    (void)kind;
    (void)values;
    (void)count;
    (void)state;
    ok_text(out, "{}");
}

WEAVE_EXPORT void weave_node_structure(WeaveBytes kind, WeaveBytes facts_json, const WeaveBytes *state,
                                       WeaveResult *out) {
    (void)kind;
    (void)facts_json;
    (void)state;
    ok_text(out, "{}");
}

WEAVE_EXPORT void weave_node_on_action(WeaveBytes kind, uint64_t instance, WeaveBytes action, WeaveBytes params,
                                       WeaveNamed *cached, size_t cached_count, const WeaveBytes *state,
                                       WeaveResult *out) {
    (void)kind;
    (void)instance;
    (void)action;
    (void)params;
    (void)cached;
    (void)cached_count;
    (void)state;
    ok_text(out, NO_EFFECTS);
}

WEAVE_EXPORT void weave_node_on_finished(WeaveBytes kind, uint64_t instance, WeaveBytes params, WeaveNamed *cached,
                                         size_t cached_count, const WeaveBytes *state, WeaveResult *out) {
    (void)kind;
    (void)instance;
    (void)params;
    (void)cached;
    (void)cached_count;
    (void)state;
    ok_text(out, NO_EFFECTS);
}

WEAVE_EXPORT void weave_node_release_instance(uint64_t instance) { (void)instance; }

/* Free what a call returned: an Arrow array the host left behind, and this
   library's own bookkeeping. */
WEAVE_EXPORT void weave_node_release(WeaveResult *result) {
    size_t i;
    if (!result) {
        return;
    }
    for (i = 0; i < result->count; i++) {
        WeaveValue *v = &result->outputs[i].value;
        if (v->tag == WEAVE_ARRAY) {
            if (v->array.release) {
                v->array.release(&v->array);
            }
            if (v->schema.release) {
                v->schema.release(&v->schema);
            }
        }
    }
    free(result->owner);
    memset(result, 0, sizeof *result);
}
