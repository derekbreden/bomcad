# Cold journey

Give each reader three things: one person from [personas.md](personas.md), exactly as written
there; two addresses, one for the site and one for a Bomcad that has never been opened; and the
journey and report below. Nothing else: no report from an earlier journey, no list of what changed or what to look for, no
release notes, nothing from the builders, not the passing line below, and not the other pages in
this folder. What the person needs to know, the product has to tell them.

The reader drives a browser themselves and goes where that person would go. Screens chosen by
someone else are a tour, and a tour judges the choosing. Every finding comes with a screenshot of
where it happened.

Use at least one reader for each person. Give each a fresh session, browser profile and company.
Readers can use the builders' model family. Keep each reader's history separate from the builders
and from every other reader.

## The journey

The reader takes it in order, as the person, and writes down what they think at each step before
taking the next.

1. **Arriving.** Someone mentioned Bomcad to you. Open the site on the device you would use. In
   thirty seconds, what do you think it is? Is there a reason you’d stay? Decide whether to try it
   in your browser, download it or leave. Quote what made up your mind. If you leave, that’s the end
   of the journey and your verdict stands.
2. **Getting in.** Follow the path you chose. If you choose a download, say which one. The second
   address stands in for the app you would install. If you start in the browser and later move to
   the app, say what you expect to find there before you open it. Note when you don’t know what to
   do next.
3. **Your work.** Do what people come to you for, as your definition says, in a company like yours:
   start your own, or open the sample most like it. Go where you would go: the drawers and menus, the
   printout you would hand someone, the file you would send your accountant or your supplier, the
   phone in your pocket, and the role you would really sign in as.
4. **The next day.** Close the browser, come back, and find something you did yesterday. Then look
   for one thing you would expect a product like this to do.

## The report

1. **Site decision.** Did you try it in your browser, download it or leave? What on the page
   decided it? If you changed your mind, when and why?
2. **Verdict:** not ready, frustrating, usable but rough, solid or ecstatic, in two sentences.
3. **Biggest complaint:** a headline of one to three words, a short blurb, then a little more detail.
4. **Where I got stuck:** each moment, with its screenshot.
5. **Written for someone else:** every line that is not for me, quoted, with where it appears.
6. **What I would not trust:** a number that does not add up, an action that should not be allowed,
   a document that says something untrue.
7. **What delighted me.**
8. **What exists that I could not find.** Asked only after the rest is written: the reader gets the
   list of what Bomcad does at the top of the [README](../../README.md) and names what they looked
   for and missed.

## Passing

- Every reader chooses to continue in the browser or download the app.
- Every reader reaches their own work without a guide and does what their definition says people
  come to them for.
- "Written for someone else" comes back empty from every reader.
- Every verdict is ecstatic.
- The next journey's readers, new and given nothing from this one, agree.

Whoever runs the journey hands each report, as the reader wrote it, to the session holding the bar
and to the builders. When a reader gets lost, the product lost them.

## Standing it up

**The site.** <https://bomcad.com> for what is live. For what is not pushed yet, serve the working
tree's site:

```sh
python3 -m http.server 8000 -d docs
```

Start each reader in a clean browser profile. Keep the same profile when that reader returns.

**A Bomcad never opened.** The current build on an empty folder, with nothing on its path that an
installed app would not have. Hand the reader the sign-in address it prints: it opens the same first
screen the desktop app shows after install. It stands in for every installed Bomcad; for the phone,
use a phone-sized window on the same address. The server carries the web app as `web/app/dist`
stood when the server was built, so build the web app first if it has changed.

```sh
(cd web/app && npm run build)
cargo build -p bomcad
bomcad="$PWD/target/debug/bomcad"
cold=$(mktemp -d)
cd "$cold" && env -i PATH=/usr/bin:/bin HOME="$cold" "$bomcad" serve --workspace "$cold" --port 3590
```
