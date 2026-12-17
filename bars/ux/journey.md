# Cold journey

## Explore the middle

Keep sending fresh [readers](personas.md) in by name alone. Alongside them, ask
independent readers to picture work worth doing even if this is their only visit.
Give each the person's circumstances and what they actually have in hand. Keep the
product, the proposed solution and other readers' answers out of that choice.

- What happens after they leave? Give a reader the result someone kept. What change,
  correction or request would make them pick it up again?
- What might they bring to the first visit? Start with the actual mix of files,
  messages and exceptions that makes the job harder.
- What different job could use facts they already supplied? Let the need arise
  independently. Check what they have to enter twice and what they can take away.
- Walk into a working company halfway through a day. What must someone decide before
  they leave? Let them keep the tools and records they trust. Which question could
  they settle from a copy and which needs the live company?

These are ways to find work. Follow a better lead when one turns up. A reader who
would carry on as usual can save us from building the wrong thing.

Have a different reader try the situation. Supply just the event and the files,
leaving the search, stopping point and alternative to them. For a return, start
with the actual work saved on the earlier visit. Use `--again` alone to hold the
starting circumstances steady across designs. See the [visit guide](visit/README.md)
for what each trial leaves open.

```sh
node bars/ux/visit.mjs Ray --phone
node bars/ux/visit.mjs --again VISIT_DIRECTORY --phone --return 'The job is done. Pat agreed to an extra outlet for $85 and wants the bill.'
node bars/ux/visit.mjs Ruth --phone --file bars/ux/files/florist-checking.csv --file bars/ux/files/florist-register.xlsx \
  --today 'November is out by $186.40. The florist is coming in at two to sign payroll checks.'
```

Bring the visits together for builders. Look for the same obstacle in different
jobs and give the person who can fix it the earliest decision it affected. Try the
change with fresh readers, including someone who only wants the ordinary result.
Keep the [evidence and next open decision](designs.md) with the job. A supplied
situation can test an opportunity. It cannot tell us how often people will choose it.

## Design a paid-search scenario

Start before the person knows Bomcad. Choose an ordinary reason they would make time to
look, what they get by with today and what would make the visit worth it. Write the
[scenario](scenarios.json) before designing the ad or destination. It has two parts.

- The exact search phrase we intend to place an ad on.
- The first useful result the person expects after clicking. Describe what they want
  to do and what they want to leave with.

Give each scenario a key to carry through its visits. The First customers board uses
the same queries and expectations for its draft ads. Judge each opportunity
independently. Keep the reader's result and the next unresolved decision beside
that search. A simulated click can expose a bad promise. Only real visits can
tell us about demand. Leave unobserved outcomes unknown.

## Run the visit

For a scenario's first matched visit, capture the actual results for its exact query
and place the proposed ad among them. Use the [visit guide](visit/README.md#replaying-a-live-search)
to prepare the capture and put the offer at a recorded position. Give a fresh reader the
[persona](personas.md) and the scenario's starting search and expectation. Let them choose
what to click, how far to go and when to leave. Keep previous visits, results and builders'
plans private.

```sh
node bars/ux/visit.mjs Ray --scenario estimate-billing --ad A --phone --search-results CAPTURE
node bars/ux/visit.mjs --again VISIT_DIRECTORY --ad B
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
