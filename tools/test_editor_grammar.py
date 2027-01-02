"""Static regression checks for the dependency-free editor integration."""
import json
import pathlib
import re
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1] / "editors" / "vscode"


class EditorGrammar(unittest.TestCase):
    def test_manifest_and_grammar_references(self):
        manifest = json.loads((ROOT / "package.json").read_text(encoding="utf-8"))
        contribution = manifest["contributes"]
        language = contribution["languages"][0]
        self.assertEqual(language["extensions"], [".qore"])
        config = json.loads((ROOT / language["configuration"]).read_text(encoding="utf-8"))
        self.assertEqual(config["comments"]["lineComment"], "//")
        registration = contribution["grammars"][0]
        grammar = json.loads((ROOT / registration["path"]).read_text(encoding="utf-8"))
        self.assertEqual(registration["scopeName"], grammar["scopeName"])
        self.assertEqual(registration["language"], language["id"])

        def walk(node):
            if isinstance(node, dict):
                for key, value in node.items():
                    if key in ("match", "begin", "end"):
                        re.compile(value)
                    elif key == "include" and value.startswith("#"):
                        self.assertIn(value[1:], grammar["repository"])
                    else:
                        walk(value)
            elif isinstance(node, list):
                for value in node:
                    walk(value)

        walk(grammar)
        numbers = grammar["repository"]["numbers"]["patterns"][0]["match"]
        self.assertEqual(re.findall(numbers, "0..=10 0xFF 2.5e2"), ["0", "10", "0xFF", "2.5e2"])
