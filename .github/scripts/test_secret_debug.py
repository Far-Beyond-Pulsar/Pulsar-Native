"""A value that holds a password, token or key does not print it with `{:?}`: logs and crash reports keep
whatever is printed.

A struct or enum that derives `Debug` marks such a field `#[debug(skip)]` (`derive_more::Debug`), or writes
`Debug` itself.
"""

import pathlib
import re
import subprocess
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
# Submodules are their own repositories and are not listed by `git ls-files`.
SCANNED = ["crates/core", "crates/editor", "crates/subsystems", "plugins/installed", "tools"]
# The MCP server's endpoint types are not covered yet.
LEFT_OUT = ("crates/core/pulsar_mcp/",)

FIELD = re.compile(
    r"^\s*(?:pub(?:\([a-z]+\))?\s+)?"
    r"((?:\w+_)?(?:token|secret|password|passphrase|api_key|private_key|session_key|access_key)s?)"
    r"\s*:\s*(?:Option<\s*)?(?:String|Vec<u8>|\[u8)"
)
# A variant written on one line: `Join { peer: String, password: String },`.
INLINE = re.compile(r"[{,]\s*(?=\w+\s*:)")
TYPE = re.compile(r"^\s*(?:pub(?:\([a-z]+\))?\s+)?(?:struct|enum)\s+(\w+)")
HIDDEN = re.compile(r'#\[debug\((?:skip|ignore|"[^{}]*")\)\]')


def printed_secrets(source):
    """`(line, type, field)` of every secret field that a derived `Debug` prints."""
    found = []
    attributes = ""
    name = None
    depth = 0
    for number, line in enumerate(source.split("\n"), 1):
        code = line.split("//")[0]
        stripped = code.strip()
        if name is None:
            started = TYPE.match(code)
            if started and re.search(r"derive\([^)]*\bDebug\b", attributes):
                name = started.group(1)
                attributes = ""
            elif stripped.startswith("#[") or attributes.count("[") > attributes.count("]"):
                attributes += stripped
                continue
            else:
                if stripped:
                    attributes = ""
                continue
        if stripped.startswith("#["):
            attributes += stripped
        else:
            for part in [code] + INLINE.split(code)[1:]:
                field = FIELD.match(part)
                if field and not HIDDEN.search(attributes):
                    found.append((number, name, field.group(1)))
            if stripped:
                attributes = ""
        opened = code.count("{")
        depth += opened - code.count("}")
        # The end of the body, or a tuple or unit struct, which has no named field.
        if depth <= 0 and ("}" in code or (not opened and code.rstrip().endswith(";"))):
            name, depth, attributes = None, 0, ""
    return sorted(set(found))


class SecretDebug(unittest.TestCase):
    def test_a_printed_secret_is_refused(self):
        source = """
#[derive(Clone, Debug)]
pub struct Login {
    pub user: String,
    /// Who may join.
    pub password: Option<String>,
}

#[derive(Debug)]
enum Message {
    Join {
        join_token: String,
    },
    Leave { session_key: Vec<u8> },
}
"""
        self.assertEqual(
            printed_secrets(source),
            [(6, "Login", "password"), (12, "Message", "join_token"), (14, "Message", "session_key")],
        )

    def test_a_hidden_secret_passes(self):
        source = """
#[derive(Clone, derive_more::Debug)]
pub struct Login {
    #[debug(skip)]
    pub password: String,
}

#[derive(Clone)]
pub struct Unprinted {
    pub password: String,
}
"""
        self.assertEqual(printed_secrets(source), [])

    def test_no_type_in_the_repository_prints_a_secret(self):
        files = subprocess.check_output(["git", "ls-files", "--", *SCANNED], cwd=ROOT, text=True).split("\n")
        wrong = []
        for path in files:
            if not path.endswith(".rs") or path.startswith(LEFT_OUT):
                continue
            source = (ROOT / path).read_text(encoding="utf-8")
            wrong += [f"{path}:{line}: {kind}.{field}" for line, kind, field in printed_secrets(source)]
        self.assertEqual(wrong, [], "mark these `#[debug(skip)]` with `derive_more::Debug`")


if __name__ == "__main__":
    unittest.main()
