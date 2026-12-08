## Context

Two model calls look at an inbound message:

1. **The decide pass** (role `decide`) answers the triage questions with calibrated confidences. Its `suspicious` "yes" acts from 0.54. A message it answered "no" at 0.51 (0.49 "yes") raises no warning, and its `money` "owed" raises a Pay need.
2. **Scout's read** (`conversations.read_message`, role `complete`) runs for a **flagged** message with an open need, or one a member opened. In one call it writes the need's summary in four languages, the need's two dates, and the message's items and asks. Its instruction already says: "When the email looks like a scam or pretends to be someone it is not, say what it claims, plainly." For the owner's email it wrote "This looks like a phishing attempt; do not use the link." as the summary of a Pay need.

Every place that treats a message as suspicious reads stored answers: `EXISTS (SELECT 1 FROM conversations.decisions d WHERE … d.question = 'suspicious' AND d.value = 'true'::jsonb)`. None of them filters on `source` or `acted`. The places:

- the need (`needs::raise_with`: an acted `suspicious` "yes" raises the `review` warning in place of any other need);
- "Worth a look" and image trust (`needs::may_be_looked_at`, `rules/images.rs`);
- taught rules (`rules/facts.rs`, `apply_changes`);
- what is reachable (`reachable.rs`);
- the dated flag and structured read (`dated.rs`, `read_structured`);
- explanations (`explanation.rs`);
- person notes and rule notices.

## Goals / Non-Goals

**Goals:**

- When Scout's read finds a message is phishing, it behaves as a suspicious message everywhere, with no new model call.
- Nothing of a scam's content (summary, dates, items, asks) is kept or published.
- The member sees why: "How Campbooks decided" names Scout's read as the source and gives its reason.

**Non-Goals:** see the proposal. In short: no new operating point for the decide model (campbooks-cloud#441), no new read triggers, no re-reading old mail, no content rules.

## Decisions

### 1. The verdict is a `suspicious` answer of a new source, `read`

The read's "yes" is stored as one row in `conversations.decisions`:

| Column | Value |
| --- | --- |
| `question` | `suspicious` |
| `value` | `true` |
| `acted` | `true` |
| `source` | `read` |
| `strategy` | `read_message` |
| `model` | the provider's model name |
| `confidence` | null |
| `reasons` | `[{"rule": "read.phishing", "evidence": <model>}]` |
| `state_version` | the read's prompt version (`prompt::VERSION`, 1) |

Insertion is `ON CONFLICT (message_id, question, source) DO NOTHING`: a replayed job adds nothing.

**Why a row and not a new code path:** every suspicious check reads these rows, so recording the verdict there makes all of them honour it with no change. `needs::answers` admits any source other than an unchecked `model` and maps an unknown source to `NeedBasis::Model` ("a model"). So the warning need's basis is `model`, which is what the client shows and what a correction records as overridden. The correction still points at the read's own decision row, so the labelled set can tell the two apart.

**Why a new source and not `model`:** `decisions` is unique on `(message_id, question, source)`. The decide pass's own `suspicious` answer is already stored under `model`. Overwriting it would lose that answer, and with it the measurement #441 needs. `knn` and `cascade` mean other things.

**Alternatives considered:**

- **A column on `message_reads`, checked by every suspicious query:** eleven queries to change, and the next one written would forget it.
- **A second decide call when the first is unsure:** a new model call, and the same weak model.

### 2. Only a "yes" is stored, and it always acts

- **A "no" is not stored.** The image-trust check counts a message as judged when a `suspicious` answer of `false` exists. A read's "no" would loosen image trust for mail the decide pass never judged. The read can add a warning, never take one away.
- **The "yes" acts with no confidence or operating point.** The answer is a yes/no from a chat model, with no calibrated probability, and there is no labelled set to put an operating point on it yet.

  The costs are uneven:
  - a wrong "yes" turns a Pay or Do need into a warning the member answers with "It's safe" (Not needed);
  - a wrong "no" is what happened here.

  The instruction asks for a "yes" only on clear signs, and says a payment request alone is not one. **Risk:** false positives on real bills. **Mitigation:** "It's safe" is one tap, and its correction is a labelled example for the eval #441 builds.
- **It is not in `Policy`:** a policy switch compares a confidence with an operating point, and this answer has neither. `DecisionView.threshold` is null for it, and the client shows an acted answer with no threshold as just its source.

### 3. A phishing read keeps nothing of the mail

When the answer says `phishing: true`, `keep` stores the read as `read` with:

- no summary texts;
- no dates;
- no items and no asks.

These would have gone to the need, the calendar and the tasks module through `message_read`. Then it stores the decision and works the need out again (as it does today), which replaces the Pay or Do need with the warning.

- **No events about the read:** `message_read` and `need_summarised` are not published, since there is nothing to announce. The need's own change events say a warning opened.
- **A read stored before items and asks existed and now read again:** the upsert keeps its earlier summary texts. `conversations.get` never shows a summary on a phishing warning ("Reading the summary").

### 4. The read gets the facts the decide pass gets

`Email` gains two things, and the input one:

- `email.address`: the sender's address (`email.from` stays their name, or the address when there is none);
- `email.reply_to`: the Reply-To addresses, at most five;
- `header_facts`, next to `email`: two booleans, `sender_failed_authentication` and `reply_to_other_domain`. They sit outside `email` because they are not part of the mail, but what Campbooks found in its headers.

The facts come from the same code that gives the decide model its hints (`campbooks_ai::decide::signals::facts::Facts::hints`), over the stored headers: `Authentication-Results`, as the receiving provider wrote it, and `Reply-To`.

- They are facts about headers, never about what the email says, and code decides nothing from them: the model weighs them (ADR 0018).
- `from` stays the display name (or the address when there is none), because the summary names the sender by it.

### 5. The instruction and the schema

A `PHISHING` paragraph is added to the fixed instruction. Answer `true` only when the email is phishing, a scam or an impersonation. Signs, read together and never one alone:

- it claims to be a known company or service but the sender's address, or where replies go, is not that company's;
- it asks for a password, a card, a code, a payment or a sign-in through a link (a shortened or unrelated link especially);
- it threatens a loss to hurry the recipient;
- the facts say the sender's domain failed authentication, or replies go to another domain.

Answer `false` for a genuine bill, receipt or notice, even one that asks for a payment.

The schema gains `phishing` (`boolean`, required). An answer from a model that leaves it out parses as "no verdict" (`Option<bool>`, default `None`) and changes nothing.

The prompt has no version constant today. `prompt::VERSION = 1` is added and stored as the verdict's `state_version`, so a later wording change can be told apart.

### 6. Where things are owned

- **Data:** everything stays in schema `conversations`:
  - `decisions` gets the new source value (migration `…_conversations__read_phishing_verdict.sql` widens `decisions_source_check` NOT VALID; `…_validate.sql` validates it in its own transaction, as `…160000/…160001` did);
  - no new table and no new column.
- **Events:** none added, none consumed. `conversations.message_read` and `conversations.need_summarised` are not published for a phishing read. Need change events are published by `needs::refresh` as today. Job payloads stay ids only. Logs carry the feature name and "phishing" as a fixed word only.
- **Endpoints:** no new endpoint. `conversations.get` (scope `conversations:read`) and `conversations.get_history` (scope `conversations:read`) return `source: "read"` for the verdict. `DecisionSource` gains `read` in the OpenAPI document, so client types regenerate.

### 7. AI role, fallback and undo

- **Role:** `complete`, through `campbooks-ai`, as today.
- **Without it** (role not configured, or not allowed to receive mail): there is no read and no verdict, and the decide pass alone decides, as today.
- **Undo:** the warning's Not needed ("It's safe") clears it and files a correction, as for any warning. Report as phishing moves it to Spam.

### 8. Tracked events and Coverage

- `conversations.message_read_completed` v1 gains an optional `phishing` (`bool`, `operational`): whether Scout's read found the message to be phishing. It is absent for a structured read.
- Adding an optional property breaks no field, so the version stays 1.
- Patch `tracking/patches/0034-read-phishing-verdict.yaml` (plan version 34).
- No new operation, job, schedule or handler, so no new Coverage row.

## Risks / Trade-offs

- **False positives on genuine bills:** see decision 2. Measured later by #441 from corrections.
- **Mail read before this change keeps its Pay need:** it is not re-read (cost, and the read is stored once by design). The owner can report the one known message as phishing.
- **The read runs only for flagged messages:** a Pay need from `money: owed` alone, with no `asks_action`, `has_deadline` or `has_dated_thing` "yes", gets no read and so no verdict. Recorded in `openspec/decisions-needed.md` with a recommendation.
- **A model that answers the old schema** (no `phishing`) gives no verdict. That is safe, and the read is otherwise unchanged.
