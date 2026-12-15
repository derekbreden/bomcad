"""Operator-side subscription checkout. Keys and billing links never enter a company server."""
import json
import os
import re
import secrets
import time
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen

RETURN = "https://bomcad.com/support/#hosting"


def stripe(live):
    key = os.environ.get("BOMCAD_STRIPE_KEY", "")
    if not key.startswith(("sk_live_", "rk_live_") if live else ("sk_test_", "rk_test_")):
        raise ValueError("Use the Stripe key for the selected mode. Test mode is the default.")

    def call(path, form=None, attempt=None):
        data = None if form is None else urlencode(form).encode()
        headers = {"Authorization": f"Bearer {key}"}
        if attempt:
            headers["Idempotency-Key"] = attempt
        req = Request("https://api.stripe.com/v1/" + path, data=data, headers=headers)
        try:
            with urlopen(req, timeout=25) as response:
                return json.load(response)
        except HTTPError as err:
            raise RuntimeError(f"Stripe returned {err.code}. Check request {err.headers.get('Request-Id')}.") from None
    return call


def validate(item, kind, live):
    if item["object"] != kind or item["livemode"] is not live:
        raise ValueError("Unexpected object or billing mode")


def new_checkout(company, attempt, call):
    ref = company["reference"]
    return call("checkout/sessions", {
        "mode": "subscription", "client_reference_id": ref,
        "customer_email": company["owner"],
        "subscription_data[metadata][bomcad]": ref,
        "line_items[0][quantity]": 1,
        "line_items[0][price_data][currency]": "usd",
        "line_items[0][price_data][unit_amount]": 2000,
        "line_items[0][price_data][recurring][interval]": "month",
        "line_items[0][price_data][product_data][name]": "Bomcad hosting · whole company",
        "success_url": RETURN, "cancel_url": RETURN,
    }, attempt)


def subscription_status(sub, ref, customer, live):
    validate(sub, "subscription", live)
    if sub["customer"] != customer or sub["metadata"].get("bomcad") != ref:
        raise ValueError("The subscription belongs to another company")
    items = sub["items"]
    if items.get("has_more") or len(items["data"]) != 1:
        raise ValueError("Expected one company subscription")
    item = items["data"][0]
    price = item["price"]
    recur = price["recurring"]
    if (item["quantity"], price["unit_amount"], price["currency"],
        recur["interval"], recur["interval_count"]) != (1, 2000, "usd", "month", 1):
        raise ValueError("Unexpected subscription terms")
    if sub["status"] == "active" and (sub.get("cancel_at_period_end") or sub.get("cancel_at")):
        return "ending"
    return sub["status"]


def billing(db, domain, action, call, live=False):
    company = db.execute("SELECT * FROM company WHERE domain=?", (domain,)).fetchone()
    if not company:
        raise ValueError("Register the company and verify its owner first")
    ref = company["reference"]
    db.execute("""CREATE TABLE IF NOT EXISTS billing(
        company TEXT NOT NULL, live INTEGER NOT NULL, attempt TEXT NOT NULL, started INTEGER NOT NULL,
        checkout TEXT, state TEXT NOT NULL DEFAULT 'pending', customer TEXT, subscription TEXT, through_day TEXT,
        PRIMARY KEY(company,live))""")
    row = db.execute("SELECT * FROM billing WHERE company=? AND live=?", (ref, live)).fetchone()
    if not row:
        if action != "checkout":
            raise ValueError("There is no checkout in this mode")
        db.execute("INSERT INTO billing(company,live,attempt,started) VALUES(?,?,?,?)",
                   (ref, live, secrets.token_hex(24), int(time.time())))
        db.commit()
        row = db.execute("SELECT * FROM billing WHERE company=? AND live=?", (ref, live)).fetchone()

    if not row["checkout"]:
        if time.time() - row["started"] > 23 * 3600:
            raise ValueError("Review the unfinished attempt in Stripe before retrying")
        session = new_checkout(company, row["attempt"], call)
    else:
        session = call("checkout/sessions/" + row["checkout"])
    validate(session, "checkout.session", live)
    if (session["client_reference_id"] != ref or session["mode"] != "subscription"
            or not re.fullmatch(r"cs_[A-Za-z0-9_]+", session["id"])
            or row["checkout"] not in (None, session["id"])):
        raise ValueError("Unexpected checkout reference")
    state = session["status"]
    customer, subscription = session.get("customer"), session.get("subscription")
    through = None
    if state == "complete":
        if not re.fullmatch(r"sub_[A-Za-z0-9]+", subscription or "") or not customer:
            raise ValueError("No verified subscription")
        sub = call("subscriptions/" + subscription)
        if sub["id"] != subscription:
            raise ValueError("Unexpected subscription")
        state = subscription_status(sub, ref, customer, live)
        period = sub["items"]["data"][0].get("current_period_end") or sub.get("current_period_end")
        if period:
            through = time.strftime("%Y-%m-%d", time.gmtime(period))
        if state in ("active", "ending") and session["payment_status"] != "paid":
            state = "unpaid"
    db.execute("""UPDATE billing SET checkout=?, state=?, customer=?, subscription=?, through_day=?
                  WHERE company=? AND live=? AND attempt=?""",
               (session["id"], state, customer, subscription, through, ref, live, row["attempt"]))
    db.commit()
    if action == "sync":
        return state
    if action == "portal" and customer and subscription:
        portal = call("billing_portal/sessions", {"customer": customer, "return_url": RETURN})
        validate(portal, "billing_portal.session", live)
        if portal["customer"] == customer and portal["url"].startswith("https://billing.stripe.com/"):
            return portal["url"]
        raise ValueError("Unexpected portal destination")
    if action == "checkout":
        if state == "expired":
            db.execute("DELETE FROM billing WHERE company=? AND live=? AND attempt=?",
                       (ref, live, row["attempt"]))
            db.commit()
            return "Expired. Run checkout again for a fresh link."
        if state == "open" and session["url"].startswith("https://checkout.stripe.com/"):
            return session["url"]
    raise ValueError(f"Cannot create that link. Current state is {state}.")
