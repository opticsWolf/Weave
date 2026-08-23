# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

The node registry proper: registration, lookup, and category queries.

Search *scoring* lives in :mod:`weave.registry.search`; display-metadata
resolution lives in :mod:`weave.registry.metadata`.  ``NodeRegistry``
keeps thin delegate methods for both so the established call sites
(``NODE_REGISTRY.search(...)``, ``NODE_REGISTRY.get_node_display_name(...)``)
stay valid.
"""

from typing import Dict, List, Type, Union, Optional, Any, TYPE_CHECKING
from collections import defaultdict

# Use TYPE_CHECKING to avoid circular imports during runtime
if TYPE_CHECKING:
    from weave.node.base import ActiveNode, ManualNode

from weave.logger import get_logger
from weave.registry import metadata
from weave.registry.search import (
    FIELD_WEIGHTS,
    SearchResult,
    calculate_match_score,
    similarity_ratio,
)

log = get_logger("Registry")

# Type alias for our node classes
NodeCls = Type[Union['ActiveNode', 'ManualNode']]


class NodeRegistry:
    """
    Central repository for all available node types.

    Structure:
        Category -> Subcategory (Optional[str]) -> List[NodeClass]
    """

    #: kept as a class attribute for API stability; the values live in
    #: :mod:`weave.registry.search`.
    FIELD_WEIGHTS = FIELD_WEIGHTS

    def __init__(self) -> None:
        # Structure: { "Category": { "Subcategory": [NodeClass, ...], None: [DirectNode, ...] } }
        self._tree: Dict[str, Dict[Optional[str], List[NodeCls]]] = defaultdict(lambda: defaultdict(list))
        # Structure: { "NodeClassName": NodeClass }
        self._flat_map: Dict[str, NodeCls] = {}

    # ==========================================================================
    # REGISTRATION & LOOKUP
    # ==========================================================================

    def register(self, cls: NodeCls) -> NodeCls:
        """
        Registers a class. Intended to be used as a decorator.
        Reads 'node_class' and 'node_subclass' from the class attributes.

        If 'node_subclass' is None or missing, the node is registered directly
        under the category using 'None' as the key.
        """
        # 1. Extract Metadata (Safely)
        category: str = getattr(cls, "node_class", "Uncategorized")
        subcategory: Optional[str] = getattr(cls, "node_subclass", None)
        name: str = cls.__name__

        # 2. Duplicate Check
        if name in self._flat_map:
            log.warning(f"Warning: Overwriting node type '{name}'")

        # 3. Store in Flat Map (O(1))
        self._flat_map[name] = cls

        # 4. Store in Tree (O(1))
        target_list = self._tree[category][subcategory]
        if cls not in target_list:
            target_list.append(cls)

        return cls

    def get_tree(self) -> Dict[str, Dict[Optional[str], List[NodeCls]]]:
        """
        Returns the hierarchical structure for UI generation (Menus).
        """
        clean_tree: Dict[str, Dict[Optional[str], List[NodeCls]]] = {}

        for category, sub_dict in self._tree.items():
            if not sub_dict:
                continue

            clean_sub_dict: Dict[Optional[str], List[NodeCls]] = {}

            for subcategory, node_list in sub_dict.items():
                if node_list:
                    clean_sub_dict[subcategory] = node_list

            if clean_sub_dict:
                clean_tree[category] = clean_sub_dict

        return clean_tree

    def get_node_class(self, class_name: str) -> Optional[NodeCls]:
        """Lookup a class type by its name (string)."""
        return self._flat_map.get(class_name)

    def instantiate(self, class_name: str, *args: Any, **kwargs: Any) -> Optional[Any]:
        """Factory method to create a node instance from a string name."""
        cls = self.get_node_class(class_name)
        if cls:
            return cls(*args, **kwargs)

        log.error(f"Error: Node type '{class_name}' not found.")
        return None

    # ==========================================================================
    # CATEGORY QUERIES
    # ==========================================================================

    def search_by_category(self, category: str, case_sensitive: bool = False) -> List[NodeCls]:
        """
        Get all nodes in a specific category.

        Args:
            category: The category name to filter by.
            case_sensitive: Whether matching is case-sensitive.

        Returns:
            List of node classes in the specified category.
        """
        results: List[NodeCls] = []

        for cat, sub_dict in self._tree.items():
            cat_match = cat if case_sensitive else cat.lower()
            search_cat = category if case_sensitive else category.lower()

            if cat_match == search_cat:
                for node_list in sub_dict.values():
                    results.extend(node_list)

        return results

    def search_by_subcategory(
        self,
        subcategory: str,
        category: Optional[str] = None,
        case_sensitive: bool = False
    ) -> List[NodeCls]:
        """
        Get all nodes in a specific subcategory.

        Args:
            subcategory: The subcategory name to filter by.
            category: Optional category to also filter by.
            case_sensitive: Whether matching is case-sensitive.

        Returns:
            List of node classes in the specified subcategory.
        """
        results: List[NodeCls] = []

        for cat, sub_dict in self._tree.items():
            # Check category filter if provided
            if category is not None:
                cat_match = cat if case_sensitive else cat.lower()
                search_cat = category if case_sensitive else category.lower()
                if cat_match != search_cat:
                    continue

            for subcat, node_list in sub_dict.items():
                if subcat is None:
                    continue

                subcat_match = subcat if case_sensitive else subcat.lower()
                search_subcat = subcategory if case_sensitive else subcategory.lower()

                if subcat_match == search_subcat:
                    results.extend(node_list)

        return results

    def get_all_categories(self) -> List[str]:
        """
        Get a list of all registered categories.

        Returns:
            Sorted list of category names.
        """
        return sorted(self._tree.keys())

    def get_all_subcategories(self, category: Optional[str] = None) -> List[str]:
        """
        Get a list of all registered subcategories.

        Args:
            category: If provided, only return subcategories within this category.

        Returns:
            Sorted list of subcategory names (excludes None).
        """
        subcategories: set[str] = set()

        for cat, sub_dict in self._tree.items():
            if category is not None and cat != category:
                continue

            for subcat in sub_dict.keys():
                if subcat is not None:
                    subcategories.add(subcat)

        return sorted(subcategories)

    def get_all_nodes(self) -> List[NodeCls]:
        """
        Get a flat list of all registered node classes.

        Returns:
            List of all registered node classes.
        """
        return list(self._flat_map.values())

    # ==========================================================================
    # SEARCH (scoring delegated to weave.registry.search)
    # ==========================================================================

    def search(
        self,
        query: str,
        *,
        search_name: bool = True,
        search_class: bool = True,
        search_subclass: bool = True,
        search_description: bool = True,
        search_tags: bool = True,
        case_sensitive: bool = False,
        min_score: float = 0.0,
        limit: Optional[int] = None,
        category_filter: Optional[str] = None,
        subcategory_filter: Optional[str] = None,
    ) -> List[SearchResult]:
        """
        Search for nodes matching the given query across multiple fields.

        Args:
            query: The search string. Supports multiple space-separated terms.
            search_name: Search in class name and node_name/NODE_NAME attributes.
            search_class: Search in node_class (category).
            search_subclass: Search in node_subclass (subcategory).
            search_description: Search in node_description/NODE_DESCRIPTION.
            search_tags: Search in node_tags/NODE_TAGS list.
            case_sensitive: Whether the search is case-sensitive.
            min_score: Minimum relevance score to include in results.
            limit: Maximum number of results to return (None = unlimited).
            category_filter: Only search within this category (exact match).
            subcategory_filter: Only search within this subcategory (exact match).

        Returns:
            List of SearchResult objects sorted by relevance score (descending).

        Example:
            >>> results = NODE_REGISTRY.search("math add")
            >>> for r in results:
            ...     print(f"{r.node_cls.__name__}: {r.score:.1f} ({r.matched_fields})")
        """
        if not query or not query.strip():
            return []

        # Normalize query
        query_normalized = query if case_sensitive else query.lower()
        terms = query_normalized.split()

        results: List[SearchResult] = []

        # Iterate through all registered nodes
        for category, sub_dict in self._tree.items():
            # Apply category filter if specified
            if category_filter is not None:
                filter_cat = category_filter if case_sensitive else category_filter.lower()
                check_cat = category if case_sensitive else category.lower()
                if check_cat != filter_cat:
                    continue

            for subcategory, node_list in sub_dict.items():
                # Apply subcategory filter if specified
                if subcategory_filter is not None:
                    if subcategory is None:
                        continue
                    filter_sub = subcategory_filter if case_sensitive else subcategory_filter.lower()
                    check_sub = subcategory if case_sensitive else subcategory.lower()
                    if check_sub != filter_sub:
                        continue

                for node_cls in node_list:
                    score, matched_fields = calculate_match_score(
                        node_cls,
                        terms,
                        category,
                        subcategory,
                        case_sensitive=case_sensitive,
                        search_name=search_name,
                        search_class=search_class,
                        search_subclass=search_subclass,
                        search_description=search_description,
                        search_tags=search_tags,
                    )

                    if score > min_score and matched_fields:
                        results.append(SearchResult(
                            node_cls=node_cls,
                            score=score,
                            matched_fields=matched_fields,
                            category=category,
                            subcategory=subcategory,
                        ))

        # Sort by score (descending), then by name (ascending) for stable ordering
        results.sort(key=lambda r: (-r.score, r.node_cls.__name__))

        # Apply limit if specified
        if limit is not None and limit > 0:
            results = results[:limit]

        return results

    def fuzzy_search(
        self,
        query: str,
        *,
        threshold: float = 0.6,
        limit: Optional[int] = None,
    ) -> List[SearchResult]:
        """
        Perform fuzzy search using simple character-based similarity.

        This is useful when users might misspell node names.

        Args:
            query: The search string.
            threshold: Minimum similarity ratio (0.0 to 1.0) to include results.
            limit: Maximum number of results to return.

        Returns:
            List of SearchResult objects sorted by similarity score.
        """
        if not query:
            return []

        query_lower = query.lower()
        results: List[SearchResult] = []

        for category, sub_dict in self._tree.items():
            for subcategory, node_list in sub_dict.items():
                for node_cls in node_list:
                    # Calculate similarity against class name
                    class_name = node_cls.__name__.lower()
                    similarity = similarity_ratio(query_lower, class_name)

                    # Also check display name
                    display_name = getattr(node_cls, 'node_name', None) or getattr(node_cls, 'NODE_NAME', None)
                    if display_name:
                        display_similarity = similarity_ratio(query_lower, str(display_name).lower())
                        similarity = max(similarity, display_similarity)

                    if similarity >= threshold:
                        results.append(SearchResult(
                            node_cls=node_cls,
                            score=similarity * 10,  # Scale to be comparable with regular search
                            matched_fields=['fuzzy'],
                            category=category,
                            subcategory=subcategory,
                        ))

        results.sort(key=lambda r: -r.score)

        if limit is not None and limit > 0:
            results = results[:limit]

        return results

    # ==========================================================================
    # NODE METADATA (delegated to weave.registry.metadata)
    # ==========================================================================

    get_node_display_name = staticmethod(metadata.get_display_name)
    get_node_description = staticmethod(metadata.get_description)
    get_node_tags = staticmethod(metadata.get_tags)
    get_node_icon_stem = staticmethod(metadata.get_icon_stem)
    get_node_class_icon_stem = staticmethod(metadata.get_class_icon_stem)
    get_node_subclass_icon_stem = staticmethod(metadata.get_subclass_icon_stem)
    get_node_icon_dir = staticmethod(metadata.get_icon_dir)

    def get_node_icon(self, node_cls: NodeCls) -> Optional[Any]:
        """Return a theme-aware ``QIcon`` for a node class (see metadata.get_icon)."""
        return metadata.get_icon(node_cls)

    def clear_icon_cache(self) -> None:
        """Flush the tinted-icon cache (see metadata.clear_icon_cache)."""
        metadata.clear_icon_cache()


# --- Global Singleton ---
NODE_REGISTRY = NodeRegistry()


def register_node(cls: NodeCls) -> NodeCls:
    """
    Decorator to register a node class.

    Usage:
        @register_node
        class MyNode(BaseNode):
            node_class = "Math"
            node_subclass = "Trig"  # Optional
            node_description = "Performs trigonometric calculations"  # Optional
            node_tags = ["sin", "cos", "tan"]  # Optional
            ...
    """
    return NODE_REGISTRY.register(cls)
