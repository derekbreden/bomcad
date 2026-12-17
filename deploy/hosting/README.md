# Running Bomcad for one company

Derek runs one server per hosted company. The [free team server](../README.md) and desktop
app work independently of this service. The operator keeps mail and Stripe on a separate
computer. Nothing on a company server can create a charge or send mail.

## Meet the team

[Open the private inbox](https://mail.google.com/mail/u/0/#search/to%3Aderekbreden%2Bbomcad%40gmail.com).
Ask what the team needs to do, agree on a sample job and verify who owns the company. Invite
them to try it with you. Keep real records out of that conversation.

From this directory on the operator Mac, run `python3 desk.py show` for the path to the private
register. Download an original message from Gmail and run `python3 desk.py receive message.eml`.
Only the headers used for correspondence are kept. Importing the same message twice does
nothing. A reply from the same sender appears in its original conversation. For optional
read-only IMAP import, supply a Gmail app password through the secret store as
`BOMCAD_MAIL_TOKEN` and run `python3 desk.py mail`. The inbox link works without IMAP.
The local register lives in `~/Library/Application Support/Bomcad Hosting`. Include that
folder in the operator's encrypted backups.

An inquiry from a studio page opens that studio’s public sample from the register. Try
the agreed job there. A person writing from the app can choose to include the studio,
screen and version. After replying in the thread, run `python3 desk.py reply 1` with
the request number. None of the register commands send mail.

The private register's First customers page shows [UX scenarios](../../bars/ux/scenarios.json)
with a hosting draft. Choose a search and compare the two headlines. The observation,
screen and next question describe the job across trials. Use the destination link
to try the first job and the workspace links to check the invitation.

Record real totals by hand for each ad. Only count a confirmed result when a person
reports it. Leave unknowns blank. Feedback opens a draft under the visitor's control
and only includes the tool name if they choose it. The board stores its figures in
this browser. Export all records for a separate copy. Keep names and verbatim reports
in the original conversation.

## Run our support board

On the operator Mac run `python3 desk.py tickets --binary /path/to/bomcad --open` with
the server executable. A dedicated company in the register folder opens in Chrome.
Keep that command running while recording correspondence. Refresh the board to see new
events. Control-C stops it. Omit `--open` to catch up once.

One ticket follows each conversation. The subject becomes the title. The request
number links it to the register where the original email can be opened. Keep private
details in mail. Investigate on the board, link blockers and add internal notes.
The register records replies, releases and delivery checks. Use `confirm` only after
a person confirms the outcome. Further replies reopen the ticket.

## Prepare a server

Use a dedicated Debian 13 host, a company hostname pointed at it and an independent S3
repository for this company. Keep SSH access private, allow public HTTPS and HTTP for Caddy,
and keep Bomcad bound to loopback. On the host, make `/etc/bomcad` private to root. Create
these two root-owned files with mode 600. Supply values through a secure channel.

`/etc/bomcad/company.env`

```ini
BOMCAD_DOMAIN=team.example.org
BOMCAD_HOSTED_OWNER=owner@example.org
```

`/etc/bomcad/backup.env`

```ini
RESTIC_REPOSITORY=s3:https://storage.example.org/company-bucket/bomcad
RESTIC_PASSWORD=replace-with-unique-random-password
AWS_ACCESS_KEY_ID=replace-with-bucket-key
AWS_SECRET_ACCESS_KEY=replace-with-bucket-secret
```

Keep the repository location and its password separately from the server. Restrict the storage
credentials to this company's backup repository. Check for sufficient disk for the active
workspace, the restored candidate, its recovery copy and the server package. Reserve a
maintenance window with the team. Save outstanding edits and finish imports before stopping.

Copy the `deploy` directory to the machine. From a root shell run the following, substituting
the exact version tested on a sample company.

```sh
bash deploy/hosting/install
bomcad-host init
bomcad-host activate 2.2.0
bomcad-host status
```

Initialize only a new repository. The installer configures Caddy, the service and its nightly
timer.

## Invite the owner

On the operator Mac, configure SSH and verify the host key. The operator needs noninteractive
sudo for `/usr/local/sbin/bomcad-host status` and the owner’s specific `invite` command.
Register the verified address and hostname once. Use the number from the original
conversation with that owner.

```sh
python3 desk.py add team.example.org owner@example.org
python3 desk.py invite 1 team.example.org
```

The invitation opens the studio named in the request. Add `--studio quotes` to choose
Quotes explicitly, for example if the person wrote without a studio. A request from the
estimate or invoice tool carries its document number. That invitation reopens the saved
job and lets the owner continue it into the new company. On another device the owner
opens the estimate's PDF to continue. The owner reviews the import after company setup.

The printed link is a secret. Send it privately to the verified address. It expires
after one hour, works once and replaces prior links. The register records when it was
created and omits the access code.

The owner can try the studio with disposable data in a separate tab. Creating a company
opens the chosen studio with its own records. Add colleagues from **Team members**.
For account recovery, verify identity and run `bomcad-host invite owner@example.org`
on the host for the existing address. Setting a new password revokes old sessions and
API tokens.

Run `python3 desk.py check team.example.org` after onboarding, after deployment and
when following up. It compares the private server version with the public HTTPS
response and records the first and most recent UTC dates a signed-in person opened the company. It
reads no business records. After sign-in, ask the owner how the first job went and
record the follow-up with `python3 desk.py ask 1`. Use `python3 desk.py confirm 1`
only when the person confirms the job worked.

## Deliver a fix

1. Reproduce the job on sample records. Run the relevant tests and publish the signed release.
2. On a disposable test machine, run the exact release against the previous version's sample
   workspace. With Python 3.12 or later, Restic and two extracted server packages, run
   `python3 rehearse.py /path/to/new --previous /path/to/old`. Run it again without
   `--previous` to check a clean setup. Both runs start a hosted company and invite the owner
   and salesperson. Recovery uses a temporary encrypted repository. The check compares account
   roles, activity dates, orders and the attachment, then restores the owner’s export into the
   free app and verifies that the local accounts and key stay in place.
3. Run `python3 desk.py ship 1 2.2.0 --domain team.example.org` on the Mac. Omit the domain
   for a desktop request or an existing trial with a registered hostname. The register
   links the release after checking the published desktop update manifest.
4. On the company server run `bomcad-host activate 2.2.0`. The package is checked against
   the release SHA-256 list before the service stops. The operator takes an encrypted copy,
   restores it into a separate directory, runs the candidate on loopback and compares the
   vault key, accounts, roles and company events. Only then does the live pointer move.
   If preparation fails, the previous directory remains active and the service restarts.
5. Run `python3 desk.py check team.example.org`. Ask the customer to save, refresh and try
   the job again. Record the follow-up with `python3 desk.py ask 1` and confirmation
   with `python3 desk.py confirm 1` only after it works. Desktop delivery is recorded on
   confirmation. Keep unresolved requests open.

## Recovery and departure

The timer stops the service for a consistent backup at 03:15 UTC. Run `bomcad-host backup` to
make a copy on demand and `bomcad-host snapshots` to list complete IDs. Review
`systemctl status bomcad-backup.timer` and `journalctl -u bomcad-backup.service`. Check the
last successful copy and available disk before each rollout. Old release directories and
offsite copies remain until the operator retires them. Keep them private. A recovery copy
contains account credentials and the vault key.

For machine loss, install on an empty replacement with the same owner, address and repository
settings. Skip `init`. Run `bomcad-host recover 2.2.0 FULL_SNAPSHOT_ID`. Before routing the
team there, verify both roles, an order, an attachment and a backup download. Never switch
to stale records after the team has entered new work.

For departure, the owner downloads a company backup, creates an empty company with the same
slug in the free app and restores the download. Compare orders, totals and attachments together.
A company export does not transfer team accounts or external service credentials. Agree on
the last day, the final export and the retention of recovery copies with the owner.

## Bill one company

Use a Stripe test key supplied as `BOMCAD_STRIPE_KEY` by the operator's secret store.
Configure the hosted customer portal for payment changes and cancellation. Test checkout,
renewal, failed payment and cancellation in Stripe before accepting any payment. The offline
test is `python3 -m unittest discover -s deploy/hosting` from the repository root.

```sh
python3 desk.py checkout team.example.org
python3 desk.py sync team.example.org
python3 desk.py portal team.example.org
```

Give the private link only to the verified owner. The monthly price is USD 20 for one company
regardless of team size. The register keeps separate test and live records and reuses an open
checkout. It checks the subscription, customer, price, payment and cancellation with Stripe.
Refresh billing status after checkout, at renewal and when a customer asks to leave. A
payment problem needs a conversation. Billing never locks the team out or deletes their data.
Only use `--live` with an approved business account, live key and the owner's agreement.
