# Cold journey

## Design a paid-search scenario

Start before the person knows Bomcad. Choose an ordinary reason they would make time to
look, what they get by with today and what would make the visit worth it. Write the
[scenario](scenarios.json) before designing the ad or destination. It has two parts.

- The exact search phrase we intend to place an ad on.
- The first useful result the person expects after clicking. Describe what they want
  to do and what they want to leave with.

Give each scenario a key to carry through its visits. The First customers board uses
the same queries and expectations for its draft ads.

## Run the visit

For a scenario's first matched visit, capture the actual results for its exact query
and place the proposed ad among them. Use the [visit guide](visit/README.md#replaying-a-live-search)
to prepare the capture and put the offer at a recorded position. Give a fresh reader the
[persona](personas.md) and the scenario's starting search and expectation. Let them choose
what to click, how far to go and when to leave. Keep previous visits, results and builders'
plans private.

```sh
node bars/ux/visit.mjs Ray --scenario estimate-billing --phone --search-results CAPTURE
```

A fresh visit by name alone asks the reader what brought them here, what they would search
and what they would do instead. Use it to learn whether the scenario is plausible and
whether the offer fits the words they choose. A search outside the placement may reveal
a new scenario. Write that search and its expected result before starting work on it.

Judge the result on the device the person would use. A saved customer PDF still has to
open where the person looks for it. If they would come back to the job, give them a
reason to return with the original tab closed and let them choose between the work on
the device and the file they took. When they choose to bring their work into a workspace,
start where they would bring it in. Try the existing-company and first-company routes
where the product offers them.

For a quick design trial use `--preview`. Use the default Mac build to judge desktop launch.
The [visit guide](visit/README.md) describes what each setup can verify.

## Iterate the scenario

At each handoff record the scenario key, search, expected result, what the person actually
did and the [earliest unresolved stop](README.md#how-it-is-judged). Keep the latest comparison
and the next trial in the [design log](designs.md) so a fresh agent can take over. Lead with
the open decision. If a scenario has no visit yet, start with its exact query and proposed ad.

Change the offer or product where the person stopped. Run the next reader from the same
search and expectation. When comparing ads, hold the captured alternatives and ad position
steady. When comparing destinations, carry the ad forward as well.

```sh
node bars/ux/visit.mjs --again VISIT_DIRECTORY
```

Let independent scenarios move in parallel. Keep the evidence with the scenario it tested.
If evidence calls for a different target search or expectation, record the reason and test
the revised pair. A result from an earlier pair remains evidence for that pair.

## Passing

Apply the [UX bar](README.md#how-it-is-judged) to the scenario's expected result. A reader
may get enough at search, choose another offer or leave. Record that as the outcome of the
visit. Check the planned result through the ad on its own terms. Confirm a fix with fresh
readers who reach and clear the same decision unaided. A failure of the test computer
leaves an open question about the product.
