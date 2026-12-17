"""Exercise the private inbox and simulate payment events without keys or network access."""
from email.message import EmailMessage
from email.utils import formatdate
import hashlib
import json
import os
import shlex
from pathlib import Path
from tempfile import TemporaryDirectory
import time
import unittest
from unittest.mock import Mock, patch

import billing
import desk
import experiments
import local_server
import package
import rehearse
import workspace

DOMAIN = "midwest.example.org"
OWNER = "owner@example.org"


def note(mid="order", reply=False, sender="shari@example.org", subject="Bomcad · Sales & Orders · 2.1.1"):
    message = EmailMessage()
    message["To"] = desk.ADDRESS
    message["From"] = sender
    message["Message-ID"] = f"<{mid}@example.org>"
    message["Date"] = formatdate(time.time() - (0 if reply else 7200))
    message["Subject"] = subject
    if reply:
        message["In-Reply-To"] = "<order@example.org>"
    message.set_content("Private record that belongs in email only")
    return message.as_bytes()


class PaymentSimulator:
    def __init__(self):
        self.calls = []
        self.session = dict(id="cs_test_1", object="checkout.session", livemode=False,
                            mode="subscription", url="https://checkout.stripe.com/test", status="open")
        price = dict(currency="usd", unit_amount=2000, recurring=dict(interval="month", interval_count=1))
        self.sub = dict(id="sub_test", object="subscription", livemode=False, customer="cus_test",
                        status="active", items=dict(data=[dict(quantity=1, price=price)]))

    def __call__(self, path, form=None, attempt=None):
        self.calls.append((path, form, attempt))
        if path == "checkout/sessions":
            self.session["client_reference_id"] = form["client_reference_id"]
            self.sub["metadata"] = {"bomcad": form["subscription_data[metadata][bomcad]"]}
            return self.session
        if path == "checkout/sessions/cs_test_1":
            return self.session
        if path == "subscriptions/sub_test":
            return self.sub
        if path == "billing_portal/sessions":
            return dict(object="billing_portal.session", livemode=False, customer=form["customer"],
                        url="https://billing.stripe.com/test")
        raise AssertionError(path)

    def pay(self):
        self.session.update(status="complete", customer="cus_test",
                            subscription="sub_test", payment_status="paid")


def release(_url):
    return {"version": "2.2.0", "platforms": {"darwin-aarch64": {}}}


def public_status(_url):
    return {"data": {"version": "2.2.0", "hosted": True, "status": "ok"}}


def private_status(_cmd, text):
    return json.dumps({"version": "2.2.0", "first_day": "2026-12-14", "last_day": "2026-12-15"})


class Hosting(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.db = desk.connect(self.root)
        self.addCleanup(self.db.close)
        desk.add_company(self.db, DOMAIN, OWNER)
        self.api = PaymentSimulator()

    def charge(self, action):
        return billing.billing(self.db, DOMAIN, action, self.api)

    def test_experiments_retain_the_requested_task(self):
        page = experiments.render(self.root).read_text()
        entries = json.loads(page.split("const campaigns=", 1)[1].splitlines()[0].removesuffix(";"))
        drafts = [scenario for scenario in json.loads(experiments.SCENARIO_PATH.read_text(encoding="utf-8"))
                  if "hosting" in scenario]
        for scenario, entry in zip(drafts, entries, strict=True):
            draft = scenario["hosting"]
            start = draft["start"]
            a, b = draft["ads"]
            with self.subTest(job=scenario["key"]):
                self.assertTrue(a and b and a != b)
                self.assertEqual(entry["key"], scenario["key"])
                self.assertEqual(entry["phrase"], scenario["query"])
                self.assertEqual(entry["result"], scenario["expectation"])
                self.assertEqual(entry["ads"], [a, b])
                self.assertEqual(entry["description"], draft["description"])
                self.assertEqual(entry["question"], scenario["question"])
                self.assertEqual(entry["study"], scenario.get("study"))
                if entry["study"] and entry["study"].get("image"):
                    self.assertTrue(entry["picture"].startswith("data:image/png;base64,"))
                self.assertEqual(entry["landing"], f"https://bomcad.com/{draft['page']}/")
                self.assertTrue(entry["trial"].startswith(f"https://bomcad.com/try/{workspace.start_query(start)}#"))
                self.assertEqual(desk.studio_id(workspace.start_name(start)), start)
        self.assertNotIn("/*campaigns*/", page)

    def test_estimate_invitation_reopens_the_job_on_the_public_tool(self):
        item = desk.receive(self.db, note(sender=OWNER,
                            subject="Hosted Bomcad · Estimates and invoices · EST-20261216-AABBCCDD"))
        private = f"https://{DOMAIN}/{workspace.start_query('estimate-billing')}#access=join_example"
        link = desk.invite(self.db, item, DOMAIN, operator=lambda *args, **kwargs: private)
        from urllib.parse import parse_qs, urlsplit
        address = urlsplit(link)
        self.assertEqual(address.path, "/quoting-software/")
        self.assertEqual(parse_qs(address.fragment),
                         {"open": ["EST-20261216-AABBCCDD"], "workspace": [private]})
        self.assertNotIn(b"join_example", (self.root / "desk.sqlite").read_bytes())

    def test_inbox(self):
        item = desk.receive(self.db, note())
        opened = self.db.execute("SELECT opened FROM request WHERE id=?", (item,)).fetchone()[0]
        self.assertAlmostEqual(time.time() - opened, 7200, delta=5)
        self.assertEqual(item, desk.receive(self.db, note()))
        self.assertEqual(item, desk.receive(self.db, note("again", True)))
        self.assertIn("Reply waiting", desk.render(self.db, self.root).read_text())
        desk.advance(self.db, item, "reply")
        desk.advance(self.db, item, "ship", "2.2.0", DOMAIN, release)
        with self.assertRaises(ValueError):
            desk.advance(self.db, item, "confirm")
        with self.assertRaises(ValueError):
            desk.check_company(self.db, DOMAIN, lambda _: {"data": {"hosted": False}}, private_status)
        desk.check_company(self.db, DOMAIN, public_status, private_status)
        self.assertIn("Ask if it worked", desk.render(self.db, self.root).read_text())
        desk.advance(self.db, item, "confirm")
        html = desk.render(self.db, self.root).read_text()
        self.assertIn("Confirmed", html)
        self.assertIn("2.1.1 → 2.2.0", html)
        self.assertNotIn("Private record", html)
        self.assertNotIn(b"Private record", (self.root / "desk.sqlite").read_bytes())

    @patch.dict(os.environ, BOMCAD_DOMAIN=DOMAIN, BOMCAD_HOSTED_OWNER=OWNER)
    def test_trial_starts_in_requested_studio_without_storing_access(self):
        item = desk.receive(self.db, note(sender=OWNER, subject="Hosted Bomcad · Quotes"))
        self.assertIn("https://bomcad.com/try/?studio=sales&amp;start=quotes", desk.render(self.db, self.root).read_text())

        def operator(cmd, text):
            self.assertEqual(cmd[-2], DOMAIN)
            args = shlex.split(cmd[-1])
            self.assertEqual(args[-4:], ["invite", OWNER, "--studio", "quotes"])
            return workspace.invitation(self.root, args[-3], args[-1])

        generic = f"https://{DOMAIN}/#access=join_example"
        with patch.object(workspace, "hosted", return_value=generic):
            self.assertEqual(workspace.invitation(self.root, OWNER), generic)
            link = desk.invite(self.db, item, DOMAIN, operator=operator)
            self.assertEqual(link, f"https://{DOMAIN}/?studio=sales&start=quotes#access=join_example")
        html = desk.render(self.db, self.root).read_text()
        self.assertIn("Invitation created", html)
        self.assertNotIn("join_example", html)
        self.assertNotIn(b"join_example", (self.root / "desk.sqlite").read_bytes())
        self.assertNotIn("First reply in", html)
        desk.advance(self.db, item, "reply")
        for action in ("ask", "confirm"):
            with self.assertRaises(ValueError):
                desk.advance(self.db, item, action)
        desk.check_company(self.db, DOMAIN, public_status, private_status)
        self.assertIn("Check the first job", desk.render(self.db, self.root).read_text())
        desk.advance(self.db, item, "ask")
        self.charge("checkout")
        self.api.pay()
        self.assertEqual(self.charge("sync"), "active")
        html = desk.render(self.db, self.root).read_text()
        self.assertIn("Waiting for customer", html)
        self.assertIn("Test · active", html)
        desk.advance(self.db, item, "confirm")
        self.assertIn("Confirmed", desk.render(self.db, self.root).read_text())

    @patch.dict(os.environ, BOMCAD_DOMAIN=DOMAIN, BOMCAD_HOSTED_OWNER=OWNER)
    def test_invitation_requires_an_explicit_match(self):
        operator = Mock()
        wrong = desk.receive(self.db, note(subject="Hosted Bomcad · Quotes"))
        item = desk.receive(self.db, note("trial", sender=OWNER, subject="Hosted Bomcad · <script>bad</script>"))
        for number, host, studio in [(wrong, DOMAIN, "quotes"), (item, "other.example.org", "sales"),
                                     (item, DOMAIN, None), (item, DOMAIN, "no such studio")]:
            with self.assertRaises(ValueError):
                desk.invite(self.db, number, host, studio, operator)
        operator.assert_not_called()
        with self.assertRaises(ValueError):
            workspace.invitation(self.root, "unverified@example.org", "quotes")
        operator.return_value = "https://other.example.org/?studio=sales#access=join_example"
        with self.assertRaises(ValueError):
            desk.invite(self.db, item, DOMAIN, "sales", operator)
        html = desk.render(self.db, self.root).read_text()
        self.assertNotIn("Invitation created", html)
        self.assertNotIn("<script>", html)

    def test_invitations_keep_the_task_identified_by_the_visitor(self):
        for key in workspace.STARTS:
            self.assertEqual(key, desk.studio_id(workspace.start_name(key)))
        self.assertEqual("inventory", desk.studio_id("BOM / Inventory"))
        self.assertEqual("quotes", desk.studio_id("Sales / Quotes"))
        self.assertEqual("?studio=tickets&start=capex", workspace.start_query("capex"))

    def test_feedback_tracks_the_relevant_release_until_customer_confirms(self):
        item = desk.receive(self.db, note(subject="Bomcad · Sales / Sales orders · 2.1.1"))
        desk.advance(self.db, item, "reply")
        desk.advance(self.db, item, "ship", "2.2.0", DOMAIN, release)
        html = desk.render(self.db, self.root).read_text()
        self.assertIn("https://bomcad.com/try/?studio=sales", html)
        self.assertIn("/releases/tag/v2.2.0", html)
        self.assertIn("Check delivery", html)
        with self.assertRaises(ValueError):
            desk.advance(self.db, item, "ask")
        desk.check_company(self.db, DOMAIN, public_status, private_status)
        desk.advance(self.db, item, "ask")
        desk.advance(self.db, item, "ship", "2.2.0", fetch=release)
        self.assertIn("Waiting for customer", desk.render(self.db, self.root).read_text())
        self.assertEqual(item, desk.receive(self.db, note("received", True)))
        self.assertIn("Reply waiting", desk.render(self.db, self.root).read_text())
        desk.advance(self.db, item, "confirm")
        self.assertIn("Confirmed", desk.render(self.db, self.root).read_text())

    def test_company_checkout(self):
        self.assertEqual(self.charge("checkout"), self.charge("checkout"))
        _, form, attempt = self.api.calls[0]
        self.assertTrue(attempt)
        self.assertEqual(form["line_items[0][price_data][unit_amount]"], 2000)
        self.assertEqual(form["line_items[0][price_data][recurring][interval]"], "month")
        self.assertEqual(form["line_items[0][quantity]"], 1)
        self.assertEqual(form["customer_email"], OWNER)
        self.assertEqual(sum(path == "checkout/sessions" for path, _, _ in self.api.calls), 1)
        self.assertEqual(self.charge("sync"), "open")
        self.api.pay()
        self.api.sub["items"]["data"][0]["current_period_end"] = 1800057600
        self.assertEqual(self.charge("sync"), "active")
        first = self.db.execute("SELECT through_day FROM billing").fetchone()[0]
        self.api.sub["items"]["data"][0]["current_period_end"] += 31 * 86400
        self.assertEqual(self.charge("sync"), "active")
        second = self.db.execute("SELECT through_day FROM billing").fetchone()[0]
        self.assertGreater(second, first)
        self.assertIn("Renews " + second, desk.render(self.db, self.root).read_text())
        with self.assertRaises(ValueError):
            self.charge("checkout")
        self.assertTrue(self.charge("portal").startswith("https://billing.stripe.com/"))
        self.api.sub["status"] = "past_due"
        self.assertEqual(self.charge("sync"), "past_due")
        self.api.sub.update(status="active", cancel_at_period_end=True)
        self.assertEqual(self.charge("sync"), "ending")
        self.api.sub["status"] = "canceled"
        self.assertEqual(self.charge("sync"), "canceled")
        html = desk.render(self.db, self.root).read_text()
        self.assertIn("Test · canceled", html)
        self.assertIn(DOMAIN, html)
        self.assertNotIn("stripe.com/test", html)

    def test_retry_and_rejection(self):
        def timeout(path, form, attempt):
            self.api(path, form, attempt)
            raise TimeoutError()
        with self.assertRaises(TimeoutError):
            billing.billing(self.db, DOMAIN, "checkout", timeout)
        self.charge("checkout")
        self.assertEqual(self.api.calls[0][2], self.api.calls[1][2])
        self.api.pay()
        self.api.sub["customer"] = "another"
        with self.assertRaises(ValueError):
            self.charge("sync")
        self.api.sub["customer"] = "cus_test"
        self.api.sub["items"]["data"][0]["quantity"] = 2
        with self.assertRaises(ValueError):
            self.charge("sync")
        with patch.dict(os.environ, BOMCAD_STRIPE_KEY="sk_live_fixture"):
            with self.assertRaises(ValueError):
                billing.stripe(False)

    @patch.dict(os.environ)
    def test_upgrade_rehearsal_requires_hosting_on_the_previous_release(self):
        previous = self.root / "previous"
        with (
            patch.object(workspace, "run", return_value="bomcad 1.0.0"),
            patch.object(workspace, "activate") as activate,
            patch.object(local_server.subprocess, "Popen") as launch,
            patch.object(local_server.Client, "request", return_value={"hosted": False}) as request,
        ):
            launch.return_value.poll.return_value = None
            with self.assertRaisesRegex(RuntimeError, "wrong hosting mode"):
                rehearse.exercise(self.root, self.root / "new", previous)
            activate.assert_called_once_with(self.root / "server", previous, "1.0.0")
            self.assertEqual(launch.call_args.kwargs["env"]["BOMCAD_HOSTED_OWNER"], rehearse.OWNER)
            request.assert_called_once_with("/status")

    def test_owner_export_requires_a_local_destination(self):
        with (
            patch.object(local_server.subprocess, "Popen") as launch,
            patch.object(local_server.Client, "request", return_value={"hosted": True}) as request,
        ):
            launch.return_value.poll.return_value = None
            with self.assertRaisesRegex(RuntimeError, "wrong hosting mode"):
                with rehearse.serve(self.root / "bomcad", self.root / "desktop", local=True):
                    self.fail("Expected a local company")
            self.assertNotIn("BOMCAD_HOSTED_OWNER", launch.call_args.kwargs["env"])
            request.assert_called_once_with("/status")

    def test_reject_unverified_release_and_restore_over_live_data(self):
        archive = self.root / "server.tar.gz"
        archive.write_bytes(b"mismatched")
        sums = hashlib.sha256(b"original").hexdigest() + "  " + archive.name
        with self.assertRaises(ValueError):
            package.unpack(archive, sums, self.root / "app")
        with self.assertRaises(ValueError):
            workspace.restore("f" * 64, self.root)
        with self.assertRaises(ValueError):
            workspace.restore("latest", self.root / "empty")


if __name__ == "__main__":
    unittest.main()
