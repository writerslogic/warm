"""Load the plugin the way Hermes does. Needs Hermes Agent 1.1.0 or later in the environment."""

import shutil
from pathlib import Path

import pytest

SOURCE = Path(__file__).resolve().parents[1]


@pytest.fixture(params=["host", "in_process"])
def home(tmp_path, monkeypatch, request):
    monkeypatch.setenv("HERMES_HOME", str(tmp_path))
    shutil.copytree(SOURCE, tmp_path / "plugins" / "warm-memory", ignore=shutil.ignore_patterns("tests", "__pycache__", ".*"))
    (tmp_path / "config.yaml").write_text(
        f"memory:\n  provider: warm-memory\nplugins:\n  enabled: [warm-memory]\n  isolation: {request.param}\n", encoding="utf-8"
    )
    return tmp_path


@pytest.fixture
def agent(home):
    from agent.memory_manager import MemoryManager
    from plugins.memory import load_memory_provider

    managers = []

    def start(session="s1", **context):
        provider = load_memory_provider("warm-memory")
        assert provider is not None and provider.is_available()
        manager = MemoryManager()
        manager.add_provider(provider)
        manager.initialize_all(session_id=session, hermes_home=str(home), **{"platform": "cli", **context})
        managers.append(manager)
        return manager

    yield start
    for manager in managers:
        manager.shutdown_all()
