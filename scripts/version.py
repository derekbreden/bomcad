#!/usr/bin/env python3
"""Bomcad's one version number, everywhere a part of the product declares it.

  python3 scripts/version.py                  each declaration and its version; fails if they differ
  python3 scripts/version.py --ref v2.1.1     the same, read from a commit instead of the working tree
  python3 scripts/version.py --expect 2.1.1   fails unless every declaration says 2.1.1
  python3 scripts/version.py --set 2.1.2      writes 2.1.2 everywhere and lists the files it changed

To set a new version and commit it, give --commit the commit message on stdin:

  python3 scripts/version.py --set 2.1.2 --commit < message.txt

It commits exactly the files it changed, then reads the new commit back and fails unless every
declaration in it says 2.1.2. The release run checks the tagged commit with --expect and
publishes nothing if any declaration disagrees with the tag.
"""

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SEMVER = re.compile(r"\d+\.\d+\.\d+")


def version_code(version):
    major, minor, patch = (int(p) for p in version.split("."))
    return str(major * 10000 + minor * 100 + patch)


def from_code(code):
    n = int(code)
    return f"{n // 10000}.{n // 100 % 100}.{n % 100}"


# Each declaration is a file and a pattern whose first group is the version, with converters
# when the file records it in another form. Manifests are found by name, so a new package is
# included without a change here.
FIXED = [
    ("Cargo.toml", r'(?ms)^\[workspace\.package\]\s.*?^version\s*=\s*"([^"]+)"'),
    ("desktop/tauri/src-tauri/Cargo.toml", r'(?ms)^\[package\]\s.*?^version\s*=\s*"([^"]+)"'),
    ("mobile/android/android/app/build.gradle", r'versionName\s+"([^"]+)"'),
    ("mobile/android/android/app/build.gradle", r"(?m)^[ \t]*versionCode[ \t]+(\d+)[ \t]*$", version_code, from_code),
    ("mobile/android/src/native-bridge.ts", r'deps\.appVersion \?\? "([^"]+)"'),
    ("mobile/ios/BomcadMobile/WebWorkbench/BomcadWebViewController.swift",
     r'\["CFBundleShortVersionString"\] as\? String\) \?\? "([^"]+)"'),
    ("appstore/checklist.md", r"`MARKETING_VERSION` is `([^`]+)`"),
]
TOP_LEVEL_JSON_VERSION = r'(?m)^  "version":\s*"([^"]+)"'
FOUND = [
    (re.compile(r"(^|/)(package\.json|tauri\.conf\.json|plugin\.json)$"), TOP_LEVEL_JSON_VERSION),
    (re.compile(r"(^|/)project\.yml$"), r'MARKETING_VERSION:\s*"([^"]+)"'),
    (re.compile(r"^contracts/[^/]+\.json$"), r'"contract_version":\s*"([^"]+)"'),
    (re.compile(r"^contracts/[^/]+\.yaml$"), r'(?m)^info:\n(?:  (?!version:).*\n)*  version:\s*"([^"]+)"'),
]
# The npm lock's own entry, packages[""]: its fields sit six spaces in, and the entry ends at four.
NPM_LOCK_ROOT_ENTRY = r'(?m)^(    "": \{\n(?:      .*\n)*?      "version":\s*")[^"]+(")'
CARGO_LOCKS = ["Cargo.lock", "desktop/tauri/src-tauri/Cargo.lock"]
NOT_OURS = re.compile(r"(^|/)(node_modules|dist|target|build|vendor)/")


def git(*args, stdin=None):
    done = subprocess.run(["git", "-C", str(ROOT), *args], input=stdin, capture_output=True, text=True)
    if done.returncode:
        sys.exit(f"git {' '.join(args)}: {done.stderr.strip()}")
    return done.stdout


class Source:
    """The repository as committed at `ref`, or as it stands on disk."""

    def __init__(self, ref=None):
        self.ref = ref
        listing = git("ls-tree", "-r", "--name-only", ref) if ref else git("ls-files")
        self.files = [f for f in listing.splitlines() if not NOT_OURS.search(f)]

    def read(self, rel):
        return git("show", f"{self.ref}:{rel}") if self.ref else (ROOT / rel).read_text(encoding="utf-8")


def declarations(source):
    """(file, pattern, to_text, from_text) for every place the version is declared."""
    found = [(rel, pattern, *(convert or [str, str])) for rel, pattern, *convert in FIXED]
    for rel in source.files:
        for name, pattern in FOUND:
            if name.search(rel) and re.search(pattern, source.read(rel)):
                found.append((rel, pattern, str, str))
    return found


def npm_locks(source):
    return [f for f in source.files
            if f.endswith("package-lock.json") and Path(f).with_name("package.json").as_posix() in source.files]


def workspace_blocks(text):
    """The lock's [[package]] blocks, and whether each is one of the workspace's own (no source)."""
    blocks = text.split("[[package]]")
    return blocks, [i for i, b in enumerate(blocks) if i and "\nsource = " not in b]


def read_all(source):
    """[(version, where)] for every declaration, and for every lock that records the version."""
    seen = []
    for rel, pattern, _, from_text in declarations(source):
        matches = re.findall(pattern, source.read(rel))
        if not matches:
            sys.exit(f"{rel}: the version declaration this script expects is not there")
        seen.extend((from_text(m), rel) for m in matches)
    for rel in CARGO_LOCKS:
        blocks, own = workspace_blocks(source.read(rel))
        versions = {m.group(1) for i in own for m in [re.search(r'^version = "([^"]+)"', blocks[i], re.M)] if m}
        seen.extend((v, rel) for v in sorted(versions))
    for rel in npm_locks(source):
        lock = json.loads(source.read(rel))
        for v in sorted({lock.get("version", ""), lock.get("packages", {}).get("", {}).get("version", "")}):
            seen.append((v, rel))
    return seen


def set_version(new):
    source = Source()
    changed = []

    def write(rel, text):
        if text != (ROOT / rel).read_text(encoding="utf-8"):
            (ROOT / rel).write_text(text, encoding="utf-8")
            changed.append(rel)

    for rel, pattern, to_text, _ in declarations(source):
        text = (ROOT / rel).read_text(encoding="utf-8")
        write(rel, re.sub(pattern, lambda m: m.group(0)[: m.start(1) - m.start(0)] + to_text(new)
                          + m.group(0)[m.end(1) - m.start(0):], text))
    for rel in CARGO_LOCKS:
        blocks, own = workspace_blocks((ROOT / rel).read_text(encoding="utf-8"))
        for i in own:
            blocks[i] = re.sub(r'(?m)^version = "[^"]+"', f'version = "{new}"', blocks[i], count=1)
        write(rel, "[[package]]".join(blocks))
    for rel in npm_locks(source):
        text = (ROOT / rel).read_text(encoding="utf-8")
        text = re.sub(TOP_LEVEL_JSON_VERSION, f'  "version": "{new}"', text, count=1)
        write(rel, re.sub(NPM_LOCK_ROOT_ENTRY, rf"\g<1>{new}\g<2>", text, count=1))

    wrong = [f"{rel} says {v}" for v, rel in read_all(Source()) if v != new]
    if wrong:
        sys.exit("After writing, not every declaration says " + new + ":\n" + "\n".join(wrong))
    return sorted(set(changed))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--ref", help="read the files as committed at this ref (a tag, a commit, HEAD)")
    parser.add_argument("--expect", metavar="X.Y.Z", help="fail unless every declaration says this version")
    parser.add_argument("--set", metavar="X.Y.Z", help="write this version everywhere it is declared")
    parser.add_argument("--commit", action="store_true", help="with --set: commit the changed files, message on stdin")
    args = parser.parse_args()

    if args.set:
        if args.ref or args.expect or not SEMVER.fullmatch(args.set):
            parser.error("--set takes a version like 2.1.2 and works on the working tree")
        changed = set_version(args.set)
        if not changed:
            sys.exit(f"Every declaration already says {args.set}; nothing to commit.")
        print("\n".join(changed))
        if args.commit:
            message = sys.stdin.read()
            if not message.strip():
                sys.exit("--commit needs the commit message on stdin.")
            git("commit", "-q", "-F", "-", "--", *changed, stdin=message)
            wrong = [f"{rel} says {v}" for v, rel in read_all(Source("HEAD")) if v != args.set]
            if wrong:
                sys.exit("The commit does not declare " + args.set + " everywhere:\n" + "\n".join(wrong))
            print(f"Committed {git('rev-parse', '--short', 'HEAD').strip()}: every declaration says {args.set}.")
        return
    if args.commit:
        parser.error("--commit goes with --set")

    seen = read_all(Source(args.ref))
    for version, rel in seen:
        print(f"{version:<10} {rel}")
    versions = {v for v, _ in seen}
    if args.expect and versions != {args.expect}:
        sys.exit(f"Not every declaration says {args.expect}: " + ", ".join(sorted(versions)))
    if len(versions) != 1:
        sys.exit(f"The product declares {len(versions)} versions: " + ", ".join(sorted(versions)))


if __name__ == "__main__":
    main()
