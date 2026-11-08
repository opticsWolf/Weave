/*
 * Copyright (c) 2026 opticsWolf
 * SPDX-License-Identifier: AGPL-3.0-only
 */
/*
 * A weave-node 1.1 component in C, for the WASM provider's tests.
 *
 *   CScale  y = x * k            (an array or a number; k a parameter)
 *   CCount  a count kept in the node's saved state (state api 2; api 1
 *           saved "count:N", which migrate reads)
 *   CLoop   spins `spins` million rounds, checking cancellation each
 *           round; spins < 0 spins forever without checking (the host's
 *           epoch deadline stops it); reports VERSION
 *
 * Built by the tests with wit-bindgen's C bindings and zig cc
 * (wasm32-wasi, reactor), then made a component with the WASI adapter.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "node.h"

#ifndef VERSION
#define VERSION 1
#endif

static const char DECLARATIONS[] =
    "["
    "{\"format\":\"weave-declaration-1\",\"kind\":\"CScale\",\"module\":\"c-kernels\",\"language\":\"c\","
    "\"source\":\"definition\",\"meta\":{\"name\":\"C Scale\",\"class\":\"Demo\","
    "\"description\":\"Multiplies by a factor, in C.\"},\"execution\":\"native\","
    "\"inputs\":[{\"name\":\"x\",\"datatype\":\"ndarray\",\"description\":\"\"}],"
    "\"outputs\":[{\"name\":\"y\",\"datatype\":\"ndarray\",\"description\":\"\"}],"
    "\"controls\":[{\"kind\":\"float\",\"name\":\"k\",\"label\":\"Factor\",\"role\":\"INTERNAL\","
    "\"datatype\":\"float\",\"persisted\":true,\"default\":2.0}],"
    "\"structure\":{\"keys\":[],\"dynamic\":false},\"capabilities\":[],"
    "\"examples\":[{\"inputs\":{\"x\":[1.0,2.0]},\"params\":{\"k\":3.0},\"outputs\":{\"y\":[3.0,6.0]}}],"
    "\"state\":{\"api\":1,\"signature\":\"\"}},"
    "{\"format\":\"weave-declaration-1\",\"kind\":\"CCount\",\"module\":\"c-kernels\",\"language\":\"c\","
    "\"source\":\"definition\",\"meta\":{\"name\":\"C Count\",\"class\":\"Demo\","
    "\"description\":\"Counts its evaluations in its saved state.\"},\"execution\":\"native\","
    "\"inputs\":[],\"outputs\":[{\"name\":\"count\",\"datatype\":\"int\",\"description\":\"\"}],"
    "\"controls\":[],\"structure\":{\"keys\":[],\"dynamic\":false},\"capabilities\":[],\"examples\":[],"
    "\"state\":{\"api\":2,\"signature\":\"\"}},"
    "{\"format\":\"weave-declaration-1\",\"kind\":\"CLoop\",\"module\":\"c-kernels\",\"language\":\"c\","
    "\"source\":\"definition\",\"meta\":{\"name\":\"C Loop\",\"class\":\"Demo\","
    "\"description\":\"Spins, checking for cancellation.\"},\"execution\":\"native\","
    "\"inputs\":[],\"outputs\":[{\"name\":\"done\",\"datatype\":\"int\",\"description\":\"\"},"
    "{\"name\":\"version\",\"datatype\":\"int\",\"description\":\"\"}],"
    "\"controls\":[{\"kind\":\"int\",\"name\":\"spins\",\"label\":\"Spins\",\"role\":\"INTERNAL\","
    "\"datatype\":\"int\",\"persisted\":true,\"default\":1}],"
    "\"structure\":{\"keys\":[],\"dynamic\":false},\"capabilities\":[],\"examples\":[],"
    "\"state\":{\"api\":1,\"signature\":\"\"}}"
    "]";

static int eq(const node_string_t *s, const char *c) {
  size_t n = strlen(c);
  return s->len == n && memcmp(s->ptr, c, n) == 0;
}

static void dup_n(node_string_t *out, const char *text) {
  node_string_dup(out, text);
}

/* The number after "name": in a flat JSON object, or `fallback`. */
static double param(const node_string_t *params, const char *name, double fallback) {
  char key[64];
  snprintf(key, sizeof key, "\"%s\":", name);
  char *text = malloc(params->len + 1);
  memcpy(text, params->ptr, params->len);
  text[params->len] = 0;
  char *at = strstr(text, key);
  double v = fallback;
  if (at) {
    char *end = NULL;
    double got = strtod(at + strlen(key), &end);
    if (end != at + strlen(key)) v = got;
  }
  free(text);
  return v;
}

static void set_output(node_tuple2_string_value_t *slot, const char *name, node_value_t value) {
  dup_n(&slot->f0, name);
  slot->f1 = value;
}

static bool fail(node_string_t *err, const char *message) {
  dup_n(err, message);
  return false;
}

static weave_node_types_own_blob_t make_f64(const double *values, size_t n, const uint64_t *shape, size_t ndim) {
  node_string_t dtype;
  node_string_set(&dtype, "float64");
  node_list_u64_t s = {(uint64_t *)shape, ndim};
  node_list_u8_t v = {(uint8_t *)values, n * sizeof(double)};
  return weave_node_types_constructor_blob(&dtype, &s, &v);
}

static bool scale(node_list_tuple2_string_value_t *inputs, node_string_t *params,
                  node_list_tuple2_string_value_t *ret, node_string_t *err) {
  double k = param(params, "k", 2.0);
  node_value_t *x = NULL;
  for (size_t i = 0; i < inputs->len; i++)
    if (eq(&inputs->ptr[i].f0, "x")) x = &inputs->ptr[i].f1;
  if (!x || x->tag == WEAVE_NODE_TYPES_VALUE_NONE) return fail(err, "input \"x\" is not connected");
  node_value_t out;
  if (x->tag == WEAVE_NODE_TYPES_VALUE_FLOAT || x->tag == WEAVE_NODE_TYPES_VALUE_INT) {
    out.tag = WEAVE_NODE_TYPES_VALUE_FLOAT;
    out.val.float_ = (x->tag == WEAVE_NODE_TYPES_VALUE_FLOAT ? x->val.float_ : (double)x->val.int_) * k;
  } else if (x->tag == WEAVE_NODE_TYPES_VALUE_ARRAY) {
    weave_node_types_borrow_blob_t b = weave_node_types_borrow_blob(x->val.array);
    node_string_t dtype;
    weave_node_types_method_blob_dtype(b, &dtype);
    int is_f64 = eq(&dtype, "float64");
    node_string_free(&dtype);
    if (!is_f64) return fail(err, "CScale reads float64 arrays");
    node_list_u64_t shape;
    weave_node_types_method_blob_shape(b, &shape);
    size_t n = 1;
    for (size_t i = 0; i < shape.len; i++) n *= shape.ptr[i];
    node_list_u8_t bytes;
    weave_node_types_method_blob_read_values(b, 0, n * sizeof(double), &bytes);
    double *v = (double *)bytes.ptr;
    for (size_t i = 0; i < n; i++) v[i] *= k;
    out.tag = WEAVE_NODE_TYPES_VALUE_ARRAY;
    out.val.array = make_f64(v, n, shape.ptr, shape.len);
    node_list_u8_free(&bytes);
    node_list_u64_free(&shape);
  } else {
    return fail(err, "input \"x\": expected an array or a number");
  }
  ret->len = 1;
  ret->ptr = malloc(sizeof(node_tuple2_string_value_t));
  set_output(&ret->ptr[0], "y", out);
  return true;
}

static bool count(node_string_t *state, node_list_tuple2_string_value_t *ret) {
  long n = 0;
  if (state) {
    char buf[32] = {0};
    memcpy(buf, state->ptr, state->len < 31 ? state->len : 31);
    n = strtol(buf, NULL, 10);
  }
  n += 1;
  char text[32];
  snprintf(text, sizeof text, "%ld", n);
  node_string_t s;
  node_string_set(&s, text);
  weave_node_host_set_state(&s);
  node_value_t out = {.tag = WEAVE_NODE_TYPES_VALUE_INT};
  out.val.int_ = n;
  ret->len = 1;
  ret->ptr = malloc(sizeof(node_tuple2_string_value_t));
  set_output(&ret->ptr[0], "count", out);
  return true;
}

static volatile double sink;

static bool loop(node_string_t *params, node_list_tuple2_string_value_t *ret, node_string_t *err) {
  long spins = (long)param(params, "spins", 1);
  long done = 0;
  if (spins < 0) {
    for (;;) sink += 1.0; /* never asks: the host's deadline stops it */
  }
  for (long r = 0; r < spins; r++) {
    if (weave_node_host_cancelled()) return fail(err, "cancelled");
    for (int i = 0; i < 1000000; i++) sink += (double)i * 1e-9;
    done++;
    weave_node_host_progress((float)(r + 1) / (float)spins);
  }
  ret->len = 2;
  ret->ptr = malloc(2 * sizeof(node_tuple2_string_value_t));
  node_value_t d = {.tag = WEAVE_NODE_TYPES_VALUE_INT};
  d.val.int_ = done;
  set_output(&ret->ptr[0], "done", d);
  node_value_t v = {.tag = WEAVE_NODE_TYPES_VALUE_INT};
  v.val.int_ = VERSION;
  set_output(&ret->ptr[1], "version", v);
  return true;
}

bool exports_node_compute(node_string_t *kind, node_list_tuple2_string_value_t *inputs, node_string_t *params,
                          node_string_t *maybe_state, node_list_tuple2_string_value_t *ret, node_string_t *err) {
  bool ok;
  if (eq(kind, "CScale")) ok = scale(inputs, params, ret, err);
  else if (eq(kind, "CCount")) ok = count(maybe_state, ret);
  else if (eq(kind, "CLoop")) ok = loop(params, ret, err);
  else ok = fail(err, "no such kind");
  for (size_t i = 0; i < inputs->len; i++)
    if (inputs->ptr[i].f1.tag == WEAVE_NODE_TYPES_VALUE_ARRAY) weave_node_types_blob_drop_own(inputs->ptr[i].f1.val.array);
  node_list_tuple2_string_value_free(inputs);
  node_string_free(kind);
  node_string_free(params);
  if (maybe_state) node_string_free(maybe_state);
  return ok;
}

void exports_node_declarations(node_string_t *ret) {
  dup_n(ret, DECLARATIONS);
}

static void port(weave_node_types_port_t *p, const char *name, const char *type, bool required) {
  dup_n(&p->name, name);
  dup_n(&p->datatype, type);
  p->required = required;
}

void exports_node_describe(node_list_declaration_t *ret) {
  /* The 1.0 records, for a host that reads only those. */
  ret->len = 3;
  ret->ptr = calloc(3, sizeof(node_declaration_t));
  const char *kinds[3] = {"CScale", "CCount", "CLoop"};
  for (int i = 0; i < 3; i++) {
    node_declaration_t *d = &ret->ptr[i];
    dup_n(&d->kind, kinds[i]);
    dup_n(&d->version, "1.0.0");
    dup_n(&d->params_schema, "[]");
    d->state_api = i == 1 ? 2 : 1;
  }
  ret->ptr[0].inputs.len = 1;
  ret->ptr[0].inputs.ptr = malloc(sizeof(weave_node_types_port_t));
  port(&ret->ptr[0].inputs.ptr[0], "x", "ndarray", true);
  ret->ptr[0].outputs.len = 1;
  ret->ptr[0].outputs.ptr = malloc(sizeof(weave_node_types_port_t));
  port(&ret->ptr[0].outputs.ptr[0], "y", "ndarray", false);
}

bool exports_node_migrate(node_string_t *kind, uint32_t from_api, node_string_t *state, node_string_t *ret,
                          node_string_t *err) {
  bool ok = false;
  if (eq(kind, "CCount") && from_api == 1 && state->len > 6 && memcmp(state->ptr, "count:", 6) == 0) {
    ret->len = state->len - 6;
    ret->ptr = malloc(ret->len);
    memcpy(ret->ptr, state->ptr + 6, ret->len);
    ok = true;
  } else if (eq(kind, "CCount") && from_api == 2) {
    node_string_dup(ret, "");
    free(ret->ptr);
    ret->len = state->len;
    ret->ptr = malloc(state->len ? state->len : 1);
    memcpy(ret->ptr, state->ptr, state->len);
    ok = true;
  } else {
    dup_n(err, "no migration for this kind and api");
  }
  node_string_free(kind);
  node_string_free(state);
  return ok;
}
