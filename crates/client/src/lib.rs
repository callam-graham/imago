//! A client for the Imago server, for the importer and the Android app.

use std::path::Path;

use imago_protocol::{
    Album, AlbumPatch, ApiError, Asset, AssetPatch, Batch, BatchAction, Bucket, Changed, CheckRequest,
    CheckResponse, Filter, Ids, LoginRequest, LoginResponse, NewAlbum, NewPerson, Person, SetFaces,
    SetMember, Tile, UploadQuery, Uploaded, User,
};
use reqwest::{Method, RequestBuilder, Response, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The session is over, or there never was one.
    #[error("{0}")]
    SignedOut(String),
    /// The server said no, and will again.
    #[error("{message}")]
    Refused { status: u16, message: String },
    /// Worth trying again later.
    #[error("the server cannot be reached: {0}")]
    Unreachable(String),
    #[error("reading {0}: {1}")]
    File(String, std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    /// `https://photos.example.org`, without a slash at the end.
    base: String,
    token: Option<String>,
}

fn unreachable(error: &reqwest::Error) -> Error {
    // The cause says more than reqwest does, and the address is left out.
    let mut text = String::new();
    let mut source: Option<&dyn std::error::Error> = std::error::Error::source(error);
    while let Some(error) = source {
        text = error.to_string();
        source = error.source();
    }
    Error::Unreachable(if text.is_empty() { error.to_string() } else { text })
}

impl Client {
    pub fn new(address: &str, token: Option<String>) -> Result<Self> {
        Self::build(reqwest::Client::builder(), address, token)
    }

    /// Trusts these certificate authorities (as DER), and no others. For Android,
    /// where only the app can ask the system for them.
    pub fn with_roots(address: &str, token: Option<String>, roots: &[Vec<u8>]) -> Result<Self> {
        // The system's store can have an odd one in it.
        let roots: Vec<_> = roots.iter().filter_map(|der| reqwest::Certificate::from_der(der).ok()).collect();
        Self::build(reqwest::Client::builder().tls_certs_only(roots), address, token)
    }

    fn build(builder: reqwest::ClientBuilder, address: &str, token: Option<String>) -> Result<Self> {
        let http = builder
            .user_agent(concat!("imago/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(std::time::Duration::from_secs(10))
            // Not for the whole: a video takes as long as it takes.
            .read_timeout(std::time::Duration::from_secs(120))
            .build()
            .map_err(|e| unreachable(&e))?;
        let address = address.trim().trim_end_matches('/');
        let base = if address.contains("://") { address.to_owned() } else { format!("https://{address}") };
        Ok(Self { http, base, token })
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let request = self.http.request(method, format!("{}/api{path}", self.base));
        match &self.token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }

    async fn send(&self, request: RequestBuilder) -> Result<Response> {
        let response = request.send().await.map_err(|e| unreachable(&e))?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let message = match response.json::<ApiError>().await {
            Ok(e) => e.error,
            Err(_) => format!("the server answered {status}"),
        };
        Err(match status {
            StatusCode::UNAUTHORIZED => Error::SignedOut(message),
            // A proxy whose server is being restarted.
            StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE | StatusCode::GATEWAY_TIMEOUT => {
                Error::Unreachable(message)
            }
            _ => Error::Refused { status: status.as_u16(), message },
        })
    }

    async fn json<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T> {
        let response = self.send(request).await?;
        response.json().await.map_err(|e| {
            if e.is_decode() {
                Error::Refused {
                    status: 200,
                    message: "the answer was not Imago's; is the address right?".into(),
                }
            } else {
                unreachable(&e)
            }
        })
    }

    async fn post<T: DeserializeOwned>(&self, path: &str, body: &impl Serialize) -> Result<T> {
        self.json(self.request(Method::POST, path).json(body)).await
    }

    pub async fn login(&mut self, request: &LoginRequest) -> Result<User> {
        let response: LoginResponse = self.post("/login", request).await?;
        self.token = Some(response.token);
        Ok(response.user)
    }

    pub async fn logout(&mut self) -> Result<()> {
        self.send(self.request(Method::POST, "/logout")).await?;
        self.token = None;
        Ok(())
    }

    pub async fn me(&self) -> Result<User> {
        self.json(self.request(Method::GET, "/me")).await
    }

    pub async fn users(&self) -> Result<Vec<User>> {
        self.json(self.request(Method::GET, "/users")).await
    }

    pub async fn timeline(&self, filter: &Filter) -> Result<Vec<Bucket>> {
        self.json(self.request(Method::GET, "/timeline").query(filter)).await
    }

    pub async fn month(&self, month: &str, filter: &Filter) -> Result<Vec<Tile>> {
        self.json(self.request(Method::GET, &format!("/timeline/{month}")).query(filter)).await
    }

    pub async fn asset(&self, id: &str) -> Result<Asset> {
        self.json(self.request(Method::GET, &format!("/assets/{id}"))).await
    }

    pub async fn patch_asset(&self, id: &str, patch: &AssetPatch) -> Result<Asset> {
        self.json(self.request(Method::PATCH, &format!("/assets/{id}")).json(patch)).await
    }

    pub async fn batch(&self, ids: Vec<String>, action: BatchAction) -> Result<Changed> {
        self.post("/assets/batch", &Batch { ids, action }).await
    }

    pub async fn check(&self, request: &CheckRequest) -> Result<CheckResponse> {
        self.post("/assets/check", request).await
    }

    pub async fn upload(&self, file: tokio::fs::File, query: &UploadQuery) -> Result<Uploaded> {
        let size = file.metadata().await.map_err(|e| Error::File(query.name.clone(), e))?.len();
        let body = reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::with_capacity(file, 128 << 10));
        let request = self.request(Method::POST, "/assets").query(query);
        self.json(request.header(reqwest::header::CONTENT_LENGTH, size).body(body)).await
    }

    pub async fn set_faces(&self, id: &str, faces: &SetFaces) -> Result<()> {
        self.send(self.request(Method::PUT, &format!("/assets/{id}/faces")).json(faces)).await.map(drop)
    }

    pub async fn albums(&self) -> Result<Vec<Album>> {
        self.json(self.request(Method::GET, "/albums")).await
    }

    pub async fn add_album(&self, new: &NewAlbum) -> Result<Album> {
        self.post("/albums", new).await
    }

    pub async fn patch_album(&self, id: &str, patch: &AlbumPatch) -> Result<Album> {
        self.json(self.request(Method::PATCH, &format!("/albums/{id}")).json(patch)).await
    }

    pub async fn add_to_album(&self, id: &str, ids: Vec<String>) -> Result<Changed> {
        self.post(&format!("/albums/{id}/assets"), &Ids { ids }).await
    }

    pub async fn set_member(&self, id: &str, member: &SetMember) -> Result<Album> {
        self.json(self.request(Method::PUT, &format!("/albums/{id}/members")).json(member)).await
    }

    pub async fn add_person(&self, new: &NewPerson) -> Result<Person> {
        self.post("/people", new).await
    }
}

/// The checksum the server knows a file by.
pub async fn sha256(file: &mut (impl tokio::io::AsyncRead + Unpin)) -> std::io::Result<String> {
    let (mut hasher, mut buffer) = (Sha256::new(), vec![0; 256 << 10]);
    loop {
        match file.read(&mut buffer).await? {
            0 => break,
            n => hasher.update(&buffer[..n]),
        }
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

pub async fn sha256_of(path: &Path) -> Result<String> {
    let wrap = |e| Error::File(path.display().to_string(), e);
    sha256(&mut tokio::fs::File::open(path).await.map_err(wrap)?).await.map_err(wrap)
}
