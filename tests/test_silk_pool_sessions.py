# -*- coding: utf-8 -*-
"""Session accounting on the shared server pool (spec D46/D47).

Two bugs that reading D47 exposed, and one property that keeps them fixed.

`checkout` runs once per *request*, not once per conversation, so counting
checkouts and calling the result `bound_sessions` measured requests-ever
and only ever grew -- the Pool Monitor showed that growth as bound
conversations. And `Clear Context` released a session by reaching into a
`_session_instances` dict this pool does not have, an AttributeError
swallowed by a broad `except`, so the release never happened at all.

The fix is a set of session ids and a public `release_session`. The
property worth pinning is that both operations are **idempotent**: a
conversation is bound or it is not, and neither a second request nor a
second Clear Context can move the number anywhere it should not go.

The pool is not constructed here -- doing so spawns a `llama_cpp.server`
subprocess -- so the accounting is exercised on an instance built without
`__init__`, which is exactly the surface under test and nothing else.
"""

from __future__ import annotations

import os
import sys
import threading

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.plugins.silk.functions.model_pool import GGUFModelPool  # noqa: E402


def _pool() -> GGUFModelPool:
    """A pool with only its session bookkeeping wired up."""
    pool = object.__new__(GGUFModelPool)
    pool._lock = threading.RLock()
    pool._bound_sessions = set()
    pool._client = object()
    return pool


def test_a_fresh_pool_has_no_bound_sessions():
    assert _pool().bound_sessions == 0


def test_many_requests_from_one_session_bind_it_once():
    """The bug: checkout runs per request, so counting checkouts only grew."""
    pool = _pool()
    for _ in range(10):
        assert pool.checkout("conversation-a") is pool._client
    assert pool.bound_sessions == 1


def test_two_conversations_are_two_bound_sessions():
    pool = _pool()
    pool.checkout("conversation-a")
    pool.checkout("conversation-b")
    assert pool.bound_sessions == 2


def test_an_ordinary_checkin_does_not_unbind():
    """A run ends every round with one, and the conversation is still live."""
    pool = _pool()
    pool.checkout("conversation-a")
    pool.checkin(pool._client, session_id="conversation-a")
    assert pool.bound_sessions == 1


def test_a_releasing_checkin_unbinds():
    pool = _pool()
    pool.checkout("conversation-a")
    pool.checkin(pool._client, session_id="conversation-a",
                 release_session=True)
    assert pool.bound_sessions == 0


def test_release_session_reports_whether_it_knew_the_session():
    pool = _pool()
    pool.checkout("conversation-a")
    assert pool.release_session("conversation-a") is True
    assert pool.release_session("conversation-a") is False, "already gone"
    assert pool.release_session("never-seen") is False
    assert pool.bound_sessions == 0, "a double release cannot go negative"


def test_releasing_one_conversation_leaves_the_others():
    pool = _pool()
    for name in ("a", "b", "c"):
        pool.checkout(name)
    pool.release_session("b")
    assert pool.bound_sessions == 2
    assert pool._bound_sessions == {"a", "c"}


def test_a_released_session_rebinds_on_its_next_request():
    """Clear Context is not an eviction from the pool; it is a fresh start."""
    pool = _pool()
    pool.checkout("conversation-a")
    pool.release_session("conversation-a")
    pool.checkout("conversation-a")
    assert pool.bound_sessions == 1


def test_the_snapshot_reports_distinct_conversations():
    pool = _pool()
    pool._model_path = "/models/some-model.gguf"
    pool._max_instances = 1
    pool._clear_on_return = False
    pool.prefix_report = lambda: {}
    for _ in range(5):
        pool.checkout("conversation-a")
    pool.checkout("conversation-b")

    assert pool.snapshot()["bound_sessions"] == 2, (
        "the Pool Monitor reads this; it must not be a request counter"
    )
