## Why

A member got a phishing email ("your subscription payment failed, update
your card") and could not see who sent it. The reader shows a message's
sender by display name only ("Billing Department"); the address appears
only when the name is empty, and the Reply-To never does. That email was
sent through an invoicing platform, so its From address was the platform's
own; what gave it away was a Reply-To on an unrelated personal domain, which
the member had no way to see.

Tracking issue: https://github.com/notacamp/campbooks-cloud/issues/439.
Prototype approved by the owner on 2026-12-08:
https://claude.ai/artifact/GrnsSVavsKDHMm9dnNwPea

## What Changes

- **Reader, open message**: the sender's address follows the display name in
  the header, in the tertiary tone. With no display name (or a name equal to
  the address) the address shows once, as today.
- **Reader, open message**: when the message's Reply-To is on another domain
  than the sender's (neither domain is the other or a subdomain of it), a
  line under the recipients says "Replies go to <address>", with the reply
  icon, in a neutral tone.
- **Design system (`lib/ui`)**: `MessageCard` takes the sender's `address`
  and a `replies` line, with stories and tests for both.
- One new string, `reader.repliesGo`, in en, pt-PT, es-ES and fr.

## Non-goals

- No server or API change: `MessageView` already carries `from.address` and
  `reply_to`.
- Not a warning. A Reply-To elsewhere is common in honest mail (an invoicing
  service sending for a supplier, a helpdesk), so the line states a fact;
  deciding whether mail is phishing stays the model's job
  (campbooks-cloud#440, #441).
- Folded messages, list rows, the note, and messages the inbox sent
  ("You → …") are unchanged. Recipients stay by name.
