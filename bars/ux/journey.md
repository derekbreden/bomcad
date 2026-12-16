# Cold journey

Start with [one person](personas.md) who has decided it's worth looking around.
[Why now?](README.md#where-to-start) Leave that to the reader. The requests in a
person's profile tell us what a day in their life is like. They give us no reason
to assume that person would interrupt it to try new software.

## The journey

Give a fresh reader their profile, the [reader instructions](visit/prompt.md) and
a clean browser and workspace. Keep the product name, the builders' plans, the
change being tried and other readers' findings out of the introduction.

Before seeing results the reader records how they manage today, what makes a change
worth considering, their own search, what would be enough and what they'd do instead.
Follow their choices from there. They can pick a different result, leave at the first
doubt, try a sample, download, or discover they already have what they need.

Stop at the first useful result or wherever they'd give up. If they came to keep a
record, use the file or decision they actually kept. On a return visit, give the reader a
reason to find the work again and start with the original tab closed. Let them choose
between the records on the device and the file they took. For a workspace visit, start
where they would choose to bring the job in. Try the existing-company and first-company
routes where the product offers them. Keep the first decision intact.

## Running a visit

Paid search is the first step of an acquisition visit. Choose a person from
`node bars/ux/visit.mjs --help` and a [sponsored offer](visit/README.md#replaying-a-live-search)
that fits a reason they might search today. Give the reader their name and let
them choose their reason and query. For example, on the Mac run

```sh
node bars/ux/visit.mjs Ray --live-search BROWSER --sponsored-offer estimate-offer.json
```

The exact query supplies the real alternatives. Eligible queries also show the sponsored
offer, clearly labeled. Compare offers at the same position against the same capture.
Follow the click to see whether the page and first use deliver what the ad promised.
A query outside the placement can suggest a different promise, or a reason to let the
person keep doing what works for them.

Use the shipped destination and the device the person would use to settle questions
about downloads, file pickers, printing or sign-in. Record a browser replay's limits.
When a paid offer reaches a real business, follow the first completed job and the reason
they return. A hosted invitation follows that same job when the person chooses it.

For a quick design trial, add `--preview`. A reader who chooses to download gets
the current interface in Chrome with a fresh local server. Use the default Mac
build to judge desktop launch. The [visit guide](visit/README.md) covers the
limits of each test, how to time a rebuild and how to replay the evidence.

## Trying a design

Work on [the first place the reader stopped](README.md#how-it-is-judged). Change the
product and use the latest visit directory to give another reader the same reason,
search, idea of success and fallback. They start at the results and decide where to
go. Keep the previous reader's actions, verdict and the builders' priority private.

```sh
node bars/ux/visit.mjs --again VISIT_DIRECTORY
```

Compare what each reader did. A repeat can expose an earlier failure. It can also show
that the change is worth testing with an independent reader. To close a finding, start
with a name alone and see fresh readers reach and clear the same decision without help.
Keep the visits that led elsewhere.

## Passing

Use at least one fresh reader for each person. Apply the [UX bar](README.md#how-it-is-judged)
to the reason each gave before seeing a result. Pass the report as written to the builders
and the person holding the bar. Lead with the earliest unresolved stop on each offer.
A reader can get enough at search, on the page, in the sample or in their own saved record.
Record where they got it and what they kept. A decision to leave is a completed visit.
A failure of the test computer leaves an open question about the product.
