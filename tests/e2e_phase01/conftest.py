# -*- coding: utf-8 -*-
"""Pytest configuration and shared fixtures for tests/e2e_phase01."""
from __future__ import annotations

import os
import shutil
from pathlib import Path
from typing import Callable, Optional, Sequence

import pytest

from tests.e2e_phase01.harness import (
    FIXTURES_DIR,
    build_plugin_crate,
    build_provider_probe,
    locate_rust_tool,
    strip_python_from_path,
    write_plugin_manifest,
)


def pytest_configure(config: pytest.Config) -> None:
    config.addinivalue_line("markers", "tier1: Isolated per-feature happy-path E2E tests.")
    config.addinivalue_line("markers", "tier2: Boundary, negative, and corner-case E2E tests.")
    config.addinivalue_line("markers", "tier3: Pairwise cross-feature combination E2E tests.")
    config.addinivalue_line("markers", "tier4: End-to-end developer and runtime scenario tests.")


@pytest.fixture(scope="session")
def cargo_target_dir(tmp_path_factory: pytest.TempPathFactory) -> Path:
    override = os.environ.get("E2E_CARGO_TARGET_DIR")
    if override:
        d = Path(override)
        d.mkdir(parents=True, exist_ok=True)
        yield d
        return
    d = tmp_path_factory.mktemp("tg")
    yield d
    shutil.rmtree(d, ignore_errors=True)


@pytest.fixture(scope="session")
def rust_tool(cargo_target_dir: Path) -> Callable[..., Path]:
    def _get(
        bin_name: str,
        *,
        package: Optional[str] = None,
        features: Sequence[str] = (),
    ) -> Path:
        return locate_rust_tool(
            bin_name,
            cargo_target_dir,
            package=package,
            features=features,
        )

    return _get


@pytest.fixture(scope="session")
def build_plugin(cargo_target_dir: Path) -> Callable[..., object]:
    def _build(crate_dir: Path, **kwargs: object) -> object:
        return build_plugin_crate(crate_dir, cargo_target_dir, **kwargs)  # type: ignore[arg-type]

    return _build


@pytest.fixture
def zero_python_env() -> dict[str, str]:
    return strip_python_from_path()


@pytest.fixture
def manifest_writer() -> Callable[..., Path]:
    return write_plugin_manifest


@pytest.fixture(scope="session")
def fixtures_dir() -> Path:
    return FIXTURES_DIR


@pytest.fixture(scope="session")
def provider_probe(cargo_target_dir: Path, tmp_path_factory: pytest.TempPathFactory) -> Path:
    work_dir = tmp_path_factory.mktemp("pp")
    return build_provider_probe(cargo_target_dir, work_dir)
