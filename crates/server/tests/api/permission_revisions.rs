//! The names of server permissions by the event revision of the reader (ADR 0216): a reader
//! of an earlier revision receives no newer name, in an answer or an event, and its writes of
//! a whole list keep the newer permissions as they are stored.

use std::collections::BTreeSet;

use junto_protocol::events::EVENT_REVISION;
use junto_protocol::events::Level;
use junto_protocol::ids::{AccountId, ServerRoleId};
use junto_protocol::roles::{ServerPersonPermissions, ServerRole};
use junto_protocol::{ServerPermission, ServerPermissions, WorkspacePermission};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::support::{Member, Reply, TestServer};

/// The server permissions of event revision 26, as the protocol of release 0.4.0 reads them:
/// an unknown name fails the whole answer or event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Frozen {
    Administrator,
    CreateWorkspace,
    CreateInvites,
    ApproveJoinRequests,
    BanMembers,
    ViewServerAuditLog,
}

#[derive(Debug, Deserialize)]
struct FrozenRole {
    id: ServerRoleId,
    permissions: Vec<Frozen>,
}

#[derive(Debug, Deserialize)]
struct FrozenAccount {
    server_permissions: Vec<Frozen>,
}

#[derive(Debug, Deserialize)]
struct FrozenSnapshot {
    account: FrozenAccount,
}

#[derive(Debug, Deserialize)]
struct FrozenPerson {
    account_id: AccountId,
    allow: Vec<Frozen>,
    deny: Vec<Frozen>,
}

#[derive(Debug, Deserialize)]
struct FrozenRoleEntry {
    permissions: Vec<Frozen>,
}

#[derive(Debug, Deserialize)]
struct FrozenStructureFile {
    server_roles: Vec<FrozenRoleEntry>,
}

#[derive(Debug, Deserialize)]
struct FrozenStructure {
    structure: FrozenStructureFile,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action")]
enum FrozenAudit {
    #[serde(rename = "server_role_created")]
    RoleCreated { permissions: Vec<Frozen> },
    #[serde(rename = "server_role_updated")]
    RoleUpdated { permissions: Vec<Frozen> },
    #[serde(rename = "server_role_deleted")]
    RoleDeleted { permissions: Vec<Frozen> },
    #[serde(rename = "server_person_permissions_set")]
    PersonSet {
        allow: Vec<Frozen>,
        deny: Vec<Frozen>,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
struct FrozenEntry {
    event: FrozenAudit,
}

#[derive(Debug, Deserialize)]
struct FrozenPage {
    entries: Vec<FrozenEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum FrozenEvent {
    #[serde(rename = "server_role_created")]
    RoleCreated { role: FrozenRole },
    #[serde(rename = "server_role_updated")]
    RoleUpdated { role: FrozenRole },
    #[serde(rename = "server_person_permissions_set")]
    PersonSet {
        account_id: AccountId,
        allow: Vec<Frozen>,
        deny: Vec<Frozen>,
    },
}

/// A request as a reader of `revision`; `None` sends no revision, as a released client does
/// on the event stream and a client before revision 9 does on every request.
pub(crate) async fn as_reader(
    server: &TestServer,
    member: &Member,
    method: Method,
    path: &str,
    body: Option<Value>,
    revision: Option<u32>,
) -> Reply {
    let mut request = reqwest::Client::new()
        .request(method, format!("{}{path}", server.base))
        .bearer_auth(&member.token);
    if let Some(revision) = revision {
        request = request.header("Junto-Event-Revision", revision.to_string());
    }
    if let Some(body) = body {
        request = request.json(&body);
    }
    TestServer::reply(request).await
}

async fn read<T: serde::de::DeserializeOwned>(
    server: &TestServer,
    member: &Member,
    path: &str,
    revision: Option<u32>,
) -> T {
    as_reader(server, member, Method::GET, path, None, revision)
        .await
        .ok(StatusCode::OK)
}

fn names(permissions: &[ServerPermission]) -> BTreeSet<&'static str> {
    permissions
        .iter()
        .map(|permission| permission.name())
        .collect()
}

/// The fields of the API documents that hold a list of server permissions, by schema, the
/// tag of a variant where the schema has several, and field. Each one that a reader receives
/// is read by `an_earlier_reader_receives_only_the_permissions_of_its_revision`; each one
/// that a writer sends is written by `a_whole_list_of_an_earlier_writer_keeps_the_newer_permissions`.
const COVERED: [&str; 20] = [
    "openapi AuditEvent.server_role_created.permissions",
    "openapi AuditEvent.server_role_updated.permissions",
    "openapi AuditEvent.server_role_deleted.permissions",
    "openapi AuditEvent.server_person_permissions_set.allow",
    "openapi AuditEvent.server_person_permissions_set.deny",
    "openapi OwnAccount.server_permissions",
    "openapi ServerPersonPermissions.allow",
    "openapi ServerPersonPermissions.deny",
    "openapi ServerRole.permissions",
    "openapi ServerRoleEntry.permissions",
    "openapi CreateServerRole.permissions",
    "openapi UpdateServerRole.permissions",
    "openapi SetServerPersonPermissions.allow",
    "openapi SetServerPersonPermissions.deny",
    "openapi StructureChange.create_server_role.permissions",
    "openapi StructureChange.update_server_role.permissions",
    "events Event.server_person_permissions_set.allow",
    "events Event.server_person_permissions_set.deny",
    "events ServerRole.permissions",
    "structure-file ServerRoleEntry.permissions",
];

fn permission_fields(
    (document, kind): (&str, &str),
    value: &Value,
    at: &[String],
    found: &mut BTreeSet<String>,
) {
    let Some(fields) = value.as_object() else {
        if let Some(values) = value.as_array() {
            for child in values {
                permission_fields((document, kind), child, at, found);
            }
        }
        return;
    };
    if let Some(Value::Object(properties)) = fields.get("properties") {
        let tag = ["action", "type", "change"].iter().find_map(|tag| {
            properties
                .get(*tag)?
                .get("enum")?
                .as_array()?
                .first()?
                .as_str()
        });
        for (name, property) in properties {
            if holds_permissions(kind, property) {
                let mut path = at.to_vec();
                if let Some(tag) = tag {
                    path.push(tag.to_owned());
                }
                path.push(name.clone());
                found.insert(format!("{document} {}", path.join(".")));
            }
        }
    }
    for child in fields.values() {
        permission_fields((document, kind), child, at, found);
    }
}

fn holds_permissions(kind: &str, property: &Value) -> bool {
    let reference = |items: &Value| {
        items
            .get("$ref")
            .and_then(Value::as_str)
            .is_some_and(|reference| reference.rsplit('/').next() == Some(kind))
    };
    match property {
        Value::Object(fields) => {
            fields.get("items").is_some_and(reference)
                || ["oneOf", "anyOf"].iter().any(|key| {
                    fields
                        .get(*key)
                        .and_then(Value::as_array)
                        .is_some_and(|choices| {
                            choices.iter().any(|choice| holds_permissions(kind, choice))
                        })
                })
        }
        _ => false,
    }
}

/// The fields of the API documents that hold a list of permissions of this kind.
fn documented(kind: &str) -> BTreeSet<String> {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/api");
    let mut found = BTreeSet::new();
    for (document, file) in [
        ("openapi", "openapi.json"),
        ("events", "events.json"),
        ("structure-file", "structure-file.json"),
    ] {
        let text = std::fs::read_to_string(directory.join(file)).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        let schemas = value
            .get("components")
            .and_then(|components| components.get("schemas"))
            .and_then(Value::as_object)
            .unwrap_or_else(|| panic!("{file} has no schemas"));
        for (name, schema) in schemas {
            permission_fields(
                (document, kind),
                schema,
                std::slice::from_ref(name),
                &mut found,
            );
        }
    }
    found
}

/// Every list of workspace permissions is a field that the projection reads.
#[test]
fn every_list_of_workspace_permissions_in_the_api_documents_is_projected() {
    let found = documented("WorkspacePermission");
    assert!(
        found.contains("openapi WorkspaceRole.permissions"),
        "{found:?}"
    );
    for field in found {
        let name = field.rsplit('.').next().unwrap();
        assert!(
            junto_server::permission_names::FIELDS.contains(&name),
            "{field}"
        );
    }
}

/// Every field of the API documents that holds a list of server permissions is one that the
/// tests of this file read or write. A new field fails here until a test covers it.
#[test]
fn every_list_of_server_permissions_in_the_api_documents_is_covered() {
    let found = documented("ServerPermission");
    let covered: BTreeSet<String> = COVERED.iter().map(|field| (*field).to_owned()).collect();
    assert_eq!(found, covered);
    for field in junto_server::permission_names::FIELDS {
        assert!(
            covered
                .iter()
                .any(|covered| covered.ends_with(&format!(".{field}"))),
            "{field}"
        );
    }
    for covered in &covered {
        let field = covered.rsplit('.').next().unwrap();
        assert!(
            junto_server::permission_names::FIELDS.contains(&field),
            "{covered}"
        );
    }
}

struct Scene {
    server: TestServer,
    owner: Member,
    member: Member,
    role: ServerRoleId,
}

/// The role of `member` holds `manage_soundboard`, the person rule of its account denies it,
/// and a workspace role gives it `play_sounds`, which its account states as
/// `use_soundboard`.
async fn scene() -> Scene {
    let server = TestServer::start().await;
    let owner = server.owner().await;
    let member = server.join(&owner, "Member").await;
    let role = server
        .grant_server(
            &owner,
            &member,
            &[
                ServerPermission::CreateInvites,
                ServerPermission::ManageSoundboard,
            ],
        )
        .await;
    let workspace_id = server.default_workspace(&owner).await.id;
    server
        .grant_workspace(
            &owner,
            &member,
            workspace_id,
            &[WorkspacePermission::PlaySounds],
        )
        .await;
    server
        .put(
            &owner,
            &format!("/api/v1/accounts/{}/server-permissions", member.account_id),
            &json!({ "allow": ["ban_members"], "deny": ["manage_soundboard"] }),
        )
        .await
        .ok::<ServerPersonPermissions>(StatusCode::OK);
    Scene {
        server,
        owner,
        member,
        role,
    }
}

#[tokio::test]
async fn an_earlier_reader_receives_only_the_permissions_of_its_revision() {
    let Scene {
        server,
        owner,
        member,
        role,
    } = scene().await;
    // A role that holds the new permissions is changed and deleted, so that the audit log
    // has every entry with a list of server permissions.
    let deleted = server
        .grant_server(&owner, &member, &[ServerPermission::ManageSoundboard])
        .await;
    let allowed = server.join(&owner, "Allowed").await;
    let allowed = format!("/api/v1/accounts/{}/server-permissions", allowed.account_id);
    server
        .put(
            &owner,
            &allowed,
            &json!({ "allow": ["create_workspace", "manage_soundboard"], "deny": [] }),
        )
        .await
        .ok::<ServerPersonPermissions>(StatusCode::OK);
    server
        .patch(
            &owner,
            &format!("/api/v1/server-roles/{deleted}"),
            &json!({ "permissions": ["ban_members", "manage_soundboard"] }),
        )
        .await
        .ok::<ServerRole>(StatusCode::OK);
    server
        .delete(&owner, &format!("/api/v1/server-roles/{deleted}"))
        .await
        .empty(StatusCode::NO_CONTENT);
    let person = format!("/api/v1/accounts/{}/server-permissions", member.account_id);

    for revision in [None, Some(0), Some(26)] {
        let roles: Vec<FrozenRole> = read(&server, &owner, "/api/v1/server-roles", revision).await;
        let held = roles.iter().find(|held| held.id == role).unwrap();
        assert_eq!(held.permissions, [Frozen::CreateInvites], "{revision:?}");
        let account: FrozenAccount = read(&server, &member, "/api/v1/account", revision).await;
        assert_eq!(
            account.server_permissions,
            [Frozen::CreateInvites, Frozen::BanMembers]
        );
        let snapshot: FrozenSnapshot = read(&server, &member, "/api/v1/snapshot", revision).await;
        assert_eq!(
            snapshot.account.server_permissions,
            [Frozen::CreateInvites, Frozen::BanMembers]
        );
        let rules: FrozenPerson = read(&server, &owner, &person, revision).await;
        assert_eq!(rules.account_id, member.account_id);
        assert_eq!(
            (rules.allow, rules.deny),
            (vec![Frozen::BanMembers], vec![])
        );
        let rules: FrozenPerson = read(&server, &owner, &allowed, revision).await;
        assert_eq!(rules.allow, [Frozen::CreateWorkspace]);
        let structure: FrozenStructure = read(&server, &owner, "/api/v1/structure", revision).await;
        assert!(
            structure
                .structure
                .server_roles
                .iter()
                .any(|entry| entry.permissions == [Frozen::CreateInvites])
        );
        let page: FrozenPage = read(&server, &owner, "/api/v1/audit-log?limit=200", revision).await;
        let lists: Vec<usize> = page
            .entries
            .iter()
            .filter_map(|entry| match &entry.event {
                FrozenAudit::RoleCreated { permissions }
                | FrozenAudit::RoleUpdated { permissions }
                | FrozenAudit::RoleDeleted { permissions } => Some(permissions.len()),
                FrozenAudit::PersonSet { allow, deny } => Some(allow.len() + deny.len()),
                FrozenAudit::Other => None,
            })
            .collect();
        assert!(lists.len() >= 5, "{revision:?}: {page:?}");
        assert!(lists.iter().all(|count| *count <= 6));
        // The answer of a change is projected as well.
        let changed: FrozenRole = as_reader(
            &server,
            &owner,
            Method::PATCH,
            &format!("/api/v1/server-roles/{role}"),
            Some(json!({ "name": "Renamed" })),
            revision,
        )
        .await
        .ok(StatusCode::OK);
        assert_eq!(changed.permissions, [Frozen::CreateInvites]);
    }

    // A reader of this revision receives every permission.
    let roles: Vec<ServerRole> = read(
        &server,
        &owner,
        "/api/v1/server-roles",
        Some(EVENT_REVISION),
    )
    .await;
    let held = roles.iter().find(|held| held.id == role).unwrap();
    assert_eq!(
        names(&held.permissions),
        names(&[
            ServerPermission::CreateInvites,
            ServerPermission::ManageSoundboard,
        ])
    );
    let rules: ServerPersonPermissions = read(&server, &owner, &person, Some(EVENT_REVISION)).await;
    assert_eq!(names(&rules.allow), names(&[ServerPermission::BanMembers]));
    assert_eq!(
        names(&rules.deny),
        names(&[ServerPermission::ManageSoundboard])
    );
    let account: Value = read(&server, &member, "/api/v1/account", Some(EVENT_REVISION)).await;
    assert!(
        account["server_permissions"]
            .as_array()
            .unwrap()
            .contains(&json!("use_soundboard"))
    );
    let page: Value = read(
        &server,
        &owner,
        "/api/v1/audit-log?limit=200",
        Some(EVENT_REVISION),
    )
    .await;
    assert!(page.to_string().contains("manage_soundboard"));
}

/// The events of the stream, for a stream opened without a revision, as a released client
/// opens it, for one of revision 26, and for one of this revision.
#[tokio::test]
async fn a_stream_of_an_earlier_reader_receives_only_the_permissions_of_its_revision() {
    let Scene {
        server,
        owner,
        member,
        role,
    } = scene().await;
    // One session has one stream: each reader is an administrator of its own.
    let earlier = server.join(&owner, "Earlier").await;
    let current = server.join(&owner, "Current").await;
    for reader in [&earlier, &current] {
        server
            .grant_server(&owner, reader, &[ServerPermission::Administrator])
            .await;
    }
    let readers = [
        (None, &owner),
        (Some(26), &earlier),
        (Some(EVENT_REVISION), &current),
    ];
    let mut streams = Vec::new();
    for (revision, reader) in readers {
        let mut stream = server.stream_at(reader, revision).await;
        stream.subscribe(Level::Full, None).await;
        streams.push((revision, stream));
    }
    server
        .patch(
            &owner,
            &format!("/api/v1/server-roles/{role}"),
            &json!({ "permissions": ["approve_join_requests", "manage_soundboard"] }),
        )
        .await
        .ok::<ServerRole>(StatusCode::OK);
    server
        .post(
            &owner,
            "/api/v1/server-roles",
            &json!({ "name": "Players", "permissions": ["manage_soundboard"] }),
        )
        .await
        .ok::<ServerRole>(StatusCode::CREATED);
    server
        .put(
            &owner,
            &format!("/api/v1/accounts/{}/server-permissions", member.account_id),
            &json!({ "allow": ["manage_soundboard"], "deny": ["ban_members"] }),
        )
        .await
        .ok::<ServerPersonPermissions>(StatusCode::OK);

    for (revision, stream) in &mut streams {
        let relevant = |name: &str| {
            matches!(
                name,
                "server_role_updated" | "server_role_created" | "server_person_permissions_set"
            )
        };
        let mut count = 0;
        while count < 3 {
            let (_, event) = stream.event().await;
            if relevant(event.name()) {
                count += 1;
            }
        }
        let mut seen = Vec::new();
        for text in &stream.raw {
            let message: Value = serde_json::from_str(text).unwrap();
            for event in message["events"].as_array().into_iter().flatten() {
                let payload = event["event"].clone();
                let name = payload["type"].as_str().unwrap_or_default().to_owned();
                if relevant(&name) {
                    seen.push((name, payload));
                }
            }
        }
        assert_eq!(seen.len(), 3, "{seen:?}");
        for (name, payload) in seen {
            if *revision == Some(EVENT_REVISION) {
                assert!(
                    payload.to_string().contains("soundboard"),
                    "{name}: {payload}"
                );
                continue;
            }
            let frozen: FrozenEvent = serde_json::from_value(payload.clone())
                .unwrap_or_else(|error| panic!("{revision:?} {name}: {error}: {payload}"));
            match frozen {
                FrozenEvent::RoleUpdated { role: updated } => {
                    assert_eq!(updated.id, role);
                    assert_eq!(updated.permissions, [Frozen::ApproveJoinRequests]);
                }
                FrozenEvent::RoleCreated { role: created } => {
                    assert!(created.permissions.is_empty());
                }
                FrozenEvent::PersonSet {
                    account_id,
                    allow,
                    deny,
                } => {
                    assert_eq!(account_id, member.account_id);
                    assert!(allow.is_empty());
                    assert_eq!(deny, [Frozen::BanMembers]);
                }
            }
        }
    }
}

async fn stored_bits(server: &TestServer, statement: &str, id: uuid::Uuid) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(statement.to_owned()))
        .bind(id)
        .fetch_one(&server.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_whole_list_of_an_earlier_writer_keeps_the_newer_permissions() {
    let Scene {
        server,
        owner,
        member,
        role,
    } = scene().await;
    let bits = |permissions: &[ServerPermission]| {
        i64::try_from(
            permissions
                .iter()
                .copied()
                .collect::<ServerPermissions>()
                .bits(),
        )
        .unwrap()
    };
    let role_bits = "select permissions from server_roles where id = $1";
    let allow_bits = "select allow from server_person_overrides where account_id = $1";
    let deny_bits = "select deny from server_person_overrides where account_id = $1";

    // The person rule holds the newer permission in its deny, then in its allow.
    for (revision, denied) in [
        (None, true),
        (Some(26), true),
        (None, false),
        (Some(26), false),
    ] {
        let newer = json!(["manage_soundboard"]);
        let (allow, deny) = if denied {
            (json!(["ban_members"]), newer)
        } else {
            (newer, json!(["ban_members"]))
        };
        server
            .put(
                &owner,
                &format!("/api/v1/accounts/{}/server-permissions", member.account_id),
                &json!({ "allow": allow, "deny": deny }),
            )
            .await
            .ok::<ServerPersonPermissions>(StatusCode::OK);
        as_reader(
            &server,
            &owner,
            Method::PATCH,
            &format!("/api/v1/server-roles/{role}"),
            Some(json!({ "permissions": ["approve_join_requests"] })),
            revision,
        )
        .await
        .ok::<Value>(StatusCode::OK);
        assert_eq!(
            stored_bits(&server, role_bits, role.as_uuid()).await,
            bits(&[
                ServerPermission::ApproveJoinRequests,
                ServerPermission::ManageSoundboard,
            ])
        );
        as_reader(
            &server,
            &owner,
            Method::PUT,
            &format!("/api/v1/accounts/{}/server-permissions", member.account_id),
            Some(json!({ "allow": ["create_invites"], "deny": [] })),
            revision,
        )
        .await
        .ok::<Value>(StatusCode::OK);
        let account = member.account_id.as_uuid();
        let mut allowed = vec![ServerPermission::CreateInvites];
        let mut refused = Vec::new();
        if denied {
            refused.push(ServerPermission::ManageSoundboard);
        } else {
            allowed.push(ServerPermission::ManageSoundboard);
        }
        assert_eq!(
            stored_bits(&server, allow_bits, account).await,
            bits(&allowed)
        );
        assert_eq!(
            stored_bits(&server, deny_bits, account).await,
            bits(&refused)
        );
        // A new role and a change of the structure take no newer permission from it.
        let created: Value = as_reader(
            &server,
            &owner,
            Method::POST,
            "/api/v1/server-roles",
            Some(json!({ "name": "Old", "permissions": ["manage_soundboard", "ban_members"] })),
            revision,
        )
        .await
        .ok(StatusCode::CREATED);
        let created = uuid::Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
        assert_eq!(
            stored_bits(&server, role_bits, created).await,
            bits(&[ServerPermission::BanMembers])
        );
        let structure: Value = read(&server, &owner, "/api/v1/structure", revision).await;
        let changes = json!({
            "revision": structure["revision"],
            "changes": [
                { "change": "update_server_role", "id": role,
                  "permissions": ["create_invites"] },
                { "change": "create_server_role", "id": uuid::Uuid::now_v7(),
                  "name": "Structured", "permissions": ["manage_soundboard"] },
            ],
        });
        as_reader(
            &server,
            &owner,
            Method::POST,
            "/api/v1/structure/changes",
            Some(changes),
            revision,
        )
        .await
        .ok::<Value>(StatusCode::OK);
        assert_eq!(
            stored_bits(&server, role_bits, role.as_uuid()).await,
            bits(&[
                ServerPermission::CreateInvites,
                ServerPermission::ManageSoundboard,
            ])
        );
        let structured: i64 = sqlx::query_scalar(
            "select permissions from server_roles where name = 'Structured' order by created_at desc limit 1",
        )
        .fetch_one(&server.db)
        .await
        .unwrap();
        assert_eq!(structured, 0);
        sqlx::query("delete from server_roles where name in ('Old', 'Structured')")
            .execute(&server.db)
            .await
            .unwrap();
        // The role holds the newer permission again for the next writer.
        server
            .patch(
                &owner,
                &format!("/api/v1/server-roles/{role}"),
                &json!({ "permissions": ["create_invites", "manage_soundboard"] }),
            )
            .await
            .ok::<ServerRole>(StatusCode::OK);
    }

    // A writer of this revision replaces every permission.
    server
        .patch(
            &owner,
            &format!("/api/v1/server-roles/{role}"),
            &json!({ "permissions": ["create_invites"] }),
        )
        .await
        .ok::<ServerRole>(StatusCode::OK);
    assert_eq!(
        stored_bits(&server, role_bits, role.as_uuid()).await,
        bits(&[ServerPermission::CreateInvites])
    );
}
