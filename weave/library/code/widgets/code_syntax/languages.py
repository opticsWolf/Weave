# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

code_syntax_languages — Language definitions and registry.
===========================================================================
Declarative language specs and lookup utilities. Safe for config loaders,
lsp bridges, and non-GUI subsystems.
"""
from __future__ import annotations
from dataclasses import dataclass, field
from typing import FrozenSet, Optional, Tuple, Dict


@dataclass(frozen=True)
class LanguageDefinition:
    """Declarative description of a language for the highlighter.

    Note on ``triple_string_delims``: the highlighter maps each entry to a
    distinct multi-line block-state by *index* (entry 0 → TRIPLE_DOUBLE,
    entry 1 → TRIPLE_SINGLE). Provide at most two entries; the actual
    delimiter strings are arbitrary.
    """
    name: str
    keywords:       FrozenSet[str] = field(default_factory=frozenset)
    builtins:       FrozenSet[str] = field(default_factory=frozenset)
    types:          FrozenSet[str] = field(default_factory=frozenset)
    constants:      FrozenSet[str] = field(default_factory=frozenset)
    self_keywords:  FrozenSet[str] = field(default_factory=frozenset)
    line_comment:        Optional[str] = None
    block_comment_start: Optional[str] = None
    block_comment_end:   Optional[str] = None
    string_delims:          Tuple[str, ...] = ('"', "'")
    triple_string_delims:   Tuple[str, ...] = ()    # see class docstring re: ordering
    template_literal_delim: Optional[str]   = None
    number_pattern:        Optional[str] = r'\b(?:0[xX][0-9a-fA-F_]+|0[oO][0-7_]+|0[bB][01_]+|\d[\d_]*\.?\d*(?:[eE][+-]?\d+)?)\b'
    decorator_pattern:     Optional[str] = None
    function_call_pattern: Optional[str] = r'\b([A-Za-z_]\w*)\s*(?=\()'
    function_def_pattern:  Optional[str] = None
    class_def_pattern:     Optional[str] = None
    operator_pattern:      Optional[str] = r'[+\-*/%=<>!&|^~?:]+'
    punctuation_pattern:   Optional[str] = r'[\{\}\(\)\[\];,\.]'
    case_sensitive: bool = True


# ── Built-in definitions ────────────────────────────────────────────────────
PYTHON_LANGUAGE = LanguageDefinition(
    name="python",
    keywords=frozenset({"and", "as", "assert", "async", "await", "break", "case", "class", "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "match", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with", "yield"}),
    builtins=frozenset({"abs", "all", "any", "ascii", "bin", "breakpoint", "callable", "chr", "classmethod", "compile", "delattr", "dir", "divmod", "enumerate", "eval", "exec", "filter", "format", "getattr", "globals", "hasattr", "hash", "help", "hex", "id", "input", "isinstance", "issubclass", "iter", "len", "locals", "map", "max", "memoryview", "min", "next", "oct", "open", "ord", "pow", "print", "property", "range", "repr", "reversed", "round", "setattr", "slice", "sorted", "staticmethod", "sum", "super", "vars", "zip", "__import__"}),
    types=frozenset({"bool", "bytearray", "bytes", "complex", "dict", "float", "frozenset", "int", "list", "object", "set", "str", "tuple", "type"}),
    constants=frozenset({"True", "False", "None", "Ellipsis", "NotImplemented"}),
    self_keywords=frozenset({"self", "cls"}),
    line_comment="#",
    string_delims=('"', "'"),
    triple_string_delims=('"""', "'''"),
    decorator_pattern=r'@\s*[A-Za-z_][A-Za-z0-9_.]*',
    function_def_pattern=r'\b(?:def|async\s+def)\s+([A-Za-z_]\w*)',
    class_def_pattern=r'\bclass\s+([A-Za-z_]\w*)',
)

JAVASCRIPT_LANGUAGE = LanguageDefinition(
    name="javascript",
    keywords=frozenset({"async", "await", "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete", "do", "else", "export", "extends", "finally", "for", "from", "function", "get", "if", "import", "in", "instanceof", "let", "new", "of", "return", "set", "static", "super", "switch", "throw", "try", "typeof", "var", "void", "while", "with", "yield"}),
    builtins=frozenset({"console", "document", "window", "global", "process", "require", "module", "exports", "Promise", "Array", "Object", "String", "Number", "Boolean", "JSON", "Math", "Date", "RegExp", "Error", "Map", "Set", "Symbol", "Proxy", "Reflect", "parseInt", "parseFloat", "isNaN", "isFinite"}),
    constants=frozenset({"true", "false", "null", "undefined", "NaN", "Infinity"}),
    self_keywords=frozenset({"this"}),
    line_comment="//",
    block_comment_start="/*", block_comment_end="*/",
    string_delims=('"', "'"),
    template_literal_delim="`",
    function_def_pattern=r'\bfunction\s+([A-Za-z_$][\w$]*)',
    class_def_pattern=r'\bclass\s+([A-Za-z_$][\w$]*)',
)

JSON_LANGUAGE = LanguageDefinition(
    name="json",
    keywords=frozenset(),
    constants=frozenset({"true", "false", "null"}),
    line_comment=None,
    string_delims=('"',),
    function_call_pattern=None,
    operator_pattern=None,
)

BASH_LANGUAGE = LanguageDefinition(
    name="bash",
    keywords=frozenset({"if", "then", "else", "elif", "fi", "case", "esac", "for", "select", "while", "until", "do", "done", "in", "function", "time", "coproc", "return", "exit", "break", "continue", "local", "export", "readonly", "declare", "typeset", "unset", "set", "shift", "trap"}),
    builtins=frozenset({"echo", "printf", "read", "cd", "pwd", "test", "true", "false", "source", "alias", "command", "type", "which", "eval", "exec", "kill", "wait", "jobs", "bg", "fg"}),
    line_comment="#",
    string_delims=('"', "'"),
    decorator_pattern=None,
    function_def_pattern=r'\b(?:function\s+)?([A-Za-z_][\w]*)\s*\(\s*\)',
    class_def_pattern=None,
    operator_pattern=r'[+\-*/%=<>!&|]+|\$\{?[A-Za-z_]\w*\}?',
)

C_LIKE_LANGUAGE = LanguageDefinition(
    name="c",
    keywords=frozenset({"auto", "break", "case", "const", "continue", "default", "do", "else", "enum", "extern", "for", "goto", "if", "inline", "register", "restrict", "return", "sizeof", "static", "struct", "switch", "typedef", "union", "volatile", "while", "_Alignas", "_Alignof", "_Atomic", "_Bool", "_Complex", "_Generic", "_Imaginary", "_Noreturn", "_Static_assert", "_Thread_local"}),
    types=frozenset({"char", "double", "float", "int", "long", "short", "signed", "unsigned", "void", "size_t", "ptrdiff_t", "int8_t", "int16_t", "int32_t", "int64_t", "uint8_t", "uint16_t", "uint32_t", "uint64_t", "bool", "wchar_t"}),
    constants=frozenset({"true", "false", "NULL"}),
    self_keywords=frozenset({"this"}),
    line_comment="//",
    block_comment_start="/*", block_comment_end="*/",
    string_delims=('"', "'"),
    decorator_pattern=None,
    function_def_pattern=None,
    class_def_pattern=r'\b(?:class|struct)\s+([A-Za-z_]\w*)',
)

CPP_LANGUAGE = LanguageDefinition(
    name="cpp",
    keywords=frozenset({"alignas", "alignof", "and", "and_eq", "asm", "atomic_cancel", "atomic_commit", "atomic_noexcept", "auto", "bitand", "bitor", "bool", "break", "case", "catch", "char", "char8_t", "char16_t", "char32_t", "class", "compl", "concept", "const", "consteval", "constexpr", "constinit", "const_cast", "continue", "co_await", "co_return", "co_yield", "decltype", "default", "delete", "do", "double", "dynamic_cast", "else", "enum", "explicit", "export", "extern", "false", "float", "for", "friend", "goto", "if", "inline", "int", "long", "mutable", "namespace", "new", "noexcept", "not", "not_eq", "nullptr", "operator", "or", "or_eq", "private", "protected", "public", "register", "reinterpret_cast", "requires", "return", "short", "signed", "sizeof", "static", "static_assert", "static_cast", "struct", "switch", "template", "this", "thread_local", "throw", "true", "try", "typedef", "typeid", "typename", "union", "unsigned", "using", "virtual", "void", "volatile", "wchar_t", "while", "xor", "xor_eq"}),
    types=frozenset({"bool", "char", "char8_t", "char16_t", "char32_t", "double", "float", "int", "long", "short", "signed", "unsigned", "void", "wchar_t", "size_t", "ptrdiff_t", "intptr_t", "uintptr_t", "int8_t", "int16_t", "int32_t", "int64_t", "uint8_t", "uint16_t", "uint32_t", "uint64_t", "nullptr_t"}),
    builtins=frozenset({"string", "vector", "map", "unordered_map", "set", "unordered_set", "list", "deque", "array", "tuple", "pair", "optional", "variant", "any", "function", "shared_ptr", "unique_ptr", "weak_ptr", "make_shared", "make_unique", "thread", "mutex", "lock_guard", "unique_lock", "condition_variable", "future", "promise", "async", "chrono", "iostream", "istream", "ostream", "ifstream", "ofstream", "stringstream", "cout", "cin", "cerr", "clog", "endl", "flush", "setw", "setprecision", "std", "bind", "ref", "cref", "move", "forward", "swap", "exchange", "min", "max", "clamp", "cmp", "ranges", "views", "span", "expected", "generator", "mdspan", "print", "println", "format", "vformat", "format_to", "format_args", "make_format_args", "format_string", "range_format"}),
    constants=frozenset({"true", "false", "nullptr"}),
    self_keywords=frozenset({"this"}),
    line_comment="//",
    block_comment_start="/*", block_comment_end="*/",
    string_delims=('"', "'"),
    decorator_pattern=r'\[\[\s*[a-zA-Z_:][\w:]*(?:\([^\]]*\))?\s*\]\]',
    class_def_pattern=r'\b(?:class|struct|enum|union|concept)\s+([A-Za-z_]\w*)',
)

TYPESCRIPT_LANGUAGE = LanguageDefinition(
    name="typescript",
    keywords=frozenset({"async", "await", "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete", "do", "else", "export", "extends", "finally", "for", "from", "function", "get", "if", "import", "in", "instanceof", "let", "new", "of", "return", "set", "static", "super", "switch", "throw", "try", "typeof", "var", "void", "while", "with", "yield", "abstract", "accessor", "as", "asserts", "declare", "enum", "global", "implements", "infer", "interface", "is", "keyof", "module", "namespace", "out", "override", "private", "protected", "public", "readonly", "satisfies", "type", "unknown", "using"}),
    builtins=frozenset({"console", "document", "window", "global", "process", "require", "module", "exports", "Promise", "Array", "Object", "String", "Number", "Boolean", "JSON", "Math", "Date", "RegExp", "Error", "Map", "Set", "Symbol", "Proxy", "Reflect", "parseInt", "parseFloat", "isNaN", "isFinite", "Record", "Partial", "Required", "Readonly", "Pick", "Omit", "Exclude", "Extract", "NonNullable", "Parameters", "ConstructorParameters", "ReturnType", "InstanceType", "ThisParameterType", "OmitThisParameter", "ThisType", "Uppercase", "Lowercase", "Capitalize", "Uncapitalize", "PropertyKey", "IterableIterator", "Iterator", "Iterable", "AsyncIterable", "AsyncIterableIterator", "PromiseLike", "ArrayLike", "ReadonlyArray", "ReadonlyMap", "ReadonlySet", "MapConstructor", "SetConstructor", "WeakMap", "WeakSet", "ArrayBuffer", "SharedArrayBuffer", "DataView", "Int8Array", "Uint8Array", "Uint8ClampedArray", "Int16Array", "Uint16Array", "Int32Array", "Uint32Array", "Float32Array", "Float64Array", "BigInt64Array", "BigUint64Array", "Atomics", "Intl", "encodeURI", "encodeURIComponent", "decodeURI", "decodeURIComponent", "escape", "unescape", "eval", "isInteger", "isSafeInteger"}),
    constants=frozenset({"true", "false", "null", "undefined", "NaN", "Infinity"}),
    self_keywords=frozenset({"this"}),
    line_comment="//",
    block_comment_start="/*", block_comment_end="*/",
    string_delims=('"', "'"),
    template_literal_delim="`",
    decorator_pattern=r'@\s*[A-Za-z_$][\w$]*',
    function_def_pattern=r'\bfunction\s+([A-Za-z_$][\w$]*)',
    class_def_pattern=r'\bclass\s+([A-Za-z_$][\w$]*)',
)

CSHARP_LANGUAGE = LanguageDefinition(
    name="csharp",
    keywords=frozenset({"abstract", "as", "base", "bool", "break", "byte", "case", "catch", "char", "checked", "class", "const", "continue", "decimal", "default", "delegate", "do", "double", "else", "enum", "event", "explicit", "extern", "false", "finally", "fixed", "float", "for", "foreach", "goto", "if", "implicit", "in", "int", "interface", "internal", "is", "lock", "long", "namespace", "new", "null", "object", "operator", "out", "override", "params", "private", "protected", "public", "readonly", "ref", "return", "sbyte", "sealed", "short", "sizeof", "stackalloc", "static", "string", "struct", "switch", "this", "throw", "true", "try", "typeof", "uint", "ulong", "unchecked", "unsafe", "ushort", "using", "virtual", "void", "volatile", "while", "add", "alias", "ascending", "async", "await", "by", "descending", "dynamic", "equals", "file", "from", "get", "global", "group", "init", "into", "join", "let", "nameof", "notnull", "on", "orderby", "partial", "record", "remove", "required", "scoped", "select", "set", "unmanaged", "value", "var", "when", "where", "with", "yield"}),
    types=frozenset({"bool", "byte", "sbyte", "char", "decimal", "double", "float", "int", "uint", "nint", "nuint", "long", "ulong", "short", "ushort", "object", "string", "dynamic", "void", "DateTime", "TimeSpan", "DateTimeOffset", "Guid", "Uri", "Version", "Task", "ValueTask", "Nullable", "Tuple", "ValueTuple"}),
    builtins=frozenset({"IEnumerable", "IQueryable", "ICollection", "IList", "IDictionary", "List", "Dictionary", "HashSet", "Queue", "Stack", "LinkedList", "ArrayList", "Hashtable", "SortedList", "SortedDictionary", "SortedSet", "ConcurrentBag", "ConcurrentQueue", "ConcurrentStack", "ConcurrentDictionary", "BlockingCollection", "Span", "ReadOnlySpan", "Memory", "ReadOnlyMemory", "Action", "Func", "Predicate", "Comparison", "Converter", "EventHandler", "Lazy", "Thread", "CancellationToken", "CancellationTokenSource", "SemaphoreSlim", "Mutex", "Monitor", "AutoResetEvent", "ManualResetEvent", "Interlocked", "Volatile", "Math", "Random", "Console", "StringBuilder", "Encoding", "Stream", "FileStream", "MemoryStream", "BufferedStream", "StreamReader", "StreamWriter", "BinaryReader", "BinaryWriter", "File", "Directory", "Path", "Environment", "Process", "StringComparer", "EqualityComparer", "Comparer", "HashCode", "BitConverter", "Buffer", "ArraySegment", "MemoryExtensions", "Exception", "ArgumentException", "ArgumentNullException", "InvalidOperationException", "NullReferenceException", "IndexOutOfRangeException", "KeyNotFoundException", "TimeoutException", "OperationCanceledException", "AggregateException", "ObjectDisposedException", "NotImplementedException", "FormatException", "OverflowException", "ArithmeticException", "DivideByZeroException", "IOException", "FileNotFoundException"}),
    constants=frozenset({"true", "false", "null", "default"}),
    self_keywords=frozenset({"this", "base"}),
    line_comment="//",
    block_comment_start="/*", block_comment_end="*/",
    string_delims=('"', "'"),
    decorator_pattern=r'\[\s*[A-Za-z_][\w]*(?:\([^\]]*\))?\s*\]',
    class_def_pattern=r'\b(?:class|struct|interface|enum|record)\s+([A-Za-z_]\w*)',
)

JAVA_LANGUAGE = LanguageDefinition(
    name="java",
    keywords=frozenset({"abstract", "assert", "boolean", "break", "byte", "case", "catch", "char", "class", "const", "continue", "default", "do", "double", "else", "enum", "extends", "final", "finally", "float", "for", "if", "goto", "implements", "import", "instanceof", "int", "interface", "long", "native", "new", "package", "private", "protected", "public", "return", "short", "static", "strictfp", "super", "switch", "synchronized", "this", "throw", "throws", "transient", "try", "void", "volatile", "while", "record", "sealed", "non-sealed", "permits", "var", "yield", "module", "open", "opens", "provides", "requires", "to", "transitive", "uses", "with", "exports"}),
    types=frozenset({"boolean", "byte", "char", "short", "int", "long", "float", "double", "void", "Object", "String", "Integer", "Long", "Double", "Float", "Boolean", "Character", "Byte", "Short", "Void", "Class", "Enum", "Record", "Throwable", "Exception", "Error", "RuntimeException"}),
    builtins=frozenset({"IllegalArgumentException", "IllegalStateException", "NullPointerException", "IndexOutOfBoundsException", "ArrayIndexOutOfBoundsException", "StringIndexOutOfBoundsException", "ArithmeticException", "ClassCastException", "UnsupportedOperationException", "NoSuchElementException", "ConcurrentModificationException", "InterruptedException", "IOException", "FileNotFoundException", "Iterable", "Collection", "List", "Set", "Map", "Queue", "Deque", "ArrayList", "LinkedList", "HashMap", "LinkedHashMap", "TreeMap", "HashSet", "LinkedHashSet", "TreeSet", "PriorityQueue", "ArrayDeque", "Vector", "Stack", "Hashtable", "Properties", "Collections", "Arrays", "Optional", "OptionalInt", "OptionalLong", "OptionalDouble", "Stream", "IntStream", "LongStream", "DoubleStream", "Collectors", "Comparator", "Comparable", "Function", "BiFunction", "Consumer", "BiConsumer", "Supplier", "Predicate", "BiPredicate", "UnaryOperator", "BinaryOperator", "Runnable", "Callable", "Future", "CompletableFuture", "Executor", "ExecutorService", "ThreadPoolExecutor", "ScheduledExecutorService", "Thread", "ThreadLocal", "Lock", "ReentrantLock", "ReadWriteLock", "Condition", "Semaphore", "CountDownLatch", "CyclicBarrier", "Phaser", "AtomicInteger", "AtomicLong", "AtomicBoolean", "AtomicReference", "StampedLock", "StringBuilder", "StringBuffer", "StringJoiner", "Formatter", "Scanner", "PrintStream", "PrintWriter", "InputStream", "OutputStream", "Reader", "Writer", "FileInputStream", "FileOutputStream", "FileReader", "FileWriter", "BufferedReader", "BufferedWriter", "ObjectInputStream", "ObjectOutputStream", "Serializable", "Path", "Paths", "Files", "URI", "URL", "URLConnection", "HttpURLConnection", "InetAddress", "Socket", "ServerSocket", "InetSocketAddress", "StandardCharsets", "Charset", "ByteBuffer", "CharBuffer", "Buffer", "Channel", "FileChannel", "Selector", "SelectionKey", "System", "Runtime", "Process", "ProcessBuilder", "Math", "Random", "SecureRandom", "UUID", "Date", "Calendar", "TimeZone", "Instant", "Duration", "Period", "LocalDate", "LocalTime", "LocalDateTime", "ZonedDateTime", "OffsetDateTime", "ZoneId", "ZoneOffset", "Clock", "DateTimeFormatter", "ChronoUnit", "DayOfWeek", "Month", "Year", "YearMonth", "MonthDay", "BigInteger", "BigDecimal", "MathContext", "RoundingMode", "Pattern", "Matcher", "Objects", "Ref", "Cleaner", "WeakReference", "SoftReference", "PhantomReference", "ReferenceQueue", "ClassLoader", "Package", "Module", "ModuleLayer", "Annotation", "Retention", "Target", "Documented", "Inherited", "Repeatable", "Override", "Deprecated", "SuppressWarnings", "SafeVarargs", "FunctionalInterface", "RetentionPolicy", "ElementType"}),
    constants=frozenset({"true", "false", "null"}),
    self_keywords=frozenset({"this", "super"}),
    line_comment="//",
    block_comment_start="/*", block_comment_end="*/",
    string_delims=('"', "'"),
    decorator_pattern=r'@\s*[A-Za-z_][\w]*(?:\([^\)]*\))?',
    class_def_pattern=r'\b(?:class|interface|enum|record|@interface)\s+([A-Za-z_]\w*)',
)

RUBY_LANGUAGE = LanguageDefinition(
    name="ruby",
    keywords=frozenset({"BEGIN", "END", "alias", "and", "begin", "break", "case", "class", "def", "defined?", "do", "else", "elsif", "end", "ensure", "false", "for", "if", "in", "module", "next", "nil", "not", "or", "redo", "rescue", "retry", "return", "self", "super", "then", "true", "undef", "unless", "until", "when", "while", "yield", "private", "protected", "public", "include", "extend", "prepend", "attr_reader", "attr_writer", "attr_accessor", "require", "require_relative", "load", "raise", "throw", "catch", "lambda", "proc", "block_given?", "loop", "open", "puts", "print", "p", "gets", "chomp", "gsub", "sub", "map", "select", "reject", "each", "inject", "reduce", "find", "detect", "collect", "sort", "split", "join", "strip", "length", "size", "empty?", "nil?", "is_a?", "kind_of?", "instance_of?", "respond_to?", "method_missing", "initialize", "new", "freeze", "dup", "clone", "tap", "yield_self"}),
    types=frozenset({"Integer", "Float", "String", "Symbol", "Array", "Hash", "Range", "Regexp", "Proc", "Lambda", "IO", "File", "Dir", "Time", "Date", "DateTime", "Struct", "Class", "Module", "Object", "BasicObject", "TrueClass", "FalseClass", "NilClass", "Exception", "StandardError", "ArgumentError", "NameError", "NoMethodError", "RuntimeError", "TypeError", "IndexError", "KeyError", "IOError", "EOFError", "SystemCallError", "Errno", "Thread", "Fiber", "Mutex", "Encoding", "Enumerator", "Comparable", "Kernel", "Binding", "Method", "UnboundMethod", "Data"}),
    constants=frozenset({"true", "false", "nil", "__LINE__", "__FILE__", "__ENCODING__", "__dir__"}),
    self_keywords=frozenset({"self"}),
    line_comment="#",
    string_delims=('"', "'", "`"),
    decorator_pattern=None,
    function_def_pattern=r'\bdef\s+([A-Za-z_]\w*[!?=]?)',
    class_def_pattern=r'\b(?:class|module)\s+([A-Z][A-Za-z0-9_]*)',
    operator_pattern=r'[+\-*/%=<>!&|^~?:]+|\.{2,3}|=>|::|<=>|===|\[\]=?',
)

ELIXIR_LANGUAGE = LanguageDefinition(
    name="elixir",
    keywords=frozenset({"def", "defp", "defmodule", "defprotocol", "defimpl", "defmacro", "defmacrop", "defdelegate", "defexception", "defstruct", "defguard", "defguardp", "fn", "do", "end", "if", "unless", "else", "cond", "case", "try", "catch", "rescue", "after", "raise", "throw", "receive", "send", "spawn", "spawn_link", "spawn_monitor", "self", "nil", "true", "false", "when", "and", "or", "not", "in", "with", "for", "quote", "unquote", "unquote_splicing", "alias", "require", "import", "use", "super", "behaviour", "type", "opaque", "spec", "callback", "macrocallback", "optional_callbacks", "impl", "derive", "enforce_keys", "module_attribute", "vsn", "compile", "dialyzer", "on_load", "on_definition", "before_compile", "after_compile", "external_resource", "file", "line"}),
    types=frozenset({"any", "none", "pid", "port", "reference", "atom", "map", "tuple", "list", "integer", "float", "boolean", "binary", "bitstring", "fun", "function", "struct", "module", "keyword", "charlist", "String.t", "integer()", "float()", "boolean()", "binary()", "bitstring()", "list()", "tuple()", "map()", "atom()", "pid()", "port()", "reference()", "function()", "any()", "none()", "struct()", "module()", "keyword()", "charlist()", "String.t()", "non_neg_integer", "pos_integer", "neg_integer"}),
    builtins=frozenset({"abs", "ceil", "floor", "max", "min", "round", "trunc", "float", "div", "rem", "node", "length", "tuple_size", "map_size", "byte_size", "bit_size", "elem", "put_elem", "hd", "tl", "map", "filter", "reduce", "apply", "inspect", "IO", "Enum", "List", "Map", "String", "Atom", "Integer", "Float", "Kernel", "Process", "GenServer", "Supervisor", "Application", "Agent", "Task", "Stream", "Keyword", "Range", "Regex", "Date", "Time", "DateTime", "NaiveDateTime", "Calendar", "URI", "Path", "File", "Dir", "System", "Code", "Macro", "Module", "Function", "Record", "Set", "Bag", "Ets", "Dets", "Mnesia", "ExUnit", "Phoenix", "Plug", "Ecto", "NimbleParsec", "Jason", "Poison", "HTTPoison", "Finch", "Req", "Mint", "Bandit", "Cowboy", "Telemetry", "Logger", "Config", "Mix", "Hex", "IEx", "Node", "Registry", "DynamicSupervisor", "PartitionSupervisor", "Task.Supervisor", "GenStage", "Flow", "Broadway", "NimblePool", "NimbleOptions", "NimbleCSV", "NimbleTOTP", "NimbleStrftime"}),
    constants=frozenset({"true", "false", "nil"}),
    self_keywords=frozenset({"self", "__MODULE__", "__DIR__", "__ENV__", "__CALLER__", "__STACKTRACE__"}),
    line_comment="#",
    string_delims=('"', "'"),
    triple_string_delims=('"""', "'''"),
    decorator_pattern=r'@\s*[a-zA-Z_]\w*',
    function_def_pattern=r'\b(?:def|defp|defmacro|defmacrop|defguard|defguardp)\s+([a-zA-Z_]\w*[!?]?)',
    class_def_pattern=r'\bdefmodule\s+([A-Z][A-Za-z0-9_]*(?:\.[A-Z][A-Za-z0-9_]*)*)',
    operator_pattern=r'[+\-*/%=<>!&|^~?:]+|\.{2,3}|=>|::|<<>>|<->|\|>|~>|<<~|<~>|<~',
)

RUST_LANGUAGE = LanguageDefinition(
    name="rust",
    keywords=frozenset({"as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type", "union", "unsafe", "use", "where", "while", "abstract", "become", "box", "do", "final", "macro", "override", "priv", "typeof", "unsized", "virtual", "yield", "try"}),
    types=frozenset({"bool", "char", "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32", "f64", "str", "String", "Vec", "Option", "Result", "Box", "Rc", "Arc", "Cell", "RefCell", "Mutex", "RwLock", "HashMap", "BTreeMap", "HashSet", "BTreeSet", "VecDeque", "LinkedList", "BinaryHeap", "Cow", "Pin", "PhantomData", "MaybeUninit", "ManuallyDrop"}),
    builtins=frozenset({"Drop", "Clone", "Copy", "Default", "Debug", "Display", "PartialEq", "Eq", "PartialOrd", "Ord", "Hash", "Send", "Sync", "Sized", "Fn", "FnMut", "FnOnce", "Deref", "DerefMut", "AsRef", "AsMut", "Into", "From", "TryInto", "TryFrom", "Iterator", "IntoIterator", "FromIterator", "Extend", "format", "println", "print", "eprintln", "eprint", "panic", "assert", "assert_eq", "assert_ne", "debug_assert", "vec", "mem", "std", "core", "alloc", "Some", "None", "Ok", "Err", "true", "false"}),
    constants=frozenset({"true", "false"}),
    self_keywords=frozenset({"self", "Self"}),
    line_comment="//",
    block_comment_start="/*", block_comment_end="*/",
    string_delims=('"', "'"),
    decorator_pattern=r'#!?\s*\[\s*[a-zA-Z_]\w*(?:\([^\]]*\))?\s*\]',
    function_def_pattern=r'\bfn\s+([a-zA-Z_]\w*)',
    class_def_pattern=r'\b(?:struct|enum|trait|union|type)\s+(?:[a-zA-Z0-9_<>:\s]+\s+for\s+)?([A-Z][a-zA-Z0-9_]*)',
    operator_pattern=r'[+\-*/%=<>!&|^~?:]+|\.{2,3}|=>|::|<<|>>',
)

SHELL_LANGUAGE = LanguageDefinition(
    name="shell",
    keywords=frozenset({"if", "then", "else", "elif", "fi", "case", "esac", "for", "select", "while", "until", "do", "done", "in", "function", "time", "coproc", "return", "exit", "break", "continue", "local", "export", "readonly", "declare", "typeset", "unset", "set", "shift", "trap", "source", "alias", "unalias", "eval", "exec", "kill", "wait", "jobs", "bg", "fg", "disown", "suspend", "logout", "umask", "ulimit", "times", "pwd", "cd", "pushd", "popd", "dirs", "echo", "printf", "read", "test", "true", "false", "getopts", "hash", "help", "history", "let", "mapfile", "readarray", "shopt", "type", "bind", "builtin", "caller", "command", "compgen", "complete", "compopt", "enable", "fc"}),
    builtins=frozenset({
        # Core shell builtins
        "echo", "printf", "read", "cd", "pwd", "test", "true", "false",
        "source", "alias", "command", "type", "which", "eval", "exec",
        "kill", "wait", "jobs", "bg", "fg", "disown", "suspend", "logout",
        "umask", "ulimit", "times", "getopts", "hash", "help", "history",
        "let", "mapfile", "readarray", "shopt", "bind", "builtin", "enable",
        "compgen", "complete", "compopt", "caller", "unalias", "declare",
        "typeset", "readonly", "local", "export", "unset", "set", "shift",
        "trap", "return", "exit", "break", "continue", "function", "time",
        "coproc", "select", "if", "then", "else", "elif", "fi", "case",
        "esac", "for", "while", "until", "do", "done", "in",
        # File & text utilities
        "cat", "ls", "grep", "sed", "awk", "find", "xargs", "cut", "sort",
        "uniq", "head", "tail", "wc", "chmod", "chown", "mkdir", "rm",
        "cp", "mv", "touch", "ln", "df", "du", "tar", "gzip", "gunzip",
        "zip", "unzip", "bzip2", "xz", "7z", "dd", "rsync", "scp",
        # Process & system monitoring
        "ps", "top", "htop", "killall", "pgrep", "pkill", "uptime", "w",
        "who", "whoami", "last", "lastb", "uname", "hostname", "hostnamectl",
        "systemctl", "service", "init", "journalctl", "dmesg", "sysctl",
        # Network tools
        "curl", "wget", "ssh", "ssh-keygen", "ssh-copy-id", "ssh-agent",
        "ssh-add", "ping", "traceroute", "nslookup", "dig",
        "host", "whois", "netstat", "ss", "ip", "ifconfig", "route",
        "nc", "netcat", "nmap", "tcpdump", "iptables", "ufw",
        # Development & build tools
        "git", "docker", "kubectl", "make", "cmake", "ninja", "gcc", "g++",
        "clang", "python", "python3", "node", "npm", "yarn", "pip", "pip3",
        "gem", "bundle", "rake", "cargo", "rustc", "go", "java", "javac",
        "mvn", "gradle", "dotnet", "ruby", "perl", "php", "lua",
        # Editors & pagers
        "vim", "nvim", "emacs", "nano", "less", "more", "man", "info",
        "clear", "reset",
        # Disk & filesystem
        "fdisk", "mkfs", "fsck", "lvm", "blkid", "lsblk", "ncdu", "tree",
        "locate", "updatedb", "mlocate", "plocate", "whereis", "whatis",
        "apropos", "mount", "umount", "mkswap", "swapon", "swapoff",
        # Security & crypto
        "sudo", "su", "passwd", "chsh", "chfn", "useradd", "usermod",
        "userdel", "groupadd", "groupmod", "groupdel", "id", "openssl",
        "gpg", "gpg2", "pass",
        # Scheduling & logging
        "crontab", "at", "batch", "logger",
        # Module & kernel management
        "modprobe", "lsmod", "insmod", "rmmod", "depmod", "mkinitramfs",
        "update-grub", "grub-install", "parted", "gparted",
        # Advanced I/O & concurrency
        "ionice", "nice", "strace", "ltrace", "lsof", "fuser",
        "inotifywait", "inotifywatch",
    }),
    line_comment="#",
    string_delims=('"', "'"),
    decorator_pattern=None,
    function_def_pattern=r'\b(?:function\s+)?([A-Za-z_][\w]*)\s*\(\s*\)',
    class_def_pattern=None,
    operator_pattern=r'[+\-*/%=<>!&|]+|\$\{?[A-Za-z_]\w*\}?|\[\[|\]\]|\|\||&&|;;',
)


# ── Registry ────────────────────────────────────────────────────────────────
_LANGUAGES: Dict[str, LanguageDefinition] = {
    "python":     PYTHON_LANGUAGE, "py": PYTHON_LANGUAGE, "pyi": PYTHON_LANGUAGE,
    "javascript": JAVASCRIPT_LANGUAGE, "js": JAVASCRIPT_LANGUAGE,
    "typescript": TYPESCRIPT_LANGUAGE, "ts": TYPESCRIPT_LANGUAGE, "tsx": TYPESCRIPT_LANGUAGE, "mts": TYPESCRIPT_LANGUAGE,
    "json":       JSON_LANGUAGE,
    "bash":       BASH_LANGUAGE,
    "shell":      SHELL_LANGUAGE, "sh": SHELL_LANGUAGE, "zsh": SHELL_LANGUAGE, "fish": SHELL_LANGUAGE, "ksh": SHELL_LANGUAGE, "csh": SHELL_LANGUAGE, "tcsh": SHELL_LANGUAGE,
    "c":          C_LIKE_LANGUAGE, "h": C_LIKE_LANGUAGE,
    "cpp":        CPP_LANGUAGE, "c++": CPP_LANGUAGE, "hpp": CPP_LANGUAGE, "cc": CPP_LANGUAGE, "hh": CPP_LANGUAGE, "cxx": CPP_LANGUAGE, "hxx": CPP_LANGUAGE,
    "csharp":     CSHARP_LANGUAGE, "cs": CSHARP_LANGUAGE,
    "java":       JAVA_LANGUAGE,
    "ruby":       RUBY_LANGUAGE, "rb": RUBY_LANGUAGE, "erb": RUBY_LANGUAGE, "gemspec": RUBY_LANGUAGE,
    "elixir":     ELIXIR_LANGUAGE, "ex": ELIXIR_LANGUAGE, "exs": ELIXIR_LANGUAGE,
    "rust":       RUST_LANGUAGE, "rs": RUST_LANGUAGE,
}

def register_language(lang: LanguageDefinition, *aliases: str) -> None:
    _LANGUAGES[lang.name.lower()] = lang
    for alias in aliases:
        _LANGUAGES[alias.lower()] = lang

def get_language(name: str) -> Optional[LanguageDefinition]:
    return _LANGUAGES.get(name.lower()) if name else None

def detect_language_from_filename(filename: str) -> Optional[LanguageDefinition]:
    if not filename:
        return None
    lower = filename.lower()
    _EXT_MAP = {
        ".py": "python", ".pyw": "python", ".pyi": "python",
        ".js": "javascript", ".jsx": "javascript", ".mjs": "javascript",
        ".ts": "typescript", ".tsx": "typescript", ".mts": "typescript",
        ".json": "json",
        ".sh": "shell", ".bash": "bash", ".zsh": "shell", ".fish": "shell", ".ksh": "shell", ".csh": "shell", ".tcsh": "shell",
        ".c": "c", ".h": "c",
        ".cpp": "cpp", ".hpp": "cpp", ".cc": "cpp", ".hh": "cpp", ".cxx": "cpp", ".hxx": "cpp",
        ".cs": "csharp",
        ".java": "java",
        ".rb": "ruby", ".erb": "ruby", ".gemspec": "ruby",
        ".ex": "elixir", ".exs": "elixir",
        ".rs": "rust",
    }
    for ext, key in _EXT_MAP.items():
        if lower.endswith(ext):
            return _LANGUAGES.get(key)
    return None
