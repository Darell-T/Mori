use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;

use axum::extract::{FromRequestParts, Request, State};
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use hmac::{Hmac, Mac};
use kratos_protocol::routes::HEALTH;
use kratos_protocol::{CLIENT_TOKEN_FILE, ThreadId};
use sha2::Sha256;

use super::ApiError;
use super::json::discard;

const AGENT_KEY_PREFIX: &str = "kratos-agent:";

#[derive(Clone)]
pub struct ClientToken(Arc<str>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum KeyHolder {
    User,
    Agent(ThreadId),
}

impl<S: Sync> FromRequestParts<S> for KeyHolder {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get()
            .cloned()
            .ok_or_else(ApiError::unauthorized)
    }
}

impl std::fmt::Debug for ClientToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ClientToken([redacted])")
    }
}

impl ClientToken {
    pub fn issue(home: &Path) -> io::Result<ClientToken> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(io::Error::other)?;
        let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let partial = home.join(format!("{CLIENT_TOKEN_FILE}.partial"));
        let _ = std::fs::remove_file(&partial);
        let mut file = super::private_file::create(&partial)?;
        file.write_all(token.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&partial, home.join(CLIENT_TOKEN_FILE))?;
        Ok(ClientToken(token.into()))
    }

    pub fn read(home: &Path) -> io::Result<ClientToken> {
        let token = std::fs::read_to_string(home.join(CLIENT_TOKEN_FILE))?;
        Ok(ClientToken(token.trim().into()))
    }

    pub fn agent_key(&self, thread_id: &ThreadId) -> String {
        let mut signer = Hmac::<Sha256>::new_from_slice(self.0.as_bytes())
            .expect("HMAC takes a secret of any length");
        signer.update(thread_id.as_str().as_bytes());
        let signature = signer.finalize().into_bytes();
        format!("{AGENT_KEY_PREFIX}{thread_id}:{signature:x}")
    }

    fn holder_of(&self, presented: &[u8]) -> Option<KeyHolder> {
        if is_same_secret(presented, self.0.as_bytes()) {
            return Some(KeyHolder::User);
        }
        let (thread_id, _signature) = std::str::from_utf8(presented)
            .ok()?
            .strip_prefix(AGENT_KEY_PREFIX)?
            .rsplit_once(':')?;
        let thread_id = ThreadId::new(thread_id.to_owned());
        is_same_secret(presented, self.agent_key(&thread_id).as_bytes())
            .then_some(KeyHolder::Agent(thread_id))
    }
}

fn is_same_secret(presented: &[u8], expected: &[u8]) -> bool {
    presented.len() == expected.len()
        && presented
            .iter()
            .zip(expected)
            .fold(0u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}

pub(super) async fn require_client_token(
    State(token): State<ClientToken>,
    mut request: Request,
    next: Next,
) -> Response {
    let holder = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.as_bytes().strip_prefix(b"Bearer "))
        .and_then(|presented| token.holder_of(presented));
    if let Some(holder) = holder {
        request.extensions_mut().insert(holder);
        return next.run(request).await;
    }
    if request.uri().path() == HEALTH {
        return next.run(request).await;
    }
    discard(request.into_body()).await;
    ApiError::unauthorized().into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_token_replaces_the_file_and_only_an_exact_match_passes() {
        let home = tempfile::tempdir().unwrap();
        let first = ClientToken::issue(home.path()).unwrap();
        let second = ClientToken::issue(home.path()).unwrap();

        let stored = std::fs::read_to_string(home.path().join(CLIENT_TOKEN_FILE)).unwrap();
        assert_eq!(stored.len(), 64);
        assert_eq!(stored, &*second.0);
        assert_ne!(first.0, second.0);
        assert_eq!(second.holder_of(stored.as_bytes()), Some(KeyHolder::User));
        assert_eq!(second.holder_of(&stored.as_bytes()[..63]), None);
        assert_eq!(second.holder_of(first.0.as_bytes()), None);
        assert!(
            !home
                .path()
                .join(format!("{CLIENT_TOKEN_FILE}.partial"))
                .exists()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(home.path().join(CLIENT_TOKEN_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn an_agent_key_proves_only_its_own_thread_until_the_engine_restarts() {
        let home = tempfile::tempdir().unwrap();
        let token = ClientToken::issue(home.path()).unwrap();
        let [mine, other] = ["mine", "other"].map(|id| ThreadId::new(id.to_owned()));
        let key = token.agent_key(&mine);

        assert_eq!(
            token.holder_of(key.as_bytes()),
            Some(KeyHolder::Agent(mine.clone()))
        );
        assert!(!key.contains(&*token.0));
        let (_, signature) = key.rsplit_once(':').unwrap();
        for forged in [
            key.replace("mine", "other"),
            key.replace(AGENT_KEY_PREFIX, ""),
            key[..key.len() - 1].to_owned(),
            format!("{key}0"),
            signature.to_owned(),
            AGENT_KEY_PREFIX.to_owned(),
            format!("{AGENT_KEY_PREFIX}mine:"),
        ] {
            assert_eq!(token.holder_of(forged.as_bytes()), None, "{forged}");
        }
        assert_ne!(
            signature,
            token.agent_key(&other).rsplit_once(':').unwrap().1
        );

        let restarted = ClientToken::issue(home.path()).unwrap();
        assert_eq!(restarted.holder_of(key.as_bytes()), None);
    }

    #[test]
    fn debug_output_does_not_reveal_the_token() {
        let home = tempfile::tempdir().unwrap();
        let token = ClientToken::issue(home.path()).unwrap();
        assert!(!format!("{token:?}").contains(&*token.0));
    }
}
