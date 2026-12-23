//! Users, sessions, and who may do what.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, anyhow};
use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use imago_protocol::time::DAY_MS;
use imago_protocol::{LoginRequest, LoginResponse};
use tokio::sync::Semaphore;

use crate::AppState;
use crate::error::{Error, Result};
use crate::files::safe_name;
use crate::store::{Session, Store, UserRow, hash, hex, now_ms};

pub const COOKIE: &str = "imago_session";
/// A device that has not been used for this long has to sign in again.
const SESSION_MS: i64 = 180 * DAY_MS;
pub const COOKIE_AGE_S: i64 = SESSION_MS / 1000;
const MIN_PASSWORD: usize = 8;

/// 256 bits from the operating system, in hexadecimal.
pub fn random_token() -> anyhow::Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow!("no randomness: {e}"))?;
    Ok(hex(&bytes))
}

pub fn random_id() -> anyhow::Result<String> {
    Ok(random_token()?[..24].to_owned())
}

/// Password checks are slow on purpose, and each uses 19 MiB. One at a time
/// limits both what an attacker can guess and what they can exhaust.
pub struct Logins {
    turn: Semaphore,
    /// Checked when there is no such user, so that the time taken does not say so.
    decoy: String,
}

impl Logins {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self { turn: Semaphore::new(1), decoy: hash_blocking(&random_token()?)? })
    }

    async fn verify(&self, password: String, stored: Option<String>) -> anyhow::Result<bool> {
        let _turn = self.turn.acquire().await?;
        let exists = stored.is_some();
        let stored = stored.unwrap_or_else(|| self.decoy.clone());
        let matches = tokio::task::spawn_blocking(move || -> anyhow::Result<bool> {
            let parsed =
                PasswordHash::new(&stored).map_err(|e| anyhow!("a stored password is damaged: {e}"))?;
            Ok(Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok())
        })
        .await??;
        Ok(matches && exists)
    }
}

fn hash_blocking(password: &str) -> anyhow::Result<String> {
    let hash = Argon2::default().hash_password(password.as_bytes()).map_err(|e| anyhow!("hashing: {e}"))?;
    Ok(hash.to_string())
}

pub async fn hash_password(password: String) -> Result<String> {
    if password.chars().count() < MIN_PASSWORD {
        return Err(Error::bad_request(format!("A password has at least {MIN_PASSWORD} characters.")));
    }
    Ok(tokio::task::spawn_blocking(move || hash_blocking(&password)).await??)
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

pub fn user_by_name(store: &Store, name: &str) -> Option<Arc<UserRow>> {
    store.users.find(|u| same_name(&u.name, name.trim()))
}

pub async fn create_user(store: &Store, name: &str, password: String, admin: bool) -> Result<UserRow> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err(Error::bad_request("A user's name has 1 to 64 characters."));
    }
    let id = random_id()?;
    // Two names can make the same directory.
    let mut folder = safe_name(name);
    if store.users.find(|u| same_name(&u.folder, &folder)).is_some() || folder.starts_with('.') {
        folder = format!("user-{}", &id[..8]);
    }
    let password_hash = hash_password(password).await?;
    let user = UserRow { id, name: name.to_owned(), admin, password_hash, folder };
    if store.users.insert(user.clone(), |u| same_name(&u.name, name)).await?.is_some() {
        return Err(Error::bad_request("There is a user with that name already."));
    }
    Ok(user)
}

pub async fn login(app: &AppState, request: LoginRequest) -> Result<LoginResponse> {
    let user = user_by_name(&app.store, &request.username);
    let valid = app.logins.verify(request.password, user.as_ref().map(|u| u.password_hash.clone())).await?;
    let Some(user) = user.filter(|_| valid) else {
        tracing::warn!("failed sign-in");
        return Err(Error::Client(StatusCode::UNAUTHORIZED, "That name and password do not match.".into()));
    };
    let token = random_token()?;
    let now = now_ms();
    let old = app.store.sessions.select(|s| now - s.seen_at > SESSION_MS);
    app.store.sessions.delete(&old.iter().map(|s| s.id.clone()).collect::<Vec<_>>()).await?;
    let session = Session {
        id: hash(&[&token]),
        user_id: user.id.clone(),
        device: request.device.chars().take(100).collect(),
        created_at: now,
        seen_at: now,
    };
    app.store.sessions.insert(session, |_| false).await?;
    Ok(LoginResponse { user: user.public(), token })
}

/// Check a password a signed-in user has just typed again.
pub async fn confirm_password(app: &AppState, user: &UserRow, password: String) -> Result<()> {
    if app.logins.verify(password, Some(user.password_hash.clone())).await? {
        Ok(())
    } else {
        Err(Error::forbidden("That is not your current password."))
    }
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(COOKIE)?.strip_prefix('='))
}

/// `Secure` when the browser reached the proxy over HTTPS.
pub fn session_cookie(headers: &HeaderMap, token: &str, max_age_s: i64) -> String {
    let https = headers.get("x-forwarded-proto").is_some_and(|p| p == "https");
    let secure = if https { "; Secure" } else { "" };
    format!("{COOKIE}={token}; Path=/; Max-Age={max_age_s}; HttpOnly; SameSite=Strict{secure}")
}

/// A signed-in user.
pub struct Auth {
    pub user: Arc<UserRow>,
    pub session: String,
}

/// A signed-in administrator.
pub struct Admin(pub Auth);

impl FromRequestParts<AppState> for Auth {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, app: &AppState) -> Result<Self> {
        let bearer = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        let token = bearer.or_else(|| cookie(&parts.headers)).ok_or_else(Error::unauthorized)?;
        let session = app.store.sessions.get(&hash(&[token])).ok_or_else(Error::unauthorized)?;
        let now = now_ms();
        if now - session.seen_at > SESSION_MS {
            return Err(Error::unauthorized());
        }
        let user = app.store.users.get(&session.user_id).ok_or_else(Error::unauthorized)?;
        if now - session.seen_at > DAY_MS {
            app.store
                .sessions
                .update([session.id.as_str()], |s| {
                    s.seen_at = now;
                    true
                })
                .await?;
        }
        Ok(Self { user, session: session.id.clone() })
    }
}

impl FromRequestParts<AppState> for Admin {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, app: &AppState) -> Result<Self> {
        let auth = Auth::from_request_parts(parts, app).await?;
        if auth.user.admin {
            Ok(Self(auth))
        } else {
            Err(Error::forbidden("Only an administrator can do that."))
        }
    }
}

/// Create the administrator if there are no users yet.
pub async fn bootstrap(store: &Store, name: &str, password_file: Option<&Path>) -> anyhow::Result<()> {
    if !store.users.all().is_empty() {
        return Ok(());
    }
    let file = password_file.context(
        "there are no users yet: give --admin-password-file a file with a password for the administrator",
    )?;
    let password = crate::config::read_secret(file)?;
    let user = create_user(store, name, password, true).await.map_err(|e| match e {
        Error::Client(_, message) => anyhow!("{}: {message}", file.display()),
        Error::Internal(e) => e,
    })?;
    tracing::info!("created the administrator {:?}", user.name);
    Ok(())
}
