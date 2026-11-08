# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Search scoring for the node registry.

Pure functions: given a node class and query terms, produce a relevance
score.  No registry state, no Qt — the iteration over registered nodes
stays in :class:`weave.registry.core.NodeRegistry`.
"""

from __future__ import annotations

from typing import TYPE_CHECKING, List, NamedTuple, Optional

if TYPE_CHECKING:
    from weave.registry.core import NodeCls

#: Field weights for relevance scoring.
FIELD_WEIGHTS = {
    'name': 10.0,        # Exact/partial name match is most important
    'node_name': 10.0,   # Display name equally important
    'class': 5.0,        # Category match
    'subclass': 5.0,     # Subcategory match
    'description': 3.0,  # Description match
    'tags': 4.0,         # Tags match
}


class SearchResult(NamedTuple):
    """
    Represents a single search result with relevance scoring.

    Attributes:
        node_cls: The matched node class.
        score: Relevance score (higher = better match).
        matched_fields: List of field names that matched the query.
        category: The node's category.
        subcategory: The node's subcategory (or None).
    """
    node_cls: "NodeCls"
    score: float
    matched_fields: List[str]
    category: str
    subcategory: Optional[str]


def calculate_match_score(
    node_cls: "NodeCls",
    terms: List[str],
    category: str,
    subcategory: Optional[str],
    *,
    case_sensitive: bool,
    search_name: bool,
    search_class: bool,
    search_subclass: bool,
    search_description: bool,
    search_tags: bool,
) -> tuple[float, List[str]]:
    """
    Calculate the relevance score for a node against search terms.

    Returns:
        Tuple of (score, list of matched field names).
    """
    total_score = 0.0
    matched_fields: List[str] = []

    def normalize(text: Optional[str]) -> str:
        if text is None:
            return ""
        return text if case_sensitive else text.lower()

    def check_field(field_value: str, field_name: str, weight: float) -> float:
        """Check if any term matches this field and return weighted score."""
        if not field_value:
            return 0.0

        field_score = 0.0
        normalized = normalize(field_value)

        for term in terms:
            if term in normalized:
                # Exact match bonus
                if normalized == term:
                    field_score += weight * 2.0
                # Starts with bonus
                elif normalized.startswith(term):
                    field_score += weight * 1.5
                # Contains
                else:
                    field_score += weight * 1.0

        if field_score > 0 and field_name not in matched_fields:
            matched_fields.append(field_name)

        return field_score

    # Search in name fields
    if search_name:
        # Class name (e.g., "AddNode")
        total_score += check_field(node_cls.__name__, 'name', FIELD_WEIGHTS['name'])

        # Display name (node_name or NODE_NAME attribute)
        display_name = getattr(node_cls, 'node_name', None) or getattr(node_cls, 'NODE_NAME', None)
        if display_name:
            total_score += check_field(str(display_name), 'node_name', FIELD_WEIGHTS['node_name'])

    # Search in category
    if search_class:
        total_score += check_field(category, 'class', FIELD_WEIGHTS['class'])

    # Search in subcategory
    if search_subclass and subcategory:
        total_score += check_field(subcategory, 'subclass', FIELD_WEIGHTS['subclass'])

    # Search in description
    if search_description:
        description = (
            getattr(node_cls, 'node_description', None) or
            getattr(node_cls, 'NODE_DESCRIPTION', None) or
            getattr(node_cls, '__doc__', None)
        )
        if description:
            total_score += check_field(str(description), 'description', FIELD_WEIGHTS['description'])

    # Search in tags
    if search_tags:
        tags = getattr(node_cls, 'node_tags', None) or getattr(node_cls, 'NODE_TAGS', None)
        if tags:
            if isinstance(tags, (list, tuple)):
                tags_str = " ".join(str(t) for t in tags)
            else:
                tags_str = str(tags)
            total_score += check_field(tags_str, 'tags', FIELD_WEIGHTS['tags'])

    return total_score, matched_fields


def similarity_ratio(s1: str, s2: str) -> float:
    """
    Calculate similarity ratio between two strings.
    Uses a simple character-overlap approach.

    Returns:
        Float between 0.0 (no similarity) and 1.0 (identical).
    """
    if not s1 or not s2:
        return 0.0

    if s1 == s2:
        return 1.0

    # Simple character overlap ratio
    len1, len2 = len(s1), len(s2)

    # Count matching characters (allowing for different positions)
    matches = 0
    s2_chars = list(s2)

    for char in s1:
        if char in s2_chars:
            matches += 1
            s2_chars.remove(char)

    # Calculate ratio based on the longer string
    return (2.0 * matches) / (len1 + len2)
