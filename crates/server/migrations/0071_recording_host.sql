-- A recording whose host the server does not reach any more is stopped with a reason of its
-- own (ADR 0617).
alter table recordings
    drop constraint recordings_stop_reason_check,
    add constraint recordings_stop_reason_check check (
        stop_reason in (
            'stopped', 'call_ended', 'storage_reserve', 'segment_limit', 'recorder_lost',
            'host_unreachable'
        )
    );
