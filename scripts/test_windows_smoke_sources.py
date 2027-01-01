"""Check the Git inventory before building Windows and running native UI tests."""

import ast
import re
import subprocess
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ".github/workflows/desktop.yml"


def references(source, text):
    if source == WORKFLOW:
        return set(re.findall(r"\bscripts/smoke_windows_\w+\.py\b", text))
    # Optional scenarios pass literal helper filenames to the isolated desktop.
    names = set(re.findall(r"\bsmoke_windows_\w+\.ps1\b", text))
    if source.endswith(".py"):
        for node in ast.walk(ast.parse(text, filename=source)):
            if isinstance(node, ast.ImportFrom) and node.module and node.module.startswith("smoke_"):
                names.add(node.module + ".py")
            if isinstance(node, ast.Import):
                names.update(alias.name + ".py" for alias in node.names if alias.name.startswith("smoke_"))
        if re.search(r"""Path\(__file__\)\.with_suffix\(["']\.ps1["']\)""", text):
            names.add(Path(source).with_suffix(".ps1").name)
    return {"scripts/" + name for name in names}


class WindowsSmokeSources(unittest.TestCase):
    def test_tracked_helpers(self):
        # An untracked helper can make a local run pass and disappear in a clean checkout.
        listing = subprocess.check_output(
            ["git", "ls-files", "-z", "--", WORKFLOW, "scripts"], cwd=ROOT
        )
        tracked = set(listing.decode("utf-8").split("\0"))
        self.assertIn(WORKFLOW, tracked)
        available = {name for name in tracked if (ROOT / name).is_file()}
        for source in sorted(tracked):
            if source == WORKFLOW or source.startswith("scripts/smoke_") and source.endswith((".py", ".ps1")):
                with self.subTest(source=source):
                    text = (ROOT / source).read_text(encoding="utf-8-sig")
                    self.assertEqual(references(source, text) - available, set())


if __name__ == "__main__":
    unittest.main()
