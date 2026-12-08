## Why

The owner received a phishing email (campbooks-cloud#440): "your subscription payment failed, update your card". It was sent through an invoicing platform, so its From address was the platform's own and authenticated. Its Reply-To was on an unrelated personal domain, and the card-update link went through a URL shortener.

Campbooks did not flag it and raised a **Pay** need on it:

- **The decide model** answered `suspicious` "no" at 0.51, a coin flip. The bar is 0.54, so neither answer acted and no warning was shown.
- **The money answer** was `owed` at 0.89, which raised "Is it paid?".
- **Scout's read** (`conversations.read_message`, the `complete` role) wrote the Pay need's summary: "This looks like a phishing attempt; do not use the link." It saw what the decide model missed, but in prose, and nothing acts on prose.

## What Changes

- **Scout's read answers a phishing question.** The one `complete` call already reads the message. It now also answers `phishing` (yes or no) in its strict JSON schema, under an instruction that says what counts. No new model call.
- **It reads the sender's address, where replies go, and two header facts.** The read was shown only the sender's display name. Now it gets:
  - the sender's address;
  - the `Reply-To` addresses;
  - whether the receiving provider says the sender's domain failed authentication;
  - whether `Reply-To` is on another domain.

  The decide model gets the same facts as hints. Facts stay hints: code decides nothing from them (ADR 0018).
- **A "yes" acts like an accepted `suspicious` answer.** It is stored as a `suspicious` answer of `true` from a new source, `read`, which acts. Every place that honours a suspicious message picks it up, because they all read stored `suspicious` answers:
  - the phishing warning (a `review` need) replaces the Pay or Do need;
  - links lead nowhere and remote images stay held;
  - rules cannot hide it;
  - it is never explained or read again.
- **Nothing of the scam is kept.** A read that says phishing keeps no summary, no dates, no items and no asks. So no task or calendar entry comes from the scam, and no `message_read` or `need_summarised` event is published.
- **A "no" changes nothing** and is not stored. The read can only add a warning, never clear one.
- **"How Campbooks decided" names the source:** the answer reads "Scout's read" with the reason "Scout read the email and found it looks like phishing", in all four locales.
- **Tracking:** `conversations.message_read_completed` gets an optional `phishing` flag.

## Capabilities

- `conversations`:
  - modified: "Scout's read of a message";
  - new: "Scout's read can find phishing".
- `inbox-ui`: modified "Suggestions shown as suggestions" (the read as a source, and an acted answer with no threshold).

## Impact

- **Server:** `conversations` only.
  - The read job's prompt, schema and load now include the sender's address, the Reply-To addresses and the two header facts.
  - The verdict is stored in `conversations.decisions` (migration widening `decisions_source_check` with `read`, plus its validation).
  - `DecisionSource` gains `read` in the OpenAPI document.
- **Tracking:** patch 0034, an optional bool property on an existing event version (no new event, operation or job, so no new Coverage rows).
- **Client:** two strings in en, pt-PT, es-ES and fr, and "How Campbooks decided" no longer calls an acted answer with no threshold "a suggestion".
- **AI cost:** none added. The same one call per message, with a few more output tokens.

## Non-goals

- **Changing the decide model's `suspicious` operating point,** or turning an unsure `suspicious` answer into a question. That is campbooks-cloud#441, to be measured on the owner's labelled mail.
- **Reading messages the read does not read today.** The read still runs only for flagged messages with a need, or opened by a member (see "Messages flagged for a read"); a Pay need on an unflagged message gets no verdict (decisions-needed).
- **Reading again mail already read before this change.**
- **Deterministic phishing rules** of any kind: URL shorteners, brand names, look-alike lists (ADR 0018).
- **Showing the sender's address or Reply-To in the reader.** That is campbooks-cloud#439.
