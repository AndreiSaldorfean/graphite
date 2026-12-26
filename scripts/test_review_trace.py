"""Integration tests with two temporary commits, no external projects."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("review_trace.py").resolve()


class TraceTest(unittest.TestCase):
    def test_explicit_opt_in(self):
        p = subprocess.run([sys.executable, SCRIPT], capture_output=True)
        self.assertNotEqual(p.returncode, 0)
        self.assertIn(b"--run-trusted", p.stderr)

    def test_both_languages(self):
        with tempfile.TemporaryDirectory() as repo:
            def git(*args):
                return subprocess.check_output(["git", *args], cwd=repo).decode().strip()

            git("init", "-q")
            git("config", "user.email", "test@example.org")
            git("config", "user.name", "Test")
            for n in (1, 2):
                Path(repo, "a.c").write_text(
                    "int main(void) {\n"
                    f"int result = {n};\n"
                    "return 0;\n}\n")
                Path(repo, "a.rs").write_text(
                    "fn main() {\n"
                    f"let result = {n};\n"
                    "}\n")
                git("add", ".")
                git("commit", "-qm", str(n))
            for src in ("a.rs", "a.c"):
                args = [sys.executable, SCRIPT, "--run-trusted", "--target", "HEAD^",
                        "--source", src, "--input", "sample", "--probe", "result:2:2"]
                a, b = json.loads(subprocess.check_output(args, cwd=repo))
                self.assertEqual(a["revision"], git("rev-parse", "HEAD^"))
                self.assertEqual(b["revision"], git("rev-parse", "HEAD"))
                for i, report in enumerate((a, b), 1):
                    case = report["cases"][0]
                    self.assertEqual(case["probes"][0]["values"], [i])
                    self.assertEqual(case["status"], "pass")
                self.assertEqual(git("status", "--porcelain"), "")


if __name__ == "__main__":
    unittest.main()
