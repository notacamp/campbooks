## 1. Storage

- [x] 1.1 Migration `…_conversations__read_phishing_verdict.sql`: widen `decisions_source_check` with `read` (NOT VALID), and `…_validate.sql` to validate it
- [x] 1.2 `DecisionSource::Read` (`read`) in the API, `threshold` none for it; `for_message` and `get_history` show a `read` answer before the model's for the same question
- [x] 1.3 `domain::decisions::record_read_verdict`: one acted `suspicious` "yes" of source `read`, `ON CONFLICT DO NOTHING`

## 2. Scout's read

- [x] 2.1 Tests first: a read that says phishing replaces the Pay need with the warning, keeps nothing and publishes no read events; a "no" and a missing verdict change nothing; a second run asks nothing
- [x] 2.2 `prompt`: `Email` gains `address` and `reply_to`, `Input` gains `header_facts`; the `PHISHING` instruction; `phishing` in the schema and `Answer`; `VERSION`
- [x] 2.3 `load`: the sender's address, the `Reply-To` addresses and the two header facts (`Facts::hints`)
- [x] 2.4 `keep`: on a "yes", drop texts, dates, items and asks, store the verdict, work the need out again, track `phishing`
- [x] 2.5 Handbook: Scout's read can find phishing

## 3. Tracking

- [x] 3.1 Patch `0034-read-phishing-verdict.yaml`: optional `phishing` on `conversations.message_read_completed` v1; apply and generate

## 4. Client

- [x] 4.1 `needs.how.source.read` and `reasons.read.phishing` in en, pt-PT, es-ES and fr
- [x] 4.2 "How Campbooks decided": an acted answer with no threshold shows no "a suggestion"; test

## 5. Finish

- [x] 5.1 OpenAPI regenerated, client types regenerated
- [x] 5.2 Tracking plan regenerated
- [x] 5.3 sqlx offline cache refreshed
- [x] 5.4 Changelog entry file
- [ ] 5.5 Gates green (Rust, tracking, client)
