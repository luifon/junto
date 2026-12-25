# 0216. Permission names by the revision of the reader

## Status

Accepted

## Context

The server permissions are a closed enum in every released protocol: a client of 0.4.0 or earlier that reads a permission name it does not know fails the whole answer or event. The client core reports an answer that does not parse as an invalid response, and an event that does not parse makes the stream reload the snapshot, so one unknown name in a role, in the own account of the snapshot or in a rule of a person would stop such a client. The two permissions of ADR 0312 are the first ones added since release 0.1.0.

A client states its event revision in `Junto-Event-Revision` on every request since revision 9, and the server already rewrites answers for an older reader by it (ADR 0206, message documents). The rule for older clients is therefore the revision of the reader, and no reader receives a permission name that is newer than its revision.

## Decision

- Each permission has the event revision that added it, as a part of `permission_set!` for both permission sets (`revision`, `known_at`). Every permission of release 0.4.0 has 0; `use_soundboard` and `manage_soundboard` have 27, and the workspace permission `play_sounds` has 30.
- The revision of the reader:
  - REST: the header `Junto-Event-Revision` of the request; absent is 0.
  - Event stream: the same header on the request that opens the stream. The client core of this release sends it there (`upgrade_request`); a released client does not, so its stream has revision 0.
  - The server keeps the revision of a request in a task-local value (`permission_names`), which the whole-list writes read. The stream connection keeps the revision of its reader as a field and writes every frame with it, because a task that the connection spawns, such as a read of the database, does not inherit a task-local value; the stream depends on no task-local value for it.
  - `junto-setup` states the event revision of its build on every request, as the client core does, so that its export holds every permission of that revision and its apply writes them.
  - The API document declares `Junto-Event-Revision` as an optional header parameter of every operation: the event stream route states it, and the document copies it to every other route, which reads it through the middleware.
- What the server sends: for a reader below the revision of a permission, the server leaves the name of that permission out of every list of permissions, at the two exits: the JSON answer of a request (the middleware of the message format, which already parses the answers of an older reader), and the text of a message of the stream connection. The projection removes the newer names from the arrays of the fields `permissions`, `allow`, `deny` and `server_permissions`; it works by the name, so no workspace permission has the name of a server permission, which a test checks. The stored data and the event log hold every permission.
- The lists that a reader receives: `ServerRole.permissions` in the answers of the role routes and in `server_role_created` and `server_role_updated`; `OwnAccount.server_permissions` in the account and the snapshot; `ServerPersonPermissions` and `server_person_permissions_set`; the audit entries of a server role and of the server permissions of a person; the server roles of the structure document. A test reads the API documents in `docs/api/` and fails when a field that holds a list of server permissions is not one of the fields that the tests read or write.
- Writes of a whole list (`CreateServerRole.permissions`, `UpdateServerRole.permissions`, `SetServerPersonPermissions.allow` and `deny`, `CreateWorkspaceRole.permissions`, `UpdateWorkspaceRole.permissions`, `SetChannelOverride.allow` and `deny` for the rules of channels and categories, and the same changes of the structure route): a permission that the writer's revision does not know keeps its stored value (`written_at`); a new role gets none of them. The routes that change one permission need nothing: an older client names only the permissions that it knows.
- The client stays strict: it has no variant for an unknown name and no second field. A client of this release states the revision of its build, 30 (`junto_protocol::events::EVENT_REVISION`, on every request and stream), and knows every name. An older server refuses a name that it does not know.
- Every list of workspace permissions of the API is a field of one of the names above, which a test over `docs/api/` checks. A rule that holds only a newer permission reaches an older reader with two empty sets, and stays when that reader writes two empty sets.
- No role or rule holds `use_soundboard` since revision 30; the own account states it for clients of revisions 27 to 29 (ADR 0312).

## Consequences

- A window of 0.4.0 or earlier keeps working against this server: it reads and changes the six permissions that it knows, and its changes keep the soundboard permissions of a role or a person. A setup tool of 0.4.0 sends no revision: it reads the structure of such a server without the two names, and its plan does not remove them. The setup tool of this release reads, grants and removes them.
- A later permission takes the next event revision, and an older reader does not receive it.
- Tests: `permission_revisions::` in the server API tests (every answer without the header and with revision 26 parses with the six names of 0.4.0, and with the present revision holds every name; a stream opened without the header reads `server_role_updated` of a role with `manage_soundboard`; a whole-list write of revision 26 keeps bit 7 of a role and of the allow and deny sets of an account; the guard over `docs/api/`), `play_sounds::a_client_of_release_0_5_0_reads_and_writes_without_the_name`, `setup_tool::the_tool_reads_and_writes_the_soundboard_permissions_of_a_role` (the setup tool through its HTTP transport), `each_permission_has_the_revision_that_added_it` in `junto-authz`, the tests of `permission_names` in the server, and `events::connection::tests::a_frame_for_an_earlier_reader_has_no_newer_permission_name_in_any_task` (a frame written in a spawned task inside a task-local scope of another revision).
