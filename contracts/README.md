# HTTP and OData API

Every Bomcad server answers HTTP under `/api/`. That covers the desktop app on your own computer
and a [team server](../deploy/README.md) your company runs. Every route, with what it takes and
what it returns, is in one OpenAPI 3.1 file:

- `GET /api/openapi.json` on any running server.
- [`openapi.yaml`](./openapi.yaml): the same contract, kept with the source.

## Signing in

- **People** sign in with `POST /api/auth/login` (email and password). The reply sets an
  `HttpOnly` session cookie that later requests carry.
- **Programs** send `Authorization: Bearer <token>`. An administrator issues tokens for one
  company with `POST /api/tenants/{tenant}/tokens`, and can limit a token to certain roles,
  companies and plants.
  - An agent token (it starts `bca_`) can read and propose changes. A person approves each one.
- **The desktop app** signs its own window in. A program on the same computer uses a token like
  anywhere else.

Without credentials, the server answers only `/api/status`, `/api/openapi.json`, the sign-in routes
and signed webhooks. A web page served from another origin can call the server only when that
exact origin is listed in the server's `BOMCAD_CORS_ORIGINS` (comma-separated, no wildcards).

## Companies

Each company's records are under `/api/tenants/{tenant}/…`. `GET /api/tenants` lists the companies
you can open, and `GET /api/auth/me` says who you are and what you may do in each.

## Amounts and quantities

Money, exchange rates, tax rates and quantities travel as decimal strings such as `"1234.50"`,
never as floating-point numbers. What you send is what is recorded, to the last digit.

## Changing a record

A change to an existing record sends the version it read as `expected_version`. If someone changed
the record since, nothing is written and the reply is `409` with the code `CONCURRENCY_CONFLICT`.

## Replies

Every JSON reply has the same envelope:

```json
{ "ok": true, "data": { "…": "…" }, "meta": { "request_id": "…", "server_time": "…" } }
```

```json
{ "ok": false, "error": { "code": "VALIDATION_ERROR", "message": "display_name must not be empty", "request_id": "…", "retryable": false } }
```

- `401`: no one is signed in.
- `403`: the signed-in caller may not do this.
- `404`: nothing by that name.
- `409`: the record changed first.
- `422`: the request asks for something the rules refuse; `message` says which rule.

## Live changes, OData and webhooks

- `GET /api/tenants/{tenant}/events` streams Server-Sent Events as a company's records change.
  [The event catalog](./events_v2.json) lists every kind of event and the fields it carries.
- `/api/tenants/{tenant}/odata/…` serves a company's records as OData v4 entity sets, for reporting
  tools that query OData.
- Payment and bank providers post to `/api/webhooks/{provider}` or to a company's own
  `/api/tenants/{tenant}/webhooks/{provider}`. A request without the provider's valid signature is
  refused.
