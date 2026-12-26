use slate_core::{
    LocalVault, MAX_MEDIA, Result, UnlockKind, VaultError, random_secret, read_bounded,
    vault_set::VaultSet,
};
use std::{
    cell::RefCell,
    fs::{self, OpenOptions},
    io::{Cursor, Write},
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{LibraryLoader::GetModuleHandleW, RemoteDesktop::*, SystemServices::SS_NOPREFIX},
    UI::{
        Controls::Dialogs::*,
        Shell::{DragFinish, DragQueryFileW, HDROP},
        WindowsAndMessaging::*,
    },
};
use zeroize::Zeroizing;

mod drive;
mod duplicates;
mod gallery;
mod layout;
mod manage;
mod onboarding;
mod restore;
mod security;
mod shared;
mod smart_sync;
mod theme;
mod thumbnails;
mod updates;
mod vault_ui;

use onboarding::{Flow, Screen};

static MUST_LOCK: AtomicBool = AtomicBool::new(false);
const NAVIGATION_KEY: u32 = WM_APP + 1;
const IMAGE_READY: u32 = WM_APP + 2;
const SYNC_READY: u32 = WM_APP + 3;
struct App {
    store: LocalVault,
    root: PathBuf,
    status: HWND,
    title: HWND,
    body_font: HFONT,
    window: HWND,
    flow: Flow,
    gallery: gallery::Gallery,
    duplicates: duplicates::Review,
    gallery_view: gallery::ViewPreferences,
    backup: drive::BackupCheck,
    drive_restore: restore::Restore,
    managed_backups: manage::Manage,
    was_unlocked: bool,
    security: security::Preferences,
    last_activity: Instant,
    pending_removal_count: usize,
    shared: shared::Shared,
    updates: updates::Updates,
    vault_ui: vault_ui::VaultUi,
}
fn wide(s: &str) -> Zeroizing<Vec<u16>> {
    Zeroizing::new(s.encode_utf16().chain(Some(0)).collect())
}
fn text(hwnd: HWND, s: &str) {
    unsafe {
        SetWindowTextW(hwnd, wide(s).as_ptr());
    }
}
fn input(hwnd: HWND) -> Zeroizing<String> {
    let len = unsafe { GetWindowTextLengthW(hwnd) }.clamp(0, 1024) as usize;
    let mut buffer = Zeroizing::new(vec![0u16; len + 1]);
    let count = unsafe { GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
    Zeroizing::new(String::from_utf16_lossy(&buffer[..count.max(0) as usize]))
}
impl App {
    fn device(&self, create: bool, recovering: bool) -> Result<Zeroizing<[u8; 32]>> {
        let path = self.root.join("device.dpapi");
        if path.exists() {
            let existing = (|| {
                let blob = read_bounded(&path, 4096)?;
                let secret = dpapi_unprotect(&blob)?;
                Ok(Zeroizing::new(
                    secret
                        .as_slice()
                        .try_into()
                        .map_err(|_| VaultError::InvalidFormat)?,
                ))
            })();
            match existing {
                Ok(secret) => return Ok(secret),
                Err(error) if !recovering => return Err(error),
                _ => {}
            }
        }
        if !create {
            return Err(VaultError::Authentication);
        }
        fs::create_dir_all(&self.root)?;
        let secret = random_secret()?;
        let blob = super::dpapi::protect(&secret[..])?;
        let temp = self.root.join(format!(
            "{}.device.tmp",
            slate_core::hex(&random_secret()?[..16])
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(&blob)?;
        file.sync_all()?;
        drop(file);
        if path.exists() && !recovering {
            return Err(VaultError::Io);
        }
        fs::rename(temp, path)?;
        Ok(secret)
    }
    fn lock(&mut self) {
        let transfer_stopped = self.shared_busy();
        let interrupted = self.cancel_import();
        self.duplicates = duplicates::Review::default();
        self.lock_pixels();
        self.clear_fields();
        match self.flow.screen {
            Screen::Drive if transfer_stopped => self.page(
                Screen::Unlock,
                "Vault locked. The backup transfer stopped. Unlock to try again.",
            ),
            Screen::Link => self.page(
                if LocalVault::new(&self.root).exists() {
                    Screen::Unlock
                } else {
                    Screen::Create
                },
                "Vault locked.",
            ),
            screen
                if screen.is_library()
                    || matches!(
                        screen,
                        Screen::Settings
                            | Screen::Updates
                            | Screen::SyncOptions
                            | Screen::SyncPreview
                            | Screen::Drive
                            | Screen::DriveRestore
                            | Screen::DriveManage
                            | Screen::VaultOptions
                            | Screen::VaultPin
                            | Screen::VaultWaiting
                            | Screen::VaultDelete
                            | Screen::DeviceApprove
                    ) =>
            {
                self.page(
                    Screen::Unlock,
                    interrupted.as_deref().unwrap_or("Vault locked."),
                )
            }
            Screen::SaveRecovery => self.page(
                Screen::Unlock,
                "Slate locked and cleared the displayed recovery key.",
            ),
            _ => {}
        }
    }
    fn command(&mut self, id: usize, window: HWND) -> Result<()> {
        if self.cloud_removal_busy() && id != 4 {
            return Ok(());
        }
        if self.shared_busy() && id != 4 && !(id == 12 && self.flow.screen == Screen::Drive) {
            return Ok(());
        }
        self.activity();
        match id {
            80..=81 => self.photo_view_command(id),
            82..=83 => self.gallery_command(id)?,
            84..=89 => self.duplicate_command(id)?,
            90..=91 => self.manage_command(id)?,
            92 => self.open_backup_cleanup()?,
            106..=112 => self.update_command(id),
            93..=99 | 113 => self.sync_flow_command(id)?,
            101 => self.remove_queued_cloud_backups()?,
            102 | 103 | 105 => self.manage_command(id)?,
            71..=79 => self.vault_ui_command(id)?,
            12 if self.shared_busy() && self.flow.screen == Screen::Drive => {
                self.cancel_shared();
                self.store.resume_sync()?;
                self.drive_page();
                text(
                    self.status,
                    "Transfer stopped. Completed backups are kept. You can retry when ready.",
                );
            }
            61..=70 => self.manage_command(id)?,
            43 if self.flow.screen == Screen::Drive && self.flow.drive_restore_available() => {
                self.start_shared_transfer(shared::Transfer::Upload)
            }
            54..=60 => self.shared_command(id)?,
            39 if self.flow.screen.is_library() => self.page(Screen::Settings, ""),
            40 if self.flow.screen == Screen::Settings => {
                self.open_library("Choose an album to see its photos.")?;
            }
            41 if self.flow.screen == Screen::Settings => {
                self.security.cycle_timeout();
                self.save_security();
            }
            42 if self.flow.screen == Screen::Settings => {
                self.security.lock_on_minimize = !self.security.lock_on_minimize;
                self.save_security();
            }
            53 if self.flow.screen == Screen::Settings => self.begin_additional_vault(),
            1..=3 => self.authenticate(id)?,
            28..=38 => self.keypad(id)?,
            4 if self.flow.screen.is_library()
                || matches!(
                    self.flow.screen,
                    Screen::Settings
                        | Screen::DriveRestore
                        | Screen::DriveManage
                        | Screen::VaultOptions
                        | Screen::VaultPin
                        | Screen::VaultWaiting
                        | Screen::VaultDelete
                        | Screen::DeviceApprove
                        | Screen::Link
                ) =>
            {
                self.lock()
            }
            50 if self.flow.screen == Screen::Drive && self.flow.drive_restore_available() => {
                self.open_drive_restore()?
            }
            51 if self.flow.screen == Screen::DriveRestore => self.start_drive_restore()?,
            52 if self.flow.screen == Screen::DriveRestore => self.leave_drive_restore(),
            8..=14 | 43 | 49 => self.onboarding_command(id, window),
            _ => self.gallery_command(id)?,
        }
        Ok(())
    }
    fn activity(&mut self) {
        self.last_activity = Instant::now();
        self.store.vault.touch();
    }
    fn save_security(&mut self) {
        self.store.vault.set_timeout(self.security.minutes);
        match self.security.save(&self.root) {
            Ok(()) => self.page(Screen::Settings, "Security settings saved."),
            Err(_) => self.page(Screen::Settings, "Could not save security settings."),
        }
    }
    fn lock_pixels(&mut self) {
        self.cancel_shared();
        self.vault_ui.clear_private();
        self.store.vault.lock();
        self.end_drag();
        self.gallery.leave_fullscreen(self.window);
        self.gallery = gallery::Gallery::default();
        self.backup = drive::BackupCheck::default();
        self.clear_drive_restore();
        self.clear_managed_backups();
        self.was_unlocked = false;
    }

    fn report_error(&mut self, error: VaultError, authentication: bool) {
        if authentication || matches!(error, VaultError::Locked | VaultError::Authentication) {
            self.lock();
        } else {
            if self.gallery.fullscreen() {
                self.gallery.leave_fullscreen(self.window);
            }
            self.render();
        }
        text(self.status, &error.to_string());
    }
}
fn choose_file(window: HWND, filter: &str) -> Option<PathBuf> {
    pick_files(window, filter, false).ok()?.into_iter().next()
}

fn pick_files(window: HWND, filter: &str, multiple: bool) -> Result<Vec<PathBuf>> {
    let mut path = Zeroizing::new(vec![0u16; if multiple { 65536 } else { 32768 }]);
    let filter = wide(filter);
    let mut dialog: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    dialog.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    dialog.hwndOwner = window;
    dialog.lpstrFilter = filter.as_ptr();
    dialog.lpstrFile = path.as_mut_ptr();
    dialog.nMaxFile = path.len() as u32;
    dialog.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if multiple {
        dialog.Flags |= OFN_ALLOWMULTISELECT | OFN_EXPLORER;
    }
    if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
        return if unsafe { CommDlgExtendedError() } == 0 {
            Ok(Vec::new())
        } else {
            Err(VaultError::Io)
        };
    }
    parse_file_picker(&path)
}

fn parse_file_picker(path: &[u16]) -> Result<Vec<PathBuf>> {
    let mut parts = path.split(|c| *c == 0).take_while(|part| !part.is_empty());
    let first = PathBuf::from(std::ffi::OsString::from_wide(
        parts.next().ok_or(VaultError::InvalidFormat)?,
    ));
    let files = parts
        .map(|part| {
            let name = PathBuf::from(std::ffi::OsString::from_wide(part));
            if !matches!(
                name.components().collect::<Vec<_>>().as_slice(),
                [std::path::Component::Normal(_)]
            ) {
                return Err(VaultError::InvalidFormat);
            }
            Ok(first.join(name))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(if files.is_empty() { vec![first] } else { files })
}
fn dpapi_unprotect(blob: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    super::dpapi::unprotect(blob)
}

struct DroppedFiles(HDROP);

impl Drop for DroppedFiles {
    fn drop(&mut self) {
        unsafe {
            DragFinish(self.0);
        }
    }
}

impl DroppedFiles {
    fn paths(&self) -> Option<Vec<PathBuf>> {
        let count = unsafe { DragQueryFileW(self.0, u32::MAX, std::ptr::null_mut(), 0) };
        if count as usize > gallery::MAX_BATCH {
            return None;
        }
        Some(
            (0..count)
                .filter_map(|index| {
                    let length = unsafe { DragQueryFileW(self.0, index, std::ptr::null_mut(), 0) };
                    if !(1..32768).contains(&length) {
                        return None;
                    }
                    let mut buffer = Zeroizing::new(vec![0u16; length as usize + 1]);
                    let copied =
                        unsafe { DragQueryFileW(self.0, index, buffer.as_mut_ptr(), length + 1) };
                    (copied == length).then(|| {
                        PathBuf::from(std::ffi::OsString::from_wide(&buffer[..length as usize]))
                    })
                })
                .collect(),
        )
    }
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let dropped = (message == WM_DROPFILES).then(|| DroppedFiles(w as HDROP));
    if let Some(result) = theme::window_message(message, w, l) {
        return result;
    }
    if message == WM_WTSSESSION_CHANGE && matches!(w as u32, 0x6 | 0x7) {
        MUST_LOCK.store(true, Ordering::SeqCst);
    }
    let pointer = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const RefCell<App>;
    if !pointer.is_null() {
        // File dialogs reenter this callback. Never alias a mutable App borrow.
        if let Ok(mut app) = unsafe { &*pointer }.try_borrow_mut() {
            if MUST_LOCK.swap(false, Ordering::SeqCst) {
                app.lock();
                unsafe {
                    InvalidateRect(window, std::ptr::null(), 1);
                }
            }
            match message {
                WM_GETMINMAXINFO => {
                    let size = unsafe { &mut *(l as *mut MINMAXINFO) };
                    size.ptMinTrackSize.x = 820;
                    size.ptMinTrackSize.y = 580;
                    return 0;
                }
                WM_SIZE if w == SIZE_MINIMIZED as usize && app.security.lock_on_minimize => {
                    app.lock();
                    return 0;
                }
                WM_SIZE if w != SIZE_MINIMIZED as usize => {
                    app.dismiss_context_menu();
                    app.render();
                    app.resize_viewer();
                    app.resize_managed_backups();
                    app.resize_photo_grid();
                    unsafe {
                        InvalidateRect(window, std::ptr::null(), 0);
                    }
                    return 0;
                }
                WM_ACTIVATE if w as u16 == WA_INACTIVE as u16 => {
                    app.dismiss_context_menu();
                    unsafe {
                        InvalidateRect(window, std::ptr::null(), 0);
                    }
                }
                WM_COMMAND => {
                    // EDIT notifications carry the field ID, not a button click.
                    let id = w & 0xffff;
                    let notification = w >> 16;
                    let result = if id == restore::LIST_ID && notification == LBN_SELCHANGE as usize
                    {
                        app.drive_restore_selection_changed();
                        Ok(())
                    } else if notification == 0 && !app.gallery.actions_open() {
                        app.command(id, window)
                    } else {
                        Ok(())
                    };
                    if let Err(error) = result {
                        app.report_error(error, matches!(id, 1..=3));
                    }
                    unsafe {
                        InvalidateRect(window, std::ptr::null(), 1);
                    }
                    return 0;
                }
                WM_DROPFILES => {
                    if app.accepts_import() {
                        if let Some(paths) = dropped.as_ref().and_then(DroppedFiles::paths) {
                            if let Err(error) = app.import_paths(paths) {
                                app.report_error(error, false);
                            }
                        } else {
                            text(app.status, "Drop up to 128 photos per import.");
                        }
                    }
                    return 0;
                }
                SYNC_READY => {
                    if app.shared_busy() {
                        app.poll_shared();
                    }
                    return 0;
                }
                IMAGE_READY => {
                    app.poll_gallery_images();
                    return 0;
                }
                WM_TIMER => {
                    app.tick_reorder();
                    app.poll_gallery_images();
                    let timed_out = app.security.minutes != 0
                        && app.last_activity.elapsed()
                            >= std::time::Duration::from_secs(u64::from(app.security.minutes) * 60);
                    if app.was_unlocked && (!app.store.vault.is_unlocked() || timed_out) {
                        app.lock();
                        unsafe {
                            InvalidateRect(window, std::ptr::null(), 1);
                        }
                    }
                    match app.tick_duplicates() {
                        Ok(true) => unsafe {
                            InvalidateRect(window, std::ptr::null(), 1);
                        },
                        Err(error) => app.report_error(error, false),
                        _ => {}
                    }
                    app.poll_drive();
                    app.poll_drive_restore();
                    app.poll_managed_backups();
                    app.poll_shared();
                    app.poll_updates();
                    app.poll_vault_ui();
                    if app.backup.poll() {
                        if app.flow.screen == Screen::Drive {
                            text(app.status, app.backup.summary());
                        }
                        unsafe {
                            InvalidateRect(window, std::ptr::null(), 0);
                        }
                    }
                    match app.tick_import() {
                        Ok(true) => unsafe {
                            InvalidateRect(window, std::ptr::null(), 1);
                        },
                        Err(error) => app.report_error(error, false),
                        Ok(false) => {}
                    }
                    return 0;
                }
                WM_LBUTTONDOWN if app.begin_drag(l as i16 as i32, (l >> 16) as i16 as i32) => {
                    return 0;
                }
                WM_LBUTTONDBLCLK
                    if app.double_click_photo(l as i16 as i32, (l >> 16) as i16 as i32) =>
                {
                    unsafe {
                        InvalidateRect(window, std::ptr::null(), 0);
                    }
                    return 0;
                }
                WM_MOUSEMOVE => {
                    if w != 0 || unsafe { GetForegroundWindow() } == window {
                        app.activity();
                    }
                    let (x, y) = (l as i16 as i32, (l >> 16) as i16 as i32);
                    if app.gallery.actions_open() {
                        if app.hover_gallery_actions(x, y) {
                            unsafe {
                                InvalidateRect(window, std::ptr::null(), 0);
                            }
                        }
                        return 0;
                    }
                    if app.drag_photo(x, y) {
                        unsafe {
                            InvalidateRect(window, std::ptr::null(), 0);
                        }
                        return 0;
                    }
                }
                WM_CAPTURECHANGED => app.end_drag(),
                WM_RBUTTONUP => {
                    if app.shared_busy() {
                        return 0;
                    }
                    app.activity();
                    app.gallery_context_menu(l as i16 as i32, (l >> 16) as i16 as i32);
                    unsafe {
                        InvalidateRect(window, std::ptr::null(), 1);
                    }
                    return 0;
                }
                WM_LBUTTONUP => {
                    if app.shared_busy() {
                        return 0;
                    }
                    let (drop_x, drop_y) = (l as i16 as i32, (l >> 16) as i16 as i32);
                    let reordered = app.finish_reorder(drop_x, drop_y);
                    app.end_drag();
                    match reordered {
                        Ok(true) => {
                            unsafe {
                                InvalidateRect(window, std::ptr::null(), 1);
                            }
                            return 0;
                        }
                        Err(error) => {
                            app.report_error(error, false);
                            return 0;
                        }
                        _ => {}
                    }
                    let (x, y) = (l as i16 as i32, (l >> 16) as i16 as i32);
                    let result = if app.click_photo_view_slider(x, y) {
                        Ok(())
                    } else if app.flow.screen == Screen::DriveManage {
                        app.click_managed_backup(x, y)
                    } else if app.gallery.actions_open() {
                        app.activity();
                        app.click_gallery_actions(x, y)
                    } else {
                        app.click_tile(x, y)
                    };
                    if let Err(error) = result {
                        app.report_error(error, false);
                    }
                    unsafe {
                        InvalidateRect(window, std::ptr::null(), 1);
                    }
                    return 0;
                }
                WM_MOUSEWHEEL if app.manage_wheel((w >> 16) as i16) => {
                    app.activity();
                    return 0;
                }
                WM_MOUSEWHEEL
                    if app.wheel((w >> 16) as i16, l as i16 as i32, (l >> 16) as i16 as i32) =>
                {
                    app.activity();
                    unsafe {
                        InvalidateRect(window, std::ptr::null(), 0);
                    }
                    return 0;
                }
                WM_SETFOCUS | WM_KILLFOCUS => unsafe {
                    InvalidateRect(window, std::ptr::null(), 0);
                },
                NAVIGATION_KEY => {
                    app.activity();
                    let key = w as u16;
                    if let Some(id) = app.form_command(key) {
                        if let Err(error) = app.command(id, window) {
                            app.report_error(error, matches!(id, 1..=3));
                        }
                    } else {
                        match app.navigation_key(key) {
                            Ok(false) => return 0,
                            Ok(true) => {}
                            Err(error) => app.report_error(error, false),
                        }
                    }
                    unsafe {
                        InvalidateRect(window, std::ptr::null(), 1);
                    }
                    return 1;
                }
                WM_PAINT => {
                    let mut paint: PAINTSTRUCT = unsafe { std::mem::zeroed() };
                    let dc = unsafe { BeginPaint(window, &mut paint) };
                    let draw = |target| {
                        let previous = unsafe { SelectObject(target, app.body_font) };
                        app.paint_shell(target, &paint.rcPaint);
                        app.paint_gallery(target, paint.rcPaint);
                        app.paint_reorder(target);
                        app.paint_gallery_actions(target);
                        if !previous.is_null() {
                            unsafe {
                                SelectObject(target, previous);
                            }
                        }
                    };
                    if matches!(
                        app.flow.screen,
                        Screen::Viewer | Screen::Photos | Screen::Trash | Screen::Albums
                    ) {
                        theme::paint_frame(dc, paint.rcPaint, draw);
                    } else {
                        draw(dc);
                    }
                    unsafe {
                        EndPaint(window, &paint);
                    }
                    return 0;
                }
                WM_CLOSE => {
                    app.lock();
                    unsafe {
                        DestroyWindow(window);
                    }
                    return 0;
                }
                _ => {}
            }
        }
    }
    if message == WM_DESTROY {
        unsafe {
            PostQuitMessage(0);
        }
        return 0;
    }
    unsafe { DefWindowProcW(window, message, w, l) }
}

pub fn run() {
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class = wide("SlateNativeWindow");
        let definition = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hIcon: LoadIconW(instance, 101usize as *const u16),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            ..std::mem::zeroed()
        };
        if RegisterClassW(&definition) == 0 {
            return;
        }
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            wide("Slate").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1100,
            720,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if window.is_null() {
            return;
        }
        theme::style_caption(window);
        // Debug-only synthetic vault for UI testing. Screenshots are allowed.
        let scroll_smoke = cfg!(debug_assertions)
            && std::env::current_exe()
                .ok()
                .and_then(|p| {
                    p.file_stem()
                        .map(|s| s.to_string_lossy().eq_ignore_ascii_case("SlateScrollSmoke"))
                })
                .unwrap_or(false);
        let smoke = cfg!(debug_assertions)
            && (scroll_smoke
                || std::env::args().any(|a| a == "--smoke-test")
                || std::env::current_exe()
                    .ok()
                    .and_then(|p| {
                        p.file_stem()
                            .map(|s| s.to_string_lossy().eq_ignore_ascii_case("SlateSmoke"))
                    })
                    .unwrap_or(false));
        let control = |kind: &str,
                       label: &str,
                       style: u32,
                       x: i32,
                       y: i32,
                       width: i32,
                       height: i32,
                       id: usize| {
            let child = CreateWindowExW(
                0,
                wide(kind).as_ptr(),
                wide(label).as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                x,
                y,
                width,
                height,
                window,
                id as HMENU,
                instance,
                std::ptr::null(),
            );
            SendMessageW(
                child,
                WM_SETFONT,
                GetStockObject(DEFAULT_GUI_FONT) as usize,
                1,
            );
            child
        };
        let title = control("STATIC", "", SS_NOPREFIX, 24, 20, 820, 32, 0);
        let status = control("STATIC", "", SS_NOPREFIX, 24, 55, 820, 34, 0);
        let Some(local) = std::env::var_os("LOCALAPPDATA") else {
            DestroyWindow(window);
            return;
        };
        let root = if smoke {
            SetWindowTextW(window, wide("Slate — Synthetic UI test").as_ptr());
            std::env::temp_dir().join(format!(
                "slate-ui-smoke-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            ))
        } else {
            // Keep the existing on-disk vault location across the rename.
            PathBuf::from(local).join("EtherealProject3D").join("Valt")
        };
        let security = security::Preferences::load(&root);
        let store = LocalVault::new(&root);
        let initial_kind = if store.unlock_kind().ok().flatten() == Some(UnlockKind::Passphrase) {
            store.unlock_kind()
        } else if VaultSet::new(&root).has_pin_vault().unwrap_or(false) {
            Ok(Some(UnlockKind::Pin))
        } else {
            store.unlock_kind()
        };
        let (kind, message) = match initial_kind {
            Ok(Some(kind)) => (Some(kind), "Unlock Slate to see your photos."),
            Ok(None) => (None, "Set up your private photo vault."),
            Err(_) => (
                Some(UnlockKind::Passphrase),
                "Slate could not read the existing vault header.",
            ),
        };
        let heading_font = theme::ui_font(-25, FW_SEMIBOLD);
        let custom_body_font = theme::ui_font(theme::BODY_FONT_HEIGHT, FW_NORMAL);
        let body_font = if custom_body_font.is_null() {
            GetStockObject(DEFAULT_GUI_FONT)
        } else {
            custom_body_font
        };
        SendMessageW(status, WM_SETFONT, body_font as usize, 0);
        let button_font = theme::ui_font(theme::BUTTON_FONT_HEIGHT, FW_NORMAL);
        let key_font = theme::ui_font(-22, FW_NORMAL);
        if !heading_font.is_null() {
            SendMessageW(title, WM_SETFONT, heading_font as usize, 0);
        }
        let flow = Flow::new(kind, control);
        flow.set_text_fonts(
            body_font,
            if button_font.is_null() {
                body_font
            } else {
                button_font
            },
        );
        if !key_font.is_null() {
            flow.set_key_font(key_font);
        }
        text(status, message);
        let app = Box::new(RefCell::new(App {
            store,
            root: root.clone(),
            status,
            title,
            body_font,
            window,
            flow,
            gallery: gallery::Gallery::default(),
            duplicates: duplicates::Review::default(),
            gallery_view: gallery::ViewPreferences::load(&root),
            backup: drive::BackupCheck::default(),
            drive_restore: restore::Restore::default(),
            managed_backups: manage::Manage::default(),
            was_unlocked: false,
            security,
            shared: shared::Shared::default(),
            updates: updates::Updates::new(&root),
            vault_ui: vault_ui::VaultUi::default(),
            last_activity: Instant::now(),
            pending_removal_count: 0,
        }));
        #[cfg(debug_assertions)]
        if smoke {
            let mut app = app.borrow_mut();
            let fixture = (|| -> Result<()> {
                fs::create_dir_all(&root)?;
                let factor = app.device(true, false)?;
                let (store, _) = VaultSet::new(&root).create_pin(b"1234", &factor)?;
                app.store = store;
                for (name, color) in [
                    ("Blue original", [35, 100, 170]),
                    ("Blue copy", [35, 100, 170]),
                    ("Amber original", [190, 110, 35]),
                ] {
                    let image = image::RgbImage::from_fn(640, 480, |x, y| {
                        image::Rgb(if x < 180 && y < 160 {
                            [230, 230, 230]
                        } else {
                            color
                        })
                    });
                    let mut output = Cursor::new(Vec::new());
                    image
                        .write_to(&mut output, image::ImageFormat::Png)
                        .map_err(|_| VaultError::InvalidFormat)?;
                    app.store.import(name, &output.into_inner())?;
                }
                if scroll_smoke {
                    let image = image::RgbImage::from_fn(1920, 1080, |x, y| {
                        image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
                    });
                    let mut bytes = Vec::new();
                    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90)
                        .encode_image(&image)
                        .map_err(|_| VaultError::InvalidFormat)?;
                    for index in 0..150 {
                        app.store
                            .import(&format!("Generated photo {index:03}"), &bytes)?;
                    }
                }
                app.was_unlocked = true;
                app.open_library("Synthetic UI test. No personal vaults are open.")
            })();
            if let Err(error) = fixture {
                text(status, &format!("Synthetic setup failed: {error}"));
            }
        }
        app.borrow().render();
        let pointer = Box::into_raw(app);
        SetWindowLongPtrW(window, GWLP_USERDATA, pointer as isize);
        WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION);
        SetTimer(window, 1, 100, None);
        ShowWindow(window, SW_SHOW);
        UpdateWindow(window);
        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            if message.message == WM_KEYDOWN
                && SendMessageW(window, NAVIGATION_KEY, message.wParam, 0) != 0
            {
                continue;
            }
            let actions_open = {
                let app = (*pointer).borrow();
                app.flow.normalize_keypad_click(&mut message);
                app.gallery.actions_open()
            };
            // Painted menus and confirmations own clicks even over child controls.
            if actions_open
                && matches!(
                    message.message,
                    WM_MOUSEMOVE
                        | WM_LBUTTONDOWN
                        | WM_LBUTTONUP
                        | WM_LBUTTONDBLCLK
                        | WM_RBUTTONDOWN
                        | WM_RBUTTONUP
                        | WM_RBUTTONDBLCLK
                        | WM_MOUSEWHEEL
                )
            {
                if matches!(message.message, WM_MOUSEMOVE | WM_LBUTTONUP | WM_RBUTTONUP) {
                    let mut point = message.pt;
                    ScreenToClient(window, &mut point);
                    let client =
                        (u32::from(point.x as u16) | u32::from(point.y as u16) << 16) as isize;
                    SendMessageW(window, message.message, message.wParam, client);
                }
                continue;
            }
            if IsDialogMessageW(window, &message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        drop(Box::from_raw(pointer));
        if !heading_font.is_null() {
            DeleteObject(heading_font);
        }
        if !custom_body_font.is_null() {
            DeleteObject(custom_body_font);
        }
        if !button_font.is_null() {
            DeleteObject(button_font);
        }
        if !key_font.is_null() {
            DeleteObject(key_font);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_drop_preserves_multiple_unicode_paths() {
        use windows_sys::Win32::{
            System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            UI::Shell::DROPFILES,
        };
        let paths = [r"C:\Photos\one image.png", r"C:\Photos\雨.jpg"];
        let names: Vec<u16> = paths
            .iter()
            .flat_map(|name| name.encode_utf16().chain(Some(0)))
            .chain(Some(0))
            .collect();
        let header_size = size_of::<DROPFILES>();
        unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE, header_size + size_of_val(names.as_slice()));
            assert!(!handle.is_null());
            let base = GlobalLock(handle).cast::<u8>();
            assert!(!base.is_null());
            base.cast::<DROPFILES>().write(DROPFILES {
                pFiles: header_size as u32,
                pt: POINT::default(),
                fNC: 0,
                fWide: 1,
            });
            std::ptr::copy_nonoverlapping(
                names.as_ptr(),
                base.add(header_size).cast(),
                names.len(),
            );
            GlobalUnlock(handle);
            let drop = DroppedFiles(handle);
            assert_eq!(drop.paths().unwrap(), paths.map(PathBuf::from));
        }
    }

    #[test]
    fn file_picker_keeps_single_and_multiple_paths() {
        let parse = |value: &str| parse_file_picker(&value.encode_utf16().collect::<Vec<_>>());
        assert_eq!(
            parse("C:\\photos\\one image.png\0\0").unwrap(),
            vec![PathBuf::from("C:\\photos\\one image.png")]
        );
        assert_eq!(
            parse("C:\\photos\0one image.png\0two.jpg\0\0").unwrap(),
            vec![
                PathBuf::from("C:\\photos\\one image.png"),
                PathBuf::from("C:\\photos\\two.jpg")
            ]
        );
        assert_eq!(
            parse("C:\\photos\0..\\outside.jpg\0\0"),
            Err(VaultError::InvalidFormat)
        );
    }
    #[test]
    fn png_round_trip_through_device_protection_and_persistence() {
        let root = std::env::temp_dir().join(format!(
            "slate-photo-test-{}",
            slate_core::hex(&random_secret().unwrap()[..16])
        ));
        fs::create_dir_all(&root).unwrap();
        let device = random_secret().unwrap();
        fs::write(
            root.join("device.dpapi"),
            super::super::dpapi::protect(&device[..]).unwrap(),
        )
        .unwrap();
        let mut local = LocalVault::new(&root);
        local
            .create(b"synthetic photo passphrase", &device)
            .unwrap();
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            2,
            2,
            image::Rgba([10, 20, 30, 255]),
        ));
        let mut output = Cursor::new(Vec::new());
        image
            .write_to(&mut output, image::ImageFormat::Png)
            .unwrap();
        let png = Zeroizing::new(output.into_inner());
        let id = local.import("synthetic.png", &png).unwrap();
        local.vault.lock();
        drop(local);
        let protected = fs::read(root.join("device.dpapi")).unwrap();
        let unwrapped = super::super::dpapi::unprotect(&protected).unwrap();
        let device: &[u8; 32] = unwrapped.as_slice().try_into().unwrap();
        let mut reopened = LocalVault::new(&root);
        reopened
            .unlock(b"synthetic photo passphrase", device)
            .unwrap();
        let photo = reopened.read(&id).unwrap();
        assert_eq!(&*photo.bytes, &*png);
        let decoded = image::load_from_memory(&photo.bytes).unwrap().to_rgba8();
        assert_eq!(decoded.get_pixel(0, 0).0, [10, 20, 30, 255]);
        fs::remove_dir_all(root).unwrap();
    }
}
