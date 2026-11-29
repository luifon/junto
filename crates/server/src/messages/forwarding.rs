use junto_protocol::{
    error::ErrorCode,
    ids::MessageId,
    message::{Block, Document, Inline, Message},
    origin::Origin,
};
use sqlx::PgConnection;

use super::{Purpose, compat, document, uploads};
use crate::{
    access::Access,
    error::{ApiError, ApiResult},
    state::AppState,
};

fn freeze(nodes: &mut [Inline], labels: &compat::Labels) {
    for node in nodes {
        if let Some(text) = compat::reference(node, labels) {
            *node = Inline::Text {
                text,
                marks: vec![],
            };
        } else if let Inline::Spoiler { content } = node {
            freeze(content, labels);
        }
    }
}

async fn frozen(
    connection: &mut PgConnection,
    access: &Access,
    mut document: Document,
    author: Option<&Message>,
) -> ApiResult<Document> {
    let mut labels = compat::labels(connection, access, std::slice::from_ref(&document)).await?;
    if let Some((id, name)) =
        author.and_then(|message| message.author_id.zip(message.author_name.as_ref()))
    {
        labels.accounts.insert(id, name.clone());
    }
    for block in &mut document.blocks {
        match block {
            Block::Heading { content, .. }
            | Block::Small { content }
            | Block::Paragraph { content }
            | Block::Quote { content } => freeze(content, &labels),
            Block::List { items, .. } => {
                for item in items {
                    freeze(item, &labels);
                }
            }
            Block::Checklist { items } => {
                for item in items {
                    freeze(&mut item.content, &labels);
                }
            }
            _ => {}
        }
    }
    document::validate(&document)?;
    Ok(document)
}

pub async fn prepare(
    connection: &mut PgConnection,
    app: &AppState,
    access: &Access,
    document: &Document,
) -> ApiResult<(Document, Option<Message>)> {
    let Some((server, id)) = origin(document).map(|(server, id)| (server.clone(), id)) else {
        return Ok((document.clone(), None));
    };
    if !app.config.public_origins.contains(&server) {
        return Err(other_server());
    }
    let (_, source) = super::get(
        connection,
        access,
        id,
        Purpose::Live(app.streams.live_since(
            access.account_id,
            access.device_id,
            access.session_id,
        )),
    )
    .await?;
    if source.deleted || source.document.is_none() {
        return Err(ApiError::not_found());
    }
    let mut blocks = vec![Block::Forward {
        server,
        message_id: id,
        verified: true,
    }];
    // The comment of a forward that is forwarded again stays above its content: it is
    // part of that message (ADR 0408). Its references are frozen with the rest.
    blocks.extend(
        source
            .comment
            .iter()
            .chain(source.document.iter())
            .flat_map(Document::content_blocks)
            .cloned(),
    );
    if source.files_removed_by_retention && blocks.len() <= 100 {
        blocks.push(Block::Paragraph {
            content: vec![Inline::Text {
                text:
                    "Files of this message were removed after the retention time of this workspace."
                        .into(),
                marks: vec![],
            }],
        });
    }
    let copied = Document { blocks };
    Ok((
        frozen(connection, access, copied, Some(&source)).await?,
        Some(source),
    ))
}

fn other_server() -> ApiError {
    ApiError::new(
        ErrorCode::ForwardFromOtherServer,
        "a message is forwarded only to a place on its own server",
    )
}

fn origin(document: &Document) -> Option<(&Origin, MessageId)> {
    document.blocks.iter().find_map(|block| match block {
        Block::Forward {
            server, message_id, ..
        } => Some((server, *message_id)),
        _ => None,
    })
}

/// The document of an edit. An edit keeps the forward origin of another server that the
/// stored message holds, and cannot add one (ADR 0408).
pub async fn edited(
    connection: &mut PgConnection,
    app: &AppState,
    access: &Access,
    stored: Option<&Document>,
    document: &Document,
) -> ApiResult<Document> {
    let Some((server, id)) = origin(document) else {
        return Ok(document.clone());
    };
    if !app.config.public_origins.contains(server) && stored.and_then(origin) != Some((server, id))
    {
        return Err(other_server());
    }
    let mut document = document.clone();
    for block in &mut document.blocks {
        if let Block::Forward { verified, .. } = block {
            *verified = false;
        }
    }
    frozen(connection, access, document, None).await
}

pub async fn verify_files(
    connection: &mut PgConnection,
    source: &Message,
    copy: MessageId,
) -> ApiResult<()> {
    let actual = uploads::of_messages(connection, &[copy])
        .await?
        .remove(&copy)
        .unwrap_or_default();
    let same = actual.len() == source.attachments.len()
        && actual
            .iter()
            .zip(&source.attachments)
            .all(|(actual, source)| {
                actual.name == source.name
                    && actual.bytes == source.bytes
                    && actual.sha256 == source.sha256
            });
    if !same {
        return Err(ApiError::invalid(
            "forwarded files must match the source snapshot",
        ));
    }
    Ok(())
}

/// The comment of a forward as the server stores it (ADR 0408): only with a document that
/// holds a forward origin, an ordinary document of at most 16 KiB without an origin of its
/// own. A comment without content is no comment.
pub fn comment(document: &Document, comment: Option<&Document>) -> ApiResult<Option<Document>> {
    let Some(comment) = comment else {
        return Ok(None);
    };
    if comment.blocks.is_empty() {
        return Ok(None);
    }
    if document.forward_origins() == 0 {
        return Err(ApiError::invalid("a comment belongs to a forward"));
    }
    if comment.forward_origins() > 0 {
        return Err(ApiError::invalid("a comment has no forward origin"));
    }
    let bytes = serde_json::to_vec(comment).map_err(|error| ApiError::internal(&error))?;
    if bytes.len() > junto_protocol::message::MAX_COMMENT_BYTES {
        return Err(ApiError::invalid("a comment has at most 16 KiB"));
    }
    super::document::validate(comment)?;
    Ok(super::document::has_content(comment).then(|| comment.clone()))
}
