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
record, can they find it again? Let daily use, a return visit or a complicated job
have a separate trial when that's the question. Keep the first decision intact.

## Running a visit

On the Mac, choose a name from `node bars/ux/visit.mjs --help`. To see what
brings Ray out looking, run

```sh
node bars/ux/visit.mjs Ray
```

The reader sees a controlled search with local results from the current checkout.
The result itself may answer their question. For acquisition, capture the reader’s exact
live search and offer a clearly labeled [sponsored result](visit/README.md#replaying-a-live-search)
among the real alternatives. Compare offers in the same placement. Follow the click to
see whether the page and the first use deliver what the ad promised.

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
and the person holding the bar. Lead with the earliest unresolved stop across those visits.
A decision to leave is a completed visit. A failure of the test computer leaves an open
question about the product.
