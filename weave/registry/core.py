# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The node registry proper: registration, lookup, and category queries.

Search *scoring* lives in :mod:`weave.registry.search`; display-metadata
resolution lives in :mod:`weave.registry.metadata`.  ``NodeRegistry``
keeps thin delegate methods for both so the established call sites
(``NODE_REGISTRY.search(...)``, ``NODE_REGISTRY.get_node_display_name(...)``)
stay valid.
"""

from contextlib import contextmanager
from typing import (Callable, Dict, Iterator, List, Tuple, Type, TypeVar,
                    Union, Optional, Any, TYPE_CHECKING)
from collections import defaultdict

# Use TYPE_CHECKING to avoid circular imports during runtime
if TYPE_CHECKING:
    from weave.node.base import BaseControlNode

from weave.logger import get_logger
from weave.registry import metadata
from weave.registry.search import (
    FIELD_WEIGHTS,
    SearchResult,
    calculate_match_score,
    similarity_ratio,
)

log = get_logger("Registry")

# Type alias for our node classes. `BaseControlNode` is the floor, not
# `ActiveNode | ManualNode`: `ThreadedNode` (and every node built on it)
# derives from the base directly, and registration is duck-typed anyway --
# `register()` reads class attributes and stores the class. Naming the two
# leaves made the decorator reject a whole family of legitimate nodes at
# type-check time while accepting them at runtime.
NodeCls = Type['BaseControlNode']

#: The decorator is generic so the decorated name keeps its own class.
#: With a plain alias, `@register_node` erased every node class to the
#: alias, and reading a node's own attribute after it became an error.
NodeClsT = TypeVar('NodeClsT', bound='BaseControlNode')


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
        # { "RetiredClassName": AdoptingNodeClass } — maintained here rather
        # than rebuilt per load, so a rename resolves in O(1) (§3.4).
        self._supersedes_index: Dict[str, NodeCls] = {}
        # Plain callbacks, not signals: the registry is deliberately Qt-free
        # and the Qt layer adapts these to a signal (§3.4).
        self._listeners: List[Callable[[str, Optional[NodeCls]], None]] = []
        self._generation: int = 0

    # ==========================================================================
    # CHANGE NOTIFICATION
    # ==========================================================================

    @property
    def generation(self) -> int:
        """Bumped on every mutation.

        A cheap "did anything change" check for caches.  Counting entries
        is not enough: a reload replaces a class without changing the
        count, which is exactly when a stale cache is most misleading.
        """
        return self._generation

    def add_listener(
        self, callback: Callable[[str, Optional[NodeCls]], None]
    ) -> None:
        """Call *callback(event, cls)* after every mutation.

        ``event`` is one of ``"registered"``, ``"unregistered"``,
        ``"replaced"``.  Duplicate registrations of the same callable are
        ignored so a widget that re-subscribes on show does not fan out.
        """
        if callback not in self._listeners:
            self._listeners.append(callback)

    def remove_listener(
        self, callback: Callable[[str, Optional[NodeCls]], None]
    ) -> None:
        """Detach a listener added by :meth:`add_listener`; unknown is a no-op."""
        if callback in self._listeners:
            self._listeners.remove(callback)

    def _notify(self, event: str, cls: Optional[NodeCls] = None) -> None:
        """Bump the generation and fan the event out.

        A listener that raises must not abort the mutation that triggered
        it — the registry is already consistent by this point, and a
        broken menu is not a reason to lose a loaded suite.
        """
        self._generation += 1
        for callback in list(self._listeners):
            try:
                callback(event, cls)
            except Exception:
                log.exception("Registry listener %r failed on '%s'",
                              callback, event)

    # ==========================================================================
    # REGISTRATION & LOOKUP
    # ==========================================================================

    def register(self, cls: NodeCls, *, notify: bool = True) -> NodeCls:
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
        previous = self._flat_map.get(name)
        if previous is not None and previous is not cls:
            log.warning(f"Warning: Overwriting node type '{name}'")

        # 3. Store in Flat Map (O(1))
        self._flat_map[name] = cls

        # 4. Store in Tree.  Match by __name__, never by identity: a reloaded
        #    module yields a *new* class object with the same name, and
        #    identity-matching appended a second entry every time.  Removing
        #    first also handles a class that changed its category between
        #    registrations, and reinstating it at the same index is what makes
        #    replace() keep the node's place in the menu.
        previous_pos = self._remove_from_tree(name)
        target_list = self._tree[category][subcategory]
        if previous_pos is not None and previous_pos[:2] == (category, subcategory):
            target_list.insert(min(previous_pos[2], len(target_list)), cls)
        else:
            target_list.append(cls)

        # 5. Renames this class adopts (§3.1)
        self._index_supersedes(cls, previous)

        if notify:
            self._notify("registered", cls)
        return cls

    def unregister(self, cls_or_name: Union[NodeCls, str], *,
                   notify: bool = True) -> Optional[NodeCls]:
        """Remove a class from the flat map **and** the category tree.

        Returns the class that was removed, or ``None`` if the name was
        not registered — unregistering something absent is a no-op, not
        an error, because that is the state the caller wanted.
        """
        name = cls_or_name if isinstance(cls_or_name, str) else cls_or_name.__name__
        cls = self._flat_map.pop(name, None)
        removed = self._remove_from_tree(name)
        if cls is None and removed is None:
            return None

        for old, adopter in list(self._supersedes_index.items()):
            if adopter.__name__ == name:
                del self._supersedes_index[old]

        if notify:
            self._notify("unregistered", cls)
        return cls

    def replace(self, old: Union[NodeCls, str], new: NodeCls) -> NodeCls:
        """Swap *old* for *new*, keeping its position in the tree.

        One notification, not two: a listener that rebuilt a menu on the
        intermediate state would show a moment with the node missing.
        """
        old_name = old if isinstance(old, str) else old.__name__
        position = self._find_in_tree(old_name)
        if old_name != new.__name__:
            self.unregister(old_name, notify=False)
        self.register(new, notify=False)

        # A renamed replacement lands at the end of its list; put it where
        # its predecessor sat, unless it declares a different category —
        # then the declaration wins, because that is the author speaking.
        if position is not None and new.__name__ != old_name:
            current = self._find_in_tree(new.__name__)
            if current is not None and current[:2] == position[:2]:
                node_list = self._tree[position[0]][position[1]]
                node_list.remove(new)
                node_list.insert(min(position[2], len(node_list)), new)

        self._notify("replaced", new)
        return new

    # ── internals ─────────────────────────────────────────────────────────

    def _find_in_tree(
        self, name: str
    ) -> Optional[Tuple[str, Optional[str], int]]:
        """Where the entry named *name* sits, or ``None``."""
        for category, sub_dict in self._tree.items():
            for subcategory, node_list in sub_dict.items():
                for index, existing in enumerate(node_list):
                    if existing.__name__ == name:
                        return (category, subcategory, index)
        return None

    def _remove_from_tree(
        self, name: str
    ) -> Optional[Tuple[str, Optional[str], int]]:
        """Drop the entry named *name* wherever it sits; return where it was."""
        position = self._find_in_tree(name)
        if position is not None:
            del self._tree[position[0]][position[1]][position[2]]
        return position

    def _index_supersedes(self, cls: NodeCls,
                          previous: Optional[NodeCls]) -> None:
        """Maintain ``_supersedes_index`` for *cls*, dropping *previous*' claims.

        A re-registered class may have *removed* a name from its
        ``node_supersedes``, so its old claims go before the new ones are
        recorded.  Two classes claiming the same retired name is a
        conflict the first claimant wins, loudly: silently reassigning it
        would hand one node's saved graphs to another.
        """
        if previous is not None:
            for old, adopter in list(self._supersedes_index.items()):
                if adopter is previous:
                    del self._supersedes_index[old]

        for old in getattr(cls, "node_supersedes", ()) or ():
            claimed = self._supersedes_index.get(old)
            if claimed is not None and claimed.__name__ != cls.__name__:
                log.warning(
                    "Two classes claim to supersede '%s': %s and %s. Keeping %s.",
                    old, claimed.__name__, cls.__name__, claimed.__name__,
                )
                continue
            self._supersedes_index[old] = cls

    def resolve_supersedes(self, name: str) -> Optional[NodeCls]:
        """The class that adopted the retired class *name*, if any."""
        return self._supersedes_index.get(name)

    def get_supersedes_index(self) -> Dict[str, NodeCls]:
        """Copy of the rename map, for the loader (see ``engine.migration``)."""
        return dict(self._supersedes_index)

    # ==========================================================================
    # HOT LOAD
    # ==========================================================================

    def load_suite(self, name: str):
        """Import the node suite *name* into this registry (§3.6).

        Delegates to :mod:`weave.engine.suite_loader`, imported lazily so
        the registry itself stays free of import machinery and of any
        dependency on the plugin layout.
        """
        from weave.engine.suite_loader import load_suite
        return load_suite(name, self)

    def reload_suite(self, name: str):
        """Re-import the node suite *name*, replacing its classes (§3.6).

        Registry-level only: live nodes keep their old classes until the
        Qt half (``weave.canvas.hot_reload``) swaps them.
        """
        from weave.engine.suite_loader import reload_suite
        return reload_suite(name, self)

    def discover_suites(self):
        """Suites that could be loaded (see :mod:`weave.engine.suite_loader`)."""
        from weave.engine.suite_loader import discover_suites
        return discover_suites()

    def get_tree(self, *, include_deprecated: bool = False
                 ) -> Dict[str, Dict[Optional[str], List[NodeCls]]]:
        """
        Returns the hierarchical structure for UI generation (Menus).

        ``node_deprecated`` classes stay out unless asked for: they are
        registered so saved scenes keep loading, not so new ones can be
        built from the palette. Pass ``include_deprecated=True`` to see
        everything (tests, tooling).
        """
        clean_tree: Dict[str, Dict[Optional[str], List[NodeCls]]] = {}

        for category, sub_dict in self._tree.items():
            if not sub_dict:
                continue

            clean_sub_dict: Dict[Optional[str], List[NodeCls]] = {}

            for subcategory, node_list in sub_dict.items():
                if not node_list:
                    continue
                if not include_deprecated:
                    node_list = [c for c in node_list
                                 if not getattr(c, "node_deprecated", False)]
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

# Registries that ``@register_node`` writes to instead of the singleton.
# Only the hot loader pushes here, and only around a dry-run import.
_REGISTRY_STACK: List[NodeRegistry] = []


def active_registry() -> NodeRegistry:
    """The registry ``@register_node`` currently writes to."""
    return _REGISTRY_STACK[-1] if _REGISTRY_STACK else NODE_REGISTRY


@contextmanager
def using_registry(registry: NodeRegistry) -> Iterator[NodeRegistry]:
    """Redirect ``@register_node`` to *registry* for the duration.

    This is how a suite is imported into a throwaway registry before it
    is allowed near the session's (§3.6): a plugin whose third module
    raises must not leave two of its node types registered and one
    missing.

    Deliberately **not** thread-safe — module import is a global side
    effect, so a dry run has to be the only thing importing node modules
    while it runs.  The loader asserts the main thread (§3.10).
    """
    _REGISTRY_STACK.append(registry)
    try:
        yield registry
    finally:
        _REGISTRY_STACK.pop()


def register_node(cls: Type[NodeClsT]) -> Type[NodeClsT]:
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

    A declarative :class:`weave.spec.NodeDef` is registered as the class
    its host generates (see :mod:`weave.spec.registration`); the
    decorated name stays bound to the definition itself.
    """
    if _is_node_def(cls):
        from weave.spec.registration import materialize
        active_registry().register(materialize(cls))
        return cls
    return active_registry().register(cls)


def _is_node_def(cls: Any) -> bool:
    """Is *cls* a declarative definition?  Avoids importing weave.spec
    for the common case: a definition module has already imported it."""
    import sys
    spec = sys.modules.get("weave.spec.definition")
    if spec is None:
        return False
    return isinstance(cls, type) and issubclass(cls, spec.NodeDef)
