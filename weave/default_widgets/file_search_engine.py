# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

Core backend module for contextual file keyword searching and replacing.
Independent of UI frameworks.
"""
import re
import time
import bisect
from pathlib import Path
from typing import Dict, List, Union, Callable, Optional, Tuple, Any


class FileSearchEngine:
    """
    A standalone engine for executing advanced text searches and replacements 
    across local files, with built-in progress tracking and cancellation support.
    """

    @staticmethod
    def is_text_file(file_path: Union[str, Path], chunk_size: int = 1024) -> bool:
        """
        Returns True if the file is likely text, False if binary.
        Combines null-byte detection with trial decoding.
        """
        try:
            with open(file_path, 'rb') as f:
                chunk = f.read(chunk_size)

            if not chunk:
                return True

            if b'\x00' in chunk:
                return False

            try:
                chunk.decode('utf-8')
                return True
            except UnicodeDecodeError:
                pass

            chunk.decode('latin-1')
            return True
        except Exception:
            return False

    @staticmethod
    def truncate_to_words(text: str, limit: int) -> str:
        """Truncates text up to the specified limit without breaking words."""
        if len(text) <= limit:
            return text

        truncated = text[:limit]
        last_space = truncated.rfind(' ')
        if last_space > 0:
            truncated = truncated[:last_space]

        return truncated + " [...]"

    @staticmethod
    def _center_truncate(text: str, match_start: int, match_end: int, limit: int) -> str:
        """Centers the extracted text around the match if it exceeds the limit."""
        if len(text) <= limit:
            return text

        match_center = (match_start + match_end) // 2
        half_limit = limit // 2

        start_idx = match_center - half_limit
        end_idx = match_center + half_limit

        prefix = "[...] "
        suffix = " [...]"

        if start_idx <= 0:
            start_idx = 0
            end_idx = limit
            prefix = ""
        elif end_idx >= len(text):
            end_idx = len(text)
            start_idx = max(0, len(text) - limit)
            suffix = ""

        # Adjust to word boundaries if possible
        if start_idx > 0:
            first_space = text.find(' ', start_idx)
            if first_space != -1 and first_space < match_start:
                start_idx = first_space + 1

        if end_idx < len(text):
            last_space = text.rfind(' ', match_start, end_idx)
            if last_space != -1 and last_space > match_end:
                end_idx = last_space

        return prefix + text[start_idx:end_idx].strip() + suffix

    def _compile_pattern(self, keyword: str, use_regex: bool, case_sensitive: bool, whole_word: bool) -> re.Pattern:
        """Compiles the search configuration into a regex pattern."""
        pattern_str = keyword if use_regex else re.escape(keyword)

        if whole_word:
            # Use lookarounds instead of \b to safely handle non-alphanumeric boundaries
            pattern_str = fr"(?<!\w){pattern_str}(?!\w)"

        flags = re.MULTILINE
        if not case_sensitive:
            flags |= re.IGNORECASE

        try:
            return re.compile(pattern_str, flags)
        except re.error as e:
            raise ValueError(f"Invalid search pattern: {e}")

    def _extract_results(
        self, text: str, pattern: re.Pattern, char_limit: int, 
        show_context: bool, context_padding: int, include_line_numbers: bool
    ) -> List[str]:
        """Extracts text, optionally centering the match and including line numbers."""
        blocks = []
        
        # Identify all match objects to center context reliably
        matches = list(pattern.finditer(text))
        if not matches:
            return []
            
        lines = text.splitlines()
        
        # Precompute line offsets for fast binary search of line numbers
        line_offsets = []
        current_offset = 0
        for line in lines:
            line_offsets.append(current_offset)
            current_offset += len(line) + 1  # +1 for newline character
            
        def get_line_number(index: int) -> int:
            return bisect.bisect_right(line_offsets, index)

        if not show_context:
            # Fast pass: return stripped lines that contain the match
            seen_lines = set()
            for m in matches:
                line_idx = get_line_number(m.start()) - 1
                if line_idx not in seen_lines:
                    seen_lines.add(line_idx)
                    line_text = lines[line_idx].strip()
                    
                    line_match = pattern.search(line_text)
                    if line_match and len(line_text) > char_limit:
                        line_text = self._center_truncate(line_text, line_match.start(), line_match.end(), char_limit)
                    elif len(line_text) > char_limit:
                        line_text = self.truncate_to_words(line_text, char_limit)
                        
                    if include_line_numbers:
                        blocks.append(f"Line {line_idx + 1}: {line_text}")
                    else:
                        blocks.append(line_text)
            return blocks

        # Heuristic context extraction (Code vs Prose)
        is_code = (len(text) / max(1, len(lines))) < 120

        if is_code:
            seen_blocks = set()
            for m in matches:
                center_line_idx = get_line_number(m.start()) - 1
                start_idx = max(0, center_line_idx - context_padding)
                end_idx = min(len(lines), center_line_idx + context_padding + 1)
                
                block_key = (start_idx, end_idx)
                if block_key in seen_blocks:
                    continue
                seen_blocks.add(block_key)
                
                raw_lines = lines[start_idx:end_idx]
                raw_chunk = "\n".join(raw_lines)
                
                # If chunk exceeds limits, fallback to truncated range
                if len(raw_chunk) > char_limit:
                    chunk_match = pattern.search(raw_chunk)
                    if chunk_match:
                        context_chunk = self._center_truncate(raw_chunk, chunk_match.start(), chunk_match.end(), char_limit)
                    else:
                        context_chunk = self.truncate_to_words(raw_chunk, char_limit)
                        
                    if include_line_numbers:
                        context_chunk = f"[Lines {start_idx + 1}-{end_idx}]\n{context_chunk}"
                else:
                    # Ideal output: annotate each individual line
                    if include_line_numbers:
                        formatted_lines = [f"{i + 1:4d} | {lines[i]}" for i in range(start_idx, end_idx)]
                        context_chunk = "\n".join(formatted_lines)
                    else:
                        context_chunk = raw_chunk
                        
                blocks.append(context_chunk)
        else:
            # Prose mode mapping (extracts sentences rather than literal breaks)
            sentence_spans = []
            for match in re.finditer(r'[^.!?]+[.!?]*', text):
                sentence_spans.append(match.span())
                
            if not sentence_spans:
                sentence_spans = [(0, len(text))]
                
            seen_blocks = set()
            for m in matches:
                sent_idx = -1
                for i, (s_start, s_end) in enumerate(sentence_spans):
                    if s_start <= m.start() < s_end:
                        sent_idx = i
                        break
                if sent_idx == -1:
                    sent_idx = max(0, len(sentence_spans) - 1)
                    
                start_idx = max(0, sent_idx - context_padding)
                end_idx = min(len(sentence_spans), sent_idx + context_padding + 1)
                
                block_key = (start_idx, end_idx)
                if block_key in seen_blocks:
                    continue
                seen_blocks.add(block_key)
                
                start_char = sentence_spans[start_idx][0]
                end_char = sentence_spans[end_idx - 1][1]
                context_chunk = text[start_char:end_char].strip()
                
                if len(context_chunk) > char_limit:
                    chunk_match = pattern.search(context_chunk)
                    if chunk_match:
                        context_chunk = self._center_truncate(context_chunk, chunk_match.start(), chunk_match.end(), char_limit)
                    else:
                        context_chunk = self.truncate_to_words(context_chunk, char_limit)
                        
                if include_line_numbers:
                    start_line = get_line_number(start_char)
                    end_line = get_line_number(end_char)
                    prefix = f"[Line {start_line}] " if start_line == end_line else f"[Lines {start_line}-{end_line}]\n"
                    context_chunk = prefix + context_chunk
                    
                blocks.append(context_chunk)

        return blocks

    def _prepare_files(self, files: List[Union[str, Path]]) -> Tuple[List[Path], int]:
        """Pre-calculates valid paths and total byte size for progress bars."""
        total_bytes = 0
        valid_paths = []
        for filepath in files:
            path_obj = Path(filepath)
            if path_obj.is_file():
                try:
                    total_bytes += path_obj.stat().st_size
                    valid_paths.append(path_obj)
                except OSError:
                    pass
        return valid_paths, total_bytes

    def _preserve_case_replacer(self, replacement: str) -> Callable[[re.Match], str]:
        """Returns a regex replacer function that mirrors the matched string's casing."""
        def repl(match: re.Match) -> str:
            original = match.group(0)
            if original.isupper():
                return replacement.upper()
            elif original.istitle():
                return replacement.title()
            elif original.islower():
                return replacement.lower()
            return replacement  # Fallback to exact replacement string
        return repl

    def search(
        self,
        files: List[Union[str, Path]],
        keyword: str,
        use_regex: bool = False,
        case_sensitive: bool = False,
        whole_word: bool = False,
        show_context: bool = True,
        context_padding: int = 2,
        include_line_numbers: bool = True,
        char_limit: int = 2000,
        progress_callback: Optional[Callable[[str, float], None]] = None,
        is_cancelled_callback: Optional[Callable[[], bool]] = None
    ) -> Dict[str, List[str]]:
        """
        Executes a search across the specified files.
        Returns a dictionary mapping file paths to a list of matched strings/contexts.
        """
        def emit_progress(msg: str, val: float):
            if progress_callback: progress_callback(msg, val)

        def is_cancelled() -> bool:
            return is_cancelled_callback() if is_cancelled_callback else False

        if not files or not keyword:
            emit_progress("No files or keyword provided.", 0.0)
            return {}

        emit_progress("Compiling search parameters...", 0.0)
        try:
            pattern = self._compile_pattern(keyword, use_regex, case_sensitive, whole_word)
        except ValueError as e:
            emit_progress(str(e), 1.0)
            return {}

        valid_paths, total_bytes = self._prepare_files(files)
        if not valid_paths or total_bytes == 0:
            emit_progress("No valid files to search.", 1.0)
            return {}

        results_dict: Dict[str, List[str]] = {}
        total_files = len(valid_paths)
        processed_bytes = 0
        last_emit_time = time.monotonic()
        update_interval = 0.05

        emit_progress("Starting search...", 0.0)

        for i, path_obj in enumerate(valid_paths):
            if is_cancelled():
                emit_progress("Search cancelled.", 0.0)
                return results_dict

            try: file_size = path_obj.stat().st_size
            except OSError: continue

            if not self.is_text_file(path_obj):
                processed_bytes += file_size
                continue

            try:
                try:
                    text = path_obj.read_text(encoding="utf-8", errors="strict")
                except UnicodeDecodeError:
                    text = path_obj.read_text(encoding="latin-1", errors="ignore")

                if pattern.search(text):
                    contexts = self._extract_results(
                        text, pattern, char_limit, show_context, 
                        context_padding, include_line_numbers
                    )
                    if contexts:
                        results_dict[str(path_obj)] = contexts
            except Exception:
                pass

            processed_bytes += file_size
            current_time = time.monotonic()
            if current_time - last_emit_time >= update_interval or i == total_files - 1:
                emit_progress(f"Searching file {i+1}/{total_files}...", processed_bytes / max(1, total_bytes))
                last_emit_time = current_time

        emit_progress("Search complete.", 1.0)
        return results_dict

    def replace(
        self,
        files: List[Union[str, Path]],
        keyword: str,
        replacement: str,
        use_regex: bool = False,
        case_sensitive: bool = False,
        whole_word: bool = False,
        preserve_case: bool = False,
        progress_callback: Optional[Callable[[str, float], None]] = None,
        is_cancelled_callback: Optional[Callable[[], bool]] = None
    ) -> Dict[str, int]:
        """
        Executes a search and replace across the specified files.
        Returns a dictionary mapping modified file paths to the number of replacements made.
        """
        def emit_progress(msg: str, val: float):
            if progress_callback: progress_callback(msg, val)

        def is_cancelled() -> bool:
            return is_cancelled_callback() if is_cancelled_callback else False

        if not files or not keyword:
            emit_progress("No files or keyword provided.", 0.0)
            return {}

        emit_progress("Compiling replace parameters...", 0.0)
        try:
            pattern = self._compile_pattern(keyword, use_regex, case_sensitive, whole_word)
        except ValueError as e:
            emit_progress(str(e), 1.0)
            return {}

        valid_paths, total_bytes = self._prepare_files(files)
        if not valid_paths or total_bytes == 0:
            emit_progress("No valid files to process.", 1.0)
            return {}

        # Determine replacement argument (string or dynamic function)
        repl_arg: Union[str, Callable[[re.Match], str]] = replacement
        if preserve_case:
            repl_arg = self._preserve_case_replacer(replacement)

        results_dict: Dict[str, int] = {}
        total_files = len(valid_paths)
        processed_bytes = 0
        last_emit_time = time.monotonic()
        update_interval = 0.05

        emit_progress("Starting replace operation...", 0.0)

        for i, path_obj in enumerate(valid_paths):
            if is_cancelled():
                emit_progress("Replace cancelled.", 0.0)
                return results_dict

            try: file_size = path_obj.stat().st_size
            except OSError: continue

            if not self.is_text_file(path_obj):
                processed_bytes += file_size
                continue

            try:
                encoding_used = "utf-8"
                try:
                    text = path_obj.read_text(encoding="utf-8", errors="strict")
                except UnicodeDecodeError:
                    text = path_obj.read_text(encoding="latin-1", errors="ignore")
                    encoding_used = "latin-1"

                # Execute Replacement
                new_text, sub_count = pattern.subn(repl_arg, text)
                
                if sub_count > 0:
                    path_obj.write_text(new_text, encoding=encoding_used)
                    results_dict[str(path_obj)] = sub_count

            except Exception:
                pass  # Skip read-only or locked files gracefully

            processed_bytes += file_size
            current_time = time.monotonic()
            if current_time - last_emit_time >= update_interval or i == total_files - 1:
                emit_progress(f"Processing file {i+1}/{total_files}...", processed_bytes / max(1, total_bytes))
                last_emit_time = current_time

        emit_progress("Replace complete.", 1.0)
        return results_dict