-- Stored per-conversation mention counter, kept by triggers alongside the
-- counters from migration 0007, so listing conversations never counts messages.
--   mention_count  unread top-level messages (and thread broadcasts) from others
--                  after last_read whose text mentions the signed-in user
--                  (<@SELF>, <@SELF|...>, <!here>, <!channel>, <!everyone>);
--                  NULL while the read marker is unknown
-- Rebuilding `messages` drops these triggers: recreate them afterwards.

ALTER TABLE conversations ADD COLUMN mention_count INTEGER;

UPDATE conversations SET
    mention_count = CASE WHEN last_read IS NULL THEN NULL ELSE (
        SELECT COUNT(*) FROM messages m
        WHERE m.conversation_id = conversations.id AND m.deleted = 0 AND m.ts > last_read
          AND (m.thread_ts IS NULL OR m.thread_ts = m.ts OR m.subtype IS 'thread_broadcast')
          AND m.user_id IS NOT (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id)
          AND (m.text IS NOT NULL AND (
              COALESCE(instr(m.text, '<@' || (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id) || '>') > 0, 0)
              OR COALESCE(instr(m.text, '<@' || (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id) || '|') > 0, 0)
              OR instr(m.text, '<!here') > 0
              OR instr(m.text, '<!channel') > 0
              OR instr(m.text, '<!everyone') > 0
          ))
    ) END;

DROP TRIGGER IF EXISTS messages_count_insert;
DROP TRIGGER IF EXISTS messages_count_delete;
DROP TRIGGER IF EXISTS messages_count_update;
DROP TRIGGER IF EXISTS conversations_unread_recount;
DROP TRIGGER IF EXISTS teams_unread_recount;

CREATE TRIGGER messages_count_insert AFTER INSERT ON messages BEGIN
    UPDATE conversations SET
        latest_ts = CASE WHEN latest_ts IS NULL OR new.ts > latest_ts THEN new.ts ELSE latest_ts END,
        message_count = message_count + (new.deleted = 0),
        unread_count = unread_count + (
            new.deleted = 0 AND last_read IS NOT NULL AND new.ts > last_read
            AND (new.thread_ts IS NULL OR new.thread_ts = new.ts OR new.subtype IS 'thread_broadcast')
            AND new.user_id IS NOT (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id)),
        mention_count = mention_count + (
            new.deleted = 0 AND last_read IS NOT NULL AND new.ts > last_read
            AND (new.thread_ts IS NULL OR new.thread_ts = new.ts OR new.subtype IS 'thread_broadcast')
            AND new.user_id IS NOT (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id)
            AND (new.text IS NOT NULL AND (
                COALESCE(instr(new.text, '<@' || (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id) || '>') > 0, 0)
                OR COALESCE(instr(new.text, '<@' || (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id) || '|') > 0, 0)
                OR instr(new.text, '<!here') > 0
                OR instr(new.text, '<!channel') > 0
                OR instr(new.text, '<!everyone') > 0
            )))
    WHERE id = new.conversation_id;
END;

CREATE TRIGGER messages_count_delete AFTER DELETE ON messages WHEN old.deleted = 0 BEGIN
    UPDATE conversations SET
        message_count = message_count - 1,
        unread_count = unread_count - (
            last_read IS NOT NULL AND old.ts > last_read
            AND (old.thread_ts IS NULL OR old.thread_ts = old.ts OR old.subtype IS 'thread_broadcast')
            AND old.user_id IS NOT (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id)),
        mention_count = mention_count - (
            last_read IS NOT NULL AND old.ts > last_read
            AND (old.thread_ts IS NULL OR old.thread_ts = old.ts OR old.subtype IS 'thread_broadcast')
            AND old.user_id IS NOT (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id)
            AND (old.text IS NOT NULL AND (
                COALESCE(instr(old.text, '<@' || (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id) || '>') > 0, 0)
                OR COALESCE(instr(old.text, '<@' || (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id) || '|') > 0, 0)
                OR instr(old.text, '<!here') > 0
                OR instr(old.text, '<!channel') > 0
                OR instr(old.text, '<!everyone') > 0
            )))
    WHERE id = old.conversation_id;
END;

-- Upserts rewrite every column; only react when a counted property changed.
CREATE TRIGGER messages_count_update
AFTER UPDATE OF conversation_id, ts, thread_ts, user_id, subtype, deleted, text ON messages
WHEN old.conversation_id IS NOT new.conversation_id OR old.ts IS NOT new.ts
  OR old.thread_ts IS NOT new.thread_ts OR old.user_id IS NOT new.user_id
  OR old.subtype IS NOT new.subtype OR old.deleted IS NOT new.deleted
  OR old.text IS NOT new.text
BEGIN
    UPDATE conversations SET
        message_count = message_count - (old.deleted = 0),
        unread_count = unread_count - (
            old.deleted = 0 AND last_read IS NOT NULL AND old.ts > last_read
            AND (old.thread_ts IS NULL OR old.thread_ts = old.ts OR old.subtype IS 'thread_broadcast')
            AND old.user_id IS NOT (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id)),
        mention_count = mention_count - (
            old.deleted = 0 AND last_read IS NOT NULL AND old.ts > last_read
            AND (old.thread_ts IS NULL OR old.thread_ts = old.ts OR old.subtype IS 'thread_broadcast')
            AND old.user_id IS NOT (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id)
            AND (old.text IS NOT NULL AND (
                COALESCE(instr(old.text, '<@' || (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id) || '>') > 0, 0)
                OR COALESCE(instr(old.text, '<@' || (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id) || '|') > 0, 0)
                OR instr(old.text, '<!here') > 0
                OR instr(old.text, '<!channel') > 0
                OR instr(old.text, '<!everyone') > 0
            )))
    WHERE id = old.conversation_id;
    UPDATE conversations SET
        latest_ts = CASE WHEN latest_ts IS NULL OR new.ts > latest_ts THEN new.ts ELSE latest_ts END,
        message_count = message_count + (new.deleted = 0),
        unread_count = unread_count + (
            new.deleted = 0 AND last_read IS NOT NULL AND new.ts > last_read
            AND (new.thread_ts IS NULL OR new.thread_ts = new.ts OR new.subtype IS 'thread_broadcast')
            AND new.user_id IS NOT (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id)),
        mention_count = mention_count + (
            new.deleted = 0 AND last_read IS NOT NULL AND new.ts > last_read
            AND (new.thread_ts IS NULL OR new.thread_ts = new.ts OR new.subtype IS 'thread_broadcast')
            AND new.user_id IS NOT (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id)
            AND (new.text IS NOT NULL AND (
                COALESCE(instr(new.text, '<@' || (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id) || '>') > 0, 0)
                OR COALESCE(instr(new.text, '<@' || (SELECT self_user_id FROM teams WHERE teams.id = conversations.team_id) || '|') > 0, 0)
                OR instr(new.text, '<!here') > 0
                OR instr(new.text, '<!channel') > 0
                OR instr(new.text, '<!everyone') > 0
            )))
    WHERE id = new.conversation_id;
END;

-- A moved read marker recounts one conversation (index range on (conversation_id, ts)).
CREATE TRIGGER conversations_unread_recount AFTER UPDATE OF last_read ON conversations
WHEN old.last_read IS NOT new.last_read
BEGIN
    UPDATE conversations SET
        unread_count = CASE WHEN new.last_read IS NULL THEN NULL ELSE (
            SELECT COUNT(*) FROM messages m
            WHERE m.conversation_id = new.id AND m.deleted = 0 AND m.ts > new.last_read
              AND (m.thread_ts IS NULL OR m.thread_ts = m.ts OR m.subtype IS 'thread_broadcast')
              AND m.user_id IS NOT (SELECT self_user_id FROM teams WHERE teams.id = new.team_id)
        ) END,
        mention_count = CASE WHEN new.last_read IS NULL THEN NULL ELSE (
            SELECT COUNT(*) FROM messages m
            WHERE m.conversation_id = new.id AND m.deleted = 0 AND m.ts > new.last_read
              AND (m.thread_ts IS NULL OR m.thread_ts = m.ts OR m.subtype IS 'thread_broadcast')
              AND m.user_id IS NOT (SELECT self_user_id FROM teams WHERE teams.id = new.team_id)
              AND (m.text IS NOT NULL AND (
                  COALESCE(instr(m.text, '<@' || (SELECT self_user_id FROM teams WHERE teams.id = new.team_id) || '>') > 0, 0)
                  OR COALESCE(instr(m.text, '<@' || (SELECT self_user_id FROM teams WHERE teams.id = new.team_id) || '|') > 0, 0)
                  OR instr(m.text, '<!here') > 0
                  OR instr(m.text, '<!channel') > 0
                  OR instr(m.text, '<!everyone') > 0
              ))
        ) END
    WHERE id = new.id;
END;

CREATE TRIGGER teams_unread_recount AFTER UPDATE OF self_user_id ON teams
WHEN old.self_user_id IS NOT new.self_user_id
BEGIN
    UPDATE conversations SET
        unread_count = CASE WHEN last_read IS NULL THEN NULL ELSE (
            SELECT COUNT(*) FROM messages m
            WHERE m.conversation_id = conversations.id AND m.deleted = 0 AND m.ts > last_read
              AND (m.thread_ts IS NULL OR m.thread_ts = m.ts OR m.subtype IS 'thread_broadcast')
              AND m.user_id IS NOT new.self_user_id
        ) END,
        mention_count = CASE WHEN last_read IS NULL THEN NULL ELSE (
            SELECT COUNT(*) FROM messages m
            WHERE m.conversation_id = conversations.id AND m.deleted = 0 AND m.ts > last_read
              AND (m.thread_ts IS NULL OR m.thread_ts = m.ts OR m.subtype IS 'thread_broadcast')
              AND m.user_id IS NOT new.self_user_id
              AND (m.text IS NOT NULL AND (
                  COALESCE(instr(m.text, '<@' || new.self_user_id || '>') > 0, 0)
                  OR COALESCE(instr(m.text, '<@' || new.self_user_id || '|') > 0, 0)
                  OR instr(m.text, '<!here') > 0
                  OR instr(m.text, '<!channel') > 0
                  OR instr(m.text, '<!everyone') > 0
              ))
        ) END
    WHERE team_id = new.id;
END;
