use super::*;
use std::{
    collections::HashSet,
    sync::{Arc, mpsc},
    thread,
};

const PAGE_SIZE: usize = 8;
#[derive(Default)]
pub(super) struct Manage {
    entries: Vec<(String, drive::RemoteBackup)>,
    previews: Vec<Option<gallery::Picture>>,
    selected: HashSet<String>,
    page: usize,
    confirming: bool,
    notice: String,
    job: Option<Job>,
}
enum Request {
    Page(usize),
    Delete(Vec<(String, drive::RemoteBackup)>),
}
enum Event {
    Inventory(Vec<(String, drive::RemoteBackup)>, usize),
    Preview(usize, String, std::result::Result<Vec<u8>, &'static str>),
    Removed(String, std::result::Result<(), &'static str>),
    Done(std::result::Result<(), &'static str>),
}
struct Job {
    canceled: Arc<AtomicBool>,
    events: mpsc::Receiver<Event>,
    deleted: usize,
    failed: usize,
    deleting: bool,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.canceled.store(true, Ordering::Relaxed);
    }
}
impl Job {
    fn start(root: PathBuf, request: Request) -> Self {
        let deleting = matches!(request, Request::Delete(_));
        let canceled = Arc::new(AtomicBool::new(false));
        let cancel = canceled.clone();
        let (send, events) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let result = transfer(&root, request, &cancel, &send);
            let _ = send.send(Event::Done(result));
        });
        Self {
            canceled,
            events,
            deleted: 0,
            failed: 0,
            deleting,
        }
    }
}
fn transfer(
    root: &std::path::Path,
    request: Request,
    cancel: &AtomicBool,
    send: &mpsc::SyncSender<Event>,
) -> std::result::Result<(), &'static str> {
    let drive = drive::SavedDrive::connect(root)?.ok_or("Connect Google Drive first.")?;
    if cancel.load(Ordering::Relaxed) {
        return Ok(());
    }
    match request {
        Request::Page(requested) => {
            let entries: Vec<_> = drive
                .backups(&HashSet::new(), cancel)?
                .into_iter()
                .collect();
            let page = requested.min(entries.len().saturating_sub(1) / PAGE_SIZE);
            let visible: Vec<_> = entries
                .iter()
                .skip(page * PAGE_SIZE)
                .take(PAGE_SIZE)
                .cloned()
                .collect();
            if send.send(Event::Inventory(entries, page)).is_err() {
                return Ok(());
            }
            for (slot, (id, backup)) in visible.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(());
                }
                if send
                    .send(Event::Preview(slot, id, drive.download(&backup)))
                    .is_err()
                {
                    return Ok(());
                }
            }
        }
        Request::Delete(entries) => {
            for (id, backup) in entries {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(());
                }
                if send
                    .send(Event::Removed(id, drive.trash_backup(&backup)))
                    .is_err()
                {
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}
fn tiles(area: RECT) -> Vec<RECT> {
    let width = (area.right - 64 - 36) / 4;
    let height = (area.bottom - 230) / 2;
    (0..PAGE_SIZE)
        .map(|i| {
            layout::rect(
                32 + i as i32 % 4 * (width + 12),
                142 + i as i32 / 4 * (height + 12),
                width,
                height,
            )
        })
        .collect()
}
impl App {
    pub(super) fn clear_managed_backups(&mut self) {
        self.managed_backups = Manage::default();
    }
    fn load_backup_page(&mut self, page: usize) {
        self.managed_backups.confirming = false;
        self.managed_backups.previews.clear();
        self.managed_backups.job = Some(Job::start(self.root.clone(), Request::Page(page)));
        self.page(Screen::DriveManage, "Loading photo previews from Drive…");
    }
    pub(super) fn manage_command(&mut self, id: usize) -> Result<()> {
        if id == 61 && self.flow.screen == Screen::Drive && self.flow.drive_restore_available() {
            self.store.list()?;
            self.clear_managed_backups();
            self.load_backup_page(0);
            return Ok(());
        }
        if self.flow.screen != Screen::DriveManage {
            return Ok(());
        }
        if id == 67 {
            self.clear_managed_backups();
            self.drive_page();
            return Ok(());
        }
        if self.managed_backups.job.is_some() {
            return Ok(());
        }
        match id {
            62 => self.load_backup_page(self.managed_backups.page),
            63 if !self.managed_backups.selected.is_empty() => {
                self.managed_backups.confirming = true;
                self.page(Screen::DriveManage, &format!("Move {} selected cloud copies to Google Drive Trash? Device photos stay in Slate. Upload backup can upload them again.", self.managed_backups.selected.len()));
            }
            64 if self.managed_backups.confirming => {
                let selected = self
                    .managed_backups
                    .entries
                    .iter()
                    .filter(|(id, _)| self.managed_backups.selected.contains(id))
                    .cloned()
                    .collect();
                self.managed_backups.confirming = false;
                self.managed_backups.job =
                    Some(Job::start(self.root.clone(), Request::Delete(selected)));
                self.page(
                    Screen::DriveManage,
                    "Moving selected backups to Google Drive Trash…",
                );
            }
            65 if self.managed_backups.page > 0 => {
                self.load_backup_page(self.managed_backups.page - 1)
            }
            66 if (self.managed_backups.page + 1) * PAGE_SIZE
                < self.managed_backups.entries.len() =>
            {
                self.load_backup_page(self.managed_backups.page + 1)
            }
            68 => {
                self.managed_backups.confirming = false;
                self.page(
                    Screen::DriveManage,
                    "Select photo previews to remove their cloud copies.",
                );
            }
            _ => {}
        }
        Ok(())
    }
    pub(super) fn manage_buttons(&self) -> &'static [usize] {
        if self.managed_backups.job.is_some() {
            &[67]
        } else if self.managed_backups.confirming {
            &[64, 68]
        } else {
            &[62, 63, 65, 66, 67]
        }
    }
    pub(super) fn manage_enabled(&self, id: usize) -> bool {
        match id {
            63 => !self.managed_backups.selected.is_empty(),
            65 => self.managed_backups.page > 0,
            66 => (self.managed_backups.page + 1) * PAGE_SIZE < self.managed_backups.entries.len(),
            _ => true,
        }
    }
    pub(super) fn click_managed_backup(&mut self, x: i32, y: i32) -> Result<()> {
        if self.managed_backups.job.is_some() || self.managed_backups.confirming {
            return Ok(());
        }
        let Some(slot) = tiles(layout::bounds(self.window))
            .iter()
            .position(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
        else {
            return Ok(());
        };
        if self
            .managed_backups
            .previews
            .get(slot)
            .and_then(Option::as_ref)
            .is_none()
        {
            return Ok(());
        }
        let Some((id, _)) = self
            .managed_backups
            .entries
            .get(self.managed_backups.page * PAGE_SIZE + slot)
        else {
            return Ok(());
        };
        if !self.managed_backups.selected.remove(id) {
            self.managed_backups.selected.insert(id.clone());
        }
        self.activity();
        self.render();
        text(
            self.status,
            &format!(
                "{} selected · Click previews to select or deselect. Device photos stay in Slate.",
                self.managed_backups.selected.len()
            ),
        );
        Ok(())
    }
    pub(super) fn paint_managed_backups(&self, dc: HDC, area: RECT) {
        let state = &self.managed_backups;
        for (slot, rect) in tiles(area).into_iter().enumerate() {
            let Some((id, _)) = state.entries.get(state.page * PAGE_SIZE + slot) else {
                continue;
            };
            let selected = state.selected.contains(id);
            theme::card(dc, &rect, selected, false);
            let picture = layout::rect(
                rect.left + 6,
                rect.top + 6,
                rect.right - rect.left - 12,
                rect.bottom - rect.top - 38,
            );
            if let Some(Some(preview)) = state.previews.get(slot) {
                preview.paint(dc, picture, 1.0, (0, 0));
            } else {
                theme::preference_text(
                    dc,
                    picture,
                    if state.job.is_some() {
                        "Loading preview…"
                    } else {
                        "Preview unavailable for this vault"
                    },
                    true,
                );
            }
            theme::preference_text(
                dc,
                layout::rect(
                    rect.left + 8,
                    rect.bottom - 28,
                    rect.right - rect.left - 16,
                    24,
                ),
                &format!("{}{}", if selected { "✓ " } else { "" }, &id[..8]),
                false,
            );
        }
        if state.entries.is_empty() && state.job.is_none() {
            theme::preference_text(
                dc,
                layout::rect(32, 150, area.right - 64, 60),
                "No photo backups in the connected Drive folder.",
                true,
            );
        }
    }
    pub(super) fn poll_managed_backups(&mut self) {
        let Some(job) = &mut self.managed_backups.job else {
            return;
        };
        let event = match job.events.try_recv() {
            Ok(event) => event,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => Event::Done(Err("The backup connection ended. Refresh to try again.")),
        };
        match event {
            Event::Inventory(entries, page) => {
                self.managed_backups
                    .selected
                    .retain(|id| entries.iter().any(|(entry, _)| entry == id));
                self.managed_backups.entries = entries;
                self.managed_backups.page = page;
                self.managed_backups.previews = (0..PAGE_SIZE).map(|_| None).collect();
            }
            Event::Preview(slot, id, result) => {
                let preview = match result {
                    Ok(bytes) => match self.store.read_encrypted_backup(&id, &bytes) {
                        Ok(photo) => gallery::Picture::decode_photo(photo, 320).ok(),
                        Err(VaultError::Locked) => {
                            self.lock();
                            return;
                        }
                        Err(_) => None,
                    },
                    Err(_) => None,
                };
                self.managed_backups.previews[slot] = preview;
            }
            Event::Removed(id, result) => match result {
                Ok(()) => {
                    job.deleted += 1;
                    self.managed_backups.selected.remove(&id);
                    if let Some(index) = self
                        .managed_backups
                        .entries
                        .iter()
                        .position(|(entry, _)| entry == &id)
                    {
                        // Clear all page pixels before changing row positions.
                        self.managed_backups.previews.clear();
                        self.managed_backups.entries.remove(index);
                    }
                }
                Err(error) => {
                    job.failed += 1;
                    text(self.status, error);
                }
            },
            Event::Done(result) => {
                let job = self.managed_backups.job.take().unwrap();
                if job.deleting {
                    self.backup = drive::BackupCheck::default();
                    self.managed_backups.notice = match result {
                        Ok(()) => format!(
                            "{} moved to Drive Trash · {} failed. Device photos stay in Slate.",
                            job.deleted, job.failed
                        ),
                        Err(error) => format!(
                            "{error} · {} moved to Drive Trash · {} failed.",
                            job.deleted, job.failed
                        ),
                    };
                    self.load_backup_page(self.managed_backups.page);
                    text(self.status, &self.managed_backups.notice);
                    return;
                }
                let message = match result {
                    Err(error) => error.to_owned(),
                    Ok(()) => format!(
                        "Page {} of {} · {} selected. Click previews to select cloud copies.",
                        self.managed_backups.page + 1,
                        self.managed_backups
                            .entries
                            .len()
                            .div_ceil(PAGE_SIZE)
                            .max(1),
                        self.managed_backups.selected.len()
                    ),
                };
                let message = if self.managed_backups.notice.is_empty() {
                    message
                } else {
                    format!("{} {message}", self.managed_backups.notice)
                };
                self.page(Screen::DriveManage, &message);
            }
        }
        unsafe {
            InvalidateRect(self.window, std::ptr::null(), 1);
        }
    }
}
