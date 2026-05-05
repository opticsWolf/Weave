"""Smoke tests for MarkdownConverter — covers the bug fixes and new features."""

from markdown_converter import MarkdownConverter

md = MarkdownConverter()

CASES = [
    # --- Headers --------------------------------------------------------
    ("# Hello",                      "<h1>Hello</h1>"),
    ("###  Spaced  ",                "<h3>Spaced</h3>"),
    ("## Closing ##",                "<h2>Closing</h2>"),
    ("Title\n=====",                 "<h1>Title</h1>"),
    ("Subtitle\n-----",              "<h2>Subtitle</h2>"),

    # --- Setext / HR disambiguation ------------------------------------
    # A line of dashes after blank line is an HR, not a setext H2.
    ("Para.\n\n---",                 "<p>Para.</p>\n<hr />"),
    # Three asterisks is HR.
    ("***",                          "<hr />"),

    # --- Original infinite-loop case -----------------------------------
    ("para 1\n\n\npara 2",           "<p>para 1</p>\n<p>para 2</p>"),

    # --- Inline ---------------------------------------------------------
    ("**bold** and *em*",            "<p><strong>bold</strong> and <em>em</em></p>"),
    ("intra_word_underscores",       "<p>intra_word_underscores</p>"),
    ("Use `x = 1` here.",            "<p>Use <code>x = 1</code> here.</p>"),
    ("~~gone~~",                     "<p><del>gone</del></p>"),

    # --- Autolink (the original bug) -----------------------------------
    ("<https://x.com>",              '<p><a href="https://x.com">https://x.com</a></p>'),
    ("<a@b.com>",                    '<p><a href="mailto:a@b.com">a@b.com</a></p>'),

    # --- HTML escaping --------------------------------------------------
    ("<script>x</script>",           "<p>&lt;script&gt;x&lt;/script&gt;</p>"),
    ("a & b",                        "<p>a &amp; b</p>"),
    # Existing entities preserved.
    ("a &amp; b",                    "<p>a &amp; b</p>"),

    # --- Links / images / titles ---------------------------------------
    ('[x](u "t")',                   '<p><a href="u" title="t">x</a></p>'),
    ('![alt](img.png "T")',          '<p><img src="img.png" alt="alt" title="T" /></p>'),

    # --- Reference links ------------------------------------------------
    ("[hello][r]\n\n[r]: /h",        '<p><a href="/h">hello</a></p>'),
    ("[hello][]\n\n[hello]: /h",     '<p><a href="/h">hello</a></p>'),

    # --- Code blocks ----------------------------------------------------
    ("```py\nx = 1\n```",
     '<pre><code class="language-py">x = 1</code></pre>'),
    ("```\n<tag>\n```",
     '<pre><code>&lt;tag&gt;</code></pre>'),

    # --- Lists ----------------------------------------------------------
    ("- a\n- b",                     "<ul>\n<li>a</li>\n<li>b</li>\n</ul>"),
    ("1. a\n2. b",                   "<ol>\n<li>a</li>\n<li>b</li>\n</ol>"),
    ("3. a\n4. b",                   '<ol start="3">\n<li>a</li>\n<li>b</li>\n</ol>'),

    # --- Task lists -----------------------------------------------------
    ("- [ ] todo\n- [x] done",
     '<ul>\n<li><input type="checkbox" disabled> todo</li>\n'
     '<li><input type="checkbox" disabled checked> done</li>\n</ul>'),

    # --- Blockquote -----------------------------------------------------
    ("> hi\n> there",                "<blockquote>\n<p>hi\nthere</p>\n</blockquote>"),

    # --- Tables ---------------------------------------------------------
    ("| A | B |\n|---|---|\n| 1 | 2 |",
     "<table>\n<thead>\n<tr><th>A</th><th>B</th></tr>\n</thead>\n"
     "<tbody>\n<tr><td>1</td><td>2</td></tr>\n</tbody>\n</table>"),
    ("| L | C | R |\n|:--|:-:|--:|\n| a | b | c |",
     '<table>\n<thead>\n<tr>'
     '<th style="text-align:left">L</th>'
     '<th style="text-align:center">C</th>'
     '<th style="text-align:right">R</th></tr>\n</thead>\n'
     '<tbody>\n<tr>'
     '<td style="text-align:left">a</td>'
     '<td style="text-align:center">b</td>'
     '<td style="text-align:right">c</td></tr>\n</tbody>\n</table>'),

    # --- Hard breaks ----------------------------------------------------
    ("line1  \nline2",               "<p>line1<br />\nline2</p>"),
    ("line1\\\nline2",               "<p>line1<br />\nline2</p>"),
]


def run() -> None:
    fails = 0
    for i, (src, expected) in enumerate(CASES, 1):
        got = md.convert(src).strip()
        if got != expected:
            fails += 1
            print(f"FAIL #{i}")
            print(f"  src     : {src!r}")
            print(f"  expected: {expected!r}")
            print(f"  got     : {got!r}")
    print(f"\n{len(CASES) - fails}/{len(CASES)} passed")
    if fails:
        raise SystemExit(1)


if __name__ == '__main__':
    run()