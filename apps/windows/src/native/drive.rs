use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use slate_core::{MAX_ENVELOPE, hex, random_secret, read_bounded};
use ureq::{Agent, Body, http::Response};
use zeroize::{Zeroize, Zeroizing};

type DriveResult<T> = Result<T, &'static str>;
const SCOPE: &str = "https://www.googleapis.com/auth/drive.file";
const AUTH: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN: &str = "https://oauth2.googleapis.com/token";
const DRIVE: &str = "https://www.googleapis.com/drive/v3";
const CALLBACK: &str = "/";
const FOLDER: &str = "Slate Vault";
const FOLDER_TYPE: &str = "application/vnd.google-apps.folder";
const RECORD: &str = "drive-destination.dpapi";
const CLIENT_RECORD: &str = "drive-oauth-client.dpapi";
const TOKEN_RECORD: &str = "drive-refresh-token.dpapi";
const REQUEST_FAILED: &str =
    "Google Drive did not accept the request. Check the app's Google setup and try again.";

#[derive(Deserialize)]
struct Credentials {
    installed: Client,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Client {
    client_id: String,
    client_secret: String,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.client_secret.zeroize();
    }
}

impl Client {
    pub(super) fn load_saved(root: &Path) -> DriveResult<Option<Self>> {
        let path = root.join(CLIENT_RECORD);
        if !path
            .try_exists()
            .map_err(|_| "Could not access saved Google OAuth configuration.")?
        {
            return Ok(None);
        }
        let encrypted = read_bounded(&path, 16384)
            .map_err(|_| "Could not read saved Google OAuth configuration.")?;
        let plain = Zeroizing::new(
            crate::dpapi::unprotect(&encrypted)
                .map_err(|_| "Could not unlock saved Google OAuth configuration on this PC.")?,
        );
        let client: Client = serde_json::from_slice(&plain)
            .map_err(|_| "Saved Google OAuth configuration is invalid.")?;
        client.validate()?;
        Ok(Some(client))
    }

    pub(super) fn save(&self, root: &Path) -> DriveResult<()> {
        self.validate()?;
        let error = "Could not securely save the Google OAuth configuration.";
        let bytes = Zeroizing::new(serde_json::to_vec(self).map_err(|_| error)?);
        let encrypted = crate::dpapi::protect(&bytes).map_err(|_| error)?;
        fs::create_dir_all(root).map_err(|_| error)?;
        let temp = root.join(format!("{}.tmp", CLIENT_RECORD));
        let target = root.join(CLIENT_RECORD);
        {
            let mut file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&temp)
                .map_err(|_| error)?;
            file.write_all(&encrypted)
                .and_then(|()| file.sync_all())
                .map_err(|_| error)?;
        }
        if fs::rename(&temp, &target).is_err() {
            let _ = fs::remove_file(&target);
            fs::rename(&temp, &target).map_err(|_| error)?;
        }
        Ok(())
    }

    fn validate(&self) -> DriveResult<()> {
        if !self.client_id.ends_with(".apps.googleusercontent.com")
            || self.client_id.len() > 256
            || self.client_secret.is_empty()
            || self.client_secret.len() > 256
        {
            return Err("Google Desktop app client ID or secret is invalid.");
        }
        Ok(())
    }

    pub(super) fn load(path: &Path) -> DriveResult<Self> {
        let bytes = Zeroizing::new(
            read_bounded(path, 8192)
                .map_err(|_| "Choose the Desktop app OAuth JSON downloaded from Google Cloud.")?,
        );
        let Credentials { installed } = serde_json::from_slice(&bytes)
            .map_err(|_| "That file is not a Google Desktop app OAuth JSON file.")?;
        installed.validate()?;
        Ok(installed)
    }
}

pub(super) struct SignIn {
    listener: TcpListener,
    verifier: Zeroizing<String>,
    state: Zeroizing<String>,
    redirect: String,
    client: Client,
}

impl SignIn {
    pub(super) fn start(client: Client) -> DriveResult<(Self, String)> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .map_err(|_| "Could not open the local Google sign-in callback.")?;
        listener.set_nonblocking(true).map_err(|_| REQUEST_FAILED)?;
        let port = listener.local_addr().map_err(|_| REQUEST_FAILED)?.port();
        let redirect = format!("http://127.0.0.1:{port}");
        let verifier = Zeroizing::new(
            URL_SAFE_NO_PAD.encode(random_secret().map_err(|_| REQUEST_FAILED)?.as_slice()),
        );
        let state = Zeroizing::new(
            URL_SAFE_NO_PAD.encode(random_secret().map_err(|_| REQUEST_FAILED)?.as_slice()),
        );
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let query = encode(&[
            ("client_id", &client.client_id),
            ("redirect_uri", &redirect),
            ("response_type", "code"),
            ("scope", SCOPE),
            ("prompt", "consent"),
            ("access_type", "offline"),
            ("state", &state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        Ok((
            Self {
                listener,
                verifier,
                state,
                redirect,
                client,
            },
            format!("{AUTH}?{query}"),
        ))
    }

    pub(super) fn finish(self, canceled: &AtomicBool) -> DriveResult<Pending> {
        let code = self.receive(canceled)?;
        let agent: Agent = Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(20)))
            .max_redirects(0)
            .build()
            .into();
        let form = Zeroizing::new(encode(&[
            ("client_id", &self.client.client_id),
            ("client_secret", &self.client.client_secret),
            ("redirect_uri", &self.redirect),
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("code_verifier", &self.verifier),
        ]));
        let token: Token = decode(
            agent
                .post(TOKEN)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .send(form.as_str()),
        )?;
        if !token.scope.split_whitespace().any(|scope| scope == SCOPE)
            || token.access_token.is_empty()
        {
            return Err("Grant Slate access to the Google Drive files it uses, then try again.");
        }
        let about: About = decode(
            agent
                .get(format!("{DRIVE}/about"))
                .query("fields", "user(emailAddress,permissionId)")
                .header("Authorization", format!("Bearer {}", token.access_token))
                .call(),
        )?;
        if about.user.email_address.is_empty() || about.user.permission_id.is_empty() {
            return Err("Google Drive did not identify the selected account.");
        }
        let folder = find_folder(&agent, &token)?;
        Ok(Pending {
            agent,
            token,
            user: about.user,
            folder,
        })
    }

    fn receive(&self, canceled: &AtomicBool) -> DriveResult<Zeroizing<String>> {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(180) && !canceled.load(Ordering::Relaxed) {
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    if let Some(code) = callback(&mut stream, &self.state) {
                        return code;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(80));
                }
                Err(_) => return Err("Could not receive the Google sign-in response."),
            }
        }
        Err("Google sign-in timed out or was canceled. Try again when ready.")
    }
}

fn encode(params: &[(&str, &str)]) -> String {
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(params)
        .finish()
}

fn parse_callback(line: &str, expected_state: &str) -> Option<DriveResult<Zeroizing<String>>> {
    let mut parts = line.split_ascii_whitespace();
    if parts.next()? != "GET" {
        return None;
    }
    let (path, query) = parts.next()?.split_once('?')?;
    if path != CALLBACK || !matches!(parts.next()?, "HTTP/1.1" | "HTTP/1.0") {
        return None;
    }
    let mut state = None;
    let mut code = None;
    let mut denied = false;
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "state" if state.is_none() => state = Some(value),
            "code" if code.is_none() => code = Some(Zeroizing::new(value.into_owned())),
            "state" | "code" => return None,
            "error" => denied = true,
            _ => {}
        }
    }
    if state.as_deref() != Some(expected_state) {
        return None;
    }
    if denied {
        return Some(Err(
            "Google sign-in was declined. You can retry or continue locally.",
        ));
    }
    code.filter(|code| !code.is_empty()).map(Ok)
}

fn callback(stream: &mut TcpStream, state: &str) -> Option<DriveResult<Zeroizing<String>>> {
    let timeout = Some(Duration::from_secs(2));
    stream.set_read_timeout(timeout).ok()?;
    stream.set_write_timeout(timeout).ok()?;
    let mut line = Zeroizing::new(String::new());
    BufReader::new((&mut *stream).take(8192))
        .read_line(&mut line)
        .ok()?;
    let result = parse_callback(&line, state);
    let (status, message) = match &result {
        Some(Ok(_)) => (
            "200 OK",
            "Return to Slate to confirm your Google Drive account.",
        ),
        Some(Err(_)) => ("200 OK", "Google sign-in was declined. Return to Slate."),
        None => (
            "400 Bad Request",
            "This sign-in response did not match Slate's request.",
        ),
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{message}",
        message.len()
    );
    result
}

#[derive(Clone, Deserialize)]
struct Token {
    access_token: String,
    #[serde(default = "token_lifetime")]
    expires_in: u64,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    refresh_token: Option<String>,
}

impl Drop for Token {
    fn drop(&mut self) {
        self.access_token.zeroize();
        if let Some(token) = &mut self.refresh_token {
            token.zeroize();
        }
    }
}

#[derive(Deserialize)]
struct About {
    user: Account,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Account {
    email_address: String,
    permission_id: String,
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
struct Folder {
    id: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Folders {
    files: Vec<Folder>,
    next_page_token: Option<String>,
    #[serde(default)]
    incomplete_search: bool,
}

fn token_lifetime() -> u64 {
    3600
}
struct CachedSession {
    session: Pending,
    expires: Instant,
}
static CONNECTION_CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedSession>>> = OnceLock::new();
fn cached_session(root: &Path, account: &str, folder: &str) -> Option<Pending> {
    let mut cache = CONNECTION_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .ok()?;
    let entry = cache.get(root)?;
    if entry.expires <= Instant::now()
        || entry.session.user.permission_id != account
        || entry.session.folder.as_ref().is_none_or(|f| f.id != folder)
    {
        cache.remove(root);
        return None;
    }
    Some(entry.session.clone())
}
fn cache_session(root: &Path, session: &Pending) {
    if let Ok(mut cache) = CONNECTION_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        if cache.len() >= 8 {
            cache.clear();
        }
        cache.insert(
            root.to_owned(),
            CachedSession {
                session: session.clone(),
                expires: Instant::now()
                    + Duration::from_secs(session.token.expires_in.saturating_sub(60).min(3300)),
            },
        );
    }
}
fn clear_connection_cache() {
    if let Some(cache) = CONNECTION_CACHE.get()
        && let Ok(mut cache) = cache.lock()
    {
        cache.clear();
    }
}

fn request_error(error: ureq::Error) -> &'static str {
    if matches!(error, ureq::Error::StatusCode(401)) {
        clear_connection_cache();
    }
    match error {
        ureq::Error::StatusCode(401) => {
            "Google Drive access expired. Reconnect Google Drive and try again."
        }
        ureq::Error::StatusCode(403) => {
            "Google Drive denied access. Check the selected account, file permissions, or available storage."
        }
        ureq::Error::StatusCode(404) => {
            "The selected Drive folder or backup is unavailable. Reconnect or refresh the backup list."
        }
        ureq::Error::StatusCode(429) => {
            "Google Drive is limiting requests. Wait a moment and try again."
        }
        ureq::Error::StatusCode(400) => {
            "Google Drive rejected a request (HTTP 400). Please report which Slate action failed."
        }
        _ => "Could not reach Google Drive. Check your connection and try again.",
    }
}
fn decode<T: DeserializeOwned>(response: Result<Response<Body>, ureq::Error>) -> DriveResult<T> {
    decode_limited(response, 64 * 1024)
}
fn decode_limited<T: DeserializeOwned>(
    response: Result<Response<Body>, ureq::Error>,
    limit: u64,
) -> DriveResult<T> {
    let mut response = response.map_err(request_error)?;
    if !response.status().is_success() {
        return Err(REQUEST_FAILED);
    }
    let bytes = Zeroizing::new(
        response
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(
                |_| "Google Drive returned incomplete or oversized file details. Try again.",
            )?,
    );
    serde_json::from_slice(&bytes).map_err(
        |_| "Slate could not read the Drive file details. Please report which action failed.",
    )
}

fn find_folder(agent: &Agent, token: &Token) -> DriveResult<Option<Folder>> {
    let list: Folders = decode(agent.get(format!("{DRIVE}/files"))
        .header("Authorization", format!("Bearer {}", token.access_token))
        .query("q", "trashed = false and 'root' in parents and 'me' in owners and mimeType = 'application/vnd.google-apps.folder' and appProperties has { key='slate-vault' and value='1' }")
        .query("spaces", "drive")
        .query("fields", "files(id,name),nextPageToken,incompleteSearch")
        .call())?;
    if list.incomplete_search || list.next_page_token.is_some() || list.files.len() > 1 {
        return Err(
            "Slate could not identify one Drive vault folder. Review your Drive folders before trying again.",
        );
    }
    Ok(list.files.into_iter().next())
}

#[derive(Serialize, Deserialize)]
struct SavedRefresh {
    client_id: String,
    account_id: String,
    token: String,
}
impl Drop for SavedRefresh {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}
fn saved_refresh(root: &Path) -> DriveResult<Option<SavedRefresh>> {
    let path = root.join(TOKEN_RECORD);
    if !path
        .try_exists()
        .map_err(|_| "Could not access saved Google authorization.")?
    {
        return Ok(None);
    }
    let encrypted =
        read_bounded(&path, 16384).map_err(|_| "Could not read saved Google authorization.")?;
    let plain = Zeroizing::new(
        crate::dpapi::unprotect(&encrypted)
            .map_err(|_| "Could not unlock saved Google authorization on this PC.")?,
    );
    serde_json::from_slice(&plain)
        .map(Some)
        .map_err(|_| "Saved Google authorization is invalid.")
}
fn save_refresh(root: &Path, client_id: &str, account_id: &str, token: &str) -> DriveResult<()> {
    let error = "Could not securely save Google authorization.";
    let saved = SavedRefresh {
        client_id: client_id.into(),
        account_id: account_id.into(),
        token: token.into(),
    };
    let bytes = Zeroizing::new(serde_json::to_vec(&saved).map_err(|_| error)?);
    let encrypted = crate::dpapi::protect(&bytes).map_err(|_| error)?;
    fs::create_dir_all(root).map_err(|_| error)?;
    let temp = root.join("drive-refresh-token.tmp");
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temp)
            .map_err(|_| error)?;
        file.write_all(&encrypted)
            .and_then(|()| file.sync_all())
            .map_err(|_| error)?;
    }
    let target = root.join(TOKEN_RECORD);
    if fs::rename(&temp, &target).is_err() {
        let _ = fs::remove_file(&target);
        fs::rename(&temp, &target).map_err(|_| error)?;
    }
    Ok(())
}

pub(super) fn has_saved_authorization(root: &Path) -> DriveResult<bool> {
    Ok(saved_refresh(root)?.is_some())
}

pub(super) fn refresh(root: &Path, client: Client) -> DriveResult<Pending> {
    let saved = saved_refresh(root)?.ok_or("No saved Google authorization. Connect again.")?;
    if saved.client_id != client.client_id {
        return Err("Google OAuth client changed. Reconnect to authorize the new client.");
    }
    let agent: Agent = Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .max_redirects(0)
        .build()
        .into();
    let form = Zeroizing::new(encode(&[
        ("client_id", &client.client_id),
        ("client_secret", &client.client_secret),
        ("grant_type", "refresh_token"),
        ("refresh_token", &saved.token),
    ]));
    let response = agent
        .post(TOKEN)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(form.as_str());
    let response = match response {
        Err(ureq::Error::StatusCode(400 | 401)) => {
            return Err("Google authorization expired or was revoked. Sign in to Google again.");
        }
        Err(error) => return Err(request_error(error)),
        Ok(response) => response,
    };
    let token: Token = decode(Ok(response))?;
    if token.access_token.is_empty() {
        return Err("Google returned an empty access token. Reconnect Google Drive.");
    }
    let about: About = decode(
        agent
            .get(format!("{DRIVE}/about"))
            .query("fields", "user(emailAddress,permissionId)")
            .header("Authorization", format!("Bearer {}", token.access_token))
            .call(),
    )?;
    if about.user.permission_id != saved.account_id {
        return Err("Google account changed. Reconnect to review the destination.");
    }
    let folder = find_folder(&agent, &token)?;
    Ok(Pending {
        agent,
        token,
        user: about.user,
        folder,
    })
}

#[derive(Clone)]
pub(super) struct Pending {
    agent: Agent,
    token: Token,
    user: Account,
    folder: Option<Folder>,
}

impl Pending {
    pub(super) fn summary(&self) -> String {
        let (action, name) = self
            .folder
            .as_ref()
            .map_or(("Create folder", FOLDER), |folder| {
                ("Use existing folder", folder.name.as_str())
            });
        format!(
            "Google account: {}\r\n{action}: My Drive / {}",
            display_name(&self.user.email_address),
            display_name(name),
        )
    }

    pub(super) fn confirm_upload(
        self,
        root: &Path,
        objects: &[(String, Vec<u8>)],
    ) -> DriveResult<String> {
        clear_connection_cache();
        if find_folder(&self.agent, &self.token)? != self.folder {
            return Err("The Drive destination changed. Connect again to review it.");
        }
        let folder = match self.folder {
            Some(folder) => folder,
            None => decode(
                self.agent
                    .post(format!("{DRIVE}/files"))
                    .header(
                        "Authorization",
                        format!("Bearer {}", self.token.access_token),
                    )
                    .query("fields", "id,name")
                    .send_json(serde_json::json!({
                        "name": FOLDER,
                        "mimeType": FOLDER_TYPE,
                        "appProperties": { "slate-vault": "1" }
                    })),
            )?,
        };
        let destination = Destination {
            account: self.user,
            folder,
        };
        destination.save(root)?;
        let client =
            Client::load_saved(root)?.ok_or("Saved Google OAuth configuration is missing.")?;
        if let Some(refresh_token) = &self.token.refresh_token {
            if refresh_token.is_empty() {
                return Err("Google returned an empty refresh token. Reconnect Google Drive.");
            }
            save_refresh(
                root,
                &client.client_id,
                &destination.account.permission_id,
                refresh_token,
            )?;
        } else {
            let already_saved = saved_refresh(root)?.is_some_and(|saved| {
                saved.client_id == client.client_id
                    && saved.account_id == destination.account.permission_id
                    && !saved.token.is_empty()
            });
            if !already_saved {
                return Err(
                    "Google did not issue a refresh token. Slate cannot remember this sign-in. Check Google OAuth consent configuration and reconnect.",
                );
            }
        }
        if objects.is_empty() {
            return Ok(destination.summary());
        }
        let mut uploaded = 0;
        let mut skipped = 0;
        for (id, blob) in objects {
            if upload_object(&self.agent, &self.token, &destination.folder.id, id, blob)? {
                uploaded += 1;
            } else {
                skipped += 1;
            }
        }
        Ok(format!(
            "Encrypted upload complete: {uploaded} uploaded, {skipped} already present."
        ))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteObject {
    id: String,
    name: Option<String>,
    #[serde(default)]
    md5_checksum: Option<String>,
    #[serde(default)]
    app_properties: HashMap<String, String>,
    #[serde(default)]
    capabilities: FileCapabilities,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileCapabilities {
    #[serde(default)]
    can_download: bool,
}

impl RemoteObject {
    fn object_id(&self) -> Option<&str> {
        self.app_properties
            .get("slate-id")
            .map(String::as_str)
            .or_else(|| self.name.as_deref()?.strip_suffix(".vobj"))
            .filter(|id| valid_object_id(id))
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteObjects {
    files: Vec<RemoteObject>,
    next_page_token: Option<String>,
    #[serde(default)]
    incomplete_search: bool,
}
fn upload_object(
    agent: &Agent,
    token: &Token,
    folder: &str,
    id: &str,
    blob: &[u8],
) -> DriveResult<bool> {
    if !valid_object_id(id) {
        return Err("Invalid encrypted object identifier.");
    }
    let checksum = format!("{:x}", md5::compute(blob));
    let query = format!(
        "trashed = false and '{}' in parents and appProperties has {{ key='slate-id' and value='{}' }}",
        folder, id
    );
    let existing: RemoteObjects = decode(
        agent
            .get(format!("{DRIVE}/files"))
            .header("Authorization", format!("Bearer {}", token.access_token))
            .query("q", &query)
            .query(
                "fields",
                "files(id,md5Checksum),nextPageToken,incompleteSearch",
            )
            .call(),
    )?;
    if existing.incomplete_search || existing.next_page_token.is_some() || existing.files.len() > 1
    {
        return Err("Google Drive returned ambiguous encrypted object matches.");
    }
    if let Some(file) = existing.files.first() {
        if file.md5_checksum.as_deref() == Some(&checksum) {
            return Ok(false);
        }
        return Err("An encrypted object with this ID already exists but has different content.");
    }
    let boundary = format!(
        "slate{}",
        hex(&random_secret().map_err(|_| REQUEST_FAILED)?[..16])
    );
    let metadata = serde_json::json!({
        "name": format!("{id}.vobj"),
        "parents": [folder],
        "mimeType": "application/octet-stream",
        "appProperties": { "slate-id": id, "slate-sha256": hex(Sha256::digest(blob).as_slice()) }
    });
    let header = format!(
        "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{}\r\n--{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n",
        metadata
    );
    let footer = format!("\r\n--{boundary}--\r\n");
    let mut body = Vec::with_capacity(header.len() + blob.len() + footer.len());
    body.extend_from_slice(header.as_bytes());
    body.extend_from_slice(blob);
    body.extend_from_slice(footer.as_bytes());
    let created: RemoteObject = decode(
        agent
            .post("https://www.googleapis.com/upload/drive/v3/files")
            .header("Authorization", format!("Bearer {}", token.access_token))
            .header(
                "Content-Type",
                format!("multipart/related; boundary={boundary}"),
            )
            .query("uploadType", "multipart")
            .query("fields", "id,md5Checksum")
            .send(body.as_slice()),
    )?;
    if created.id.is_empty() || created.md5_checksum.as_deref() != Some(&checksum) {
        return Err(
            "Google Drive upload verification failed; inspect the destination before retrying.",
        );
    }
    Ok(true)
}

#[derive(Deserialize, Serialize)]
struct Destination {
    account: Account,
    folder: Folder,
}

impl Destination {
    fn summary(&self) -> String {
        format!(
            "Saved Drive destination: {}\r\nMy Drive / {}",
            display_name(&self.account.email_address),
            display_name(&self.folder.name),
        )
    }

    fn save(&self, root: &Path) -> DriveResult<()> {
        let error = "Could not save the Google Drive destination on this PC.";
        let bytes = Zeroizing::new(serde_json::to_vec(self).map_err(|_| error)?);
        let encrypted = crate::dpapi::protect(&bytes).map_err(|_| error)?;
        let temp = root.join(format!(
            "{}.drive.tmp",
            hex(&random_secret().map_err(|_| error)?[..16])
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|_| error)?;
        let written = file.write_all(&encrypted).and_then(|()| file.sync_all());
        drop(file);
        let result = written.and_then(|()| fs::rename(&temp, root.join(RECORD)));
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result.map_err(|_| error)
    }
}

pub(super) fn display_name(name: &str) -> String {
    name.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

fn saved_destination_record(root: &Path) -> DriveResult<Option<Destination>> {
    let error = "Could not read the saved Google Drive destination on this PC.";
    let path = root.join(RECORD);
    if !path.try_exists().map_err(|_| error)? {
        return Ok(None);
    }
    let encrypted = read_bounded(&path, 4096).map_err(|_| error)?;
    let bytes = crate::dpapi::unprotect(&encrypted).map_err(|_| error)?;
    serde_json::from_slice(&bytes).map(Some).map_err(|_| error)
}

pub(super) fn saved_destination(root: &Path) -> DriveResult<Option<String>> {
    Ok(saved_destination_record(root)?.map(|destination| {
        format!(
            "{}\r\nMy Drive / {}",
            display_name(&destination.account.email_address),
            display_name(&destination.folder.name)
        )
    }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BackupStatus {
    BackedUp,
    Missing,
    Unverified,
}

impl BackupStatus {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::BackedUp => "Backed up",
            Self::Missing => "Not backed up",
            Self::Unverified => "Unverified",
        }
    }
}

type BackupInventory = HashMap<String, BackupStatus>;

struct BackupWorker {
    cancel: Arc<AtomicBool>,
    reply: mpsc::Receiver<DriveResult<Option<(BackupInventory, String)>>>,
}

impl Drop for BackupWorker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(super) struct BackupCheck {
    inventory: Option<BackupInventory>,
    comparison: String,
    worker: Option<BackupWorker>,
}

impl BackupCheck {
    pub(super) fn status(&self, id: &str) -> BackupStatus {
        self.inventory
            .as_ref()
            .map_or(BackupStatus::Unverified, |inventory| {
                inventory.get(id).copied().unwrap_or(BackupStatus::Missing)
            })
    }

    pub(super) fn summary(&self) -> &str {
        if self.worker.is_some() {
            "Checking backup status…"
        } else if !self.comparison.is_empty() {
            &self.comparison
        } else {
            "Backup status unverified"
        }
    }

    pub(super) fn poll(&mut self) -> bool {
        if let Some(worker) = &self.worker {
            self.inventory = match worker.reply.try_recv() {
                Ok(Ok(Some((inventory, comparison)))) => {
                    self.comparison = comparison;
                    Some(inventory)
                }
                Ok(Err(message)) => {
                    self.comparison = format!("Couldn’t check: {message}");
                    None
                }
                Ok(Ok(None)) => {
                    self.comparison = "Couldn’t check: connect Google Drive first.".into();
                    None
                }
                Err(mpsc::TryRecvError::Disconnected) => None,
                Err(mpsc::TryRecvError::Empty) => return false,
            };
            self.worker = None;
            return true;
        }
        false
    }

    pub(super) fn start(
        &mut self,
        root: &Path,
        storage: PathBuf,
        namespace: String,
        vault: String,
        local_changes: Vec<String>,
    ) {
        if self.worker.is_some() {
            return;
        }
        let (send, reply) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let canceled = Arc::clone(&cancel);
        let root = root.to_owned();
        thread::spawn(move || {
            let _ = send.send(check_backups(
                &root,
                &storage,
                &namespace,
                &vault,
                &local_changes,
                &canceled,
            ));
        });
        self.worker = Some(BackupWorker { cancel, reply });
    }
}

fn check_backups(
    root: &Path,
    storage: &Path,
    namespace: &str,
    vault: &str,
    local_changes: &[String],
    canceled: &AtomicBool,
) -> DriveResult<Option<(BackupInventory, String)>> {
    let Some(mut drive) = SavedDrive::connect(root)? else {
        return Ok(None);
    };
    drive.scope(namespace)?;
    let mut inventory = HashMap::new();
    for remote in drive.list(canceled)? {
        if canceled.load(Ordering::Relaxed) {
            return Err(REQUEST_FAILED);
        }
        if let Some(id) = remote.object_id() {
            inventory
                .entry(id.to_owned())
                .and_modify(|status| *status = BackupStatus::Unverified)
                .or_insert_with(|| backup_status(storage, id, remote.md5_checksum.as_deref()));
        }
    }
    let prefix = format!("slate-sync-{vault}-change-");
    let remote: std::collections::HashSet<_> = drive
        .records(&prefix, false)?
        .into_iter()
        .map(|item| item.name.strip_prefix(&prefix).unwrap_or("").to_owned())
        .collect();
    let local: std::collections::HashSet<_> = local_changes.iter().cloned().collect();
    let uploads = local.difference(&remote).count();
    let downloads = remote.difference(&local).count();
    let missing = local_objects(storage)?
        .into_iter()
        .filter(|id| inventory.get(id) != Some(&BackupStatus::BackedUp))
        .count();
    let comparison = compare_backup_changes(uploads, downloads, missing);
    Ok(Some((inventory, comparison)))
}

fn local_objects(storage: &Path) -> DriveResult<Vec<String>> {
    let mut ids = Vec::new();
    for directory in [storage.to_owned()] {
        if !directory.is_dir() {
            continue;
        }
        for item in std::fs::read_dir(directory).map_err(|_| REQUEST_FAILED)? {
            let item = item.map_err(|_| REQUEST_FAILED)?;
            let name = item.file_name().to_string_lossy().into_owned();
            if let Some(id) = name.strip_suffix(".vobj")
                && valid_object_id(id)
            {
                ids.push(id.to_owned());
            }
        }
    }
    Ok(ids)
}

pub(super) fn compare_backup_changes(uploads: usize, downloads: usize, photos: usize) -> String {
    let label = match (uploads > 0 || photos > 0, downloads > 0) {
        (false, false) => "Up to date",
        (true, false) => "Upload needed",
        (false, true) => "Download needed",
        (true, true) => "Changes on both devices",
    };
    format!(
        "{label} · {uploads} local changes · {downloads} cloud changes · {photos} photos need backup"
    )
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct SyncFile {
    pub(super) id: String,
    pub(super) name: String,
    #[serde(rename = "md5Checksum", default)]
    pub(super) md5_checksum: String,
}

fn sync_file_candidate(file: &SyncFile, prefix: &str) -> bool {
    valid_drive_id(&file.id)
        && file.name.starts_with(prefix)
        && file.md5_checksum.len() == 32
        && file.md5_checksum.bytes().all(|c| c.is_ascii_hexdigit())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyncFiles {
    files: Vec<SyncFile>,
    next_page_token: Option<String>,
    #[serde(default)]
    incomplete_search: bool,
}

pub(super) struct SavedDrive {
    session: Pending,
    folder_id: String,
    base_folder_id: String,
    scope_namespace: Option<String>,
}

impl SavedDrive {
    pub(super) fn check_connection(&self) -> DriveResult<()> {
        let about: About = decode(
            self.session
                .agent
                .get(format!("{DRIVE}/about"))
                .header(
                    "Authorization",
                    format!("Bearer {}", self.session.token.access_token),
                )
                .query("fields", "user(emailAddress,permissionId)")
                .call(),
        )?;
        if about.user.permission_id != self.session.user.permission_id {
            return Err("The Google account changed. Sign in again.");
        }
        Ok(())
    }

    pub(super) fn scope(&mut self, namespace: &str) -> DriveResult<()> {
        self.open_scope(namespace, true).map(|_| ())
    }

    /// A missing vault folder is a normal result when reading legacy backups.
    /// Never substitute the shared parent as the vault's private inventory.
    pub(super) fn find_scope(&mut self, namespace: &str) -> DriveResult<bool> {
        self.open_scope(namespace, false)
    }

    fn open_scope(&mut self, namespace: &str, create: bool) -> DriveResult<bool> {
        if self.scope_namespace.as_deref() == Some(namespace) {
            return Ok(true);
        }
        if namespace.len() != 64 || !namespace.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(REQUEST_FAILED);
        }
        let found: Folders = decode(self.session.agent.get(format!("{DRIVE}/files"))
            .header("Authorization", format!("Bearer {}", self.session.token.access_token))
            .query("q", format!("trashed = false and '{}' in parents and mimeType = '{FOLDER_TYPE}' and name = '{namespace}'", self.base_folder_id))
            .query("fields", "files(id,name),nextPageToken,incompleteSearch").call())?;
        if found.incomplete_search || found.next_page_token.is_some() || found.files.len() > 1 {
            return Err("Duplicate vault folders found. Review Drive before continuing.");
        }
        let folder = if let Some(folder) = found.files.into_iter().next() {
            folder
        } else if !create {
            return Ok(false);
        } else {
            decode(self.session.agent.post(format!("{DRIVE}/files"))
                .header("Authorization", format!("Bearer {}", self.session.token.access_token))
                .query("fields", "id,name")
                .send_json(serde_json::json!({"name":namespace,"mimeType":FOLDER_TYPE,"parents":[self.base_folder_id]})))?
        };
        if !valid_drive_id(&folder.id) {
            return Err(REQUEST_FAILED);
        }
        self.folder_id = folder.id;
        self.scope_namespace = Some(namespace.into());
        Ok(true)
    }

    pub(super) fn parent_records(&self, prefix: &str) -> DriveResult<Vec<SyncFile>> {
        Self {
            session: self.session.clone(),
            folder_id: self.base_folder_id.clone(),
            base_folder_id: self.base_folder_id.clone(),
            scope_namespace: None,
        }
        .records(prefix, false)
    }
    pub(super) fn records(&self, prefix: &str, root: bool) -> DriveResult<Vec<SyncFile>> {
        if !prefix
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            || prefix.len() > 200
        {
            return Err(REQUEST_FAILED);
        }
        let parent = if root { "root" } else { &self.folder_id };
        let query = if prefix.is_empty() {
            format!("trashed = false and '{parent}' in parents")
        } else {
            format!("trashed = false and '{parent}' in parents and name contains '{prefix}'")
        };
        let mut files = Vec::new();
        let mut page_token = None::<String>;
        for _ in 0..200 {
            let mut request = self
                .session
                .agent
                .get(format!("{DRIVE}/files"))
                .header(
                    "Authorization",
                    format!("Bearer {}", self.session.token.access_token),
                )
                .query("q", &query)
                .query("pageSize", "1000")
                .query(
                    "fields",
                    "nextPageToken,incompleteSearch,files(id,name,md5Checksum)",
                );
            if let Some(token) = &page_token {
                request = request.query("pageToken", token);
            }
            let response: SyncFiles = decode_limited(request.call(), 2 * 1024 * 1024)?;
            if response.incomplete_search {
                return Err(REQUEST_FAILED);
            }
            files.extend(
                response
                    .files
                    .into_iter()
                    .filter(|file| sync_file_candidate(file, prefix)),
            );
            if files.len() > 100_000 {
                return Err(REQUEST_FAILED);
            }
            match response.next_page_token {
                Some(next) if page_token.as_ref() != Some(&next) => page_token = Some(next),
                None => return Ok(files),
                _ => return Err(REQUEST_FAILED),
            }
        }
        Err(REQUEST_FAILED)
    }

    pub(super) fn record(&self, file: &SyncFile, limit: usize) -> DriveResult<Vec<u8>> {
        if !valid_drive_id(&file.id) {
            return Err(REQUEST_FAILED);
        }
        let response = self
            .session
            .agent
            .get(format!("{DRIVE}/files/{}", file.id))
            .query("alt", "media")
            .header(
                "Authorization",
                format!("Bearer {}", self.session.token.access_token),
            )
            .call();
        let bytes = read_backup(response, &file.md5_checksum)?;
        if bytes.len() > limit {
            return Err(REQUEST_FAILED);
        }
        Ok(bytes)
    }

    pub(super) fn put_record(&self, name: &str, bytes: &[u8], root: bool) -> DriveResult<()> {
        if !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            || name.len() > 200
            || bytes.len() > MAX_ENVELOPE
        {
            return Err(REQUEST_FAILED);
        }
        let existing: Vec<_> = self
            .records(name, root)?
            .into_iter()
            .filter(|file| file.name == name)
            .collect();
        let checksum = format!("{:x}", md5::compute(bytes));
        if !existing.is_empty() {
            return if existing.iter().all(|file| file.md5_checksum == checksum) {
                Ok(())
            } else {
                Err("Drive has conflicting copies of this sync record.")
            };
        }
        self.put_missing_record(name, bytes, root)
    }
    pub(super) fn put_missing_record(
        &self,
        name: &str,
        bytes: &[u8],
        root: bool,
    ) -> DriveResult<()> {
        if name.is_empty()
            || name.len() > 200
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            || bytes.len() > MAX_ENVELOPE
        {
            return Err(REQUEST_FAILED);
        }
        let checksum = format!("{:x}", md5::compute(bytes));
        let mut metadata =
            serde_json::json!({"name": name, "mimeType": "application/octet-stream"});
        if !root {
            metadata["parents"] = serde_json::json!([self.folder_id]);
        }
        let boundary = format!(
            "slate{}",
            hex(&random_secret().map_err(|_| REQUEST_FAILED)?[..16])
        );
        let head = format!(
            "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{metadata}\r\n--{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n"
        );
        let mut body = head.into_bytes();
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let result: SyncFile = decode(
            self.session
                .agent
                .post("https://www.googleapis.com/upload/drive/v3/files")
                .header(
                    "Authorization",
                    format!("Bearer {}", self.session.token.access_token),
                )
                .header(
                    "Content-Type",
                    format!("multipart/related; boundary={boundary}"),
                )
                .query("uploadType", "multipart")
                .query("fields", "id,name,md5Checksum")
                .send(body.as_slice()),
        )?;
        if result.md5_checksum != checksum {
            return Err("Drive could not verify the sync record.");
        }
        Ok(())
    }

    pub(super) fn folder_id(&self) -> &str {
        &self.folder_id
    }

    pub(super) fn use_folder(&mut self, root: &Path, id: &str) -> DriveResult<()> {
        if !valid_drive_id(id) {
            return Err(REQUEST_FAILED);
        }
        let folder: Folder = decode(
            self.session
                .agent
                .get(format!("{DRIVE}/files/{id}"))
                .header(
                    "Authorization",
                    format!("Bearer {}", self.session.token.access_token),
                )
                .query("fields", "id,name")
                .call(),
        )?;
        let mut destination = saved_destination_record(root)?.ok_or(REQUEST_FAILED)?;
        destination.folder = folder;
        destination.save(root)?;
        self.folder_id = id.to_owned();
        self.base_folder_id = id.to_owned();
        self.scope_namespace = None;
        Ok(())
    }

    pub(super) fn connect(root: &Path) -> DriveResult<Option<Self>> {
        let Some(destination) = saved_destination_record(root)? else {
            return Ok(None);
        };
        let client =
            Client::load_saved(root)?.ok_or("Reconnect Google Drive to access your backups.")?;
        let cached = cached_session(
            root,
            &destination.account.permission_id,
            &destination.folder.id,
        );
        let fresh = cached.is_none();
        let session = if let Some(cached) = cached {
            cached
        } else {
            refresh(root, client)?
        };
        if session.user.permission_id != destination.account.permission_id
            || session
                .folder
                .as_ref()
                .is_none_or(|folder| folder.id != destination.folder.id)
            || !valid_drive_id(&destination.folder.id)
        {
            return Err(
                "The saved Drive destination changed. Review the connection and try again.",
            );
        }
        if fresh {
            cache_session(root, &session);
        }
        Ok(Some(Self {
            session,
            base_folder_id: destination.folder.id.clone(),
            scope_namespace: None,
            folder_id: destination.folder.id,
        }))
    }

    fn list(&self, canceled: &AtomicBool) -> DriveResult<Vec<RemoteObject>> {
        let query = format!("trashed = false and '{}' in parents", self.folder_id);
        let started = Instant::now();
        let mut files = Vec::new();
        let mut page_token = None::<String>;
        for _ in 0..120 {
            if canceled.load(Ordering::Relaxed) || started.elapsed() > Duration::from_secs(120) {
                return Err(REQUEST_FAILED);
            }
            let mut request = self.session.agent.get(format!("{DRIVE}/files"))
                .header("Authorization", format!("Bearer {}", self.session.token.access_token))
                .query("q", &query)
                .query("spaces", "drive")
                .query("pageSize", "100")
                .query("fields", "nextPageToken,incompleteSearch,files(id,name,md5Checksum,appProperties,capabilities(canDownload))");
            if let Some(token) = &page_token {
                request = request.query("pageToken", token);
            }
            let page: RemoteObjects = decode(request.call())?;
            if page.incomplete_search {
                return Err("Google Drive returned an incomplete backup list. Try again.");
            }
            files.extend(page.files);
            let Some(next) = page.next_page_token else {
                return Ok(files);
            };
            if page_token.as_deref() == Some(&next) {
                return Err(REQUEST_FAILED);
            }
            page_token = Some(next);
        }
        Err("The Drive backup list exceeded Slate's scan limit.")
    }

    pub(super) fn backups(
        &self,
        excluded: &HashSet<String>,
        canceled: &AtomicBool,
    ) -> DriveResult<BTreeMap<String, RemoteBackup>> {
        Ok(restore_candidates(
            self.list(canceled)?,
            excluded,
            &self.folder_id,
        ))
    }

    pub(super) fn trash_backup(&self, backup: &RemoteBackup) -> DriveResult<()> {
        if backup.folder_id != self.folder_id || !valid_drive_id(&backup.file_id) {
            return Err("This backup does not belong to the connected folder.");
        }
        let url = format!("{DRIVE}/files/{}", backup.file_id);
        let file: TrashTarget = decode(
            self.session
                .agent
                .get(&url)
                .header(
                    "Authorization",
                    format!("Bearer {}", self.session.token.access_token),
                )
                .query(
                    "fields",
                    "id,parents,md5Checksum,trashed,capabilities(canTrash)",
                )
                .call(),
        )?;
        validate_trash_target(&file, backup)?;
        if file.trashed {
            return Ok(());
        }
        let response: TrashTarget = decode(
            self.session
                .agent
                .patch(&url)
                .header(
                    "Authorization",
                    format!("Bearer {}", self.session.token.access_token),
                )
                .query("fields", "id,trashed")
                .send_json(serde_json::json!({"trashed":true})),
        )?;
        if response.id != backup.file_id || !response.trashed {
            return Err(REQUEST_FAILED);
        }
        Ok(())
    }

    pub(super) fn download(&self, backup: &RemoteBackup) -> DriveResult<Vec<u8>> {
        let response = self
            .session
            .agent
            .get(format!("{DRIVE}/files/{}", backup.file_id))
            .query("alt", "media")
            .header(
                "Authorization",
                format!("Bearer {}", self.session.token.access_token),
            )
            .call();
        read_backup(response, &backup.checksum)
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct TrashTarget {
    id: String,
    parents: Vec<String>,
    md5_checksum: String,
    trashed: bool,
    capabilities: TrashCapabilities,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct TrashCapabilities {
    can_trash: bool,
}

fn validate_trash_target(file: &TrashTarget, backup: &RemoteBackup) -> DriveResult<()> {
    if file.id != backup.file_id
        || !file.parents.contains(&backup.folder_id)
        || file.md5_checksum != backup.checksum
    {
        return Err("This backup changed or moved. Refresh Manage backups before deleting.");
    }
    if !file.trashed && !file.capabilities.can_trash {
        return Err("This account cannot move the backup to Drive Trash.");
    }
    Ok(())
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct RemoteBackup {
    file_id: String,
    checksum: String,
    folder_id: String,
}

fn restore_candidates(
    files: Vec<RemoteObject>,
    excluded: &HashSet<String>,
    folder_id: &str,
) -> BTreeMap<String, RemoteBackup> {
    let mut candidates = BTreeMap::new();
    for remote in files {
        let Some(id) = remote
            .object_id()
            .filter(|&id| !excluded.contains(id))
            .map(str::to_owned)
        else {
            continue;
        };
        let backup = remote
            .md5_checksum
            .filter(|hash| valid_object_id(hash))
            .filter(|_| remote.capabilities.can_download && valid_drive_id(&remote.id))
            .map(|checksum| RemoteBackup {
                file_id: remote.id,
                checksum,
                folder_id: folder_id.into(),
            });
        // Treat duplicates as ambiguous, even if one is unavailable to download.
        candidates
            .entry(id)
            .and_modify(|existing| *existing = None)
            .or_insert(backup);
    }
    candidates
        .into_iter()
        .filter_map(|(id, backup)| Some((id, backup?)))
        .collect()
}

fn read_backup(
    response: Result<Response<Body>, ureq::Error>,
    checksum: &str,
) -> DriveResult<Vec<u8>> {
    let mut response = response.map_err(|_| "Could not download the encrypted backup.")?;
    if !response.status().is_success() {
        return Err("Could not download the encrypted backup.");
    }
    let bytes = response
        .body_mut()
        .with_config()
        .limit(MAX_ENVELOPE as u64)
        .read_to_vec()
        .map_err(|_| "The encrypted download is incomplete or too large.")?;
    if format!("{:x}", md5::compute(&bytes)) != checksum {
        return Err("The downloaded backup failed its checksum.");
    }
    Ok(bytes)
}

fn valid_drive_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn valid_object_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn backup_status(root: &Path, id: &str, checksum: Option<&str>) -> BackupStatus {
    let Some(checksum) = checksum else {
        return BackupStatus::Unverified;
    };
    let filename = format!("{id}.vobj");
    let local = read_bounded(&root.join(&filename), MAX_ENVELOPE)
        .or_else(|_| read_bounded(&root.join("recently-deleted").join(filename), MAX_ENVELOPE));
    match local {
        Ok(blob) if format!("{:x}", md5::compute(blob.as_slice())) == checksum => {
            BackupStatus::BackedUp
        }
        _ => BackupStatus::Unverified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_comparison_distinguishes_transfer_directions_and_pending_photos() {
        assert!(compare_backup_changes(0, 0, 0).starts_with("Up to date"));
        assert!(compare_backup_changes(1, 0, 0).starts_with("Upload needed"));
        assert!(compare_backup_changes(0, 0, 1).starts_with("Upload needed"));
        assert!(compare_backup_changes(0, 2, 0).starts_with("Download needed"));
        assert!(compare_backup_changes(1, 2, 0).starts_with("Changes on both devices"));
    }

    #[test]
    fn cached_google_access_is_bound_to_account_folder_and_expiration() {
        let root = Path::new("synthetic-connection-cache");
        let mut session = Pending {
            agent: Agent::new_with_defaults(),
            token: Token {
                access_token: "synthetic-token".into(),
                expires_in: 3600,
                scope: SCOPE.into(),
                refresh_token: None,
            },
            user: Account {
                email_address: "fixture@example.test".into(),
                permission_id: "account-a".into(),
            },
            folder: Some(Folder {
                id: "folder-a".into(),
                name: FOLDER.into(),
            }),
        };
        cache_session(root, &session);
        assert!(cached_session(root, "account-a", "folder-a").is_some());
        assert!(cached_session(root, "account-b", "folder-a").is_none());
        cache_session(root, &session);
        assert!(cached_session(root, "account-a", "folder-b").is_none());
        session.token.expires_in = 0;
        cache_session(root, &session);
        assert!(cached_session(root, "account-a", "folder-a").is_none());
    }

    #[test]
    fn backup_scan_accepts_subfolders_and_skips_non_binary_items() {
        let fixture = serde_json::json!({"files":[
            {"id":"folder-1","name":"opaque-vault-folder"},
            {"id":"cloud-doc","name":"Notes"},
            {"id":"photo-1","name":"0123456789abcdef0123456789abcdef.vobj","md5Checksum":"0123456789abcdef0123456789abcdef"}
        ]});
        let page: SyncFiles = serde_json::from_value(fixture).unwrap();
        let files: Vec<_> = page
            .files
            .into_iter()
            .filter(|f| sync_file_candidate(f, ""))
            .collect();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].id, "photo-1");
    }

    #[test]
    fn large_backup_inventory_is_read_with_a_bounded_metadata_limit() {
        let files: Vec<_> = (0..1000).map(|n| serde_json::json!({"id":format!("photo-{n}"),"name":format!("{n:032x}.vobj"),"md5Checksum":"0123456789abcdef0123456789abcdef"})).collect();
        let raw = serde_json::to_vec(&serde_json::json!({"files":files})).unwrap();
        assert!(raw.len() > 64 * 1024);
        let response = Response::builder()
            .status(200)
            .body(Body::builder().data(raw))
            .unwrap();
        let page: SyncFiles = decode_limited(Ok(response), 2 * 1024 * 1024).unwrap();
        assert_eq!(page.files.len(), 1000);
    }

    #[test]
    fn callback_rejects_wrong_state_path_and_duplicates() {
        for line in [
            "GET /?state=wrong&code=abc HTTP/1.1",
            "GET /other?state=expected&code=abc HTTP/1.1",
            "GET /?state=expected&code=abc&code=def HTTP/1.1",
        ] {
            assert!(parse_callback(line, "expected").is_none());
        }
        let code = parse_callback("GET /?state=expected&code=abc%2Fdef HTTP/1.1", "expected")
            .unwrap()
            .unwrap();
        assert_eq!(code.as_str(), "abc/def");
        assert!(
            parse_callback(
                "GET /?state=expected&error=access_denied HTTP/1.1",
                "expected"
            )
            .unwrap()
            .is_err()
        );
    }

    #[test]
    fn sign_in_uses_pkce_and_only_per_file_access() {
        let (sign_in, url) = SignIn::start(Client {
            client_id: "test.apps.googleusercontent.com".into(),
            client_secret: "synthetic-client-secret".into(),
        })
        .unwrap();
        let (endpoint, query) = url.split_once('?').unwrap();
        assert_eq!(endpoint, AUTH);
        let params: HashMap<_, _> = form_urlencoded::parse(query.as_bytes()).collect();
        assert_eq!(params["scope"], SCOPE);
        assert_eq!(params["prompt"], "consent");
        assert_eq!(params["access_type"], "offline");
        assert_eq!(params["redirect_uri"], sign_in.redirect);
        assert_eq!(params["state"], sign_in.state.as_str());
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(
            params["code_challenge"],
            URL_SAFE_NO_PAD.encode(Sha256::digest(sign_in.verifier.as_bytes()))
        );
        assert!(!url.contains("synthetic-client-secret"));
    }

    #[test]
    fn confirmed_destination_is_protected_and_can_be_replaced() {
        let root = std::env::temp_dir().join(format!(
            "slate-drive-test-{}",
            hex(&random_secret().unwrap()[..16])
        ));
        fs::create_dir(&root).unwrap();
        assert_eq!(saved_destination(&root).unwrap(), None);
        let mut destination = Destination {
            account: Account {
                email_address: "fixture@example.test".into(),
                permission_id: "test-user".into(),
            },
            folder: Folder {
                id: "test-id".into(),
                name: "Slate Vault".into(),
            },
        };
        destination.save(&root).unwrap();
        let encrypted = fs::read(root.join(RECORD)).unwrap();
        assert!(
            !encrypted
                .windows(20)
                .any(|bytes| bytes == b"fixture@example.test")
        );
        assert_eq!(
            saved_destination(&root).unwrap(),
            Some("fixture@example.test\r\nMy Drive / Slate Vault".into())
        );
        destination.folder.name = "Different folder".into();
        destination.save(&root).unwrap();
        assert_eq!(
            saved_destination(&root).unwrap(),
            Some("fixture@example.test\r\nMy Drive / Different folder".into())
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn backup_requires_matching_ciphertext_and_a_complete_inventory() {
        let root = std::env::temp_dir().join(format!(
            "slate-backup-test-{}",
            hex(&random_secret().unwrap()[..16])
        ));
        let trash = root.join("recently-deleted");
        fs::create_dir_all(&trash).unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        let blob = b"synthetic encrypted photo";
        fs::write(trash.join(format!("{id}.vobj")), blob).unwrap();
        let checksum = format!("{:x}", md5::compute(blob));
        assert_eq!(
            backup_status(&root, id, Some(&checksum)),
            BackupStatus::BackedUp
        );
        assert_eq!(
            backup_status(&root, id, Some("different")),
            BackupStatus::Unverified
        );
        assert_eq!(backup_status(&root, id, None), BackupStatus::Unverified);
        let mut check = BackupCheck::default();
        assert_eq!(check.status(id), BackupStatus::Unverified);
        check.inventory = Some(HashMap::new());
        assert_eq!(check.status(id), BackupStatus::Missing);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn restore_lists_only_unique_downloadable_backups_missing_locally() {
        let missing = "00000000000000000000000000000001";
        let local = "00000000000000000000000000000002";
        let duplicate = "00000000000000000000000000000003";
        let restricted = "00000000000000000000000000000004";
        let make_file = |id: &str, file_id: &str, allowed| {
            serde_json::from_value(serde_json::json!({
                "id": file_id,
                "name": format!("{id}.vobj"),
                "md5Checksum": "0123456789abcdef0123456789abcdef",
                "capabilities": { "canDownload": allowed }
            }))
            .unwrap()
        };
        let files = vec![
            make_file(missing, "drive-file-1", true),
            make_file(local, "drive-file-2", true),
            make_file(duplicate, "drive-file-3", true),
            make_file(duplicate, "drive-file-4", false),
            make_file(restricted, "drive-file-5", false),
        ];
        let candidates = restore_candidates(files, &HashSet::from([local.into()]), "folder");
        assert_eq!(
            candidates.keys().map(String::as_str).collect::<Vec<_>>(),
            [missing]
        );
        assert_eq!(candidates[missing].file_id, "drive-file-1");
    }

    #[test]
    fn backup_deletion_rejects_changed_moved_or_restricted_targets() {
        let backup = RemoteBackup {
            file_id: "photo-file".into(),
            folder_id: "vault-folder".into(),
            checksum: "checksum".into(),
        };
        let mut file = TrashTarget {
            id: "photo-file".into(),
            parents: vec!["vault-folder".into()],
            md5_checksum: "checksum".into(),
            capabilities: TrashCapabilities { can_trash: true },
            ..Default::default()
        };
        assert!(validate_trash_target(&file, &backup).is_ok());
        file.id = "other-file".into();
        assert!(validate_trash_target(&file, &backup).is_err());
        file.id = backup.file_id.clone();
        file.parents.clear();
        assert!(validate_trash_target(&file, &backup).is_err());
        file.parents.push(backup.folder_id.clone());
        file.md5_checksum = "changed".into();
        assert!(validate_trash_target(&file, &backup).is_err());
        file.md5_checksum = backup.checksum.clone();
        file.capabilities.can_trash = false;
        assert!(validate_trash_target(&file, &backup).is_err());
        file.trashed = true;
        assert!(validate_trash_target(&file, &backup).is_ok());
    }

    #[test]
    fn restore_download_rejects_bad_checksums_and_oversized_bodies() {
        let response = |body: Body| Ok(Response::builder().status(200).body(body).unwrap());
        let data = b"synthetic encrypted content";
        let checksum = format!("{:x}", md5::compute(data));
        let result = read_backup(response(Body::builder().data(data.to_vec())), &checksum);
        assert_eq!(result.unwrap(), data);
        assert!(
            read_backup(
                response(Body::builder().data(data[..8].to_vec())),
                &checksum
            )
            .is_err()
        );
        let oversized = Body::builder().reader(std::io::repeat(0).take(MAX_ENVELOPE as u64 + 1));
        assert_eq!(
            read_backup(response(oversized), &checksum),
            Err("The encrypted download is incomplete or too large.")
        );
    }
}
