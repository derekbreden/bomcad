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
import sqlite3
import subprocess
import time
from urllib.parse import quote
from urllib.request import urlopen

from billing import billing, stripe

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
            db.execute("UPDATE request SET follow_up=? WHERE id=?", (opened, number))
            break
    else:
        screen, version = reported.groups() if reported else (None, None)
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


def check_company(db, domain, fetch=read_url, operator=subprocess.check_output):
    if not db.execute("SELECT 1 FROM company WHERE domain=?", (domain,)).fetchone():
        raise ValueError("Choose a registered company")
    public = fetch(f"https://{domain}/api/status")["data"]
    private = json.loads(operator(["ssh", "-oBatchMode=yes", "-oConnectTimeout=10", "-oStrictHostKeyChecking=yes",
                                   domain, "sudo -n /usr/local/sbin/bomcad-host status"], text=True))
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
    if action == "reply":
        db.execute("UPDATE request SET replied=coalesce(replied,?),follow_up=NULL WHERE id=?", (now, number))
    elif action == "ship":
        if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
            raise ValueError("Provide the published release number")
        if domain and not db.execute("SELECT 1 FROM company WHERE domain=?", (domain,)).fetchone():
            raise ValueError("Unknown company")
        manifest = fetch(f"https://github.com/derekbreden/bomcad/releases/download/v{version}/latest.json")
        if manifest["version"] != version or not manifest.get("platforms"):
            raise ValueError("The update is not published")
        db.execute("""UPDATE request SET release=?,domain=?,reached=NULL,confirmed=NULL WHERE id=?""",
                   (version, domain, number))
    elif action == "confirm":
        if not row["release"] or not row["replied"] or (row["domain"] and not row["reached"]):
            raise ValueError("Record the reply and verify delivery first")
        db.execute("""UPDATE request SET confirmed=coalesce(confirmed,?),reached=coalesce(reached,?),
                      follow_up=NULL WHERE id=?""", (now, now, number))
    db.commit()


def when(stamp):
    return datetime.fromtimestamp(stamp, timezone.utc).strftime("%b %d, %H:%M UTC")


def interval(start, end):
    minutes = max(0, (end - start) // 60)
    return f"{minutes // 60}h {minutes % 60:02}m" if minutes >= 60 else f"{minutes} min"


def render(db, root, sample=False):
    requests = db.execute("""SELECT * FROM request ORDER BY follow_up IS NULL,confirmed IS NOT NULL,
                            replied IS NOT NULL,opened""").fetchall()
    companies = db.execute("SELECT * FROM company ORDER BY last_day DESC").fetchall()
    states = {}
    if db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='billing'").fetchone():
        for item in db.execute("SELECT * FROM billing ORDER BY live"):
            label = item["state"]
            if label in ("active", "ending") and item["through_day"]:
                label = ("Renews " if label == "active" else "Ends ") + item["through_day"]
            states[item["company"]] = ("" if item["live"] else "Test · ") + label
    cards = []
    now = int(time.time())
    for row in requests:
        state = ("Reply waiting" if row["follow_up"] else "Confirmed" if row["confirmed"] else
                 "Reply needed" if not row["replied"] else "Ask if it worked" if row["reached"] else
                 "Check delivery" if row["release"] else "In progress")
        timing = [when(row["opened"])]
        for title, name in [("Replied", "replied"), ("Delivered", "reached"), ("Confirmed", "confirmed")]:
            if row[name]:
                timing.append(title + " in " + interval(row["opened"], row[name]))
        if not row["reached"]:
            timing.append(interval(row["opened"], now) + " open")
        thread = MAIL + quote("rfc822msgid:" + row["message_id"], safe="")
        target = (" → " + escape(row["release"])) if row["release"] else ""
        title = escape(row["subject"]) + target
        if not sample:
            title = f'<a href="{thread}">{title}</a>'
        cards.append(f"""<article><div><small>#{row['id']} &nbsp; {escape(row['sender'])} &nbsp; {escape(row['domain'] or '')}</small>
            <h3>{title}</h3><small>{' &nbsp; · &nbsp; '.join(timing)}</small></div>
            <b class="{'green' if state == 'Confirmed' else ''}">{state}</b></article>""")
    servers = []
    for row in companies:
        status = escape(states.get(row["reference"], "Invited"))
        verified = when(row["checked"]) if row["checked"] else "Check delivery"
        servers.append(f"""<article><div><h3>{escape(row['domain'])}</h3>
          <small>First open &nbsp; {escape(row['first_day'] or '—')} &nbsp; · &nbsp; Last open &nbsp; {escape(row['last_day'] or '—')}</small>
          <p>Bomcad {escape(row['version'] or '—')} &nbsp; · &nbsp; {verified}</p></div><b>{status}</b></article>""")
    template = Path(__file__).with_name("desk.html").read_text()
    html = template.format(banner="Rehearsal · Sample data" if sample else "Private · Derek",
                           gmail=MAIL + quote("to:" + ADDRESS, safe=""), updated=when(now),
                           threads="".join(cards) or "<p>No requests recorded yet.</p>",
                           companies="".join(servers) or "<p>No companies registered yet.</p>")
    path = root / "inbox.html"
    temp = root / ".render"
    temp.write_text(html)
    temp.replace(path)
    return path


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    commands.add_parser("show")
    commands.add_parser("mail")
    commands.add_parser("receive").add_argument("messages", type=Path, nargs="+")
    add = commands.add_parser("add")
    add.add_argument("domain")
    add.add_argument("owner")
    commands.add_parser("check").add_argument("domain")
    for action in ("reply", "ship", "confirm"):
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
    if args.action == "add":
        add_company(db, args.domain, args.owner)
    elif args.action == "receive":
        for path in args.messages:
            print("Request", receive(db, path.read_bytes()))
    elif args.action == "mail":
        sync_mail(db)
    elif args.action == "check":
        check_company(db, args.domain)
    elif args.action in ("reply", "ship", "confirm"):
        advance(db, args.number, args.action, getattr(args, "version", None), getattr(args, "domain", None))
    elif args.action in ("checkout", "sync", "portal"):
        print(billing(db, args.domain, args.action, stripe(args.live), args.live))
    path = render(db, ROOT)
    if args.action == "show":
        print(path)


if __name__ == "__main__":
    main()
