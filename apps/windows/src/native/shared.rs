use super::*;
use slate_core::pairing::{PairingJoin, PairingOffer};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

pub(super) type CloudResult<T> = std::result::Result<T, &'static str>;
type Reply = mpsc::Receiver<CloudResult<Vec<u8>>>;

pub(super) struct Shared {
    offer: Option<PairingOffer>,
    join: Option<PairingJoin>,
    qr: Option<qrcode::QrCode>,
    relay: Option<String>,
    folder: Option<String>,
    request: Option<Vec<u8>>,
    approval: Option<Vec<u8>>,
    code: Option<String>,
    pending: Option<Reply>,
    sync: Option<SyncJob>,
    pub(super) setup_store: Option<LocalVault>,
    next_poll: Instant,
    namespace: Option<String>,
    label: String,
    pub(super) prepared: Option<Vec<u8>>,
    pub(super) retry: bool,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            offer: None,
            join: None,
            qr: None,
            relay: None,
            folder: None,
            request: None,
            approval: None,
            code: None,
            pending: None,
            sync: None,
            setup_store: None,
            next_poll: Instant::now(),
            namespace: None,
            label: String::new(),
            prepared: None,
            retry: false,
        }
    }
}

pub(super) struct SyncCall {
    op: u32,
    name: String,
    bytes: Vec<u8>,
    reply: mpsc::SyncSender<CloudResult<Vec<u8>>>,
}
struct SyncJob {
    calls: mpsc::Receiver<SyncCall>,
    done: Reply,
    canceled: Arc<AtomicBool>,
    direction: Transfer,
    namespace: Option<String>,
}

#[derive(Clone, Copy)]
pub(super) enum Transfer {
    Upload,
    Download,
    Preview,
    Sync,
    UploadOnly,
    DownloadOnly,
    Verify,
}
impl Drop for SyncJob {
    fn drop(&mut self) {
        self.canceled.store(true, Ordering::Relaxed);
    }
}

pub(super) fn ask(
    send: &mpsc::Sender<SyncCall>,
    canceled: &AtomicBool,
    op: u32,
    name: &str,
    bytes: Vec<u8>,
) -> CloudResult<Vec<u8>> {
    if canceled.load(Ordering::Relaxed) {
        return Err("Sync canceled.");
    }
    let (reply, receive) = mpsc::sync_channel(1);
    send.send(SyncCall {
        op,
        name: name.to_owned(),
        bytes,
        reply,
    })
    .map_err(|_| "Sync canceled.")?;
    loop {
        if canceled.load(Ordering::Relaxed) {
            return Err("Sync canceled.");
        }
        match receive.recv_timeout(Duration::from_millis(250)) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return Err("Sync canceled."),
        }
    }
}

pub(super) fn progress(
    send: &mpsc::Sender<SyncCall>,
    canceled: &AtomicBool,
    message: String,
) -> CloudResult<()> {
    if canceled.load(Ordering::Relaxed) {
        return Err("Transfer canceled.");
    }
    let (reply, _) = mpsc::sync_channel(1);
    send.send(SyncCall {
        op: 0,
        name: message,
        bytes: vec![],
        reply,
    })
    .map_err(|_| "Transfer canceled.")
}

fn lines(raw: Vec<u8>) -> CloudResult<Vec<String>> {
    let text = String::from_utf8(raw).map_err(|_| "Invalid vault sync response.")?;
    Ok(text
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

fn transfer(
    root: &std::path::Path,
    send: &mpsc::Sender<SyncCall>,
    canceled: &AtomicBool,
    direction: Transfer,
    approval: Option<(String, Vec<u8>)>,
    parent: String,
    prepared: Option<Vec<u8>>,
) -> CloudResult<Vec<u8>> {
    if !matches!(direction, Transfer::Upload | Transfer::Download) {
        return super::smart_sync::transfer(root, send, canceled, direction, parent, prepared);
    }
    let upload = matches!(direction, Transfer::Upload);
    progress(send, canceled, "Connecting to Google Drive…".into())?;
    let mut drive =
        drive::SavedDrive::connect(root)?.ok_or("Connect Google Drive before syncing.")?;
    if !parent.is_empty() && drive.folder_id() != parent {
        drive.use_folder(root, &parent)?;
    }
    if let Some((name, packet)) = &approval
        && drive
            .records(name, true)?
            .iter()
            .all(|file| file.name != *name)
    {
        drive.put_record(name, packet, true)?;
    }
    let vault =
        String::from_utf8(ask(send, canceled, 33, "", vec![])?).map_err(|_| "Invalid vault ID.")?;
    let prefix = format!("slate-sync-{vault}-change-");
    let namespace = String::from_utf8(ask(send, canceled, 47, "", vec![])?)
        .map_err(|_| "Invalid vault folder.")?;
    progress(send, canceled, "Reading the existing backup folder…".into())?;
    let legacy = drive.records("", false)?;
    progress(
        send,
        canceled,
        "Opening this vault’s private backup folder…".into(),
    )?;
    drive.scope(&namespace)?;
    if !drive
        .records("slate-migration-v1", false)?
        .iter()
        .any(|file| file.name == "slate-migration-v1")
    {
        let total = legacy.len();
        for (index, file) in legacy.into_iter().enumerate() {
            progress(
                send,
                canceled,
                format!("Migrating old backups: checking {} of {total}…", index + 1),
            )?;
            if canceled.load(Ordering::Relaxed) {
                return Err("Transfer canceled.");
            }
            if file.name.starts_with(&prefix) {
                let blob = drive.record(&file, 1024)?;
                drive.put_record(&file.name, &blob, false)?;
            } else if let Some(id) = file.name.strip_suffix(".vobj") {
                if id.len() != 32 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
                    continue;
                }
                let blob = drive.record(&file, slate_core::MAX_ENVELOPE)?;
                if ask(send, canceled, 48, id, blob.clone())? == [1] {
                    drive.put_record(&file.name, &blob, false)?;
                }
            }
        }
        drive.put_record("slate-migration-v1", b"complete", false)?;
    }

    progress(
        send,
        canceled,
        "Comparing this vault’s library changes…".into(),
    )?;
    let local: HashSet<_> = lines(ask(send, canceled, 34, "", vec![])?)?
        .into_iter()
        .collect();
    let remote: BTreeMap<_, _> = drive
        .records(&prefix, false)?
        .into_iter()
        .map(|file| (file.name[prefix.len()..].to_owned(), file))
        .collect();
    if upload {
        for (index, id) in local
            .iter()
            .filter(|id| !remote.contains_key(*id))
            .enumerate()
        {
            progress(
                send,
                canceled,
                format!(
                    "Checking library records: {} of {}…",
                    index + 1,
                    local.len()
                ),
            )?;
            if !remote.contains_key(id) {
                let blob = ask(send, canceled, 35, id, vec![])?;
                drive.put_record(&format!("{prefix}{id}"), &blob, false)?;
            }
        }
    }
    if !upload {
        for (index, (id, record)) in remote
            .iter()
            .filter(|(id, _)| !local.contains(*id))
            .enumerate()
        {
            progress(
                send,
                canceled,
                format!(
                    "Downloading library changes: {} of {}…",
                    index + 1,
                    remote.len()
                ),
            )?;
            if !local.contains(id) {
                let blob = drive.record(record, 1024)?;
                if ask(send, canceled, 36, "", blob)? != id.as_bytes() {
                    return Err("Sync record ID did not match.");
                }
            }
        }
    }
    if !upload {
        ask(send, canceled, 44, "", vec![])?;
    }
    let wanted = lines(ask(
        send,
        canceled,
        if upload { 78 } else { 37 },
        "",
        vec![],
    )?)?;
    let existing: HashSet<_> = lines(ask(send, canceled, 40, "", vec![])?)?
        .into_iter()
        .collect();
    let mut photos = BTreeMap::<String, Vec<drive::SyncFile>>::new();
    for file in drive.records("", false)? {
        if let Some(id) = file.name.strip_suffix(".vobj") {
            photos.entry(id.to_owned()).or_default().push(file);
        }
    }
    let manifest: serde_json::Value = serde_json::from_slice(&ask(send, canceled, 80, "", vec![])?)
        .map_err(|_| "Invalid backup manifest.")?;
    let checksums = manifest["photos"]
        .as_object()
        .ok_or("Invalid backup manifest.")?;
    let wanted: Vec<_> = wanted
        .into_iter()
        .filter(|id| {
            if upload {
                photos.get(id).is_none_or(|files| {
                    files.len() != 1
                        || checksums.get(id).and_then(|v| v.as_str())
                            != Some(files[0].md5_checksum.as_str())
                })
            } else {
                !existing.contains(id)
            }
        })
        .collect();
    let total = wanted.len();
    for (index, id) in wanted.into_iter().enumerate() {
        progress(
            send,
            canceled,
            format!(
                "{} photo {} of {total}…",
                if upload {
                    "Uploading/checking"
                } else {
                    "Downloading/checking"
                },
                index + 1
            ),
        )?;
        if upload && existing.contains(&id) {
            let blob = ask(send, canceled, 38, &id, vec![])?;
            drive.put_record(&format!("{id}.vobj"), &blob, false)?;
        } else if !upload
            && !existing.contains(&id)
            && let Some(files) = photos.get(&id)
        {
            if files.len() != 1 {
                return Err(
                    "Drive contains duplicate photo backups. Review the folder before syncing.",
                );
            }
            let blob = drive.record(&files[0], slate_core::MAX_ENVELOPE)?;
            ask(send, canceled, 41, &id, blob)?;
        }
    }
    if !upload {
        ask(send, canceled, 39, "", vec![])?;
    }
    if let Some((name, _)) = approval {
        drive.put_record(
            &name.replacen("slate-approval-", "slate-ready-", 1),
            b"complete",
            true,
        )?;
    }
    Ok(Vec::new())
}

impl App {
    pub(super) fn shared_control_enabled(&self, id: usize) -> bool {
        if self.shared_busy() {
            return id == 4 || id == 12 && self.flow.screen == Screen::Drive;
        }
        match id {
            54 | 58 => self.was_unlocked && self.shared.pending.is_none(),
            60 => !self.receiving_link(),
            56 => self.shared.relay.is_some() && self.shared.pending.is_none(),
            57 => {
                self.shared.pending.is_none()
                    && (self.shared.approval.is_some()
                        || self.shared.offer.is_some() && self.shared.request.is_some())
            }
            _ => true,
        }
    }
    pub(super) fn refresh_vault_identity(&mut self) {
        self.shared.namespace = self.store.cloud_namespace().ok();
        self.shared.label = self
            .store
            .vault
            .sync_id()
            .map(|id| format!("Vault {}", &id[..8]))
            .unwrap_or_default();
    }
    pub(super) fn vault_backup_summary(&self) -> String {
        let Some(namespace) = &self.shared.namespace else {
            return "Unlock a vault to view its backup status.".into();
        };
        let age = |direction| {
            let path = self.root.join(format!("backup-{namespace}-{direction}"));
            let seconds = fs::read_to_string(path)
                .ok()
                .and_then(|s| s.parse::<u64>().ok());
            seconds.map_or_else(
                || "Never here".to_owned(),
                |seconds| {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    let minutes = now.saturating_sub(seconds) / 60;
                    if minutes == 0 {
                        "Just now".into()
                    } else if minutes < 60 {
                        format!("{minutes}m ago")
                    } else if minutes < 1440 {
                        format!("{}h ago", minutes / 60)
                    } else {
                        format!("{}d ago", minutes / 1440)
                    }
                },
            )
        };
        format!(
            "{} · Upload: {} · Download: {} · {}",
            self.shared.label,
            age("upload"),
            age("download"),
            self.backup.summary()
        )
    }
    pub(super) fn receiving_link(&self) -> bool {
        self.shared.join.is_some()
    }

    pub(super) fn has_pending_link(&self) -> bool {
        self.shared.join.is_some() || self.shared.offer.is_some()
    }
    pub(super) fn shared_busy(&self) -> bool {
        self.shared.sync.is_some()
    }
    pub(super) fn cancel_shared(&mut self) {
        self.shared = Shared::default();
    }

    pub(super) fn shared_command(&mut self, id: usize) -> Result<()> {
        match id {
            54 => {
                if !self.store.vault.is_unlocked() {
                    return Err(VaultError::Locked);
                }
                self.cancel_shared();
                self.clear_fields();
                let offer = PairingOffer::new()?;
                let qr = offer.qr_text();
                let relay = offer.relay_id();
                let root = self.root.clone();
                let (send, receive) = mpsc::channel();
                thread::spawn(move || {
                    let result = (|| {
                        let drive = drive::SavedDrive::connect(&root)?
                            .ok_or("Connect Google Drive before linking devices.")?;
                        Ok(format!("{}|{}", *qr, drive.folder_id()).into_bytes())
                    })();
                    let _ = send.send(result);
                });
                self.shared.offer = Some(offer);
                self.shared.relay = Some(relay);
                self.shared.pending = Some(receive);
                self.page(Screen::Link, "Preparing a five-minute device invitation…");
            }
            55 if self.flow.screen != Screen::Link => self.page(
                Screen::Link,
                "Paste the invitation copied from Android below, or choose Scan QR image.",
            ),
            55 => self.scan_link_image()?,
            56 => {
                self.shared.next_poll = Instant::now();
                self.poll_shared();
            }
            57 => self.confirm_shared()?,
            58 => {
                self.start_shared_transfer(Transfer::Download);
            }
            59 => {
                self.cancel_shared();
                self.clear_fields();
                if self.was_unlocked {
                    self.open_library("Choose an album.")?;
                } else {
                    self.page(Screen::Create, "Create a vault or connect an existing one.");
                }
            }
            60 => {
                let text = input(self.flow.album_name);
                self.accept_link_text(&text)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn scan_link_image(&mut self) -> Result<()> {
        let Some(path) = self.choose_link_image() else {
            return Ok(());
        };
        let raw = read_bounded(&path, 8 * 1024 * 1024)?;
        let mut reader = image::ImageReader::new(Cursor::new(&raw)).with_guessed_format()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(64 * 1024 * 1024);
        reader.limits(limits);
        let image = reader
            .decode()
            .map_err(|_| VaultError::InvalidFormat)?
            .to_luma8();
        if image.width() > 8192 || image.height() > 8192 {
            return Err(VaultError::TooLarge);
        }
        let mut decoder = quircs::Quirc::default();
        let text = decoder
            .identify(image.width() as usize, image.height() as usize, &image)
            .filter_map(|code| code.ok()?.decode().ok())
            .filter_map(|code| String::from_utf8(code.payload).ok())
            .find(|text| text.starts_with("slate-link-v1:"))
            .ok_or(VaultError::InvalidFormat)?;
        self.accept_link_text(&text)
    }

    fn accept_link_text(&mut self, text: &str) -> Result<()> {
        let (qr, folder) = text
            .trim()
            .split_once('|')
            .ok_or(VaultError::InvalidFormat)?;
        if folder.is_empty()
            || folder.len() > 256
            || !folder
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        {
            return Err(VaultError::InvalidFormat);
        }
        let join = PairingJoin::from_qr(qr)?;
        let request = join.request()?;
        self.cancel_shared();
        self.clear_fields();
        self.shared.relay = Some(join.relay_id());
        self.shared.code = Some(join.confirmation_code());
        self.shared.folder = Some(folder.to_owned());
        self.shared.join = Some(join);
        self.shared.request = Some(request);
        self.page(
            Screen::Link,
            "Connect Google Drive, then choose Check link. Compare the code on the other device.",
        );
        Ok(())
    }

    fn choose_link_image(&self) -> Option<PathBuf> {
        let mut path = vec![0u16; 32768];
        let filter = wide("QR image\0*.png;*.jpg;*.jpeg\0\0");
        let mut dialog: OPENFILENAMEW = unsafe { std::mem::zeroed() };
        dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        dialog.hwndOwner = self.window;
        dialog.lpstrFilter = filter.as_ptr();
        dialog.lpstrFile = path.as_mut_ptr();
        dialog.nMaxFile = path.len() as u32;
        dialog.Flags = OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR;
        if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
            return None;
        }
        let end = path.iter().position(|value| *value == 0)?;
        Some(PathBuf::from(std::ffi::OsString::from_wide(&path[..end])))
    }

    fn confirm_shared(&mut self) -> Result<()> {
        let pin = input(self.flow.pass);
        let local_pin = input(self.flow.album_name);
        text(self.flow.album_name, "");
        text(self.flow.pass, "");
        let factor = self.device(true, false)?;
        if let Some(join) = self.shared.join.take() {
            let approval = self
                .shared
                .approval
                .take()
                .ok_or(VaultError::InvalidFormat)?;
            let connected = VaultSet::new(&self.root).connect_link(
                join,
                &approval,
                pin.as_bytes(),
                if local_pin.is_empty() {
                    pin.as_bytes()
                } else {
                    local_pin.as_bytes()
                },
                &factor,
            );
            self.store = match connected {
                Ok(store) => store,
                Err(error) => {
                    self.cancel_shared();
                    return Err(error);
                }
            };
            self.was_unlocked = true;
            self.shared.relay = None;
            self.page(Screen::Link, "Vault connected. Choose Download changes to fetch this vault. Other PIN vaults stay separate.");
        } else if let Some(offer) = self.shared.offer.take() {
            let request = self
                .shared
                .request
                .take()
                .ok_or(VaultError::InvalidFormat)?;
            let approval = offer.approve(&mut self.store, &request, pin.as_bytes(), &factor)?;
            let name = format!(
                "slate-link-{}-approval",
                self.shared
                    .relay
                    .as_deref()
                    .ok_or(VaultError::InvalidFormat)?
            );
            let root = self.root.clone();
            let (send, receive) = mpsc::channel();
            thread::spawn(move || {
                let result = (|| {
                    let drive =
                        drive::SavedDrive::connect(&root)?.ok_or("Connect Google Drive.")?;
                    drive.put_record(&name, &approval, true)?;
                    Ok(vec![])
                })();
                let _ = send.send(result);
            });
            self.shared.pending = Some(receive);
            self.page(Screen::Link, "Approving the new device…");
        }
        Ok(())
    }

    pub(super) fn poll_shared(&mut self) {
        if let Some(job) = &self.shared.sync {
            while let Ok(call) = job.calls.try_recv() {
                let result = if self.was_unlocked && self.store.vault.is_unlocked() {
                    self.last_activity = Instant::now();
                    self.store.vault.touch();
                    if call.op == 0 {
                        text(self.status, &call.name);
                        Ok(Vec::new())
                    } else {
                        let store = self.shared.setup_store.as_mut().unwrap_or(&mut self.store);
                        store.vault.touch();
                        store
                            .replication_command(call.op, &call.name, &call.bytes)
                            .map_err(|_| "Could not authenticate or apply the vault changes.")
                    }
                } else {
                    Err("Unlock Slate to transfer backups.")
                };
                let _ = call.reply.send(result);
            }
            if let Ok(result) = job.done.try_recv() {
                let direction = job.direction;
                if !matches!(direction, Transfer::Upload | Transfer::Download) {
                    self.shared.sync = None;
                    self.complete_smart_sync(result, direction);
                    return;
                }
                if result.is_ok()
                    && let Some(namespace) = &job.namespace
                {
                    let seconds = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    let _ = fs::write(
                        self.root.join(format!(
                            "backup-{namespace}-{}",
                            if matches!(direction, Transfer::Upload) {
                                "upload"
                            } else {
                                "download"
                            }
                        )),
                        seconds.to_string(),
                    );
                }
                self.shared.sync = None;
                let device_setup = self.shared.setup_store.take().is_some();
                if result.is_err() && self.was_unlocked && self.store.resume_sync().is_err() {
                    self.lock();
                    return;
                }
                let message = result.map_or_else(
                    |error| error.to_owned(),
                    |_| {
                        if device_setup {
                            return "New device approved. Its vault backup is ready.".into();
                        }
                        match direction {
                            Transfer::Upload => "Library backup uploaded.",
                            Transfer::Download => "Library synced from backup.",
                            _ => "Sync finished.",
                        }
                        .to_owned()
                    },
                );
                if self.flow.screen.is_library() {
                    let _ = self.open_library(&message);
                } else {
                    text(self.status, &message);
                }
                self.render();
                unsafe {
                    InvalidateRect(self.window, std::ptr::null(), 1);
                }
            }
            return;
        }
        if let Some(reply) = &self.shared.pending {
            if let Ok(result) = reply.try_recv() {
                self.shared.pending = None;
                match result {
                    Err(message) => text(self.status, message),
                    Ok(data) if data.starts_with(b"slate-link-v1:") => {
                        if let Ok(qr) = qrcode::QrCode::new(&data) {
                            self.shared.qr = Some(qr);
                        }
                        text(
                            self.status,
                            "Scan the QR with Slate on the new device. Then compare the code and enter this vault’s PIN to approve.",
                        );
                    }
                    Ok(data) if !data.is_empty() => {
                        if self.shared.join.is_some() {
                            self.shared.approval = Some(data);
                        } else if let Some(offer) = &self.shared.offer {
                            match offer.confirmation_code(&data) {
                                Ok(code) => {
                                    self.shared.code = Some(code);
                                    self.shared.request = Some(data);
                                }
                                Err(_) => {
                                    text(self.status, "The link request could not be verified.")
                                }
                            }
                        }
                        if let Some(code) = &self.shared.code {
                            text(
                                self.status,
                                &format!(
                                    "Compare code {code} on both devices. Enter the vault PIN and choose Confirm link."
                                ),
                            );
                        }
                    }
                    Ok(_) => {
                        if self.shared.offer.is_none() && self.shared.join.is_none() {
                            self.shared.relay = None;
                            self.shared.qr = None;
                            text(
                                self.status,
                                "New device approved. Enter the vault PIN on that device.",
                            );
                        }
                    }
                }
                self.render();
                unsafe {
                    InvalidateRect(self.window, std::ptr::null(), 0);
                }
            }
            return;
        }
        if self.shared.relay.is_some()
            && self.flow.screen == Screen::Link
            && Instant::now() >= self.shared.next_poll
            && self.shared.approval.is_none()
            && !(self.shared.request.is_some() && self.shared.offer.is_some())
        {
            self.shared.next_poll = Instant::now() + Duration::from_secs(4);
            let relay = self.shared.relay.clone().unwrap_or_default();
            let join = self.shared.join.is_some();
            let folder = self.shared.folder.clone();
            let request = self.shared.request.clone();
            let root = self.root.clone();
            let (send, reply) = mpsc::channel();
            thread::spawn(move || {
                let result = (|| {
                    let mut drive = drive::SavedDrive::connect(&root)?
                        .ok_or("Connect Google Drive before linking.")?;
                    if join {
                        if let Some(folder) = folder {
                            drive.use_folder(&root, &folder)?;
                        }
                        drive.put_record(
                            &format!("slate-link-{relay}-request"),
                            request.as_deref().ok_or("Missing link request.")?,
                            true,
                        )?;
                    }
                    let name = format!(
                        "slate-link-{relay}-{}",
                        if join { "approval" } else { "request" }
                    );
                    let records: Vec<_> = drive
                        .records(&name, true)?
                        .into_iter()
                        .filter(|file| file.name == name)
                        .collect();
                    if records.len() > 1 {
                        return Err(
                            "More than one device requested this link. Cancel and start again.",
                        );
                    }
                    records
                        .first()
                        .map_or(Ok(vec![]), |file| drive.record(file, 1024))
                })();
                let _ = send.send(result);
            });
            self.shared.pending = Some(reply);
        }
    }

    pub(super) fn start_shared_transfer(&mut self, direction: Transfer) {
        self.start_shared_transfer_for_device(direction, None);
    }
    pub(super) fn start_shared_transfer_for_device(
        &mut self,
        direction: Transfer,
        approval: Option<(String, Vec<u8>)>,
    ) {
        if self.shared.sync.is_some() || self.shared.pending.is_some() || !self.was_unlocked {
            return;
        }
        if !self.store.vault.is_unlocked() {
            self.lock();
            return;
        }
        let (calls, receive) = mpsc::channel();
        let (send, done) = mpsc::channel();
        let canceled = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&canceled);
        self.refresh_vault_identity();
        let root = self.root.clone();
        let parent = self.vault_ui.parent.clone();
        let prepared = self.shared.prepared.clone();
        thread::spawn(move || {
            let _ = send.send(transfer(
                &root, &calls, &cancel, direction, approval, parent, prepared,
            ));
        });
        let namespace = if let Some(store) = &mut self.shared.setup_store {
            store.cloud_namespace().ok()
        } else {
            self.store.cloud_namespace().ok()
        };
        self.shared.sync = Some(SyncJob {
            namespace,
            calls: receive,
            done,
            canceled,
            direction,
        });
        text(
            self.status,
            match direction {
                Transfer::Upload => "Uploading library backup…",
                Transfer::Download => "Syncing from backup…",
                _ => "Checking changes…",
            },
        );
        self.render();
        unsafe {
            InvalidateRect(self.window, std::ptr::null(), 1);
        }
    }

    pub(super) fn paint_shared(&self, dc: HDC, area: RECT) {
        if let Some(qr) = &self.shared.qr {
            let modules = qr.width() as i32;
            let unit = ((area.bottom - 290).min(300) / (modules + 8)).max(1);
            let side = (modules + 8) * unit;
            let left = area.right - side - 32;
            let top = 168;
            unsafe {
                let white = CreateSolidBrush(0xffffff);
                FillRect(dc, &layout::rect(left, top, side, side), white);
                DeleteObject(white);
                let black = CreateSolidBrush(0);
                for y in 0..modules {
                    for x in 0..modules {
                        if qr[(x as usize, y as usize)] == qrcode::Color::Dark {
                            FillRect(
                                dc,
                                &layout::rect(
                                    left + (x + 4) * unit,
                                    top + (y + 4) * unit,
                                    unit,
                                    unit,
                                ),
                                black,
                            );
                        }
                    }
                }
                DeleteObject(black);
            }
        }
    }
}
