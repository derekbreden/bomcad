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
The result itself may answer their question. Search ranking in the wild and how
often someone would go looking remain open questions.

For a quick design trial, add `--preview`. A reader who chooses to download gets
the current interface in Chrome with a fresh local server. Use the default Mac
build to judge desktop launch. The [visit guide](visit/README.md) covers the
limits of each test, how to time a rebuild and how to replay the evidence.

## Trying a design

Start with the reader's own account of what mattered before they saw the product.
Which decision did the design make hard? Change the product and use the directory
from that first visit to give a fresh reader the same reason, search, idea of success
and fallback. The first reader's choices and verdict stay private.

```sh
node bars/ux/visit.mjs --again VISIT_DIRECTORY
```

Compare what each reader did unaided. Repeating a starting point tests a design under
those circumstances. To find out what would bring another person here, start a new visit
with their name alone. Keep the visits that led elsewhere.

## Passing

Use at least one fresh reader for each person. Apply the [UX bar](README.md#how-it-is-judged)
to the reason each gave before seeing a result. Pass the report as written to the builders
and the person holding the bar. Include where the reader stopped and what the trial skipped.
A decision to leave is a completed visit. A failure of the test computer leaves an open
question about the product.
