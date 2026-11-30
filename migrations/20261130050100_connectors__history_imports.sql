-- A mailbox reads its whole history (campbooks-cloud#433): one row per mail
-- stream says where the import of the mail older than the stream's live
-- window is. `position` is adapter-specific and opaque elsewhere; `edge` is
-- where the live window starts (mail received before it is the history).
SET LOCAL lock_timeout = '10s';

CREATE TABLE IF NOT EXISTS connectors.history_imports (
    stream_id uuid PRIMARY KEY REFERENCES connectors.streams (id) ON DELETE CASCADE,
    workspace_id uuid NOT NULL,
    state text NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending', 'running', 'paused', 'done')),
    -- Why a paused import waits (`low_disk`).
    paused_reason text,
    position jsonb NOT NULL DEFAULT '{}',
    edge timestamptz NOT NULL,
    messages_read bigint NOT NULL DEFAULT 0,
    -- The received time of the oldest message read so far.
    oldest_at timestamptz,
    -- Consecutive runs that ended in trouble (the backoff's count).
    failures integer NOT NULL DEFAULT 0,
    due_at timestamptz NOT NULL DEFAULT now(),
    started_at timestamptz,
    finished_at timestamptz,
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS history_imports_due_idx
    ON connectors.history_imports (due_at) WHERE state <> 'done';

ALTER TABLE connectors.history_imports ENABLE ROW LEVEL SECURITY;
ALTER TABLE connectors.history_imports FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS workspace_isolation ON connectors.history_imports;
CREATE POLICY workspace_isolation ON connectors.history_imports USING
    (workspace_id = nullif(current_setting('campbooks.workspace_id', true), '')::uuid);

-- The dispatcher reads and leases what is due across workspaces (ids and
-- times only), as it does the stream schedule.
DROP POLICY IF EXISTS maintenance_reads_history ON connectors.history_imports;
CREATE POLICY maintenance_reads_history ON connectors.history_imports
    FOR SELECT
    USING (current_setting('campbooks.maintenance_scope', true) = 'on');
DROP POLICY IF EXISTS maintenance_leases_history ON connectors.history_imports;
CREATE POLICY maintenance_leases_history ON connectors.history_imports
    FOR UPDATE
    USING (current_setting('campbooks.maintenance_scope', true) = 'on')
    WITH CHECK (current_setting('campbooks.maintenance_scope', true) = 'on');

GRANT SELECT, INSERT, UPDATE, DELETE ON connectors.history_imports TO campbooks_app;

-- Every mail stream has one, from the day it exists.
CREATE OR REPLACE FUNCTION connectors.streams_start_history() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.capability = 'messages' THEN
        INSERT INTO connectors.history_imports (stream_id, workspace_id, edge)
        VALUES (NEW.id, NEW.workspace_id, NEW.created_at)
        ON CONFLICT (stream_id) DO NOTHING;
    END IF;
    RETURN NEW;
END $$;

DROP TRIGGER IF EXISTS streams_start_history ON connectors.streams;
CREATE TRIGGER streams_start_history AFTER INSERT ON connectors.streams
    FOR EACH ROW EXECUTE FUNCTION connectors.streams_start_history();

-- The mailboxes connected before: the rest of their history is read once.
INSERT INTO connectors.history_imports (stream_id, workspace_id, edge, due_at)
SELECT s.id, s.workspace_id, s.created_at, now() + random() * interval '30 minutes'
  FROM connectors.streams s
 WHERE s.capability = 'messages'
ON CONFLICT (stream_id) DO NOTHING;
