//! The routes of the soundboard of the server (ADR 0524).

use junto_protocol::ids::{SoundId, SoundPlayId};
use junto_protocol::soundboard::{
    ChangeServerSound, LARGEST_FILE_BYTES, PlaySound, ServerSound, SoundPlayed,
};

use super::client::read_json;
use super::error::ApiError;
use super::session::ServerApi;
use super::transport::{Method, RequestBody};
use crate::secret::SecretBytes;

fn sound_of(sound_id: SoundId) -> String {
    format!("/server/sounds/{sound_id}")
}

impl ServerApi {
    /// Every sound of the soundboard of the server, the oldest first. The caller holds
    /// "use soundboard" or "manage soundboard".
    pub async fn server_sounds(&self) -> Result<Vec<ServerSound>, ApiError> {
        self.get("/server/sounds".to_owned()).await
    }

    /// Asks to play a sound in the call of this device (ADR 0524). The client sends the
    /// sound only after this answer; a refusal carries the reason of the server.
    pub async fn play_sound(&self, request: &PlaySound) -> Result<SoundPlayed, ApiError> {
        self.send(Method::Post, "/call/sound".to_owned(), request)
            .await
    }

    /// Ends a play of this account. A play that has ended already changes nothing.
    pub async fn stop_sound(&self, play_id: SoundPlayId) -> Result<(), ApiError> {
        self.act(Method::Delete, format!("/call/sound/{play_id}"))
            .await
    }

    /// The file of one sound. An answer larger than a canonical file is refused; the caller
    /// checks its SHA-256 and its form.
    pub async fn server_sound_file(&self, sound_id: SoundId) -> Result<Vec<u8>, ApiError> {
        let path = format!("{}/file", sound_of(sound_id));
        let response = self
            .call(Method::GetSoundFile, path, Vec::new(), None)
            .await?;
        if response.body.len() > LARGEST_FILE_BYTES {
            return Err(ApiError::InvalidResponse {
                status: response.status,
                reason: "the file of a sound is larger than a sound can be",
            });
        }
        Ok(response.body.to_vec())
    }

    /// Adds a file of the canonical form. The caller holds "manage soundboard".
    pub async fn add_server_sound(
        &self,
        file: Vec<u8>,
        name: &str,
        emoji: Option<&str>,
    ) -> Result<ServerSound, ApiError> {
        let mut query = vec![("name", name.to_owned())];
        if let Some(emoji) = emoji {
            query.push(("emoji", emoji.to_owned()));
        }
        let body = RequestBody::sound(SecretBytes::from_vec(file));
        let response = self
            .call(Method::Post, "/server/sounds".to_owned(), query, Some(body))
            .await?;
        read_json(&response)
    }

    /// Changes the name or the emoji of a sound. The caller holds "manage soundboard".
    pub async fn change_server_sound(
        &self,
        sound_id: SoundId,
        change: &ChangeServerSound,
    ) -> Result<ServerSound, ApiError> {
        self.send(Method::Patch, sound_of(sound_id), change).await
    }

    /// Removes a sound. The caller holds "manage soundboard".
    pub async fn remove_server_sound(&self, sound_id: SoundId) -> Result<(), ApiError> {
        self.act(Method::Delete, sound_of(sound_id)).await
    }
}

/// A server in memory that answers the routes of the soundboard, for the tests of the API
/// calls and of the cache.
#[cfg(test)]
pub(crate) mod fake {
    use std::sync::{Arc, Mutex};

    use junto_protocol::ids::{ServerId, SoundId};
    use junto_protocol::soundboard::{AddServerSound, ChangeServerSound, ServerSound};
    use sha2::{Digest, Sha256};

    use crate::address::ServerAddress;
    use crate::api::{
        ApiClient, HttpRequest, HttpResponse, Method, RetryPolicy, ServerApi, Transport,
        TransportError, TransportErrorKind, TransportFuture,
    };
    use crate::secret::SecretToken;
    use crate::version::SupportedVersions;

    /// How a download fails in place of its answer.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Failure {
        /// An answer of this status without an error body.
        Status(u16),
        /// A connection cut after the request was sent.
        Transport,
    }

    #[derive(Default)]
    pub(crate) struct State {
        pub(crate) sounds: Vec<(ServerSound, Vec<u8>)>,
        /// The paths of the downloads, in order.
        pub(crate) downloads: Vec<String>,
        /// The next downloads answer these bytes in place of the file.
        pub(crate) garbled: Vec<Vec<u8>>,
        /// The next downloads fail in these ways, before `garbled` is used.
        pub(crate) failing: Vec<Failure>,
        pub(crate) requests: Vec<(Method, String, Option<String>)>,
        /// The answers held until the test adds a permit, by the end of their path.
        pub(crate) held: Vec<(String, Arc<tokio::sync::Semaphore>)>,
    }

    #[derive(Clone, Default)]
    pub(crate) struct SoundServer(pub(crate) Arc<Mutex<State>>);

    pub(crate) fn sha256(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    impl SoundServer {
        pub(crate) fn add(&self, name: &str, file: Vec<u8>) -> ServerSound {
            let sound = ServerSound {
                id: SoundId::generate(),
                name: name.to_owned(),
                emoji: None,
                duration_ms: junto_protocol::soundboard::validate(&file)
                    .map(|canonical| canonical.duration_ms())
                    .unwrap_or(0),
                size: file.len() as u32,
                sha256: sha256(&file),
            };
            self.state().sounds.push((sound.clone(), file));
            sound
        }

        pub(crate) fn remove(&self, sound_id: SoundId) {
            self.state()
                .sounds
                .retain(|(sound, _)| sound.id != sound_id);
        }

        /// The next request whose path ends with `path` is answered at once, as
        /// `FakeServer::hold_answer` does, and its answer arrives when the test adds a
        /// permit to the returned semaphore.
        pub(crate) fn hold_answer(&self, path: &str) -> Arc<tokio::sync::Semaphore> {
            let permits = Arc::new(tokio::sync::Semaphore::new(0));
            self.state().held.push((path.to_owned(), permits.clone()));
            permits
        }

        pub(crate) fn state(&self) -> std::sync::MutexGuard<'_, State> {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }

        pub(crate) fn api(&self, server_id: ServerId) -> ServerApi {
            ApiClient::new(
                Arc::new(self.clone()),
                ServerAddress::parse("sounds.example.test").unwrap(),
                server_id,
                SupportedVersions::THIS_BUILD.negotiate(&[1]).unwrap(),
                RetryPolicy::default(),
            )
            .with_token(SecretToken::new("jst_test".to_owned()))
        }

        fn answer(&self, request: &HttpRequest) -> Result<(u16, Vec<u8>), TransportError> {
            let mut state = self.state();
            let path = request
                .url
                .path()
                .strip_prefix("/api/v1/server/sounds")
                .unwrap_or("?")
                .to_owned();
            state.requests.push((
                request.method,
                request.url.path().to_owned(),
                request.url.query().map(str::to_owned),
            ));
            let missing = (
                404,
                br#"{"error":{"code":"not_found","message":"no"}}"#.to_vec(),
            );
            let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
            Ok(match (request.method, parts.as_slice()) {
                (Method::Get, []) => {
                    let list: Vec<ServerSound> = state
                        .sounds
                        .iter()
                        .map(|(sound, _)| sound.clone())
                        .collect();
                    json(&list)
                }
                (Method::GetSoundFile, [id, "file"]) => {
                    state.downloads.push(path.clone());
                    if !state.failing.is_empty() {
                        return match state.failing.remove(0) {
                            Failure::Status(status) => Ok((status, b"unavailable".to_vec())),
                            Failure::Transport => Err(TransportError::new(
                                TransportErrorKind::Interrupted,
                                "the connection was cut",
                            )),
                        };
                    }
                    let found = state
                        .sounds
                        .iter()
                        .find(|(sound, _)| sound.id.to_string() == *id)
                        .map(|(_, file)| file.clone());
                    match found {
                        Some(file) if state.garbled.is_empty() => (200, file),
                        Some(_) => (200, state.garbled.remove(0)),
                        None => missing,
                    }
                }
                (Method::Post, []) => {
                    let value = |name: &str| {
                        request
                            .url
                            .query_pairs()
                            .find(|(key, _)| key == name)
                            .map(|(_, value)| value.into_owned())
                    };
                    let query = AddServerSound {
                        name: value("name").unwrap_or_default(),
                        emoji: value("emoji"),
                    };
                    let file = request
                        .body
                        .as_ref()
                        .map(|body| body.as_slice().to_vec())
                        .unwrap_or_default();
                    drop(state);
                    let mut sound = self.add(&query.name, file);
                    sound.emoji = query.emoji;
                    let mut state = self.state();
                    if let Some(last) = state.sounds.last_mut() {
                        last.0 = sound.clone();
                    }
                    (201, serde_json::to_vec(&sound).unwrap())
                }
                (Method::Patch, [id]) => {
                    let change: ChangeServerSound = request
                        .body
                        .as_ref()
                        .map(|body| serde_json::from_slice(body.as_slice()).unwrap())
                        .unwrap_or_default();
                    match state
                        .sounds
                        .iter_mut()
                        .find(|(sound, _)| sound.id.to_string() == *id)
                    {
                        Some((sound, _)) => {
                            if let Some(name) = change.name {
                                sound.name = name;
                            }
                            if let Some(emoji) = change.emoji {
                                sound.emoji = emoji;
                            }
                            json(&sound.clone())
                        }
                        None => missing,
                    }
                }
                (Method::Delete, [id]) => {
                    let before = state.sounds.len();
                    state
                        .sounds
                        .retain(|(sound, _)| sound.id.to_string() != *id);
                    if state.sounds.len() == before {
                        missing
                    } else {
                        (204, Vec::new())
                    }
                }
                _ => missing,
            })
        }
    }

    fn json<T: serde::Serialize>(value: &T) -> (u16, Vec<u8>) {
        (200, serde_json::to_vec(value).unwrap_or_default())
    }

    impl Transport for SoundServer {
        fn send(&self, request: HttpRequest) -> TransportFuture {
            let answer = self.answer(&request);
            let held = {
                let mut state = self.state();
                let path = request.url.path();
                state
                    .held
                    .iter()
                    .position(|(end, _)| path.ends_with(end.as_str()))
                    .map(|index| state.held.remove(index).1)
            };
            Box::pin(async move {
                if let Some(permits) = held {
                    let _ = permits.acquire().await;
                }
                let (status, body) = answer?;
                Ok(HttpResponse {
                    status,
                    retry_after: None,
                    body: body.into(),
                    receipt: crate::api::Receipt::NotStated,
                })
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use junto_protocol::ids::{ServerId, SoundId};
    use junto_protocol::soundboard::{ChangeServerSound, encode};

    use super::fake::{SoundServer, sha256};
    use crate::api::{ApiError, Method};

    #[tokio::test]
    async fn the_sounds_are_listed_and_their_files_downloaded() {
        let server = SoundServer::default();
        let first = server.add("Drum", encode(&[1, 2, 3]));
        let second = server.add("Bell", encode(&[4; 480]));
        let api = server.api(ServerId::generate());
        assert_eq!(api.server_sounds().await.unwrap(), [first.clone(), second]);
        let file = api.server_sound_file(first.id).await.unwrap();
        assert_eq!(file, encode(&[1, 2, 3]));
        assert_eq!(sha256(&file), first.sha256);
        assert!(api.server_sound_file(SoundId::generate()).await.is_err());
        let requests = server.state().requests.clone();
        assert_eq!(requests[0].1, "/api/v1/server/sounds");
        assert_eq!(
            requests[1].1,
            format!("/api/v1/server/sounds/{}/file", first.id)
        );
    }

    #[tokio::test]
    async fn a_download_larger_than_a_canonical_file_is_refused() {
        let server = SoundServer::default();
        let sound = server.add("Drum", encode(&[1; 480]));
        server
            .state()
            .garbled
            .push(vec![0; junto_protocol::soundboard::LARGEST_FILE_BYTES + 1]);
        let api = server.api(ServerId::generate());
        assert!(matches!(
            api.server_sound_file(sound.id).await,
            Err(ApiError::InvalidResponse { .. })
        ));
    }

    #[tokio::test]
    async fn a_sound_is_added_changed_and_removed() {
        let server = SoundServer::default();
        let api = server.api(ServerId::generate());
        let added = api
            .add_server_sound(encode(&[7; 480]), "Air horn", Some("📯"))
            .await
            .unwrap();
        assert_eq!(added.name, "Air horn");
        assert_eq!(added.emoji.as_deref(), Some("📯"));
        assert_eq!(server.state().sounds[0].1, encode(&[7; 480]));
        let (method, path, query) = server.state().requests[0].clone();
        assert_eq!(method, Method::Post);
        assert_eq!(path, "/api/v1/server/sounds");
        let query = query.unwrap();
        assert!(query.contains("name=Air+horn") || query.contains("name=Air%20horn"));
        assert!(query.contains("emoji="));

        let change = ChangeServerSound {
            name: Some("Horn".to_owned()),
            emoji: Some(None),
            replaces: None,
        };
        let changed = api.change_server_sound(added.id, &change).await.unwrap();
        assert_eq!((changed.name.as_str(), changed.emoji), ("Horn", None));
        assert_eq!(server.state().requests[1].0, Method::Patch);

        api.remove_server_sound(added.id).await.unwrap();
        assert!(server.state().sounds.is_empty());
        assert_eq!(server.state().requests[2].0, Method::Delete);
        assert!(api.remove_server_sound(added.id).await.is_err());
    }

    /// What a server on 127.0.0.1 read of the one request that it answered: its request line
    /// and the values of its `Accept` header.
    struct OnTheWire {
        request_line: String,
        accepted: Vec<String>,
    }

    /// A server on 127.0.0.1 that answers one request with `status`, `content_type` and
    /// `body`, and returns what it read of the request.
    fn on_the_wire(
        status: &'static str,
        content_type: Option<&'static str>,
        body: &'static [u8],
        ask: impl AsyncFnOnce(super::ServerApi),
    ) -> OnTheWire {
        use std::io::{BufRead, BufReader, Write};

        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let recorder = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut accepted = Vec::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let line = line.trim_end();
                if line.is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("accept")
                {
                    accepted.push(value.trim().to_owned());
                }
            }
            let mut stream = stream;
            let content_type = content_type
                .map(|value| format!("Content-Type: {value}\r\n"))
                .unwrap_or_default();
            write!(
                stream,
                "HTTP/1.1 {status}\r\n{content_type}Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
            OnTheWire {
                request_line: request_line.trim_end().to_owned(),
                accepted,
            }
        });
        let api = crate::api::ApiClient::new(
            std::sync::Arc::new(crate::api::ReqwestTransport::new().unwrap()),
            crate::address::ServerAddress::parse(&format!("http://127.0.0.1:{port}")).unwrap(),
            ServerId::generate(),
            crate::version::SupportedVersions::THIS_BUILD
                .negotiate(&[1])
                .unwrap(),
            crate::api::RetryPolicy::default(),
        )
        .with_token(crate::secret::SecretToken::new("jst_test".to_owned()));
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(ask(api));
        recorder.join().unwrap()
    }

    /// The value of the one `Accept` header of a request that returned `body`.
    fn accepted_on_the_wire(
        body: &'static [u8],
        ask: impl AsyncFnOnce(super::ServerApi),
    ) -> String {
        let read = on_the_wire("200 OK", None, body, ask);
        assert_eq!(read.accepted.len(), 1, "{:?}", read.accepted);
        read.accepted[0].clone()
    }

    #[test]
    fn the_download_of_the_file_of_a_sound_asks_for_a_sound_or_an_error_on_the_wire() {
        let accepted = accepted_on_the_wire(b"RIFF", async |api| {
            assert_eq!(
                api.server_sound_file(SoundId::generate()).await.unwrap(),
                b"RIFF"
            );
        });
        assert_eq!(accepted, "audio/wav, application/json");
    }

    #[test]
    fn a_file_of_a_sound_is_read_with_its_type_from_a_get_of_its_path() {
        let sound = SoundId::generate();
        let read = on_the_wire("200 OK", Some("audio/wav"), b"RIFF0000WAVE", async |api| {
            assert_eq!(api.server_sound_file(sound).await.unwrap(), b"RIFF0000WAVE");
        });
        assert_eq!(
            read.request_line,
            format!("GET /api/v1/server/sounds/{sound}/file HTTP/1.1")
        );
        assert_eq!(read.accepted, ["audio/wav, application/json"]);
    }

    #[test]
    fn an_error_of_the_api_is_read_from_the_download_of_the_file_of_a_sound() {
        let sound = SoundId::generate();
        let read = on_the_wire(
            "404 Not Found",
            Some("application/json"),
            br#"{"error":{"code":"not_found","message":"no such sound"}}"#,
            async |api| match api.server_sound_file(sound).await {
                Err(ApiError::Rejected(rejection)) => {
                    assert_eq!(rejection.code, junto_protocol::error::ErrorCode::NotFound);
                    assert_eq!(rejection.status, 404);
                    assert_eq!(rejection.message, "no such sound");
                }
                other => panic!("{other:?}"),
            },
        );
        assert_eq!(
            read.request_line,
            format!("GET /api/v1/server/sounds/{sound}/file HTTP/1.1")
        );
        assert_eq!(read.accepted, ["audio/wav, application/json"]);
    }
    #[test]
    fn a_list_of_the_sounds_asks_for_what_every_request_asks_for_on_the_wire() {
        let accepted = accepted_on_the_wire(b"[]", async |api| {
            assert!(api.server_sounds().await.unwrap().is_empty());
        });
        assert_eq!(
            accepted,
            "application/json, image/png, image/jpeg, image/webp"
        );
    }
}
