use super::*;
use std::{
    collections::HashSet,
    sync::{Arc, mpsc},
    thread,
};

#[derive(Default)]
pub(super) struct Manage {
    entries: Vec<(String, drive::RemoteBackup)>,
    previews: Vec<Option<gallery::Picture>>,
    selected: HashSet<String>,
    cache: std::collections::HashMap<String, gallery::Picture>,
    cache_order: std::collections::VecDeque<String>,
    page: usize,
    size: i32,
    list: bool,
    hidden: bool,
    capacity: usize,
    wheel_delta: i32,
    columns: usize,
    confirming: bool,
    notice: String,
    job: Option<Job>,
}
enum Request {
    Page(
        usize,
        usize,
        usize,
        bool,
        Option<Vec<(String, drive::RemoteBackup)>>,
        HashSet<String>,
    ),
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
    fn start(root: PathBuf, namespace: String, request: Request) -> Self {
        let deleting = matches!(request, Request::Delete(_));
        let canceled = Arc::new(AtomicBool::new(false));
        let cancel = canceled.clone();
        let (send, events) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let result = transfer(&root, &namespace, request, &cancel, &send);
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
    namespace: &str,
    request: Request,
    cancel: &AtomicBool,
    send: &mpsc::SyncSender<Event>,
) -> std::result::Result<(), &'static str> {
    let mut drive = drive::SavedDrive::connect(root)?.ok_or("Connect Google Drive first.")?;
    if cancel.load(Ordering::Relaxed) {
        return Ok(());
    }
    drive.scope(namespace)?;
    match request {
        Request::Page(requested, capacity, columns, hidden, cached, skip) => {
            let entries: Vec<_> = if let Some(cached) = cached {
                cached
            } else {
                drive
                    .backups(&HashSet::new(), cancel)?
                    .into_iter()
                    .collect()
            };
            let page = requested.min(
                entries
                    .len()
                    .div_ceil(columns)
                    .saturating_sub(capacity.div_ceil(columns)),
            );
            let visible: Vec<_> = entries
                .iter()
                .skip(page * columns)
                .take(capacity)
                .cloned()
                .collect();
            if send.send(Event::Inventory(entries, page)).is_err() {
                return Ok(());
            }
            if hidden {
                return Ok(());
            }
            for (slot, (id, backup)) in visible.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(());
                }
                if skip.contains(&id) {
                    continue;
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
fn tiles(area: RECT, size: i32, list: bool) -> Vec<RECT> {
    let width = (area.right - 64).max(1);
    let available = (area.bottom - 240).max(1);
    let columns = if list {
        1
    } else {
        ((width + 12) / (size + 12)).max(1)
    };
    let tile_width = (width - (columns - 1) * 12) / columns;
    let height = if list { 64 } else { size + 32 };
    let rows = ((available + 12) / (height + 12)).max(1);
    (0..columns * rows)
        .map(|i| {
            layout::rect(
                32 + i % columns * (tile_width + 12),
                158 + i / columns * (height + 12),
                tile_width,
                height,
            )
        })
        .collect()
}
fn slider(area: RECT) -> RECT {
    layout::rect(180, 111, (area.right - 630).clamp(110, 260), 32)
}
impl App {
    fn save_backup_view(&self) {
        let state = &self.managed_backups;
        let _ = fs::write(
            self.root.join("backup-view"),
            format!(
                "{} {} {}",
                state.size,
                if state.list { "list" } else { "grid" },
                if state.hidden { "hidden" } else { "visible" }
            ),
        );
    }
    pub(super) fn resize_managed_backups(&mut self) {
        if self.flow.screen == Screen::DriveManage
            && !self.managed_backups.confirming
            && self.managed_backups.job.is_none()
        {
            let count = tiles(
                layout::bounds(self.window),
                self.managed_backups.size,
                self.managed_backups.list,
            )
            .len();
            if count != self.managed_backups.capacity {
                self.load_backup_page(0);
            }
        }
    }
    pub(super) fn manage_wheel(&mut self, delta: i16) -> bool {
        if self.flow.screen != Screen::DriveManage {
            return false;
        }
        if self.managed_backups.confirming
            || self
                .managed_backups
                .job
                .as_ref()
                .is_some_and(|job| job.deleting)
        {
            return true;
        }
        self.managed_backups.wheel_delta += i32::from(delta);
        let rows = self.managed_backups.wheel_delta / 120;
        self.managed_backups.wheel_delta %= 120;
        let max = self
            .managed_backups
            .entries
            .len()
            .div_ceil(self.managed_backups.columns.max(1))
            .saturating_sub(
                self.managed_backups
                    .capacity
                    .div_ceil(self.managed_backups.columns.max(1)),
            );
        let next = self
            .managed_backups
            .page
            .saturating_add_signed(-(rows as isize))
            .min(max);
        if next != self.managed_backups.page {
            self.load_backup_page(next);
        }
        true
    }
    pub(super) fn backup_view_list(&self) -> bool {
        self.managed_backups.list
    }
    pub(super) fn backup_view_hidden(&self) -> bool {
        self.managed_backups.hidden
    }
    pub(super) fn clear_managed_backups(&mut self) {
        self.managed_backups = Manage::default();
    }
    fn load_backup_page(&mut self, page: usize) {
        let Ok(namespace) = self.store.cloud_namespace() else {
            self.lock();
            return;
        };
        self.managed_backups.confirming = false;
        if self.managed_backups.hidden {
            self.managed_backups.previews.clear();
            self.managed_backups.cache.clear();
            self.managed_backups.cache_order.clear();
        } else {
            let first = self.managed_backups.page * self.managed_backups.columns;
            let old = std::mem::take(&mut self.managed_backups.previews);
            for (slot, preview) in old.into_iter().enumerate() {
                if let Some(preview) = preview
                    && let Some((id, _)) = self.managed_backups.entries.get(first + slot)
                {
                    self.managed_backups.cache_order.retain(|key| key != id);
                    self.managed_backups.cache_order.push_back(id.clone());
                    self.managed_backups.cache.insert(id.clone(), preview);
                }
            }
            while self.managed_backups.cache.len() > 96 {
                if let Some(id) = self.managed_backups.cache_order.pop_front() {
                    self.managed_backups.cache.remove(&id);
                } else {
                    break;
                }
            }
        }
        let area = layout::bounds(self.window);
        self.managed_backups.capacity = tiles(
            area,
            self.managed_backups.size.max(128),
            self.managed_backups.list,
        )
        .len();
        self.managed_backups.columns = if self.managed_backups.list {
            1
        } else {
            ((area.right - 64 + 12) / (self.managed_backups.size.max(128) + 12)).max(1) as usize
        };
        self.managed_backups.page = page;
        let mut skip = HashSet::new();
        let first = page * self.managed_backups.columns;
        self.managed_backups.previews = self
            .managed_backups
            .entries
            .iter()
            .skip(first)
            .take(self.managed_backups.capacity)
            .map(|(id, _)| {
                let image = self.managed_backups.cache.remove(id);
                if image.is_some() {
                    skip.insert(id.clone());
                }
                image
            })
            .collect();
        self.managed_backups
            .previews
            .resize_with(self.managed_backups.capacity, || None);
        self.managed_backups.job = Some(Job::start(
            self.root.clone(),
            namespace,
            Request::Page(
                page,
                self.managed_backups.capacity,
                self.managed_backups.columns,
                self.managed_backups.hidden,
                if self.managed_backups.entries.is_empty() {
                    None
                } else {
                    Some(self.managed_backups.entries.clone())
                },
                skip,
            ),
        ));
        self.page(Screen::DriveManage, "Loading photo previews from Drive…");
    }
    pub(super) fn manage_command(&mut self, id: usize) -> Result<()> {
        if id == 61 && self.flow.screen == Screen::Drive && self.flow.drive_restore_available() {
            self.store.list()?;
            self.clear_managed_backups();
            self.managed_backups.size = 192;
            if let Ok(saved) = fs::read_to_string(self.root.join("backup-view")) {
                let values: Vec<_> = saved.split_whitespace().collect();
                if values.len() == 3 {
                    self.managed_backups.size =
                        values[0].parse::<i32>().unwrap_or(192).clamp(128, 320);
                    self.managed_backups.list = values[1] == "list";
                    self.managed_backups.hidden = values[2] == "hidden";
                }
            }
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
        if let Some(job) = &self.managed_backups.job
            && (job.deleting || !matches!(id, 65 | 66 | 69 | 70))
        {
            return Ok(());
        }
        match id {
            69 => {
                self.managed_backups.list = !self.managed_backups.list;
                self.save_backup_view();
                self.load_backup_page(0);
            }
            70 => {
                self.managed_backups.hidden = !self.managed_backups.hidden;
                self.save_backup_view();
                self.load_backup_page(self.managed_backups.page);
            }
            62 => {
                self.managed_backups.entries.clear();
                self.load_backup_page(0);
            }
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
                self.managed_backups.job = Some(Job::start(
                    self.root.clone(),
                    self.store.cloud_namespace()?,
                    Request::Delete(selected),
                ));
                self.page(
                    Screen::DriveManage,
                    "Moving selected backups to Google Drive Trash…",
                );
            }
            65 if self.managed_backups.page > 0 => {
                self.load_backup_page(self.managed_backups.page - 1)
            }
            66 if self.managed_backups.page
                < self
                    .managed_backups
                    .entries
                    .len()
                    .div_ceil(self.managed_backups.columns.max(1))
                    .saturating_sub(
                        self.managed_backups
                            .capacity
                            .div_ceil(self.managed_backups.columns.max(1)),
                    ) =>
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
        if let Some(job) = &self.managed_backups.job {
            if job.deleting { &[67] } else { &[67, 69, 70] }
        } else if self.managed_backups.confirming {
            &[64, 68]
        } else {
            &[62, 63, 67, 69, 70]
        }
    }
    pub(super) fn manage_enabled(&self, id: usize) -> bool {
        match id {
            63 => !self.managed_backups.selected.is_empty(),
            65 => self.managed_backups.page > 0,
            66 => {
                (self.managed_backups.page + 1) * self.managed_backups.capacity
                    < self.managed_backups.entries.len()
            }
            _ => true,
        }
    }
    pub(super) fn click_managed_backup(&mut self, x: i32, y: i32) -> Result<()> {
        if self
            .managed_backups
            .job
            .as_ref()
            .is_some_and(|job| job.deleting)
            || self.managed_backups.confirming
        {
            return Ok(());
        }
        let track = slider(layout::bounds(self.window));
        if !self.managed_backups.list
            && x >= track.left
            && x <= track.right
            && y >= track.top
            && y <= track.bottom
        {
            self.managed_backups.size =
                (128 + (x - track.left) * 192 / (track.right - track.left)).clamp(128, 320);
            self.save_backup_view();
            self.load_backup_page(0);
            return Ok(());
        }
        let Some(slot) = tiles(
            layout::bounds(self.window),
            self.managed_backups.size,
            self.managed_backups.list,
        )
        .iter()
        .position(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom) else {
            return Ok(());
        };
        if !self.managed_backups.hidden
            && self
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
            .get(self.managed_backups.page * self.managed_backups.columns + slot)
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
        theme::preference_text(dc, layout::rect(32, 113, 140, 30), "Thumbnail size", true);
        let track = slider(area);
        theme::card(
            dc,
            &layout::rect(track.left, track.top + 13, track.right - track.left, 5),
            false,
            false,
        );
        let knob =
            track.left + (state.size.clamp(128, 320) - 128) * (track.right - track.left) / 192;
        theme::card(
            dc,
            &layout::rect(knob - 5, track.top + 5, 10, 23),
            true,
            false,
        );
        for (slot, rect) in tiles(area, state.size, state.list).into_iter().enumerate() {
            let Some((id, _)) = state.entries.get(state.page * state.columns + slot) else {
                continue;
            };
            let selected = state.selected.contains(id);
            theme::card(dc, &rect, selected, false);
            let picture = if state.list {
                layout::rect(rect.left + 8, rect.top + 6, 52, 52)
            } else {
                layout::rect(
                    rect.left + 6,
                    rect.top + 6,
                    rect.right - rect.left - 12,
                    rect.bottom - rect.top - 38,
                )
            };
            if state.hidden {
                theme::card(dc, &picture, false, false);
                theme::backup_placeholder(dc, picture);
            } else if let Some(Some(preview)) = state.previews.get(slot) {
                preview.paint(dc, picture, 1.0, (0, 0));
            } else {
                theme::preference_text(
                    dc,
                    picture,
                    if state.job.is_some() {
                        "Loading…"
                    } else {
                        "Unavailable"
                    },
                    true,
                );
            }
            theme::preference_text(
                dc,
                if state.list {
                    layout::rect(
                        rect.left + 76,
                        rect.top + 18,
                        rect.right - rect.left - 84,
                        28,
                    )
                } else {
                    layout::rect(
                        rect.left + 8,
                        rect.bottom - 28,
                        rect.right - rect.left - 16,
                        24,
                    )
                },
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
                if self.managed_backups.entries != entries || self.managed_backups.page != page {
                    self.managed_backups.previews =
                        (0..self.managed_backups.capacity).map(|_| None).collect();
                }
                self.managed_backups.entries = entries;
                self.managed_backups.page = page;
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
                if slot < self.managed_backups.previews.len() {
                    self.managed_backups.previews[slot] = preview;
                }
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
                        "Scroll position {} of {} · {} selected. Use the mouse wheel to browse.",
                        self.managed_backups.page + 1,
                        self.managed_backups
                            .entries
                            .len()
                            .div_ceil(self.managed_backups.columns.max(1))
                            .saturating_sub(
                                self.managed_backups
                                    .capacity
                                    .div_ceil(self.managed_backups.columns.max(1))
                            )
                            .saturating_add(1)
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
                self.resize_managed_backups();
            }
        }
        unsafe {
            InvalidateRect(self.window, std::ptr::null(), 1);
        }
    }
}
