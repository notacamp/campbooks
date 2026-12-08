-- Scout's read can find phishing (campbooks-cloud#440): its "yes" is stored
-- as a `suspicious` answer of a source of its own, `read`, next to the decide
-- pass's `model` answer (the table is unique on message, question and
-- source). Widened NOT VALID, so adding it scans nothing; the next migration
-- validates it in a transaction of its own.

-- Never wait long for a lock on a busy table: fail and retry the deploy.
SET LOCAL lock_timeout = '5s';

ALTER TABLE conversations.decisions DROP CONSTRAINT decisions_source_check;
ALTER TABLE conversations.decisions ADD CONSTRAINT decisions_source_check
    CHECK (source IN ('rules', 'model', 'knn', 'cascade', 'taught', 'read')) NOT VALID;
