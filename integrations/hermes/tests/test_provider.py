import json
import subprocess
import sys
import threading

STAGING = "Where is the staging server?"
HOPPER = "The staging server is called hopper, in Frankfurt."


def call(manager, tool, **args):
    return json.loads(manager.handle_tool_call(tool, args))


def recalled(manager, query):
    return [m["text"] for m in call(manager, "warm_recall", query=query)["memories"]]


def files_containing(home, text):
    needle = text.encode()
    return [p for p in (home / "warm-memory").rglob("*") if p.is_file() and needle in p.read_bytes()]


def sync(manager, user, assistant, session="s1"):
    manager.sync_all(user, assistant, session_id=session)
    assert manager.flush_pending(timeout=30)


def test_an_exchange_is_recalled_in_a_later_session_only(agent):
    first = agent("s1")
    sync(first, STAGING, HOPPER)
    assert first.prefetch_all("what is the staging server called?", session_id="s1") == ""

    later = agent("s2")
    context = later.prefetch_all("what is the staging server called?", session_id="s2")
    assert HOPPER in context
    assert "1 memory" in later.describe_recall()
    assert later.prefetch_all("write a haiku about the sea", session_id="s2") == ""
    assert later.describe_recall() == ""


def test_compressed_turns_come_back_in_the_same_session(agent):
    manager = agent("s1")
    sync(manager, STAGING, HOPPER)
    manager.on_pre_compress([])
    assert HOPPER in manager.prefetch_all("what is the staging server called?", session_id="s1")


def test_forget_erases_the_whole_exchange_from_disk(agent, home):
    manager = agent()
    long_answer = "\n".join(f"Step {i}: the staging server hopper needs restart number {i}." for i in range(80))
    sync(manager, STAGING, long_answer)
    memories = call(manager, "warm_recall", query="staging server hopper restart")["memories"]
    assert len(memories) > 1
    forgotten = call(manager, "warm_forget", ids=[memories[0]["id"]])["forgotten"]
    assert {m["id"] for m in memories} <= set(forgotten)
    assert recalled(manager, "staging server hopper restart") == []
    assert files_containing(home, "hopper") == []


def test_forgetting_a_correction_does_not_bring_back_what_it_replaced(agent):
    manager = agent()
    old = call(manager, "warm_remember", text="Ada lives on Elm Street")["id"]
    new = call(manager, "warm_remember", text="Ada lives on Oak Street", replaces=[old])["id"]
    assert recalled(manager, "where does Ada live") == ["Ada lives on Oak Street"]
    assert set(call(manager, "warm_forget", ids=[new])["forgotten"]) == {old, new}
    assert recalled(manager, "where does Ada live") == []


def test_the_store_is_encrypted_and_its_key_is_kept_apart(agent, home):
    manager = agent()
    call(manager, "warm_remember", text="The launch codeword is marzipan")
    assert recalled(manager, "launch codeword") == ["The launch codeword is marzipan"]
    assert files_containing(home, "marzipan") == []
    assert [p.name for p in (home / "warm-memory" / "keys").iterdir()] == ["main.key"]
    assert not list((home / "warm-memory" / "stores").rglob("master.key"))


def test_people_and_rooms_do_not_share_memory(agent):
    ada = agent("a", platform="telegram", user_id="1", chat_id="1", chat_type="dm")
    bob = agent("b", platform="telegram", user_id="2", chat_id="2", chat_type="dm")
    room = agent("c", platform="telegram", user_id="1", chat_id="9", chat_type="group")
    call(ada, "warm_remember", text="Ada is planning a surprise party")
    assert recalled(ada, "surprise party") == ["Ada is planning a surprise party"]
    assert recalled(bob, "surprise party") == recalled(room, "surprise party") == []


def test_agents_and_processes_write_to_one_profile_together(agent, home):
    managers = [agent(f"s{i}") for i in range(3)]
    errors = []

    def write(index, manager):
        for n in range(4):
            result = call(manager, "warm_remember", text=f"note {n} from writer {index}")
            if "error" in result:
                errors.append(result)

    script = (
        "import sys; sys.path.insert(0, sys.argv[1]); from pathlib import Path; from store import Store\n"
        "s = Store(Path(sys.argv[2]) / 'stores/main', Path(sys.argv[2]) / 'keys/main.key')\n"
        "for n in range(4): s.remember([{'text': f'note {n} from another process'}])\n"
    )
    call(managers[0], "warm_remember", text="first")
    other = subprocess.Popen([sys.executable, "-c", script, str(home / "plugins" / "warm-memory"), str(home / "warm-memory")])
    threads = [threading.Thread(target=write, args=item) for item in enumerate(managers)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    assert other.wait(timeout=60) == 0
    assert errors == []
    for manager in managers:
        assert len([t for t in json.loads(manager.handle_tool_call("warm_recall", {"query": "note writer process", "limit": 50}))["memories"] if t["text"].startswith("note")]) == 16


def test_subagents_read_but_do_not_write(agent):
    call(agent(), "warm_remember", text="The deploy tool is ansible")
    child = agent("child", agent_context="subagent")
    assert recalled(child, "deploy tool") == ["The deploy tool is ansible"]
    assert "read-only" in call(child, "warm_remember", text="nope")["error"]
    sync(child, "Which deploy tool do we use for the site?", "terraform", session="child")
    assert recalled(child, "terraform") == ["The deploy tool is ansible"]


def test_settings_are_validated_and_kept(agent, home):
    provider = agent().get_provider("warm-memory")
    provider.save_config({"auto_capture": "false", "max_recall_results": "99"}, str(home))
    manager = agent("s2")
    sync(manager, STAGING, HOPPER, session="s2")
    assert recalled(manager, "staging server") == []
    assert json.loads((home / "warm-memory" / "config.json").read_text())["max_recall_results"] == 20
