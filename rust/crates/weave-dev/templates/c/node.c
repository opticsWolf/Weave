/*
 * __KIND__: a node kind to start from, as a native library.
 *
 * Scaffolded by `weave-dev scaffold c`. It implements weave_node.h
 * (weave-node 1.3, include/weave_node.h): Weave loads the library and
 * calls these functions from any thread. Change compute_gain, then
 * `weave-dev build .`, `weave-dev check .` and `weave-dev conform .`.
 *
 * Standard output belongs to Weave's control API when it serves over
 * stdio: log to stderr, show text on the node with host->status.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "weave_node.h"

/* On Windows the linker exports the weave_node_* functions (weave-dev build
   passes /EXPORT for each; a build of your own needs the same, or a .def
   file): weave_node.h declares them without __declspec(dllexport). */
#if defined(_WIN32)
#define WEAVE_EXPORT
#else
#define WEAVE_EXPORT __attribute__((visibility("default")))
#endif

#define KIND "__KIND__"

static const char DECLARATIONS[] =
    "[{\"format\": \"weave-declaration-1\", \"kind\": \"" KIND "\", \"module\": \"" KIND "\","
    " \"language\": \"c\", \"provider\": \"native\", \"source\": \"definition\","
    " \"meta\": {\"name\": \"" KIND "\", \"title\": \"" KIND "\", \"class\": \"Custom\","
    "  \"description\": \"Multiplies its input by a gain.\", \"tags\": [], \"supersedes\": []},"
    " \"execution\": \"active\","
    " \"inputs\": [{\"name\": \"x\", \"datatype\": \"float\", \"description\": \"The value to scale\"}],"
    " \"outputs\": [{\"name\": \"y\", \"datatype\": \"float\", \"description\": \"x times the gain\"}],"
    " \"controls\": [{\"kind\": \"float\", \"name\": \"k\", \"label\": \"Gain\", \"role\": \"INTERNAL\","
    "  \"datatype\": \"float\", \"persisted\": true, \"default\": 2.0, \"minimum\": -100.0,"
    "  \"maximum\": 100.0, \"step\": 0.5, \"decimals\": 3}],"
    " \"structure\": {\"keys\": [], \"dynamic\": false}, \"capabilities\": [],"
    " \"examples\": [{\"inputs\": {\"x\": 3.0}, \"params\": {\"k\": 2.0}, \"outputs\": {\"y\": 6.0}}],"
    " \"state\": {\"api\": 1, \"signature\": \"\"}}]";

static const char NO_EFFECTS[] = "{\"effects\": [], \"state\": null}";

/* ── helpers ─────────────────────────────────────────────────────────── */

static WeaveBytes text_of(const char *s) {
    WeaveBytes b = {(const uint8_t *)s, strlen(s)};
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

/* A failure whose message the library allocated (freed in release). */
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
    for (size_t i = 0; i < count; i++) {
        if (!same(inputs[i].name, name)) continue;
        if (inputs[i].value.tag == WEAVE_FLOAT) { *value = inputs[i].value.number; return 1; }
        if (inputs[i].value.tag == WEAVE_INT) { *value = (double)inputs[i].value.integer; return 1; }
        return 0;
    }
    return 0;
}

/* The number under "name" in the params JSON object, else *fallback*. */
static double number_param(WeaveBytes params, const char *name, double fallback) {
    char key[128];
    char buf[512];
    size_t n = params.len < sizeof buf - 1 ? params.len : sizeof buf - 1;
    memcpy(buf, params.ptr, n);
    buf[n] = 0;
    snprintf(key, sizeof key, "\"%s\"", name);
    const char *at = strstr(buf, key);
    if (!at) return fallback;
    at = strchr(at + strlen(key), ':');
    if (!at) return fallback;
    char *end = NULL;
    double v = strtod(at + 1, &end);
    return end == at + 1 ? fallback : v;
}

/* ── the kernel ──────────────────────────────────────────────────────── */

static void compute_gain(const WeaveNamed *inputs, size_t count, WeaveBytes params, WeaveResult *out) {
    double x = 0.0;
    if (!number_in(inputs, count, "x", &x)) {
        fail(out, "x: a number is needed");
        return;
    }
    double k = number_param(params, "k", 2.0);
    WeaveNamed *outputs = (WeaveNamed *)calloc(1, sizeof(WeaveNamed));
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
}

/* ── weave_node.h ────────────────────────────────────────────────────── */

WEAVE_EXPORT const char *weave_node_revision(void) { return WEAVE_NODE_REVISION; }

WEAVE_EXPORT void weave_node_declarations(WeaveResult *out) { ok_text(out, DECLARATIONS); }

WEAVE_EXPORT void weave_node_set_threads(uint32_t threads) { (void)threads; }

WEAVE_EXPORT void weave_node_compute(WeaveBytes kind, WeaveNamed *inputs, size_t count, WeaveBytes params,
                                     const WeaveBytes *state, const WeaveHost *host, WeaveResult *out) {
    (void)state;
    (void)host;
    if (!same(kind, KIND)) {
        fail(out, "no such kind in this library");
        return;
    }
    compute_gain(inputs, count, params, out);
}

WEAVE_EXPORT void weave_node_compute_13(uint64_t instance, WeaveBytes kind, WeaveNamed *inputs, size_t count,
                                        WeaveBytes params, const WeaveBytes *state, const WeaveHost13 *host,
                                        WeaveResult *out) {
    (void)instance;
    weave_node_compute(kind, inputs, count, params, state, host ? &host->base : NULL, out);
}

WEAVE_EXPORT void weave_node_migrate(WeaveBytes kind, uint32_t from, WeaveBytes state, WeaveResult *out) {
    (void)kind;
    (void)from;
    (void)state;
    fail(out, "state api 1 is the only one");
}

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

WEAVE_EXPORT void weave_node_release(WeaveResult *result) {
    if (!result) return;
    for (size_t i = 0; i < result->count; i++) {
        WeaveValue *v = &result->outputs[i].value;
        if (v->tag == WEAVE_ARRAY) {
            if (v->array.release) v->array.release(&v->array);
            if (v->schema.release) v->schema.release(&v->schema);
        }
    }
    free(result->owner);
    memset(result, 0, sizeof *result);
}
