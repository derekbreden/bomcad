"""Connect the private correspondence register to a local Bomcad support board."""
from contextlib import contextmanager
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import time

from local_server import serve

SLUG = "bomcad-support"
ISSUES = f"/tenants/{SLUG}/issues"


def prepare(owner):
    if not any(t["slug"] == SLUG for t in owner.request("/tenants")["tenants"]):
        owner.request("/tenants", dict(slug=SLUG, legal_name="Bomcad", company_code="BC01",
                      business_profile="smb_general", country_iso2="US", currency="USD",
                      fiscal_year_start_month=1))
    projects = ISSUES + "/projects"
    if not any(p["key"] == "SUP" for p in owner.request(projects)):
        owner.request(projects, dict(key="SUP", name="Customer support", company="BC01",
                      workflow_preset="support"))


def conversations(owner):
    offset = 0
    while True:
        page = owner.request(f"{ISSUES}?project_key=SUP&limit=100&offset={offset}")
        for issue in page["items"]:
            token = issue["custom_fields"].get("conversation")
            if token:
                yield token, issue
        offset += len(page["items"])
        if not page["items"] or offset >= page["total"]:
            return


def update(owner, ticket, before, now):
    path = ISSUES + "/" + ticket["key"]

    def change(action, comment):
        nonlocal ticket
        ticket = owner.request(path + "/transition", dict(expected_version=ticket["version"],
                               action=action, comment=comment))["issue"]

    def note(body):
        owner.request(path + "/comments", dict(body=body, internal_only=True))

    def investigate(reason):
        if ticket["status"] in ("new", "waiting_on_customer"):
            change("Investigate", reason)
        elif ticket["status"] != "in_progress":
            change("Reopen", reason)
        else:
            note(reason)

    def added(field):
        return now[field] and now[field] != before.get(field)

    if added("replied"):
        investigate("First reply recorded in the private inbox.")
    elif before.get("follow_up") and not now["follow_up"] and not added("confirmed") and not added("asked"):
        investigate("Reply recorded in the private inbox.")
    if added("invited"):
        note("Private invitation created for the verified owner.")
    if added("first_day"):
        note("First hosted sign-in verified on " + now["first_day"] + ".")
    if added("release"):
        if ticket["status"] != "in_progress":
            investigate("Published a change for this request.")
        change("Record release", "Published Bomcad " + now["release"] + ".")
    if added("reached") and ticket["status"] == "released":
        evidence = "Running version verified on the host" if now["domain"] else "Customer confirmed receipt"
        change("Verify delivery", evidence + " · Bomcad " + now["release"])
    if added("asked"):
        note("Asked the customer whether this helped.")
    if added("confirmed"):
        if ticket["status"] == "waiting_on_customer":
            investigate("The customer replied.")
        if ticket["status"] in ("new", "in_progress"):
            response = "The customer signed in to their hosted company." if not now["release"] else "Follow-up answered."
            change("Record answer", response)
        if ticket["status"] != "closed":
            change("Confirm resolution", "Customer confirmation recorded by the operator.")
    if added("follow_up") or (now["follow_up"] and added("messages")):
        investigate("New reply waiting in the private inbox.")


def inbox_state(request, state):
    fields = ("opened", "replied", "invited", "first_day", "release", "reached",
              "asked", "confirmed", "follow_up")
    return dict(request=request, hosted=bool(state["domain"]),
                **{key: state[key] for key in fields if state[key] is not None})


def sync(db, owner):
    rows = db.execute("""SELECT r.*, o.invited, o.asked, c.first_day, t.checkpoint,
                          (SELECT count(*) FROM mail m WHERE m.request=r.id) AS messages
                          FROM request r LEFT JOIN outreach o ON o.request=r.id
                          LEFT JOIN company c ON c.domain=r.domain
                          LEFT JOIN tickets t ON t.request=r.id ORDER BY r.id""").fetchall()
    pending = []
    for row in rows:
        state = {key: row[key] for key in ("messages", "opened", "replied", "invited", "first_day", "release",
                                            "domain", "reached", "asked", "confirmed", "follow_up")}
        if json.dumps(state) != row["checkpoint"]:
            pending.append((row, state))
    if not pending:
        return
    known = dict(conversations(owner))
    for row, state in pending:
        token = sha256(row["message_id"].encode()).hexdigest()
        ticket = known.get(token)
        inbox = inbox_state(row["id"], state)
        if not ticket:
            subject = " ".join(row["subject"].split()).encode("utf-8")
            title = subject[:240].decode("utf-8", "ignore") or "Customer question"
            ticket = owner.request(ISSUES, dict(project_key="SUP", title=title,
                description=f"Private inbox · Request #{row['id']}", labels=["inbox"],
                custom_fields={"conversation": token, "private_inbox": inbox}))["issue"]
        previous = json.loads(row["checkpoint"] or "{}") if token in known else {}
        update(owner, ticket, previous, state)
        if ticket["custom_fields"].get("private_inbox") != inbox:
            path = ISSUES + "/" + ticket["key"]
            latest = owner.request(path)["issue"]
            owner.request(path, dict(expected_version=latest["version"],
                          custom_fields={**latest["custom_fields"], "private_inbox": inbox}), method="PATCH")
        with db:
            db.execute("INSERT OR REPLACE INTO tickets VALUES (?,?,?)",
                       (row["id"], ticket["key"], json.dumps(state)))


@contextmanager
def board(db, root, binary, *, web=None):
    import fcntl
    with (root / "support.lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise SystemExit("The support board is already open and listening for new mail records.")
        with serve(Path(binary).resolve(), root / "support", local=True, web=web) as (owner, _):
            prepare(owner)
            sync(db, owner)
            owner.owner_url += f"&tenant={SLUG}&studio=tickets#work/issues?project=SUP"
            yield owner


def run(db, root, options, render):
    def revision():
        return db.execute("PRAGMA data_version").fetchone()[0]

    version = revision()
    with board(db, root, options.binary) as owner:
        render(db, root)
        for row in db.execute("SELECT request, issue_key FROM tickets ORDER BY request"):
            print(f"Request #{row[0]} · {row[1]}")
        if options.open:
            subprocess.run(["open", "-a", "Google Chrome", owner.owner_url], check=True)
            print("Local support board open. Press Control-C to stop.")
            try:
                while True:
                    time.sleep(2)
                    next_version = revision()
                    if version != next_version:
                        sync(db, owner)
                        render(db, root)
                        version = next_version
            except KeyboardInterrupt:
                pass
