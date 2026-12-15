# Written fresh

The stack reads as if one author wrote all of it in one sitting, knowing everything we know now.

That is the bar. It is there so Bomcad can keep taking on new areas. On a stack that is one
coherent whole, a new area costs its own engine and its own lines in the route table. On several
attempts stacked together, every new area pays for all of them again.

It looks at the inside: the code, its names, its tests and its documents. A product can pass
every review of its screens while its inside is several attempts stacked on each other, because
a review of screens cannot see that. This bar is the one that looks. [The UX bar](../ux/README.md)
looks at the outside.

## What it asks

1. **One of each.** One API. One way the server learns who is calling. One place a route is
   declared. One kind of store for a company's records. One contract. One version number. One
   name for each thing.
2. **Old code leaves when new code arrives.** A replacement is finished when the thing it
   replaces is gone, with its routes, types, tests, documents and callers, in the same change.
   Nothing here has outside users, so nothing old has to keep working: no `_v2` beside the
   original, no signature kept so an old caller compiles, no second path for a client we also
   own.
3. **Named for what it is.** Never for when it was written or which review found it. No wave,
   phase, round, gate, horizon, finding number or generation number in a file name, a type, a
   test, a comment or a line of help.
4. **The contract is the code.** Every route the server answers is in the contract and every
   route in the contract is answered, because one is produced from the other.
5. **Wrong is unbuildable.** What must always hold is held by how the code is put together, not
   by every author remembering it. A route cannot exist without stating who may call it. Where a
   type cannot carry a rule, one choke point does, with a fast test that tries every case.
6. **Small enough to hold in your head.** A file has one job that fits in a sentence. A handler
   turns a request into an engine call and the answer into a reply. The rules live in the engine.
7. **Comments describe the code.** What it does and what must stay true, in the present tense.
   A comment that insists, shouts, defends against an old mistake or retells a fix describes the
   argument that produced the code.

## Writing fresh

Editing what exists keeps its shape. Every fix is the smallest change that closes one finding,
so the old structure survives each pass and grows. A part that misses this bar is written again
from nothing.

- **Keep the behaviour, not the text.** Before writing, set down what the part does as seen from
  outside it: the requests it answers and what comes back, the commands, the files it leaves on
  disk. That description, kept as tests against the outside, is what carries over. The old source
  is a record of facts about behaviour. None of it is moved, ported or adapted file by file,
  because a port carries the old shape with it.
- **Write it in a new place.** A new crate or folder with a plain name, written from the
  behaviour and this page, not from the old files.
- **Cut over and delete in one change.** Every caller moves to the new part and the old part is
  removed, tests and documents included. A fresh write shows in the diff as mostly deletions. If
  both exist when the work stops, a layer was added.
- **The design is the work.** Think longer than feels necessary before writing. The examples and
  suggestions in these pages show how far short the code is. They are not the design.

## What pulls the other way

Each of these is reasonable in the moment, and each adds a layer.

- **The smallest fix wins.** A review hands back findings, and the quickest way to close one is a
  patch beside the code that caused it. Close the class of finding, which usually means replacing
  the part that allowed it.
- **Tests pin the inside.** A suite that calls the old routes fails when they go, so they stay. A
  test that proves an old layer works is deleted with the layer. A behaviour worth keeping is
  restated against the one API.
- **Parallel work freezes seams.** Workers sharing a file ask each other to keep signatures
  stable, and the signature outlives its reason. Divide work by whole parts with one owner each.
- **What is found looks intended.** A new session reads four route tables and adds to the nearest.
  Nothing found in the code is a reason to keep it.
- **Permission is not a target.** "Rewrite anything" allows deleting and requires none. This bar
  counts what must be gone.

## How it is judged

Four checks. All four are needed.

**The audit** counts symptoms. Run it when you want the numbers:

```sh
python3 bars/written-fresh/audit.py
python3 bars/written-fresh/audit.py --map routes.html
```

The audit exits 0 when every measure with a target meets it. A change that moves a number
without making the code simpler to explain is gaming it: renaming `phase2_routes.rs`, cutting a
12,000-line file into ten files of the same tangle, deleting a defensive comment and keeping the
defensive code. Until a part is written fresh its numbers need not fall. No change makes one rise,
and a new area built in the fresh shape raises none.

**The cold read** hands the source to readers who know nothing else and asks where things are:
[cold-read.md](cold-read.md). It passes when each answer is one place and the readers agree.

**The product still works.** The outside description written before the rewrite passes after it,
against the server as it ships. This bar lowers no other.

**The next area costs only itself.** When an area is added, list everything it touched outside
its own engine and its own lines in the route table. Each item on the list is a place the stack
fell short.

## Where it applies

The whole stack: the Rust crates, the web app, the Mac, iOS and Android apps, the desktop shell,
the site and the documents. Parts are taken up one at a time. Each gets a page here that says
what the part is for, what it looks like today and what done looks like.

- [The server](server.md) is first. Everything else calls it.
