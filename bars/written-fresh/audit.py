#!/usr/bin/env python3
"""Measure how far the stack is from the written-fresh bar (README.md beside this file).

Run it when you want the answer; nothing runs it for you.

    python3 bars/written-fresh/audit.py                 the scoreboard and the worst of each measure
    python3 bars/written-fresh/audit.py --all           every finding
    python3 bars/written-fresh/audit.py --only sign-in  one measure, in full
    python3 bars/written-fresh/audit.py --json          the same answers for a program
    python3 bars/written-fresh/audit.py --map FILE      an HTML picture of every route the server answers

Exit 0 when every measure meets its target, 1 when one does not, 2 when the tree could not be read.
It reads the files on disk, uncommitted work included. Standard library only.
"""

from __future__ import annotations

import argparse
import bisect
import html
import json
import re
import subprocess
import sys
from collections import Counter, defaultdict
from pathlib import Path

HAND_WRITTEN = {".rs", ".ts", ".tsx", ".swift", ".kt", ".py", ".mjs", ".cjs", ".js"}
NOT_HAND_WRITTEN = re.compile(
    r"(^|/)(dist|vendor|node_modules|generated|target|build|DerivedData)/|^docs/viewer/|\.min\.js$|\.d\.ts$"
)
TEST_PATH = re.compile(r"(^|/)(tests|e2e|e2e-live|__tests__)/|\.(test|spec)\.[a-z]+$|(^|/)tests?\.rs$|_tests?\.rs$|Tests?/")
DOCUMENTS = {".md", ".yaml", ".yml"}
LONG_FILE = 2000

RUST_TOKENS = re.compile(
    r"""//[^\n]*|/\*.*?\*/|b?r(#*)".*?"\1|b?"(?:\\.|[^"\\])*"|b?'(?:\\.[^'\n]*|[^\\'\n])'""", re.S
)
C_TOKENS = re.compile(
    r"""//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|`(?:\\.|[^`\\])*`""", re.S
)
SWIFT_TOKENS = re.compile(r'''//[^\n]*|/\*.*?\*/|"""(?:.|\n)*?"""|"(?:\\.|[^"\\\n])*"''', re.S)
PYTHON_TOKENS = re.compile(
    r'''#[^\n]*|(?:(?<![A-Za-z0-9_])[rRbBuUfF]{1,2})?(?:"""(?:\\.|[^\\])*?"""|\'\'\'(?:\\.|[^\\])*?\'\'\'|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*')''',
    re.S,
)
NOT_NEWLINE = re.compile(r"[^\n]")


class Source:
    """One file, with its comments and string contents blanked for structure matching."""

    def __init__(self, rel: str, text: str):
        self.rel = rel
        self.text = text
        self.ext = Path(rel).suffix
        self._starts = [0] + [m.end() for m in re.finditer(r"\n", text)]
        tokens = (
            RUST_TOKENS if self.ext == ".rs"
            else SWIFT_TOKENS if self.ext == ".swift"
            else PYTHON_TOKENS if self.ext == ".py"
            else C_TOKENS
        )
        code, uncommented, self.comments = [], [], []
        last = 0
        for m in tokens.finditer(text):
            tok = m.group()
            gap = text[last : m.start()]
            code.append(gap)
            uncommented.append(gap)
            blank = NOT_NEWLINE.sub(" ", tok)
            code.append(blank)
            if tok.startswith(("//", "/*")) or (self.ext == ".py" and tok.startswith("#")):
                uncommented.append(blank)
                self.comments.append((self.line(m.start()), tok))
            else:
                uncommented.append(tok)
            last = m.end()
        code.append(text[last:])
        uncommented.append(text[last:])
        self.code = "".join(code)
        self.uncommented = "".join(uncommented)
        self.test_spans = self._test_spans() if self.ext == ".rs" else []

    def line(self, offset: int) -> int:
        return bisect.bisect_right(self._starts, offset)

    def close(self, open_at: int, pair: str = "{}") -> int:
        depth = 0
        for i in range(open_at, len(self.code)):
            c = self.code[i]
            if c == pair[0]:
                depth += 1
            elif c == pair[1]:
                depth -= 1
                if depth == 0:
                    return i
        return len(self.code) - 1

    def _test_spans(self):
        spans = []
        for m in re.finditer(r"#\[cfg\(test\)\]\s*(?:#\[[^\]]*\]\s*)*(?:pub\s+)?mod\s+\w+\s*\{", self.code):
            spans.append((m.start(), self.close(m.end() - 1)))
        return spans

    def in_tests(self, offset: int) -> bool:
        return any(a <= offset <= b for a, b in self.test_spans)


def repo_root() -> Path:
    here = Path(__file__).resolve().parent
    try:
        out = subprocess.run(
            ["git", "-C", str(here), "rev-parse", "--show-toplevel"], capture_output=True, text=True, check=True
        )
        return Path(out.stdout.strip())
    except (OSError, subprocess.CalledProcessError):
        return here.parent.parent


def list_files(root: Path) -> list[str]:
    try:
        out = subprocess.run(
            ["git", "-C", str(root), "ls-files", "-co", "--exclude-standard", "-z"],
            capture_output=True, check=True,
        )
        names = [n for n in out.stdout.decode("utf-8", "replace").split("\0") if n]
    except (OSError, subprocess.CalledProcessError):
        names = [str(p.relative_to(root)) for p in root.rglob("*") if p.is_file()]
    return sorted(n for n in names if (root / n).is_file())


def describe_tree(root: Path) -> str:
    def git(*args):
        try:
            return subprocess.run(["git", "-C", str(root), *args], capture_output=True, text=True).stdout.strip()
        except OSError:
            return ""

    commit = git("rev-parse", "--short", "HEAD") or "no commit"
    dirty = len([l for l in git("status", "--porcelain").splitlines() if l.strip()])
    return f"{commit} plus {dirty} uncommitted file{'s' if dirty != 1 else ''}" if dirty else commit


class Tree:
    def __init__(self, root: Path):
        self.root = root
        self.files = list_files(root)
        self.hand = [f for f in self.files if Path(f).suffix in HAND_WRITTEN and not NOT_HAND_WRITTEN.search(f)]
        self._sources: dict[str, Source] = {}

    def read(self, rel: str) -> str:
        try:
            return (self.root / rel).read_text(encoding="utf-8", errors="replace")
        except OSError:
            return ""

    def source(self, rel: str) -> Source:
        if rel not in self._sources:
            self._sources[rel] = Source(rel, self.read(rel))
        return self._sources[rel]

    def sources(self, exts=None, tests=True):
        for rel in self.hand:
            if exts and Path(rel).suffix not in exts:
                continue
            if not tests and TEST_PATH.search(rel):
                continue
            yield self.source(rel)


# ---------------------------------------------------------------- Rust functions and the route graph

FN = re.compile(r"\bfn\s+([A-Za-z_]\w*)\s*(?:<[^>(]*>)?\s*\(")
CALL = re.compile(r"((?:[A-Za-z_]\w*\s*::\s*)*)([A-Za-z_]\w*)\s*\(")
ROUTE = re.compile(r"\.route\s*\(")
METHODS = ("get", "post", "put", "patch", "delete", "head", "options", "any")
METHOD = re.compile(r"\b(" + "|".join(METHODS) + r")\s*\(")
BARE_HANDLER = re.compile(r"[(,]\s*((?:[A-Za-z_]\w*\s*::\s*)*)([a-z_]\w*)\s*(?=[,)])")
STRING = re.compile(r'"((?:\\.|[^"\\])*)"')
NEST = re.compile(r"\.nest(?:_service)?\s*\(")
LAYER_FN = re.compile(r"\bfrom_fn(?:_with_state)?\s*\(")


class Function:
    def __init__(self, src: Source, name: str, sig_at: int, params: str, body: tuple[int, int]):
        self.src, self.name, self.sig_at, self.params, self.body = src, name, sig_at, params, body
        self.module = module_name(src.rel)
        self.key = (src.rel, name, sig_at)

    @property
    def code(self) -> str:
        return self.src.code[self.body[0] : self.body[1] + 1]

    @property
    def where(self) -> str:
        return f"{self.src.rel}:{self.src.line(self.sig_at)}"


def module_name(rel: str) -> str:
    p = Path(rel)
    if p.name in ("mod.rs", "lib.rs", "main.rs"):
        if p.parent.name == "src":
            return "crate:" + p.parent.parent.name.replace("-", "_")
        return p.parent.name
    return p.stem


def crate_of(rel: str) -> str:
    parts = Path(rel).parts
    return parts[1] if len(parts) > 2 and parts[0] == "crates" else parts[0]


def functions_of(src: Source) -> list[Function]:
    out = []
    for m in FN.finditer(src.code):
        if src.in_tests(m.start()):
            continue
        open_paren = m.end() - 1
        close_paren = src.close(open_paren, "()")
        rest = src.code[close_paren + 1 : close_paren + 600]
        brace = re.search(r"[{;]", rest)
        if not brace or brace.group() == ";":
            continue
        open_brace = close_paren + 1 + brace.start()
        out.append(Function(src, m.group(1), m.start(), src.code[open_paren + 1 : close_paren],
                            (open_brace, src.close(open_brace))))
    return out


class Rust:
    """Every non-test Rust function in the crates, indexed for call lookups."""

    def __init__(self, tree: Tree):
        self.by_name: dict[str, list[Function]] = defaultdict(list)
        self.all: list[Function] = []
        for src in tree.sources({".rs"}, tests=False):
            if not src.rel.startswith("crates/"):
                continue
            for fn in functions_of(src):
                self.all.append(fn)
                self.by_name[fn.name].append(fn)

    def resolve(self, qualifier: str, name: str, frm: Function) -> Function | None:
        cands = self.by_name.get(name)
        if not cands:
            return None
        rel = frm.src.rel
        segs = [s for s in re.split(r"\s*::\s*", qualifier) if s]
        segs = [s for s in segs if s not in ("crate", "self", "super")]
        if segs:
            last = segs[-1]
            hit = [f for f in cands if f.module in (last, "crate:" + last)]
            if not hit and last.startswith("bomcad_"):
                crate = last.removeprefix("bomcad_").replace("_", "-")
                hit = [f for f in cands if crate_of(f.src.rel) == crate]
            if hit:
                same = [f for f in hit if crate_of(f.src.rel) == crate_of(rel)]
                return (same or hit)[0]
            return None
        same_file = [f for f in cands if f.src.rel == rel]
        if same_file:
            return same_file[0]
        same_crate = [f for f in cands if crate_of(f.src.rel) == crate_of(rel)]
        return same_crate[0] if len(same_crate) == 1 else None

    def calls(self, fn: Function):
        for m in CALL.finditer(fn.code):
            target = self.resolve(m.group(1), m.group(2), fn)
            if target and target.key != fn.key:
                yield fn.body[0] + m.start(), target


class Route:
    def __init__(self, fn: Function, at: int, path: str, methods: list[str], calls: list[tuple[str, str]]):
        self.fn, self.at, self.path, self.methods, self.calls = fn, at, path, methods, calls
        self.full = path
        self.sign_in: set[str] = set()

    @property
    def where(self) -> str:
        return f"{self.fn.src.rel}:{self.fn.src.line(self.at)}"

    @property
    def kind(self) -> str:
        if "headers" in self.sign_in:
            return "word"
        return "session" if "session" in self.sign_in else "open"


HEADER_IDENTITY = re.compile(r"x-bomcad-(role|actor|roles)", re.I)
SESSION_IDENTITY = re.compile(r"\bAUTHORIZATION\b|\bCOOKIE\b|bomcad_session|\bBearer\b")


class Server:
    """The route tables: who mounts what, at which path, behind which way of knowing the caller."""

    def __init__(self, tree: Tree, rust: Rust):
        self.tree, self.rust = tree, rust
        self.routes_in: dict[tuple, list[Route]] = defaultdict(list)
        self._find_routes()
        self.builders = self._builders()
        self.edges = self._edges()
        mounted = {target.key for edges in self.edges.values() for _, target, _ in edges}
        self.roots = [f for k, f in self.builders.items() if k not in mounted]
        self.identity_roots = self._identity_roots()
        self._reach: dict[tuple, set[str]] = {}
        self.entry = next((f for f in self.roots if f.name == "build_router"), None)
        self.served: list[Route] = self._walk(self.entry) if self.entry else []
        self.stray = {f: self._walk(f) for f in self.roots if f is not self.entry}
        word_tables = {r.fn.key for r in self.served if r.kind == "word"}
        word_roots = {api_root(r.full) for r in self.served if r.kind == "word"}
        self.older = [r for r in self.served if r.fn.key in word_tables and api_root(r.full) in word_roots]

    def callers(self, fn: Function) -> tuple[int, int]:
        """How many product files and test files call this function by name."""
        qualified = re.compile(rf"\b{re.escape(fn.module.removeprefix('crate:'))}\s*::\s*{fn.name}\s*\(")
        bare = re.compile(rf"(?<![\w:]){fn.name}\s*\(")
        product = tests = 0
        for src in self.tree.sources({".rs"}):
            if not src.rel.startswith("crates/"):
                continue
            for m in list(qualified.finditer(src.code)) + (list(bare.finditer(src.code)) if len(fn.name) > 8 else []):
                if src.rel == fn.src.rel and abs(m.start() - fn.sig_at) < len(fn.name) + 8:
                    continue
                if TEST_PATH.search(src.rel) or src.in_tests(m.start()):
                    tests += 1
                else:
                    product += 1
        return product, tests

    def _find_routes(self):
        for fn in self.rust.all:
            if ".route" not in fn.code:
                continue
            src = fn.src
            for m in ROUTE.finditer(src.code, fn.body[0], fn.body[1]):
                end = src.close(m.end() - 1, "()")
                args = src.uncommented[m.end() : end]
                lit = STRING.match(args.lstrip())
                if not lit:
                    continue
                inner = src.code[m.end() : end]
                methods = METHOD.findall(inner)
                calls = [(q, n) for q, n in CALL.findall(inner) + BARE_HANDLER.findall(inner) if n not in METHODS]
                self.routes_in[fn.key].append(Route(fn, m.start(), lit.group(1), methods, calls))

    def _builders(self) -> dict[tuple, Function]:
        builders = {f.key: f for f in self.rust.all if f.key in self.routes_in}
        grew = True
        while grew:
            grew = False
            for fn in self.rust.all:
                if fn.key in builders or "Router" not in fn.src.code[fn.sig_at : fn.body[0]] + fn.code[:400]:
                    continue
                if any(t.key in builders for _, t in self.rust.calls(fn)):
                    builders[fn.key] = fn
                    grew = True
        return builders

    def _edges(self):
        edges = defaultdict(list)
        for key, fn in self.builders.items():
            src = fn.src
            nests = []
            for m in NEST.finditer(src.code, fn.body[0], fn.body[1]):
                end = src.close(m.end() - 1, "()")
                lit = STRING.match(src.uncommented[m.end() : end].lstrip())
                nests.append((m.end(), end, lit.group(1) if lit else ""))
            for at, target in self.rust.calls(fn):
                if target.key not in self.builders:
                    continue
                prefix = next((p for a, b, p in nests if a <= at <= b), "")
                stmt_start = max(src.code.rfind(";", fn.body[0], at), fn.body[0])
                stmt_end = src.code.find(";", at, fn.body[1])
                stmt_end = stmt_end if stmt_end != -1 else fn.body[1]
                guards = []
                for layer in LAYER_FN.finditer(src.code, stmt_start, stmt_end):
                    inner = src.code[layer.end() : src.close(layer.end() - 1, "()")]
                    q, _, n = re.split(r",(?![^(]*\))", inner)[-1].strip().rpartition("::")
                    g = self.rust.resolve(q, n.strip(), fn)
                    if g:
                        guards.append(g)
                edges[key].append((prefix, target, guards))
        return edges

    def _identity_roots(self) -> dict[tuple, str]:
        roots = {}
        for fn in self.rust.all:
            if crate_of(fn.src.rel) not in ("server", "auth", "wire"):
                continue
            raw = fn.src.uncommented[fn.body[0] : fn.body[1] + 1]
            if HEADER_IDENTITY.search(raw) or re.search(r"\bHEADER_(ROLE|ACTOR)\b", fn.code):
                roots[fn.key] = "headers"
            elif SESSION_IDENTITY.search(raw):
                roots[fn.key] = "session"
        return roots

    def reach(self, fn: Function, depth: int = 4) -> set[str]:
        if fn.key in self._reach:
            return self._reach[fn.key]
        self._reach[fn.key] = set()
        found = {self.identity_roots[fn.key]} if fn.key in self.identity_roots else set()
        if depth and not found:
            for _, target in self.rust.calls(fn):
                found |= self.reach(target, depth - 1)
        self._reach[fn.key] = found
        return found

    def _walk(self, root: Function) -> list[Route]:
        out, seen = [], set()
        stack = [(root, "", [])]
        while stack:
            fn, prefix, guards = stack.pop()
            if (fn.key, prefix) in seen:
                continue
            seen.add((fn.key, prefix))
            for r in self.routes_in.get(fn.key, []):
                route = Route(r.fn, r.at, r.path, r.methods, r.calls)
                route.full = (prefix + r.path).replace("//", "/") or "/"
                for g in guards:
                    route.sign_in |= self.reach(g)
                for q, n in r.calls:
                    h = self.rust.resolve(q, n, r.fn)
                    if h:
                        route.sign_in |= self.reach(h)
                out.append(route)
            for p, target, g in self.edges.get(fn.key, []):
                stack.append((target, prefix + p, guards + g))
        return sorted(out, key=lambda r: (r.fn.src.rel, r.fn.src.line(r.at)))


# ---------------------------------------------------------------- measures

class Measure:
    def __init__(self, key: str, clause: str, label: str, value, target=0, found=(), note: str = "", hits=None):
        self.key, self.clause, self.label, self.value, self.target = key, clause, label, value, target
        self.note = note
        if hits is None:
            self.found, self.summary = list(found), None
        else:
            self.found = [f"{rel}:{line}  {' '.join(text.split())[:160]}" for rel, line, text in hits]
            self.summary = by_file(hits) + ["", *examples(hits)] if hits else []

    @property
    def ok(self) -> bool:
        return self.target is None or self.value <= self.target

    def as_dict(self):
        return {"key": self.key, "clause": self.clause, "label": self.label, "value": self.value,
                "target": self.target, "ok": self.ok, "note": self.note, "found": self.found}


def by_file(hits: list[tuple[str, int, str]], top: int = 12) -> list[str]:
    counts = Counter(rel for rel, _, _ in hits)
    lines = [f"{n:>5}  {rel}" for rel, n in counts.most_common(top)]
    if len(counts) > top:
        lines.append(f"       and {len(counts) - top} more files")
    return lines


def examples(hits: list[tuple[str, int, str]], n: int = 6) -> list[str]:
    seen, out = set(), []
    for rel, line, text in hits:
        if rel in seen:
            continue
        seen.add(rel)
        out.append(f"{rel}:{line}  {' '.join(text.split())[:150]}")
        if len(out) == n:
            break
    return out


def measure_sign_in(server: Server) -> list[Measure]:
    word = [r for r in server.served if r.kind == "word"]
    kinds = {r.kind for r in server.served if r.kind != "open"}
    open_routes = [r for r in server.served if r.kind == "open"]
    return [
        Measure("sign-in", "One of each", "routes that take the caller's word for who they are", len(word),
                found=[f"{r.full:<46} {r.where}" for r in word],
                note="The handler reads the caller's role or name from a header the caller sets."),
        Measure("ways-in", "One of each", "ways the server learns who is calling", len(kinds), target=1,
                found=sorted({"a role header the caller sets" if k == "word" else "a session or token the server issued"
                              for k in kinds})),
        Measure("open-routes", "Wrong is unbuildable", "routes with no sign-in the audit can find", len(open_routes),
                target=None, found=[f"{r.full:<46} {r.where}" for r in open_routes],
                note="No target: some routes are public on purpose. Each one here should be."),
    ]


def measure_trees(server: Server) -> list[Measure]:
    by_fn = Counter(r.fn.key for r in server.served)
    tables = [f"{n:>5} routes  {server.builders[k].name}  {server.builders[k].where}" for k, n in by_fn.most_common()]
    api = {api_root(r.full) for r in server.served if r.kind != "open"}
    roots = Counter(api_root(r.full) for r in server.served if api_root(r.full) in api)
    stray = []
    for f, rs in server.stray.items():
        product, tests = server.callers(f)
        if rs and not product:
            who = f"only tests assemble it ({tests} calls)" if tests else "nothing calls it"
            stray.append(f"{len(rs):>5} routes  {f.name}  {f.where}  {who}")
    return [
        Measure("route-tables", "One of each", "places a route can be registered", len(by_fn), target=1, found=tables,
                note="Counted as functions that call .route() and are reachable from the server's entry point."),
        Measure("api-roots", "One of each", "path roots the server answers API calls under", len(roots), target=1,
                found=[f"{n:>5} routes  {root}" for root, n in roots.most_common()]),
        Measure("unmounted", "Old code leaves when new code arrives", "route tables the shipped server never mounts",
                len(stray), found=stray,
                note="A router the server's entry point never reaches and no product code assembles."),
    ]


def api_root(path: str) -> str:
    parts = [p for p in path.split("/") if p]
    if not parts:
        return "/"
    if parts[0] == "api" and len(parts) > 1 and re.fullmatch(r"v\d+", parts[1]):
        return f"/api/{parts[1]}"
    return "/" + parts[0]


def norm_path(path: str) -> str:
    return re.sub(r"\{[^}]*\}", "{}", path).rstrip("/") or "/"


def measure_contract(tree: Tree, server: Server) -> list[Measure]:
    specs = [f for f in tree.files if re.search(r"openapi[^/]*\.(ya?ml|json)$", f) and not NOT_HAND_WRITTEN.search(f)]
    declared: dict[str, str] = {}
    for spec in specs:
        in_paths = False
        for line in tree.read(spec).splitlines():
            if re.match(r"^\S", line):
                in_paths = line.startswith("paths:")
            m = re.match(r"^  (/[^:\s]*):\s*$", line) if in_paths else None
            if m:
                declared[norm_path(m.group(1))] = spec
    served = {}
    for r in server.served:
        if r.calls and "{*" not in r.full:
            served.setdefault(norm_path(r.full), r)
    missing = sorted(p for p in served if p not in declared)
    ghost = sorted(p for p in declared if p not in served)
    prose = [f for f in tree.files if re.search(r"API[-_ ]CONTRACT[^/]*\.md$", f, re.I)]
    return [
        Measure("uncontracted", "The contract is the code", "routes the server answers that the contract leaves out",
                len(missing), found=[f"{p:<52} {served[p].where}" for p in missing]),
        Measure("ghost-contract", "The contract is the code", "routes in the contract the server does not answer",
                len(ghost), found=[f"{p:<52} {declared[p]}" for p in ghost]),
        Measure("contracts", "One of each", "documents that each claim to be the API contract", len(specs) + len(prose),
                target=1, found=specs + prose),
    ]


def measure_stores(tree: Tree) -> list[Measure]:
    found = []
    for src in tree.sources({".rs"}, tests=False):
        for m in re.finditer(r"^impl(?:<[^>]*>)?\s+(?:\w+::)*EventStore\s+for\s+(\w+)", src.code, re.M):
            if not src.in_tests(m.start()):
                found.append((m.group(1), src.rel, src.line(m.start())))
    lines, on_disk = [], 0
    names = {name for name, _, _ in found}
    for name, rel, line in sorted(found):
        src = tree.source(rel)
        decl = re.search(rf"\b(?:struct|enum)\s+{name}\b[^{{;]*\{{", src.code)
        body = src.code[decl.end() : src.close(decl.end() - 1)] if decl else ""
        if any(re.search(rf"\b{other}\b", body) for other in names - {name}):
            kind = "wraps another"
        elif re.search(r"Connection|Pool|PathBuf|File\b|Sqlite|Postgres", body):
            kind = "on disk"
            on_disk += 1
        else:
            kind = "in memory"
        users = sorted({crate_of(s.rel) for s in tree.sources({".rs"}, tests=False)
                        if crate_of(s.rel) != crate_of(rel) and re.search(rf"\b{name}\b", s.code)})
        lines.append(f"{name:<22} {kind:<14} {rel}:{line}  used by: {', '.join(users) or 'its own crate only'}")
    return [Measure("stores", "One of each", "kinds of store that keep a company's records on disk", on_disk, target=None,
                    found=lines, note="No target: the product decides how many it needs. Each one here should be one it needs.")]


HISTORY = re.compile(
    r"(?<![A-Za-z])(?:[Ww]aves?|WAVE|[Pp]hases?|PHASE|[Hh]orizons?|[Gg]ates?|GATE|[Ff]oundations?)[ _-]?\d+(?![A-Za-z0-9])"
    r"|\bRound \d+\b|[Rr]ed[- ][Tt]eam|(?<![A-Za-z0-9_])rt_[a-z]|\(R\d{1,2}\)|(?<![A-Za-z0-9])RT[- ]?\d+\b"
)
GENERATION = re.compile(r"(?<![A-Za-z0-9])[vV]2(?![0-9])|(?<=[a-z])V2(?![0-9a-z])|(?<=_)v2(?![0-9])")


def measure_names(tree: Tree) -> list[Measure]:
    file_hits = [f for f in tree.hand if HISTORY.search(Path(f).name)]
    text_hits, gen_hits = [], []
    for src in tree.sources():
        raw = src.text.splitlines()
        seen_lines = set()
        for m in HISTORY.finditer(src.code):
            seen_lines.add(src.line(m.start()))
        for line, text in src.comments:
            for i, part in enumerate(text.splitlines()):
                if HISTORY.search(part):
                    seen_lines.add(line + i)
        text_hits.extend((src.rel, n, raw[n - 1].strip()) for n in sorted(seen_lines) if n <= len(raw))
    for rel in tree.files:
        if Path(rel).suffix in DOCUMENTS and not NOT_HAND_WRITTEN.search(rel) and not rel.startswith("bars/"):
            text_hits.extend((rel, i, line.strip()) for i, line in enumerate(tree.read(rel).splitlines(), 1)
                             if HISTORY.search(line))
    for src in tree.sources():
        for m in re.finditer(r"\b[A-Za-z_][A-Za-z0-9_]*\b", src.code):
            if GENERATION.search(m.group()):
                gen_hits.append((src.rel, src.line(m.start()), m.group()))
    gen_names = Counter(name for _, _, name in gen_hits)
    return [
        Measure("history-files", "Named for what it is", "files named after a stage of the project", len(file_hits),
                found=file_hits),
        Measure("history-lines", "Named for what it is", "lines that name a wave, phase, round, gate or review pass",
                len(text_hits), hits=text_hits),
        Measure("generation-names", "Named for what it is", "names that carry a generation number (v2, V2)",
                len(gen_names), found=[f"{n:>5}  {name}" for name, n in gen_names.most_common(40)],
                note="Counted as distinct identifiers. One server needs no number in its names."),
    ]


DEFINE = {
    ".rs": re.compile(r"\b(?:struct|enum|trait|type|fn|mod|const|static)\s+([A-Za-z_]\w*)"),
    ".ts": re.compile(r"\b(?:function|class|interface|type|const|enum)\s+([A-Za-z_$][\w$]*)"),
    ".tsx": re.compile(r"\b(?:function|class|interface|type|const|enum)\s+([A-Za-z_$][\w$]*)"),
    ".swift": re.compile(r"\b(?:struct|class|enum|protocol|func|typealias|actor)\s+([A-Za-z_]\w*)"),
}
TWIN = re.compile(r"^(.{5,}?)_?(?:[vV][2-9]|Legacy|legacy|Compat|compat|Old|old|New|new|Shim|shim)$")
SHIM_WORDS = re.compile(
    r"\b(backwards?[- ]compat\w*|compat(ibility)? (shim|alias|layer|wrapper|mode)|for compat\w*|shim|legacy|deprecated"
    r"|preserved for|kept for (compat\w*|old|existing))\b", re.I)


def measure_leftovers(tree: Tree, rust: Rust) -> list[Measure]:
    defined: dict[str, dict[str, tuple[str, int]]] = defaultdict(dict)
    for src in tree.sources(set(DEFINE), tests=False):
        lang = ".ts" if src.ext == ".tsx" else src.ext
        for m in DEFINE[src.ext].finditer(src.code):
            if not src.in_tests(m.start()):
                defined[lang].setdefault(m.group(1), (src.rel, src.line(m.start())))
    twins = []
    for lang, names in defined.items():
        for name, (rel, line) in names.items():
            m = TWIN.match(name)
            if m and m.group(1).rstrip("_") in names:
                base = m.group(1).rstrip("_")
                twins.append(f"{name:<40} beside {base}  {rel}:{line}")
    ignoring = []
    for fn in rust.all:
        params = [p.strip() for p in re.split(r",(?![^<(]*[>)])", fn.params) if p.strip()]
        if len(params) < 2 or any(re.match(r"(&\s*)?(mut\s+)?self\b", p) for p in params):
            continue
        attrs = fn.src.code[max(0, fn.sig_at - 240) : fn.sig_at].rsplit("}", 1)[-1]
        if "#[cfg(" in attrs:
            continue
        if all(re.match(r"_\w*\s*:", p) for p in params):
            ignoring.append(f"{fn.name:<40} {fn.where}")
    words = []
    for src in tree.sources(tests=False):
        for line, text in src.comments:
            if SHIM_WORDS.search(text):
                words.append((src.rel, line, text))
    return [
        Measure("twins", "Old code leaves when new code arrives", "names that exist beside a newer or older twin",
                len(twins), found=sorted(twins)),
        Measure("ignored-arguments", "Old code leaves when new code arrives",
                "functions that ignore everything they are given", len(ignoring), found=sorted(ignoring),
                note="A signature kept so that old callers still compile."),
        Measure("kept-for-old-callers", "Old code leaves when new code arrives",
                "comments that say code is kept for compatibility", len(words),
                hits=words),
    ]


COMMENT_MARK = re.compile(r"^\s*(//[/!]?|/\*+!?|\*+/?|#)\s?")
SHOUT = re.compile(r"\b(ZERO|NEVER|ALWAYS|MUST|HONEST(LY)?|FAKE)\b|\w[!]+\s*\)?\s*(\*/)?\s*$")
RETELL = re.compile(
    r"\b(no longer (uses?|needed|required|supported|returns?)|instead of the old|formerly"
    r"|now (uses|returns|reads|writes)"
    r"|previously (returned|used|called|stored|computed|hard-?coded)"
    r"|fix(es|ed)? (the|a|an) [\w -]{0,24}(bug|defect|finding|leak|regression)|regression|finding #?\d+"
    r"|(not|never|zero|no more|instead of) (a |an |any )?(hard-?cod\w+|fake\w*|stub\w*|mock\w*|dummy|placeholder\w*"
    r"|fabricat\w+|invent\w+|synthes\w+|simulat\w+))\b", re.I)


def measure_comments(tree: Tree) -> list[Measure]:
    shout, retell = [], []
    for src in tree.sources(tests=False):
        for line, text in src.comments:
            for i, part in enumerate(text.splitlines()):
                part = COMMENT_MARK.sub("", part)
                if SHOUT.search(part):
                    shout.append((src.rel, line + i, part.strip()))
                if RETELL.search(part):
                    retell.append((src.rel, line + i, part.strip()))
    return [
        Measure("arguing-comments", "Comments describe the code", "comment lines that insist or shout", len(shout),
                hits=shout,
                note="Capitalised ZERO / NEVER / MUST and the like, or a line ending in an exclamation mark."),
        Measure("retelling-comments", "Comments describe the code", "comment lines that retell or defend how the code got here",
                len(retell), hits=retell),
    ]


def measure_size(tree: Tree) -> list[Measure]:
    sizes = sorted(((tree.read(f).count("\n") + 1, f) for f in tree.hand), reverse=True)
    long = [(n, f) for n, f in sizes if n > LONG_FILE]
    return [Measure("long-files", "Small enough to hold in your head", f"hand-written files over {LONG_FILE:,} lines",
                    len(long), found=[f"{n:>7,}  {f}" for n, f in long],
                    note="A symptom, not the goal: the same tangle cut into ten files still fails the cold read.")]


def measure_version(tree: Tree) -> list[Measure]:
    seen = []

    def grab(rel, pattern):
        m = re.search(pattern, tree.read(rel), re.M | re.S)
        if m:
            seen.append((pad(m.group(1)), rel))

    def pad(v):
        parts = v.split(".")
        return ".".join(parts + ["0"] * (3 - len(parts))) if all(x.isdigit() for x in parts) else v

    grab("Cargo.toml", r'\[workspace\.package\].*?^version\s*=\s*"([^"]+)"')
    for rel in tree.files:
        if NOT_HAND_WRITTEN.search(rel):
            continue
        if re.search(r"(^|/)(package\.json|tauri\.conf\.json|plugin\.json)$", rel):
            grab(rel, r'^\s{0,4}"version"\s*:\s*"([^"]+)"')
        elif rel.endswith("project.yml"):
            grab(rel, r'MARKETING_VERSION:\s*"?([0-9][^"\s]*)')
    try:
        tag = subprocess.run(["git", "-C", str(tree.root), "describe", "--tags", "--abbrev=0"],
                             capture_output=True, text=True).stdout.strip()
    except OSError:
        tag = ""
    if tag:
        seen.append((pad(tag.lstrip("v")), "latest git tag"))
    distinct = sorted({v for v, _ in seen})
    return [Measure("versions", "One of each", "different version numbers the product gives itself", len(distinct),
                    target=1, found=[f"{v:<10} {rel}" for v, rel in sorted(seen)])]


def measure_leaning(tree: Tree, server: Server) -> list[Measure]:
    old = {norm_path(r.full) for r in server.older}
    stems = {p.split("{")[0].rstrip("/") for p in old}
    stems = sorted((s for s in stems if s.count("/") >= 2), key=len, reverse=True)
    if not stems:
        return [Measure("leaning", "Old code leaves when new code arrives", "places that still call the older routes", 0)]
    pattern = re.compile(r"[\"'`](?:https?://[^/\"'`]+)?(" + "|".join(re.escape(s) for s in stems) + r")(?=[/\"'`?{$]|$)")
    areas: dict[str, Counter] = defaultdict(Counter)
    served_from = {r.fn.src.rel for r in server.served}
    for rel in tree.files:
        if NOT_HAND_WRITTEN.search(rel) or rel in served_from or rel.startswith("bars/"):
            continue
        if Path(rel).suffix not in HAND_WRITTEN | DOCUMENTS | {".html", ".json"}:
            continue
        hits = pattern.findall(tree.read(rel))
        if hits:
            parts = Path(rel).parts
            area = "/".join(parts[:3] if parts[0] == "crates" else parts[:2])
            areas[area][rel] += len(hits)
    lines = []
    for area, files in sorted(areas.items(), key=lambda kv: -sum(kv[1].values())):
        lines.append(f"{sum(files.values()):>5} references in {len(files):>3} files  {area}")
    return [Measure("leaning", "Old code leaves when new code arrives", "places that still call the older routes",
                    sum(sum(f.values()) for f in areas.values()), found=lines,
                    note="References to the routes that take the caller's word. They move or go with those routes.")]


def run(root: Path) -> tuple[list[Measure], Server]:
    tree = Tree(root)
    rust = Rust(tree)
    server = Server(tree, rust)
    measures = (
        measure_sign_in(server) + measure_trees(server) + measure_contract(tree, server) + measure_stores(tree)
        + measure_version(tree) + measure_leaning(tree, server) + measure_leftovers(tree, rust)
        + measure_names(tree) + measure_comments(tree) + measure_size(tree)
    )
    order = ["One of each", "Old code leaves when new code arrives", "Named for what it is", "The contract is the code",
             "Wrong is unbuildable", "Small enough to hold in your head", "Comments describe the code"]
    measures.sort(key=lambda m: order.index(m.clause))
    return measures, server


# ---------------------------------------------------------------- output

def print_report(measures: list[Measure], where: str, show_all: bool, only: str | None):
    if only:
        chosen = [m for m in measures if m.key == only]
        if not chosen:
            print(f"no measure called {only!r}; the measures are: {', '.join(m.key for m in measures)}", file=sys.stderr)
            sys.exit(2)
        for m in chosen:
            print(f"{m.label}: {m.value:,}" + ("" if m.target is None else f"  (target {m.target})"))
            if m.note:
                print(m.note)
            print()
            print("\n".join(m.found))
        return
    print(f"Written fresh: how far the stack is from the bar, at {where}\n")
    clause = None
    for m in measures:
        if m.clause != clause:
            clause = m.clause
            print(f"\n{clause}")
        target = "" if m.target is None else str(m.target)
        mark = "  " if m.target is None else "ok" if m.ok else "NO"
        print(f"  {mark}  {m.value:>7,}  {target:>6}   {m.label:<58} --only {m.key}")
    failing = [m for m in measures if not m.ok]
    print(f"\n{len(failing)} of {len([m for m in measures if m.target is not None])} measures miss their target."
          "  Columns: now, target.")
    limit = None if show_all else 6
    for m in measures:
        if m.ok and m.target is not None or not m.found:
            continue
        print(f"\n{m.label} ({m.value:,})")
        if m.note:
            print(f"  {m.note}")
        if limit is None or len(m.found) <= limit:
            shown = m.found
        else:
            shown = m.summary or m.found[:limit]
        for line in shown:
            print(f"  {line}")
        if shown is not m.found:
            print(f"  all {len(m.found):,}: --only {m.key}")


KIND_LABEL = {"session": "signs the caller in", "word": "takes the caller's word", "open": "no sign-in found"}
KIND_COUNT = {"session": "sign the caller in", "word": "take the caller's word", "open": "with no sign-in found"}


def write_map(path: Path, measures: list[Measure], server: Server, where: str):
    groups: dict[str, list[Route]] = defaultdict(list)
    for r in server.served:
        groups[r.fn.src.rel].append(r)
    rows = []
    for rel, routes in sorted(groups.items(), key=lambda kv: (-sum(r.kind == "word" for r in kv[1]), -len(kv[1]))):
        counts = Counter(r.kind for r in routes)
        summary = ", ".join(f"{counts[k]} {KIND_COUNT[k]}" for k in ("word", "session", "open") if counts[k])
        cells = "".join(
            f'<i class="{r.kind}" title="{html.escape(" ".join(m.upper() for m in r.methods) + " " + r.full)}'
            f'&#10;{html.escape(KIND_LABEL[r.kind])}&#10;{html.escape(r.where)}"></i>'
            for r in sorted(routes, key=lambda r: ("word", "session", "open").index(r.kind))
        )
        lines = server.tree.read(rel).count("\n") + 1
        rows.append(f'<section><h3>{html.escape(rel)}<span>{len(routes)} routes: {html.escape(summary)}'
                    f' &middot; {lines:,} lines</span></h3><div class="cells">{cells}</div></section>')
    tiles = "".join(
        f'<div class="tile {"ok" if m.ok else "no"}"><b>{m.value:,}</b><em>{html.escape(m.label)}</em>'
        f'<small>{"target " + str(m.target) if m.target is not None else "no target"}</small></div>'
        for m in measures
    )
    totals = Counter(r.kind for r in server.served)
    legend = "".join(f'<span><i class="{k}"></i>{totals[k]} {KIND_COUNT[k]}</span>' for k in ("word", "session", "open"))
    path.write_text(f"""<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Written fresh: the server's routes</title>
<style>
:root {{ --bg:#fff; --ink:#1a1a1a; --ink2:#666; --line:#e7e7e7; --tile:#f5f4f0; --session:#257de0; --word:#f47230; --open:#b9b9b9; --no:#b3261e; }}
@media (prefers-color-scheme: dark) {{ :root {{ --bg:#191919; --ink:#efefef; --ink2:#9c9c9c; --line:#303030; --tile:#232323; --session:#338ced; --word:#e76624; --open:#5a5a5a; --no:#eb6263; }} }}
body {{ margin:0; padding:32px; background:var(--bg); color:var(--ink); font:15px/1.5 -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; }}
main {{ max-width:1080px; margin:0 auto; }}
h1 {{ font-size:22px; font-weight:600; margin:0 0 4px; }}
p.sub {{ color:var(--ink2); margin:0 0 20px; }}
.legend {{ display:flex; gap:20px; flex-wrap:wrap; color:var(--ink2); font-size:13px; margin:0 0 20px; }}
.legend span {{ display:flex; align-items:center; gap:6px; }}
i {{ display:inline-block; width:12px; height:12px; border-radius:2px; }}
i.session {{ background:var(--session); }} i.word {{ background:var(--word); outline:2px solid var(--ink); outline-offset:-2px; }} i.open {{ background:var(--open); }}
section {{ border-top:1px solid var(--line); padding:12px 0; }}
h3 {{ font-size:14px; font-weight:600; margin:0 0 8px; display:flex; justify-content:space-between; gap:16px; flex-wrap:wrap; }}
h3 span {{ color:var(--ink2); font-weight:400; }}
.cells {{ display:flex; flex-wrap:wrap; gap:3px; }}
h2 {{ font-size:16px; font-weight:600; margin:32px 0 12px; }}
.tiles {{ display:grid; grid-template-columns:repeat(auto-fill, minmax(200px, 1fr)); gap:10px; }}
.tile {{ background:var(--tile); border-radius:8px; padding:12px 14px; display:flex; flex-direction:column; gap:2px; }}
.tile b {{ font-size:24px; font-weight:600; font-variant-numeric:tabular-nums; }}
.tile.no b {{ color:var(--no); }}
.tile em {{ font-style:normal; font-size:13px; }} .tile small {{ color:var(--ink2); font-size:12px; }}
</style></head><body><main>
<h1>Every route the server answers</h1>
<p class="sub">One square per route, grouped by the file that registers it. Hover a square for its path. Measured at {html.escape(where)}.</p>
<div class="legend">{legend}</div>
{''.join(rows)}
<h2>The measures</h2>
<div class="tiles">{tiles}</div>
</main></body></html>
""", encoding="utf-8")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--all", action="store_true", help="print every finding")
    ap.add_argument("--only", metavar="MEASURE", help="print one measure in full")
    ap.add_argument("--json", action="store_true", help="print the answers as JSON")
    ap.add_argument("--map", metavar="FILE", help="write an HTML picture of every route")
    ap.add_argument("--root", metavar="DIR", help="the repository to read (default: the one holding this file)")
    args = ap.parse_args()
    root = Path(args.root).resolve() if args.root else repo_root()
    if not (root / "crates").is_dir():
        print(f"{root} has no crates/ folder to read", file=sys.stderr)
        sys.exit(2)
    measures, server = run(root)
    if not server.entry:
        print("could not find the server's entry point (a function named build_router)", file=sys.stderr)
        sys.exit(2)
    where = describe_tree(root)
    if args.map:
        write_map(Path(args.map), measures, server, where)
    if args.json:
        json.dump({"at": where, "measures": [m.as_dict() for m in measures],
                   "routes": [{"path": r.full, "methods": r.methods, "sign_in": r.kind,
                               "where": r.where} for r in server.served]}, sys.stdout, indent=1)
        print()
    else:
        print_report(measures, where, args.all, args.only)
    sys.exit(0 if all(m.ok for m in measures) else 1)


if __name__ == "__main__":
    main()
