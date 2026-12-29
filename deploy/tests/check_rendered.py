"""Rules for the rendered Compose configuration of one form (ADR 0015).

usage: check_rendered.py <form> <file with the output of `docker compose config --format json`>
"""

import json
import pathlib
import sys

# The settings of the media server that do not depend on the host. Every form that runs the
# media server has exactly these sections, and every test server adds this file (ADR 0904).
LIVEKIT_COMMON = pathlib.Path(__file__).resolve().parents[1] / "livekit-common.yaml"
# The sections of the configuration of the media server that depend on the host of a form.
LIVEKIT_HOST_SECTIONS = {"port", "bind_addresses", "keys", "redis", "rtc", "turn", "webhook", "logging"}

# Every published port of each form: (service, container port, protocol, host address).
# None means every address of the host. A form publishes exactly these, each once.
PUBLISHED = {
    "local": [
        ("livekit", 7880, "tcp", "127.0.0.1"),
        ("livekit", 7881, "tcp", "127.0.0.1"),
        ("livekit", 7882, "udp", "127.0.0.1"),
        ("server", 8080, "tcp", "127.0.0.1"),
    ],
    "one-host": [],
    "two-hosts-data": [],
    "two-hosts-public": [("link", 51820, "udp", None)],
    "main-host": [("link", 51820, "udp", None)],
    "recordings-host": [],
}
# The containers of each network that is not "database" or "backend".
OTHER_NETWORKS = {
    "local": {},
    "one-host": {},
    "two-hosts-data": {},
    "two-hosts-public": {"inbound": {"link"}},
    "main-host": {"share": {"link"}},
    "recordings-host": {"share": {"share", "link"}},
}
HOST_NETWORK = {
    "local": set(),
    "one-host": {"livekit", "entry"},
    "two-hosts-data": set(),
    "two-hosts-public": {"livekit", "entry"},
    "main-host": {"livekit", "entry", "share"},
    "recordings-host": set(),
}
SERVICES = {
    "local": {"init", "postgres", "server", "redis", "livekit", "recorder", "worker"},
    "one-host": {"init", "postgres", "server", "redis", "livekit", "recorder", "worker", "entry"},
    "two-hosts-data": {"init", "postgres", "server", "recorder", "worker", "link"},
    "two-hosts-public": {"redis", "livekit", "entry", "link"},
    "main-host": {"init", "postgres", "server", "redis", "livekit", "entry", "link", "share"},
    "recordings-host": {"init", "share", "recorder", "worker", "link"},
}
BUILT = {"init", "server", "worker", "link", "share"}
# Services that run as root, each with the capabilities that it may add.
ROOT = {
    "init": {"CHOWN", "FOWNER"},
    "entry": {"NET_BIND_SERVICE"},
    "link": {"NET_ADMIN", "SETUID", "SETGID"},
    # The loop of the worker container; a job runs as the user 10001 (ADR 0016).
    "worker": {"SETUID", "SETGID", "KILL"},
}
# The service "share" by form (ADR 0617): on the main host it mounts the file system of the
# other host, and on the recordings host it serves that file system.
SHARE_CAPABILITIES = {
    "main-host": {"SYS_ADMIN", "DAC_OVERRIDE", "CHOWN", "FOWNER"},
    "recordings-host": {"DAC_READ_SEARCH", "DAC_OVERRIDE", "CHOWN", "FOWNER", "FSETID", "SETUID", "SETGID"},
}
# The mount of the recordings host inside the server of the main host.
REMOTE = "/var/lib/junto/recordings-host"
# The server image names its user itself, and that user is not root (ADR 0014).
USER_OF_IMAGE = {"server"}
# The browser and the sound server of the recorder write below its root (ADR 0020).
WRITABLE_ROOT = {"recorder"}
NO_HEALTH_CHECK = {"init", "worker"}
# The profile of Docker for AppArmor forbids a mount.
SECURITY_OPTIONS = {("main-host", "share"): {"apparmor=unconfined"}}
DATABASE_NETWORK = {"postgres", "server"}
# The directories of the server that are volumes, by the setting that names each one. The
# spool has no setting: the hand-over script names it.
SERVER_DIRECTORIES = {
    "JUNTO_ATTACHMENTS_DIR": "/var/lib/junto/attachments",
    "JUNTO_RECORDINGS_DIR": "/var/lib/junto/recordings",
    "JUNTO_EXPORTS_DIR": "/var/lib/junto/exports",
}


def yaml_sections(text: str) -> list[tuple[str, list[str]]]:
    """The top-level sections of a YAML text in their order, each with its lines without
    comments and empty lines."""
    sections = []
    for line in text.splitlines():
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        if not line[0].isspace() or not sections:
            sections.append((line.split(":", 1)[0], []))
        sections[-1][1].append(line)
    return sections


def livekit_problems(configuration: str) -> list[str]:
    """How the configuration of the media server of a form differs from
    deploy/livekit-common.yaml."""
    common = dict(yaml_sections(LIVEKIT_COMMON.read_text(encoding="utf-8")))
    found = yaml_sections(configuration)
    names = [name for name, _ in found]
    problems = []
    repeated = sorted({name for name in names if names.count(name) > 1})
    if repeated:
        problems.append(f"livekit: the sections {repeated} appear more than once")
    found = dict(found)
    for name, lines in common.items():
        if found.get(name) != lines:
            problems.append(f"livekit: the section {name} differs from deploy/livekit-common.yaml")
    other = sorted(set(found) - set(common) - LIVEKIT_HOST_SECTIONS)
    if other:
        problems.append(f"livekit: the sections {other} are not in deploy/livekit-common.yaml and do not depend on the host")
    return problems


def check(form: str, project: dict) -> list[str]:
    problems: list[str] = []
    services = project["services"]
    roots = ROOT | ({"share": SHARE_CAPABILITIES[form]} if form in SHARE_CAPABILITIES else {})
    if set(services) != SERVICES[form]:
        problems.append(f"services are {sorted(services)}, expected {sorted(SERVICES[form])}")

    published = []
    members: dict[str, set[str]] = {}
    for name, service in services.items():
        def problem(text: str, name: str = name) -> None:
            problems.append(f"{name}: {text}")

        for port in service.get("ports", []):
            published.append((name, int(port["target"]), port.get("protocol", "tcp"), port.get("host_ip")))
        if (service.get("network_mode") == "host") != (name in HOST_NETWORK[form]):
            problem("wrong use of the network of the host")

        image = service.get("image", "")
        if name in BUILT:
            if "build" not in service:
                problem("is not built from the repository")
        elif "@sha256:" not in image:
            problem(f"image {image!r} is not pinned by digest")

        for key in ("mem_limit", "cpus", "pids_limit"):
            if not service.get(key):
                problem(f"has no {key}")
        logging = service.get("logging", {})
        if logging.get("driver") != "json-file" or not logging.get("options", {}).get("max-size"):
            problem("has no log limit")
        expected_restart = "no" if name == "init" else "unless-stopped"
        if service.get("restart", "no") != expected_restart:
            problem(f"restart rule is {service.get('restart')!r}")
        # A check of the mount would mark the main host unhealthy while the other host is off.
        mounts_files = (form, name) == ("main-host", "share")
        if name not in NO_HEALTH_CHECK and not mounts_files and "healthcheck" not in service and name != "server":
            problem("has no health check")

        if service.get("privileged"):
            problem("is privileged")
        added = set(service.get("cap_add", []))
        if service.get("cap_drop") != ["ALL"]:
            problem("does not drop every capability")
        options = set(service.get("security_opt", []))
        if "no-new-privileges:true" not in options:
            problem("may gain new privileges")
        if options - {"no-new-privileges:true"} != SECURITY_OPTIONS.get((form, name), set()):
            problem(f"has the security options {sorted(options)}")
        if added != roots.get(name, set()):
            problem(f"adds the capabilities {sorted(added)}")
        user = str(service.get("user", ""))
        named = user.split(":")[0].strip()
        is_root = named in ("", "root") or named.lstrip("+-").strip("0") == "" and named.lstrip("+-") != ""
        if name in USER_OF_IMAGE and user == "":
            is_root = False
        if is_root != (name in roots):
            problem(f"user is {user!r}")
        if bool(service.get("read_only")) == (name in WRITABLE_ROOT):
            problem("wrong use of a read-only file system")

        networks = set(service.get("networks", {}) or {})
        if ("database" in networks) != (name in DATABASE_NETWORK and "postgres" in services):
            problem("wrong use of the network of the database")
        for network in networks - {"database", "backend"}:
            members.setdefault(network, set()).add(name)
        if name == "worker" and service.get("network_mode") != "none":
            problem("has a network")
        if name == "worker" and service.get("environment", {}).get("JUNTO_WORKER_JOB_USER") != "10001:10001":
            problem("does not run its jobs as the user 10001")
        for volume in service.get("volumes", []):
            if volume.get("source") == "/var/run/docker.sock" or volume.get("target") == "/var/run/docker.sock":
                problem("mounts the Docker socket")

    if "livekit" in services:
        problems.extend(livekit_problems(services["livekit"].get("environment", {}).get("LIVEKIT_CONFIG", "")))

    if "server" in services:
        server = services["server"]
        mounted = {volume.get("target") for volume in server.get("volumes", []) if volume.get("type") == "volume"}
        directories = dict(SERVER_DIRECTORIES)
        if form == "main-host":
            # The recordings are below a mount that can be absent: the server does not wait
            # for it, gets it when it appears, and knows that it is on another host (ADR 0617).
            directories.pop("JUNTO_RECORDINGS_DIR")
            environment = server.get("environment", {})
            if environment.get("JUNTO_RECORDINGS_DIR") != f"{REMOTE}/files/recordings" or environment.get("JUNTO_RECORDINGS_REMOTE") != "true":
                problems.append("server: does not have the recordings of the other host")
            mounts = {
                name: [
                    (volume.get("source"), volume.get("target"), volume.get("bind", {}).get("propagation"))
                    for volume in services[name].get("volumes", []) if volume.get("type") == "bind"
                ]
                for name in ("server", "share")
            }
            source = mounts["share"][0][0] if mounts["share"] else None
            if mounts != {"server": [(source, REMOTE, "rslave")], "share": [(source, "/share", "rshared")]}:
                problems.append(f"server and share: the mounts of the recordings are {mounts}")
        elif "JUNTO_RECORDINGS_REMOTE" in server.get("environment", {}):
            problems.append("server: takes the recordings of this host for those of another one")
        for setting, directory in directories.items():
            if server.get("environment", {}).get(setting) != directory:
                problems.append(f"server: {setting} is not {directory}")
            if directory not in mounted:
                problems.append(f"server: {directory} is not a volume")
        if server.get("environment", {}).get("JUNTO_MIGRATION_COPY") != "database":
            problems.append("server: the copy before a migration is not on by default")
    # The server connects as its own role, and the access rules of PostgreSQL let no other
    # role connect over the network (ADR 0022).
    if "postgres" in services and "server" in services:
        postgres = services["postgres"]
        first_user = postgres.get("environment", {}).get("POSTGRES_USER")
        address = services["server"].get("environment", {}).get("JUNTO_DATABASE_URL", "")
        if not address.startswith("postgres://junto_server:") or first_user in (None, "junto_server"):
            problems.append("server: does not connect as the role junto_server, or that role is the first user of PostgreSQL")
        files = {volume.get("target"): volume for volume in postgres.get("volumes", []) if volume.get("type") == "bind"}
        for target in ("/etc/junto/pg_hba.conf", "/docker-entrypoint-initdb.d/junto-server-role.sql"):
            if not files.get(target, {}).get("read_only"):
                problems.append(f"postgres: {target} is not a file of the repository that the container cannot write")
        started = [line.strip() for line in "\n".join(postgres.get("command") or []).splitlines() if "docker-entrypoint.sh" in line]
        if started != ["exec docker-entrypoint.sh postgres -c hba_file=/etc/junto/pg_hba.conf"]:
            problems.append(f"postgres: does not start with the access rules of the repository and no other: {started}")
        rules = files.get("/etc/junto/pg_hba.conf", {}).get("source")
        if rules:
            with open(rules, encoding="utf-8") as file:
                lines = [line.split() for line in file if line.strip() and not line.lstrip().startswith("#")]
            over_network = [line for line in lines if line[0] != "local"]
            if over_network != [["host", "all", "junto_server", "all", "scram-sha-256"]]:
                problems.append(f"postgres: the access rules for the network are {over_network}")
    # init sets the owner of every directory that a container without root rights gets as
    # a volume: it mounts the same volume at the same place and names that place with an
    # owner that is not root. A container that gets one directory of a volume needs that
    # directory named, at the place where init has the volume.
    if "init" in services:
        init = services["init"]
        mounted = {(volume.get("source"), volume.get("target")) for volume in init.get("volumes", []) if volume.get("type") == "volume"}
        words = [word for entry in init.get("command") or [] for word in entry.split()]
        prepared = {entry.split(":")[0] for entry in words if entry.split(":")[1:2] not in ([], ["0"], ["root"])}
        for name, service in services.items():
            if name in roots:
                continue
            for volume in service.get("volumes", []):
                if volume.get("type") != "volume":
                    continue
                place = (volume.get("source"), volume.get("target"))
                directory = volume.get("volume", {}).get("subpath")
                if directory:
                    named = any(source == place[0] and f"{target}/{directory}" in prepared for source, target in mounted)
                else:
                    named = place in mounted and place[1] in prepared
                if not named:
                    problems.append(f"{name}: init does not prepare the volume {place[0]} at {place[1]}")

    if "database" in project.get("networks", {}) and not project["networks"]["database"].get("internal"):
        problems.append("the network of the database is not internal")
    if "share" in project.get("networks", {}) and not project["networks"]["share"].get("internal"):
        problems.append("the network of the shared files is not internal")
    if members != OTHER_NETWORKS[form]:
        problems.append(f"other networks have the containers {members}, expected {OTHER_NETWORKS[form]}")
    if sorted(published, key=repr) != sorted(PUBLISHED[form], key=repr):
        problems.append(f"published ports are {published}, expected {PUBLISHED[form]}")
    return problems


def main() -> int:
    form, path = sys.argv[1], sys.argv[2]
    with open(path, encoding="utf-8") as file:
        project = json.load(file)
    problems = check(form, project)
    for text in problems:
        print(f"      {form}: {text}")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
