/*
 * Copyright (c) 2026 opticsWolf
 * SPDX-License-Identifier: AGPL-3.0-only
 */
/*
 * A weave-node 1.0 component in C: what a component built before 1.1
 * looks like, to check that the host still binds it.
 *
 *   OldAdd    sum = a + b
 *   OldBytes  reads an array input as 1.0 gives it (an Arrow IPC stream,
 *             through blob.len and blob.read) and reports its length and
 *             a checksum of its bytes
 */
#include <stdlib.h>
#include <string.h>

#include "node.h"

static int eq(const node_string_t *s, const char *c) {
  size_t n = strlen(c);
  return s->len == n && memcmp(s->ptr, c, n) == 0;
}

static void port(weave_node_types_port_t *p, const char *name, const char *type, bool required) {
  node_string_dup(&p->name, name);
  node_string_dup(&p->datatype, type);
  p->required = required;
}

static weave_node_types_port_t *ports(size_t n) {
  return calloc(n ? n : 1, sizeof(weave_node_types_port_t));
}

void exports_node_describe(node_list_declaration_t *ret) {
  ret->len = 2;
  ret->ptr = calloc(2, sizeof(node_declaration_t));
  node_declaration_t *add = &ret->ptr[0];
  node_string_dup(&add->kind, "OldAdd");
  node_string_dup(&add->version, "1.0.0");
  add->inputs.len = 2;
  add->inputs.ptr = ports(2);
  port(&add->inputs.ptr[0], "a", "float", true);
  port(&add->inputs.ptr[1], "b", "float", true);
  add->outputs.len = 1;
  add->outputs.ptr = ports(1);
  port(&add->outputs.ptr[0], "sum", "float", false);
  node_string_dup(&add->params_schema, "[]");
  add->state_api = 1;

  node_declaration_t *bytes = &ret->ptr[1];
  node_string_dup(&bytes->kind, "OldBytes");
  node_string_dup(&bytes->version, "1.0.0");
  bytes->inputs.len = 1;
  bytes->inputs.ptr = ports(1);
  port(&bytes->inputs.ptr[0], "x", "ndarray", true);
  bytes->outputs.len = 2;
  bytes->outputs.ptr = ports(2);
  port(&bytes->outputs.ptr[0], "ipc_len", "int", false);
  port(&bytes->outputs.ptr[1], "checksum", "int", false);
  node_string_dup(&bytes->params_schema, "[]");
  bytes->state_api = 1;
}

static node_value_t *input(node_list_tuple2_string_value_t *inputs, const char *name) {
  for (size_t i = 0; i < inputs->len; i++)
    if (eq(&inputs->ptr[i].f0, name)) return &inputs->ptr[i].f1;
  return NULL;
}

static double number(node_value_t *v) {
  if (!v) return 0.0;
  if (v->tag == WEAVE_NODE_TYPES_VALUE_FLOAT) return v->val.float_;
  if (v->tag == WEAVE_NODE_TYPES_VALUE_INT) return (double)v->val.int_;
  return 0.0;
}

bool exports_node_compute(node_string_t *kind, node_list_tuple2_string_value_t *inputs, node_string_t *params,
                          node_string_t *maybe_state, node_list_tuple2_string_value_t *ret, node_string_t *err) {
  bool ok = true;
  if (eq(kind, "OldAdd")) {
    ret->len = 1;
    ret->ptr = calloc(1, sizeof(node_tuple2_string_value_t));
    node_string_dup(&ret->ptr[0].f0, "sum");
    ret->ptr[0].f1.tag = WEAVE_NODE_TYPES_VALUE_FLOAT;
    ret->ptr[0].f1.val.float_ = number(input(inputs, "a")) + number(input(inputs, "b"));
  } else if (eq(kind, "OldBytes")) {
    node_value_t *x = input(inputs, "x");
    if (!x || x->tag != WEAVE_NODE_TYPES_VALUE_ARRAY) {
      node_string_dup(err, "input \"x\" is not an array");
      ok = false;
    } else {
      weave_node_types_borrow_blob_t b = weave_node_types_borrow_blob(x->val.array);
      uint64_t n = weave_node_types_method_blob_len(b);
      node_list_u8_t bytes;
      weave_node_types_method_blob_read(b, 0, n, &bytes);
      int64_t sum = 0;
      for (size_t i = 0; i < bytes.len; i++) sum += bytes.ptr[i];
      node_list_u8_free(&bytes);
      ret->len = 2;
      ret->ptr = calloc(2, sizeof(node_tuple2_string_value_t));
      node_string_dup(&ret->ptr[0].f0, "ipc_len");
      ret->ptr[0].f1.tag = WEAVE_NODE_TYPES_VALUE_INT;
      ret->ptr[0].f1.val.int_ = (int64_t)n;
      node_string_dup(&ret->ptr[1].f0, "checksum");
      ret->ptr[1].f1.tag = WEAVE_NODE_TYPES_VALUE_INT;
      ret->ptr[1].f1.val.int_ = sum;
    }
  } else {
    node_string_dup(err, "no such kind");
    ok = false;
  }
  for (size_t i = 0; i < inputs->len; i++)
    if (inputs->ptr[i].f1.tag == WEAVE_NODE_TYPES_VALUE_ARRAY) weave_node_types_blob_drop_own(inputs->ptr[i].f1.val.array);
  node_list_tuple2_string_value_free(inputs);
  node_string_free(kind);
  node_string_free(params);
  if (maybe_state) node_string_free(maybe_state);
  return ok;
}
