# 0791. Role order in the client, and the pages of the roles

## Status

Accepted

## Context

A role has a position, and a person changes, moves, gives and takes only the roles below the highest role that the person holds. Removal, ban and unban need the person above the account in the order of the server roles (ADR 0309). The server states a refusal of role order as `forbidden` without a detail. The roles of a workspace are in the snapshot with their positions; the server roles are a collection that an administrator and a holder of "ban members" read (ADR 0309, ADR 0760). The server tells a new position with the event of the role, and the shift that a new role causes with `server_role_positions_shifted` and `workspace_role_positions_shifted`, which carry absolute positions. ADR 0761 left the roles screen out. A workspace has no permission rule for one member (ADR 0301), so the members page has no page of permissions of a member. ADR 0702 requires a keyboard path for every drag action, and a disabled control is no tab stop (ADR 0731).

## Decision

Order in the state:

- The roles of a workspace are held with the "everyone" role first and then from the highest position to the lowest. The server roles are held from the highest position to the lowest.
- An event of a role puts the role at its position. A shift sets the stated positions on the roles that the state holds; a second delivery changes nothing.
- The client core has two routes for a reorder, one for each level. A reorder names roles and positions, and the roles exchange the positions that they hold among themselves.

Where an account stands:

- The client core decides where the account stands with `role_rank` and `outranks` of `junto-authz`, the functions that the server uses. It gives them the positions that the state holds.
- On the server: the owner, or the highest server role of the account. In a workspace: the owner; an administrator at its highest role that gives the administrator permission, above every role of the workspace; every other account at its highest role of the workspace.
- A page of the roles whose person stands at an unknown place shows the read of the roles in place of its rows, and takes no new role.
- A position that the state does not hold makes the answer unknown: the server roles while their collection is not loaded, and a role that an account holds and the loaded list does not name. A role that is not known is not taken as no role. An account without a server role stands at zero without the collection.
- This is the one comparison of roles in the client. It decides no permission (ADR 0790).

The pages:

- The administration has the page "Server roles" for an administrator, and the page "Roles" of the shown workspace for a holder of "manage roles". A person who cannot manage the roles of a level does not have its page.
- A page states where the person stands: the owner, an administrator, the name of the highest role, or no role, with what follows from it.
- The roles are listed from the highest to the lowest. The "everyone" role is the last row.
- A row shows the name, the colour mark and the count of the members who hold the role. Its ⋮ button, a secondary press and the Menu key open its menu with "Rename", "Delete", "Move up" and "Move down"; an item that does nothing now states its reason. A form and a question are drawn in the row (ADR 0761).
- A press on the row shows the role under it with three tabs: Appearance (the form of the colour and the separate group), Permissions and Members. The content of the chosen tab is drawn under the row of tabs, and no content of another tab is drawn. Reason: the form of the appearance was drawn in the row of the role, above the tabs, and stayed there while another tab was chosen (#32). A press on a shown role hides it; another role starts at Permissions. Test: `roles::each_tab_of_a_role_shows_only_its_content_under_the_row_of_tabs`. The "everyone" role has no Members tab: every member holds it.
- Members lists the people who hold the role, each with "Remove", and "Add members", a search among the people of the level without the role (the members of the workspace, or the active accounts of the server), at most 8 at a time. Each press gives or takes the role through the request of the roles of an account below. The tab reads the members of the workspace, or the accounts for a server role (ADR 0760). A role that the person cannot give or take states why instead of the search, and its rows have no "Remove". Reason: the role is where a person looks for who holds it; the switches of an account answer the other question, which roles one person holds.
- A role at or above the person is locked: its row carries a mark and a sentence that states it, and every action that changes the role is disabled. The sentence is drawn in the row and not as a tooltip, so a person who uses the keyboard reads it. The tab Permissions stays usable and shows the switches of the locked role as disabled: the person reads what the role holds.
- A form or a question of a role that becomes locked while it is open is put away, and the row shows the role as locked. The tab Appearance then states the reason in place of its form and keeps the height of the form (ADR 0730).
- A new role has no permission and enters at the bottom. The form is disabled, with its reason, for a person who stands at zero and at the ceiling of 250 roles (ADR 0306, ADR 0309).
- The tab Permissions shows one switch for each permission of the level. A change of a switch is sent at once, as one request that names that permission (ADR 0311). A switch whose change is on its way, or whose change the state does not hold yet, shows the asked state and takes no further change until the state holds the events of the change, the request failed, or the role is gone (ADR 0763); the other switches of the role stay usable. The application keeps this for each permission by itself, whichever page or role the person looks at meanwhile and also while the layer is closed; another account on the server ends it. A switch that would give a permission that the person does not hold in the workspace is disabled, with the sentence under it (ADR 0304). A switch that takes a permission is never disabled for that reason. Every server permission can be given by a person who has the page.
- The deletion is a question that states what the server removes (ADR 0308). It is offered when the server states that the person may delete the role, which takes the overrides of the role in every channel into account (ADR 0764).
- The "everyone" role takes a change of its permissions by a person who holds a role. It has no new name, no deletion and no move.

Order by drag and by keyboard:

- A role is moved by its handle onto the row of another role and takes that place. "Up" and "Down" move it one place and are the keyboard path.
- A move is one request. It names the role and every role between its old place and its new one, each with the position of its new place, so that the request uses only positions of the named roles.
- A place is offered only when it and every place between hold roles below the person and none is the "everyone" role. A row that is no such place takes no drop and shows no drop mark. A locked role has no handle.
- A move is offered only while the positions of the roles that it names are in order in the state: they fall from one role to the next, each lies between 1 and 1,000,000, no other role holds one of them, and the move names at most 250 roles (ADR 0309). The positions are out of order for a moment while a reorder of another person arrives, one event for each role; the buttons state it then. A position outside the range is stated as that: the window exchanges positions that the roles hold and gives no new ones.

Roles of an account:

- The page "People" has the item "Server roles…" in the menu of the row for an administrator and an active account, and the page "Members" has the action "Roles" for a holder of "manage roles". It shows one switch for each role of the level under the row. The menu of a person in a list of members has the group "Manage" with "Roles in <workspace>", "Remove from <workspace>" and "Ban from server", each offered under the same rules as on the pages, which it opens at that person.
- A switch is disabled with its reason in the row: the role is at or above the person; giving the role would give a permission that the person does not hold; the account holds 64 roles. Taking a role that the account holds is disabled only by role order.
- The grant rule for the overrides of a role in single channels (ADR 0304) is in the statement of the server of what the person may give and take (ADR 0764). A switch that the statement refuses states it in the row.

Removal, ban and unban:

- A row of "People" compares where the account stands on the server with where the person stands. An account at or above the person takes no removal, no ban and no unban: the three actions are disabled, and the row states the reason as a sentence. A question about an account that comes to stand at or above the person while the question is open is put away. While the order of the roles is read again, the question stays and its answer waits.
- The page "People" reads the server roles for every person who has it. While they are on their way the three actions are disabled with that reason. When their read failed, the actions are enabled and the server decides.
- An unban also compares the roles that return in every workspace (ADR 0309). The server states with each account whether the person may unban it (ADR 0764); the row of a banned account that the server keeps from the person states why.

Refusals:

- A `forbidden` answer to a request about a role states that a role at or above the highest role of the person cannot be changed, moved, given or taken. A `forbidden` answer to a removal, a ban or an unban states the same for an account.
- An `invalid_request` answer to a move states that the order has changed.

## Colour and member grouping

Each role has the tab Appearance, including everyone when the person outranks it. The form is the content of the tab, always there for a role that the person can change. Save keeps it, with the saved values, and states "Appearance saved." in a line under the buttons that always has its height, so the answer moves nothing (ADR 0730); Cancel restores the stored values. Values that the person did not change follow the state. Typed values stay while the role stays shown, also while another tab is chosen; hiding the role, showing another role and another page put them away without a question (ADR 0761). A request on its way goes on after each of these and after Cancel, and its refusal is told at the role. Tests: `roles::the_typed_appearance_of_a_role_stays_while_the_role_is_shown`, `roles::a_sent_appearance_of_a_role_goes_on_and_its_answer_moves_nothing`. The form accepts a custom `#RRGGBB`, offers named presets and Default colour, and has a separate-group switch. Everyone's group switch is held with its reason. Opening Appearance brings its role to the top of the page list so the form and its save control fit when its height allows. When the form then ends under the page, as in the least window on Windows, where the strip of the window buttons takes 32 pixels (ADR 0703), the page scrolls after the first drawing of the form until the form ends at the bottom of the page, and at most until the row of tabs is at its top; the row of the role then lies above the page. Invalid text stays in the form with a reason. Saving names only colour and grouping, preserving permissions. Permission and hierarchy changes close an unavailable form. Requests use the existing role receipt.

The members panel follows ADR 0309's precedence and groups while keeping its virtual list and account-bound controls. Name colours are also used on messages, replies, mentions, system identities, conversations, contacts, the switcher, calls, shares, invitations, meetings, recordings, transcripts, notices, search and administration. Historical text without an account identifier stays plain. Only the name portion of a sentence is coloured; dates and other labels keep their styles. The colour is mixed towards black or white only when needed for a text contrast of 4.5 against its surface. This changes the drawing, never the stored RGB value. Tile nameplates use their dark surface. The profile card's role chips, member role labels, assignment choices, permission subjects and role mention choices show each role's own colour. Rendered role mentions keep their mention weight and background while taking that role colour.

Appearance maps are independent of avatar images. Member metadata seeds every loaded roster, including members outside the bounded profile cache. Renderers take shared maps for their server and workspace rather than rebuilding a map for every name. Message and thread rendering use their channel's workspace, and a detached call uses its own workspace.

Window lifecycle tests wait until the permission control has no held reason before pressing it and after its chosen state arrives. The administration request list can already be empty while separate receipt tracking still holds the switch; a matching role value alone does not mean that another press is accepted. The controlled request and event tests continue to require that a held switch sends nothing until its receipt is applied.

## Consequences

- Every screen of roles is designed in this record.
- A person sees which roles and which accounts the person can act on before a request is sent.
- A change of the order by another person reaches an open page as events, and the rows follow.
- The state of a row can be older than the server by the time of one event. The server decides, and its refusal is a sentence.
- A move over many places names every role between the two places, at most 250.
- The roles of a workspace cannot be created with permissions in one step: a new role gets them afterwards.
