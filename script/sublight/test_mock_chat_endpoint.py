#!/usr/bin/env python3
"""Checks of what mock_chat_endpoint reads out of the messages the harness sends it.

Each check posts a request to the server on loopback and reads the streamed answer. The messages are
laid out as crates/sublight_harness builds them: src/prompt/mod.rs for the main agent,
src/tools/cli/state.rs and src/transcript/subagent.rs for the command helper.

Run: script/sublight/test_mock_chat_endpoint.py
"""

import http.client
import importlib.machinery
import importlib.util
import json
import sys
import threading
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
SCRIPT = Path(__file__).with_name("mock_chat_endpoint")
LOADER = importlib.machinery.SourceFileLoader("mock_chat_endpoint", str(SCRIPT))
mock = importlib.util.module_from_spec(importlib.util.spec_from_loader(LOADER.name, LOADER))
LOADER.exec_module(mock)
mock.CHUNK_DELAY = 0
mock.Handler.log_request_line = lambda *_: None

ENVIRONMENT = ("Context about my environment, in case it is useful:\n<environment>\n"
               "Working directory: /work/interactive\nShell: zsh 5.9\n</environment>\n\n"
               "<system-reminder>Only bring up this environment context when it is directly relevant "
               "to what I ask.</system-reminder>")
CUT_OFF_REMINDER = ("<system-reminder>Your previous response was cut off. Continue from where it "
                    "stopped, without repeating what you already wrote.</system-reminder>")
ATTACHED_COMMAND = ("<attached_command>\nCommand: git rebase -i\nExit code: 1\nOutput:\n"
                    "Starting interactive rebase, see `man` and /usr/share/man\n</attached_command>")
SELECTED_TEXT = "<selected_text>\ninteractive: use keys:ctrl-c or `quit` after 30s\n</selected_text>"
ATTACHED_FILES = ("<attached_files>\nI attached these files. Read them with `read_files` when you "
                  "need their contents.\n/work/first.txt\n/work/my notes.txt\n</attached_files>")
STATE = "The command is still running.\nRunning for: 2 s\nOutput so far:\n$"
QUESTION_TASK = "Answer the user's question below about this running command."

MAIN_TOOLS = ["run_shell_command", "read_command_output", "read_files", "grep", "file_glob",
              "edit_files", "create_file", "ask_user_question"]
HELPER_TOOLS = ["write_line", "write_text", "press_keys", "read_output", "hand_over_to_user"]


def joined(*parts):
    return "\n\n".join(parts)


def user(*parts):
    return {"role": "user", "content": joined(*parts)}


def opening(task, command, *asked, state=STATE):
    """The first message to a command helper."""
    return user(f"Task: {task}", f"Command:\n{command}", *asked, state)


class MockCase(unittest.TestCase):
    maxDiff = None

    @classmethod
    def setUpClass(cls):
        cls.server = mock.Server(("127.0.0.1", 0), None)
        threading.Thread(target=cls.server.serve_forever, daemon=True).start()

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.server.server_close()

    def answer(self, model, messages, tools):
        """The text and the calls, each as (tool, arguments), the mock answers `messages` with."""
        body = {"model": model, "stream": True, "messages": messages,
                "tools": [{"type": "function", "function": {"name": name}} for name in tools]}
        connection = http.client.HTTPConnection("127.0.0.1", self.server.server_address[1], timeout=10)
        try:
            connection.request("POST", "/v1/chat/completions", json.dumps(body))
            stream = connection.getresponse().read().decode()
        finally:
            connection.close()
        text, calls = "", []
        for line in stream.splitlines():
            data = line.removeprefix("data: ")
            if data in ("", "[DONE]"):
                continue
            for choice in json.loads(data)["choices"]:
                text += choice["delta"].get("content", "")
                for part in choice["delta"].get("tool_calls", []):
                    if "id" in part:
                        calls.append([part["function"]["name"], ""])
                    calls[-1][1] += part["function"]["arguments"]
        return text, [(name, json.loads(arguments)) for name, arguments in calls]


class HelperDirectives(MockCase):
    def calls(self, *messages):
        return self.answer("run-command", list(messages), HELPER_TOOLS)[1]

    def test_the_command_s_own_text_gives_no_directive(self):
        for command in ["echo handover", "server --mode type:prod", "stty intr keys:ctrl-c"]:
            with self.subTest(command=command):
                text, calls = self.answer("run-command", [opening("interactive", command)], HELPER_TOOLS)
                self.assertEqual(calls, [])
                self.assertTrue(text.startswith("The helper has nothing to do."), text)

    def test_a_question_about_the_command_gives_no_directive_of_the_command(self):
        asked = opening(QUESTION_TASK, "server --mode type:prod", "what is it doing?")
        self.assertEqual(self.calls(asked), [])

    def test_the_command_s_screen_gives_no_directive(self):
        self.assertEqual(self.calls(opening("interactive", "cat", state=f"{STATE} handover")), [])

    def test_the_task_the_question_and_a_later_message_each_give_a_directive(self):
        wrote = ("write_line", {"text": "Miso"})
        for name, message in [
            ("task", opening("interactive type:Miso", "echo handover")),
            ("task with an expected time",
             opening("interactive type:Miso", "echo handover", "Expected to take: 1 min")),
            ("question", opening(QUESTION_TASK, "echo handover", "please type:Miso")),
            ("second question", opening(QUESTION_TASK, "echo handover", "what is it?", "type:Miso")),
            ("later message", user("type:Miso", STATE)),
        ]:
            with self.subTest(name):
                self.assertEqual(self.calls(message), [wrote])

    def test_a_file_name_with_the_word_handover_in_it_does_not_hand_over(self):
        asked = opening(QUESTION_TASK, "cat", "what is in /tmp/handover/handover.log?")
        self.assertEqual(self.calls(asked), [])

    def test_the_sentence_around_a_directive_stays_out_of_its_argument(self):
        for words, call in [
            ("(type:Miso)", ("write_line", {"text": "Miso"})),
            ("Go on (then type:Miso).", ("write_line", {"text": "Miso"})),
            ("Send `keys:ctrl-c` now.", ("press_keys", {"keys": ["ctrl-c"]})),
            ('Send "keys:ctrl-c", now.', ("press_keys", {"keys": ["ctrl-c"]})),
            ("Stop it (with 'keys:ctrl-c').", ("press_keys", {"keys": ["ctrl-c"]})),
            ("Now type:Miso.", ("write_line", {"text": "Miso"})),
        ]:
            with self.subTest(words):
                self.assertEqual(self.calls(opening(QUESTION_TASK, "cat", words)), [call])

    def test_a_directive_in_brackets_or_quotes_hands_over(self):
        for words in ["(handover)", "Now `handover`.", "handover"]:
            with self.subTest(words):
                calls = self.calls(opening(QUESTION_TASK, "cat", words))
                self.assertEqual([name for name, _ in calls], ["hand_over_to_user"])

    def test_the_argument_s_own_punctuation_stays(self):
        for words, typed in [
            ("type:.", "."),
            ("(type:?)", "?"),
            ("type:)", ")"),
            ("type:print(2)", "print(2)"),
            ("(type:print(2)).", "print(2)"),
            ("type:'a'", "'a'"),
            ("don't wait, type:x=\"1\"", 'x="1"'),
        ]:
            with self.subTest(words):
                self.assertEqual(self.calls(opening(QUESTION_TASK, "cat", words)),
                                 [("write_line", {"text": typed})])


class MainAgentQueries(MockCase):
    def calls(self, model, *messages):
        return self.answer(model, list(messages), MAIN_TOOLS)[1]

    def test_an_interactive_query_sets_the_task(self):
        asked = user(ENVIRONMENT, "interactive `read name` type:Miso")
        self.assertEqual(self.calls("run-command", asked), [("run_shell_command", {
            "command": "read name", "interactive": True, "task": "interactive type:Miso"})])

    def test_an_answer_cut_off_before_its_call_calls_the_query_s_command(self):
        messages = [user(ENVIRONMENT, "interactive `read name` type:Miso"),
                    {"role": "assistant", "content": "Let me"}, user(CUT_OFF_REMINDER)]
        self.assertEqual(self.calls("run-command", *messages), [("run_shell_command", {
            "command": "read name", "interactive": True, "task": "interactive type:Miso"})])

    def test_an_answer_cut_off_after_a_result_quotes_the_result_again(self):
        call = {"id": "call-1", "type": "function",
                "function": {"name": "run_shell_command", "arguments": "{\"command\": \"ls\"}"}}
        messages = [user(ENVIRONMENT, "`ls`"),
                    {"role": "assistant", "content": None, "tool_calls": [call]},
                    {"role": "tool", "tool_call_id": "call-1", "content": "Cargo.toml"},
                    {"role": "assistant", "content": "The result"}, user(CUT_OFF_REMINDER)]
        self.assertEqual(self.answer("run-command", messages, MAIN_TOOLS),
                         ("The result began with:\n> Cargo.toml", []))

    def test_attachments_give_neither_the_command_nor_the_task(self):
        for attachment in [ATTACHED_COMMAND, SELECTED_TEXT, ATTACHED_FILES]:
            with self.subTest(attachment):
                self.assertEqual(
                    self.calls("run-command", user(ENVIRONMENT, "explain `ls`", attachment)),
                    [("run_shell_command", {"command": "ls"})])
                self.assertEqual(
                    self.calls("run-command", user(ENVIRONMENT, "run my server interactive", attachment)),
                    [("run_shell_command", {"command": "echo mock", "interactive": True,
                                            "task": "run my server interactive"})])

    def test_attachments_give_no_search_query_edit_text_or_answer_option(self):
        def with_files(words):
            return user(ENVIRONMENT, words, ATTACHED_COMMAND, ATTACHED_FILES)

        self.assertEqual(self.calls("search", with_files("find `main` in /repo")),
                         [("grep", {"queries": ["main"], "path": "/repo"})])
        self.assertEqual(self.calls("edit-files", with_files("write `hi` to /repo/new.txt")),
                         [("create_file", {"file_path": "/repo/new.txt", "contents": "hi",
                                           "summary": "Mock file"})])
        [(_, asked)] = self.calls("ask-user", with_files("rename `it`"))
        self.assertEqual(asked["questions"][0]["question"], "How should I handle: rename?")
        self.assertEqual(asked["questions"][0]["options"], mock.ASK_DEFAULT_OPTIONS)

    def test_the_last_attached_file_is_read_when_the_query_names_no_path(self):
        for words, path in [("read this", "/work/my notes.txt"), ("read /etc/shells", "/etc/shells")]:
            with self.subTest(words):
                self.assertEqual(self.calls("read-files", user(ENVIRONMENT, words, ATTACHED_FILES)),
                                 [("read_files", {"files": [{"path": path}]})])
        self.assertEqual(self.calls("read-files", user(ENVIRONMENT, "read this", ATTACHED_COMMAND)),
                         [("read_files", {"files": [{"path": "/etc/hosts"}]})])

    def test_a_query_after_a_failed_turn_is_read_alone(self):
        messages = user(ENVIRONMENT, "interactive `first`", ENVIRONMENT, "now `second`")
        self.assertEqual(self.calls("run-command", messages),
                         [("run_shell_command", {"command": "second"})])


if __name__ == "__main__":
    unittest.main()
