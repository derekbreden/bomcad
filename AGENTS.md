# Bomcad

The [README](README.md) says what Bomcad is and where each part lives.

## Start with the job

Give people a direct way into the work they came to do. When their own inputs are enough,
open the real workflow and let them finish, keep the result, and recover editable work
without an account. When the answer depends on current company records, take them to the
relevant action in their workspace. If they choose to bring work into a workspace, carry
its inputs, identity and history with it. Use the same workflow rules and outputs wherever
the job starts.

Keep the stranger's ordinary job easy. [Explore the middle](bars/ux/journey.md#explore-the-middle)
from both directions. Someone who has no plans to adopt Bomcad can arrive with a
complicated job, come back with a change or find another use for what they already gave
us. Someone running an established company may only need help with one decision today.
Let independent readers choose those needs before builders see them.

[Jo](bars/ux/personas.md#jo) has one bike tube left. A caller wants to know whether to
drive across town for it. Suppose the other clerk has already promised it to someone else.
The count is still right. The answer to the caller changes.

When designing a way to judge progress, start with the decision someone faces.
**What could go wrong for them while every check passes?** Find the quickest trial that
can still expose that failure. What could you see there that would change what you build next?

## Written fresh

Bomcad keeps taking on new areas. The stack is held to
[the written-fresh bar](bars/written-fresh/README.md) so that each one costs only itself: it reads
as if one author wrote all of it in one sitting, knowing everything we know now. Read that page
before you change code, tests or documents here.

- Replace, never add beside. When new code does a job, the old code that did it leaves in the
  same change, with its tests, documents and callers. Nothing here has outside users.
- Name a thing for what it is. No wave, phase, round, gate or `v2` in a name, a comment or a line
  of help.
- Run `python3 bars/written-fresh/audit.py` before and after your change. No measure rises.
- A new area brings its engine and its routes, and nothing else of its own. Its rules go in an
  engine crate. Its routes go in [the server written fresh](bars/written-fresh/server.md), never
  in the half that server replaces.

## Verified kernel

Invariant financial, inventory, and shop-floor laws live in the zero-dependency
`crates/erp-kernel` and are verified by `python3 scripts/verify_kernel.py` (Verus
`--no-cheating`, Lean, production caller check, and store-level boundaries). Outer crates
stay plain Rust routing through its proof-carrying types; do not add `#[cfg(verus_only)]`
outside `crates/erp-kernel`.

## UX

Read [the UX bar](bars/ux/README.md) before changing anything a person sees, reads,
downloads or prints, and when deciding how to judge it. Everything from discovering
Bomcad through daily use is chosen for that person and placed by hand.

- Progress is a difference a person can notice. [The same receipt](bars/ux/README.md#how-it-is-judged)
  can come from very different visits.
- Start paid-search work from a [scenario](bars/ux/scenarios.json) with the exact search
  we intend to advertise on and the result the person expects after clicking.
  [Iterate that pair](bars/ux/journey.md) and resume it from its first open decision.
- [Follow the person forward](bars/ux/README.md#where-to-start) from why they went looking.
  **Fix the earliest place you lost them first.** Keep it first in every handoff until
  fresh readers get through it unaided. Everything after a shortcut is conditional.
- Close a finding where the product allowed it, never with words on the screen.
- A new area's screens are made of the words, headers, drawers and tables a person already knows.
- Run blind first-visit trials with `node bars/ux/visit.mjs` (`--runner auto|antigravity|codex|claude`),
  which isolates each reader from repo rules, plugins and prior reports.

## Releases

Releases are routine and need no sign-off or upgrade path. Routine commits ship directly on
`main` and GitHub Pages; cut a version tag when testing signed installers or updates, or when
handing someone a fresh downloadable desktop build.
