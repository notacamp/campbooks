-- Drafts an AI agent wrote through the MCP server (campbooks-cloud#426):
-- the only drafts an agent may discard, so it can take back its own and
-- never the member's. The member's own edit of the draft makes it theirs
-- (false again). Catalog-only: a constant default.
SET LOCAL lock_timeout = '10s';
ALTER TABLE conversations.drafts
    ADD COLUMN IF NOT EXISTS made_by_agent boolean NOT NULL DEFAULT false;
