use std::collections::{BTreeSet, VecDeque};

use slate_core::AlbumCatalog;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetFocus, ReleaseCapture, SetCapture, SetFocus, VK_ADD, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_F11,
    VK_LEFT, VK_OEM_MINUS, VK_OEM_PLUS, VK_RETURN, VK_RIGHT, VK_SPACE, VK_SUBTRACT, VK_UP,
};

use super::*;

const PAGE: usize = 12;
const ALBUM_PAGE: usize = 6;
const MAX_BATCH: usize = 128;

#[derive(Clone, Copy, Default)]
enum Album {
    #[default]
    All,
    Main,
    Custom(usize),
}

impl Album {
    fn slot(self) -> Option<usize> {
        match self {
            Self::Custom(index) => Some(index),
            _ => None,
        }
    }

    fn contains(self, membership: Option<usize>) -> bool {
        matches!(self, Self::All) || self.slot() == membership
    }

    fn name(self, catalog: &AlbumCatalog) -> &str {
        match self {
            Self::All => "All Photos",
            Self::Main => "Main Album",
            Self::Custom(index) => &catalog.names()[index],
        }
    }
}

struct Picture {
    name: Zeroizing<String>,
    pixels: Zeroizing<Vec<u8>>,
    width: i32,
    height: i32,
}

impl Picture {
    fn load(store: &mut LocalVault, id: &str, limit: u32) -> Result<Self> {
        let photo = store.read(id)?;
        let image = decode(&photo.bytes)?;
        let scaled = image.thumbnail(limit, limit).to_rgba8();
        let _decoded = Zeroizing::new(image.into_bytes());
        let (width, height) = (scaled.width() as i32, scaled.height() as i32);
        let mut pixels = Zeroizing::new(scaled.into_raw());
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Ok(Self {
            name: photo.name,
            pixels,
            width,
            height,
        })
    }

    fn load_trashed(store: &mut LocalVault, id: &str, limit: u32) -> Result<Self> {
        let photo = store.read_trashed(id)?;
        let image = decode(&photo.bytes)?;
        let scaled = image.thumbnail(limit, limit).to_rgba8();
        let _decoded = Zeroizing::new(image.into_bytes());
        let (width, height) = (scaled.width() as i32, scaled.height() as i32);
        let mut pixels = Zeroizing::new(scaled.into_raw());
        for pixel in pixels.as_chunks_mut::<4>().0 { pixel.swap(0, 2); }
        Ok(Self { name: photo.name, pixels, width, height })
    }

    fn draw_size(&self, area: RECT, zoom: f64) -> (i32, i32) {
        let width = area.right - area.left;
        let height = area.bottom - area.top;
        let fit = (f64::from(width) / f64::from(self.width))
            .min(f64::from(height) / f64::from(self.height));
        (
            (f64::from(self.width) * fit * zoom).round().max(1.0) as i32,
            (f64::from(self.height) * fit * zoom).round().max(1.0) as i32,
        )
    }

    fn paint(&self, dc: HDC, area: RECT, zoom: f64, pan: (i32, i32)) {
        let width = area.right - area.left;
        let height = area.bottom - area.top;
        let (w, h) = self.draw_size(area, zoom);
        let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = self.width;
        info.bmiHeader.biHeight = -self.height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        unsafe {
            let saved = SaveDC(dc);
            if saved == 0 {
                return;
            }
            IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
            SetStretchBltMode(dc, HALFTONE);
            StretchDIBits(
                dc,
                area.left + (width - w) / 2 + pan.0,
                area.top + (height - h) / 2 + pan.1,
                w,
                h,
                0,
                0,
                self.width,
                self.height,
                self.pixels.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            RestoreDC(dc, saved);
        }
    }

    fn cover(&self, dc: HDC, area: RECT) {
        let (width, height) = self.draw_size(area, 1.0);
        let zoom = (f64::from(area.right - area.left) / f64::from(width))
            .max(f64::from(area.bottom - area.top) / f64::from(height));
        self.paint(dc, area, zoom, (0, 0));
    }
}

fn decode(bytes: &[u8]) -> Result<image::DynamicImage> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| VaultError::InvalidFormat)?;
    let Some(format @ (image::ImageFormat::Jpeg | image::ImageFormat::Png)) = reader.format()
    else {
        return Err(VaultError::InvalidFormat);
    };
    let (width, height) = image::ImageReader::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .map_err(|_| VaultError::InvalidFormat)?;
    if width > 8192 || height > 8192 || u64::from(width) * u64::from(height) > 32_000_000 {
        return Err(VaultError::TooLarge);
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().map_err(|_| VaultError::InvalidFormat)
}

struct Import {
    paths: VecDeque<PathBuf>,
    target: Option<usize>,
    added: Vec<String>,
    failed: usize,
    total: usize,
}

struct Viewer {
    index: usize,
    picture: Picture,
    zoom: f64,
    pan: (i32, i32),
    drag: Option<(i32, i32)>,
}

impl Viewer {
    fn clamp_pan(&mut self, area: RECT) {
        let (width, height) = self.picture.draw_size(area, self.zoom);
        let x = (width - (area.right - area.left)).max(0) / 2;
        let y = (height - (area.bottom - area.top)).max(0) / 2;
        self.pan.0 = self.pan.0.clamp(-x, x);
        self.pan.1 = self.pan.1.clamp(-y, y);
    }
}

struct WindowState {
    style: isize,
    placement: WINDOWPLACEMENT,
}

#[derive(Default)]
pub(super) struct Gallery {
    catalog: AlbumCatalog,
    all: Vec<String>,
    ids: Vec<String>,
    album: Album,
    page: usize,
    album_page: usize,
    tiles: Vec<Option<Picture>>,
    selection: BTreeSet<String>,
    selecting: bool,
    focused_tile: Option<usize>,
    import: Option<Import>,
    viewer: Option<Viewer>,
    fullscreen: Option<WindowState>,
}

impl Gallery {
    fn page_size(screen: Screen) -> usize {
        if matches!(screen, Screen::Photos | Screen::Trash) {
            PAGE
        } else {
            ALBUM_PAGE
        }
    }

    fn tile(area: RECT, slot: usize, screen: Screen) -> RECT {
        if screen == Screen::Photos {
            layout::tile(area, slot, 4, 3)
        } else {
            layout::tile(area, slot, 3, 2)
        }
    }

    pub(super) fn all_photos_active(&self, screen: Screen) -> bool {
        screen == Screen::Photos && matches!(self.album, Album::All)
    }

    pub(super) fn zoom_label(&self) -> String {
        match &self.viewer {
            Some(viewer) if viewer.zoom > 1.0 => format!("{:.0}%", viewer.zoom * 100.0),
            _ => "Fit".into(),
        }
    }
    pub(super) fn busy(&self) -> bool {
        self.import.is_some()
    }

    pub(super) fn selecting(&self) -> bool {
        self.selecting
    }

    pub(super) fn has_selection(&self) -> bool {
        !self.selection.is_empty()
    }

    pub(super) fn has_photos(&self) -> bool {
        !self.ids.is_empty()
    }

    pub(super) fn album_name(&self) -> &str {
        self.album.name(&self.catalog)
    }

    pub(super) fn clear_tile_focus(&mut self) {
        self.focused_tile = None;
    }

    pub(super) fn tile_has_focus(&self) -> bool {
        self.focused_tile.is_some()
    }

    fn grid_size(&self, screen: Screen) -> (usize, usize) {
        match screen {
            Screen::Albums | Screen::MovePhotos => (self.album_page, self.album_count()),
            Screen::Photos | Screen::Trash => (self.page, self.ids.len()),
            _ => (0, 0),
        }
    }

    pub(super) fn pages(&self, screen: Screen) -> (usize, usize) {
        let (page, count) = self.grid_size(screen);
        (page, count.div_ceil(Self::page_size(screen)))
    }

    pub(super) fn viewer_action_enabled(&self, id: usize) -> bool {
        self.viewer.as_ref().is_none_or(|viewer| match id {
            6 => viewer.index > 0,
            7 => viewer.index + 1 < self.ids.len(),
            22 | 24 => viewer.zoom > 1.0,
            23 => viewer.zoom < 4.0,
            _ => true,
        })
    }

    pub(super) fn fullscreen(&self) -> bool {
        self.fullscreen.is_some()
    }

    fn album_count(&self) -> usize {
        self.catalog.names().len() + 1
    }

    fn album_tile(index: usize) -> Album {
        if index == 0 {
            Album::Main
        } else {
            Album::Custom(index - 1)
        }
    }

    pub(super) fn leave_fullscreen(&mut self, window: HWND) {
        if let Some(state) = self.fullscreen.take() {
            unsafe {
                SetWindowLongPtrW(window, GWL_STYLE, state.style);
                SetWindowPlacement(window, &state.placement);
                SetWindowPos(
                    window,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
    }
}

impl App {
    pub(super) fn open_library(&mut self, message: &str) -> Result<()> {
        self.reload_albums()?;
        self.gallery.album_page = 0;
        self.load_album_covers();
        self.page(Screen::Albums, message);
        Ok(())
    }

    fn reload_albums(&mut self) -> Result<()> {
        let _expired = self.store.purge_expired_trash()?;
        self.gallery.catalog = self.store.albums()?;
        self.gallery.all = self.store.list()?;
        self.gallery.all.sort_by_cached_key(|id| {
            std::cmp::Reverse(
                fs::metadata(self.root.join(format!("{id}.vobj")))
                    .and_then(|entry| entry.created())
                    .ok(),
            )
        });
        Ok(())
    }

    fn open_album(&mut self, album: Album) {
        self.gallery.album = album;
        self.gallery.page = 0;
        self.gallery.selecting = false;
        self.gallery.selection.clear();
        self.refresh_photos();
        self.page(Screen::Photos, "");
        self.photo_status();
    }

    fn refresh_photos(&mut self) {
        self.gallery.ids = self
            .gallery
            .all
            .iter()
            .filter(|id| {
                self.gallery
                    .album
                    .contains(self.gallery.catalog.album_for(id))
            })
            .cloned()
            .collect();
        self.gallery.page = self
            .gallery
            .page
            .min(self.gallery.ids.len().saturating_sub(1) / PAGE);
        self.load_tiles();
    }

    fn load_tiles(&mut self) {
        self.gallery.tiles.clear();
        for id in self
            .gallery
            .ids
            .iter()
            .skip(self.gallery.page * PAGE)
            .take(PAGE)
        {
            self.gallery
                .tiles
                .push(if self.flow.screen == Screen::Trash { Picture::load_trashed(&mut self.store, id, 320).ok() } else { Picture::load(&mut self.store, id, 320).ok() });
        }
    }

    fn load_album_covers(&mut self) {
        self.gallery.tiles.clear();
        for index in
            (self.gallery.album_page * ALBUM_PAGE..self.gallery.album_count()).take(ALBUM_PAGE)
        {
            let album = Gallery::album_tile(index);
            let cover = self
                .gallery
                .all
                .iter()
                .find(|id| album.contains(self.gallery.catalog.album_for(id)))
                .and_then(|id| Picture::load(&mut self.store, id, 320).ok());
            self.gallery.tiles.push(cover);
        }
    }

    fn open_trash(&mut self) -> Result<()> {
        let _expired = self.store.purge_expired_trash()?;
        self.gallery.ids = self.store.recently_deleted()?;
        self.gallery.page = 0;
        self.gallery.selecting = true;
        self.gallery.selection.clear();
        self.page(Screen::Trash, "Select photos to restore or delete permanently.");
        self.load_tiles();
        self.render();
        Ok(())
    }

    fn trash_selected(&mut self) -> Result<()> {
        if !confirm(self.window, "Move selected photos to Recently Deleted?") { return Ok(()); }
        let ids: Vec<_> = self.gallery.selection.iter().cloned().collect();
        for id in &ids { self.store.trash_photo(id)?; }
        self.reload_albums()?;
        self.open_album(self.gallery.album);
        text(self.status, &format!("{} photos moved to Recently Deleted. Cloud backups unchanged.", ids.len()));
        Ok(())
    }

    fn restore_selected(&mut self) -> Result<()> {
        let ids: Vec<_> = self.gallery.selection.iter().cloned().collect();
        for id in &ids { self.store.restore_trashed_photo(id)?; }
        self.open_trash()?;
        text(self.status, &format!("{} photos restored to their original albums.", ids.len()));
        Ok(())
    }

    fn delete_selected_forever(&mut self) -> Result<()> {
        if !confirm(self.window, "PERMANENTLY delete selected photos? This cannot be undone. Cloud backups are unchanged.") { return Ok(()); }
        let ids: Vec<_> = self.gallery.selection.iter().cloned().collect();
        for id in &ids { self.store.permanently_delete_trashed(id)?; }
        self.open_trash()?;
        text(self.status, &format!("{} local encrypted photos permanently deleted.", ids.len()));
        Ok(())
    }

    fn export_selected(&mut self) -> Result<()> {
        let ids: Vec<_> = self.gallery.selection.iter().cloned().collect();
        let mut exported = 0;
        for id in ids {
            let photo = self.store.read(&id)?;
            let Some(destination) = export_path(self.window, &photo.name) else { break; };
            if destination.exists() {
                text(self.status, "Export cancelled: destination already exists.");
                return Ok(());
            }
            self.store.export_photo(&id, &destination)?;
            exported += 1;
        }
        self.render();
        text(self.status, &format!("{exported} original photos exported unencrypted. Protect the exported files."));
        Ok(())
    }

    fn photo_status(&self) {
        let gallery = &self.gallery;
        let count = gallery.ids.len();
        let message = if gallery.selecting {
            format!(
                "{} selected  ·  Use Move, Export, Delete, or Restore.",
                gallery.selection.len()
            )
        } else if count == 0 {
            String::new()
        } else if count <= PAGE {
            format!(
                "{count} {}  ·  Open any thumbnail to view it.",
                if count == 1 { "photo" } else { "photos" }
            )
        } else {
            format!(
                "{count} photos  ·  Page {} of {}",
                gallery.page + 1,
                count.div_ceil(PAGE)
            )
        };
        text(self.status, &message);
    }

    pub(super) fn gallery_command(&mut self, id: usize) -> Result<()> {
        use Screen::*;
        if self.gallery.busy() {
            return Ok(());
        }
        match (id, self.flow.screen) {
            (5, Albums | Photos) => self.begin_import()?,
            (6 | 7, Viewer) => self.step_photo(if id == 6 { -1 } else { 1 })?,
            (15, Albums) => self.page(NewAlbum, "Give your new album a name."),
            (16, NewAlbum) => {
                let name = input(self.flow.album_name);
                self.gallery.catalog = self.store.add_album(&name)?;
                text(self.flow.album_name, "");
                self.open_album(Album::Custom(self.gallery.catalog.names().len() - 1));
            }
            (17, NewAlbum | Photos | Trash | MovePhotos) => {
                text(self.flow.album_name, "");
                self.gallery.tiles.clear();
                self.gallery.selection.clear();
                self.open_library("Choose an album to see its photos.")?;
            }
            (27, Albums | Photos | Trash | NewAlbum | MovePhotos) => {
                text(self.flow.album_name, "");
                self.open_album(Album::All);
            }
            (18, Photos | Trash) => {
                self.gallery.selecting = !self.gallery.selecting;
                self.gallery.selection.clear();
                self.render();
                self.photo_status();
            }
            (19, Photos) if self.gallery.has_selection() => {
                self.gallery.album_page = 0;
                self.gallery.tiles.clear();
                self.page(MovePhotos, "Choose the album for your selected photos.");
            }
            (20 | 21, Albums | Photos | Trash | MovePhotos) => self.step_page(id == 21),
            (46, Albums | Photos | Trash) => self.open_trash()?,
            (44, Photos) if self.gallery.has_selection() => self.export_selected()?,
            (45, Photos) if self.gallery.has_selection() => self.trash_selected()?,
            (47, Trash) if self.gallery.has_selection() => self.restore_selected()?,
            (48, Trash) if self.gallery.has_selection() => self.delete_selected_forever()?,
            (22..=24, Viewer) => self.zoom_photo(id),
            (25, Viewer) => self.toggle_fullscreen(),
            (26, Viewer | MovePhotos) => self.back_to_photos(),
            _ => {}
        }
        Ok(())
    }

    fn step_page(&mut self, next: bool) {
        let photo_grid = matches!(self.flow.screen, Screen::Photos | Screen::Trash);
        let (page, count) = if photo_grid {
            (&mut self.gallery.page, self.gallery.ids.len())
        } else {
            let count = self.gallery.album_count();
            (&mut self.gallery.album_page, count)
        };
        let page_size = Gallery::page_size(self.flow.screen);
        let updated = if next {
            (*page + 1).min(count.saturating_sub(1) / page_size)
        } else {
            page.saturating_sub(1)
        };
        if *page != updated {
            *page = updated;
            self.gallery.clear_tile_focus();
            if photo_grid {
                self.load_tiles();
                self.photo_status();
            } else {
                if self.flow.screen == Screen::Albums {
                    self.load_album_covers();
                }
                text(
                    self.status,
                    &format!(
                        "{}  |  Page {} of {}",
                        if self.flow.screen == Screen::Albums {
                            "Choose an album"
                        } else {
                            "Choose a destination album"
                        },
                        updated + 1,
                        count.div_ceil(page_size)
                    ),
                );
            }
            self.render();
        }
    }

    pub(super) fn click_tile(&mut self, x: i32, y: i32) -> Result<()> {
        if self.gallery.busy()
            || !matches!(
                self.flow.screen,
                Screen::Albums | Screen::Photos | Screen::Trash | Screen::MovePhotos
            )
        {
            return Ok(());
        }
        let area = layout::bounds(self.window);
        let Some(slot) = (0..Gallery::page_size(self.flow.screen)).find(|slot| {
            let tile = Gallery::tile(area, *slot, self.flow.screen);
            x >= tile.left && x < tile.right && y >= tile.top && y < tile.bottom
        }) else {
            return Ok(());
        };
        self.activate_tile(slot)
    }

    pub(super) fn photo_context_menu(&mut self, x: i32, y: i32) -> Result<()> {
        if self.gallery.busy() || !matches!(self.flow.screen, Screen::Photos | Screen::Trash) { return Ok(()); }
        let area = layout::bounds(self.window);
        let Some(slot) = (0..PAGE).find(|slot| {
            let tile = Gallery::tile(area, *slot, self.flow.screen);
            x >= tile.left && x < tile.right && y >= tile.top && y < tile.bottom
        }) else { return Ok(()); };
        let index = self.gallery.page * PAGE + slot;
        let Some(id) = self.gallery.ids.get(index).cloned() else { return Ok(()); };
        if !self.gallery.selection.contains(&id) {
            self.gallery.selection.clear();
            self.gallery.selection.insert(id);
        }
        self.gallery.selecting = true;
        self.gallery.focused_tile = Some(slot);
        self.render();
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() { return Ok(()); }
            let is_trash = self.flow.screen == Screen::Trash;
            if is_trash {
                AppendMenuW(menu, MF_STRING, 47, wide("Restore").as_ptr());
                AppendMenuW(menu, MF_STRING, 48, wide("Delete permanently...").as_ptr());
            } else {
                AppendMenuW(menu, MF_STRING, 44, wide("Export original...").as_ptr());
                AppendMenuW(menu, MF_STRING, 45, wide("Move to Recently Deleted...").as_ptr());
            }
            let mut point = POINT { x, y };
            ClientToScreen(self.window, &mut point);
            let choice = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, point.x, point.y, 0, self.window, std::ptr::null()) as usize;
            DestroyMenu(menu);
            match choice {
                44 => self.export_selected()?,
                45 => self.trash_selected()?,
                47 => self.restore_selected()?,
                48 => self.delete_selected_forever()?,
                _ => {}
            }
        }
        Ok(())
    }

    fn activate_tile(&mut self, slot: usize) -> Result<()> {
        if !matches!(self.flow.screen, Screen::Photos | Screen::Trash) {
            let index = self.gallery.album_page * ALBUM_PAGE + slot;
            if index >= self.gallery.album_count() {
                return Ok(());
            }
            let album = Gallery::album_tile(index);
            if self.flow.screen == Screen::MovePhotos {
                let objects: Vec<_> = self.gallery.selection.iter().cloned().collect();
                self.gallery.catalog = self.store.move_to_album(&objects, album.slot())?;
                self.open_album(album);
                text(
                    self.status,
                    &format!(
                        "{} photos moved to {}.",
                        objects.len(),
                        album.name(&self.gallery.catalog)
                    ),
                );
            } else {
                self.open_album(album);
            }
        } else {
            let index = self.gallery.page * PAGE + slot;
            let Some(id) = self.gallery.ids.get(index) else {
                return Ok(());
            };
            if self.gallery.selecting {
                if !self.gallery.selection.remove(id) {
                    self.gallery.selection.insert(id.clone());
                }
                self.render();
                self.photo_status();
            } else if self.flow.screen == Screen::Photos {
                self.view_photo(index)?;
            } else {
                self.gallery.selecting = true;
                self.gallery.selection.insert(id.clone());
                self.render();
                self.photo_status();
            }
        }
        Ok(())
    }

    fn begin_import(&mut self) -> Result<()> {
        let paths = pick_files(
            self.window,
            "Photos (*.jpg;*.jpeg;*.png)\0*.jpg;*.jpeg;*.png\0\0",
            true,
        )?;
        if MUST_LOCK.swap(false, Ordering::SeqCst) {
            self.lock();
            return Ok(());
        }
        if paths.is_empty() {
            return Ok(());
        }
        if paths.len() > MAX_BATCH {
            text(self.status, "Select up to 128 photos per import.");
            return Ok(());
        }
        if self.gallery.all.len() + paths.len() > 10_000 {
            text(
                self.status,
                "This import would exceed the vault's 10,000-photo limit.",
            );
            return Ok(());
        }
        if self.flow.screen == Screen::Albums {
            self.open_album(Album::Main);
        }
        let total = paths.len();
        self.gallery.import = Some(Import {
            paths: paths.into(),
            target: self.gallery.album.slot(),
            added: Vec::new(),
            failed: 0,
            total,
        });
        self.render();
        text(self.status, &format!("Importing {total} photos…"));
        Ok(())
    }

    pub(super) fn tick_import(&mut self) -> Result<bool> {
        let Some(import) = &mut self.gallery.import else {
            return Ok(false);
        };
        if let Some(path) = import.paths.pop_front() {
            let result = (|| {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or(VaultError::InvalidFormat)?;
                let bytes = Zeroizing::new(read_bounded(&path, MAX_MEDIA)?);
                let _decoded = Zeroizing::new(decode(&bytes)?.into_bytes());
                self.store.import(name, &bytes)
            })();
            match result {
                Ok(id) => import.added.push(id),
                Err(VaultError::Locked) => return Err(VaultError::Locked),
                Err(_) => import.failed += 1,
            }
            text(
                self.status,
                &format!(
                    "Importing photos  |  {} of {}",
                    import.total - import.paths.len(),
                    import.total
                ),
            );
            return Ok(true);
        }
        let import = self.gallery.import.take().unwrap();
        let assigned = match import.target {
            Some(target) if !import.added.is_empty() => self
                .store
                .move_to_album(&import.added, Some(target))
                .is_ok(),
            _ => true,
        };
        self.reload_albums()?;
        let album = if assigned {
            self.gallery.album
        } else {
            Album::Main
        };
        self.open_album(album);
        let note = if assigned {
            ""
        } else {
            " Photos were saved in Main Album because the album update failed."
        };
        text(
            self.status,
            &format!(
                "Imported {} photos. {} skipped (unsupported, unreadable, or too large).{note}",
                import.added.len(),
                import.failed
            ),
        );
        Ok(true)
    }

    pub(super) fn cancel_import(&mut self) -> Option<String> {
        self.gallery.import.take().map(|import| {
            format!(
                "Import stopped when Slate locked. {} saved photos are in Main Album.",
                import.added.len()
            )
        })
    }

    fn view_photo(&mut self, index: usize) -> Result<()> {
        let picture = Picture::load(&mut self.store, &self.gallery.ids[index], 4096)?;
        self.gallery.tiles.clear();
        self.gallery.viewer = Some(Viewer {
            index,
            picture,
            zoom: 1.0,
            pan: (0, 0),
            drag: None,
        });
        self.page(Screen::Viewer, "");
        self.viewer_status();
        Ok(())
    }

    fn step_photo(&mut self, offset: isize) -> Result<()> {
        if let Some(viewer) = &self.gallery.viewer {
            let next = viewer
                .index
                .saturating_add_signed(offset)
                .min(self.gallery.ids.len() - 1);
            if viewer.index != next {
                self.view_photo(next)?;
            }
        }
        Ok(())
    }

    fn back_to_photos(&mut self) {
        self.gallery.leave_fullscreen(self.window);
        if let Some(viewer) = self.gallery.viewer.take() {
            self.gallery.page = viewer.index / PAGE;
        }
        self.load_tiles();
        self.page(Screen::Photos, "");
        self.photo_status();
    }

    fn zoom_photo(&mut self, id: usize) {
        let area = viewer_area(self.window, self.gallery.fullscreen());
        if let Some(viewer) = &mut self.gallery.viewer {
            viewer.zoom = match id {
                22 => (viewer.zoom / 1.25).max(1.0),
                23 => (viewer.zoom * 1.25).min(4.0),
                _ => 1.0,
            };
            viewer.clamp_pan(area);
            self.viewer_status();
        }
        self.render();
    }

    fn viewer_status(&self) {
        if let Some(viewer) = &self.gallery.viewer {
            let message = format!("{} of {}", viewer.index + 1, self.gallery.ids.len());
            text(self.status, &message);
        }
    }

    fn toggle_fullscreen(&mut self) {
        self.end_drag();
        let window = self.window;
        if self.gallery.fullscreen() {
            self.gallery.leave_fullscreen(window);
        } else {
            unsafe {
                let mut placement = WINDOWPLACEMENT {
                    length: size_of::<WINDOWPLACEMENT>() as u32,
                    ..std::mem::zeroed()
                };
                let mut monitor = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..std::mem::zeroed()
                };
                if GetWindowPlacement(window, &mut placement) == 0
                    || GetMonitorInfoW(
                        MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST),
                        &mut monitor,
                    ) == 0
                {
                    return;
                }
                let style = GetWindowLongPtrW(window, GWL_STYLE);
                self.gallery.fullscreen = Some(WindowState { style, placement });
                SetWindowLongPtrW(
                    window,
                    GWL_STYLE,
                    (style & !(WS_OVERLAPPEDWINDOW as isize)) | WS_POPUP as isize,
                );
                let r = monitor.rcMonitor;
                SetWindowPos(
                    window,
                    std::ptr::null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
        let area = viewer_area(window, self.gallery.fullscreen());
        if let Some(viewer) = &mut self.gallery.viewer {
            viewer.clamp_pan(area);
        }
        self.render();
    }

    pub(super) fn resize_viewer(&mut self) {
        let area = viewer_area(self.window, self.gallery.fullscreen());
        if let Some(viewer) = &mut self.gallery.viewer {
            viewer.clamp_pan(area);
        }
    }

    pub(super) fn navigation_key(&mut self, key: u16) -> Result<bool> {
        if self.flow.screen != Screen::Viewer {
            return self.grid_key(key);
        }
        match key {
            VK_LEFT => self.step_photo(-1)?,
            VK_RIGHT => self.step_photo(1)?,
            VK_F11 => self.toggle_fullscreen(),
            VK_ESCAPE if self.gallery.fullscreen() => self.toggle_fullscreen(),
            VK_ESCAPE => self.back_to_photos(),
            VK_ADD | VK_OEM_PLUS => self.zoom_photo(23),
            VK_SUBTRACT | VK_OEM_MINUS => self.zoom_photo(22),
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn grid_key(&mut self, key: u16) -> Result<bool> {
        let screen = self.flow.screen;
        if key == VK_DELETE && matches!(screen, Screen::Photos | Screen::Trash) {
            if self.gallery.selection.is_empty() {
                if let Some(slot) = self.gallery.focused_tile {
                    if let Some(id) = self.gallery.ids.get(self.gallery.page * PAGE + slot) {
                        self.gallery.selection.insert(id.clone());
                    }
                }
            }
            if !self.gallery.selection.is_empty() {
                if screen == Screen::Trash { self.delete_selected_forever()?; }
                else { self.trash_selected()?; }
            }
            return Ok(true);
        }
        if self.gallery.busy()
            || !matches!(screen, Screen::Albums | Screen::Photos | Screen::Trash | Screen::MovePhotos)
        {
            return Ok(false);
        }
        if key == VK_ESCAPE {
            match screen {
                Screen::MovePhotos => self.back_to_photos(),
                Screen::Photos | Screen::Trash if self.gallery.selecting => self.gallery_command(18)?,
                Screen::Photos | Screen::Trash => self.gallery_command(17)?,
                _ => return Ok(false),
            }
            return Ok(true);
        }
        let (page, total) = self.gallery.grid_size(screen);
        let page_size = Gallery::page_size(screen);
        let columns = if matches!(screen, Screen::Photos | Screen::Trash) { 4 } else { 3 };
        let count = total.saturating_sub(page * page_size).min(page_size);
        if count == 0 {
            return Ok(false);
        }
        let offset = match key {
            VK_LEFT => -1,
            VK_RIGHT => 1,
            VK_UP => -columns,
            VK_DOWN => columns,
            VK_RETURN | VK_SPACE if unsafe { GetFocus() } == self.window => {
                if let Some(slot) = self.gallery.focused_tile {
                    self.activate_tile(slot)?;
                    return Ok(true);
                }
                return Ok(false);
            }
            _ => return Ok(false),
        };
        let current = self
            .gallery
            .focused_tile
            .filter(|_| unsafe { GetFocus() } == self.window);
        self.gallery.focused_tile =
            Some(current.map_or(0, |slot| slot.saturating_add_signed(offset).min(count - 1)));
        unsafe {
            SetFocus(self.window);
        }
        Ok(true)
    }

    pub(super) fn wheel(&mut self, delta: i16) -> bool {
        if self.flow.screen == Screen::Viewer && delta != 0 {
            self.zoom_photo(if delta > 0 { 23 } else { 22 });
            true
        } else {
            false
        }
    }

    pub(super) fn begin_drag(&mut self, x: i32, y: i32) -> bool {
        if let Some(viewer) = &mut self.gallery.viewer
            && viewer.zoom > 1.0
        {
            viewer.drag = Some((x, y));
            unsafe {
                SetCapture(self.window);
            }
            return true;
        }
        false
    }

    pub(super) fn drag_photo(&mut self, x: i32, y: i32) -> bool {
        if let Some(viewer) = &mut self.gallery.viewer
            && let Some(last) = viewer.drag.as_mut()
        {
            viewer.pan.0 += x - last.0;
            viewer.pan.1 += y - last.1;
            *last = (x, y);
            viewer.clamp_pan(viewer_area(self.window, self.gallery.fullscreen.is_some()));
            return true;
        }
        false
    }

    pub(super) fn end_drag(&mut self) {
        if let Some(viewer) = &mut self.gallery.viewer {
            viewer.drag = None;
        }
        unsafe {
            if GetCapture() == self.window {
                ReleaseCapture();
            }
        }
    }

    pub(super) fn paint_gallery(&self, dc: HDC) {
        let area = layout::bounds(self.window);
        let gallery = &self.gallery;
        if self.flow.screen == Screen::Viewer {
            if let Some(viewer) = &gallery.viewer {
                let area = viewer_area(self.window, gallery.fullscreen());
                viewer.picture.paint(dc, area, viewer.zoom, viewer.pan);
                let hints = if gallery.fullscreen() {
                    format!(
                        "{} / {}    Left / Right: browse    Wheel: zoom    Drag: pan    Esc: exit fullscreen",
                        viewer.index + 1,
                        gallery.ids.len()
                    )
                } else {
                    "Left / Right: browse    Wheel: zoom    Drag: pan    F11: fullscreen    Esc: gallery".into()
                };
                theme::caption(
                    dc,
                    RECT {
                        top: area.bottom,
                        bottom: area.bottom + 28,
                        ..area
                    },
                    &hints,
                );
            }
            return;
        }
        match self.flow.screen {
            Screen::Photos | Screen::Trash => {
                if gallery.ids.is_empty() && !gallery.busy() {
                    let middle = (area.bottom + layout::GRID_TOP) / 2;
                    theme::caption(
                        dc,
                        RECT {
                            left: layout::CONTENT,
                            top: middle - 28,
                            bottom: middle,
                            ..area
                        },
                        "No photos here yet",
                    );
                    theme::caption(
                        dc,
                        RECT {
                            left: layout::CONTENT,
                            top: middle,
                            bottom: middle + 28,
                            ..area
                        },
                        "Choose + Add photos to import pictures into this album.",
                    );
                }
                for (slot, picture) in gallery.tiles.iter().enumerate() {
                    let index = gallery.page * PAGE + slot;
                    let tile = Gallery::tile(area, slot, self.flow.screen);
                    let selected = gallery.selection.contains(&gallery.ids[index]);
                    let focused =
                        gallery.focused_tile == Some(slot) && unsafe { GetFocus() } == self.window;
                    theme::card(dc, &tile, selected, focused);
                    if let Some(picture) = picture {
                        picture.cover(
                            dc,
                            RECT {
                                left: tile.left + 5,
                                top: tile.top + 5,
                                right: tile.right - 5,
                                bottom: tile.bottom - 30,
                            },
                        );
                    }
                    let name = picture
                        .as_ref()
                        .map_or("Preview unavailable", |photo| photo.name.as_str());
                    let label = Zeroizing::new(if gallery.selecting {
                        format!("{} {name}", if selected { "✓" } else { "□" })
                    } else {
                        name.to_owned()
                    });
                    theme::caption(
                        dc,
                        RECT {
                            top: tile.bottom - 28,
                            ..tile
                        },
                        &label,
                    );
                }
            }
            Screen::Albums | Screen::MovePhotos => {
                let count = gallery.album_count();
                for index in (gallery.album_page * ALBUM_PAGE..count).take(ALBUM_PAGE) {
                    let album = Gallery::album_tile(index);
                    let slot = index % ALBUM_PAGE;
                    let tile = Gallery::tile(area, slot, self.flow.screen);
                    let count = gallery
                        .all
                        .iter()
                        .filter(|id| album.contains(gallery.catalog.album_for(id)))
                        .count();
                    let focused =
                        gallery.focused_tile == Some(slot) && unsafe { GetFocus() } == self.window;
                    theme::card(dc, &tile, false, focused);
                    let cover = if self.flow.screen == Screen::Albums {
                        gallery.tiles.get(slot).and_then(Option::as_ref)
                    } else {
                        None
                    };
                    let label_top = if let Some(picture) = cover {
                        theme::clip_card(dc, &tile, || {
                            picture.cover(
                                dc,
                                RECT {
                                    left: tile.left + 1,
                                    top: tile.top + 1,
                                    right: tile.right - 1,
                                    bottom: tile.bottom - 58,
                                },
                            );
                        });
                        tile.bottom - 53
                    } else {
                        theme::folder(dc, &tile);
                        (tile.top + tile.bottom) / 2
                    };
                    theme::album_label(
                        dc,
                        RECT {
                            top: label_top,
                            bottom: label_top + 26,
                            ..tile
                        },
                        album.name(&gallery.catalog),
                        false,
                    );
                    theme::album_label(
                        dc,
                        RECT {
                            top: label_top + 26,
                            bottom: label_top + 47,
                            ..tile
                        },
                        &format!("{count} photos"),
                        true,
                    );
                }
            }
            _ => {}
        }
        if matches!(self.flow.screen, Screen::Albums | Screen::MovePhotos)
            || self.flow.screen == Screen::Photos && gallery.has_photos()
        {
            let hint = if gallery.selecting && self.flow.screen == Screen::Photos {
                "Arrow keys to browse  ·  Space to select  ·  Esc to cancel"
            } else {
                "Arrow keys to browse  ·  Enter to open"
            };
            theme::caption(
                dc,
                RECT {
                    left: layout::CONTENT,
                    right: area.right - 210,
                    top: area.bottom - 38,
                    ..area
                },
                hint,
            );
        }
    }
}

fn viewer_area(window: HWND, fullscreen: bool) -> RECT {
    layout::viewer(layout::bounds(window), fullscreen)
}

fn confirm(window: HWND, message: &str) -> bool {
    unsafe { MessageBoxW(window, wide(message).as_ptr(), wide("Slate confirmation").as_ptr(), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES }
}

fn export_path(window: HWND, name: &str) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let safe_name = std::path::Path::new(name).file_name()?.to_str()?;
    let mut path = Zeroizing::new(vec![0u16; 32768]);
    let encoded: Vec<u16> = safe_name.encode_utf16().collect();
    if encoded.len() >= path.len() { return None; }
    path[..encoded.len()].copy_from_slice(&encoded);
    let filter = wide("Original photo\0*.*\0\0");
    let mut dialog: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    dialog.hwndOwner = window;
    dialog.lpstrFilter = filter.as_ptr();
    dialog.lpstrFile = path.as_mut_ptr();
    dialog.nMaxFile = path.len() as u32;
    dialog.Flags = OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_OVERWRITEPROMPT;
    if unsafe { GetSaveFileNameW(&mut dialog) } == 0 { return None; }
    let end = path.iter().position(|&unit| unit == 0)?;
    Some(std::path::PathBuf::from(std::ffi::OsString::from_wide(&path[..end])))
}
