-- Validate the check `…090000_conversations__read_phishing_verdict` widened
-- NOT VALID (campbooks-cloud#440). A migration of its own, so it runs in a
-- transaction of its own: VALIDATE CONSTRAINT takes only SHARE UPDATE
-- EXCLUSIVE, so reads and writes go on while it scans the rows.

-- Never wait long for a lock on a busy table: fail and retry the deploy.
SET LOCAL lock_timeout = '5s';

ALTER TABLE conversations.decisions VALIDATE CONSTRAINT decisions_source_check;
