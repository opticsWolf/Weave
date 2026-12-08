// __KIND__: a node kind to start from, as a native library (C++17).
//
// Scaffolded by `weave-dev scaffold cpp`. It implements weave_node.h
// (weave-node 1.3, include/weave_node.h) with C linkage: Weave loads the
// library and calls these functions from any thread. Change compute(),
// then `weave-dev build .`, `weave-dev check .` and `weave-dev conform .`.
//
// Nothing may unwind out of a call: each export catches and reports.
// Standard output belongs to Weave's control API when it serves over
// stdio: log to std::cerr, show text on the node with host->status.

#include <cstdlib>
#include <cstring>
#include <exception>
#include <memory>
#include <stdexcept>
#include <string>
#include <string_view>
#include <vector>

#include "weave_node.h"

// On Windows the linker exports the weave_node_* functions (weave-dev build
// passes /EXPORT for each; a build of your own needs the same, or a .def
// file): weave_node.h declares them without __declspec(dllexport).
#if defined(_WIN32)
#define WEAVE_EXPORT extern "C"
#else
#define WEAVE_EXPORT extern "C" __attribute__((visibility("default")))
#endif

namespace {

constexpr std::string_view kKind = "__KIND__";

const std::string kDeclarations = R"([{"format": "weave-declaration-1", "kind": "__KIND__", "module": "__KIND__",
  "language": "cpp", "provider": "native", "source": "definition",
  "meta": {"name": "__KIND__", "title": "__KIND__", "class": "Custom",
           "description": "Multiplies its input by a gain.", "tags": [], "supersedes": []},
  "execution": "active",
  "inputs": [{"name": "x", "datatype": "float", "description": "The value to scale"}],
  "outputs": [{"name": "y", "datatype": "float", "description": "x times the gain"}],
  "controls": [{"kind": "float", "name": "k", "label": "Gain", "role": "INTERNAL", "datatype": "float",
                "persisted": true, "default": 2.0, "minimum": -100.0, "maximum": 100.0, "step": 0.5,
                "decimals": 3}],
  "structure": {"keys": [], "dynamic": false}, "capabilities": [],
  "examples": [{"inputs": {"x": 3.0}, "params": {"k": 2.0}, "outputs": {"y": 6.0}}],
  "state": {"api": 1, "signature": ""}}])";

const std::string kNoEffects = R"({"effects": [], "state": null})";

std::string_view view(WeaveBytes b) { return {reinterpret_cast<const char*>(b.ptr), b.len}; }

WeaveBytes bytes(const std::string& s) { return {reinterpret_cast<const uint8_t*>(s.data()), s.size()}; }

// What a result owns until weave_node_release.
struct Owned {
  std::string text;
  std::vector<std::string> names;
  std::vector<WeaveNamed> outputs;
};

void finish(WeaveResult* out, std::unique_ptr<Owned> owned, bool ok) {
  std::memset(out, 0, sizeof *out);
  out->ok = ok ? 1 : 0;
  out->text = bytes(owned->text);
  out->outputs = owned->outputs.empty() ? nullptr : owned->outputs.data();
  out->count = owned->outputs.size();
  out->owner = owned.release();
}

void text_result(WeaveResult* out, const std::string& text, bool ok = true) {
  auto owned = std::make_unique<Owned>();
  owned->text = text;
  finish(out, std::move(owned), ok);
}

// Run *body*; an exception becomes a failed result, never an unwind.
template <typename F>
void guarded(WeaveResult* out, F&& body) noexcept {
  try {
    body();
  } catch (const std::exception& e) {
    text_result(out, e.what(), false);
  } catch (...) {
    text_result(out, "an unknown C++ exception", false);
  }
}

double number_in(const WeaveNamed* inputs, size_t count, std::string_view name) {
  for (size_t i = 0; i < count; ++i) {
    if (view(inputs[i].name) != name) continue;
    if (inputs[i].value.tag == WEAVE_FLOAT) return inputs[i].value.number;
    if (inputs[i].value.tag == WEAVE_INT) return static_cast<double>(inputs[i].value.integer);
    break;
  }
  throw std::runtime_error(std::string(name) + ": a number is needed");
}

// The number under "name" in the params JSON object, else *fallback*.
double number_param(std::string_view params, std::string_view name, double fallback) {
  const std::string key = "\"" + std::string(name) + "\"";
  size_t at = params.find(key);
  if (at == std::string_view::npos) return fallback;
  at = params.find(':', at + key.size());
  if (at == std::string_view::npos) return fallback;
  const std::string rest(params.substr(at + 1, 64));
  char* end = nullptr;
  const double v = std::strtod(rest.c_str(), &end);
  return end == rest.c_str() ? fallback : v;
}

// The kernel: y = x * k.
void compute(const WeaveNamed* inputs, size_t count, WeaveBytes params, WeaveResult* out) {
  const double x = number_in(inputs, count, "x");
  const double k = number_param(view(params), "k", 2.0);
  auto owned = std::make_unique<Owned>();
  owned->names.emplace_back("y");
  WeaveNamed y{};
  y.name = bytes(owned->names.back());
  y.value.tag = WEAVE_FLOAT;
  y.value.number = x * k;
  owned->outputs.push_back(y);
  finish(out, std::move(owned), true);
}

}  // namespace

WEAVE_EXPORT const char* weave_node_revision(void) { return WEAVE_NODE_REVISION; }

WEAVE_EXPORT void weave_node_declarations(WeaveResult* out) {
  guarded(out, [&] { text_result(out, kDeclarations); });
}

WEAVE_EXPORT void weave_node_set_threads(uint32_t) {}

WEAVE_EXPORT void weave_node_compute(WeaveBytes kind, WeaveNamed* inputs, size_t count, WeaveBytes params,
                                     const WeaveBytes*, const WeaveHost*, WeaveResult* out) {
  guarded(out, [&] {
    if (view(kind) != kKind) throw std::runtime_error("no such kind in this library");
    compute(inputs, count, params, out);
  });
}

WEAVE_EXPORT void weave_node_compute_13(uint64_t, WeaveBytes kind, WeaveNamed* inputs, size_t count,
                                        WeaveBytes params, const WeaveBytes* state, const WeaveHost13* host,
                                        WeaveResult* out) {
  weave_node_compute(kind, inputs, count, params, state, host ? &host->base : nullptr, out);
}

WEAVE_EXPORT void weave_node_migrate(WeaveBytes, uint32_t, WeaveBytes, WeaveResult* out) {
  guarded(out, [&] { text_result(out, "state api 1 is the only one", false); });
}

WEAVE_EXPORT void weave_node_facts(WeaveBytes, WeaveNamed*, size_t, const WeaveBytes*, WeaveResult* out) {
  guarded(out, [&] { text_result(out, "{}"); });
}

WEAVE_EXPORT void weave_node_structure(WeaveBytes, WeaveBytes, const WeaveBytes*, WeaveResult* out) {
  guarded(out, [&] { text_result(out, "{}"); });
}

WEAVE_EXPORT void weave_node_on_action(WeaveBytes, uint64_t, WeaveBytes, WeaveBytes, WeaveNamed*, size_t,
                                       const WeaveBytes*, WeaveResult* out) {
  guarded(out, [&] { text_result(out, kNoEffects); });
}

WEAVE_EXPORT void weave_node_on_finished(WeaveBytes, uint64_t, WeaveBytes, WeaveNamed*, size_t, const WeaveBytes*,
                                         WeaveResult* out) {
  guarded(out, [&] { text_result(out, kNoEffects); });
}

WEAVE_EXPORT void weave_node_release_instance(uint64_t) {}

WEAVE_EXPORT void weave_node_release(WeaveResult* result) {
  if (!result) return;
  for (size_t i = 0; i < result->count; ++i) {
    WeaveValue& v = result->outputs[i].value;
    if (v.tag == WEAVE_ARRAY) {
      if (v.array.release) v.array.release(&v.array);
      if (v.schema.release) v.schema.release(&v.schema);
    }
  }
  delete static_cast<Owned*>(result->owner);
  std::memset(result, 0, sizeof *result);
}
