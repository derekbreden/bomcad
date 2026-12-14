# The server, written fresh

`bomcad serve` is the one program every screen, phone, agent tool and command talks to. It signs
callers in, decides what each may do, and turns requests into calls on the engines that hold the
books, the stock, the plans and the models.

This page says what the server looks like today and what it looks like when it meets
[the bar](README.md). The numbers are from `audit.py` at commit `5e1c982`. Run the audit for
today's.

## What is there

**Two servers in one process.** The older one answers under `/api/…`, `/sap/…` and `/cad/…`. The
newer one answers under `/api/v2/…`. `build_router` mounts both.

| Registered in | Routes | How it knows the caller |
| --- | ---: | --- |
| `routes.rs` | 31 | takes the caller's word (26), open (5) |
| `phase2_routes.rs` | 21 | takes the caller's word |
| `phase3_routes.rs` | 8 | takes the caller's word |
| `engineering.rs` | 6 | takes the caller's word |
| `books_routes.rs` | 5 | takes the caller's word |
| `crates/wire/src/odata.rs` | 11 | takes the caller's word |
| `v2/mod.rs` and 13 more files under `v2/` | 242 | signs the caller in (237), open (5) |

**Two ways of knowing who is calling.** The older routes read the caller's role, name, companies
and plants from `X-Bomcad-*` headers the caller sets. A request with no headers is the
administrator. The newer routes check a session cookie or a token the server issued. That check is
a function each handler calls for itself, 257 times, so a handler can skip it or do work before it.
The contract promises "No headerless Admin defaults", and the same server answers 77 routes that way.

**Two states and four stores.** `AppState` opens one event store for the whole workspace, either
`SqliteWalServerStore` or `JsonlSqliteStore`. `V2State` opens one `TenantDb` file per company.
`AppState` holds a `V2State` inside it. The Books engine runs on either kind through
`BooksEventBackend`. A fourth store, `PostgresTenantDb`, is written and nothing opens it.

**Two contracts, neither one true.** `contracts/openapi_v2.yaml` lists 141 paths. The server does
not answer 87 of them, and answers 268 paths the contract leaves out.
`docs/architecture/SERVER-API-CONTRACT.md` is a second document making the same claim.

**Two assemblies.** Product code builds the server with `build_router`. Most tests of the newer
routes build it with `v2_router`, a second assembly the product never calls.

**The rules live in the handlers.** The server crate is about 147,000 lines, larger than any
engine it serves. `v2/cad_routes.rs` and `v2/ops_routes.rs` are each over 11,000. Several domains
have their routes split between `v2/mod.rs` and an `extra_router()` in their own file.

**Names record how it was built.** `phase2_routes.rs`, `phase2_ops.rs`, `phase2_state.rs`,
`phase3_routes.rs`. Test suites `wave8_security_regressions.rs`, `rt_phase3_regressions.rs` and
`v2_platform_gate1.rs`. The help for `bomcad serve` says it launches "the Horizon 4 BOMCAD ERP".

## What still leans on the older server

The web app calls none of it. These do:

| What | Where | Leans on |
| --- | --- | --- |
| The server's own tests | 11 files under `crates/server/tests/`, about 590 references | the older routes directly |
| The paired phone and tablet host | `crates/remote/src/` | its own path-by-path rules for `/api/books`, `/api/engineering`, `/api/finance`, `/api/docs`, `/api/copilots` and more, forwarded to an embedded `AppState` |
| The iOS app | `mobile/ios/` | `/api/engineering`, `/api/books` |
| The SAP OData bridge | `crates/wire/`, `crates/volttrack-sim/` | `/sap/opu/odata4/…`, beside a second OData router under `/api/v2` |
| Ten agent tools named `erp_*` | `crates/tools/src/erp.rs` | `AppState`, six of them with a `_v2` twin in the same file |
| `bomcad erp …` | `crates/cli/src/erp.rs` | the older operations |

## What done looks like

1. **One table.** One place lists every route with its method, its path, who may call it and the
   engine call behind it. Adding a route touches that place and the engine.
2. **One way in.** The caller is established before any handler code runs, the same way for every
   route. A public route says so in the table. No header a caller sets can name a role.
3. **One state and one store.** A company's records live in one kind of file, opened one way.
   The Postgres store goes unless Derek asks for it. If he does, it sits behind the same
   interface and the server can open it.
4. **One contract.** It is produced from the table, or the table from it. Nobody keeps them in step.
5. **Thin handlers.** Rules are in the engine crates and are tested there without HTTP.
6. **One assembly.** Tests run the server the product ships.
7. **One of every client path.** The remote host, the iOS app, the OData bridge, the agent tools
   and the commands use the one API, or are gone.
8. **Plain names.** Nothing is named for a stage of the work, and nothing carries `v2`.
9. **Its tests run on this Mac in minutes.** Today they are sent to a cloud machine because the
   crate is too heavy to test here beside other work.
10. **The audit's measures are at target and the cold read passes.**

What carries over is behaviour: every call the web app makes and what it gets back, what the agent
tools and commands answer, the PDFs, and the company files already on disk. A company file either
opens unchanged or is converted once by a command. Derek's own data is never left unreadable.

Everything else goes: the older routes, both `AppState` and whatever of `V2State` the fresh design
does not need, the header identity in `rbac.rs` and `odata_rbac.rs`, the stores nothing else needs,
the second contract document, the suites that pin the older routes, and the `_v2` twins. A
behaviour those suites protect that is still wanted is restated against the one server first.

## Working on it here

- **One owner.** While the server is being written fresh, no other session adds a route or a
  handler to it. What they need goes to the owner.
- **Other sessions share this checkout.** Commit your own paths and leave theirs.
- **The old server is heavy for this 8 GB Mac.** `scripts/ci/modal_cargo.py` runs its cargo
  commands in the cloud.

## Suggestions, not the task

These show the kind of design the bar is asking for. Whoever writes the server is expected to
think further than this.

- Declare routes as data: one list of method, path, who may call and handler. Build the router,
  the contract, the role test matrix and the web client's types from that list.
- Make the signed-in caller a value. A handler receives it as an argument, and the only way to
  open a company's store is to present one. A handler that forgets to check then has nothing to
  read.
- Give each engine a plain interface over the store, so a handler is a few lines.
- Record the web app's real requests and replies from its browser tests and use the recording as
  the description of behaviour, in place of porting the old unit tests.
- Write the new server as its own crate, switch `bomcad serve` to it, and delete the old crate in
  the same change.
