/*
 * Copyright (c) 2026 opticsWolf
 * SPDX-License-Identifier: AGPL-3.0-only
 */
/*
 * A weave-node 1.1 component whose kinds each break one conformance rule
 * (lint tier 2), and one that keeps them all:
 *
 *   COk      y = x + 1                    keeps every rule
 *   CWrong   y = x * 2, examples say x + 1  WL201
 *   CTyped   y declared float, gives text   WL202
 *   CRandom  y changes from run to run      WL204
 *   CHog     allocates `mb` megabytes        WL206 under a small memory budget
 *   CBurn    spins `n` million rounds        WL205 / WL207 under small budgets
 *   CFile    whether /project/probe.txt opens (the sandbox's fs grant)
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "node.h"

#define KIND(name, inputs, outputs, controls, examples)                                              \
  "{\"format\":\"weave-declaration-1\",\"kind\":\"" name "\",\"module\":\"conform\",\"language\":\"c\"," \
  "\"source\":\"definition\",\"meta\":{\"name\":\"" name "\",\"class\":\"Test\"},\"execution\":\"native\"," \
  "\"inputs\":[" inputs "],\"outputs\":[" outputs "],\"controls\":[" controls "],"                       \
  "\"structure\":{\"keys\":[],\"dynamic\":false},\"capabilities\":[],\"examples\":[" examples "],"       \
  "\"state\":{\"api\":1,\"signature\":\"\"}}"

#define X_IN "{\"name\":\"x\",\"datatype\":\"float\",\"description\":\"\"}"
#define Y_OUT "{\"name\":\"y\",\"datatype\":\"float\",\"description\":\"\"}"
#define INT_CONTROL(n, d) \
  "{\"kind\":\"int\",\"name\":\"" n "\",\"label\":\"" n "\",\"role\":\"INTERNAL\",\"datatype\":\"int\",\"persisted\":true,\"default\":" d "}"

static const char DECLARATIONS[] =
    "["
    KIND("COk", X_IN, Y_OUT, "",
         "{\"inputs\":{\"x\":1.0},\"outputs\":{\"y\":2.0}},{\"inputs\":{\"x\":-2.5},\"outputs\":{\"y\":-1.5}}") ","
    KIND("CWrong", X_IN, Y_OUT, "", "{\"inputs\":{\"x\":3.0},\"outputs\":{\"y\":4.0}}") ","
    KIND("CTyped", X_IN, Y_OUT, "", "{\"inputs\":{\"x\":1.0}}") ","
    KIND("CRandom", X_IN, Y_OUT, "", "{\"inputs\":{\"x\":1.0}}") ","
    KIND("CHog", "", Y_OUT, INT_CONTROL("mb", "1"), "{\"params\":{\"mb\":64}}") ","
    KIND("CBurn", "", Y_OUT, INT_CONTROL("n", "1"), "{\"params\":{\"n\":400}}") ","
    KIND("CFile", "", "{\"name\":\"found\",\"datatype\":\"bool\",\"description\":\"\"}", "", "{}")
    "]";

static int eq(const node_string_t *s, const char *c) {
  size_t n = strlen(c);
  return s->len == n && memcmp(s->ptr, c, n) == 0;
}

static double param(const node_string_t *params, const char *name, double fallback) {
  char key[64];
  snprintf(key, sizeof key, "\"%s\":", name);
  char *text = malloc(params->len + 1);
  memcpy(text, params->ptr, params->len);
  text[params->len] = 0;
  char *at = strstr(text, key);
  double v = at ? strtod(at + strlen(key), NULL) : fallback;
  free(text);
  return v;
}

static double input_x(node_list_tuple2_string_value_t *inputs) {
  for (size_t i = 0; i < inputs->len; i++) {
    if (!eq(&inputs->ptr[i].f0, "x")) continue;
    node_value_t *v = &inputs->ptr[i].f1;
    if (v->tag == WEAVE_NODE_TYPES_VALUE_FLOAT) return v->val.float_;
    if (v->tag == WEAVE_NODE_TYPES_VALUE_INT) return (double)v->val.int_;
  }
  return 0.0;
}

static void one(node_list_tuple2_string_value_t *ret, const char *name, node_value_t v) {
  ret->len = 1;
  ret->ptr = calloc(1, sizeof(node_tuple2_string_value_t));
  node_string_dup(&ret->ptr[0].f0, name);
  ret->ptr[0].f1 = v;
}

static node_value_t num(double d) {
  node_value_t v = {.tag = WEAVE_NODE_TYPES_VALUE_FLOAT};
  v.val.float_ = d;
  return v;
}

static volatile double sink;
static int calls;

bool exports_node_compute(node_string_t *kind, node_list_tuple2_string_value_t *inputs, node_string_t *params,
                          node_string_t *maybe_state, node_list_tuple2_string_value_t *ret, node_string_t *err) {
  double x = input_x(inputs);
  bool ok = true;
  if (eq(kind, "COk")) {
    one(ret, "y", num(x + 1.0));
  } else if (eq(kind, "CWrong")) {
    one(ret, "y", num(x * 2.0));
  } else if (eq(kind, "CTyped")) {
    node_value_t v = {.tag = WEAVE_NODE_TYPES_VALUE_TEXT};
    node_string_dup(&v.val.text, "not a number");
    one(ret, "y", v);
  } else if (eq(kind, "CRandom")) {
    calls++;
    one(ret, "y", num(x + calls));
  } else if (eq(kind, "CHog")) {
    size_t bytes = (size_t)param(params, "mb", 1) << 20;
    char *p = malloc(bytes);
    if (!p) {
      node_string_dup(err, "out of memory");
      ok = false;
    } else {
      memset(p, 1, bytes);
      double s = p[bytes - 1];
      free(p);
      one(ret, "y", num(s));
    }
  } else if (eq(kind, "CBurn")) {
    long n = (long)param(params, "n", 1);
    for (long r = 0; r < n; r++)
      for (int i = 0; i < 1000000; i++) sink += 1e-9;
    one(ret, "y", num((double)n));
  } else if (eq(kind, "CFile")) {
    FILE *f = fopen("/project/probe.txt", "r");
    node_value_t v = {.tag = WEAVE_NODE_TYPES_VALUE_BOOLEAN};
    v.val.boolean = f != NULL;
    if (f) fclose(f);
    one(ret, "found", v);
  } else {
    node_string_dup(err, "no such kind");
    ok = false;
  }
  node_list_tuple2_string_value_free(inputs);
  node_string_free(kind);
  node_string_free(params);
  if (maybe_state) node_string_free(maybe_state);
  return ok;
}

void exports_node_declarations(node_string_t *ret) {
  node_string_dup(ret, DECLARATIONS);
}

void exports_node_describe(node_list_declaration_t *ret) {
  ret->len = 0;
  ret->ptr = NULL;
}

bool exports_node_migrate(node_string_t *kind, uint32_t from_api, node_string_t *state, node_string_t *ret,
                          node_string_t *err) {
  node_string_dup(ret, "");
  free(ret->ptr);
  ret->len = state->len;
  ret->ptr = malloc(state->len ? state->len : 1);
  memcpy(ret->ptr, state->ptr, state->len);
  node_string_free(kind);
  node_string_free(state);
  return true;
}
