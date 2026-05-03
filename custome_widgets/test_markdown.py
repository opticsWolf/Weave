import sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).parent.resolve()))


import pytest
from markdown_converter import MarkDownConverter

# ---------------------------------------------------------------------------
# Parameterized Smoke Tests
# ---------------------------------------------------------------------------

CASES = [
    # --- Headers ---
    ("# Hello", "<h1>Hello</h1>"),
    ("###  Spaced  ", "<h3>Spaced</h3>"),
    ("## Closing ##", "<h2>Closing</h2>"),
    ("Title\n=====", "<h1>Title</h1>"),
    ("Subtitle\n-----", "<h2>Subtitle</h2>"),

    # --- Setext / HR disambiguation ---
    ("Para.\n\n---", "<p>Para.</p>\n<hr />"),
    ("***", "<hr />"),

    # --- Infinite-loop bug fix case ---
    ("para 1\n\n\npara 2", "<p>para 1</p>\n<p>para 2</p>"),

    # --- Inline ---
    ("**bold** and *em*", "<p><strong>bold</strong> and <em>em</em></p>"),
    ("intra_word_underscores", "<p>intra_word_underscores</p>"),
    ("Use `x = 1` here.", "<p>Use <code>x = 1</code> here.</p>"),
    ("~~gone~~", "<p><del>gone</del></p>"),

    # --- Autolink ---
    ("<https://x.com>", '<p><a href="https://x.com">https://x.com</a></p>'),
    ("<a@b.com>", '<p><a href="mailto:a@b.com">a@b.com</a></p>'),

    # --- HTML escaping (Default Safe Mode) ---
    ("<script>x</script>", "<p>&lt;script&gt;x&lt;/script&gt;</p>"),
    ("a & b", "<p>a &amp; b</p>"),
    ("a &amp; b", "<p>a &amp; b</p>"),

    # --- Links / images / titles ---
    ('[x](u "t")', '<p><a href="u" title="t">x</a></p>'),
    ('![alt](img.png "T")', '<p><img src="img.png" alt="alt" title="T" /></p>'),

    # --- Reference links ---
    ("[hello][r]\n\n[r]: /h", '<p><a href="/h">hello</a></p>'),
    ("[hello][]\n\n[hello]: /h", '<p><a href="/h">hello</a></p>'),

    # --- Code blocks ---
    ("```py\nx = 1\n```", '<pre><code class="language-py">x = 1</code></pre>'),
    ("```\n<tag>\n```", '<pre><code>&lt;tag&gt;</code></pre>'),

    # --- Lists ---
    ("- a\n- b", "<ul>\n<li>a</li>\n<li>b</li>\n</ul>"),
    ("1. a\n2. b", "<ol>\n<li>a</li>\n<li>b</li>\n</ol>"),
    ("3. a\n4. b", '<ol start="3">\n<li>a</li>\n<li>b</li>\n</ol>'),

    # --- Task lists ---
    ("- [ ] todo\n- [x] done",
     '<ul>\n<li><input type="checkbox" disabled> todo</li>\n'
     '<li><input type="checkbox" disabled checked> done</li>\n</ul>'),

    # --- Blockquote ---
    ("> hi\n> there", "<blockquote>\n<p>hi\nthere</p>\n</blockquote>"),

    # --- Tables ---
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

    # --- Hard breaks (Default settings) ---
    ("line1  \nline2", "<p>line1<br />\nline2</p>"),
    ("line1\\\nline2", "<p>line1<br />\nline2</p>"),
]

@pytest.mark.parametrize("source, expected", CASES)
def test_markdown_core_cases(source, expected):
    """Test the core suite of markdown parsing rules."""
    converter = MarkDownConverter()
    assert converter.convert(source).strip() == expected

# ---------------------------------------------------------------------------
# Advanced & Edge Case Tests
# ---------------------------------------------------------------------------

ADVANCED_CASES = [
    # --- Headers: Edge Cases ---
    ("####### Too many hashes", "<p>####### Too many hashes</p>"), # Max is h6
    ("#", "<h1></h1>"), # Empty header

    # --- Nested Emphasis ---
    ("***Bold and italic***", "<p><strong><em>Bold and italic</em></strong></p>"),
    ("**Bold *with italic* inside**", "<p><strong>Bold <em>with italic</em> inside</strong></p>"),

    # --- Escaping & Backslashes ---
    (r"\*not italic\*", "<p>*not italic*</p>"),
    (r"\[not a link\](/foo)", "<p>[not a link](/foo)</p>"),
    (r"Escaped \\ backslash", "<p>Escaped \\ backslash</p>"),

    # --- Loose vs. Tight Lists ---
    # Tight list (no blank lines between items -> no <p> tags)
    ("- one\n- two", "<ul>\n<li>one</li>\n<li>two</li>\n</ul>"),
    # Loose list (blank line between items -> gets <p> tags)
    ("- one\n\n- two", "<ul>\n<li>\n<p>one</p>\n</li>\n<li>\n<p>two</p>\n</li>\n</ul>"),

    # --- Nested Lists ---
    ("- a\n  - b\n    - c", 
     "<ul>\n<li>a\n<ul>\n<li>b\n<ul>\n<li>c</li>\n</ul>\n</li>\n</ul>\n</li>\n</ul>"),

    # --- Mixed Lists (Should not combine) ---
    ("- unordered\n1. ordered", 
     "<ul>\n<li>unordered</li>\n</ul>\n<ol>\n<li>ordered</li>\n</ol>"),

    # --- Tables: Escaped Pipes and Malformed Rows ---
    # Escaped pipe inside a table cell shouldn't break the column
    ("| Math | Func |\n|---|---|\n| `A \\| B` | bitwise |",
     "<table>\n<thead>\n<tr><th>Math</th><th>Func</th></tr>\n</thead>\n"
     "<tbody>\n<tr><td><code>A | B</code></td><td>bitwise</td></tr>\n</tbody>\n</table>"),
    # Missing columns in a row (should pad with empty cells)
    ("| 1 | 2 | 3 |\n|---|---|---|\n| a | b |",
     "<table>\n<thead>\n<tr><th>1</th><th>2</th><th>3</th></tr>\n</thead>\n"
     "<tbody>\n<tr><td>a</td><td>b</td><td></td></tr>\n</tbody>\n</table>"),

    # --- Indented Code Blocks ---
    # Paragraph interrupted by indentation (CommonMark says this is NOT code, needs a blank line first)
    ("Paragraph\n    Not code", "<p>Paragraph\nNot code</p>"),
    # Valid indented code block
    ("Paragraph\n\n    Is code", "<p>Paragraph</p>\n<pre><code>Is code</code></pre>"),

    # --- Nested Blockquotes ---
    ("> outer\n> > inner", 
     "<blockquote>\n<p>outer</p>\n<blockquote>\n<p>inner</p>\n</blockquote>\n</blockquote>"),

    # --- Unmatched Reference Links ---
    # If the reference doesn't exist, it should render as literal text
    ("[this link][does_not_exist]", "<p>[this link][does_not_exist]</p>"),
]

@pytest.mark.parametrize("source, expected", ADVANCED_CASES)
def test_markdown_advanced_cases(source, expected):
    """Test edge cases, nested structures, and strict CommonMark behaviors."""
    converter = MarkDownConverter()
    assert converter.convert(source).strip() == expected

# ---------------------------------------------------------------------------
# Configuration Flag Tests
# ---------------------------------------------------------------------------

def test_safe_mode_disabled():
    """Test that safe_mode=False allows raw HTML to pass through."""
    converter = MarkDownConverter(safe_mode=False)
    source = "<script>alert('XSS')</script>"
    expected = "<p><script>alert('XSS')</script></p>"
    assert converter.convert(source).strip() == expected

def test_hard_breaks_enabled():
    """Test that hard_breaks=True converts standard newlines to <br />."""
    converter = MarkDownConverter(hard_breaks=True)
    source = "line1\nline2\nline3"
    expected = "<p>line1<br />\nline2<br />\nline3</p>"
    assert converter.convert(source).strip() == expected

def test_callable_instance():
    """Test the __call__ magic method integration."""
    converter = MarkDownConverter()
    source = "**bold**"
    expected = "<p><strong>bold</strong></p>"
    assert converter(source).strip() == expected

def test_invalid_input_type():
    """Ensure the converter properly raises a TypeError on non-string inputs."""
    converter = MarkDownConverter()
    with pytest.raises(TypeError, match="Input must be a string"):
        converter.convert(["not", "a", "string"])

# ---------------------------------------------------------------------------
# Execution Block
# ---------------------------------------------------------------------------

if __name__ == "__main__":
    import sys
    # Runs pytest on this specific file with verbose output
    sys.exit(pytest.main(["-v", __file__]))