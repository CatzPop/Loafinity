-- Version 1. Once a version is in use its script never changes: a change is a new step in `open.rs`.
-- Ids are 16 bytes; times are milliseconds since 1970; types of `loaf-core` are kept as JSON.

CREATE TABLE about (key TEXT PRIMARY KEY, value) WITHOUT ROWID;
CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;

CREATE TABLE agents (id TEXT PRIMARY KEY, setup TEXT NOT NULL, tested INTEGER NOT NULL DEFAULT 0, abilities TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE limits (agent TEXT NOT NULL, win TEXT NOT NULL, used_percent REAL NOT NULL, resets_at INTEGER, seen_at INTEGER NOT NULL, PRIMARY KEY (agent, win)) WITHOUT ROWID;

-- `folder_key`: the folder as Windows compares it, so C:\Work and c:/work/ are one project.
CREATE TABLE projects (id BLOB PRIMARY KEY, name TEXT NOT NULL, folder TEXT NOT NULL, folder_key TEXT NOT NULL UNIQUE, trusted INTEGER NOT NULL DEFAULT 0);
CREATE TABLE areas (id BLOB PRIMARY KEY, project BLOB NOT NULL REFERENCES projects, parent BLOB REFERENCES areas, name TEXT NOT NULL);
CREATE INDEX areas_parent ON areas (parent);

-- `line`: what follows from the chat's events, kept so that lists don't have to read them. Can always be made again.
CREATE TABLE chats (
    id BLOB PRIMARY KEY, project BLOB NOT NULL REFERENCES projects, area BLOB REFERENCES areas, agent TEXT NOT NULL,
    made INTEGER NOT NULL, changed INTEGER NOT NULL, last_seq INTEGER NOT NULL DEFAULT 0, costs_extra INTEGER NOT NULL DEFAULT 0, line TEXT NOT NULL
);
CREATE INDEX chats_area ON chats (area);

-- `read_pos`: everything in the keeper's log up to here is saved.
CREATE TABLE runs (
    id BLOB PRIMARY KEY, chat BLOB NOT NULL REFERENCES chats ON DELETE CASCADE, spec TEXT NOT NULL, log TEXT NOT NULL, pipe TEXT NOT NULL,
    started INTEGER NOT NULL, read_pos INTEGER NOT NULL DEFAULT 0, ended INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX runs_chat ON runs (chat);

-- AUTOINCREMENT: a position is never given out twice, also not after a chat was deleted.
-- `body` is NULL when it is big; then it is in `big`, compressed.
-- The last line is the second guard against saving a record twice; the first is `runs.read_pos`.
CREATE TABLE events (
    pos INTEGER PRIMARY KEY AUTOINCREMENT, chat BLOB NOT NULL REFERENCES chats ON DELETE CASCADE, seq INTEGER NOT NULL, at INTEGER NOT NULL,
    run BLOB, record INTEGER, part INTEGER, body TEXT,
    UNIQUE (chat, seq), UNIQUE (run, record, part)
);
CREATE TABLE big (pos INTEGER PRIMARY KEY REFERENCES events ON DELETE CASCADE, data BLOB NOT NULL);

CREATE TABLE messages (id BLOB PRIMARY KEY, chat BLOB NOT NULL REFERENCES chats ON DELETE CASCADE, pos INTEGER NOT NULL, state TEXT NOT NULL, send_when TEXT NOT NULL);
CREATE INDEX messages_chat ON messages (chat);
CREATE INDEX messages_state ON messages (state);

CREATE TABLE asks (chat BLOB NOT NULL REFERENCES chats ON DELETE CASCADE, id TEXT NOT NULL, state TEXT NOT NULL, ask TEXT NOT NULL, answer TEXT, PRIMARY KEY (chat, id)) WITHOUT ROWID;
CREATE INDEX asks_given ON asks (chat) WHERE state = 'given';

-- Stays when its chat is deleted: what was used was used.
CREATE TABLE tokens (
    pos INTEGER PRIMARY KEY, chat BLOB REFERENCES chats ON DELETE SET NULL, project BLOB, agent TEXT NOT NULL, at INTEGER NOT NULL, model TEXT,
    input INTEGER, output INTEGER, cache_read INTEGER, cache_write INTEGER, thinking INTEGER
);
CREATE INDEX tokens_chat ON tokens (chat);

CREATE TABLE images (name TEXT PRIMARY KEY, mime TEXT NOT NULL, at INTEGER NOT NULL, data BLOB NOT NULL);
CREATE TABLE image_uses (image TEXT NOT NULL REFERENCES images ON DELETE CASCADE, chat BLOB NOT NULL REFERENCES chats ON DELETE CASCADE, PRIMARY KEY (image, chat)) WITHOUT ROWID;
CREATE INDEX image_uses_chat ON image_uses (chat);

CREATE TABLE commands (id BLOB PRIMARY KEY, at INTEGER NOT NULL, answer TEXT NOT NULL) WITHOUT ROWID;

-- The text index: words only, the text itself is in the event with this position. `chat` holds the chat's id as one word, so a search
-- in one chat is as quick as one over all. `prefix`: finds words by their first two letters without going through all that begin so.
CREATE VIRTUAL TABLE words USING fts5 (chat, said, content = '', contentless_delete = 1, prefix = '2', tokenize = 'unicode61 remove_diacritics 2');
