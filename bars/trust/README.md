# Trust Bar — Blind Technical-Advisor Buy-Decision Audits

This bar tests whether an independent AI agent — acting as a business owner's technical advisor with full access to Bomcad's public source code, proofs, tests, and compiled CLI — recommends **YES** or **NO** when choosing Bomcad over QuickBooks and established open-source alternatives.

## What makes a trial blind

Each run exports a clean snapshot of the repository into a temporary sandbox and strips internal builder scaffolding (`AGENTS.md`, `CLAUDE.md`, `bars/`, `.agents/`, `.claude/`, `.gemini/`). The advisor runs under an isolated `HOME` / `CODEX_HOME` with no personal rules, plugins, or prior reports, and receives:

1. The public repository snapshot (`repo/`).
2. The compiled `bomcad` binary on `PATH` (when built).
3. A small-business data pack (`brief/` — a realistic QuickBooks `.iif` export and bank statement CSV).
4. One concrete buyer brief from [briefs.json](briefs.json) asking for a straight `YES / NO` decision against named commercial and open-source alternatives.

## Running an audit

```sh
# Run one buyer brief with Codex or Claude
node bars/trust/audit.mjs bike-shop --runner codex --label baseline-1
node bars/trust/audit.mjs bike-shop --runner claude --label baseline-1

# Run all three buyer briefs and write a combined scorecard
node bars/trust/audit.mjs all --runner codex --label baseline-1

# Compare two audit runs side by side into an HTML scorecard
node bars/trust/audit.mjs scorecard .local/trust-audits/baseline-1 .local/trust-audits/reeval-2
```

Artifacts are written under `.local/trust-audits/<label>/` (gitignored):
- `<brief>-<runner>/verdict.json` — structured `YES / NO` verdict, ranked deal-breakers with file/command evidence, competitor matrix, and flip conditions.
- `<brief>-<runner>/transcript.jsonl` — raw tool-call and reasoning log.
- `scorecard.html` — visual comparison across briefs, runners, and runs (`local-url` to view in Chrome).
