-- The sound of a soundboard that a member of a call plays now (ADR 0524): at most one per
-- member, replaced by the next play and removed with the membership. A sound of the person
-- has no sound identifier and no name; a sound of the server names its row.
create table call_sound_plays (
    call_id uuid not null,
    account_id uuid not null,
    play_id uuid not null unique,
    kind text not null check (kind in ('user', 'server')),
    sound_id uuid,
    emoji text check (octet_length(emoji) between 1 and 64),
    started_at timestamptz not null,
    ends_at timestamptz not null,
    primary key (call_id, account_id),
    foreign key (call_id, account_id)
        references call_members (call_id, account_id) on delete cascade,
    check ((kind = 'server') = (sound_id is not null))
);

create index call_sound_plays_ends_at on call_sound_plays (ends_at);
