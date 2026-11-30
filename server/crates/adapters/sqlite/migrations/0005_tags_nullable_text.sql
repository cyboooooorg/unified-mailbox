-- Default tags may have no name or description: the client shows a
-- localized text then. The table is empty in every database and no
-- foreign key points to it, so it is rebuilt.
DROP TABLE tags;

CREATE TABLE tags (
    -- Stable key derived once from the name (domain `TagKey`).
    key TEXT NOT NULL PRIMARY KEY,
    -- Display order, one distinct value per tag.
    position INTEGER NOT NULL UNIQUE,
    -- NULL for a default tag the user has not renamed.
    name TEXT,
    -- The name lowercased by the code, accents kept: the uniqueness rule.
    -- SQLite's lower() and NOCASE fold ASCII only. NULL exactly when name is.
    name_folded TEXT UNIQUE,
    description TEXT,
    color TEXT NOT NULL
        CHECK (color GLOB '#[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]'),
    created_at TEXT NOT NULL,
    CHECK ((name IS NULL) = (name_folded IS NULL))
);
