#!/usr/bin/env python3
"""Derek's private company and correspondence register. It has no public listener."""
import argparse
from datetime import datetime, timezone
from email import policy
from email.parser import BytesParser
from email.utils import getaddresses, parseaddr, parsedate_to_datetime
from html import escape
import imaplib
import json
import os
from pathlib import Path
import re
import secrets
import shlex
import sqlite3
import subprocess
import time
from urllib.parse import quote, urlencode
from urllib.request import urlopen

import experiments
from billing import billing, stripe
from workspace import STARTS, start_name, start_query

ADDRESS = "derekbreden+bomcad@gmail.com"
MAIL = "https://mail.google.com/mail/u/0/#search/"
ROOT = Path.home() / "Library/Application Support/Bomcad Hosting"


def connect(root):
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    db = sqlite3.connect(root / "desk.sqlite")
    db.row_factory = sqlite3.Row
    db.executescript("""
        CREATE TABLE IF NOT EXISTS company(
          domain TEXT PRIMARY KEY, owner TEXT NOT NULL, reference TEXT UNIQUE NOT NULL,
          first_day TEXT, last_day TEXT, version TEXT, checked INTEGER);
        CREATE TABLE IF NOT EXISTS request(
          id INTEGER PRIMARY KEY, sender TEXT NOT NULL, subject TEXT NOT NULL, message_id TEXT UNIQUE,
          opened INTEGER NOT NULL, screen TEXT, reported TEXT, domain TEXT,
          replied INTEGER, release TEXT, reached INTEGER, confirmed INTEGER, follow_up INTEGER);
        CREATE TABLE IF NOT EXISTS outreach(
          request INTEGER PRIMARY KEY, invited INTEGER, asked INTEGER);
        CREATE TABLE IF NOT EXISTS tickets(
          request INTEGER PRIMARY KEY, issue_key TEXT UNIQUE NOT NULL, checkpoint TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS mail(
          message_id TEXT PRIMARY KEY, request INTEGER NOT NULL);
    """)
    return db


def add_company(db, domain, owner):
    if not re.fullmatch(r"[a-z0-9][a-z0-9.-]*\.[a-z]+", domain) or not re.fullmatch(r"[^@\s]+@[^@\s]+", owner):
        raise ValueError("Enter a hostname and the verified owner email")
    db.execute("INSERT INTO company(domain,owner,reference) VALUES(?,?,?)",
               (domain, owner, secrets.token_hex(16)))
    db.commit()


def studio_id(screen):
    studio, _, page = (screen or "").partition(" / ")
    for label in (page, studio):
        for key, task in STARTS.items():
            if label.casefold() in (start_name(key).casefold(), task["label"].casefold()):
                return key
    return None


def hosting_request(subject):
    if not subject.startswith("Hosted Bomcad · "):
        return None, None
    screen, _, record = subject.removeprefix("Hosted Bomcad · ").partition(" · ")
    return studio_id(screen), record if re.fullmatch(r"(?:EST|INV)-\d{8}-[0-9A-F]{8}", record) else None


def receive(db, headers):
    """Read only mail headers. A sender cannot change a company's owner or confirm a fix."""
    msg = BytesParser(policy=policy.default).parsebytes(headers, headersonly=True)
    if ADDRESS not in {email.lower() for _, email in getaddresses(msg.get_all("To", []) + msg.get_all("Cc", []))}:
        raise ValueError("Expected correspondence addressed to Bomcad")
    mid = str(msg.get("Message-ID", "")).strip("<> ")
    sender = parseaddr(str(msg["From"]))[1].lower()
    if not mid or not sender or not re.fullmatch(r"[^<>\s]+", mid):
        raise ValueError("Missing message ID or sender")
    existing = db.execute("SELECT request FROM mail WHERE message_id=?", (mid,)).fetchone()
    if existing:
        return existing[0]
    subject = str(msg.get("Subject") or "Bomcad")[:200]
    reported = re.fullmatch(r"Bomcad · (.{1,80}) · (\d+\.\d+\.\d+)", subject)
    opened = int(time.time())
    if msg["Date"]:
        try:
            received = parsedate_to_datetime(str(msg["Date"]))
            if received.tzinfo is None:
                received = received.replace(tzinfo=timezone.utc)
            opened = min(opened, int(received.timestamp()))
        except (ValueError, TypeError, OverflowError):
            pass
    refs = re.findall(r"<([^<>]+)>", str(msg.get("References", "")) + " " + str(msg.get("In-Reply-To", "")))
    for ref in reversed(refs):
        request = db.execute("""SELECT r.id FROM request r JOIN mail m ON r.id=m.request
                                WHERE m.message_id=? AND r.sender=?""", (ref, sender)).fetchone()
        if request:
            number = request[0]
            db.execute("UPDATE request SET follow_up=?,confirmed=NULL WHERE id=?", (opened, number))
            break
    else:
        screen, version = reported.groups() if reported else (None, None)
        if subject.startswith("Hosted Bomcad · "):
            studio, _ = hosting_request(subject)
            screen = start_name(studio) if studio else None
        number = db.execute("""INSERT INTO request(sender,subject,message_id,opened,screen,reported)
                               VALUES(?,?,?,?,?,?)""",
                            (sender, subject, mid, opened, screen, version)).lastrowid
    db.execute("INSERT INTO mail VALUES(?,?)", (mid, number))
    db.commit()
    return number


def sync_mail(db):
    """Optional read-only access. Never mark a message as read."""
    with imaplib.IMAP4_SSL("imap.gmail.com", timeout=20) as mailbox:
        mailbox.login("derekbreden@gmail.com", os.environ["BOMCAD_MAIL_TOKEN"])
        mailbox.select("INBOX", readonly=True)
        ok, hits = mailbox.uid("search", None, "OR", "TO", ADDRESS, "CC", ADDRESS)
        if ok != "OK":
            raise RuntimeError("Could not read the support inbox")
        for uid in hits[0].split():
            ok, data = mailbox.uid("fetch", uid, "(BODY.PEEK[HEADER.FIELDS (TO CC FROM SUBJECT DATE MESSAGE-ID REFERENCES IN-REPLY-TO)])")
            if ok == "OK" and isinstance(data[0], tuple):
                receive(db, data[0][1])


def read_url(url):
    with urlopen(url, timeout=20) as reply:
        return json.load(reply)


def remote(domain, *args):
    return ["ssh", "-oBatchMode=yes", "-oConnectTimeout=10", "-oStrictHostKeyChecking=yes",
            domain, shlex.join(["sudo", "-n", "/usr/local/sbin/bomcad-host", *args])]


def invite(db, number, domain, studio=None, operator=subprocess.check_output):
    """Only an operator can generate a link. Inbound mail supplies no server or recipient."""
    row = db.execute("SELECT * FROM request WHERE id=?", (number,)).fetchone()
    company = db.execute("SELECT * FROM company WHERE domain=?", (domain,)).fetchone()
    if not company or not row:
        raise ValueError("Choose a conversation and a registered company")
    if row["sender"].casefold() != company["owner"].casefold():
        raise ValueError("Use the conversation with the verified owner")
    if row["release"] or row["confirmed"] or (row["domain"] and row["domain"] != domain):
        raise ValueError("Choose an open hosting conversation for this company")
    if company["first_day"]:
        raise ValueError("This team has signed in. For account recovery, verify the address on the host.")
    key = studio or studio_id(row["screen"])
    if key not in STARTS:
        raise ValueError("Choose the first studio with --studio")
    command = remote(domain, "invite", company["owner"], "--studio", key)
    link = operator(command, text=True).strip()
    expected = f"https://{domain}/{start_query(key)}#access="
    if not link.startswith(expected) or not re.fullmatch(r"[A-Za-z0-9_-]+", link[len(expected):]):
        raise ValueError("No matching invitation returned. Check the company address and the host tools.")
    with db:
        db.execute("UPDATE request SET domain=?,screen=? WHERE id=?", (domain, start_name(key), number))
        db.execute("""INSERT INTO outreach(request,invited) VALUES(?,?)
                      ON CONFLICT(request) DO UPDATE SET invited=excluded.invited""", (number, int(time.time())))
    _, record = hosting_request(row["subject"])
    if record:
        tool = "quoting-software" if record.startswith("EST-") else "invoice-maker"
        return f"https://bomcad.com/{tool}/#" + urlencode({"open": record, "workspace": link})
    return link


def check_company(db, domain, fetch=read_url, operator=subprocess.check_output):
    if not db.execute("SELECT 1 FROM company WHERE domain=?", (domain,)).fetchone():
        raise ValueError("Choose a registered company")
    public = fetch(f"https://{domain}/api/status")["data"]
    private = json.loads(operator(remote(domain, "status"), text=True))
    if not public.get("hosted") or public["status"] != "ok" or public["version"] != private["version"]:
        raise ValueError("The running server and the public address disagree")
    now = int(time.time())
    db.execute("""UPDATE company SET first_day=?,last_day=?,version=?,checked=? WHERE domain=?""",
               (private["first_day"], private["last_day"], private["version"], now, domain))
    db.execute("UPDATE request SET reached=? WHERE domain=? AND release=? AND reached IS NULL",
               (now, domain, private["version"]))
    db.commit()


def advance(db, number, action, version=None, domain=None, fetch=read_url):
    row = db.execute("SELECT * FROM request WHERE id=?", (number,)).fetchone()
    if not row:
        raise ValueError("Unknown conversation")
    now = int(time.time())
    trial = db.execute("""SELECT c.first_day,o.invited FROM outreach o
                          JOIN company c ON c.domain=? WHERE o.request=? AND o.invited IS NOT NULL""",
                       (row["domain"], number)).fetchone()
    signed_in = trial and trial["first_day"]
    delivered = (not row["domain"] or row["reached"]) if row["release"] else signed_in
    if action == "reply":
        db.execute("UPDATE request SET replied=coalesce(replied,?),follow_up=NULL WHERE id=?", (now, number))
    elif action == "ask":
        if not delivered or row["confirmed"]:
            raise ValueError("Verify the hosted sign-in or release delivery before recording a follow-up")
        db.execute("UPDATE request SET replied=coalesce(replied,?),follow_up=NULL WHERE id=?", (now, number))
        db.execute("""INSERT INTO outreach(request,asked) VALUES(?,?)
                      ON CONFLICT(request) DO UPDATE SET asked=excluded.asked""", (number, now))
    elif action == "ship":
        if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
            raise ValueError("Provide the published release number")
        if row["domain"] and domain and row["domain"] != domain:
            raise ValueError("Choose the company associated with this conversation")
        domain = domain or row["domain"]
        if domain and not db.execute("SELECT 1 FROM company WHERE domain=?", (domain,)).fetchone():
            raise ValueError("Unknown company")
        if row["release"] == version and row["domain"] == domain:
            return
        manifest = fetch(f"https://github.com/derekbreden/bomcad/releases/download/v{version}/latest.json")
        if manifest["version"] != version or not manifest.get("platforms"):
            raise ValueError("The update is not published")
        db.execute("""UPDATE request SET release=?,domain=?,reached=NULL,confirmed=NULL WHERE id=?""",
                   (version, domain, number))
        db.execute("UPDATE outreach SET asked=NULL WHERE request=?", (number,))
    elif action == "confirm":
        if not row["replied"] or not delivered:
            raise ValueError("Record the reply and verify delivery first")
        db.execute("""UPDATE request SET confirmed=coalesce(confirmed,?),
                      reached=CASE WHEN release IS NOT NULL THEN coalesce(reached,?) ELSE reached END,
                      follow_up=NULL WHERE id=?""", (now, now, number))
    db.commit()


def when(stamp):
    return datetime.fromtimestamp(stamp, timezone.utc).strftime("%b %d, %H:%M UTC")


def interval(start, end):
    minutes = max(0, (end - start) // 60)
    return f"{minutes // 60}h {minutes % 60:02}m" if minutes >= 60 else f"{minutes} min"


def next_step(row, now):
    if row["follow_up"]:
        return "Reply waiting"
    if row["confirmed"]:
        return "Confirmed"
    if row["asked"]:
        return "Waiting for customer"
    if row["release"]:
        if row["domain"] and not row["reached"]:
            return "Check delivery"
        return "Ask if it worked"
    if row["invited"]:
        if row["first_day"]:
            return "Check the first job"
        if now - row["invited"] >= 3600:
            return "Check sign-in"
        return "Invitation created"
    if not row["replied"]:
        return "Reply needed"
    return "Arrange a trial" if row["subject"].startswith("Hosted Bomcad") else "In progress"


def sample_link(screen):
    key = studio_id(screen)
    if not key:
        return ""
    return f'<a href="https://bomcad.com/try/{escape(start_query(key))}" rel="noreferrer" target="_blank">Try {start_name(key)} ↗</a>'


def render(db, root, sample=False):
    requests = db.execute("""SELECT r.*,o.invited,o.asked,c.first_day,t.issue_key FROM request r
                            LEFT JOIN tickets t ON t.request=r.id
                            LEFT JOIN outreach o ON o.request=r.id LEFT JOIN company c ON c.domain=r.domain
                            ORDER BY follow_up IS NULL,confirmed IS NOT NULL,replied IS NOT NULL,opened""").fetchall()
    companies = db.execute("""SELECT c.*,(SELECT r.id FROM request r JOIN outreach o ON r.id=o.request
                              WHERE r.domain=c.domain AND o.invited IS NOT NULL
                              ORDER BY o.invited DESC LIMIT 1) AS trial
                              FROM company c ORDER BY last_day DESC""").fetchall()
    states = {}
    if db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='billing'").fetchone():
        for item in db.execute("SELECT * FROM billing ORDER BY live"):
            label = item["state"]
            if label in ("active", "ending") and item["through_day"]:
                label = ("Renews " if label == "active" else "Ends ") + item["through_day"]
            states[item["company"]] = ("" if item["live"] else "Test · ") + label
    cards = []
    now = int(time.time())
    open_count = 0
    for row in requests:
        state = next_step(row, now)
        if state != "Confirmed":
            open_count += 1
        number = escape(row["issue_key"]) + " · " if row["issue_key"] else ""
        timing = [when(row["opened"])]
        if row["replied"]:
            timing.append("First reply in " + interval(row["opened"], row["replied"]))
        if row["invited"]:
            timing.append("Link created " + when(row["invited"]))
            if row["first_day"]:
                timing.append("First sign-in " + escape(row["first_day"]))
        if row["reached"]:
            timing.append("Delivered " + when(row["reached"]))
        if row["asked"]:
            timing.append("Follow-up " + when(row["asked"]))
        if row["confirmed"]:
            timing.append("Confirmed " + when(row["confirmed"]))
        if row["follow_up"]:
            timing.append("Customer replied " + when(row["follow_up"]))
        thread = MAIL + quote("rfc822msgid:" + row["message_id"], safe="")
        links = []
        if not sample:
            links.append(f'<a href="{thread}">Open email ↗</a>')
        if row["release"]:
            version = escape(row["release"])
            links.append(f'<a href="https://github.com/derekbreden/bomcad/releases/tag/v{version}">Release {version} ↗</a>')
        trial = sample_link(row["screen"])
        if trial:
            links.append(trial)
        domain = escape(row["domain"] or "")
        if domain:
            links.append(f'<a href="#{domain}">{domain} ↓</a>')
        target = (" → " + escape(row["release"])) if row["release"] else ""
        title = escape(row["subject"]) + target
        hue = "green" if state == "Confirmed" else "quiet" if state in ("Waiting for customer", "Invitation created") else ""
        cards.append(f"""<article id="request-{row['id']}"><div>
            <small>{number}#{row['id']} &nbsp; {escape(row['sender'])}</small>
            <h3>{title}</h3><p>{' &nbsp; · &nbsp; '.join(timing)}</p><nav>{''.join(links)}</nav></div>
            <b class="{hue}">{state}</b></article>""")
    servers = []
    for row in companies:
        status = escape(states.get(row["reference"], "No subscription"))
        verified = when(row["checked"]) if row["checked"] else "Check delivery"
        request = row["trial"]
        back = f'<nav><a href="#request-{request}">Trial #{request} ↑</a></nav>' if request else ""
        servers.append(f"""<article id="{escape(row['domain'])}"><div><h3>{escape(row['domain'])}</h3>
          <small>First sign-in &nbsp; {escape(row['first_day'] or '—')} &nbsp; · &nbsp; Last active &nbsp; {escape(row['last_day'] or '—')}</small>
          <p>Bomcad {escape(row['version'] or '—')} &nbsp; · &nbsp; {verified}</p>{back}</div><b class="quiet">{status}</b></article>""")
    template = Path(__file__).with_name("desk.html").read_text()
    mailbox = MAIL + quote("to:" + ADDRESS, safe="")
    html = template.format(banner="Rehearsal · Sample data" if sample else "Private · Derek",
                           mailbox="" if sample else f'<a href="{mailbox}">Open mail ↗</a>', updated=when(now),
                           open_count=open_count, company_count=len(companies),
                           threads="".join(cards) or "<p>No requests recorded yet.</p>",
                           companies="".join(servers) or "<p>No companies registered yet.</p>")
    experiments.render(root)
    path = root / "inbox.html"
    temp = root / ".render"
    temp.write_text(html)
    temp.replace(path)
    return path


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    board = commands.add_parser("tickets", help="Link the inbox to our local support company")
    board.add_argument("--open", action="store_true", help="Open in Chrome and keep the board in sync")
    board.add_argument("--binary", type=Path, default=Path(__file__).resolve().parents[2] / "target/release/bomcad")
    commands.add_parser("show")
    commands.add_parser("mail")
    commands.add_parser("receive").add_argument("messages", type=Path, nargs="+")
    add = commands.add_parser("add")
    add.add_argument("domain")
    add.add_argument("owner")
    commands.add_parser("check").add_argument("domain")
    trial = commands.add_parser("invite", help="Create a private owner link for a conversation")
    trial.add_argument("number", type=int)
    trial.add_argument("domain")
    trial.add_argument("--studio", choices=STARTS)
    for action in ("reply", "ship", "ask", "confirm"):
        cmd = commands.add_parser(action)
        cmd.add_argument("number", type=int)
        if action == "ship":
            cmd.add_argument("version")
            cmd.add_argument("--domain")
    for action in ("checkout", "sync", "portal"):
        cmd = commands.add_parser(action)
        cmd.add_argument("domain")
        cmd.add_argument("--live", action="store_true")
    args = parser.parse_args()
    db = connect(ROOT)
    if args.action == "tickets":
        import tickets
        return tickets.run(db, ROOT, args, render)
    if args.action == "add":
        add_company(db, args.domain, args.owner)
    elif args.action == "receive":
        for path in args.messages:
            print("Request", receive(db, path.read_bytes()))
    elif args.action == "mail":
        sync_mail(db)
    elif args.action == "invite":
        print(invite(db, args.number, args.domain, args.studio))
    elif args.action == "check":
        check_company(db, args.domain)
    elif args.action in ("reply", "ship", "ask", "confirm"):
        advance(db, args.number, args.action, getattr(args, "version", None), getattr(args, "domain", None))
    elif args.action in ("checkout", "sync", "portal"):
        print(billing(db, args.domain, args.action, stripe(args.live), args.live))
    path = render(db, ROOT)
    if args.action == "show":
        print(path)


if __name__ == "__main__":
    main()
