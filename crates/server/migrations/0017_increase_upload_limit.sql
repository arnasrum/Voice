ALTER TABLE server_appearance
    DROP CONSTRAINT server_appearance_upload_max_bytes_check,
    ADD CONSTRAINT server_appearance_upload_max_bytes_check
        CHECK (upload_max_bytes IS NULL OR upload_max_bytes BETWEEN 1024 AND 268435456);
