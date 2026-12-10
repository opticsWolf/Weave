"""How many GPUI functions can reach the whole WeaveWindow, per file and kind.

A function is window-coupled when it is a `WeaveWindow` method, takes a
`WeaveWindow` borrow as a parameter, or is a method of a struct whose fields
hold a `WeaveWindow` borrow (`struct X<'a> { w: &'a mut WeaveWindow }`).
Usage: win_coupling.py <apps/weave-gpui/src dir>
"""
import os
import re
import sys

src = sys.argv[1]
FN = re.compile(r"^\s*(?:pub(?:\([a-z]+\))?\s+)?(?:async\s+)?fn\s+([a-z_0-9]+)")
IMPL = re.compile(r"^impl(?:<[^>]*>)?\s+(?:[A-Za-z_:<>' ,]+\s+for\s+)?([A-Za-z_]+)")
STRUCT = re.compile(r"^\s*(?:pub(?:\([a-z]+\))?\s+)?struct\s+([A-Za-z_]+)(?:<[^>]*>)?\s*\{")

# Structs that carry a WeaveWindow borrow.
carriers = set()
texts = {}
for name in sorted(os.listdir(src)):
    if not name.endswith(".rs"):
        continue
    with open(os.path.join(src, name), encoding="utf-8") as f:
        texts[name] = f.read().split("\n")
for name, lines in texts.items():
    cur = None
    for line in lines:
        m = STRUCT.match(line)
        if m:
            cur = m.group(1)
            continue
        if cur and line.strip().startswith("}"):
            cur = None
            continue
        if cur and re.search(r"&('[a-z]+ )?(mut )?WeaveWindow\b", line):
            carriers.add(cur)

print("structs carrying a WeaveWindow borrow:", sorted(carriers))
total = {"method": 0, "param": 0, "carrier": 0, "free": 0}
print(f"{'file':20s} {'WW method':>9s} {'WW param':>9s} {'carrier':>8s} {'other':>6s}")
for name, lines in texts.items():
    counts = {"method": 0, "param": 0, "carrier": 0, "free": 0}
    impl = None
    depth_at_impl = None
    in_tests = False
    for i, line in enumerate(lines):
        if re.match(r"^\s*#\[cfg\(test\)\]", line):
            in_tests = True
        if in_tests:
            continue
        m = IMPL.match(line)
        if m:
            impl = m.group(1)
            continue
        if line.startswith("}"):
            impl = None
        m = FN.match(line)
        if not m:
            continue
        # Signature: from here to the first line holding '{' or ';'.
        sig = []
        for j in range(i, min(i + 30, len(lines))):
            sig.append(lines[j])
            if "{" in lines[j] or lines[j].rstrip().endswith(";"):
                break
        sig = " ".join(sig)
        if impl == "WeaveWindow":
            counts["method"] += 1
        elif re.search(r":\s*&('[a-z]+ )?(mut )?WeaveWindow\b", sig):
            counts["param"] += 1
        elif impl in carriers:
            counts["carrier"] += 1
        else:
            counts["free"] += 1
    for k in total:
        total[k] += counts[k]
    if counts["method"] or counts["param"] or counts["carrier"]:
        print(f"{name:20s} {counts['method']:9d} {counts['param']:9d} {counts['carrier']:8d} {counts['free']:6d}")
print(f"{'TOTAL':20s} {total['method']:9d} {total['param']:9d} {total['carrier']:8d} {total['free']:6d}")
print("window-coupled functions:", total["method"] + total["param"] + total["carrier"])
