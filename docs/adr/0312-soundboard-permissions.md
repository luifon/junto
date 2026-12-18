# 0312. Soundboard permissions

## Status

Accepted

## Context

The soundboard of a server (ADR 0524) has two kinds of users: the members who play its sounds in a call, and the members who choose which sounds it holds. A server that is upgraded must not open the soundboard to anybody who did not have it before, and the six server permissions of event revision 26 must keep their bits.

## Decision

- Two server permissions in `junto-authz`: `use_soundboard` (bit 6) and `manage_soundboard` (bit 7). The test `stored_bits_are_stable` pins both bits and names with the six earlier ones.
- `use_soundboard` reads the list of sounds and downloads their files, and plays any sound in a call that its holder is in, when the play route finds the holder's device in that call and the microphone allowed to it there (ADR 0524), on a second audio track of the source `unknown`. The join token does not carry `unknown`: the room check adds it for a holder whose publishing list holds the microphone (`plays::add_soundboard` in `calls::admission`, ADR 0524). `manage_soundboard` adds, renames, changes the emoji of and removes sounds, and also reads the list and downloads the files, so that a manager sees what is changed; it does not play.
- `authorize` decides the reading with `Request::ReadSoundboard`, which a holder of either permission passes (`Check::Either`); the changes are `Request::Server(ManageSoundboard)`. `administrator` passes both, as it passes every server permission.
- Migration 0067 widens the checks of `server_roles.permissions`, `server_person_overrides.allow` and `server_person_overrides.deny` from 0..63 to 0..255. It is forward only and gives no role the two permissions; a new server gives them to no role either. On an upgraded server the soundboard is closed to every member who is not an administrator until an administrator gives one of the permissions to a role or to a person by an allow rule.
- A member without either permission gets `forbidden` from the list and the download, and receives none of the soundboard events, whose audience is the holders of `use_soundboard` (ADR 0524).
- The workspace permissions are unchanged.
- Both permissions have event revision 27: a reader of an earlier revision does not receive their names, and its whole-list writes keep them as they are stored (ADR 0216).

## Consequences

- An administrator gives the soundboard to a role, or to one person by an allow or a deny rule, like any other server permission.
- A manager who should not play sounds does not hold `use_soundboard`; a player who should not change the board does not hold `manage_soundboard`.
- Tests: `the_soundboard_is_read_with_either_permission_and_changed_with_manage` (`junto-authz`), `stored_bits_are_stable`, and the API tests of `soundboard::` for a member with either permission, with none, and an administrator.
