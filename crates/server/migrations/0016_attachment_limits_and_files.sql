ALTER TABLE attachments
    DROP CONSTRAINT attachments_kind_check,
    ADD CONSTRAINT attachments_kind_check
        CHECK (kind IN ('image', 'audio', 'video', 'file'));

ALTER TABLE server_appearance
    ADD COLUMN upload_max_bytes bigint
        CHECK (upload_max_bytes IS NULL OR upload_max_bytes BETWEEN 1024 AND 67108864),
    ADD COLUMN storage_max_bytes bigint
        CHECK (storage_max_bytes IS NULL OR storage_max_bytes BETWEEN 0 AND 1099511627776),
    ADD CONSTRAINT server_appearance_attachment_limits_paired
        CHECK ((upload_max_bytes IS NULL) = (storage_max_bytes IS NULL));
