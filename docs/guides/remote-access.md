# Remote access

Look at the CAD projects open in Bomcad on your Mac from a phone or tablet: in the workshop, beside the printer, or away from your desk. There is no account to create, nothing is uploaded, and no port on your router has to be opened.

Remote access is part of the Mac app you build from the source code ([the README says how](https://github.com/derekbreden/bomcad#native-mac-app-bomcadapp)). It stays off until you turn it on.

## Pair a phone or tablet

1. In Bomcad on your Mac, open **Settings › Remote** and turn on remote access.
2. Scan the QR code with the phone's camera. It opens [bomcad.com/remote](https://bomcad.com/remote/) and connects to your Mac.
3. To open it full screen next time, like an app, choose **Add to Home Screen**.

A pairing link works once, and only for ten minutes. If it has expired or been used, make a new one in **Settings › Remote**. On a device without a camera, copy the link instead and paste it under **Paste a pairing link instead**.

## What stays private

- The pairing link's secret comes after the `#` in its address. Browsers never send that part to a website, so bomcad.com never sees it, and the page clears it from the address bar as soon as it has read it.
- Before anything else is sent, the phone checks that it is talking to your Mac, with the key the pairing link carries. If the check fails, it stops there.
- From then on, everything between the phone and your Mac is encrypted end to end (P-256 key agreement, AES-256-GCM). A message that was changed, replayed or reordered on the way closes the connection.
- The page at bomcad.com/remote holds no app and no project files. Once it is connected, your Mac sends the screens, so the phone always matches the Bomcad on your Mac. From the phone, projects can be looked at, not changed.
- The phone keeps only what it needs to reconnect. It never keeps your project files or pictures of them.

## The relay

Your Mac and your phone are usually on different networks, so both connect out to a relay at `relay.bomcad.com` that passes the encrypted messages between them. The relay cannot read them and keeps nothing. It never sees your Mac's keys, a pairing secret or a device's token.

If your Mac is asleep or Bomcad is closed, the phone says your Mac is offline and keeps trying until it is back.

To use a relay of your own instead, deploy [the relay's source](https://github.com/derekbreden/bomcad/tree/main/relay/cloudflare) to your own Cloudflare account and enter its address in **Settings › Remote**.

## Devices

Each paired phone or tablet gets a token of its own, and your Mac keeps only a fingerprint of it, never the token itself.

- **Settings › Remote** lists every paired device, and you can rename any of them.
- Revoke one device, or all of them, from the same place. A revoked device is disconnected at once, forgets its token, and needs a new QR code to pair again.
