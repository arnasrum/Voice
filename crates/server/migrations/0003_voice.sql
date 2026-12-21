ALTER TABLE channels ADD COLUMN archive_revision bigint NOT NULL DEFAULT 0;

CREATE FUNCTION advance_voice_archive_revision() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.archive_revision := OLD.archive_revision + 1;
    RETURN NEW;
END;
$$;

CREATE TRIGGER voice_channel_archived
    BEFORE UPDATE OF archived ON channels
    FOR EACH ROW
    WHEN (OLD.kind = 'voice' AND NOT OLD.archived AND NEW.archived)
    EXECUTE FUNCTION advance_voice_archive_revision();
