#!/bin/bash
# The files of the recordings between two hosts (ADR 0617).
#
#   serve    on the host of the recordings: serve the directory /files by NFS 3 to the address
#            SHARE_CLIENT, on the TCP ports 2049 (files) and 20048 (mounts)
#   mount    on the main host: keep the file system of SHARE_ADDRESS mounted at
#            /share/files, whose parent the server has with the propagation "rslave"
#
# "serve" creates the marker file of the recordings. The server takes the files as reached
# only while it sees that file, so a directory without its file system is never read as one
# whose files are lost.
set -eu

marker=/files/recordings/.junto-recordings

serve() {
    : "${SHARE_CLIENT:?SHARE_CLIENT is not set}"
    [ -d /files/recordings ] && [ -d /files/spool ] \
        || { echo "share: /files has no directory recordings and spool" >&2; exit 1; }
    if [ ! -e "$marker" ]; then
        echo "The Junto server reads the recordings only while this file exists (ADR 0617)." > "$marker"
        chmod 0644 "$marker"
    fi
    cat > /run/ganesha/ganesha.conf <<CONF
NFS_CORE_PARAM {
    Protocols = 3;
    NFS_Port = 2049;
    MNT_Port = 20048;
    mount_path_pseudo = true;
    Enable_NLM = false;
    Enable_RQUOTA = false;
    Enable_UDP = false;
    # That setting needs a capability that the container does not have.
    allow_set_io_flusher_fail = true;
}
EXPORT_DEFAULTS { Access_Type = None; }
MDCACHE { Dir_Chunk = 0; }
EXPORT {
    Export_Id = 1;
    Path = /files;
    Pseudo = /files;
    Protocols = 3;
    Transports = TCP;
    SecType = sys;
    Squash = Root_Squash;
    # The recorder and the worker write into the directory beside this server. It keeps
    # nothing that it knows about a file or a directory, or it states for a minute and
    # longer that a finished recording has no files.
    Attr_Expiration_Time = 0;
    FSAL { Name = VFS; }
    CLIENT { Clients = $SHARE_CLIENT; Access_Type = RW; }
}
LOG { Default_Log_Level = EVENT; }
CONF
    # The server of the file system names its ports to this program at its start and does not
    # start without it. Nothing else asks it, and it listens on the loopback address only.
    rpcbind -h 127.0.0.1
    exec ganesha.nfsd -F -L /dev/stderr -p /run/ganesha/ganesha.pid -f /run/ganesha/ganesha.conf
}

# Version 3 has no state between the hosts, so either host starts again without the other,
# and it repeats a request that has no answer. A client of version 4 waits without an end
# while its connection stands, which a forwarder keeps for a link that is cut.
#
# A request without an answer is repeated after "timeo" (tenths of a second), "retrans"
# times, and the call then ends with an error ("soft"): no call of the server waits without
# an end. The server locks no file ("nolock").
#
# The names of a directory are asked for each time ("lookupcache", "acdir..."), because the
# other host creates files. The size of a file is asked for when it is opened.
attach() {
    timeout -k 5 60 mount -i -t nfs \
        -o "vers=3,proto=tcp,port=2049,addr=$SHARE_ADDRESS,mountproto=tcp,mountport=20048,mountaddr=$SHARE_ADDRESS,nolock,sec=sys,soft,timeo=50,retrans=1,acregmin=3,acregmax=5,acdirmin=0,acdirmax=0,lookupcache=none,nosuid,nodev,noexec,noatime" \
        "$SHARE_ADDRESS:/files" /share/files
}

# Whether the file system is mounted, from the list of the kernel. The program "mountpoint"
# asks the file system, which does not answer while the other host is away, and a second mount
# would come above the first.
mounted() {
    grep -q '^[^ ]* /share/files ' /proc/mounts
}

keep_mounted() {
    : "${SHARE_ADDRESS:?SHARE_ADDRESS is not set}"
    # The directory below the mount belongs to root, so the server cannot write into it.
    mkdir -p /share/files
    if ! mounted; then
        chown 0:0 /share/files
        chmod 0755 /share/files
    fi
    trap 'exit 0' TERM INT
    local said="" error
    while :; do
        if mounted; then
            # A handle that the other host no longer knows never works again.
            error=$(LC_ALL=C timeout -k 5 60 stat -c %i /share/files 2>&1 >/dev/null || true)
            case "$error" in
                *"Stale file handle"*)
                    echo "share: the file system is not the one that was mounted; it is mounted again" >&2
                    umount -l /share/files || true
                    continue ;;
            esac
        elif error=$(attach 2>&1); then
            echo "share: the recordings of $SHARE_ADDRESS are mounted" >&2
            said=""
        elif [ -z "$said" ]; then
            echo "share: the host of the recordings is not reached; the mount is tried again until it answers: $error" >&2
            said=1
        fi
        sleep 5 &
        wait $! || true
    done
}

case "${1:-}" in
    serve) serve ;;
    mount) keep_mounted ;;
    *) echo "share: expected \"serve\" or \"mount\"" >&2; exit 2 ;;
esac
