-- A share can show one tab of a browser (ADR 0737).
alter table call_shares drop constraint call_shares_kind_check;
alter table call_shares
    add constraint call_shares_kind_check check (kind in ('screen', 'window', 'application', 'tab'));
