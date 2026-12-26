"""Generate Graphite test reports for a trusted, single-file C or Rust program.

This command compiles and executes both revisions with the user's permissions.
Temporary directories isolate the build products, not the running code.
"""
import argparse
import json
from pathlib import Path, PurePosixPath
import platform
import re
import secrets
import subprocess
import sys
import tempfile


def git(*args):
    return subprocess.check_output(["git", *args], timeout=30).decode("utf-8")


def instrument(text, probes, rust, marker):
    lines = text.splitlines(keepends=True)
    for name, line in probes:
        if not 1 <= line <= len(lines):
            raise ValueError(f"{name} line {line} outside source")
        if rust:
            code = f'std::eprintln!("{marker}{name}={{}}", {name});'
        else:
            code = f'fprintf(stderr, "{marker}{name}=%jd\\n", (intmax_t)({name}));'
        lines[line - 1] += "\n" + code + "\n"
    prefix = "" if rust else "#include <stdint.h>\n#include <stdio.h>\n"
    return prefix + "".join(lines)


def collect(revision, path, probes, inputs, marker):
    rust = path.endswith(".rs")
    code = instrument(git("cat-file", "blob", f"{revision}:{path}"), probes, rust, marker)
    compiler = ["rustc", "--edition=2024"] if rust else ["cc", "-std=c11"]
    with tempfile.TemporaryDirectory(prefix="graphite-observe-") as directory:
        root = Path(directory)
        src = root / ("probe.rs" if rust else "probe.c")
        src.write_text(code, encoding="utf-8")
        binary = root / "probe"
        subprocess.run([*compiler, src, "-o", binary], cwd=root, check=True, timeout=60)
        cases = []
        for i, value in enumerate(inputs):
            case_dir = root / str(i)
            case_dir.mkdir()
            result = subprocess.run([binary], cwd=case_dir, input=(value + "\n").encode(),
                                    capture_output=True, timeout=10)
            values = {name: [] for name, _ in probes}
            for record in result.stderr.decode(errors="replace").splitlines():
                if not record.startswith(marker):
                    continue
                name, raw = record[len(marker):].split("=", 1)
                number = int(raw)
                if not -(2**63) <= number < 2**63 or len(values[name]) >= 4096:
                    raise ValueError(f"{name} exceeds signed 64-bit range or 4096 samples")
                values[name].append(number)
            cases.append({
                "test": path, "input": value, "run": f"{revision[:12]}-{i}",
                "status": "pass" if result.returncode == 0 else f"exit {result.returncode}",
                "output": result.stdout.decode("utf-8"),
                "probes": [{"path": path, "line": line, "name": name, "values": values[name]}
                           for name, line in probes],
            })
    return {"revision": revision, "cases": cases, "harness": "graphite-stdin-v1",
            "environment": platform.platform() + " " + compiler[0]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run-trusted", action="store_true", required=True,
                        help="allow compiling and executing BOTH revisions without sandboxing")
    parser.add_argument("--target", required=True, help="branch to find the merge base with")
    parser.add_argument("--head", default="HEAD")
    parser.add_argument("--source", required=True, help="repository-relative .rs or .c path")
    parser.add_argument("--probe", action="append", required=True, metavar="NAME:BASE_LINE:HEAD_LINE",
                        help="read an integer after complete statement lines, numbered from one")
    parser.add_argument("--input", action="append", required=True, help="one stdin value per run")
    args = parser.parse_args()
    path = PurePosixPath(args.source)
    if path.is_absolute() or ".." in path.parts or path.suffix not in {".rs", ".c"}:
        parser.error("use a relative .rs or .c path")
    probes = [[], []]
    names = set()
    for spec in args.probe:
        match = re.fullmatch(r"([A-Za-z_]\w*):([1-9]\d*):([1-9]\d*)", spec, re.ASCII)
        if not match or match[1] in names:
            parser.error("each probe needs a unique identifier and two positive lines")
        names.add(match[1])
        for side in range(2):
            probes[side].append((match[1], int(match[2 + side])))
    if len(set(args.input)) != len(args.input):
        parser.error("use distinct input values")
    target, head = [git("rev-parse", "--verify", "--end-of-options", ref + "^{commit}").strip()
                    for ref in (args.target, args.head)]
    base = git("merge-base", target, head).strip()
    marker = "GRAPHITE_" + secrets.token_hex(12) + "_"
    reports = [collect(rev, str(path), side, args.input, marker)
               for rev, side in zip((base, head), probes)]
    text = json.dumps(reports, separators=(",", ":"))
    if len(text) >= 1024 * 1024:
        parser.error("report exceeds 1 MiB, use fewer inputs or probes")
    print(text)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"Collection failed: {error}")
