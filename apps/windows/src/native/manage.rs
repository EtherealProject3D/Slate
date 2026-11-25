use super::*;
use std::{
    collections::HashSet,
    sync::{Arc, mpsc},
    thread,
};

#[derive(Default)]
pub(super) struct Manage {
    entries: Vec<(String, drive::RemoteBackup)>,
    cleanup: Option<Cleanup>,
    missing_only: bool,
    local: HashSet<String>,
    trashed: HashSet<String>,
    states: std::collections::BTreeMap<String, slate_core::sync::PhotoState>,
    restoring_confirm: bool,
    recovered: HashSet<String>,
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
#[derive(Clone)]
struct Cleanup {
    eligible: std::collections::BTreeMap<String, slate_core::sync::PhotoState>,
    prefix: String,
    known: HashSet<String>,
    removals: Vec<(String, Vec<u8>)>,
}
enum Request {
    Page(
        usize,
        usize,
        usize,
        bool,
        Option<Vec<(String, drive::RemoteBackup)>>,
        HashSet<String>,
        Option<Cleanup>,
        HashSet<String>,
    ),
    Delete(Vec<(String, drive::RemoteBackup)>, Option<Cleanup>),
    Queued(Vec<String>, Cleanup),
    Recover(Vec<(String, drive::RemoteBackup)>, Cleanup),
}
enum Event {
    Inventory(Vec<(String, drive::RemoteBackup)>, usize),
    Recovered(String, std::result::Result<Vec<u8>, &'static str>),
    Preview(
        usize,
        String,
        std::result::Result<gallery::Picture, &'static str>,
    ),
    Permit(
        String,
        Vec<u8>,
        mpsc::SyncSender<std::result::Result<slate_core::PhotoReadPermit, &'static str>>,
    ),
    Removed(String, std::result::Result<(), &'static str>),
    Done(std::result::Result<(), &'static str>),
}
struct Job {
    canceled: Arc<AtomicBool>,
    events: mpsc::Receiver<Event>,
    deleted: usize,
    failed: usize,
    deleting: bool,
    queued: bool,
    restoring: bool,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.canceled.store(true, Ordering::Relaxed);
    }
}
impl Job {
    fn start(root: PathBuf, namespace: String, request: Request) -> Self {
        let queued = matches!(request, Request::Queued(..));
        let restoring = matches!(request, Request::Recover(..));
        let deleting = matches!(
            request,
            Request::Delete(..) | Request::Queued(..) | Request::Recover(..)
        );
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
            queued,
            restoring,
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
    let guard = match &request {
        Request::Page(_, _, _, _, _, _, guard, _) | Request::Delete(_, guard) => guard.clone(),
        Request::Queued(_, guard) | Request::Recover(_, guard) => Some(guard.clone()),
    };
    if let Some(guard) = guard
        && drive.records(&guard.prefix, false)?.iter().any(|record| {
            !guard
                .known
                .contains(record.name.strip_prefix(&guard.prefix).unwrap_or(""))
        })
    {
        return Err(
            "Use Sync now first; another device has library changes this device has not received.",
        );
    }
    match request {
        Request::Page(requested, capacity, columns, hidden, cached, skip, cleanup, excluded) => {
            let mut entries: Vec<_> = if let Some(cached) = cached {
                cached
            } else {
                drive
                    .backups(&HashSet::new(), cancel)?
                    .into_iter()
                    .collect()
            };
            entries.retain(|(id, _)| !excluded.contains(id));
            if let Some(cleanup) = cleanup {
                entries.retain(|(id, _)| cleanup.eligible.contains_key(id));
            }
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
                let image = drive.download(&backup).and_then(|blob| {
                    let prefix = blob.get(..112).ok_or("Invalid backup header.")?.to_vec();
                    let (reply, receive) = mpsc::sync_channel(1);
                    send.send(Event::Permit(id.clone(), prefix, reply))
                        .map_err(|_| "Preview canceled.")?;
                    let permit = loop {
                        match receive.recv_timeout(std::time::Duration::from_millis(50)) {
                            Ok(permit) => break permit?,
                            Err(mpsc::RecvTimeoutError::Disconnected) => {
                                return Err("Preview canceled.");
                            }
                            Err(_) => {
                                if cancel.load(Ordering::Relaxed) {
                                    return Err("Preview canceled.");
                                }
                            }
                        }
                    };
                    let _decode = thumbnails::decode_guard();
                    if cancel.load(Ordering::Relaxed) || !permit.is_valid() {
                        return Err("Preview canceled.");
                    }
                    let photo = permit
                        .decrypt(&blob)
                        .map_err(|_| "Could not authenticate backup.")?;
                    let image = gallery::Picture::decode_photo(photo, 320)
                        .map_err(|_| "Could not decode backup.")?;
                    if cancel.load(Ordering::Relaxed) || !permit.is_valid() {
                        return Err("Preview canceled.");
                    }
                    Ok(image)
                });
                if send.send(Event::Preview(slot, id, image)).is_err() {
                    return Ok(());
                }
            }
        }
        Request::Queued(ids, guard) => {
            for (id, blob) in &guard.removals {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(());
                }
                drive.put_record(&format!("{}{id}", guard.prefix), blob, false)?;
            }
            let backups = drive.backups(&HashSet::new(), cancel)?;
            let files = drive.records("", false)?;
            for id in ids {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(());
                }
                let result = if let Some(backup) = backups.get(&id) {
                    drive.trash_backup(backup)
                } else if files.iter().any(|f| f.name == format!("{id}.vobj")) {
                    Err("Ambiguous cloud copies; review Manage backups.")
                } else {
                    Ok(())
                };
                if send.send(Event::Removed(id, result)).is_err() {
                    return Ok(());
                }
            }
        }
        Request::Recover(entries, _) => {
            let available = drive.backups(&HashSet::new(), cancel)?;
            for (id, backup) in entries {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(());
                }
                let result = if available.get(&id) == Some(&backup) {
                    drive.download(&backup)
                } else {
                    Err("This backup changed. Refresh and try again.")
                };
                if send.send(Event::Recovered(id, result)).is_err() {
                    return Ok(());
                }
            }
        }
        Request::Delete(entries, _) => {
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
    let available = (area.bottom - 286).max(1);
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
                204 + i / columns * (height + 12),
                tile_width,
                height,
            )
        })
        .collect()
}
fn slider(area: RECT) -> RECT {
    layout::rect(180, 159, (area.right - 630).clamp(110, 260), 32)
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
    fn refresh_browser_local(&mut self) -> Result<()> {
        self.managed_backups.trashed = self.store.recently_deleted()?.into_iter().collect();
        self.managed_backups.local = self
            .store
            .list()?
            .into_iter()
            .chain(self.managed_backups.trashed.iter().cloned())
            .collect();
        self.managed_backups.states = self.store.backup_cleanup_candidates()?;
        Ok(())
    }
    pub(super) fn backup_restore_confirmation(&self) -> bool {
        self.managed_backups.restoring_confirm
    }
    pub(super) fn backup_cleanup_all_selected(&self) -> bool {
        !self.managed_backups.entries.is_empty()
            && self.managed_backups.selected.len() == self.managed_backups.entries.len()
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
                self.managed_backups.cleanup.clone(),
                if self.managed_backups.missing_only {
                    self.managed_backups
                        .local
                        .union(&self.managed_backups.recovered)
                        .cloned()
                        .collect()
                } else {
                    HashSet::new()
                },
            ),
        ));
        self.page(Screen::DriveManage, "Loading photo previews from Drive…");
    }
    fn cleanup_guard(&mut self) -> Result<Cleanup> {
        let eligible = self.store.backup_cleanup_candidates()?;
        let prefix = format!("slate-sync-{}-change-", self.store.vault.sync_id()?);
        Ok(Cleanup {
            eligible,
            prefix,
            known: self.store.sync_entries()?.into_iter().collect(),
            removals: Vec::new(),
        })
    }
    pub(super) fn remove_queued_cloud_backups(&mut self) -> Result<()> {
        if self.managed_backups.job.is_some() {
            text(
                self.status,
                "Drive removal saved. Finish the current backup operation, then retry.",
            );
            return Ok(());
        }
        let pending = self.store.pending_backup_removals()?;
        let active: HashSet<_> = self.store.list()?.into_iter().collect();
        self.store.acknowledge_backup_removals(
            &pending
                .iter()
                .filter(|id| active.contains(*id))
                .cloned()
                .collect::<Vec<_>>(),
        )?;
        let ids: Vec<_> = pending
            .into_iter()
            .filter(|id| !active.contains(id))
            .collect();
        self.pending_removal_count = ids.len();
        if ids.is_empty() {
            text(
                self.status,
                "No pending Drive removals. Restored photos are protected.",
            );
            return Ok(());
        }
        let mut guard = self.cleanup_guard()?;
        guard.removals = self
            .store
            .backup_removal_records()?
            .into_iter()
            .map(|id| self.store.sync_envelope(&id).map(|blob| (id, blob)))
            .collect::<Result<Vec<_>>>()?;
        if ids
            .iter()
            .any(|id| guard.eligible.get(id) != Some(&slate_core::sync::PhotoState::Deleted))
        {
            text(
                self.status,
                "Drive removal saved. Finish permanently deleting the selected Trash photos and downloading cloud changes, then retry in More options.",
            );
            return Ok(());
        }
        self.managed_backups.job = Some(Job::start(
            self.root.clone(),
            self.store.cloud_namespace()?,
            Request::Queued(ids, guard),
        ));
        text(
            self.status,
            "Local copies deleted. Removing their selected Drive backups…",
        );
        self.render();
        Ok(())
    }
    pub(super) fn open_backup_cleanup(&mut self) -> Result<()> {
        self.drive_page();
        if !self.flow.drive_restore_available() {
            text(
                self.status,
                "Connect Google Drive, then choose Manage backups → Clean up backups.",
            );
            return Ok(());
        }
        self.manage_command(61)?;
        self.managed_backups.job = None;
        self.managed_backups.entries.clear();
        self.managed_backups.cleanup = Some(self.cleanup_guard()?);
        self.load_backup_page(0);
        Ok(())
    }
    fn cleanup_summary(&self) -> String {
        let state = &self.managed_backups;
        let Some(cleanup) = &state.cleanup else {
            return String::new();
        };
        let trash = state
            .entries
            .iter()
            .filter(|(id, _)| {
                cleanup.eligible.get(id) == Some(&slate_core::sync::PhotoState::Trash)
            })
            .count();
        let deleted = state.entries.len() - trash;
        format!(
            "Cleanup: {trash} in Trash · {deleted} permanently deleted · {} selected",
            state.selected.len()
        )
    }
    pub(super) fn manage_command(&mut self, id: usize) -> Result<()> {
        if id == 61 && self.flow.screen == Screen::Drive && self.flow.drive_restore_available() {
            self.store.list()?;
            self.clear_managed_backups();
            self.managed_backups.size = 192;
            self.refresh_browser_local()?;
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
            && (job.deleting || !matches!(id, 65 | 66 | 69 | 70 | 90 | 102 | 103))
        {
            return Ok(());
        }
        match id {
            90 | 102 | 103 => {
                self.refresh_browser_local()?;
                self.managed_backups.missing_only = id == 103;
                self.managed_backups.cleanup = if id == 90 {
                    Some(self.cleanup_guard()?)
                } else {
                    None
                };
                self.managed_backups.entries.clear();
                self.managed_backups.selected.clear();
                self.managed_backups.cache.clear();
                self.managed_backups.cache_order.clear();
                self.load_backup_page(0);
            }
            105 if !self.managed_backups.selected.is_empty() => {
                let count = self
                    .managed_backups
                    .selected
                    .iter()
                    .filter(|id| {
                        !self.managed_backups.local.contains(*id)
                            && !self.managed_backups.recovered.contains(*id)
                    })
                    .count();
                if count == 0 {
                    return Ok(());
                }
                self.managed_backups.restoring_confirm = true;
                self.managed_backups.confirming = true;
                self.page(Screen::DriveManage,&format!("Restore {count} missing photos? Permanently deleted photos are recovered as new copies. Existing device photos are kept."));
            }
            91 => {
                if self.managed_backups.selected.len() == self.managed_backups.entries.len() {
                    self.managed_backups.selected.clear();
                } else {
                    self.managed_backups.selected = self
                        .managed_backups
                        .entries
                        .iter()
                        .map(|(id, _)| id.clone())
                        .collect();
                }
                self.render();
                text(self.status, &self.cleanup_summary());
            }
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
                self.refresh_browser_local()?;
                if self.managed_backups.cleanup.is_some() {
                    self.managed_backups.cleanup = Some(self.cleanup_guard()?);
                }
                self.managed_backups.entries.clear();
                self.managed_backups.selected.clear();
                self.load_backup_page(0);
            }
            63 if !self.managed_backups.selected.is_empty() => {
                self.managed_backups.restoring_confirm = false;
                self.managed_backups.confirming = true;
                let note = if self.managed_backups.cleanup.is_some() {
                    "Slate photos stay in Trash. Restoring a photo makes it eligible for backup again."
                } else {
                    "Device photos stay in Slate. Active photos may be backed up again."
                };
                self.page(
                    Screen::DriveManage,
                    &format!(
                        "Move {} selected cloud copies to Google Drive Trash? {note}",
                        self.managed_backups.selected.len()
                    ),
                );
            }
            64 if self.managed_backups.confirming => {
                if self.managed_backups.restoring_confirm {
                    let guard = self.cleanup_guard()?;
                    let entries = self
                        .managed_backups
                        .entries
                        .iter()
                        .filter(|(id, _)| {
                            self.managed_backups.selected.contains(id)
                                && !self.managed_backups.local.contains(id)
                                && !self.managed_backups.recovered.contains(id)
                        })
                        .cloned()
                        .collect();
                    self.managed_backups.confirming = false;
                    self.managed_backups.job = Some(Job::start(
                        self.root.clone(),
                        self.store.cloud_namespace()?,
                        Request::Recover(entries, guard),
                    ));
                    self.page(Screen::DriveManage, "Restoring selected cloud backups…");
                    return Ok(());
                }

                if self.managed_backups.cleanup.is_some() {
                    let guard = self.cleanup_guard()?;
                    if self
                        .managed_backups
                        .selected
                        .iter()
                        .any(|id| !guard.eligible.contains_key(id))
                    {
                        self.managed_backups.cleanup = Some(guard);
                        self.managed_backups.entries.clear();
                        self.managed_backups.selected.clear();
                        self.load_backup_page(0);
                        text(
                            self.status,
                            "The deletion state changed. Review the refreshed cleanup list before removing backups.",
                        );
                        return Ok(());
                    }
                    self.managed_backups.cleanup = Some(guard);
                }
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
                    Request::Delete(selected, self.managed_backups.cleanup.clone()),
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
            &[62, 63, 67, 69, 70, 90, 91, 102, 103, 105]
        }
    }
    pub(super) fn cloud_removal_busy(&self) -> bool {
        self.managed_backups
            .job
            .as_ref()
            .is_some_and(|job| job.queued)
    }
    pub(super) fn manage_enabled(&self, id: usize) -> bool {
        if self.cloud_removal_busy() {
            return id == 4;
        }
        match id {
            63 => !self.managed_backups.selected.is_empty(),
            105 => self.managed_backups.selected.iter().any(|id| {
                !self.managed_backups.local.contains(id)
                    && !self.managed_backups.recovered.contains(id)
            }),
            91 => !self.managed_backups.entries.is_empty(),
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
        theme::preference_text(dc, layout::rect(32, 161, 140, 30), "Thumbnail size", true);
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
                &format!(
                    "{}{}{}",
                    if selected { "✓ " } else { "" },
                    &id[..8],
                    if state.recovered.contains(id) {
                        " · Recovered"
                    } else if state.trashed.contains(id) {
                        " · In Slate Trash"
                    } else if state.local.contains(id) {
                        " · On this device"
                    } else if state.states.contains_key(id) {
                        " · Deleted in Slate"
                    } else {
                        " · Not on this device"
                    }
                ),
                false,
            );
        }
        if state.entries.is_empty() && state.job.is_none() {
            theme::preference_text(
                dc,
                layout::rect(32, 150, area.right - 64, 60),
                if state.cleanup.is_some() {
                    "No cloud backups match recorded deletions in this vault. Undownloaded photos are excluded."
                } else {
                    "No photo backups in the connected Drive folder."
                },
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
            Event::Recovered(id, result) => {
                let restored = result.and_then(|bytes| {
                    self.store
                        .recover_cloud_photo(&id, &bytes)
                        .map_err(|_| "Could not authenticate or recover this backup.")
                });
                match restored {
                    Ok(_) => {
                        job.deleted += 1;
                        self.managed_backups.recovered.insert(id.clone());
                        self.managed_backups.selected.remove(&id);
                    }
                    Err(_) => job.failed += 1,
                }
                let message = format!("{} recovered · {} failed", job.deleted, job.failed);
                self.activity();
                text(self.status, &message);
            }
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
            Event::Permit(id, prefix, reply) => {
                let permit = if self.was_unlocked {
                    self.store
                        .vault
                        .photo_read_permit(&id, &prefix)
                        .map_err(|_| "Unlock this vault to load previews.")
                } else {
                    Err("Vault locked.")
                };
                let _ = reply.send(permit);
            }
            Event::Preview(slot, _id, decoded) => {
                if slot < self.managed_backups.previews.len() {
                    self.managed_backups.previews[slot] = decoded.ok();
                }
            }
            Event::Removed(id, result) => {
                match result {
                    Ok(()) => {
                        if job.queued {
                            let _ = self
                                .store
                                .acknowledge_backup_removals(std::slice::from_ref(&id));
                        }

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
                }
            }
            Event::Done(result) => {
                let job = self.managed_backups.job.take().unwrap();
                if job.restoring {
                    self.backup = drive::BackupCheck::default();
                    let _ = self.refresh_browser_local();
                    self.managed_backups.entries.clear();
                    self.managed_backups.selected.clear();
                    self.load_backup_page(0);
                    self.managed_backups.notice = format!(
                        "{} recovered · {} failed. {}",
                        job.deleted,
                        job.failed,
                        result.err().unwrap_or("Device photos were kept.")
                    );
                    text(self.status, &self.managed_backups.notice);
                    return;
                }
                if job.queued {
                    self.pending_removal_count = self
                        .store
                        .pending_backup_removals()
                        .map_or(0, |ids| ids.len());
                    self.backup = drive::BackupCheck::default();
                    self.render();
                    text(
                        self.status,
                        &format!(
                            "{} cloud copies removed/already absent; {} still pending. {}",
                            job.deleted,
                            self.pending_removal_count,
                            result.err().unwrap_or(
                                "Retry pending Drive removals in Cloud & Vaults → More options."
                            )
                        ),
                    );
                    return;
                }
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
                let message = if self.managed_backups.cleanup.is_some() {
                    format!(
                        "{} · Only recorded deletions; never photos missing locally. {message}",
                        self.cleanup_summary()
                    )
                } else {
                    message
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
