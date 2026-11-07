use slate_core::{LocalVault, MAX_MEDIA, Result, VaultError, random_secret, read_bounded};
use std::{
    cell::RefCell,
    fs::{self, OpenOptions},
    io::{Cursor, Write},
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{LibraryLoader::GetModuleHandleW, RemoteDesktop::*},
    UI::{
        Controls::{Dialogs::*, EM_SETLIMITTEXT},
        WindowsAndMessaging::*,
    },
};
use zeroize::{Zeroize, Zeroizing};

static MUST_LOCK: AtomicBool = AtomicBool::new(false);
struct App {
    store: LocalVault,
    root: PathBuf,
    pass: HWND,
    recovery: HWND,
    status: HWND,
    ids: Vec<String>,
    index: usize,
    pixels: Zeroizing<Vec<u8>>,
    width: i32,
    height: i32,
    was_unlocked: bool,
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
        self.store.vault.lock();
        self.pixels.zeroize();
        self.ids.clear();
        self.was_unlocked = false;
        text(self.pass, "");
        text(self.recovery, "");
        text(self.status, "Vault locked.");
    }
    fn show(&mut self) -> Result<()> {
        self.pixels.zeroize();
        if !self.store.vault.is_unlocked() {
            return Err(VaultError::Locked);
        }
        if self.ids.is_empty() {
            text(self.status, "Vault unlocked. Import a JPEG or PNG photo.");
            return Ok(());
        }
        self.index = self.index.min(self.ids.len() - 1);
        let photo = self.store.read(&self.ids[self.index])?;
        let mut reader = image::ImageReader::new(Cursor::new(&*photo.bytes))
            .with_guessed_format()
            .map_err(|_| VaultError::InvalidFormat)?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(128 * 1024 * 1024);
        reader.limits(limits);
        let image = reader.decode().map_err(|_| VaultError::InvalidFormat)?;
        let thumbnail = image.thumbnail(820, 350).to_rgba8();
        let _decoded = Zeroizing::new(image.into_bytes());
        let image = thumbnail;
        self.width = image.width() as i32;
        self.height = image.height() as i32;
        self.pixels = Zeroizing::new(image.into_raw());
        for pixel in self.pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        text(
            self.status,
            &format!(
                "Photo {} of {} — {}",
                self.index + 1,
                self.ids.len(),
                *photo.name
            ),
        );
        Ok(())
    }
    fn command(&mut self, id: usize, window: HWND) -> Result<()> {
        match id {
            1..=3 => {
                self.lock_pixels();
                let pass = input(self.pass);
                text(self.pass, "");
                let result = (|| {
                    if id == 1 && self.store.exists() {
                        return Err(VaultError::Io);
                    }
                    let device = self.device(id != 2, id == 3)?;
                    let recovery = match id {
                        1 => Some(self.store.create(pass.as_bytes(), &device)?),
                        2 => {
                            self.store.unlock(pass.as_bytes(), &device)?;
                            None
                        }
                        _ => {
                            let key = input(self.recovery);
                            Some(
                                self.store
                                    .recover(key.as_bytes(), pass.as_bytes(), &device)?,
                            )
                        }
                    };
                    self.was_unlocked = true;
                    text(self.recovery, "");
                    self.ids = self.store.list().unwrap_or_default();
                    text(
                        self.status,
                        "Vault unlocked. Use Next to view, or import a JPEG/PNG photo.",
                    );
                    if let Some(key) = recovery {
                        text(self.recovery, &key);
                        text(
                            self.status,
                            "Save the recovery key below somewhere safe, separate from this PC. It disappears when locked.",
                        );
                    }
                    Ok(())
                })();
                result?;
            }
            4 => self.lock(),
            5 => {
                if !self.store.vault.is_unlocked() {
                    return Err(VaultError::Locked);
                }
                let mut path = Zeroizing::new(vec![0u16; 32768]);
                let filter = wide("Photos (*.jpg;*.jpeg;*.png)\0*.jpg;*.jpeg;*.png\0\0");
                let mut dialog: OPENFILENAMEW = unsafe { std::mem::zeroed() };
                dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
                dialog.hwndOwner = window;
                dialog.lpstrFilter = filter.as_ptr();
                dialog.lpstrFile = path.as_mut_ptr();
                dialog.nMaxFile = path.len() as u32;
                dialog.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
                let selected = unsafe { GetOpenFileNameW(&mut dialog) };
                if MUST_LOCK.swap(false, Ordering::SeqCst) {
                    self.lock();
                    return Err(VaultError::Locked);
                }
                if selected == 0 {
                    return Ok(());
                }
                let end = path
                    .iter()
                    .position(|c| *c == 0)
                    .ok_or(VaultError::InvalidFormat)?;
                let path = PathBuf::from(String::from_utf16_lossy(&path[..end]));
                let bytes = Zeroizing::new(read_bounded(&path, MAX_MEDIA)?);
                // Reject unsupported or huge decoded images before persisting them.
                let reader = image::ImageReader::new(Cursor::new(&*bytes))
                    .with_guessed_format()
                    .map_err(|_| VaultError::InvalidFormat)?;
                let (w, h) = reader
                    .into_dimensions()
                    .map_err(|_| VaultError::InvalidFormat)?;
                if w > 8192 || h > 8192 || w as u64 * h as u64 > 32_000_000 {
                    return Err(VaultError::TooLarge);
                }
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or(VaultError::InvalidFormat)?;
                let imported = self.store.import(name, &bytes)?;
                self.ids = self.store.list()?;
                self.index = self.ids.iter().position(|s| s == &imported).unwrap_or(0);
                self.show()?;
            }
            6 => {
                self.index = self.index.saturating_sub(1);
                self.show()?;
            }
            7 => {
                if self.index + 1 < self.ids.len() {
                    self.index += 1;
                }
                self.show()?;
            }
            _ => {}
        }
        Ok(())
    }
    fn lock_pixels(&mut self) {
        self.store.vault.lock();
        self.pixels.zeroize();
        self.ids.clear();
        self.was_unlocked = false;
    }
}
fn dpapi_unprotect(blob: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    super::dpapi::unprotect(blob)
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_ACTIVATEAPP && w == 0 || message == WM_WTSSESSION_CHANGE {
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
                WM_COMMAND => {
                    if let Err(error) = app.command(w & 0xffff, window) {
                        app.lock();
                        text(app.status, &error.to_string());
                    }
                    unsafe {
                        InvalidateRect(window, std::ptr::null(), 1);
                    }
                    return 0;
                }
                WM_TIMER => {
                    if app.was_unlocked && !app.store.vault.is_unlocked() {
                        app.lock();
                        unsafe {
                            InvalidateRect(window, std::ptr::null(), 1);
                        }
                    }
                    return 0;
                }
                WM_PAINT => {
                    let mut paint: PAINTSTRUCT = unsafe { std::mem::zeroed() };
                    let dc = unsafe { BeginPaint(window, &mut paint) };
                    if !app.pixels.is_empty() {
                        let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
                        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                        info.bmiHeader.biWidth = app.width;
                        info.bmiHeader.biHeight = -app.height;
                        info.bmiHeader.biPlanes = 1;
                        info.bmiHeader.biBitCount = 32;
                        info.bmiHeader.biCompression = BI_RGB;
                        unsafe {
                            StretchDIBits(
                                dc,
                                24,
                                300,
                                app.width,
                                app.height,
                                0,
                                0,
                                app.width,
                                app.height,
                                app.pixels.as_ptr().cast(),
                                &info,
                                DIB_RGB_COLORS,
                                SRCCOPY,
                            );
                        }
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
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_WINDOW + 1) as HBRUSH,
            ..std::mem::zeroed()
        };
        if RegisterClassW(&definition) == 0 {
            return;
        }
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            wide("Slate — Private photos").as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            900,
            720,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if window.is_null() {
            return;
        }
        // This debug-only mode uses a fresh synthetic temp vault for UI checks.
        // Release builds always keep screen-capture protection enabled.
        let smoke = cfg!(debug_assertions) && std::env::args().any(|a| a == "--smoke-test");
        if !smoke {
            SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE);
        }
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
        control(
            "STATIC",
            "Slate | Encrypted photos on this device",
            0,
            24,
            20,
            820,
            24,
            0,
        );
        control(
            "STATIC",
            "Passphrase (12+ characters). For recovery, enter a new passphrase.",
            0,
            24,
            55,
            820,
            24,
            0,
        );
        let pass = control(
            "EDIT",
            "",
            WS_BORDER | WS_TABSTOP | (ES_PASSWORD as u32) | (ES_AUTOHSCROLL as u32),
            24,
            80,
            820,
            28,
            100,
        );
        SendMessageW(pass, EM_SETLIMITTEXT, 1024, 0);
        for (i, label) in [
            "Create vault",
            "Unlock",
            "Recover",
            "Lock",
            "Import photo",
            "Previous",
            "Next",
        ]
        .iter()
        .enumerate()
        {
            control(
                "BUTTON",
                label,
                WS_TABSTOP,
                24 + i as i32 * 118,
                124,
                110,
                32,
                i + 1,
            );
        }
        let status = control(
            "STATIC",
            "Vault locked. Cloud upload and sync are disabled.",
            0,
            24,
            170,
            820,
            40,
            0,
        );
        control(
            "STATIC",
            "Recovery key (64 hex characters). Keep it separately; never share it.",
            0,
            24,
            216,
            820,
            24,
            0,
        );
        let recovery = control(
            "EDIT",
            "",
            WS_BORDER | WS_TABSTOP | (ES_AUTOHSCROLL as u32),
            24,
            244,
            820,
            28,
            101,
        );
        SendMessageW(recovery, EM_SETLIMITTEXT, 64, 0);
        let Some(local) = std::env::var_os("LOCALAPPDATA") else {
            DestroyWindow(window);
            return;
        };
        let root = if smoke {
            SetWindowTextW(window, wide("Slate — Synthetic UI test").as_ptr());
            std::env::temp_dir().join(format!("slate-ui-smoke-{}", std::process::id()))
        } else {
            // Keep the existing on-disk vault location across the rename.
            PathBuf::from(local).join("EtherealProject3D").join("Valt")
        };
        let app = Box::new(RefCell::new(App {
            store: LocalVault::new(&root),
            root,
            pass,
            recovery,
            status,
            ids: Vec::new(),
            index: 0,
            pixels: Zeroizing::new(Vec::new()),
            width: 0,
            height: 0,
            was_unlocked: false,
        }));
        let pointer = Box::into_raw(app);
        SetWindowLongPtrW(window, GWLP_USERDATA, pointer as isize);
        WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION);
        SetTimer(window, 1, 1000, None);
        ShowWindow(window, SW_SHOW);
        UpdateWindow(window);
        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(window, &message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        drop(Box::from_raw(pointer));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
