-- The soundboard of the server (ADR 0524). The file of a sound is the directory named by `id`
-- in the attachments root. A removed sound keeps its row until its directory is deleted,
-- which waits while a backup runs.
create table server_sounds (
    id uuid primary key,
    name text not null check (char_length(name) between 1 and 32),
    emoji text check (octet_length(emoji) between 1 and 64),
    duration_ms integer not null check (duration_ms between 1 and 10000),
    size integer not null check (size between 46 and 960044),
    sha256 text not null check (sha256 ~ '^[0-9a-f]{64}$'),
    added_by uuid not null references accounts (id),
    added_at timestamptz not null,
    changed_at timestamptz not null,
    removed_at timestamptz
);

create unique index server_sounds_name on server_sounds (lower(name)) where removed_at is null;
