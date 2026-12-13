---
name: bomcad-books
description: >-
  Work with Bomcad Books accounting across Claude Code, Antigravity, Codex, and
  OpenCode: read screenshots of Bomcad's Right-Side Properties Inspector,
  inspect supplier PDFs, receipts, and bank CSVs natively in the harness, query
  read-only Books MCP tools, stage verified proposals into Pending Review, and
  return clickable deep links for 1-click human approval.
---

# Bomcad Books

Bomcad follows a **Human + Native Agent Harness** architecture: there is no in-app LLM chat, and agents never mutate posted ledgers directly. Instead, you inspect documents and live Books state in your native harness, stage deterministically verified drafts via `propose_*` MCP tools, and return clickable deep links for 1-click human approval in Bomcad's **Pending Review** inbox.

## 1. Read native inputs directly in your harness

- **Screenshots of Bomcad's Right-Side Properties Inspector**: When the user pastes or shares a screenshot of Bomcad (showing a selected invoice, vendor bill, bank line, journal entry, account code, company code, or dimension tags in the Right-Side Properties Inspector), read the exact IDs, dates, amounts, company code, and account codes straight from the image before calling MCP tools.
- **PDFs, receipts, and bank/CC CSV exports**: Read supplier invoices, fuel/shop receipts, settlement sheets, and bank CSV/OFX statements natively using your harness's file reading / vision capabilities. Extract line items, dates, invoice numbers, vendor names, and exact decimal amounts without inventing missing figures.

## 2. Query live Books state (strictly read-only)

Pass either `tenant_dir` (a Bomcad tenant folder containing `workspace.sqlite` and `books_vaults/<company>/`, with optional `company`) or `vault_path` (a standalone Books company directory with `vault.json` + `server.sqlite`):

- `books_summary` — company profile, bank/card cash balances, AR/AP aging reconciled to GL, uncategorized bank lines, receipts inbox count, and open fiscal period status.
- `books_statements` — real dual-basis (`basis: "accrual"` or IRS `"cash"`) Profit & Loss, full expanded Balance Sheet, Multi-Bank Cash Flow reconciled to GL, and Trial Balance for any date range.
- `books_dimension_pnl` — Enterprise / Job / Property / Cost-Center P&L (e.g. `dimension_key: "enterprise"` for `Corn-2026`, or `"property_id"` for `Oakridge HOA`), reconciling column sums to the total P&L.
- `books_bank_lines` — imported bank and credit-card statement lines (matched & unmatched) plus deterministic payee-rule categorization suggestions.
- `books_bills` — multi-line vendor bills and open/overdue AP verified against GL `2100`.
- `books_invoices` — customer invoices and estimates/quotes (including mutually exclusive Qty-Break quotes) verified against GL `1200`.
- `books_stock` — live FIFO inventory valuation, WIP balance, GL inventory reconciliation, and bar-stock remnants.
- `books_1099` — 1099-NEC / 1099-MISC vendor threshold summary (automatically excluding card / 1099-K payments and exempt corporate entities).
- `books_job_profitability` — recurring service routes and job profitability P&L (revenue, crew labor, mileage, materials, margin).
- `master_search` — search any or all 21 master entities (`vendor`, `customer`, `item`, `service_item`, `fixed_asset`, `loan`, `tax_profile`, `recurring_schedule`, `bank_connection`, etc.).
- `proposals_list` — check what is already staged in Pending Review (`proj_proposals`) before proposing duplicates.

## 3. Stage verified drafts with `propose_*`

Every `propose_*` tool runs deterministic Rust pre-flight checks and appends **only** a `proposal.created` event into the tenant's `TenantDb` (`proj_proposals`). It **never** posts directly to the GL, AR, AP, or stock ledger:

- `propose_bank_categorizations` — stage single-account or multi-line split categorizations for unmatched bank/CC lines. Validates active GL accounts, unmatched statement lines, and exact split totals (`sum(splits) == line_amount` to the cent).
- `propose_vendor_bill` — stage a multi-line vendor bill extracted from a supplier PDF or receipt. Validates active GL accounts (rejecting `2100` self-offsets), positive line totals, open fiscal period, and duplicate bills.
- `propose_quote` — stage a standard customer quote or a mutually exclusive CNC Qty-Break quote (`mode: "quantity_breaks"`). Validates distinct quantity tiers and keeps mutually exclusive tiers separate (never summed).
- `propose_batch_invoices` — stage a recurring-route batch invoicing run across customer properties. Validates positive rates, open fiscal period, and duplicate property/visit billing guards.
- `propose_journal` — stage a manual or December Period-13 CPA adjusting journal entry. **Fails closed deterministically** if `total_debits != total_credits`, if any account is inactive, if an inventory control account (`1300..1390`) is targeted directly, or if the fiscal period is closed.

If a `propose_*` tool returns a deterministic verification error, fix the data (or ask the user to confirm ambiguous items) rather than guessing or forcing entries.

## 4. Hand clickable deep links back to the user

Every `propose_*` reply returns the verified `ProposalRecord` plus `deep_link` containing both:
- `deep_link.web_route` (e.g. `/books/US01/proposals/PROP-...`)
- `deep_link.bomcad_uri` (e.g. `bomcad://books/US01/proposals/PROP-...`)

Always present a concise summary of what passed deterministic verification (totals, accounts, dimensions, check count) along with the clickable deep link so the user can inspect the staged draft in Bomcad's **Pending Review** inbox and approve with one click.
