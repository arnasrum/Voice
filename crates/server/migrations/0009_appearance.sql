ALTER TABLE memberships
    ADD COLUMN thumbnail bytea,
    ADD COLUMN thumbnail_hash text
        CHECK (thumbnail_hash IS NULL OR octet_length(thumbnail_hash) = 64),
    ADD CHECK ((thumbnail IS NULL) = (thumbnail_hash IS NULL));

CREATE TABLE server_appearance (
    id boolean PRIMARY KEY DEFAULT true CHECK (id),
    icon bytea,
    icon_hash text CHECK (icon_hash IS NULL OR octet_length(icon_hash) = 64),
    theme_accent text,
    theme_background text,
    theme_surface text,
    theme_text text,
    CHECK ((icon IS NULL) = (icon_hash IS NULL)),
    CHECK (
        (theme_accent IS NULL AND theme_background IS NULL
         AND theme_surface IS NULL AND theme_text IS NULL)
        OR (theme_accent IS NOT NULL AND theme_background IS NOT NULL
            AND theme_surface IS NOT NULL AND theme_text IS NOT NULL)
    )
);

INSERT INTO server_appearance (id) VALUES (true);
