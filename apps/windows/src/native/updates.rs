use super::*;
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{path::Path, sync::mpsc, time::Duration};

pub(super) const VERSION: &str = "0.8.2";
const API: &str = "https://api.github.com/repos/EtherealProject3D/Slate/releases";
const OLD_TOKEN: &str = "updates.access";
const AUTO: &str = "updates.startup";
const INVALID: &str = "Update verification failed. Your installed copy has not changed.";
const WRITE: &str = "Could not save the update. Check available space and folder permissions.";
type Response<T> = std::result::Result<T, &'static str>;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    id: u64,
}
impl Release {
    fn id(&self, name: &str) -> Response<u64> {
        self.assets
            .iter()
            .find(|a| a.name == name && a.id != 0)
            .map(|a| a.id)
            .ok_or(INVALID)
    }
}
#[derive(Deserialize)]
struct Manifest {
    version: String,
    notes: String,
    windows: Installer,
}
#[derive(Deserialize, Clone)]
struct Installer {
    name: String,
    size: u64,
    sha256: String,
}
#[derive(Clone)]
struct Offer {
    installer: Installer,
    id: u64,
}
enum Reply {
    Check(String, Option<Offer>),
    Install(Vec<u8>),
}

fn read_asset(body: &mut ureq::Body, limit: u64) -> Response<Vec<u8>> {
    // ureq errors if the budget is exhausted before its final EOF read.
    // Allow one byte of lookahead, then enforce the original bound.
    let bytes = body
        .with_config()
        .limit(limit.saturating_add(1))
        .read_to_vec()
        .map_err(|_| INVALID)?;
    if bytes.len() as u64 > limit {
        return Err(INVALID);
    }
    Ok(bytes)
}

fn fetch(id: Option<u64>, limit: u64) -> Response<Vec<u8>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(120)))
        .max_redirects(0)
        .max_redirects_will_error(false)
        .build()
        .into();
    let mut url = match id {
        None => format!("{API}/latest"),
        Some(n) => format!("{API}/assets/{n}"),
    };
    for hop in 0..3 {
        let mut request = agent.get(&url).header("User-Agent", "Slate-Windows");
        if hop == 0 {
            request = request.header(
                "Accept",
                if id.is_some() {
                    "application/octet-stream"
                } else {
                    "application/vnd.github+json"
                },
            );
        }
        let mut reply = request.call().map_err(|error| match error {
            ureq::Error::StatusCode(403 | 429) => {
                "GitHub temporarily limited update checks. Please try again later."
            }
            ureq::Error::StatusCode(404) => "The Slate release is unavailable. Try again later.",
            _ => "Couldn't reach GitHub. Check your connection and try again.",
        })?;
        if reply.status().as_u16() == 200 {
            return read_asset(reply.body_mut(), limit);
        }
        if id.is_none() || !reply.status().is_redirection() {
            return Err(INVALID);
        }
        let location = reply
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .ok_or(INVALID)?;
        let uri: ureq::http::Uri = location.parse().map_err(|_| INVALID)?;
        if uri.scheme_str() != Some("https")
            || !uri
                .host()
                .is_some_and(|name| name.ends_with(".githubusercontent.com"))
        {
            return Err(INVALID);
        }
        // Each hop is a new, unauthenticated request to GitHub's asset host.
        url = location.to_string();
    }
    Err(INVALID)
}
fn version(label: &str) -> Response<[u32; 3]> {
    let parts = label
        .split('.')
        .map(str::parse::<u32>)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| INVALID)?;
    parts.try_into().map_err(|_| INVALID)
}
fn verify(data: &[u8], sig: &[u8]) -> Response<Manifest> {
    UnparsedPublicKey::new(
        &RSA_PKCS1_2048_8192_SHA256,
        include_bytes!("update-public.der"),
    )
    .verify(data, sig)
    .map_err(|_| INVALID)?;
    serde_json::from_slice(data).map_err(|_| INVALID)
}
fn check(installed: &str) -> Response<Reply> {
    let release: Release = serde_json::from_slice(&fetch(None, 512000)?).map_err(|_| INVALID)?;
    let info = verify(
        &fetch(Some(release.id("slate-update.json")?), 32768)?,
        &fetch(Some(release.id("slate-update.sig")?), 512)?,
    )?;
    if format!("v{}", info.version) != release.tag_name
        || info.windows.name != format!("Slate-Windows-{}.exe", info.version)
        || !(1..=134217728).contains(&info.windows.size)
    {
        return Err(INVALID);
    }
    if version(&info.version)? <= version(installed)? {
        return Ok(Reply::Check("You're up to date.".into(), None));
    }
    let id = release.id(&info.windows.name)?;
    Ok(Reply::Check(
        format!("Slate {} available.\r\n{}", info.version, info.notes),
        Some(Offer {
            installer: info.windows,
            id,
        }),
    ))
}
fn download(offer: Offer) -> Response<Reply> {
    let bytes = fetch(Some(offer.id), offer.installer.size)?;
    if bytes.len() as u64 != offer.installer.size
        || !format!("{:x}", Sha256::digest(&bytes)).eq_ignore_ascii_case(&offer.installer.sha256)
    {
        return Err(INVALID);
    }
    Ok(Reply::Install(bytes))
}
fn install(bytes: &[u8]) -> Response<()> {
    let current = std::env::current_exe().map_err(|_| WRITE)?;
    let pending = current.with_extension("new.exe");
    let backup = current.with_extension(format!("{VERSION}.previous"));
    if backup.exists() {
        return Err("Move the previous Slate backup out of the program folder first.");
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&pending)
        .map_err(|_| WRITE)?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if result.is_err() || fs::rename(&current, &backup).is_err() {
        let _ = fs::remove_file(pending);
        return Err(WRITE);
    }
    if fs::rename(&pending, &current).is_err()
        || std::process::Command::new(&current).spawn().is_err()
    {
        fs::rename(&backup, &current).map_err(
            |_| "Restart failed. Your original copy is in the .previous file beside Slate.",
        )?;
        return Err(WRITE);
    }
    Ok(())
}
pub(super) struct Updates {
    pub(super) auto: bool,
    pub(super) message: String,
    offer: Option<Offer>,
    job: Option<mpsc::Receiver<Response<Reply>>>,
}
impl Updates {
    pub(super) fn new(root: &Path) -> Self {
        // 0.8.0 saved a DPAPI-protected GitHub token. Public releases never
        // read this credential, even if Windows prevents removing the file.
        let retired = fs::remove_file(root.join(OLD_TOKEN));
        let mut state = Self {
            auto: root.join(AUTO).is_file(),
            message: "Get signed updates from GitHub. You choose when to install.".into(),
            offer: None,
            job: None,
        };
        if retired.is_err_and(|err| err.kind() != std::io::ErrorKind::NotFound) {
            state.message =
                "Slate could not remove the old update token. Revoke it in GitHub settings.".into();
        } else if state.auto {
            state.start(None);
        }
        state
    }
    pub(super) fn available(&self) -> bool {
        self.offer.is_some()
    }
    pub(super) fn busy(&self) -> bool {
        self.job.is_some()
    }
    fn start(&mut self, install: Option<Offer>) {
        if self.busy() {
            return;
        }
        self.message = if install.is_some() {
            "Downloading and verifying Slate…"
        } else {
            self.offer = None;
            "Checking for updates…"
        }
        .into();
        let (send, recv) = mpsc::channel();
        self.job = Some(recv);
        std::thread::spawn(move || {
            let _ = send.send(match install {
                Some(offer) => download(offer),
                None => check(VERSION),
            });
        });
    }
}
impl App {
    pub(super) fn update_command(&mut self, id: usize) {
        if id == 106 && self.flow.screen == Screen::Settings {
            self.clear_fields();
            self.page(Screen::Updates, &self.updates.message.clone());
            return;
        }
        if self.flow.screen != Screen::Updates {
            return;
        }
        if id == 107 {
            self.clear_fields();
            self.page(Screen::Settings, "");
            return;
        }
        if self.updates.busy() {
            return;
        }
        let u = &mut self.updates;
        match id {
            108 => u.start(None),
            109 => {
                if let Some(offer) = u.offer.clone() {
                    u.start(Some(offer));
                }
            }
            110 => {
                let path = self.root.join(AUTO);
                if (if u.auto {
                    fs::remove_file(path)
                } else {
                    fs::write(path, b"1")
                })
                .is_ok()
                {
                    u.auto = !u.auto;
                } else {
                    u.message = WRITE.into();
                }
            }
            _ => return,
        }
        text(self.status, &u.message);
        self.render();
    }
    pub(super) fn poll_updates(&mut self) {
        let Some(job) = &self.updates.job else {
            return;
        };
        let reply = match job.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => Err("The update check stopped. Try again."),
            Ok(reply) => reply,
        };
        let u = &mut self.updates;
        u.job = None;
        match reply {
            Ok(Reply::Check(message, offer)) => {
                u.message = message;
                u.offer = offer;
            }
            Ok(Reply::Install(bytes)) => {
                if self.flow.screen == Screen::Updates
                    && self.was_unlocked
                    && self.store.vault.is_unlocked()
                {
                    match install(&bytes) {
                        Ok(()) => {
                            unsafe {
                                PostMessageW(self.window, WM_CLOSE, 0, 0);
                            };
                            return;
                        }
                        Err(e) => u.message = e.into(),
                    }
                } else {
                    u.message =
                        "Installation paused. Choose Download and restart to try again.".into();
                }
            }
            Err(e) => {
                u.message = e.into();
            }
        }
        if self.flow.screen == Screen::Updates {
            text(self.status, &u.message);
            self.render();
        } else if self.flow.screen == Screen::Settings {
            self.render();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Run against the signed packages in SLATE_RELEASE_DIR before publishing"]
    fn check_release_packages() {
        let root = PathBuf::from(std::env::var_os("SLATE_RELEASE_DIR").unwrap());
        let bytes = fs::read(root.join("slate-update.json")).unwrap();
        let signature = fs::read(root.join("slate-update.sig")).unwrap();
        let manifest = verify(&bytes, &signature).unwrap();
        assert_eq!(manifest.version, VERSION);
        let exe = fs::read(root.join(manifest.windows.name)).unwrap();
        assert_eq!(manifest.windows.size, exe.len() as u64);
        assert_eq!(
            manifest.windows.sha256,
            format!("{:x}", Sha256::digest(&exe))
        );
        let mut tampered = bytes;
        tampered[0] ^= 1;
        assert!(verify(&tampered, &signature).is_err());
    }
    #[test]
    fn public_updates_retire_only_the_old_github_credential() {
        let directory =
            std::env::temp_dir().join(format!("slate-update-test-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join(OLD_TOKEN), b"retired").unwrap();
        fs::write(directory.join("unrelated"), b"keep").unwrap();
        let state = Updates::new(&directory);
        assert!(!directory.join(OLD_TOKEN).exists());
        assert!(directory.join("unrelated").is_file());
        assert!(!state.auto && !state.busy());
        assert!(!Updates::new(&directory).busy());
        fs::remove_file(directory.join("unrelated")).unwrap();
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn downloads_accept_exact_length_and_reject_trailing_data() {
        let mut exact = ureq::Body::builder().data(vec![7; 4096]);
        assert_eq!(read_asset(&mut exact, 4096).unwrap(), vec![7; 4096]);
        let mut too_long = ureq::Body::builder().data(vec![7; 4097]);
        assert!(read_asset(&mut too_long, 4096).is_err());
    }

    #[test]
    #[ignore = "Run after publishing to check anonymous metadata and installer downloads"]
    fn public_release_download() {
        let Reply::Check(_, Some(offer)) = check("0.0.0").unwrap() else {
            panic!("Expected a newer signed Slate release.");
        };
        assert!(matches!(download(offer).unwrap(), Reply::Install(_)));
    }

    #[test]
    fn updates_compare_numerically_and_reject_unsigned_metadata() {
        assert!(version("0.10.0").unwrap() > version(VERSION).unwrap());
        assert!(version("1.0").is_err());
        assert!(verify(br#"{"version":"9.9.9"}"#, &[0; 384]).is_err());
    }
}
