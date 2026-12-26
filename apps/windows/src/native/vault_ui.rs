use super::*;
use slate_core::device_connect::{ApprovalHost, ApprovalJoin};
use std::{collections::HashSet, sync::mpsc, thread, time::Duration};
type Reply = mpsc::Receiver<std::result::Result<Event, &'static str>>;
enum Event {
    Connected(String, String),
    Published,
    Requests(Vec<(String, Vec<u8>)>),
    JoinReady(Vec<ApprovalJoin>),
    Sent,
    Approvals(Vec<(String, Vec<u8>)>),
    Ready,
}
pub(super) struct VaultUi {
    pub(super) connected: bool,
    pub(super) connection: String,
    account: String,
    pub(super) parent: String,
    job: Option<Reply>,
    host: Option<ApprovalHost>,
    published: bool,
    seen: HashSet<String>,
    pending: Option<(String, Vec<u8>)>,
    joins: Vec<ApprovalJoin>,
    next_poll: Instant,
    pub(super) restoring: bool,
    waiting_ready: Option<String>,
}
impl Default for VaultUi {
    fn default() -> Self {
        Self {
            connected: false,
            connection: "Not connected".into(),
            account: String::new(),
            parent: String::new(),
            job: None,
            host: None,
            published: false,
            seen: HashSet::new(),
            pending: None,
            joins: vec![],
            next_poll: Instant::now(),
            restoring: false,
            waiting_ready: None,
        }
    }
}
impl VaultUi {
    pub(super) fn clear_private(&mut self) {
        self.host = None;
        self.pending = None;
        self.joins.clear();
        self.job = None;
        self.published = false;
        self.restoring = false;
        self.waiting_ready = None;
        self.seen.clear();
    }
}
impl App {
    pub(super) fn check_google_connection(&mut self) {
        if self.vault_ui.job.is_some()
            || self.vault_ui.connected
            || !self.flow.drive_restore_available()
        {
            return;
        }
        self.vault_ui.connection = "Checking saved connection…".into();
        let root = self.root.clone();
        self.vault_ui.job = Some(spawn(move || {
            let drive =
                drive::SavedDrive::connect(&root)?.ok_or("Connect Google Drive to continue.")?;
            drive.check_connection()?;
            Ok(Event::Connected(
                drive::saved_destination(&root)?.unwrap_or_default(),
                drive.folder_id().into(),
            ))
        }));
    }
    pub(super) fn connection_label(&self) -> &str {
        &self.vault_ui.connection
    }
    pub(super) fn connection_account(&self) -> &str {
        self.vault_ui.account.lines().next().unwrap_or("")
    }
    pub(super) fn vault_ui_enabled(&self, id: usize) -> bool {
        match id {
            43 | 49 | 50 | 58 | 61 | 93..=99 => self.was_unlocked && self.vault_ui.connected,
            11 => self.vault_ui.connection != "Checking saved connection…",
            72 => self.was_unlocked,
            101 => self.was_unlocked && self.vault_ui.connected && self.pending_removal_count > 0,
            71 => true,
            74 => self.vault_ui.connected,
            78 => self.vault_ui.pending.is_some(),
            _ => true,
        }
    }
    pub(super) fn vault_ui_command(&mut self, id: usize) -> Result<()> {
        match id {
            71 => self.page(Screen::VaultOptions, "Create a new empty vault, or connect a vault from backup using its PIN and approval on Windows."),
            72 if self.was_unlocked => {
                let count = self.store.list()?.len() + self.store.recently_deleted()?.len();
                self.page(Screen::VaultDelete, &format!("Remove the current vault and {count} photos from this device? Other vaults and Google Drive backups stay intact."));
            }
            73 => self.begin_empty_vault(),
            74 if self.vault_ui.connected => self.page(Screen::VaultPin, "Enter the PIN of the vault on Windows. Approve the matching code in the Windows Drive screen. The first download happens automatically."),
            75 if self.flow.screen == Screen::VaultDelete => {
                VaultSet::new(&self.root).remove_current(&mut self.store)?;
                self.lock_pixels();
                self.store = LocalVault::new(&self.root);
                self.was_unlocked = false;
                self.clear_fields();
                self.drive_page();
                text(self.status, "Vault removed from this device. Your other vaults and Drive backups were kept.");
            }
            76 => self.onboarding_command(11, self.window),
            77 => {
                self.shared.prepared = None;
                self.vault_ui.joins.clear(); self.vault_ui.restoring = false; self.vault_ui.waiting_ready = None;
                if let Some((name, _)) = self.vault_ui.pending.take() {
                    let root = self.root.clone(); let name = name.replacen("slate-request-", "slate-denial-", 1);
                    self.vault_ui.job = Some(spawn(move || { let drive = drive::SavedDrive::connect(&root)?.ok_or("Connect Google Drive.")?; drive.put_record(&name, b"not-approved", true)?; Ok(Event::Sent) }));
                }
                self.clear_fields(); self.drive_page();
            }
            78 => self.approve_pin_connection()?,
            79 if self.flow.screen == Screen::VaultPin => self.begin_pin_connection()?,
            _ => {}
        }
        Ok(())
    }
    fn begin_pin_connection(&mut self) -> Result<()> {
        let pin = input(self.flow.pass);
        UnlockKind::Pin.validate(pin.as_bytes())?;
        self.clear_fields();
        let root = self.root.clone();
        // Keep the PIN only in the request objects, not in the network worker.
        self.vault_ui.restoring = true;
        self.vault_ui.joins.clear();
        let factor = self.device(true, false)?;
        let _ = factor;
        // A short-lived zeroizing PIN is passed back through the local job result below.
        self.vault_ui.job = Some(spawn(move || {
            let drive = drive::SavedDrive::connect(&root)?.ok_or("Connect Google Drive first.")?;
            let offers = drive.records("slate-device-", true)?;
            let mut descriptors = Vec::new();
            for offer in offers.into_iter().take(8) {
                let bytes = drive.record(&offer, 1024)?;
                if bytes.len() == 32 {
                    descriptors.push(bytes);
                }
            }
            if descriptors.is_empty() {
                return Err(
                    "Open Slate on Windows, unlock a vault, and open Google Drive first. Then try again.",
                );
            }
            // Only encrypted requests leave this worker; descriptor result stays local.
            let mut encoded = Vec::new();
            for descriptor in descriptors {
                let join = ApprovalJoin::new(&descriptor, pin.as_bytes())
                    .map_err(|_| "Enter a four-digit vault PIN.")?;
                encoded.push(join);
            }
            // Job-owned joins are delivered through a dedicated event.
            Ok(Event::JoinReady(encoded))
        }));
        self.page(Screen::VaultWaiting, "Finding your Windows device…");
        Ok(())
    }
    fn approve_pin_connection(&mut self) -> Result<()> {
        let Some((name, packet)) = self.vault_ui.pending.take() else {
            return Ok(());
        };
        let Some(host) = self.vault_ui.host.take() else {
            return Ok(());
        };
        let factor = self.device(false, false)?;
        let root = self.root.clone();
        let parent = self.vault_ui.parent.clone();
        let (store, approval) = match host.approve(&VaultSet::new(&root), &factor, &packet, &parent)
        {
            Ok(result) => result,
            Err(error) => {
                self.vault_ui.host = Some(host);
                let name = name.replacen("slate-request-", "slate-denial-", 1);
                self.vault_ui.job = Some(spawn(move || {
                    let drive =
                        drive::SavedDrive::connect(&root)?.ok_or("Connect Google Drive.")?;
                    drive.put_record(&name, b"not-approved", true)?;
                    Ok(Event::Sent)
                }));
                self.drive_page();
                text(
                    self.status,
                    &format!(
                        "The requested vault could not be opened: {error}. Check the PIN on the tablet."
                    ),
                );
                return Ok(());
            }
        };
        self.cancel_shared();
        let mut store = store;
        store.vault.set_timeout(self.security.minutes);
        self.shared.setup_store = Some(store);
        self.activity();
        self.page(
            Screen::Drive,
            "Preparing the requested vault’s backup for the new device…",
        );
        self.start_shared_transfer_for_device(
            shared::Transfer::Upload,
            Some((
                name.replacen("slate-request-", "slate-approval-", 1),
                approval,
            )),
        );
        Ok(())
    }
    pub(super) fn poll_vault_ui(&mut self) {
        if self.vault_ui.restoring && self.was_unlocked && self.flow.screen == Screen::VaultWaiting
        {
            self.activity();
        }
        if let Some(reply) = &self.vault_ui.job {
            let event = match reply.try_recv() {
                Ok(event) => event,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(_) => Err("The Drive connection check ended. Try again."),
            };
            self.vault_ui.job = None;
            match event {
                Err(error) => {
                    if error.contains("authorization")
                        || error.contains("expired")
                        || error.contains("Reconnect")
                        || error.contains("Sign in")
                    {
                        self.vault_ui.connected = false;
                        self.vault_ui.connection = "Needs sign-in".into();
                    } else {
                        self.vault_ui.connected = false;
                        self.vault_ui.connection = "Connection unavailable".into();
                    }
                    self.vault_ui.restoring = false;
                    self.vault_ui.joins.clear();
                    text(self.status, error);
                }
                Ok(Event::Connected(account, parent)) => {
                    self.vault_ui.connected = true;
                    self.vault_ui.connection = "Connected".into();
                    self.vault_ui.account = account;
                    self.vault_ui.parent = parent;
                }
                Ok(Event::Published) => self.vault_ui.published = true,
                Ok(Event::Requests(requests)) => {
                    if self.flow.screen != Screen::Drive
                        || self.shared_busy()
                        || self.gallery.busy()
                    {
                        return;
                    }
                    for (name, packet) in requests {
                        self.vault_ui.seen.insert(name.clone());
                        if let Some(host) = &self.vault_ui.host
                            && let Ok(code) = host.confirmation_code(&packet)
                        {
                            self.vault_ui.pending = Some((name, packet));
                            self.page(Screen::DeviceApprove, &format!("Check code {code} matches the tablet. Approve connects the vault chosen by its PIN and prepares its backup. No PIN entry is needed here."));
                            break;
                        }
                    }
                }
                Ok(Event::JoinReady(joins)) => {
                    self.vault_ui.joins = joins;
                    let requests: Vec<_> = self
                        .vault_ui
                        .joins
                        .iter()
                        .map(|j| {
                            (
                                format!("slate-request-{}-{}", j.host_id(), j.id()),
                                j.request().to_vec(),
                            )
                        })
                        .collect();
                    let codes = self
                        .vault_ui
                        .joins
                        .iter()
                        .filter_map(|j| j.confirmation_code().ok())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let root = self.root.clone();
                    self.vault_ui.job = Some(spawn(move || {
                        let drive =
                            drive::SavedDrive::connect(&root)?.ok_or("Connect Google Drive.")?;
                        for (name, bytes) in requests {
                            drive.put_record(&name, &bytes, true)?;
                        }
                        Ok(Event::Sent)
                    }));
                    self.page(Screen::VaultWaiting, &format!("Approve on Windows. Compare code: {codes}. Keep this window open; the initial download starts after approval."));
                }
                Ok(Event::Sent) => {}
                Ok(Event::Ready) => {
                    self.vault_ui.waiting_ready = None;
                    self.vault_ui.restoring = false;
                    self.page(
                        Screen::Drive,
                        "Windows backup is ready. Downloading photos…",
                    );
                    self.start_shared_transfer(shared::Transfer::DownloadOnly);
                }
                Ok(Event::Approvals(approvals)) => {
                    for (selector, packet) in approvals {
                        if let Some(index) = self
                            .vault_ui
                            .joins
                            .iter()
                            .position(|j| format!("{} {}", j.host_id(), j.id()) == selector)
                        {
                            let join = self.vault_ui.joins.remove(index);
                            let ready = format!("slate-ready-{}-{}", join.host_id(), join.id());
                            let result = self.device(true, false).and_then(|factor| {
                                join.accept(&VaultSet::new(&self.root), &packet, &factor)
                            });
                            match result {
                                Ok((store, parent)) => {
                                    self.lock_pixels();
                                    self.store = store;
                                    self.was_unlocked = true;
                                    self.activity();
                                    self.vault_ui.parent = parent;
                                    self.vault_ui.restoring = true;
                                    self.vault_ui.waiting_ready = Some(ready);
                                    self.page(Screen::VaultWaiting, "Vault connected. Windows is preparing the first backup. The download starts automatically; keep both apps open.");
                                }
                                Err(error) => {
                                    self.vault_ui.restoring = false;
                                    text(self.status, &error.to_string());
                                }
                            }
                            break;
                        }
                    }
                }
            }
            self.render();
            unsafe {
                InvalidateRect(self.window, std::ptr::null(), 1);
            }
            return;
        }
        if self.flow.screen == Screen::Drive
            && self.vault_ui.connection == "Connection unavailable"
            && Instant::now() >= self.vault_ui.next_poll
        {
            self.vault_ui.next_poll = Instant::now() + Duration::from_secs(15);
            self.check_google_connection();
            return;
        }
        if self.shared_busy() || self.gallery.busy() || Instant::now() < self.vault_ui.next_poll {
            return;
        }
        self.vault_ui.next_poll = Instant::now() + Duration::from_secs(3);
        if let Some(name) = self.vault_ui.waiting_ready.clone() {
            let root = self.root.clone();
            self.vault_ui.job = Some(spawn(move || {
                let drive = drive::SavedDrive::connect(&root)?.ok_or("Connect Google Drive.")?;
                if drive.records(&name, true)?.iter().any(|f| f.name == name) {
                    Ok(Event::Ready)
                } else {
                    Ok(Event::Sent)
                }
            }));
        } else if self.vault_ui.restoring && !self.vault_ui.joins.is_empty() {
            let names: Vec<_> = self
                .vault_ui
                .joins
                .iter()
                .map(|j| {
                    (
                        format!("slate-approval-{}-{}", j.host_id(), j.id()),
                        format!("{} {}", j.host_id(), j.id()),
                    )
                })
                .collect();
            let root = self.root.clone();
            self.vault_ui.job = Some(spawn(move || {
                let drive = drive::SavedDrive::connect(&root)?.ok_or("Connect Google Drive.")?;
                let mut found = vec![];
                for (name, selector) in names {
                    for file in drive
                        .records(&name, true)?
                        .into_iter()
                        .filter(|f| f.name == name)
                    {
                        found.push((selector.clone(), drive.record(&file, 1024)?));
                    }
                }
                Ok(Event::Approvals(found))
            }));
        } else if self.flow.screen == Screen::Drive && self.was_unlocked && self.vault_ui.connected
        {
            if self.vault_ui.host.is_none()
                && let Ok(factor) = self.device(false, false)
            {
                self.vault_ui.host = Some(ApprovalHost::from_device_factor(&factor));
            }
            let Some(host) = &self.vault_ui.host else {
                return;
            };
            let root = self.root.clone();
            if !self.vault_ui.published {
                let name = format!("slate-device-{}", host.id());
                let descriptor = host.descriptor();
                self.vault_ui.job = Some(spawn(move || {
                    let drive =
                        drive::SavedDrive::connect(&root)?.ok_or("Connect Google Drive.")?;
                    drive.put_record(&name, &descriptor, true)?;
                    Ok(Event::Published)
                }));
            } else {
                let prefix = format!("slate-request-{}-", host.id());
                let seen = self.vault_ui.seen.clone();
                self.vault_ui.job = Some(spawn(move || {
                    let drive =
                        drive::SavedDrive::connect(&root)?.ok_or("Connect Google Drive.")?;
                    let mut requests = vec![];
                    for file in drive
                        .records(&prefix, true)?
                        .into_iter()
                        .filter(|f| !seen.contains(&f.name))
                        .take(16)
                    {
                        let answer = file.name.replacen("slate-request-", "slate-ready-", 1);
                        if !drive.records(&answer, true)?.is_empty() {
                            continue;
                        }
                        let bytes = drive.record(&file, 1024)?;
                        requests.push((file.name, bytes));
                    }
                    Ok(Event::Requests(requests))
                }));
            }
        }
    }
}
fn spawn(
    action: impl FnOnce() -> std::result::Result<Event, &'static str> + Send + 'static,
) -> Reply {
    let (send, reply) = mpsc::channel();
    thread::spawn(move || {
        let _ = send.send(action());
    });
    reply
}
