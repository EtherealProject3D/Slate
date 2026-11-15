use super::*;
use slate_core::pairing::{PairingJoin, PairingOffer};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

type CloudResult<T> = std::result::Result<T, &'static str>;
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
    next_poll: Instant,
    next_sync: Instant,
    enabled: bool,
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
            next_poll: Instant::now(),
            next_sync: Instant::now(),
            enabled: false,
        }
    }
}

struct SyncCall {
    op: u32,
    name: String,
    bytes: Vec<u8>,
    reply: mpsc::SyncSender<CloudResult<Vec<u8>>>,
}
struct SyncJob {
    calls: mpsc::Receiver<SyncCall>,
    done: Reply,
    canceled: Arc<AtomicBool>,
}
impl Drop for SyncJob {
    fn drop(&mut self) {
        self.canceled.store(true, Ordering::Relaxed);
    }
}

fn ask(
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
) -> CloudResult<Vec<u8>> {
    let drive = drive::SavedDrive::connect(root)?.ok_or("Connect Google Drive before syncing.")?;
    let vault =
        String::from_utf8(ask(send, canceled, 33, "", vec![])?).map_err(|_| "Invalid vault ID.")?;
    let prefix = format!("slate-sync-{vault}-change-");
    let local: HashSet<_> = lines(ask(send, canceled, 34, "", vec![])?)?
        .into_iter()
        .collect();
    let remote: BTreeMap<_, _> = drive
        .records(&prefix, false)?
        .into_iter()
        .map(|file| (file.name[prefix.len()..].to_owned(), file))
        .collect();
    for id in &local {
        if !remote.contains_key(id) {
            let blob = ask(send, canceled, 35, id, vec![])?;
            drive.put_record(&format!("{prefix}{id}"), &blob, false)?;
        }
    }
    for (id, record) in &remote {
        if !local.contains(id) {
            let blob = drive.record(record, 1024)?;
            if ask(send, canceled, 36, "", blob)? != id.as_bytes() {
                return Err("Sync record ID did not match.");
            }
        }
    }
    ask(send, canceled, 44, "", vec![])?;
    let wanted = lines(ask(send, canceled, 37, "", vec![])?)?;
    let existing: HashSet<_> = lines(ask(send, canceled, 40, "", vec![])?)?
        .into_iter()
        .collect();
    let mut photos = BTreeMap::<String, Vec<drive::SyncFile>>::new();
    for file in drive.records("", false)? {
        if let Some(id) = file.name.strip_suffix(".vobj") {
            photos.entry(id.to_owned()).or_default().push(file);
        }
    }
    for id in wanted {
        if existing.contains(&id) {
            let blob = ask(send, canceled, 38, &id, vec![])?;
            drive.put_record(&format!("{id}.vobj"), &blob, false)?;
        } else if let Some(files) = photos.get(&id) {
            if files.len() != 1 {
                return Err(
                    "Drive contains duplicate photo backups. Review the folder before syncing.",
                );
            }
            let blob = drive.record(&files[0], slate_core::MAX_ENVELOPE)?;
            ask(send, canceled, 41, &id, blob)?;
        }
    }
    ask(send, canceled, 39, "", vec![])?;
    Ok(Vec::new())
}

impl App {
    pub(super) fn shared_control_enabled(&self, id: usize) -> bool {
        if self.shared_busy() {
            return id == 4;
        }
        match id {
            54 | 58 => self.was_unlocked && self.shared.pending.is_none(),
            56 => self.shared.relay.is_some() && self.shared.pending.is_none(),
            57 => {
                self.shared.pending.is_none()
                    && (self.shared.approval.is_some()
                        || self.shared.offer.is_some() && self.shared.request.is_some())
            }
            _ => true,
        }
    }
    pub(super) fn has_pending_link(&self) -> bool {
        self.shared.join.is_some() || self.shared.offer.is_some()
    }
    pub(super) fn shared_busy(&self) -> bool {
        self.shared.sync.is_some()
    }
    pub(super) fn restore_sync_setting(&mut self) -> Result<()> {
        self.shared.enabled = self.store.sync_enabled()?;
        self.shared.next_sync = Instant::now();
        Ok(())
    }

    pub(super) fn cancel_shared(&mut self) {
        let enabled = self.shared.enabled;
        self.shared = Shared {
            enabled,
            ..Shared::default()
        };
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
                self.store.enable_sync()?;
                self.shared.enabled = true;
                self.start_shared_sync();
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
        text(self.flow.pass, "");
        let factor = self.device(true, false)?;
        if let Some(join) = self.shared.join.take() {
            let approval = self
                .shared
                .approval
                .take()
                .ok_or(VaultError::InvalidFormat)?;
            self.store =
                VaultSet::new(&self.root).accept_link(join, &approval, pin.as_bytes(), &factor)?;
            self.was_unlocked = true;
            self.store.enable_sync()?;
            self.shared.enabled = true;
            self.shared.next_sync = Instant::now();
            self.shared.relay = None;
            self.page(Screen::Link, "Vault linked. Sync will bring in the library. Your other vaults open with their own PINs.");
        } else if let Some(offer) = self.shared.offer.take() {
            let request = self
                .shared
                .request
                .take()
                .ok_or(VaultError::InvalidFormat)?;
            let approval = offer.approve(&mut self.store, &request, pin.as_bytes(), &factor)?;
            self.store.enable_sync()?;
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
            self.shared.enabled = true;
            self.page(Screen::Link, "Approving the new device…");
        }
        Ok(())
    }

    pub(super) fn poll_shared(&mut self) {
        if let Some(job) = &self.shared.sync {
            while let Ok(call) = job.calls.try_recv() {
                let result = if self.was_unlocked && self.store.vault.is_unlocked() {
                    self.store
                        .replication_command(call.op, &call.name, &call.bytes)
                        .map_err(|_| "Could not authenticate or apply the shared vault changes.")
                } else {
                    Err("Unlock Slate to sync.")
                };
                let _ = call.reply.send(result);
            }
            if let Ok(result) = job.done.try_recv() {
                self.shared.sync = None;
                if result.is_err() && self.was_unlocked && self.store.resume_sync().is_err() {
                    self.lock();
                    return;
                }
                let message = result.map_or_else(
                    |error| error.to_owned(),
                    |_| "Vault synced with Google Drive.".to_owned(),
                );
                if self.flow.screen.is_library() {
                    let _ = self.open_library(&message);
                } else {
                    text(self.status, &message);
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
        } else if self.shared.enabled
            && self.was_unlocked
            && self.shared.relay.is_none()
            && Instant::now() >= self.shared.next_sync
            && matches!(
                self.flow.screen,
                Screen::Albums | Screen::Photos | Screen::Trash | Screen::Link | Screen::Settings
            )
            && !self.gallery.actions_open()
            && !self.gallery.busy()
        {
            self.start_shared_sync();
        }
    }

    fn start_shared_sync(&mut self) {
        if self.shared.sync.is_some() || !self.was_unlocked {
            return;
        }
        self.shared.next_sync = Instant::now() + Duration::from_secs(30);
        let (calls, receive) = mpsc::channel();
        let (send, done) = mpsc::channel();
        let canceled = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&canceled);
        let root = self.root.clone();
        thread::spawn(move || {
            let _ = send.send(transfer(&root, &calls, &cancel));
        });
        self.shared.sync = Some(SyncJob {
            calls: receive,
            done,
            canceled,
        });
        text(self.status, "Syncing shared vault…");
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
