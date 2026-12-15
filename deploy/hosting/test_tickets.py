"""Run with BOMCAD_BIN set to a local server binary. All mail and deliveries are fictional."""
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

import desk
import tickets
from test_hosting import DOMAIN, OWNER, note, private_status, public_status, release


@unittest.skipUnless(os.environ.get("BOMCAD_BIN"), "Set BOMCAD_BIN to exercise the local server")
class Support(unittest.TestCase):
    def test_delivery_and_reply(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            db = desk.connect(root)
            self.addCleanup(db.close)
            desk.add_company(db, DOMAIN, OWNER)
            number = desk.receive(db, note(sender=OWNER, subject="修理" * 97))
            self.assertEqual(number, desk.receive(db, note(sender=OWNER)))
            binary = os.environ["BOMCAD_BIN"]
            with tickets.board(db, root, binary) as owner:
                def expect(status):
                    tickets.sync(db, owner)
                    pairs = list(tickets.conversations(owner))
                    self.assertEqual(len(pairs), 1)
                    ticket = pairs[0][1]
                    self.assertEqual(ticket["key"], "SUP-1")
                    self.assertEqual(ticket["title"], "修理" * 40)
                    self.assertEqual(ticket["status"], status)
                    detail = owner.request(tickets.ISSUES + "/SUP-1")
                    for text in ("Private record", OWNER, "order@example.org", "#access="):
                        self.assertNotIn(text, json.dumps(detail))

                expect("new")
                with db:
                    db.execute("DELETE FROM tickets")
                expect("new")
                desk.advance(db, number, "reply")
                expect("in_progress")
                desk.advance(db, number, "ship", "2.2.0", DOMAIN, release)
                expect("released")
                with self.assertRaises(ValueError):
                    desk.advance(db, number, "confirm")
                expect("released")
                desk.check_company(db, DOMAIN, public_status, private_status)
                expect("follow_up")
                desk.advance(db, number, "ask")
                expect("follow_up")
                desk.advance(db, number, "confirm")
                expect("closed")
                self.assertIn("SUP-1", desk.render(db, root, sample=True).read_text())
            desk.receive(db, note("again", True, sender=OWNER))
            with tickets.board(db, root, binary) as owner:
                expect("in_progress")
                self.assertIn("Reply waiting", desk.render(db, root, sample=True).read_text())
                desk.advance(db, number, "reply")
                desk.advance(db, number, "confirm")
                expect("closed")
            db.close()
