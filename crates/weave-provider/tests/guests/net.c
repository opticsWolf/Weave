/*
 * Copyright (c) 2026 opticsWolf
 * SPDX-License-Identifier: AGPL-3.0-only
 */
/*
 * A weave-node 1.1 component that uses the network, for the `net` grant
 * tests. Built against a world that also imports WASI's sockets
 * (common::cguest::net_world).
 *
 *   CNet  looks `host` up and connects to its first IPv4 address on
 *         `port`; `code` says how far it got:
 *           0 connected
 *           1 the lookup was refused or failed
 *           2 the connection was refused by the sandbox (access denied)
 *           3 the connection failed otherwise (nothing listening, ...)
 *           4 the name has no IPv4 address
 *
 * It declares no capabilities (a kernel that does not say what it uses):
 * the sandbox, not the declaration, is what holds it to its set's grant.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "node.h"

static const char DECLARATIONS[] =
    "[{\"format\":\"weave-declaration-1\",\"kind\":\"CNet\",\"module\":\"net\",\"language\":\"c\","
    "\"source\":\"definition\",\"meta\":{\"name\":\"CNet\",\"class\":\"Test\"},\"execution\":\"native\","
    "\"inputs\":[],\"outputs\":[{\"name\":\"code\",\"datatype\":\"float\",\"description\":\"\"}],"
    "\"controls\":["
    "{\"kind\":\"text\",\"name\":\"host\",\"label\":\"host\",\"role\":\"INTERNAL\",\"datatype\":\"string\","
    "\"persisted\":true,\"default\":\"localhost\"},"
    "{\"kind\":\"int\",\"name\":\"port\",\"label\":\"port\",\"role\":\"INTERNAL\",\"datatype\":\"int\","
    "\"persisted\":true,\"default\":1}],"
    "\"structure\":{\"keys\":[],\"dynamic\":false},\"capabilities\":[],\"examples\":[],"
    "\"state\":{\"api\":1,\"signature\":\"\"}}]";

static int eq(const node_string_t *s, const char *c) {
  size_t n = strlen(c);
  return s->len == n && memcmp(s->ptr, c, n) == 0;
}

/* The text after "name": in the params JSON: a string's contents or a number. */
static char *param(const node_string_t *params, const char *name) {
  char key[64];
  snprintf(key, sizeof key, "\"%s\":", name);
  char *text = malloc(params->len + 1);
  memcpy(text, params->ptr, params->len);
  text[params->len] = 0;
  char *at = strstr(text, key);
  char *out = NULL;
  if (at) {
    at += strlen(key);
    while (*at == ' ') at++;
    if (*at == '"') {
      char *end = strchr(at + 1, '"');
      size_t n = end ? (size_t)(end - at - 1) : 0;
      out = calloc(n + 1, 1);
      memcpy(out, at + 1, n);
    } else {
      out = strdup(at);
    }
  }
  free(text);
  return out;
}

static void wait_on(wasi_io_poll_own_pollable_t p) {
  wasi_io_poll_method_pollable_block(wasi_io_poll_borrow_pollable(p));
  wasi_io_poll_pollable_drop_own(p);
}

static int try_connect(const char *host, uint16_t port) {
  wasi_sockets_instance_network_own_network_t net = wasi_sockets_instance_network_instance_network();
  wasi_sockets_network_borrow_network_t bnet = wasi_sockets_network_borrow_network(net);
  node_string_t name;
  node_string_dup(&name, host);
  wasi_sockets_ip_name_lookup_own_resolve_address_stream_t stream;
  wasi_sockets_ip_name_lookup_error_code_t err;
  int code = 4;
  if (!wasi_sockets_ip_name_lookup_resolve_addresses(bnet, &name, &stream, &err)) {
    code = 1;
    goto done;
  }
  wasi_sockets_network_ip_address_t v4;
  int found = 0;
  for (;;) {
    wasi_sockets_ip_name_lookup_option_ip_address_t next;
    wasi_sockets_ip_name_lookup_borrow_resolve_address_stream_t bs =
        wasi_sockets_ip_name_lookup_borrow_resolve_address_stream(stream);
    if (!wasi_sockets_ip_name_lookup_method_resolve_address_stream_resolve_next_address(bs, &next, &err)) {
      if (err == WASI_SOCKETS_NETWORK_ERROR_CODE_WOULD_BLOCK) {
        wait_on(wasi_sockets_ip_name_lookup_method_resolve_address_stream_subscribe(bs));
        continue;
      }
      code = 1;
      break;
    }
    if (!next.is_some) break;
    if (next.val.tag == WASI_SOCKETS_NETWORK_IP_ADDRESS_IPV4) {
      v4 = next.val;
      found = 1;
      break;
    }
  }
  wasi_sockets_ip_name_lookup_resolve_address_stream_drop_own(stream);
  if (!found) goto done;

  wasi_sockets_tcp_create_socket_own_tcp_socket_t sock;
  if (!wasi_sockets_tcp_create_socket_create_tcp_socket(WASI_SOCKETS_NETWORK_IP_ADDRESS_FAMILY_IPV4, &sock, &err)) {
    code = 3;
    goto done;
  }
  wasi_sockets_tcp_borrow_tcp_socket_t bsock = wasi_sockets_tcp_borrow_tcp_socket(sock);
  wasi_sockets_network_ip_socket_address_t remote = {.tag = WASI_SOCKETS_NETWORK_IP_SOCKET_ADDRESS_IPV4};
  remote.val.ipv4.port = port;
  remote.val.ipv4.address = v4.val.ipv4;
  if (!wasi_sockets_tcp_method_tcp_socket_start_connect(bsock, bnet, &remote, &err)) {
    code = err == WASI_SOCKETS_NETWORK_ERROR_CODE_ACCESS_DENIED ? 2 : 3;
  } else {
    wasi_sockets_tcp_tuple2_own_input_stream_own_output_stream_t streams;
    for (;;) {
      if (wasi_sockets_tcp_method_tcp_socket_finish_connect(bsock, &streams, &err)) {
        wasi_io_streams_input_stream_drop_own(streams.f0);
        wasi_io_streams_output_stream_drop_own(streams.f1);
        code = 0;
        break;
      }
      if (err == WASI_SOCKETS_NETWORK_ERROR_CODE_WOULD_BLOCK) {
        wait_on(wasi_sockets_tcp_method_tcp_socket_subscribe(bsock));
        continue;
      }
      code = err == WASI_SOCKETS_NETWORK_ERROR_CODE_ACCESS_DENIED ? 2 : 3;
      break;
    }
  }
  wasi_sockets_tcp_tcp_socket_drop_own(sock);
done:
  node_string_free(&name);
  wasi_sockets_network_network_drop_own(net);
  return code;
}

bool exports_node_compute(node_string_t *kind, node_list_tuple2_string_value_t *inputs, node_string_t *params,
                          node_string_t *maybe_state, node_list_tuple2_string_value_t *ret, node_string_t *err) {
  bool ok = true;
  if (eq(kind, "CNet")) {
    char *host = param(params, "host");
    char *port = param(params, "port");
    int code = try_connect(host ? host : "localhost", port ? (uint16_t)atoi(port) : 1);
    free(host);
    free(port);
    ret->len = 1;
    ret->ptr = calloc(1, sizeof(node_tuple2_string_value_t));
    node_string_dup(&ret->ptr[0].f0, "code");
    ret->ptr[0].f1.tag = WEAVE_NODE_TYPES_VALUE_FLOAT;
    ret->ptr[0].f1.val.float_ = code;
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
  ret->len = state->len;
  ret->ptr = malloc(state->len ? state->len : 1);
  memcpy(ret->ptr, state->ptr, state->len);
  node_string_free(kind);
  node_string_free(state);
  return true;
}
