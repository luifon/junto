-- Bits 6 and 7 are use_soundboard and manage_soundboard (ADR 0312). No role or rule gets them.
alter table server_roles drop constraint server_roles_permissions_check;
alter table server_roles add constraint server_roles_permissions_check
    check (permissions between 0 and 255);
alter table server_person_overrides drop constraint server_person_overrides_allow_check;
alter table server_person_overrides drop constraint server_person_overrides_deny_check;
alter table server_person_overrides
    add constraint server_person_overrides_allow_check check (allow between 0 and 255),
    add constraint server_person_overrides_deny_check check (deny between 0 and 255);
