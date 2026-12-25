-- Playing the sounds of the soundboard is a workspace permission, play_sounds, bit 31
-- (ADR 0312). It replaces the server permission use_soundboard, bit 6.
alter table workspace_roles drop constraint workspace_roles_permissions_check;
alter table workspace_roles add constraint workspace_roles_permissions_check
    check (permissions between 0 and 4294967295);
alter table channel_overrides
    drop constraint channel_overrides_allow_check,
    drop constraint channel_overrides_deny_check,
    add constraint channel_overrides_allow_check check (allow between 0 and 4294967295),
    add constraint channel_overrides_deny_check check (deny between 0 and 4294967295);
alter table category_overrides
    drop constraint category_overrides_allow_check,
    drop constraint category_overrides_deny_check,
    add constraint category_overrides_allow_check check (allow between 0 and 4294967295),
    add constraint category_overrides_deny_check check (deny between 0 and 4294967295);
alter table channel_person_overrides
    drop constraint channel_person_overrides_allow_check,
    drop constraint channel_person_overrides_deny_check,
    add constraint channel_person_overrides_allow_check check (allow between 0 and 4294967295),
    add constraint channel_person_overrides_deny_check check (deny between 0 and 4294967295);
alter table category_person_overrides
    drop constraint category_person_overrides_allow_check,
    drop constraint category_person_overrides_deny_check,
    add constraint category_person_overrides_allow_check check (allow between 0 and 4294967295),
    add constraint category_person_overrides_deny_check check (deny between 0 and 4294967295);

-- The accounts that hold use_soundboard: a role gives it and no person rule denies it, or a
-- person rule allows it. An administrator without the bit passes without a role, as before.
create temporary table soundboard_holders on commit drop as
    select a.id as account_id
    from accounts a
    left join server_person_overrides p on p.account_id = a.id
    where coalesce(p.allow, 0) & 64 <> 0
       or (coalesce(p.deny, 0) & 64 = 0 and exists (
               select 1 from account_server_roles h join server_roles r on r.id = h.role_id
               where h.account_id = a.id and r.permissions & 64 <> 0));

-- One role in each workspace with a holder, at the bottom of the role order (ADR 0309), with
-- a name that no role of the workspace has. Banned members are members: an unban restores
-- their roles.
create temporary table soundboard_roles on commit drop as
    select w.id as workspace_id, gen_random_uuid() as role_id,
           (select n.name
            from (select k, 'Soundboard' || case when k = 1 then '' else ' ' || k end as name
                  from generate_series(1, 1 + (select count(*)::integer from workspace_roles r
                                               where r.workspace_id = w.id)) k) n
            where not exists (select 1 from workspace_roles r
                              where r.workspace_id = w.id and lower(r.name) = lower(n.name))
            order by n.k limit 1) as name
    from workspaces w
    where exists (select 1 from workspace_members m join soundboard_holders h using (account_id)
                  where m.workspace_id = w.id);

update workspace_roles r set position = ranked.position
from (select o.id, 1 + row_number() over (partition by o.workspace_id order by o.position)::integer
             as position
      from workspace_roles o join soundboard_roles s on s.workspace_id = o.workspace_id
      where not o.is_everyone) ranked
where r.id = ranked.id;

insert into workspace_roles (id, workspace_id, name, permissions, created_at, position)
    select role_id, workspace_id, name, 2147483648, now(), 1 from soundboard_roles;

insert into member_roles (workspace_id, account_id, role_id)
    select m.workspace_id, m.account_id, s.role_id
    from workspace_members m
    join soundboard_holders h using (account_id)
    join soundboard_roles s on s.workspace_id = m.workspace_id;

-- Nothing stores bit 6 any more.
update server_roles set permissions = permissions & ~64::bigint where permissions & 64 <> 0;
delete from server_person_overrides where (allow | deny) & ~64::bigint = 0;
update server_person_overrides set allow = allow & ~64::bigint, deny = deny & ~64::bigint
    where (allow | deny) & 64 <> 0;
set constraints all immediate;
alter table server_roles
    add constraint server_roles_no_use_soundboard check (permissions & 64 = 0);
alter table server_person_overrides
    add constraint server_person_overrides_no_use_soundboard check ((allow | deny) & 64 = 0);

-- The roles changed without events: every client loads a snapshot.
update event_stream set epoch = gen_random_uuid();
