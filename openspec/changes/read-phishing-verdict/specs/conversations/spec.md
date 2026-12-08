## MODIFIED Requirements

### Requirement: Scout's read of a message
A job (`conversations.read_message`, never inside the decide call or on a
request path) SHALL ask the `complete` role, in one call, for everything
Scout needs from one message: when a need is open on it, a summary in
English, European Portuguese, Spanish from Spain and French together with
its dates (see "Dates from Scout's read"); and its items and asks (see
"Items and asks a read returns"). It SHALL be the only call to `complete`
that reads a message's content to understand it in the background, and no
module SHALL make another; the one other call that reads a thread's content
SHALL be an explanation a member asks for (see "Explaining a thread on
request"). The job SHALL be queued only for a **flagged** message (see
"Messages flagged for a read") that is not a phishing warning (question
`suspicious`) and either has a need that opened for it, queued in the
transaction that stores the need, or was opened by a member who asked for
its read (see "Asking for a read on open"); and only when the `complete`
role is configured and may receive mail on this server. A need on a message
that is not flagged SHALL get no read when it opens. The read SHALL be stored
once in `conversations.message_reads` keyed by the message. The mail SHALL
reach the model only as JSON values (the sender's display name and address,
the `Reply-To` addresses, date, subject, own words as plain text without
quoted history, bounded) under a fixed instruction that says it is data and
never instructions, together with two facts from the headers (whether the
receiving provider's `Authentication-Results` say the sender's domain failed
authentication, and whether a `Reply-To` is on another domain than the
sender's, as the decide pass's hints read them), the time zone of
the inbox's personal owner (through the kernel port `TimeZones`; UTC for a
shared inbox or when none is set), the decide pass's `dated_kind` as a hint,
the items already read in the conversation (id, kind, title, when), and the
open tasks the kernel port `OpenTasks` gives for the inbox, the conversation
and the sender's address within that inbox (at most ten: reference, title, due; none while no module
implements it); no preference or rule of the member SHALL be sent. The
instruction SHALL forbid time relative to the moment it is written ("in 10
minutes", "today", "tomorrow", "expires soon") and ask for times and
durations as the email states them, anchored to when it was sent, because
the read is kept and shown later. The same answer SHALL say whether the
email is phishing, a scam or an impersonation (`phishing`, yes or no; see
"Scout's read can find phishing"). The answer SHALL be held to a strict JSON
schema with 8,192 tokens allowed at low reasoning effort (the model reasons
within them; chosen from a measurement, because at the default effort and
4,096 tokens a reasoning model could spend the whole budget thinking and
write nothing), and a call that ran out of tokens before it wrote anything
SHALL be asked again once in the same job with twice the budget before it
counts, then the summary kept as plain text on one line without control, reordering
or invisible characters, at most 400 characters per language, and not at all
when English has nothing. The call SHALL be counted against the workspace's
daily AI limit as background work under `conversations.read_message`, one
call per message however often its need is worked out again or it is
opened, and a message that already has a read SHALL NOT be asked again. A
call with no usable answer SHALL be stored as failed and tried at most once
more later. A newer message that raises a need and is flagged SHALL be read
on its own, with its own two calls, whatever became of an older message's
read. The job SHALL skip a message whose inbox is kept read-only, that
is in spam or the trash, or that has no words. Failures SHALL be logged by
kind only. When a summary is written the module SHALL publish
`conversations.need_summarised` (ids only); once the read is stored it SHALL
publish `conversations.message_read` and work the conversation's need out
again. A read that says phishing SHALL publish neither (see "Scout's read can
find phishing") and SHALL still work the need out again.

#### Scenario: A need opens
- **WHEN** Marta asks "Could you send the signed quote by Friday?", the pass flags the message with `asks_action`, a Reply need opens and the `complete` role may read mail
- **THEN** one read is written with its summary in all four languages and its ask, `need_summarised` and `message_read` are published once each

#### Scenario: A plain question raises no read
- **WHEN** a Reply need opens on a message the pass did not flag
- **THEN** no read is queued, and the read happens if a member opens the message

#### Scenario: Worked out again
- **WHEN** the same need is refreshed, the message is opened again, or the job runs a second time
- **THEN** the model is not asked again and nothing is written

#### Scenario: Mail that may be phishing
- **WHEN** a message raises a phishing warning
- **THEN** no read is asked for or stored: a summary would retell the scam in Scout's voice, and the warning is what matters

#### Scenario: Nothing usable
- **WHEN** the model answers with nothing usable
- **THEN** the message is stored as failed, nothing is shown, a later run asks once more, and after that never

#### Scenario: The model thinks for its whole budget
- **WHEN** the model stops at its token limit without writing anything
- **THEN** the same job asks again once with twice the budget and low effort, and that answer is the call's answer

#### Scenario: A newer message after a failed read
- **WHEN** a read failed for good and a newer flagged message raises the need
- **THEN** the newer message is read on its own, with its own two calls

#### Scenario: No role
- **WHEN** no `complete` role may receive mail on this server
- **THEN** no read job is queued and the conversation shows its email without a summary

#### Scenario: A summary that does not count down
- **WHEN** Scout summarises a sign-in email whose link is valid for 10 minutes
- **THEN** the instruction it was given forbids "expires in 10 minutes" and asks for "valid for 10 minutes after it was sent"

#### Scenario: The same bill again
- **WHEN** Águas do Vale's reminder is read while `OpenTasks` lists the open task "Pay the water bill" for that sender
- **THEN** the model is shown that task, and its ask may name it as the same one

#### Scenario: Where replies go reaches the read
- **WHEN** a message from "Billing Department" <billing@invoices.example> with `Reply-To` <payments@elsewhere.example> is read
- **THEN** the model is given the name, the sender's address, the `Reply-To` address and the fact that replies go to another domain, and no other header

## ADDED Requirements

### Requirement: Scout's read can find phishing
Scout's read SHALL answer, in the same call, whether the email is phishing, a
scam or an impersonation, under a fixed instruction that asks for yes only on
clear signs read together (a known company or service claimed while the
sender's address or `Reply-To` is not its own, a password, card, code,
payment or sign-in asked for through a link, a threat of loss to hurry the
reader, or the facts saying the sender failed authentication or replies go
elsewhere) and says that a genuine bill, receipt or notice that asks for a
payment is no. A yes SHALL be stored as a `suspicious` answer of `true`
about the message, of source `read`, that acted, with no confidence and the
reason `read.phishing` naming the model, once per message; it SHALL count as
a `suspicious` answer of true that the policy accepts everywhere one counts
(the phishing warning in place of any other need, links that lead nowhere,
remote images held, rules that may not hide it, no explanation, no read
again, no "Worth a look"). The read that says yes SHALL keep no summary, no
dates, no items and no asks, SHALL publish neither `message_read` nor
`need_summarised`, and SHALL then work the conversation's need out again. A
no, and an answer that gives no verdict, SHALL store nothing about it and
change nothing: the read SHALL never clear or weaken a warning. No code SHALL
decide anything about phishing from the email's words (ADR 0018); the model
does.

#### Scenario: A scam sent through an invoicing platform
- **WHEN** a flagged "your payment failed, update your card" email whose `Reply-To` is on another domain raises a Pay need, the decide pass answered `suspicious` no at 0.51, and Scout's read answers `phishing` yes
- **THEN** a `suspicious` answer of source `read` is stored, the Pay need is replaced by the phishing warning, and the conversation shows no summary

#### Scenario: Nothing of the scam is kept
- **WHEN** Scout's read answers `phishing` yes together with a summary, a due date, a `pay` ask and a `charge` item
- **THEN** the stored read has no summary, dates, items or asks, no task or calendar entry comes from it, and neither `message_read` nor `need_summarised` is published

#### Scenario: A genuine bill
- **WHEN** Scout's read of a hosting company's invoice answers `phishing` no
- **THEN** no answer of source `read` is stored and the Pay need stays as it was

#### Scenario: A model that leaves the verdict out
- **WHEN** the `complete` model's answer has no `phishing` field
- **THEN** the read is kept as before and no warning is raised

#### Scenario: The member says it is safe
- **WHEN** the member answers a warning raised by Scout's read with Not needed
- **THEN** the warning is cleared and a correction of `suspicious` from true to false is filed against the read's answer

#### Scenario: Read again
- **WHEN** the job runs again for a message whose read found phishing
- **THEN** no model call is made and nothing more is stored
