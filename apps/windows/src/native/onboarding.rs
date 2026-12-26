use std::{
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

use windows_sys::Win32::UI::{
    Controls::{EM_SETLIMITTEXT, EM_SETPASSWORDCHAR, EM_SETREADONLY},
    Input::KeyboardAndMouse::{
        EnableWindow, GetFocus, SetFocus, VK_BACK, VK_ESCAPE, VK_NUMPAD0, VK_NUMPAD9, VK_RETURN,
    },
    Shell::{DragAcceptFiles, ShellExecuteW},
};

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Screen {
    Create,
    Unlock,
    Recover,
    SaveRecovery,
    Drive,
    SyncPreview,
    SyncOptions,
    Updates,
    DriveRestore,
    DriveManage,
    VaultOptions,
    VaultPin,
    VaultWaiting,
    VaultDelete,
    DeviceApprove,
    Duplicates,
    Albums,
    Photos,
    Trash,
    NewAlbum,
    MovePhotos,
    Viewer,
    Settings,
    Link,
}

impl Screen {
    pub(super) fn is_library(self) -> bool {
        matches!(
            self,
            Self::Albums
                | Self::Photos
                | Self::Trash
                | Self::NewAlbum
                | Self::MovePhotos
                | Self::Viewer
                | Self::Duplicates
        )
    }

    pub(super) fn sidebar(self) -> bool {
        self.is_library() && !matches!(self, Self::Viewer | Self::Duplicates)
    }
}

const LIBRARY_NAV: &[usize] = &[17, 27, 46, 14, 39, 4];

type Reply<T> = mpsc::Receiver<std::result::Result<T, &'static str>>;

enum Connection {
    Idle,
    SigningIn(Arc<AtomicBool>, Reply<drive::Pending>),
    Review(drive::Pending),
    Saving(Reply<String>),
}

pub(super) struct Flow {
    pub(super) screen: Screen,
    kind: UnlockKind,
    prompt: HWND,
    pub(super) pass: HWND,
    confirmation_label: HWND,
    confirmation: HWND,
    recovery_label: HWND,
    recovery: HWND,
    album_label: HWND,
    pub(super) album_name: HWND,
    pub(super) restore_list: HWND,
    buttons: [HWND; 113],
    additional_vault: bool,
    attempts: u8,
    retry_after: Option<Instant>,
    connection: Connection,
    upload_requested: bool,
    drive_saved: bool,
}

impl Flow {
    pub(super) fn drive_restore_available(&self) -> bool {
        self.drive_saved && matches!(self.connection, Connection::Idle)
    }

    pub(super) fn set_text_fonts(&self, body: HFONT, buttons: HFONT) {
        unsafe {
            for control in [
                self.prompt,
                self.pass,
                self.confirmation_label,
                self.confirmation,
                self.recovery_label,
                self.recovery,
                self.album_label,
                self.album_name,
                self.restore_list,
            ] {
                SendMessageW(control, WM_SETFONT, body as usize, 0);
            }
            for &button in &self.buttons {
                SendMessageW(button, WM_SETFONT, buttons as usize, 0);
            }
        }
    }

    pub(super) fn set_key_font(&self, font: HFONT) {
        for button in self.buttons[27..38].iter().chain(&self.buttons[5..7]) {
            unsafe {
                SendMessageW(*button, WM_SETFONT, font as usize, 0);
            }
        }
    }

    pub(super) fn normalize_keypad_click(&self, message: &mut MSG) {
        if message.message == WM_LBUTTONDBLCLK
            && self.screen == Screen::Unlock
            && self.kind == UnlockKind::Pin
            && self.buttons[27..38].contains(&message.hwnd)
        {
            // Process the second press normally, including release and drag-off behavior.
            message.message = WM_LBUTTONDOWN;
        }
    }

    pub(super) fn new(
        kind: Option<UnlockKind>,
        control: impl Fn(&str, &str, u32, i32, i32, i32, i32, usize) -> HWND,
    ) -> Self {
        let prompt = control("STATIC", "", 0, 24, 98, 820, 20, 0);
        let pass = control(
            "EDIT",
            "",
            WS_BORDER | WS_TABSTOP | ES_PASSWORD as u32 | ES_AUTOHSCROLL as u32,
            24,
            119,
            300,
            28,
            100,
        );
        let confirmation_label = control("STATIC", "Confirm PIN", 0, 24, 153, 820, 20, 0);
        let confirmation = control(
            "EDIT",
            "",
            WS_BORDER | WS_TABSTOP | ES_PASSWORD as u32,
            24,
            174,
            300,
            28,
            102,
        );
        let recovery_label = control(
            "STATIC",
            "Recovery key (64 characters)",
            0,
            24,
            209,
            820,
            20,
            0,
        );
        let recovery = control(
            "EDIT",
            "",
            WS_BORDER | WS_TABSTOP | ES_PASSWORD as u32 | ES_AUTOHSCROLL as u32,
            24,
            230,
            820,
            28,
            101,
        );
        let album_label = control("STATIC", "Album name", 0, 24, 98, 380, 20, 0);
        let album_name = control(
            "EDIT",
            "",
            WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            24,
            119,
            380,
            28,
            103,
        );
        let labels = [
            "Create vault",
            "Unlock",
            "Reset vault access",
            "Lock",
            "+ Add photos",
            "‹",
            "›",
            "Forgot PIN?",
            "Back",
            "I saved my key",
            "Connect Google Drive",
            "Continue locally",
            "Confirm destination",
            "Cloud & Vaults",
            "New album",
            "Create album",
            "Albums",
            "Select photos",
            "Move to album",
            "Previous page",
            "Next page",
            "−",
            "+",
            "Fit",
            "Fullscreen",
            "← Back to album",
            "All Photos",
            "0",
            "1",
            "2",
            "3",
            "4",
            "5",
            "6",
            "7",
            "8",
            "9",
            "⌫",
            "Settings",
            "Back to albums",
            "Auto-lock: 5 minutes",
            "Lock when minimized: On",
            "Upload local changes",
            "Export",
            "Delete",
            "Trash",
            "Restore",
            "Delete Forever",
            "Check backup status",
            "Recover missing photos",
            "Restore selected",
            "Back to Google Drive",
            "Create another vault",
            "Add another device",
            "Scan QR image…",
            "Check link",
            "Confirm link",
            "Download cloud changes",
            "Back",
            "Connect existing vault",
            "Browse cloud backups",
            "Refresh",
            "Delete from Drive",
            "Delete from Drive",
            "Previous page",
            "Next page",
            "Back to Google Drive",
            "Cancel",
            "List view",
            "Hide thumbnails",
            "Create new vault",
            "Delete current vault",
            "New empty vault",
            "Vault from backup",
            "Delete from this device",
            "Change account",
            "Back",
            "Approve device",
            "Connect vault",
            "List view",
            "Hide thumbnails",
            "↶ Rotate left",
            "↷ Rotate right",
            "Find duplicates",
            "Not duplicates",
            "Trash left",
            "Trash right",
            "Next pair",
            "Back to albums",
            "Clean up backups",
            "Select all",
            "Review cloud backups",
            "Sync now",
            "Start sync",
            "Upload only",
            "Download only",
            "More options",
            "Full verification",
            "Resume transfer",
            "Also remove Drive backup",
            "Retry Drive removal",
            "All backups",
            "Not on this device",
            "Reserved",
            "Restore selected",
            "Slate updates",
            "Back to settings",
            "Check for updates",
            "Download and restart",
            "Check on startup",
            "Connect and check",
            "Disconnect",
            "Check status",
        ];
        let buttons = std::array::from_fn(|i| {
            control(
                "BUTTON",
                labels[i],
                WS_TABSTOP | BS_OWNERDRAW as u32,
                24,
                282,
                150,
                32,
                i + 1,
            )
        });
        let restore_list = control(
            "LISTBOX",
            "",
            WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY | LBS_MULTIPLESEL | LBS_NOINTEGRALHEIGHT) as u32,
            32,
            142,
            500,
            250,
            restore::LIST_ID,
        );
        Self {
            screen: if kind.is_some() {
                Screen::Unlock
            } else {
                Screen::Create
            },
            kind: kind.unwrap_or(UnlockKind::Pin),
            prompt,
            pass,
            confirmation_label,
            confirmation,
            recovery_label,
            recovery,
            album_label,
            album_name,
            restore_list,
            buttons,
            additional_vault: false,
            attempts: 0,
            retry_after: None,
            connection: Connection::Idle,
            upload_requested: false,
            drive_saved: false,
        }
    }
}

impl App {
    fn pin_pad_visible(&self) -> bool {
        self.flow.screen == Screen::Unlock && self.flow.kind == UnlockKind::Pin
    }

    pub(super) fn keypad(&mut self, id: usize) -> Result<()> {
        if !self.pin_pad_visible() {
            return Ok(());
        }
        let mut pin = input(self.flow.pass);
        if id == 38 {
            pin.pop();
        } else if pin.len() < 4 {
            pin.push(char::from(b'0' + (id - 28) as u8));
        }
        text(self.flow.pass, &pin);
        if pin.len() == 4 {
            self.authenticate(2)?;
        }
        Ok(())
    }

    pub(super) fn form_command(&self, key: u16) -> Option<usize> {
        if self.pin_pad_visible() {
            match key {
                0x30..=0x39 => return Some(28 + (key - 0x30) as usize),
                VK_NUMPAD0..=VK_NUMPAD9 => return Some(28 + (key - VK_NUMPAD0) as usize),
                VK_BACK => return Some(38),
                _ => {}
            }
        }
        let focus = unsafe { GetFocus() };
        match (self.flow.screen, key) {
            (Screen::Create, VK_RETURN) if focus == self.flow.confirmation => Some(1),
            (Screen::Unlock, VK_RETURN) if focus == self.flow.pass => Some(2),
            (Screen::Recover, VK_RETURN) if focus == self.flow.recovery => Some(3),
            (Screen::NewAlbum, VK_RETURN) if focus == self.flow.album_name => Some(16),
            (Screen::Recover, VK_ESCAPE) => Some(9),
            (Screen::Create, VK_ESCAPE) if self.flow.additional_vault => Some(9),
            (Screen::NewAlbum, VK_ESCAPE) => Some(17),
            (Screen::Updates, VK_ESCAPE) => Some(107),
            (Screen::DriveRestore, VK_ESCAPE) => Some(52),
            (Screen::DriveManage, VK_ESCAPE) => Some(67),
            (
                Screen::VaultOptions
                | Screen::VaultPin
                | Screen::VaultWaiting
                | Screen::VaultDelete
                | Screen::DeviceApprove,
                VK_ESCAPE,
            ) => Some(77),
            (Screen::VaultPin, VK_RETURN) => Some(79),
            _ => None,
        }
    }

    pub(super) fn clear_fields(&self) {
        for field in [
            self.flow.pass,
            self.flow.confirmation,
            self.flow.recovery,
            self.flow.album_name,
        ] {
            text(field, "");
        }
    }

    pub(super) fn page(&mut self, screen: Screen, message: &str) {
        if !matches!(
            screen,
            Screen::Photos
                | Screen::Trash
                | Screen::Albums
                | Screen::MovePhotos
                | Screen::Viewer
                | Screen::Duplicates
        ) {
            self.pause_image_loading();
        }

        self.dismiss_gallery_actions();
        self.flow.screen = screen;
        self.gallery.clear_tile_focus();
        text(self.status, message);
        self.render();
        unsafe {
            InvalidateRect(self.window, std::ptr::null(), 0);
        }
    }

    pub(super) fn render(&self) {
        use Screen::*;
        let screen = self.flow.screen;
        let pin = self.flow.kind == UnlockKind::Pin || screen == VaultPin;
        let keypad = self.pin_pad_visible();
        let credential = matches!(screen, Create | Unlock | Recover | Link | VaultPin) && !keypad;
        let confirm = pin && matches!(screen, Create | Recover);
        let recovery = matches!(screen, Recover | SaveRecovery);
        let buttons: &[usize] = if self.gallery.fullscreen() {
            &[]
        } else if self.gallery.busy() {
            &[4]
        } else {
            match screen {
                Create if self.flow.additional_vault => &[1, 9],
                Create => &[1, 55, 14],
                Unlock if keypad => &[29, 30, 31, 32, 33, 34, 35, 36, 37, 28, 38, 8],
                Unlock => &[2, 8],
                Recover => &[3, 9],
                SaveRecovery => &[10],
                Drive => match self.flow.connection {
                    Connection::Idle if self.flow.drive_saved => {
                        if self.vault_ui.connected {
                            if self.shared.retry {
                                &[93, 113, 97, 99, 61, 71, 72, 76, 12]
                            } else {
                                &[93, 113, 97, 61, 71, 72, 76, 12]
                            }
                        } else {
                            &[11, 71, 72, 12]
                        }
                    }
                    Connection::Idle => &[11, 71, 72, 12],
                    Connection::SigningIn(..) => &[12],
                    Connection::Review(_) => &[13, 12],
                    Connection::Saving(_) => &[],
                },
                SyncPreview => &[94, 95, 96, 77],
                SyncOptions => &[95, 96, 98, 101, 77],
                DriveRestore if self.drive_restore.busy() => &[52, 4],
                DriveRestore => &[52, 51, 4],
                DriveManage => self.manage_buttons(),
                VaultOptions => &[73, 74, 77],
                VaultPin => &[79, 77],
                VaultWaiting => &[77],
                VaultDelete => &[75, 77],
                DeviceApprove => &[78, 77],
                Duplicates => &[85, 86, 87, 88, 89, 4, 92],
                Albums => &[15, 5, 20, 21],
                NewAlbum => &[16],
                Photos if self.gallery.has_selection() => &[18, 19, 44, 45, 20, 21],
                Photos if self.gallery.has_photos() => &[18, 5, 20, 21],
                Photos => &[5],
                Trash if self.gallery.has_selection() => &[18, 47, 48, 20, 21],
                Trash if self.gallery.has_photos() => &[18, 20, 21],
                Trash => &[],
                MovePhotos => &[26, 20, 21],
                Viewer => &[26, 6, 7, 22, 24, 23, 25, 82, 83],
                Settings if pin => &[40, 41, 42, 53, 54, 55, 58, 106, 4],
                Settings => &[40, 41, 42, 106, 4],
                Updates if !self.updates.connected => &[107, 111],
                Updates if self.updates.available() => &[107, 108, 109, 110, 112],
                Updates => &[107, 108, 110, 112],
                Link => &[54, 55, 56, 57, 58, 59, 14, 4, 60],
            }
        };
        let navigation = if screen.sidebar() && !self.gallery.busy() {
            if matches!(screen, Photos | Trash | Albums) {
                &[17, 27, 46, 14, 39, 4, 80, 81, 84]
            } else {
                LIBRARY_NAV
            }
        } else {
            &[]
        };
        let controls = || navigation.iter().chain(buttons).copied();
        let area = layout::bounds(self.window);
        let bulk = matches!(screen, Photos | Trash) && self.gallery.has_selection();
        let (current_page, page_count) = self.gallery.pages(screen);
        let visible = |id: usize| {
            (buttons.contains(&id) || navigation.contains(&id)) && !matches!(id, 20 | 21)
        };
        let heading = match screen {
            Create => "Create a vault",
            Unlock => "Unlock Slate",
            Recover => "Recover your vault",
            SaveRecovery => "Save your recovery key",
            Drive => "Cloud & Vaults",
            SyncPreview => "Review sync",
            SyncOptions => "More sync options",
            DriveRestore => "Restore from Google Drive",
            DriveManage => "Browse cloud backups",
            VaultOptions => "Create new vault",
            VaultPin => "Connect vault from backup",
            VaultWaiting => "Waiting for Windows approval",
            VaultDelete => "Delete current vault?",
            DeviceApprove => "Approve new device",
            Duplicates => "Duplicate review",
            Albums => "Albums",
            Photos => self.gallery.album_name(),
            Trash => "Trash",
            NewAlbum => "New album",
            MovePhotos => "Move photos",
            Viewer => "Photo viewer",
            Settings => "Settings",
            Updates => "Slate updates · 0.8.0",
            Link => "Link devices and sync",
        };
        text(self.title, heading);
        text(
            self.flow.buttons[105],
            if self.updates.available() {
                "Update available"
            } else {
                "Slate updates"
            },
        );
        text(
            self.flow.buttons[109],
            if self.updates.auto {
                "Check on startup · On"
            } else {
                "Check on startup · Off"
            },
        );
        text(self.flow.buttons[89], "Deleted in Slate");
        text(
            self.flow.buttons[90],
            if self.backup_cleanup_all_selected() {
                "Clear selection"
            } else {
                "Select all"
            },
        );
        text(self.flow.buttons[62], "Remove selected");
        text(
            self.flow.buttons[79],
            if self.gallery_view.list {
                "Grid view"
            } else {
                "List view"
            },
        );
        text(
            self.flow.buttons[80],
            if self.gallery_view.hidden {
                "Show thumbnails"
            } else {
                "Hide thumbnails"
            },
        );
        text(
            self.flow.buttons[68],
            if self.backup_view_list() {
                "Grid view"
            } else {
                "List view"
            },
        );
        text(
            self.flow.buttons[69],
            if self.backup_view_hidden() {
                "Show thumbnails"
            } else {
                "Hide thumbnails"
            },
        );
        text(
            self.flow.buttons[54],
            if screen == Link {
                "Scan QR image…"
            } else {
                "Connect existing vault"
            },
        );
        if screen == Settings {
            text(self.flow.buttons[40], &self.security.timeout_label());
            text(
                self.flow.buttons[41],
                if self.security.lock_on_minimize {
                    "On"
                } else {
                    "Off"
                },
            );
        }
        if screen == Drive {
            text(
                self.flow.buttons[10],
                if self.vault_ui.connection == "Needs sign-in" {
                    "Sign in to Google"
                } else {
                    "Connect Google Drive"
                },
            );
            text(
                self.flow.buttons[11],
                if self.shared_busy() {
                    "Pause transfer"
                } else if matches!(self.flow.connection, Connection::Idle) {
                    if self.flow.drive_saved {
                        "Back to albums"
                    } else {
                        "Continue locally"
                    }
                } else {
                    "Cancel"
                },
            );
        }
        if screen == DriveManage {
            text(
                self.flow.buttons[63],
                if self.backup_restore_confirmation() {
                    "Restore"
                } else {
                    "Remove from cloud"
                },
            );
        }
        if screen == Viewer {
            text(self.flow.buttons[23], &self.gallery.zoom_label());
        }
        if screen == DriveRestore {
            text(
                self.flow.buttons[51],
                if self.drive_restore.busy() {
                    "Cancel"
                } else {
                    "Back to Google Drive"
                },
            );
        }
        text(
            self.flow.buttons[25],
            match screen {
                MovePhotos => "Cancel",
                Viewer if self.gallery.photo_screen() == Trash => "← Trash",
                _ => "← Photos",
            },
        );
        text(
            self.flow.buttons[17],
            if self.gallery.selecting() {
                "Cancel selection"
            } else {
                "Select photos"
            },
        );
        text(
            self.flow.prompt,
            match (screen, pin) {
                (Create, _) => "Choose a four-digit Slate PIN",
                (Recover, true) => "Choose a new four-digit PIN",
                (Recover, false) => "Choose a new passphrase (12+ characters)",
                (_, true) => "Slate PIN",
                (_, false) => "Vault passphrase",
            },
        );
        text(
            self.flow.buttons[7],
            if pin {
                "Forgot PIN?"
            } else {
                "Forgot passphrase?"
            },
        );
        text(
            self.flow.recovery_label,
            if screen == SaveRecovery {
                "Write down this recovery key before switching away from Slate."
            } else {
                "Enter your 64-character recovery key"
            },
        );
        unsafe {
            DragAcceptFiles(self.window, i32::from(self.accepts_import()));
            let focus = GetFocus();
            let show_header = if self.gallery.fullscreen() {
                SW_HIDE
            } else {
                SW_SHOWNA
            };
            ShowWindow(
                self.title,
                if screen == Viewer {
                    SW_HIDE
                } else {
                    show_header
                },
            );
            ShowWindow(self.status, show_header);
            let (title_rect, status_rect) = if keypad {
                let card = layout::pin_card(area);
                (
                    layout::rect(card.left + 12, card.top + 25, 298, 36),
                    layout::rect(card.left + 16, card.top + 391, 290, 38),
                )
            } else if screen == Viewer {
                (
                    RECT::default(),
                    layout::rect(area.right / 2 - 60, 18, 120, 24),
                )
            } else if screen == Duplicates {
                (
                    layout::rect(24, 24, area.right - 48, 36),
                    layout::rect(24, 66, area.right - 48, 40),
                )
            } else if screen == Drive {
                (
                    layout::rect(32, 24, area.right - 248, 36),
                    layout::rect(32, 476, area.right - 64, 48),
                )
            } else if matches!(
                screen,
                VaultOptions
                    | VaultPin
                    | VaultWaiting
                    | VaultDelete
                    | DeviceApprove
                    | SyncPreview
                    | SyncOptions
                    | Updates
            ) {
                (
                    layout::rect(24, 24, area.right - 240, 36),
                    layout::rect(24, 78, area.right - 48, 84),
                )
            } else if matches!(screen, DriveRestore | DriveManage) {
                (
                    layout::rect(32, 24, area.right - 284, 36),
                    layout::rect(
                        32,
                        81,
                        area.right - 64,
                        if screen == DriveManage { 26 } else { 54 },
                    ),
                )
            } else if screen == Settings {
                let panel = preferences_panel(area, screen);
                (
                    layout::rect(32, 24, area.right - 248, 36),
                    layout::rect(panel.left, panel.bottom + 64, panel.right - panel.left, 40),
                )
            } else if screen.sidebar() {
                (
                    layout::rect(
                        layout::CONTENT,
                        20,
                        area.right - layout::CONTENT - if bulk { 190 } else { 312 },
                        36,
                    ),
                    if bulk {
                        layout::rect(area.right - 180, 26, 154, 30)
                    } else {
                        layout::rect(layout::CONTENT, 62, area.right - layout::CONTENT - 26, 33)
                    },
                )
            } else {
                (
                    layout::rect(24, 20, area.right - 48, 32),
                    layout::rect(24, 55, area.right - 48, 34),
                )
            };
            theme::center_static(self.title, keypad);
            theme::center_static(self.status, keypad || screen == Viewer);
            for label in [self.title, self.status, self.flow.album_label] {
                let canvas = screen.sidebar()
                    || matches!(
                        screen,
                        Settings
                            | Updates
                            | SyncPreview
                            | SyncOptions
                            | DriveRestore
                            | DriveManage
                            | Drive
                            | VaultOptions
                            | VaultPin
                            | VaultWaiting
                            | VaultDelete
                            | DeviceApprove
                    )
                    || screen == Drive && label == self.title;
                SetWindowLongPtrW(label, GWLP_USERDATA, isize::from(canvas));
            }
            layout::position(self.title, title_rect, std::ptr::null_mut(), SWP_NOZORDER);
            layout::position(self.status, status_rect, std::ptr::null_mut(), SWP_NOZORDER);
            layout::position(
                self.flow.album_label,
                layout::rect(layout::CONTENT, 118, 380, 20),
                std::ptr::null_mut(),
                SWP_NOZORDER,
            );
            layout::position(
                self.flow.album_name,
                layout::rect(layout::CONTENT, 143, 380, 34),
                std::ptr::null_mut(),
                SWP_NOZORDER,
            );
            SendMessageW(
                self.flow.album_name,
                EM_SETLIMITTEXT,
                if screen == Link && self.receiving_link() {
                    4
                } else if matches!(screen, Link | Updates) {
                    512
                } else {
                    120
                },
                0,
            );
            if screen == Updates {
                text(self.flow.album_label, "GitHub update token");
                layout::position(
                    self.flow.album_label,
                    layout::rect(24, 166, 420, 24),
                    std::ptr::null_mut(),
                    SWP_NOZORDER,
                );
                layout::position(
                    self.flow.album_name,
                    layout::rect(24, 196, 420, 36),
                    std::ptr::null_mut(),
                    SWP_NOZORDER,
                );
            } else if screen == Link {
                text(
                    self.flow.album_label,
                    if self.receiving_link() {
                        "Device PIN (blank = source PIN)"
                    } else {
                        "Paste a device invitation"
                    },
                );
                layout::position(
                    self.flow.album_label,
                    layout::rect(24, 166, 300, 24),
                    std::ptr::null_mut(),
                    SWP_NOZORDER,
                );
                layout::position(
                    self.flow.album_name,
                    layout::rect(24, 192, 300, 32),
                    std::ptr::null_mut(),
                    SWP_NOZORDER,
                );
            } else {
                text(self.flow.album_label, "Album name");
            }
            layout::position(
                self.flow.prompt,
                layout::rect(24, if screen == VaultPin { 176 } else { 98 }, 500, 24),
                std::ptr::null_mut(),
                SWP_NOZORDER,
            );
            layout::position(
                self.flow.pass,
                layout::rect(24, if screen == VaultPin { 202 } else { 119 }, 380, 32),
                std::ptr::null_mut(),
                SWP_NOZORDER,
            );
            SendMessageW(
                self.flow.pass,
                EM_SETLIMITTEXT,
                if pin { 4 } else { 1024 },
                0,
            );
            SendMessageW(
                self.flow.album_name,
                EM_SETPASSWORDCHAR,
                if screen == Updates || (screen == Link && self.receiving_link()) {
                    0x25cf
                } else {
                    0
                },
                0,
            );
            SendMessageW(self.flow.confirmation, EM_SETLIMITTEXT, 4, 0);
            SendMessageW(self.flow.recovery, EM_SETLIMITTEXT, 64, 0);
            SendMessageW(
                self.flow.recovery,
                EM_SETREADONLY,
                usize::from(screen == SaveRecovery),
                0,
            );
            SendMessageW(
                self.flow.recovery,
                EM_SETPASSWORDCHAR,
                if screen == SaveRecovery { 0 } else { 0x25cf },
                0,
            );
            for (control, visible) in [
                (self.flow.prompt, credential),
                (self.flow.pass, credential),
                (self.flow.confirmation_label, confirm),
                (self.flow.confirmation, confirm),
                (self.flow.recovery_label, recovery),
                (self.flow.recovery, recovery),
                (
                    self.flow.album_label,
                    matches!(screen, NewAlbum | Link)
                        || screen == Updates && !self.updates.connected,
                ),
                (
                    self.flow.album_name,
                    matches!(screen, NewAlbum | Link)
                        || screen == Updates && !self.updates.connected,
                ),
                (self.flow.restore_list, screen == DriveRestore),
            ] {
                ShowWindow(control, if visible { SW_SHOWNA } else { SW_HIDE });
            }
            for (i, button) in self.flow.buttons.iter().enumerate() {
                if !visible(i + 1) {
                    ShowWindow(*button, SW_HIDE);
                }
            }
            if screen == DriveRestore {
                layout::position(
                    self.flow.restore_list,
                    restore_list_rect(area),
                    self.flow.album_name,
                    0,
                );
                EnableWindow(
                    self.flow.restore_list,
                    i32::from(!self.drive_restore.busy()),
                );
            }
            let mut previous = if screen == DriveRestore {
                self.flow.restore_list
            } else {
                self.flow.album_name
            };
            let mut first_enabled = None;
            let mut keep_focus = focus == self.window && self.gallery.tile_has_focus()
                || screen == DriveRestore
                    && !self.drive_restore.busy()
                    && focus == self.flow.restore_list;
            for (position, id) in controls().filter(|id| visible(*id)).enumerate() {
                let button = self.flow.buttons[id - 1];
                let enabled = self.shared_control_enabled(id)
                    && (!matches!(id, 108..=112) || !self.updates.busy())
                    && self.vault_ui_enabled(id)
                    && self.duplicate_action_enabled(id)
                    && self.manage_enabled(id)
                    && match id {
                        20 => current_page > 0,
                        21 => current_page + 1 < page_count,
                        51 => SendMessageW(self.flow.restore_list, LB_GETSELCOUNT, 0, 0) > 0,
                        _ => self.gallery.viewer_action_enabled(id, self.window),
                    };
                let appearance = match id {
                    8 if keypad => 2,
                    17 if screen == Albums => 1,
                    27 if self.gallery.all_photos_active(screen) => 1,
                    46 if screen == Trash => 1,
                    4 | 14 | 17 | 27 | 39 | 46 => 0,
                    12 if screen == Drive => 3,
                    40 if screen == Settings => 3,
                    51 | 52 if screen == DriveRestore => 3,
                    _ if screen.sidebar() => 3,
                    _ => 0,
                };
                SetWindowLongPtrW(button, GWLP_USERDATA, appearance);
                let mut rect = button_rect(area, screen, keypad, id, position);
                if bulk && matches!(id, 18 | 19 | 44 | 45 | 47 | 48) {
                    rect.top += 36;
                    rect.bottom += 36;
                }
                layout::position(button, rect, previous, SWP_SHOWWINDOW);
                InvalidateRect(button, std::ptr::null(), 0);
                EnableWindow(button, i32::from(enabled));
                previous = button;
                if enabled {
                    first_enabled.get_or_insert(button);
                    keep_focus |= focus == button;
                }
            }
            if credential {
                SetFocus(self.flow.pass);
            } else if screen == NewAlbum || (screen == Updates && !self.updates.connected) {
                SetFocus(self.flow.album_name);
            } else if !keep_focus {
                if let Some(button) = first_enabled {
                    SetFocus(button);
                } else if self.gallery.fullscreen() {
                    SetFocus(self.window);
                }
            }
        }
    }

    pub(super) fn paint_shell(&self, dc: HDC, dirty: &RECT) {
        let area = layout::bounds(self.window);
        let screen = self.flow.screen;
        if self.gallery.fullscreen() {
            theme::paint_background(dc, dirty, None);
        } else if self.pin_pad_visible() {
            theme::paint_background(dc, dirty, None);
            let card = layout::pin_card(area);
            theme::card(dc, &card, false, false);
            let digits = unsafe { GetWindowTextLengthW(self.flow.pass) };
            theme::pin_dots(dc, card, digits);
        } else if screen == Screen::Link {
            theme::paint_background(dc, dirty, None);
            self.paint_shared(dc, area);
        } else if matches!(
            screen,
            Screen::VaultOptions
                | Screen::VaultPin
                | Screen::VaultWaiting
                | Screen::VaultDelete
                | Screen::DeviceApprove
                | Screen::SyncPreview
                | Screen::SyncOptions
                | Screen::Updates
        ) {
            theme::paint_background(dc, dirty, None);
        } else if screen == Screen::DriveManage {
            theme::paint_background(dc, dirty, None);
            self.paint_managed_backups(dc, area);
        } else if screen == Screen::DriveRestore {
            theme::paint_background(dc, dirty, None);
            theme::preference_text(
                dc,
                layout::rect(32, 61, area.right - 64, 22),
                "Select backups to recover into this vault.",
                true,
            );
        } else if matches!(screen, Screen::Drive | Screen::Settings) {
            theme::paint_background(dc, dirty, None);
            self.paint_preferences(dc, area);
        } else if screen.sidebar() {
            theme::paint_background(dc, dirty, None);
            theme::rail(dc, area);
        } else if matches!(screen, Screen::Viewer | Screen::Duplicates) {
            theme::paint_background(dc, dirty, None);
            if screen == Screen::Viewer {
                theme::viewer_bar(dc, area);
            }
        } else {
            theme::paint_background(dc, dirty, Some(layout::rect(12, 12, area.right - 24, 312)));
        }
    }

    fn paint_preferences(&self, dc: HDC, area: RECT) {
        let screen = self.flow.screen;
        let panel = preferences_panel(area, screen);
        let line =
            |top, height| layout::rect(panel.left + 8, top, panel.right - panel.left - 16, height);
        let subtitle = if screen == Screen::Drive {
            "Manage your encrypted photo backups."
        } else {
            "Choose when Slate locks your vault."
        };
        theme::preference_text(
            dc,
            layout::rect(32, 62, area.right - 64, 24),
            subtitle,
            true,
        );
        theme::card(dc, &panel, false, false);
        if screen == Screen::Drive {
            let width = (area.right - 64).min(824);
            theme::paint_background(dc, &panel, None);
            let connection = layout::rect(32, 104, width, 80);
            let vaults = layout::rect(32, 196, width, 100);
            let backups = layout::rect(32, 308, width, 154);
            for card in [&connection, &vaults, &backups] {
                theme::card(dc, card, false, false);
            }
            theme::preference_heading(
                dc,
                layout::rect(48, 116, width - 250, 30),
                self.connection_label(),
            );
            theme::preference_text(
                dc,
                layout::rect(48, 148, width - 250, 26),
                self.connection_account(),
                true,
            );
            theme::preference_heading(
                dc,
                layout::rect(48, 208, width - 32, 28),
                "Vault management",
            );
            theme::preference_heading(dc, layout::rect(48, 320, width - 32, 28), "Backups");
            theme::preference_text(
                dc,
                layout::rect(48, 440, width - 32, 22),
                &self.vault_backup_summary(),
                true,
            );
        } else {
            theme::preference_heading(dc, line(panel.top + 12, 28), "Vault lock");
            theme::preference_divider(dc, line(panel.top + 53, 1));
            theme::album_label(dc, line(panel.top + 64, 26), "Automatic lock", false);
            theme::album_label(
                dc,
                line(panel.top + 89, 22),
                "Lock the vault after a period of inactivity.",
                true,
            );
            theme::preference_divider(dc, line(panel.top + 125, 1));
            theme::album_label(dc, line(panel.top + 135, 26), "Lock when minimized", false);
            theme::album_label(
                dc,
                line(panel.top + 160, 22),
                "Lock the vault when Slate is minimized.",
                true,
            );
        }
    }

    pub(super) fn begin_empty_vault(&mut self) {
        self.lock_pixels();
        self.clear_fields();
        self.flow.kind = UnlockKind::Pin;
        self.flow.additional_vault = true;
        self.page(
            Screen::Create,
            "Choose and confirm a PIN for the new empty vault.",
        );
    }
    pub(super) fn begin_additional_vault(&mut self) {
        if self.flow.kind == UnlockKind::Pin && self.store.vault.is_unlocked() {
            self.lock_pixels();
            self.clear_fields();
            self.flow.additional_vault = true;
            self.page(Screen::Create, "Choose a different PIN for the new vault.");
        }
    }

    pub(super) fn authenticate(&mut self, id: usize) -> Result<()> {
        if !matches!(
            (id, self.flow.screen),
            (1, Screen::Create) | (2, Screen::Unlock) | (3, Screen::Recover)
        ) {
            return Ok(());
        }
        self.lock_pixels();
        let pass = input(self.flow.pass);
        let confirm = input(self.flow.confirmation);
        let key = input(self.flow.recovery);
        self.clear_fields();
        let kind = self.flow.kind;
        if id != 2 || kind == UnlockKind::Pin {
            kind.validate(pass.as_bytes())?;
        }
        if id != 2 && kind == UnlockKind::Pin && *pass != *confirm {
            text(
                self.status,
                "The PINs don't match. Enter the same four digits twice.",
            );
            return Ok(());
        }
        if id == 1
            && !self.flow.additional_vault
            && let Some(kind) = self.store.unlock_kind()?
        {
            self.flow.kind = kind;
            self.page(
                Screen::Unlock,
                "A vault already exists. Unlock it to continue.",
            );
            return Ok(());
        }
        if id == 2
            && kind == UnlockKind::Pin
            && self
                .flow
                .retry_after
                .is_some_and(|until| Instant::now() < until)
        {
            text(
                self.status,
                "Too many incorrect PINs. Wait 30 seconds after the fifth attempt.",
            );
            return Ok(());
        }
        let device = self.device(id != 2, id == 3)?;
        let vaults = VaultSet::new(&self.root);
        let recovery = match id {
            1 if self.flow.additional_vault => {
                let (store, key) = vaults.create_pin(pass.as_bytes(), &device)?;
                self.store = store;
                self.flow.additional_vault = false;
                Some(key)
            }
            1 => Some(self.store.create_with(kind, pass.as_bytes(), &device)?),
            2 => {
                let unlocked = if kind == UnlockKind::Pin
                    || UnlockKind::Pin.validate(pass.as_bytes()).is_ok()
                {
                    vaults
                        .unlock_pin(pass.as_bytes(), &device)
                        .map(|store| self.store = store)
                } else {
                    self.store = LocalVault::new(&self.root);
                    self.store.unlock(pass.as_bytes(), &device)
                };
                match unlocked {
                    Err(VaultError::Authentication) if kind == UnlockKind::Pin => {
                        self.flow.attempts += 1;
                        let message = if self.flow.attempts == 5 {
                            self.flow.attempts = 0;
                            self.flow.retry_after = Some(Instant::now() + Duration::from_secs(30));
                            "Too many incorrect PINs. Try again in 30 seconds."
                        } else {
                            "That PIN didn't unlock the vault. Try again."
                        };
                        text(self.status, message);
                        return Ok(());
                    }
                    result => result?,
                }
                None
            }
            _ if kind == UnlockKind::Pin => {
                let (store, key) = vaults.recover_pin(key.as_bytes(), pass.as_bytes(), &device)?;
                self.store = store;
                Some(key)
            }
            _ => Some(
                self.store
                    .recover_with(key.as_bytes(), kind, pass.as_bytes(), &device)?,
            ),
        };
        self.flow.attempts = 0;
        self.flow.retry_after = None;
        self.was_unlocked = true;
        self.store.vault.set_timeout(self.security.minutes);
        self.last_activity = Instant::now();
        if let Some(key) = recovery {
            self.page(
                Screen::SaveRecovery,
                "Save your recovery key somewhere separate from this computer.",
            );
            text(self.flow.recovery, &key);
        } else {
            self.open_library("Choose an album to see its photos.")?;
        }
        Ok(())
    }

    pub(super) fn onboarding_command(&mut self, id: usize, window: HWND) {
        match (id, self.flow.screen) {
            (8, Screen::Unlock) => {
                self.clear_fields();
                self.page(Screen::Recover, "Reset access with your recovery key.");
            }
            (9, Screen::Recover) => {
                self.clear_fields();
                self.page(Screen::Unlock, "Unlock Slate to see your photos.");
            }
            (9, Screen::Create) if self.flow.additional_vault => {
                self.flow.additional_vault = false;
                self.clear_fields();
                self.page(Screen::Unlock, "Unlock Slate to see your photos.");
            }
            (10, Screen::SaveRecovery) => {
                self.clear_fields();
                self.drive_page();
            }
            (49, Screen::Drive) if matches!(self.flow.connection, Connection::Idle) => {
                if let Ok(namespace) = self.store.cloud_namespace() {
                    let result = (|| -> Result<_> {
                        self.store.capture_sync_changes()?;
                        Ok((self.store.vault.sync_id()?, self.store.sync_entries()?))
                    })();
                    match result {
                        Ok((vault, changes)) => self.backup.start(
                            &self.root,
                            self.store.storage_root().to_owned(),
                            namespace,
                            vault,
                            changes,
                        ),
                        Err(error) => text(
                            self.status,
                            &format!("Couldn’t check backup status: {error}"),
                        ),
                    }
                }
            }
            (43, Screen::Drive) if matches!(self.flow.connection, Connection::Idle) => {
                self.flow.upload_requested = true;
                if let Err(message) = self.begin_drive(window) {
                    self.flow.upload_requested = false;
                    text(self.status, message);
                }
            }
            (11, Screen::Drive) if matches!(self.flow.connection, Connection::Idle) => {
                self.flow.upload_requested = false;
                if let Err(message) = self.begin_drive(window) {
                    text(self.status, message);
                }
            }
            (12, Screen::Drive) if !matches!(self.flow.connection, Connection::Saving(_)) => {
                if let Connection::SigningIn(cancel, _) = &self.flow.connection {
                    cancel.store(true, Ordering::Relaxed);
                }
                self.flow.connection = Connection::Idle;
                self.flow.upload_requested = false;
                self.leave_drive("Continue with your local vault.");
            }
            (13, Screen::Drive) => self.confirm_drive(),
            (14, screen) if screen.sidebar() || matches!(screen, Screen::Create | Screen::Link) => {
                self.drive_page()
            }
            _ => {}
        }
    }

    pub(super) fn drive_page(&mut self) {
        self.refresh_vault_identity();
        self.pending_removal_count = self
            .store
            .pending_backup_removals()
            .map_or(0, |ids| ids.len());
        let saved = drive::saved_destination(&self.root);
        self.flow.drive_saved = matches!(saved, Ok(Some(_)));
        let message: String = match saved {
            Ok(Some(_)) => "Sync now reviews changes before you apply them. Use More options for one-way transfers. Browse backups to recover or remove copies.".into(),
            Ok(None) => {
                "Choose a Google account and a destination for encrypted copies of your photos."
                    .into()
            }
            Err(message) => message.into(),
        };
        self.page(Screen::Drive, &message);
        self.check_google_connection();
    }

    fn leave_drive(&mut self, message: &str) {
        if self.has_pending_link() {
            self.page(Screen::Link, message);
            return;
        }
        if self.store.vault.is_unlocked() {
            if let Err(error) = self.open_library(message) {
                self.lock();
                text(self.status, &error.to_string());
            }
        } else {
            self.page(Screen::Unlock, message);
        }
    }

    fn begin_drive(&mut self, window: HWND) -> std::result::Result<(), &'static str> {
        let client = match drive::Client::load_saved(&self.root)? {
            Some(client) => client,
            None => {
                let configured = self.root.join("google-oauth.json");
                let path = if configured.is_file() {
                    configured
                } else {
                    choose_file(window, "Google Desktop OAuth JSON (*.json)\0*.json\0\0").ok_or(
                        "Choose a Google Desktop app OAuth JSON file, or continue locally.",
                    )?
                };
                let client = drive::Client::load(&path)?;
                client.save(&self.root)?;
                client
            }
        };
        if self.flow.upload_requested && drive::has_saved_authorization(&self.root)? {
            let root = self.root.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            let (send, receive) = mpsc::channel();
            thread::spawn(move || {
                let _ = send.send(drive::refresh(&root, client));
            });
            self.flow.connection = Connection::SigningIn(cancel, receive);
            self.page(Screen::Drive, "Reconnecting securely to Google Drive...");
            return Ok(());
        }
        let (sign_in, url) = drive::SignIn::start(client)?;
        let opened = unsafe {
            ShellExecuteW(
                window,
                wide("open").as_ptr(),
                wide(&url).as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        } as usize;
        if opened <= 32 {
            return Err("Could not open your browser for Google sign-in.");
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            let _ = send.send(sign_in.finish(&worker_cancel));
        });
        self.flow.connection = Connection::SigningIn(cancel, receive);
        self.page(
            Screen::Drive,
            "Choose your Google account in the browser, then return to Slate.",
        );
        Ok(())
    }

    fn confirm_drive(&mut self) {
        if !matches!(self.flow.connection, Connection::Review(_)) {
            return;
        }
        let Connection::Review(pending) =
            std::mem::replace(&mut self.flow.connection, Connection::Idle)
        else {
            return;
        };
        let root = self.root.clone();
        let objects = if self.flow.upload_requested {
            match self.store.list().and_then(|ids| {
                ids.into_iter()
                    .map(|id| self.store.encrypted_object(&id).map(|blob| (id, blob)))
                    .collect::<Result<Vec<_>>>()
            }) {
                Ok(objects) => objects,
                Err(error) => {
                    self.drive_failed(&format!("Could not prepare encrypted photos: {error}"));
                    return;
                }
            }
        } else {
            Vec::new()
        };
        self.backup = drive::BackupCheck::default();
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            let _ = send.send(pending.confirm_upload(&root, &objects));
        });
        self.flow.connection = Connection::Saving(receive);
        self.page(
            Screen::Drive,
            if self.flow.upload_requested {
                "Uploading encrypted photos to Google Drive..."
            } else {
                "Saving your Google Drive destination..."
            },
        );
    }

    pub(super) fn poll_drive(&mut self) {
        match &self.flow.connection {
            Connection::SigningIn(_, receive) => match poll(receive) {
                Some(Ok(pending)) => {
                    let summary = pending.summary();
                    self.flow.connection = Connection::Review(pending);
                    self.page(Screen::Drive, &summary);
                }
                Some(Err(message)) => self.drive_failed(message),
                None => {}
            },
            Connection::Saving(receive) => match poll(receive) {
                Some(Ok(saved)) => {
                    self.flow.connection = Connection::Idle;
                    self.flow.upload_requested = false;
                    self.leave_drive(&saved);
                }
                Some(Err(message)) => self.drive_failed(message),
                None => {}
            },
            _ => {}
        }
    }

    fn drive_failed(&mut self, message: &str) {
        self.flow.connection = Connection::Idle;
        self.flow.upload_requested = false;
        self.drive_page();
        text(self.status, message);
    }
}

fn poll<T>(reply: &Reply<T>) -> Option<std::result::Result<T, &'static str>> {
    match reply.try_recv() {
        Ok(result) => Some(result),
        Err(mpsc::TryRecvError::Empty) => None,
        Err(mpsc::TryRecvError::Disconnected) => {
            Some(Err("Google Drive connection ended. Try again."))
        }
    }
}

fn preferences_panel(area: RECT, screen: Screen) -> RECT {
    layout::rect(
        32,
        104,
        (area.right - 64).min(824),
        if screen == Screen::Drive { 358 } else { 204 },
    )
}

fn restore_list_rect(area: RECT) -> RECT {
    layout::rect(32, 142, area.right - 64, area.bottom - 218)
}

fn button_rect(area: RECT, screen: Screen, keypad: bool, id: usize, position: usize) -> RECT {
    use layout::rect;
    if keypad {
        let card = layout::pin_card(area);
        if id == 8 {
            return rect(card.left + 61, card.top + 350, 200, 34);
        }
        let slot = match id {
            28 => 10,
            38 => 11,
            _ => (id - 29) as i32,
        };
        return rect(
            card.left + 26 + slot % 3 * 92,
            card.top + 123 + slot / 3 * 55,
            86,
            46,
        );
    }
    if screen == Screen::Drive {
        let width = (area.right - 64).min(824);
        return match id {
            11 | 13 | 76 => rect(32 + width - 220, 134, 200, 36),
            71 => rect(54, 244, 212, 38),
            72 => rect(278, 244, 212, 38),
            93 => rect(54, 354, 212, 38),
            113 => rect(278, 354, 158, 38),
            97 => rect(448, 354, 162, 38),
            43 => rect(54, 354, 190, 38),
            58 => rect(256, 354, 190, 38),
            61 => rect(54, 398, 248, 38),
            99 => rect(314, 398, 220, 38),
            49 => rect(54, 398, 212, 34),
            50 => rect(278, 398, 190, 34),
            12 => rect(area.right - 218, 23, 186, 38),
            _ => RECT::default(),
        };
    }
    if matches!(
        screen,
        Screen::VaultOptions
            | Screen::VaultPin
            | Screen::VaultWaiting
            | Screen::VaultDelete
            | Screen::DeviceApprove
    ) {
        return match id {
            77 => rect(area.right - 210, 23, 186, 38),
            73 => rect(24, 190, 242, 44),
            74 => rect(278, 190, 242, 44),
            75 => rect(24, 190, 250, 44),
            78 => rect(24, 220, 242, 44),
            79 => rect(24, 260, 242, 44),
            _ => RECT::default(),
        };
    }
    if screen == Screen::DriveRestore {
        return match id {
            52 => rect(area.right - 246, 23, 214, 38),
            51 => rect(area.right - 230, area.bottom - 62, 198, 42),
            4 => rect(32, area.bottom - 62, 154, 42),
            _ => RECT::default(),
        };
    }
    if screen == Screen::DriveManage {
        return match id {
            67 => rect(area.right - 246, 23, 214, 38),
            102 => rect(32, 110, 154, 38),
            103 => rect(198, 110, 204, 38),
            90 => rect(414, 110, 186, 38),
            91 => rect(190, area.bottom - 62, 160, 42),
            105 => rect(362, area.bottom - 62, 184, 42),
            69 => rect(area.right - 326, 158, 126, 34),
            70 => rect(area.right - 190, 158, 158, 34),
            62 | 68 => rect(32, area.bottom - 62, 140, 42),
            63 | 64 => rect(area.right - 230, area.bottom - 62, 198, 42),
            65 => rect(184, area.bottom - 62, 126, 42),
            66 => rect(322, area.bottom - 62, 126, 42),
            _ => RECT::default(),
        };
    }
    if screen == Screen::Updates {
        return match id {
            107 => rect(area.right - 214, 24, 190, 38),
            108 => rect(24, 180, 220, 40),
            109 => rect(258, 180, 230, 40),
            110 => rect(24, 236, 240, 40),
            111 => rect(24, 252, 220, 40),
            112 => rect(24, 300, 184, 40),
            _ => RECT::default(),
        };
    }
    if screen == Screen::Settings {
        let panel = preferences_panel(area, screen);
        return match id {
            106 => rect(panel.left + 168, area.bottom - 62, 210, 42),
            40 => rect(area.right - 186, 23, 154, 38),
            41 => rect(panel.right - 176, panel.top + 68, 154, 38),
            42 => rect(panel.right - 176, panel.top + 139, 154, 38),
            53 => rect(panel.left, panel.bottom + 12, 192, 38),
            54 => rect(panel.left + 204, panel.bottom + 12, 154, 38),
            55 => rect(panel.left + 370, panel.bottom + 12, 154, 38),
            58 => rect(panel.left + 536, panel.bottom + 12, 200, 38),
            4 => rect(panel.left, area.bottom - 62, 154, 42),
            _ => RECT::default(),
        };
    }
    if screen == Screen::Link {
        return match id {
            54 => rect(24, area.bottom - 104, 154, 38),
            55 => rect(190, area.bottom - 104, 154, 38),
            56 => rect(356, area.bottom - 104, 132, 38),
            57 => rect(500, area.bottom - 104, 154, 38),
            58 => rect(24, area.bottom - 56, 200, 38),
            59 => rect(236, area.bottom - 56, 112, 38),
            60 => rect(24, 236, 300, 38),
            14 => rect(360, area.bottom - 56, 154, 38),
            4 => rect(526, area.bottom - 56, 112, 38),
            _ => RECT::default(),
        };
    }
    if matches!(screen, Screen::SyncPreview | Screen::SyncOptions) {
        return match id {
            94 => rect(24, 200, 220, 40),
            95 => rect(24, 252, 220, 40),
            96 => rect(258, 252, 220, 40),
            98 => rect(24, 304, 220, 40),
            50 => rect(258, 304, 240, 40),
            101 => rect(24, 356, 270, 40),
            77 => rect(24, area.bottom - 58, 150, 36),
            _ => RECT::default(),
        };
    }
    if screen == Screen::Duplicates {
        return match id {
            89 => rect(24, 112, 160, 36),
            92 => rect(196, 112, 230, 36),
            4 => rect(area.right - 150, 112, 126, 36),
            85 => rect(24, area.bottom - 58, 170, 36),
            86 => rect(206, area.bottom - 58, 130, 36),
            87 => rect(348, area.bottom - 58, 130, 36),
            88 => rect(490, area.bottom - 58, 130, 36),
            _ => RECT::default(),
        };
    }
    if screen == Screen::Viewer {
        let image = layout::viewer(area, false);
        let middle = (image.top + image.bottom - 42) / 2;
        return match id {
            26 => rect(18, 11, 126, 36),
            82 => rect(18, 58, 154, 44),
            83 => rect(184, 58, 154, 44),
            6 => rect(17, middle, 40, 42),
            7 => rect(area.right - 57, middle, 40, 42),
            22 => rect(area.right - 284, 11, 40, 36),
            24 => rect(area.right - 243, 11, 64, 36),
            23 => rect(area.right - 178, 11, 40, 36),
            _ => rect(area.right - 122, 11, 104, 36),
        };
    }
    if screen.sidebar() {
        return match id {
            84 => rect(10, 171, layout::RAIL - 20, 38),
            80 => rect(area.right - 326, 108, 126, 34),
            81 => rect(area.right - 190, 108, 164, 34),
            17 => rect(10, 24, layout::RAIL - 20, 44),
            27 => rect(10, 73, layout::RAIL - 20, 44),
            46 => rect(10, 122, layout::RAIL - 20, 44),
            14 => rect(10, area.bottom - 169, layout::RAIL - 20, 44),
            4 => rect(10, area.bottom - 60, layout::RAIL - 20, 44),
            39 => rect(10, area.bottom - 120, layout::RAIL - 20, 44),
            44 => rect(area.right - 398, 22, 86, 38),
            45 => rect(area.right - 494, 22, 86, 38),
            47 => rect(area.right - 312, 22, 144, 38),
            48 => rect(area.right - 466, 22, 144, 38),
            5 => rect(area.right - 158, 22, 132, 38),
            18 if screen == Screen::Trash => rect(area.right - 158, 22, 132, 38),
            15 | 18 => rect(area.right - 302, 22, 134, 38),
            19 => rect(area.right - 158, 22, 132, 38),
            16 => rect(layout::CONTENT, 193, 135, 38),
            20 => rect(area.right - 217, area.bottom - 43, 92, 32),
            21 => rect(area.right - 118, area.bottom - 43, 92, 32),
            26 => rect(area.right - 132, 22, 106, 38),
            _ => RECT::default(),
        };
    }
    rect(24 + 166 * position as i32, 282, 160, 34)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_pin_clicks_emit_one_digit_command_per_release() {
        unsafe extern "system" fn record(
            window: HWND,
            message: u32,
            w: WPARAM,
            l: LPARAM,
        ) -> LRESULT {
            if message == WM_COMMAND {
                let commands =
                    unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *mut Vec<usize>;
                if let Some(commands) = unsafe { commands.as_mut() } {
                    commands.push(w);
                }
                return 0;
            }
            unsafe { DefWindowProcW(window, message, w, l) }
        }

        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let class = wide("SlatePinClickTest");
            let definition = WNDCLASSW {
                lpfnWndProc: Some(record),
                hInstance: instance,
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            };
            assert_ne!(RegisterClassW(&definition), 0);
            let parent = CreateWindowExW(
                0,
                class.as_ptr(),
                class.as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                400,
                400,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            );
            assert!(!parent.is_null());
            let flow = Flow::new(
                Some(UnlockKind::Pin),
                |kind, label, style, x, y, w, h, id| {
                    CreateWindowExW(
                        0,
                        wide(kind).as_ptr(),
                        wide(label).as_ptr(),
                        WS_CHILD | style,
                        x,
                        y,
                        w,
                        h,
                        parent,
                        id as HMENU,
                        instance,
                        std::ptr::null(),
                    )
                },
            );
            let mut commands = Vec::<usize>::new();
            SetWindowLongPtrW(parent, GWLP_USERDATA, (&raw mut commands) as isize);
            for (id, press) in [
                (29, WM_LBUTTONDOWN),
                (29, WM_LBUTTONDBLCLK),
                (30, WM_LBUTTONDOWN),
                (29, WM_LBUTTONDOWN),
            ] {
                let button = flow.buttons[id - 1];
                assert!(!button.is_null());
                let point = 5 | (5 << 16);
                let mut message = MSG {
                    hwnd: button,
                    message: press,
                    ..std::mem::zeroed()
                };
                flow.normalize_keypad_click(&mut message);
                SendMessageW(button, message.message, 1, point);
                SendMessageW(button, WM_LBUTTONUP, 0, point);
            }
            DestroyWindow(parent);
            UnregisterClassW(class.as_ptr(), instance);
            assert_eq!(commands, [29, 29, 30, 29]);
        }
    }

    #[test]
    fn keypad_and_viewer_controls_fit_the_window() {
        let area = layout::rect(0, 0, 810, 535);
        let card = layout::pin_card(area);
        let first = button_rect(area, Screen::Unlock, true, 29, 0);
        let zero = button_rect(area, Screen::Unlock, true, 28, 0);
        let backspace = button_rect(area, Screen::Unlock, true, 38, 0);
        let forgot = button_rect(area, Screen::Unlock, true, 8, 0);
        assert!(first.left > card.left && first.top < zero.top);
        assert!(zero.left > first.left && zero.right < backspace.left);
        assert!(backspace.right < card.right && backspace.bottom < forgot.top);
        assert!(forgot.bottom < card.bottom);
        let image = layout::viewer(area, false);
        assert!(button_rect(area, Screen::Viewer, false, 6, 0).right < image.left);
        assert!(button_rect(area, Screen::Viewer, false, 7, 0).left > image.right);
        assert!(button_rect(area, Screen::Viewer, false, 25, 0).bottom < image.top);
        let settings = button_rect(area, Screen::Trash, false, 39, 0);
        let lock = button_rect(area, Screen::Trash, false, 4, 0);
        let drive = button_rect(area, Screen::Trash, false, 14, 0);
        let trash = button_rect(area, Screen::Trash, false, 46, 0);
        assert!(trash.bottom < drive.top && drive.bottom < settings.top);
        assert!(settings.bottom < area.bottom - 72 && area.bottom - 72 < lock.top);

        for (screen, ids) in [
            (Screen::Drive, &[11, 13, 76, 71, 72, 93, 97, 99, 49, 61][..]),
            (Screen::Settings, &[41, 42][..]),
        ] {
            let panel = preferences_panel(area, screen);
            for &id in ids {
                let button = button_rect(area, screen, false, id, 0);
                assert!(button.left > panel.left && button.right < panel.right);
                assert!(button.top > panel.top && button.bottom < panel.bottom);
            }
        }
        for (screen, ids) in [
            (Screen::Photos, &[45, 44, 18, 19][..]),
            (Screen::Trash, &[48, 47, 18][..]),
        ] {
            let mut edge = layout::CONTENT;
            for &id in ids {
                let button = button_rect(area, screen, false, id, 0);
                assert!(button.left > edge && button.bottom + 36 < layout::GRID_TOP);
                edge = button.right;
            }
        }
        for (screen, ids) in [
            (Screen::SyncPreview, &[94, 95, 96, 77][..]),
            (Screen::SyncOptions, &[95, 96, 98, 101, 77][..]),
        ] {
            for &id in ids {
                let button = button_rect(area, screen, false, id, 0);
                assert!(button.right > button.left && button.bottom > button.top);
                assert!(
                    button.left >= 0 && button.right <= area.right && button.bottom <= area.bottom
                );
            }
        }
        let rotate_left = button_rect(area, Screen::Viewer, false, 82, 0);
        let rotate_right = button_rect(area, Screen::Viewer, false, 83, 0);
        assert!(
            rotate_left.right - rotate_left.left >= 150
                && rotate_left.bottom - rotate_left.top >= 44
        );
        assert!(rotate_left.right < rotate_right.left && rotate_right.bottom < image.top);
        let controls = [102, 103, 90, 69, 70, 62, 91, 105, 63];
        let rects: Vec<_> = controls
            .iter()
            .map(|id| button_rect(area, Screen::DriveManage, false, *id, 0))
            .collect();
        for (i, a) in rects.iter().enumerate() {
            assert!(
                a.left >= 0
                    && a.right <= area.right
                    && a.top >= 0
                    && a.bottom <= area.bottom
                    && a.right > a.left
            );
            for b in &rects[i + 1..] {
                assert!(
                    a.right <= b.left
                        || b.right <= a.left
                        || a.bottom <= b.top
                        || b.bottom <= a.top
                );
            }
        }
        let list = restore_list_rect(area);
        let back = button_rect(area, Screen::DriveRestore, false, 52, 0);
        let restore = button_rect(area, Screen::DriveRestore, false, 51, 0);
        assert!(back.bottom < list.top && list.bottom < restore.top);
    }
}
