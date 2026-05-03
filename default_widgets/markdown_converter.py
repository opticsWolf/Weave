"""A fast, pragmatic Markdown -> HTML converter.

Implements the common subset of CommonMark plus selected GitHub Flavored
Markdown (GFM) extensions: tables, strikethrough, task lists, and
fenced code blocks. Intentionally not spec-perfect; optimized for clarity
and predictable O(N) performance on typical documents.

Key changes from the original:

* Fixes an infinite loop on stand-alone blank lines outside of any block.
* Fixes setext-vs-HR ambiguity (a line of dashes is no longer mistaken
  for an H2 underline when the preceding line is a list item, etc.).
* Fixes the autolink output bug that produced ``href="<url>"``.
* Fixes the list-item regex that mis-stripped markers and lost a leading
  space.
* Properly escapes inline text (``<``, ``>``, ``&``) so user-supplied
  content cannot break HTML structure unless ``safe_mode=False``.

New features:

* GFM tables with column alignment (``:---``, ``---:``, ``:---:``).
* Strikethrough (``~~text~~``).
* Task lists (``- [ ]`` / ``- [x]``).
* Reference-style links and images (``[text][ref]`` + ``[ref]: url "title"``).
* Inline link/image titles (``[text](url "title")``).
* Hard line breaks via two trailing spaces or a backslash, plus an
  optional ``hard_breaks=True`` mode that converts every newline.
* Email autolinks.
* Ordered lists honor their ``start`` attribute.
* Loose vs. tight list detection (loose items get ``<p>`` wrappers).
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Dict, List, Match, Optional, Tuple


@dataclass(frozen=True)
class _LinkRef:
    url: str
    title: Optional[str] = None


class MarkDownConverter:
    """Convert Markdown text to HTML.

    Args:
        safe_mode: If True (default), escape ``<``, ``>``, and bare ``&``
            in text spans so raw HTML in input is rendered as text rather
            than executed.
        hard_breaks: If True, every newline inside a paragraph becomes a
            ``<br />``. Defaults to False (CommonMark behavior: newlines
            are spaces; a hard break requires two trailing spaces or a
            trailing backslash).
    """

    # ------------------------------------------------------------------ init

    def __init__(self, *, safe_mode: bool = True, hard_breaks: bool = False) -> None:
        self.safe_mode = safe_mode
        self.hard_breaks = hard_breaks
        self._references: Dict[str, _LinkRef] = {}
        self._compile_patterns()

    def _compile_patterns(self) -> None:
        # --- Block-level ---------------------------------------------------
        # ATX headers: two alternatives so that `#` alone (and `## ###`,
        # which is a header with empty content + closing run) match without
        # the leading whitespace consuming the only space available to a
        # closing-#s sequence. Group 1 is the level, group 2 is the content
        # (None when the heading is empty).
        self._re_atx_header = re.compile(
            r'^(#{1,6})(?:'
            r'(?:[ \t]+#+)?[ \t]*$'                  # empty content
            r'|'
            r'[ \t]+(.+?)(?:[ \t]+#+)?[ \t]*$'       # with content
            r')'
        )
        self._re_setext_h1 = re.compile(r'^=+[ \t]*$')
        self._re_setext_h2 = re.compile(r'^-+[ \t]*$')
        self._re_hr = re.compile(
            r'^[ ]{0,3}(?:([-*_])[ \t]*)(?:\1[ \t]*){2,}$'
        )
        self._re_fence_open = re.compile(
            r'^[ ]{0,3}(`{3,}|~{3,})[ \t]*([^\s`~]*)[ \t]*$'
        )
        self._re_blockquote = re.compile(r'^[ ]{0,3}>[ ]?(.*)$')
        self._re_ul_item = re.compile(r'^([ ]{0,3})([*+-])[ \t]+(.*)$')
        self._re_ol_item = re.compile(r'^([ ]{0,3})(\d{1,9})[.)][ \t]+(.*)$')
        self._re_task = re.compile(r'^\[([ xX])\][ \t]+')
        self._re_table_sep = re.compile(
            r'^[ ]{0,3}\|?[ \t]*:?-+:?[ \t]*'
            r'(?:\|[ \t]*:?-+:?[ \t]*)+\|?[ \t]*$'
        )
        self._re_ref_def = re.compile(
            r'^[ ]{0,3}\[([^\]]+)\]:[ \t]*<?([^\s>]+)>?'
            r'(?:[ \t]+(?:"([^"]*)"|\'([^\']*)\'|\(([^)]*)\)))?[ \t]*$'
        )
        # A continuation line carrying only a title (quoted or parenthesized),
        # used when a reference definition's title sits on the line below
        # the URL. Leading whitespace is required so this doesn't collide
        # with paragraphs that happen to begin with a quote character.
        self._re_ref_title_only = re.compile(
            r'^[ \t]+(?:"([^"]*)"|\'([^\']*)\'|\(([^)]*)\))[ \t]*$'
        )

        # --- Inline --------------------------------------------------------
        # Code spans may now span newlines; CommonMark normalization
        # (newlines -> spaces, optional flanking-space strip) is applied
        # in _process_inline below.
        self._re_code_inline = re.compile(r'(?<!\\)(`+)([\s\S]+?)\1(?!`)')
        self._re_image_inline = re.compile(
            r'!\[([^\]]*)\]\(\s*<?([^\s)>]+)>?(?:\s+"([^"]*)")?\s*\)'
        )
        self._re_image_ref = re.compile(r'!\[([^\]]+)\]\[([^\]]*)\]')
        self._re_link_inline = re.compile(
            r'\[([^\]]+)\]\(\s*<?([^\s)>]+)>?(?:\s+"([^"]*)")?\s*\)'
        )
        self._re_link_ref = re.compile(r'\[([^\]]+)\]\[([^\]]*)\]')
        self._re_autolink = re.compile(r'<((?:https?|ftp)://[^\s<>]+)>')
        self._re_email_autolink = re.compile(
            r'<([A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,})>'
        )
        # Triple delimiters first so that ***x*** doesn't produce overlapping
        # tags from independent strong + em passes.
        self._re_strong_em = re.compile(
            r'(\*\*\*|___)(?=\S)(.+?)(?<=\S)\1'
        )
        self._re_strong = re.compile(r'(\*\*|__)(?=\S)(.+?)(?<=\S)\1')
        self._re_em = re.compile(
            r'(?<![*\w])\*(?=\S)([^*\n]+?)(?<=\S)\*'
            r'|'
            r'(?<![_\w])_(?=\S)([^_\n]+?)(?<=\S)_(?!\w)'
        )
        self._re_strike = re.compile(r'~~(?=\S)(.+?)(?<=\S)~~')

        # CommonMark backslash escapes: any ASCII punctuation char.
        # Ranges cover 0x21-0x2F, 0x3A-0x40, 0x5B-0x60, 0x7B-0x7E.
        self._re_backslash_esc = re.compile(r'\\([!-/:-@\[-`{-~])')

    # -------------------------------------------------------------- pipeline

    def convert(self, text: str) -> str:
        """Convert a Markdown string to HTML."""
        if not isinstance(text, str):
            raise TypeError("Input must be a string")

        text = self._normalize(text)
        self._references = {}
        lines = self._extract_references(text.splitlines())
        html_blocks = self._process_blocks(lines)
        return ''.join(html_blocks).rstrip() + '\n'

    def __call__(self, text: str) -> str:
        return self.convert(text)

    # ------------------------------------------------------------- normalize

    @staticmethod
    def _normalize(text: str) -> str:
        text = text.replace('\r\n', '\n').replace('\r', '\n')
        # Expand only leading whitespace so tabs inside text aren't disturbed.
        text = re.sub(
            r'(?m)^([\t ]+)',
            lambda m: m.group(1).expandtabs(4),
            text,
        )
        return text

    def _extract_references(self, lines: List[str]) -> List[str]:
        kept: List[str] = []
        i = 0
        n = len(lines)
        while i < n:
            line = lines[i]
            m = self._re_ref_def.match(line)
            if m:
                label = self._normalize_ref_label(m.group(1))
                url = m.group(2)
                title = m.group(3) or m.group(4) or m.group(5)
                # If no inline title, peek at the next line — a sole
                # quoted/parenthesized string with leading whitespace is
                # a title continuation.
                if not title and i + 1 < n:
                    tm = self._re_ref_title_only.match(lines[i + 1])
                    if tm:
                        title = tm.group(1) or tm.group(2) or tm.group(3)
                        i += 1
                # First definition wins, matching CommonMark semantics.
                self._references.setdefault(label, _LinkRef(url=url, title=title))
            else:
                kept.append(line)
            i += 1
        return kept

    @staticmethod
    def _normalize_ref_label(label: str) -> str:
        return re.sub(r'\s+', ' ', label.strip().lower())

    # ------------------------------------------------------------ block loop

    def _process_blocks(self, lines: List[str]) -> List[str]:
        out: List[str] = []
        i = 0
        n = len(lines)
        # Track whether the previous *source* line was blank. CommonMark
        # forbids an indented code block from interrupting a paragraph,
        # but a blank line between them resets that — without this flag we
        # can't distinguish the two cases by inspecting `out` alone.
        prev_blank = True

        while i < n:
            line = lines[i]
            stripped = line.strip()

            # Skip blank lines outright. (This was the original infinite-loop bug.)
            if not stripped:
                prev_blank = True
                i += 1
                continue

            # Snapshot for this iteration; reset the rolling flag so any
            # `continue` below correctly reflects "we just consumed a
            # non-blank line". A subsequent blank line will set it back.
            after_blank = prev_blank
            prev_blank = False

            # (Setext headings are detected as part of paragraph collection
            # below, which lets them span multiple lines of content.)

            # ATX headers
            m = self._re_atx_header.match(line)
            if m:
                level = len(m.group(1))
                content = (m.group(2) or '').strip()
                inner = self._process_inline(content) if content else ''
                out.append(f'<h{level}>{inner}</h{level}>\n')
                i += 1
                continue

            # Horizontal rule
            if self._re_hr.match(line):
                out.append('<hr />\n')
                i += 1
                continue

            # Fenced code block
            fence = self._re_fence_open.match(line)
            if fence:
                marker = fence.group(1)
                lang = fence.group(2)
                code_lines: List[str] = []
                i += 1
                while i < n:
                    s = lines[i].strip()
                    if (s.startswith(marker[0] * len(marker))
                            and set(s) <= {marker[0]}):
                        i += 1
                        break
                    code_lines.append(lines[i])
                    i += 1
                code = self._escape_html('\n'.join(code_lines))
                lang_attr = (
                    f' class="language-{self._escape_attr(lang)}"' if lang else ''
                )
                out.append(f'<pre><code{lang_attr}>{code}</code></pre>\n')
                continue

            # Indented code block. Per CommonMark, may not interrupt a
            # paragraph: a blank line between is required. We track that
            # via `after_blank` (set when the previous source line was blank).
            if line.startswith('    ') and self._can_start_indented_code(out, after_blank):
                code_lines = []
                while i < n and (lines[i].startswith('    ') or not lines[i].strip()):
                    if lines[i].startswith('    '):
                        code_lines.append(lines[i][4:])
                    else:
                        code_lines.append('')
                    i += 1
                while code_lines and not code_lines[-1].strip():
                    code_lines.pop()
                code = self._escape_html('\n'.join(code_lines))
                out.append(f'<pre><code>{code}</code></pre>\n')
                continue

            # Blockquote
            if self._re_blockquote.match(line):
                quote_lines: List[str] = []
                while i < n:
                    bm = self._re_blockquote.match(lines[i])
                    if bm:
                        quote_lines.append(bm.group(1))
                        i += 1
                    elif lines[i].strip() and not self._is_block_starter(lines[i]):
                        # Lazy continuation
                        quote_lines.append(lines[i])
                        i += 1
                    else:
                        break
                inner = self._process_blocks(quote_lines)
                out.append('<blockquote>\n' + ''.join(inner) + '</blockquote>\n')
                continue

            # GFM table
            if (i + 1 < n and '|' in line
                    and self._re_table_sep.match(lines[i + 1])):
                table_html, consumed = self._parse_table(lines, i)
                if table_html:
                    out.append(table_html)
                    i += consumed
                    continue

            # Lists
            if self._re_ul_item.match(line) or self._re_ol_item.match(line):
                list_html, consumed = self._parse_list(lines, i)
                out.append(list_html)
                i += consumed
                continue

            # Default: paragraph — possibly closed by a setext underline.
            # We collect non-blank, non-block-starter lines. If at any
            # point the *next* line is a setext underline, the lines we
            # have plus the current one become a heading.
            para_lines: List[str] = []
            heading_level = 0
            while i < n:
                cur = lines[i]
                if not cur.strip() or self._is_block_starter(cur):
                    break
                if i + 1 < n:
                    nxt = lines[i + 1]
                    if self._re_setext_h1.match(nxt):
                        para_lines.append(cur)
                        heading_level = 1
                        i += 2
                        break
                    if self._re_setext_h2.match(nxt):
                        para_lines.append(cur)
                        heading_level = 2
                        i += 2
                        break
                para_lines.append(cur)
                i += 1

            if heading_level:
                # CommonMark: leading whitespace is stripped from every
                # paragraph/heading line; the final rstrip removes any
                # trailing whitespace on the last line so the heading
                # text is clean.
                joined = '\n'.join(l.lstrip() for l in para_lines).rstrip()
                out.append(
                    f'<h{heading_level}>{self._process_inline(joined)}'
                    f'</h{heading_level}>\n'
                )
            elif para_lines:
                # Strip leading whitespace from each line per CommonMark.
                # Use lstrip only — trailing whitespace is the hard-break
                # marker and must reach _process_inline intact.
                joined = '\n'.join(l.lstrip() for l in para_lines)
                out.append(f'<p>{self._process_inline(joined)}</p>\n')
            else:
                # Defensive: should be unreachable, but never spin.
                i += 1

        return out

    # ------------------------------------------------------- block helpers

    def _can_start_indented_code(self, out: List[str], prev_blank: bool) -> bool:
        """Indented code blocks must not interrupt a paragraph."""
        if not out:
            return True
        # If the previous source line was blank, an indented block can
        # always start. Otherwise, it can start only if we're not directly
        # continuing a paragraph.
        if prev_blank:
            return True
        return not out[-1].startswith('<p>')

    def _is_block_starter(self, line: str) -> bool:
        """Return True if `line` opens a new block-level construct."""
        return bool(
            self._re_atx_header.match(line)
            or self._re_hr.match(line)
            or self._re_fence_open.match(line)
            or self._re_blockquote.match(line)
            or self._re_ul_item.match(line)
            or self._re_ol_item.match(line)
        )

    # -------------------------------------------------------------- tables

    def _parse_table(self, lines: List[str], start: int) -> Tuple[str, int]:
        headers = self._split_table_row(lines[start])
        seps = self._split_table_row(lines[start + 1])
        if len(headers) != len(seps):
            return '', 0

        aligns: List[str] = []
        for s in seps:
            s = s.strip()
            left = s.startswith(':')
            right = s.endswith(':')
            if left and right:
                aligns.append('center')
            elif right:
                aligns.append('right')
            elif left:
                aligns.append('left')
            else:
                aligns.append('')

        rows: List[List[str]] = []
        i = start + 2
        n = len(lines)
        while i < n and lines[i].strip() and '|' in lines[i]:
            cells = self._split_table_row(lines[i])
            if len(cells) < len(headers):
                cells += [''] * (len(headers) - len(cells))
            else:
                cells = cells[: len(headers)]
            rows.append(cells)
            i += 1

        def align_attr(a: str) -> str:
            return f' style="text-align:{a}"' if a else ''

        parts: List[str] = ['<table>\n<thead>\n<tr>']
        for h, a in zip(headers, aligns):
            parts.append(
                f'<th{align_attr(a)}>{self._process_inline(h.strip())}</th>'
            )
        parts.append('</tr>\n</thead>\n')
        if rows:
            parts.append('<tbody>\n')
            for row in rows:
                parts.append('<tr>')
                for cell, a in zip(row, aligns):
                    parts.append(
                        f'<td{align_attr(a)}>{self._process_inline(cell.strip())}</td>'
                    )
                parts.append('</tr>\n')
            parts.append('</tbody>\n')
        parts.append('</table>\n')
        return ''.join(parts), i - start

    @staticmethod
    def _split_table_row(line: str) -> List[str]:
        line = line.strip()
        if line.startswith('|'):
            line = line[1:]
        if line.endswith('|') and not line.endswith('\\|'):
            line = line[:-1]
        parts = re.split(r'(?<!\\)\|', line)
        return [p.replace('\\|', '|') for p in parts]

    # --------------------------------------------------------------- lists

    def _parse_list(self, lines: List[str], start: int) -> Tuple[str, int]:
        first = lines[start]
        ul_m = self._re_ul_item.match(first)
        ol_m = self._re_ol_item.match(first)
        ordered = bool(ol_m)
        first_match = ol_m if ordered else ul_m
        assert first_match is not None
        start_num = int(ol_m.group(2)) if ordered else 1
        base_indent = len(first_match.group(1))

        items: List[str] = []
        loose = False
        i = start
        n = len(lines)

        while i < n:
            line = lines[i]
            this_ul = self._re_ul_item.match(line)
            this_ol = self._re_ol_item.match(line)
            this_match = this_ol if ordered else this_ul
            if not (this_match and len(this_match.group(1)) == base_indent):
                break
            # Don't mix list types at the same indent.
            if ordered and this_ul and not this_ol:
                break
            if not ordered and this_ol and not this_ul:
                break

            content_lines: List[str] = [this_match.group(3)]
            marker_width = (
                len(this_match.group(2)) + 2 if ordered else 2
            )
            continuation_indent = base_indent + marker_width
            i += 1
            saw_blank = False
            while i < n:
                nxt = lines[i]
                if not nxt.strip():
                    # Look ahead: is the next non-blank line still in this item
                    # or a sibling? If so, the list is loose.
                    j = i + 1
                    while j < n and not lines[j].strip():
                        j += 1
                    if j >= n:
                        break
                    follower = lines[j]
                    if (follower.startswith(' ' * continuation_indent)
                            or self._re_ul_item.match(follower)
                            or self._re_ol_item.match(follower)):
                        loose = True
                        content_lines.append('')
                        i += 1
                        saw_blank = True
                        continue
                    break
                if nxt.startswith(' ' * continuation_indent):
                    content_lines.append(nxt[continuation_indent:])
                    i += 1
                    continue
                if self._re_ul_item.match(nxt) or self._re_ol_item.match(nxt):
                    break
                if saw_blank:
                    # After a blank line, only properly indented content
                    # continues the item — stop here otherwise.
                    break
                if self._is_block_starter(nxt):
                    break
                # Lazy continuation of a paragraph within the item.
                content_lines.append(nxt)
                i += 1
            items.append('\n'.join(content_lines))

        rendered: List[str] = []
        for item in items:
            # Task-list checkbox?
            task_m = self._re_task.match(item)
            if task_m:
                checked = task_m.group(1).lower() == 'x'
                attrs = ' checked' if checked else ''
                prefix = (
                    f'<input type="checkbox" disabled{attrs}> '
                )
                item = item[task_m.end():]
            else:
                prefix = ''

            # Tight item: single line, no nested block. Wrap inline only.
            if not loose and '\n' not in item.strip() and not self._contains_block(item):
                rendered.append(
                    f'<li>{prefix}{self._process_inline(item.strip())}</li>\n'
                )
                continue

            # Multi-line / multi-block item: process content as nested blocks.
            inner_blocks = self._process_blocks(item.split('\n'))
            if not inner_blocks:
                rendered.append(f'<li>{prefix}</li>\n')
                continue

            if loose:
                # Loose list: keep <p> wrappers, multi-line layout.
                inner_html = ''.join(inner_blocks)
                rendered.append(f'<li>{prefix}\n{inner_html}</li>\n')
            else:
                # Tight list: unwrap <p>...</p> from each top-level block
                # individually. CommonMark says a tight list strips paragraph
                # tags from items even when the item also contains sublists,
                # code blocks, etc. — those non-paragraph blocks remain.
                unwrapped = [self._unwrap_simple_p(b) for b in inner_blocks]
                if len(unwrapped) == 1:
                    # Single block — strip its trailing newline so the close
                    # tag sits flush: `<li>a</li>` not `<li>a\n</li>`.
                    content = unwrapped[0].rstrip('\n')
                    rendered.append(f'<li>{prefix}{content}</li>\n')
                else:
                    # Multi-block: leading paragraph (now unwrapped) sits on
                    # the same line as `<li>`, subsequent blocks wrap onto
                    # their own lines because each block ends in `\n`.
                    inner_html = ''.join(unwrapped)
                    rendered.append(f'<li>{prefix}{inner_html}</li>\n')

        if ordered:
            start_attr = f' start="{start_num}"' if start_num != 1 else ''
            return f'<ol{start_attr}>\n' + ''.join(rendered) + '</ol>\n', i - start
        return '<ul>\n' + ''.join(rendered) + '</ul>\n', i - start

    def _contains_block(self, text: str) -> bool:
        for line in text.split('\n'):
            if self._is_block_starter(line):
                return True
        return False

    @staticmethod
    def _unwrap_simple_p(block: str) -> str:
        """In a tight-list context, strip the `<p>...</p>` wrapper from a
        block that is exactly one paragraph. Block-level constructs (sublists,
        code blocks, blockquotes, ...) are left untouched. The trailing
        newline is preserved so concatenated output keeps consistent layout.
        """
        b = block.rstrip('\n')
        if b.startswith('<p>') and b.endswith('</p>'):
            inner = b[3:-4]
            # Only unwrap if the wrapper is the outermost element — the
            # presence of another <p> inside means this isn't a single
            # simple paragraph.
            if '<p>' not in inner and '</p>' not in inner:
                return inner + '\n'
        return block

    # -------------------------------------------------------------- inline

    def _process_inline(self, text: str) -> str:
        placeholders: Dict[str, str] = {}

        def stash(html: str) -> str:
            key = f'\x00P{len(placeholders):05d}\x00'
            placeholders[key] = html
            return key

        # 1. Inline code spans first. Per CommonMark, backslash escapes
        #    do NOT apply inside code spans, so we have to stash code
        #    content BEFORE the backslash-escape pass would otherwise
        #    rewrite a `\*` sitting between backticks.
        #    Normalization: line endings are converted to spaces; if the
        #    resulting content both begins and ends with a single space
        #    AND contains at least one non-space char, one space is
        #    stripped from each end.
        def code_span(m: Match[str]) -> str:
            content = m.group(2).replace('\n', ' ')
            if (len(content) >= 2 and content[0] == ' '
                    and content[-1] == ' ' and content.strip()):
                content = content[1:-1]
            return stash(f'<code>{self._escape_html(content)}</code>')

        text = self._re_code_inline.sub(code_span, text)

        # 2. Backslash escapes. Stash the escaped char so subsequent
        #    passes (emphasis, links, images, ...) can't see the original
        #    delimiter. We escape HTML-special chars here so that, e.g.,
        #    `\<` becomes a literal `<` rendered as `&lt;` rather than
        #    markup. Done before links so that `\[not a link]` works.
        text = self._re_backslash_esc.sub(
            lambda m: stash(self._escape_html_text(m.group(1))), text
        )

        # 3. Inline images and links.
        def img_inline(m: Match[str]) -> str:
            alt, url, title = m.group(1), m.group(2), m.group(3)
            t = f' title="{self._escape_attr(title)}"' if title else ''
            return stash(
                f'<img src="{self._escape_attr(url)}" '
                f'alt="{self._escape_attr(alt)}"{t} />'
            )

        text = self._re_image_inline.sub(img_inline, text)

        def link_inline(m: Match[str]) -> str:
            label = self._process_label(m.group(1))
            url, title = m.group(2), m.group(3)
            t = f' title="{self._escape_attr(title)}"' if title else ''
            return stash(f'<a href="{self._escape_attr(url)}"{t}>{label}</a>')

        text = self._re_link_inline.sub(link_inline, text)

        # 4. Reference-style images and links.
        def img_ref(m: Match[str]) -> str:
            alt = m.group(1)
            ref_label = m.group(2) or m.group(1)
            ref = self._references.get(self._normalize_ref_label(ref_label))
            if not ref:
                return m.group(0)
            t = f' title="{self._escape_attr(ref.title)}"' if ref.title else ''
            return stash(
                f'<img src="{self._escape_attr(ref.url)}" '
                f'alt="{self._escape_attr(alt)}"{t} />'
            )

        text = self._re_image_ref.sub(img_ref, text)

        def link_ref(m: Match[str]) -> str:
            label = m.group(1)
            ref_label = m.group(2) or label
            ref = self._references.get(self._normalize_ref_label(ref_label))
            if not ref:
                return m.group(0)
            rendered_label = self._process_label(label)
            t = f' title="{self._escape_attr(ref.title)}"' if ref.title else ''
            return stash(
                f'<a href="{self._escape_attr(ref.url)}"{t}>{rendered_label}</a>'
            )

        text = self._re_link_ref.sub(link_ref, text)

        # 5. Autolinks (URL and email).
        text = self._re_autolink.sub(
            lambda m: stash(
                f'<a href="{self._escape_attr(m.group(1))}">{self._escape_attr(m.group(1))}</a>'
            ),
            text,
        )
        text = self._re_email_autolink.sub(
            lambda m: stash(
                f'<a href="mailto:{self._escape_attr(m.group(1))}">{self._escape_attr(m.group(1))}</a>'
            ),
            text,
        )

        # 6. Now safe to escape remaining HTML special chars in text.
        if self.safe_mode:
            text = self._escape_html_text(text)

        # 7. Emphasis. Triple delimiters (***x***) handled first so we
        #    don't get overlapping tags from independent strong + em passes.
        #    Then strong before em so that ** is consumed before *.
        text = self._re_strong_em.sub(
            r'<strong><em>\2</em></strong>', text
        )
        text = self._re_strong.sub(r'<strong>\2</strong>', text)
        text = self._re_em.sub(
            lambda m: f'<em>{m.group(1) or m.group(2)}</em>',
            text,
        )
        text = self._re_strike.sub(r'<del>\1</del>', text)

        # 8. Hard breaks.
        if self.hard_breaks:
            text = text.replace('\n', '<br />\n')
        else:
            text = re.sub(r' {2,}\n', '<br />\n', text)
            text = re.sub(r'\\\n', '<br />\n', text)

        # 9. Restore placeholders outermost-first. A placeholder for a link
        #    label may itself contain a placeholder for an inline code span
        #    nested inside that label; if we restored P00000 (inner) before
        #    P00001 (outer link), the inner key wouldn't be present in
        #    `text` yet and the inner replacement would no-op, leaving a
        #    raw \x00P00000\x00 marker in the final HTML. Iterating in
        #    reverse unwraps the outer placeholder first, exposing the
        #    inner key just in time for the next iteration.
        for key in reversed(placeholders):
            text = text.replace(key, placeholders[key])

        return text

    def _process_label(self, text: str) -> str:
        """Process emphasis/strikethrough inside a link or image label."""
        if self.safe_mode:
            text = self._escape_html_text(text)
        text = self._re_strong_em.sub(
            r'<strong><em>\2</em></strong>', text
        )
        text = self._re_strong.sub(r'<strong>\2</strong>', text)
        text = self._re_em.sub(
            lambda m: f'<em>{m.group(1) or m.group(2)}</em>',
            text,
        )
        text = self._re_strike.sub(r'<del>\1</del>', text)
        return text

    # ----------------------------------------------------------- escaping

    @staticmethod
    def _escape_html(text: str) -> str:
        """Full escape — used for code content."""
        return (
            text.replace('&', '&amp;')
            .replace('<', '&lt;')
            .replace('>', '&gt;')
            .replace('"', '&quot;')
            .replace("'", '&#x27;')
        )

    @staticmethod
    def _escape_attr(text: Optional[str]) -> str:
        if text is None:
            return ''
        return (
            text.replace('&', '&amp;')
            .replace('"', '&quot;')
            .replace('<', '&lt;')
            .replace('>', '&gt;')
        )

    @staticmethod
    def _escape_html_text(text: str) -> str:
        """Escape angle brackets and bare ampersands in body text.

        Pre-existing HTML entities (``&amp;``, ``&#39;``, etc.) are left
        alone so we don't double-escape.
        """
        text = re.sub(
            r'&(?![A-Za-z]+;|#\d+;|#x[0-9A-Fa-f]+;)', '&amp;', text
        )
        return text.replace('<', '&lt;').replace('>', '&gt;')


__all__ = ['MarkDownConverter']


if __name__ == '__main__':
    import sys
    md = sys.stdin.read()
    print(MarkDownConverter().convert(md), end='')