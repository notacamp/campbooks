-- Mail read from a mailbox's whole history (campbooks-cloud#433): a message
-- that arrived with the history import is stored, threaded and searchable,
-- but never analysed, extracted from, put on Home or raised as a need. Every
-- background pass that would spend a model call or raise attention skips a
-- historical message.
SET LOCAL lock_timeout = '10s';

ALTER TABLE conversations.messages
    ADD COLUMN IF NOT EXISTS historical boolean NOT NULL DEFAULT false;
