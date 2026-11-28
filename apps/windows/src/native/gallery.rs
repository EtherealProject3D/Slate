use std::collections::{BTreeSet, VecDeque};
use std::rc::Rc;

use slate_core::AlbumCatalog;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetFocus, ReleaseCapture, SetCapture, SetFocus, VK_ADD, VK_DELETE, VK_DOWN,
    VK_ESCAPE, VK_F11, VK_LEFT, VK_OEM_MINUS, VK_OEM_PLUS, VK_RETURN, VK_RIGHT, VK_SPACE,
    VK_SUBTRACT, VK_TAB, VK_UP,
};

use super::*;

const PAGE: usize = 12;
const ALBUM_PAGE: usize = 6;
pub(super) const MAX_BATCH: usize = 128;
const MAX_ZOOM: f64 = 10.0;
const ZOOM_PRESETS: [f64; 4] = [1.0, 2.0, 3.0, 4.0];
const MAX_IMAGE_EDGE: u32 = 16384;
// Include the common 8192 × 6144 camera resolution marketed as 50 MP.
const MAX_IMAGE_PIXELS: u64 = 50_331_648;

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

pub(super) struct Picture {
    name: Zeroizing<String>,
    pixels: Zeroizing<Vec<u8>>,
    width: i32,
    height: i32,
    original: (u32, u32),
}

impl Picture {
    #[cfg(test)]
    pub(super) fn load(store: &mut LocalVault, id: &str, limit: u32) -> Result<Self> {
        let turns = store.albums()?.rotation(id);
        Self::decode_rotated(store.read(id)?, limit, turns)
    }

    pub(super) fn decode_photo(photo: slate_core::Photo, limit: u32) -> Result<Self> {
        Self::decode_rotated(photo, limit, 0)
    }
    pub(super) fn decode_rotated(photo: slate_core::Photo, limit: u32, turns: u8) -> Result<Self> {
        let image = decode(&photo.bytes)?;
        let original = if turns % 2 == 1 {
            (image.height(), image.width())
        } else {
            (image.width(), image.height())
        };
        // Shrink before rotating: never allocate a second full-size photo for a thumbnail.
        let image = if image.width().max(image.height()) > limit {
            let small = image.thumbnail(limit, limit);
            let _wipe = Zeroizing::new(image.into_bytes());
            small
        } else {
            image
        };
        let scaled = if turns == 0 {
            image.to_rgba8()
        } else {
            let rotated = match turns {
                1 => image.rotate90(),
                2 => image.rotate180(),
                _ => image.rotate270(),
            };
            let pixels = rotated.to_rgba8();
            let _wipe = Zeroizing::new(rotated.into_bytes());
            pixels
        };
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
            original,
        })
    }

    pub(super) fn cache_bytes(&self) -> Zeroizing<Vec<u8>> {
        let mut bytes =
            Zeroizing::new(Vec::with_capacity(self.pixels.len() + self.name.len() + 24));
        for n in [
            self.width as u32,
            self.height as u32,
            self.original.0,
            self.original.1,
            self.name.len() as u32,
        ] {
            bytes.extend_from_slice(&n.to_le_bytes());
        }
        bytes.extend_from_slice(self.name.as_bytes());
        bytes.extend_from_slice(&self.pixels);
        bytes
    }
    pub(super) fn from_cache(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 20 {
            return Err(VaultError::InvalidFormat);
        }
        let n: Vec<_> = bytes[..20]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|n| u32::from_le_bytes(*n))
            .collect();
        if n[0] == 0
            || n[1] == 0
            || n[0] > 320
            || n[1] > 320
            || n[2] == 0
            || n[3] == 0
            || n[2] > MAX_IMAGE_EDGE
            || n[3] > MAX_IMAGE_EDGE
            || n[4] > 255
            || bytes.len() != 20 + n[4] as usize + (n[0] * n[1] * 4) as usize
        {
            return Err(VaultError::InvalidFormat);
        }
        let end = 20 + n[4] as usize;
        Ok(Self {
            name: Zeroizing::new(
                std::str::from_utf8(&bytes[20..end])
                    .map_err(|_| VaultError::InvalidFormat)?
                    .to_owned(),
            ),
            pixels: Zeroizing::new(bytes[end..].to_vec()),
            width: n[0] as i32,
            height: n[1] as i32,
            original: (n[2], n[3]),
        })
    }
    #[cfg(test)]
    pub(super) fn original_size(&self) -> (u32, u32) {
        self.original
    }
    pub(super) fn byte_len(&self) -> usize {
        self.pixels.len()
    }
    #[cfg(test)]
    pub(super) fn test_picture(width: i32, height: i32) -> Self {
        Self {
            name: Zeroizing::new("test".into()),
            pixels: Zeroizing::new(vec![0; (width * height * 4) as usize]),
            width,
            height,
            original: (width as u32, height as u32),
        }
    }
    fn placeholder() -> Self {
        Self {
            name: Zeroizing::new("Loading…".into()),
            pixels: Zeroizing::new(vec![0; 4]),
            width: 1,
            height: 1,
            original: (1, 1),
        }
    }
    fn draw_size(&self, area: RECT, zoom: f64) -> (i32, i32) {
        let width = area.right - area.left;
        let height = area.bottom - area.top;
        let fit = (f64::from(width) / f64::from(self.original.0))
            .min(f64::from(height) / f64::from(self.original.1));
        (
            (f64::from(self.original.0) * fit * zoom).round().max(1.0) as i32,
            (f64::from(self.original.1) * fit * zoom).round().max(1.0) as i32,
        )
    }

    fn draw_rect(&self, area: RECT, zoom: f64, pan: (i32, i32)) -> RECT {
        let (width, height) = self.draw_size(area, zoom);
        layout::rect(
            area.left + (area.right - area.left - width) / 2 + pan.0,
            area.top + (area.bottom - area.top - height) / 2 + pan.1,
            width,
            height,
        )
    }

    pub(super) fn paint(&self, dc: HDC, area: RECT, zoom: f64, pan: (i32, i32)) {
        let image = self.draw_rect(area, zoom, pan);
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
                image.left,
                image.top,
                image.right - image.left,
                image.bottom - image.top,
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

pub(super) fn decode(bytes: &[u8]) -> Result<image::DynamicImage> {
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
    if width > MAX_IMAGE_EDGE
        || height > MAX_IMAGE_EDGE
        || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
    {
        return Err(VaultError::TooLarge);
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_EDGE);
    limits.max_image_height = Some(MAX_IMAGE_EDGE);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().map_err(|_| VaultError::InvalidFormat)
}

struct Import {
    paths: VecDeque<PathBuf>,
    target: Option<Zeroizing<String>>,
    added: Vec<String>,
    failed: usize,
    total: usize,
    decoding: Option<thumbnails::Background<(String, Zeroizing<Vec<u8>>)>>,
}

struct Viewer {
    index: usize,
    picture: Rc<Picture>,
    loading: bool,
    has_preview: bool,
    full_size: bool,
    zoom: Option<f64>,
    pan: (i32, i32),
    drag: Option<(i32, i32)>,
    pressed_on_photo: bool,
}

#[derive(Clone, Copy)]
struct Viewport {
    area: RECT,
    pixel_ratio: f64,
}

impl Viewer {
    fn fit_scale(&self, viewport: Viewport) -> f64 {
        let area = viewport.area;
        let (width, height) = self.picture.original;
        (f64::from((area.right - area.left).max(1)) / f64::from(width))
            .min(f64::from((area.bottom - area.top).max(1)) / f64::from(height))
            * viewport.pixel_ratio
    }

    fn relative_zoom(&self, viewport: Viewport) -> f64 {
        self.zoom
            .map_or(1.0, |zoom| zoom / self.fit_scale(viewport))
    }

    fn hit_test(&self, viewport: Viewport, x: i32, y: i32) -> bool {
        layout::contains(viewport.area, x, y)
            && layout::contains(
                self.picture
                    .draw_rect(viewport.area, self.relative_zoom(viewport), self.pan),
                x,
                y,
            )
    }

    fn next_preset(&self, viewport: Viewport) -> Option<f64> {
        let start = usize::from(self.fit_scale(viewport) >= 1.0);
        match self.zoom {
            None => Some(ZOOM_PRESETS[start]),
            Some(current) => ZOOM_PRESETS[start..]
                .iter()
                .copied()
                .find(|&preset| preset - current > 1e-8),
        }
    }

    fn zoom_label(&self, viewport: Viewport) -> String {
        match self.zoom {
            Some(zoom) => format!("{:.0}%", zoom * 100.0),
            None => format!("Fit ({:.0}%)", self.fit_scale(viewport) * 100.0),
        }
    }

    fn zoom_at(&mut self, viewport: Viewport, zoom: Option<f64>, anchor: Option<(i32, i32)>) {
        let area = viewport.area;
        let anchor = anchor
            .filter(|&(x, y)| layout::contains(area, x, y))
            .unwrap_or(((area.left + area.right) / 2, (area.top + area.bottom) / 2));
        let old = self
            .picture
            .draw_rect(area, self.relative_zoom(viewport), self.pan);
        self.zoom = zoom;
        let new = self
            .picture
            .draw_rect(area, self.relative_zoom(viewport), (0, 0));
        self.pan = (
            anchored_pan(anchor.0, old.left, old.right, new.left, new.right),
            anchored_pan(anchor.1, old.top, old.bottom, new.top, new.bottom),
        );
        self.clamp_pan(viewport);
    }

    fn clamp_pan(&mut self, viewport: Viewport) {
        let area = viewport.area;
        let (width, height) = self.picture.draw_size(area, self.relative_zoom(viewport));
        let x = (width - (area.right - area.left)).max(0) / 2;
        let y = (height - (area.bottom - area.top)).max(0) / 2;
        self.pan.0 = self.pan.0.clamp(-x, x);
        self.pan.1 = self.pan.1.clamp(-y, y);
    }

    fn can_pan(&self, viewport: Viewport) -> bool {
        let area = viewport.area;
        let (width, height) = self.picture.draw_size(area, self.relative_zoom(viewport));
        width > area.right - area.left || height > area.bottom - area.top
    }
}

fn intersects(a: RECT, b: RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

fn anchored_pan(anchor: i32, old_start: i32, old_end: i32, new_start: i32, new_end: i32) -> i32 {
    let fraction = f64::from(anchor - old_start) / f64::from(old_end - old_start);
    anchor - new_start - (fraction * f64::from(new_end - new_start)).round() as i32
}

#[derive(Clone, Copy)]
enum RemovePhoto {
    Trash,
    Restore,
    Purge,
}

enum MenuTarget {
    Photo { id: String, in_trash: bool },
    Album(Zeroizing<String>),
}

enum DeleteTarget {
    Photos { ids: Vec<String>, permanent: bool },
    Album(Zeroizing<String>),
    MainAlbum(Zeroizing<String>),
}

enum GalleryActions {
    Menu {
        target: MenuTarget,
        bounds: RECT,
        choice: Option<usize>,
    },
    Confirm {
        target: DeleteTarget,
        label: Zeroizing<String>,
        choice: usize,
        remove_backup: bool,
    },
}

impl GalleryActions {
    fn is_album_menu(&self) -> bool {
        matches!(
            self,
            Self::Menu {
                target: MenuTarget::Album(_),
                ..
            }
        )
    }

    fn bounds(&self, area: RECT) -> RECT {
        match self {
            Self::Menu { bounds, .. } => *bounds,
            Self::Confirm { target, .. } => {
                let height = if matches!(
                    target,
                    DeleteTarget::Photos {
                        permanent: true,
                        ..
                    }
                ) {
                    208
                } else {
                    168
                };
                layout::rect(
                    (area.right - 440) / 2,
                    (area.bottom - height) / 2,
                    440,
                    height,
                )
            }
        }
    }

    fn choices(&self, area: RECT) -> [RECT; 2] {
        let rect = self.bounds(area);
        match self {
            Self::Menu { .. } => [
                layout::rect(rect.left + 5, rect.top + 5, 198, 36),
                if self.is_album_menu() {
                    RECT::default()
                } else {
                    layout::rect(rect.left + 5, rect.top + 41, 198, 36)
                },
            ],
            Self::Confirm { .. } => [
                layout::rect(rect.right - 307, rect.bottom - 50, 96, 34),
                layout::rect(rect.right - 202, rect.bottom - 50, 185, 34),
            ],
        }
    }
}

struct WindowState {
    style: isize,
    placement: WINDOWPLACEMENT,
}

#[derive(Clone, Copy)]
pub(super) struct ViewPreferences {
    pub(super) list: bool,
    pub(super) hidden: bool,
    pub(super) size: i32,
}
impl Default for ViewPreferences {
    fn default() -> Self {
        Self {
            list: false,
            hidden: false,
            size: 176,
        }
    }
}
impl ViewPreferences {
    pub(super) fn load(root: &std::path::Path) -> Self {
        let mut view = Self::default();
        if let Ok(raw) = fs::read_to_string(root.join("gallery-view")) {
            let parts: Vec<_> = raw.split_whitespace().collect();
            if parts.len() == 3 {
                view.list = parts[0] == "list";
                view.hidden = parts[1] == "hidden";
                view.size = parts[2].parse::<i32>().unwrap_or(176).clamp(112, 320);
            }
        }
        view
    }
}
fn photo_geometry(area: RECT, view: ViewPreferences) -> (usize, usize, i32, i32) {
    let width = (area.right - layout::CONTENT - 26).max(1);
    let cols = if view.list {
        1
    } else {
        ((width + 14) / (view.size + 14)).max(1)
    };
    let height = if view.list { 64 } else { view.size + 32 };
    let rows = ((area.bottom - 210 + 14) / (height + 14)).max(1);
    (
        cols as usize,
        (cols * rows) as usize,
        (width - (cols - 1) * 14) / cols,
        height,
    )
}
struct ReorderDrag {
    id: String,
    start: (i32, i32),
    cursor: (i32, i32),
    moved: bool,
    scrolled: Instant,
    preview: Option<Rc<Picture>>,
}
// Resolve both halves of tiles and the gaps between them to an insertion boundary.
fn insertion_slot(
    area: RECT,
    view: ViewPreferences,
    count: usize,
    x: i32,
    y: i32,
) -> Option<usize> {
    if count == 0 || x < layout::CONTENT || x >= area.right - 10 || y < 152 || y >= area.bottom - 48
    {
        return None;
    }
    let (cols, visible, width, height) = photo_geometry(area, view);
    let row = ((y - 152 + 7) / (height + 14)) as usize;
    let col = ((x - layout::CONTENT + 7) / (width + 14)).max(0) as usize;
    let count = count.min(visible);
    let raw = row * cols + col.min(cols - 1);
    if raw >= count {
        return Some(count);
    }
    let slot = raw;
    let left = layout::CONTENT + (slot % cols) as i32 * (width + 14);
    let top = 152 + (slot / cols) as i32 * (height + 14);
    let after = if view.list {
        y >= top + height / 2
    } else {
        x >= left + width / 2 || y >= top + height + 7
    };
    Some(slot + usize::from(after))
}
fn insertion_target(ids: &[String], source: &str, at: usize) -> String {
    ids.iter()
        .skip(at)
        .find(|id| id.as_str() != source)
        .cloned()
        .unwrap_or_default()
}
#[derive(Default)]
pub(super) struct Gallery {
    catalog: AlbumCatalog,
    all: Vec<String>,
    ids: Vec<String>,
    album: Album,
    page: usize,
    view: ViewPreferences,
    columns: usize,
    visible: usize,
    album_page: usize,
    removing_main: bool,
    album_columns: usize,
    album_visible: usize,
    album_counts: Vec<usize>,
    album_cover_ids: Vec<Option<String>>,
    tiles: Vec<Option<Rc<Picture>>>,
    images: thumbnails::Thumbnails,
    tile_ids: Vec<String>,
    selection: BTreeSet<String>,
    selecting: bool,
    in_trash: bool,
    actions: Option<GalleryActions>,
    focused_tile: Option<usize>,
    import: Option<Import>,
    viewer: Option<Viewer>,
    reorder: Option<ReorderDrag>,
    preload: Vec<thumbnails::Key>,
    wheel_delta: i32,
    fullscreen: Option<WindowState>,
}

impl Gallery {
    fn page_size(&self, screen: Screen) -> usize {
        if matches!(screen, Screen::Photos | Screen::Trash) {
            if self.visible == 0 {
                PAGE
            } else {
                self.visible
            }
        } else if screen == Screen::Albums && self.album_visible > 0 {
            self.album_visible
        } else {
            ALBUM_PAGE
        }
    }
    fn first_index(&self) -> usize {
        self.page * self.columns.max(1)
    }
    fn first_album(&self) -> usize {
        self.album_page * self.album_columns.max(1)
    }
    fn max_album_row(&self) -> usize {
        self.album_count()
            .div_ceil(self.album_columns.max(1))
            .saturating_sub(
                self.album_visible
                    .div_ceil(self.album_columns.max(1))
                    .max(1),
            )
    }
    fn max_row(&self) -> usize {
        self.ids
            .len()
            .div_ceil(self.columns.max(1))
            .saturating_sub(self.visible.div_ceil(self.columns.max(1)).max(1))
    }
    fn tile(&self, area: RECT, slot: usize, screen: Screen) -> RECT {
        if matches!(screen, Screen::Photos | Screen::Trash | Screen::Albums) {
            let (cols, _, width, height) = photo_geometry(area, self.view);
            layout::rect(
                layout::CONTENT + (slot % cols) as i32 * (width + 14),
                152 + (slot / cols) as i32 * (height + 14),
                width,
                height,
            )
        } else {
            layout::tile(area, slot, 3, 2)
        }
    }

    pub(super) fn all_photos_active(&self, screen: Screen) -> bool {
        screen == Screen::Photos && matches!(self.album, Album::All)
    }

    pub(super) fn zoom_label(&self) -> String {
        match &self.viewer {
            Some(Viewer {
                zoom: Some(zoom), ..
            }) => format!("{:.0}%", zoom * 100.0),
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

    pub(super) fn photo_screen(&self) -> Screen {
        if self.in_trash {
            Screen::Trash
        } else {
            Screen::Photos
        }
    }

    pub(super) fn actions_open(&self) -> bool {
        self.actions.is_some()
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
        if matches!(screen, Screen::Photos | Screen::Trash) {
            (page, self.max_row() + 1)
        } else if screen == Screen::Albums {
            (page, self.max_album_row() + 1)
        } else {
            (page, count.div_ceil(ALBUM_PAGE))
        }
    }

    pub(super) fn viewer_action_enabled(&self, id: usize, window: HWND) -> bool {
        self.viewer.as_ref().is_none_or(|viewer| match id {
            22..=24 | 82..=83 if !viewer.has_preview => false,
            6 => viewer.index > 0,
            7 => viewer.index + 1 < self.ids.len(),
            22 | 23 => {
                let fit = viewer.fit_scale(viewer_viewport(window, self.fullscreen()));
                let zoom = viewer.zoom.unwrap_or(fit);
                if id == 22 {
                    zoom > fit.min(2.0)
                } else {
                    zoom < fit.max(MAX_ZOOM)
                }
            }
            24 => viewer.zoom.is_some(),
            _ => true,
        })
    }

    pub(super) fn fullscreen(&self) -> bool {
        self.fullscreen.is_some()
    }

    fn album_bucket(album: Album) -> usize {
        album.slot().map_or(0, |row| row + 1)
    }
    fn album_photo_count(&self, album: Album) -> usize {
        self.album_counts
            .get(Self::album_bucket(album))
            .copied()
            .unwrap_or(0)
    }
    fn album_count(&self) -> usize {
        self.catalog.names().len() + usize::from(self.catalog.main_visible() && !self.removing_main)
    }

    fn album_tile(&self, index: usize) -> Album {
        let main = self.catalog.main_visible() && !self.removing_main;
        if main && index == 0 {
            Album::Main
        } else {
            Album::Custom(index - usize::from(main))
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
        self.gallery.removing_main = false;
        self.gallery.album_page = 0;
        self.load_album_covers();
        self.page(Screen::Albums, message);
        Ok(())
    }

    fn reload_albums(&mut self) -> Result<()> {
        let _expired = self.store.purge_expired_trash()?;
        let catalog = self.store.albums()?;
        self.set_album_catalog(catalog);
        self.gallery.all = self.store.list()?;
        self.gallery
            .all
            .sort_by_cached_key(|id| std::cmp::Reverse(self.store.photo_created(id).ok()));
        self.rebuild_album_summaries();
        self.gallery.images.configure(&mut self.store);
        self.gallery.preload = self
            .gallery
            .all
            .iter()
            .map(|id| self.image_key(id, 320))
            .map(|mut key| {
                key.trash = false;
                key
            })
            .collect();
        for id in self.store.recently_deleted()? {
            let mut key = self.image_key(&id, 320);
            key.trash = true;
            self.gallery.preload.push(key);
        }
        Ok(())
    }

    fn set_album_catalog(&mut self, catalog: AlbumCatalog) {
        if let Album::Custom(index) = self.gallery.album {
            self.gallery.album = self
                .gallery
                .catalog
                .names()
                .get(index)
                .and_then(|name| catalog.album_index(name))
                .map_or(Album::Main, Album::Custom);
        }
        if matches!(self.gallery.album, Album::Main)
            && let Some(row) = catalog.default_album()
        {
            self.gallery.album = Album::Custom(row);
        }
        self.gallery.catalog = catalog;
        self.rebuild_album_summaries();
    }

    fn rebuild_album_summaries(&mut self) {
        self.gallery.album_counts = vec![0; self.gallery.catalog.names().len() + 1];
        self.gallery.album_cover_ids = vec![None; self.gallery.album_counts.len()];
        for id in &self.gallery.all {
            let bucket = self.gallery.catalog.album_for(id).map_or(0, |row| row + 1);
            if let Some(count) = self.gallery.album_counts.get_mut(bucket) {
                *count += 1;
                if self.gallery.album_cover_ids[bucket].is_none() {
                    self.gallery.album_cover_ids[bucket] = Some(id.clone());
                }
            }
        }
    }
    fn open_album(&mut self, album: Album) {
        let album = if matches!(album, Album::Main) {
            self.gallery
                .catalog
                .default_album()
                .map_or(Album::Main, Album::Custom)
        } else {
            album
        };
        self.gallery.album = album;
        self.gallery.in_trash = false;
        self.gallery.page = 0;
        self.gallery.selecting = false;
        self.gallery.selection.clear();
        self.refresh_photos();
        self.page(Screen::Photos, "");
        self.photo_status();
    }

    fn refresh_photos(&mut self) {
        self.update_photo_ids();
        self.load_tiles();
    }

    fn update_photo_ids(&mut self) {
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
        self.gallery.catalog.sort_photos(
            &mut self.gallery.ids,
            matches!(self.gallery.album, Album::All),
        );
        self.gallery.page = self.gallery.page.min(self.gallery.max_row());
    }

    fn load_tiles(&mut self) {
        self.gallery.view = self.gallery_view;
        let (cols, visible, _, _) = photo_geometry(layout::bounds(self.window), self.gallery_view);
        if self.gallery.columns > 0 && self.gallery.columns != cols {
            self.gallery.page = self.gallery.first_index() / cols;
        }
        self.gallery.columns = cols;
        self.gallery.visible = visible;
        self.gallery.page = self.gallery.page.min(self.gallery.max_row());
        let ids: Vec<_> = self
            .gallery
            .ids
            .iter()
            .skip(self.gallery.first_index())
            .take(visible)
            .cloned()
            .collect();
        self.queue_gallery_tiles(ids);
    }
    fn image_key(&self, id: &str, limit: u32) -> thumbnails::Key {
        thumbnails::Key {
            id: id.into(),
            trash: self.gallery.in_trash,
            turns: self.gallery.catalog.rotation(id),
            limit,
        }
    }
    fn queue_gallery_tiles(&mut self, ids: Vec<String>) {
        if self.gallery.view.hidden {
            self.gallery.images.plan(self.window, Vec::new());
            self.gallery.tiles = ids.iter().map(|_| None).collect();
            self.gallery.tile_ids = ids;
            return;
        }
        let limit = if self.gallery.view.list {
            96
        } else if self.gallery.view.size <= 160 {
            160
        } else {
            320
        };
        let mut wanted = Vec::new();
        self.gallery.tiles.clear();
        for id in &ids {
            if id.is_empty() {
                self.gallery.tiles.push(None);
                continue;
            }
            let key = self.image_key(id, limit);
            self.gallery.tiles.push(self.gallery.images.get(&key));
            wanted.push(key);
        }
        self.gallery.tile_ids = ids;
        if matches!(self.flow.screen, Screen::Photos | Screen::Trash) {
            let first = self.gallery.first_index();
            let end = (first + self.gallery.visible + self.gallery.columns * 2)
                .min(self.gallery.ids.len());
            for index in (first + self.gallery.visible..end)
                .chain(first.saturating_sub(self.gallery.columns)..first)
            {
                wanted.push(self.image_key(&self.gallery.ids[index], limit));
            }
        }
        let background = self
            .gallery
            .preload
            .iter()
            .cloned()
            .map(|mut key| {
                key.turns = self.gallery.catalog.rotation(&key.id);
                key
            })
            .collect();
        self.gallery
            .images
            .plan_background(self.window, wanted, background);
    }
    fn load_album_covers(&mut self) {
        self.gallery.view = self.gallery_view;
        self.gallery.in_trash = false;
        let (cols, visible, _, _) = photo_geometry(layout::bounds(self.window), self.gallery_view);
        if self.gallery.album_columns > 0 && self.gallery.album_columns != cols {
            self.gallery.album_page = self.gallery.first_album() / cols;
        }
        self.gallery.album_columns = cols;
        self.gallery.album_visible = visible;
        self.gallery.album_page = self.gallery.album_page.min(self.gallery.max_album_row());
        let ids = (self.gallery.first_album()..self.gallery.album_count())
            .take(visible)
            .map(|index| {
                let album = self.gallery.album_tile(index);
                self.gallery
                    .album_cover_ids
                    .get(Gallery::album_bucket(album))
                    .and_then(Clone::clone)
                    .unwrap_or_default()
            })
            .collect();
        self.queue_gallery_tiles(ids);
    }
    pub(super) fn poll_gallery_images(&mut self) {
        if !self.was_unlocked || !self.store.vault.is_unlocked() {
            return;
        }
        let ready = self.gallery.images.poll(&mut self.store);
        if ready.is_empty() {
            return;
        }
        let mut updated = false;
        let mut viewer_updated = false;
        for (key, image) in ready {
            if self.flow.screen == Screen::Duplicates {
                updated |= self.duplicate_preview_ready(&key, image);
                continue;
            }
            if self.flow.screen == Screen::Viewer
                && let Some(viewer) = &mut self.gallery.viewer
                && self.gallery.ids.get(viewer.index) == Some(&key.id)
                && self.gallery.catalog.rotation(&key.id) == key.turns
                && key.trash == self.gallery.in_trash
            {
                if key.limit == MAX_IMAGE_EDGE {
                    viewer.loading = false;
                    viewer_updated = true;
                    if let Some(image) = image {
                        viewer.picture = image;
                        viewer.has_preview = true;
                        viewer.full_size = true;
                        viewer_updated = true;
                    }
                }
                updated = true;
            } else if key.trash == self.gallery.in_trash
                && self.gallery.catalog.rotation(&key.id) == key.turns
            {
                for (slot, id) in self.gallery.tile_ids.iter().enumerate() {
                    if id == &key.id && slot < self.gallery.tiles.len() {
                        self.gallery.tiles[slot] = image.clone();
                        let tile =
                            self.gallery
                                .tile(layout::bounds(self.window), slot, self.flow.screen);
                        unsafe {
                            InvalidateRect(self.window, &tile, 0);
                        }
                    }
                }
            }
        }
        if viewer_updated {
            self.viewer_status();
            self.render();
        }
        if updated {
            unsafe {
                InvalidateRect(self.window, std::ptr::null(), 0);
            }
        }
    }

    pub(super) fn detail_previews(
        &mut self,
        ids: &[String],
        limit: u32,
    ) -> Result<Vec<Option<Rc<Picture>>>> {
        self.gallery.catalog = self.store.albums()?;
        let keys: Vec<_> = ids
            .iter()
            .map(|id| thumbnails::Key {
                id: id.clone(),
                trash: false,
                turns: self.gallery.catalog.rotation(id),
                limit,
            })
            .collect();
        let images = keys
            .iter()
            .map(|key| self.gallery.images.get(key))
            .collect();
        self.gallery.images.plan(self.window, keys);
        Ok(images)
    }
    pub(super) fn pause_image_loading(&mut self) {
        self.gallery.images.plan(self.window, Vec::new());
    }
    fn open_trash(&mut self) -> Result<()> {
        self.store.purge_expired_trash()?;
        self.gallery.ids = self.store.recently_deleted()?;
        self.gallery.in_trash = true;
        self.gallery.page = 0;
        self.gallery.selecting = false;
        self.gallery.selection.clear();
        self.load_tiles();
        self.page(Screen::Trash, "");
        self.photo_status();
        Ok(())
    }

    fn selected_ids(&self) -> Vec<String> {
        self.gallery.selection.iter().cloned().collect()
    }

    fn ask_to_delete(&mut self, ids: Vec<String>) {
        if ids.is_empty() {
            return;
        }
        let target = if ids.len() == 1 {
            self.photo_name(&ids[0]).map_or_else(
                || Zeroizing::new("this photo".into()),
                |name| Zeroizing::new(format!("“{name}”")),
            )
        } else {
            Zeroizing::new(format!("{} photos", ids.len()))
        };
        self.gallery.actions = Some(GalleryActions::Confirm {
            target: DeleteTarget::Photos {
                ids,
                permanent: self.gallery.in_trash,
            },
            label: target,
            choice: 0,
            remove_backup: false,
        });
    }

    fn photo_name(&self, id: &str) -> Option<&str> {
        if let Some(viewer) = &self.gallery.viewer {
            return Some(viewer.picture.name.as_str());
        }
        let start = self.gallery.first_index();
        let slot = self
            .gallery
            .ids
            .get(start..)?
            .iter()
            .position(|entry| entry == id)?;
        Some(self.gallery.tiles.get(slot)?.as_ref()?.name.as_str())
    }

    fn remove_photos(&mut self, ids: Vec<String>, action: RemovePhoto) -> Result<()> {
        let mut completed = 0;
        let result = ids.iter().try_for_each(|id| {
            match action {
                RemovePhoto::Trash => self.store.trash_photo(id)?,
                RemovePhoto::Restore => self.store.restore_trashed_photo(id)?,
                RemovePhoto::Purge => {
                    self.store.permanently_delete_trashed(id)?;
                    self.gallery.preload.retain(|key| key.id != *id);
                    self.gallery.images.forget(id);
                }
            }
            self.gallery.selection.remove(id);
            completed += 1;
            Ok(())
        });
        if completed > 0 {
            if matches!(action, RemovePhoto::Restore) {
                self.reload_albums()?;
            }
            self.refresh_after_removal()?;
            let message = match action {
                RemovePhoto::Trash => {
                    format!("{completed} moved to Trash. Cloud backups unchanged.")
                }
                RemovePhoto::Restore => format!("{completed} restored to their original albums."),
                RemovePhoto::Purge => format!("{completed} permanently deleted from this vault."),
            };
            text(self.status, &message);
        }
        result
    }

    fn refresh_after_removal(&mut self) -> Result<()> {
        let viewer_index = self.gallery.viewer.as_ref().map(|viewer| viewer.index);
        if self.gallery.in_trash {
            self.gallery.ids = self.store.recently_deleted()?;
        } else {
            self.reload_albums()?;
            self.update_photo_ids();
        }
        self.gallery.page = self.gallery.page.min(self.gallery.max_row());
        if let Some(index) = viewer_index {
            if !self.gallery.ids.is_empty() {
                return self.view_photo(index.min(self.gallery.ids.len() - 1));
            }
            self.back_to_photos();
        } else {
            self.gallery.clear_tile_focus();
            self.load_tiles();
            self.render();
        }
        Ok(())
    }

    fn export_photos(&mut self, ids: Vec<String>) -> Result<()> {
        let mut exported = 0;
        for id in ids {
            let photo = self.store.read(&id)?;
            let Some(destination) = export_path(self.window, &photo.name) else {
                break;
            };
            if MUST_LOCK.swap(false, Ordering::SeqCst) {
                self.lock();
                return Ok(());
            }
            if destination.exists() {
                text(self.status, "Export cancelled: destination already exists.");
                return Ok(());
            }
            self.store.export_photo(&id, &destination)?;
            exported += 1;
        }
        if exported > 0 {
            text(
                self.status,
                &format!(
                    "{exported} original photos exported unencrypted. Protect the exported files."
                ),
            );
        }
        Ok(())
    }

    fn photo_status(&self) {
        let gallery = &self.gallery;
        let count = gallery.ids.len();
        let message = if gallery.selecting {
            format!("{} selected", gallery.selection.len())
        } else if count == 0 {
            String::new()
        } else {
            format!("{count} photos · Mouse wheel to scroll · Click a photo to open")
        };
        text(self.status, &message);
    }

    pub(super) fn gallery_command(&mut self, id: usize) -> Result<()> {
        use Screen::*;
        if matches!(id, 17 | 27 | 44 | 46) {
            self.gallery.removing_main = false;
        }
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
            (46, Albums | Photos | NewAlbum | MovePhotos) => self.open_trash()?,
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
            (44, Photos) => self.export_photos(self.selected_ids())?,
            (45, Photos) | (48, Trash) => self.ask_to_delete(self.selected_ids()),
            (47, Trash) => self.remove_photos(self.selected_ids(), RemovePhoto::Restore)?,
            (82 | 83, Viewer) => {
                if let Some(viewer) = &self.gallery.viewer {
                    let index = viewer.index;
                    self.store
                        .rotate_photo(&self.gallery.ids[index], id == 83)?;
                    self.gallery.catalog = self.store.albums()?;
                    self.view_photo(index)?;
                }
            }
            (22..=24, Viewer) => self.zoom_photo(id),
            (25, Viewer) => self.toggle_fullscreen(),
            (26, Viewer | MovePhotos) => self.back_to_photos(),
            _ => {}
        }
        Ok(())
    }

    fn step_page(&mut self, next: bool) {
        if self.flow.screen == Screen::Albums {
            let rows = self
                .gallery
                .album_visible
                .div_ceil(self.gallery.album_columns.max(1))
                .max(1) as isize;
            self.scroll_album_rows(if next { rows } else { -rows });
            return;
        }
        if matches!(self.flow.screen, Screen::Photos | Screen::Trash) {
            let rows = self
                .gallery
                .visible
                .div_ceil(self.gallery.columns.max(1))
                .max(1) as isize;
            self.scroll_photo_rows(if next { rows } else { -rows });
            return;
        }
        let photo_grid = matches!(self.flow.screen, Screen::Photos | Screen::Trash);
        let (page, count) = if photo_grid {
            (&mut self.gallery.page, self.gallery.ids.len())
        } else {
            let count = self.gallery.album_count();
            (&mut self.gallery.album_page, count)
        };
        let page_size = ALBUM_PAGE;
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
            || self.cloud_removal_busy()
            || !matches!(
                self.flow.screen,
                Screen::Albums | Screen::Photos | Screen::Trash | Screen::MovePhotos
            )
        {
            return Ok(());
        }
        let area = layout::bounds(self.window);
        let Some(slot) = (0..self.gallery.page_size(self.flow.screen)).find(|slot| {
            let tile = self.gallery.tile(area, *slot, self.flow.screen);
            x >= tile.left && x < tile.right && y >= tile.top && y < tile.bottom
        }) else {
            return Ok(());
        };
        self.activate_tile(slot)
    }

    pub(super) fn gallery_context_menu(&mut self, x: i32, y: i32) {
        if self.gallery.busy()
            || self.cloud_removal_busy()
            || matches!(self.gallery.actions, Some(GalleryActions::Confirm { .. }))
        {
            return;
        }
        self.dismiss_gallery_actions();
        let area = layout::bounds(self.window);
        if self.flow.screen == Screen::Albums {
            self.album_context_menu(area, x, y);
            return;
        }
        let (index, menu_area) = match self.flow.screen {
            Screen::Viewer => {
                let Some(viewer) = &self.gallery.viewer else {
                    return;
                };
                let viewport = viewer_viewport(self.window, self.gallery.fullscreen());
                if !viewer.hit_test(viewport, x, y) {
                    return;
                }
                (viewer.index, viewport.area)
            }
            Screen::Photos | Screen::Trash => {
                let Some(slot) = (0..self.gallery.visible).find(|&slot| {
                    layout::contains(self.gallery.tile(area, slot, self.flow.screen), x, y)
                }) else {
                    return;
                };
                let content = RECT {
                    left: layout::CONTENT,
                    top: layout::GRID_TOP,
                    ..area
                };
                (self.gallery.first_index() + slot, content)
            }
            _ => return,
        };
        let Some(id) = self.gallery.ids.get(index).cloned() else {
            return;
        };
        self.show_context_menu(
            MenuTarget::Photo {
                id,
                in_trash: self.gallery.in_trash,
            },
            menu_area,
            x,
            y,
        );
    }

    fn album_context_menu(&mut self, area: RECT, x: i32, y: i32) {
        let Some(slot) = (0..self.gallery.album_visible)
            .find(|&slot| layout::contains(self.gallery.tile(area, slot, Screen::Albums), x, y))
        else {
            return;
        };
        let index = self.gallery.first_album() + slot;
        let album = self.gallery.album_tile(index);
        let name = match album {
            Album::Main if !self.gallery.catalog.names().is_empty() => {
                Zeroizing::new(String::new())
            }
            Album::Custom(index)
                if !self
                    .gallery
                    .all
                    .iter()
                    .any(|id| self.gallery.catalog.album_for(id) == Some(index)) =>
            {
                Zeroizing::new(self.gallery.catalog.names()[index].clone())
            }
            _ => return,
        };
        let content = RECT {
            left: layout::CONTENT,
            top: layout::GRID_TOP,
            ..area
        };
        self.show_context_menu(MenuTarget::Album(name), content, x, y);
    }

    fn show_context_menu(&mut self, target: MenuTarget, area: RECT, x: i32, y: i32) {
        let height = if matches!(target, MenuTarget::Album(_)) {
            46
        } else {
            82
        };
        let bounds = layout::rect(
            x.clamp(area.left, (area.right - 208).max(area.left)),
            y.clamp(area.top, (area.bottom - height).max(area.top)),
            208,
            height,
        );
        self.gallery.actions = Some(GalleryActions::Menu {
            target,
            bounds,
            choice: None,
        });
    }

    pub(super) fn dismiss_gallery_actions(&mut self) {
        self.gallery.actions = None;
    }

    pub(super) fn dismiss_context_menu(&mut self) {
        if matches!(self.gallery.actions, Some(GalleryActions::Menu { .. })) {
            self.dismiss_gallery_actions();
        }
    }

    pub(super) fn click_gallery_actions(&mut self, x: i32, y: i32) -> Result<()> {
        let area = layout::bounds(self.window);
        let checkbox = self.gallery.actions.as_ref().and_then(|actions| {
            if matches!(
                actions,
                GalleryActions::Confirm {
                    target: DeleteTarget::Photos {
                        permanent: true,
                        ..
                    },
                    ..
                }
            ) {
                let rect = actions.bounds(area);
                Some(layout::rect(rect.left + 16, rect.top + 100, 408, 32))
            } else {
                None
            }
        });
        if checkbox.is_some_and(|rect| layout::contains(rect, x, y)) {
            if let Some(GalleryActions::Confirm { remove_backup, .. }) = &mut self.gallery.actions {
                *remove_backup = !*remove_backup;
            }
            return Ok(());
        }
        let choice = self.gallery.actions.as_ref().and_then(|actions| {
            actions
                .choices(area)
                .iter()
                .position(|&rect| layout::contains(rect, x, y))
        });
        if let Some(choice) = choice {
            self.run_gallery_action(choice)
        } else {
            if matches!(self.gallery.actions, Some(GalleryActions::Menu { .. })) {
                self.dismiss_gallery_actions();
            }
            Ok(())
        }
    }

    pub(super) fn hover_gallery_actions(&mut self, x: i32, y: i32) -> bool {
        let area = layout::bounds(self.window);
        let Some(actions @ GalleryActions::Menu { .. }) = &mut self.gallery.actions else {
            return false;
        };
        let hover = actions
            .choices(area)
            .iter()
            .position(|&rect| layout::contains(rect, x, y));
        if let GalleryActions::Menu { choice, .. } = actions
            && *choice != hover
        {
            *choice = hover;
            return true;
        }
        false
    }

    fn gallery_action_key(&mut self, key: u16) -> Result<()> {
        match key {
            VK_ESCAPE => self.dismiss_gallery_actions(),
            VK_RETURN | VK_SPACE => {
                let choice = match self.gallery.actions.as_ref() {
                    Some(GalleryActions::Menu { choice, .. }) => *choice,
                    Some(GalleryActions::Confirm { choice, .. }) => Some(*choice),
                    None => None,
                };
                if let Some(choice) = choice {
                    self.run_gallery_action(choice)?;
                }
            }
            VK_DOWN | VK_UP | VK_LEFT | VK_RIGHT | VK_TAB => match &mut self.gallery.actions {
                Some(GalleryActions::Menu { choice, target, .. }) => {
                    *choice = Some(if matches!(target, MenuTarget::Album(_)) {
                        0
                    } else {
                        choice.map_or(usize::from(key == VK_UP), |choice| 1 - choice)
                    });
                }
                Some(GalleryActions::Confirm { choice, .. }) => *choice = 1 - *choice,
                None => {}
            },
            _ => {}
        }
        Ok(())
    }

    fn run_gallery_action(&mut self, choice: usize) -> Result<()> {
        match self.gallery.actions.take() {
            Some(GalleryActions::Menu { target, .. }) => match target {
                MenuTarget::Photo { id, in_trash } => match (in_trash, choice) {
                    (true, 0) => self.remove_photos(vec![id], RemovePhoto::Restore)?,
                    (false, 0) => self.export_photos(vec![id])?,
                    (_, 1) => self.ask_to_delete(vec![id]),
                    _ => {}
                },
                MenuTarget::Album(name) => {
                    if name.is_empty() {
                        self.gallery.removing_main = true;
                        self.gallery.album_page = 0;
                        self.load_album_covers();
                        self.page(Screen::MovePhotos,"Choose the replacement default album. Main Album photos will move there; no photos will be deleted.");
                        return Ok(());
                    }
                    let label = Zeroizing::new(format!("“{}”", name.as_str()));
                    self.gallery.actions = Some(GalleryActions::Confirm {
                        target: DeleteTarget::Album(name),
                        label,
                        choice: 0,
                        remove_backup: false,
                    });
                }
            },
            Some(GalleryActions::Confirm {
                target,
                remove_backup,
                ..
            }) if choice == 1 => match target {
                DeleteTarget::Photos { ids, permanent } => {
                    let action = if permanent {
                        RemovePhoto::Purge
                    } else {
                        RemovePhoto::Trash
                    };
                    if permanent && remove_backup {
                        self.store.queue_backup_removals(&ids)?;
                    }
                    self.remove_photos(ids, action)?;
                    if permanent && remove_backup {
                        self.remove_queued_cloud_backups()?;
                    }
                }
                DeleteTarget::Album(name) => self.delete_empty_album(&name)?,
                DeleteTarget::MainAlbum(name) => {
                    let catalog = self.store.remove_main_album(&name)?;
                    self.set_album_catalog(catalog);
                    self.open_library("Main Album removed. The selected album is now the default for new imports.")?;
                }
            },
            _ => {}
        }
        Ok(())
    }

    pub(super) fn paint_gallery_actions(&self, dc: HDC) {
        let Some(actions) = &self.gallery.actions else {
            return;
        };
        let area = layout::bounds(self.window);
        let rect = actions.bounds(area);
        let [first, second] = actions.choices(area);
        theme::card(dc, &rect, false, false);
        match actions {
            GalleryActions::Menu { target, choice, .. } => {
                let (first_label, second_label) = match target {
                    MenuTarget::Photo { in_trash: true, .. } => {
                        ("Restore", Some("Delete permanently"))
                    }
                    MenuTarget::Photo { .. } => ("Export original…", Some("Delete")),
                    MenuTarget::Album(name) => (
                        if name.is_empty() {
                            "Remove Main Album"
                        } else {
                            "Delete album"
                        },
                        None,
                    ),
                };
                theme::action_row(dc, first, first_label, *choice == Some(0));
                if let Some(label) = second_label {
                    theme::action_row(dc, second, label, *choice == Some(1));
                }
            }
            GalleryActions::Confirm {
                target,
                label,
                choice,
                remove_backup,
            } => {
                let (title, explanation, button) = match target {
                    DeleteTarget::Photos {
                        permanent: true, ..
                    } => (
                        "Delete permanently?",
                        "Local deletion cannot be undone. Drive removal is optional.",
                        "Delete permanently",
                    ),
                    DeleteTarget::Photos { ids, .. } => (
                        if ids.len() == 1 {
                            "Delete photo?"
                        } else {
                            "Delete photos?"
                        },
                        "Moved to Trash and recoverable for 30 days.",
                        "Delete",
                    ),
                    DeleteTarget::MainAlbum(_) => (
                        "Remove Main Album?",
                        "Photos move to this album; new imports use it.",
                        "Remove album",
                    ),
                    DeleteTarget::Album(_) => (
                        "Delete empty album?",
                        "Restored photos use the current default album.",
                        "Delete album",
                    ),
                };
                let line = |top, height| layout::rect(rect.left + 8, rect.top + top, 424, height);
                theme::album_label(dc, line(9, 28), title, false);
                theme::album_label(dc, line(40, 24), label, false);
                theme::album_label(dc, line(68, 25), explanation, true);
                if matches!(
                    target,
                    DeleteTarget::Photos {
                        permanent: true,
                        ..
                    }
                ) {
                    theme::album_label(
                        dc,
                        line(100, 32),
                        if *remove_backup {
                            "☑ Also remove the Google Drive backup"
                        } else {
                            "☐ Also remove the Google Drive backup"
                        },
                        false,
                    );
                }
                theme::action_button(dc, first, "Cancel", *choice == 0, false);
                theme::action_button(dc, second, button, *choice == 1, true);
            }
        }
    }

    fn delete_empty_album(&mut self, name: &str) -> Result<()> {
        let catalog = self.store.delete_empty_album(name)?;
        self.set_album_catalog(catalog);
        self.gallery.clear_tile_focus();
        match self.flow.screen {
            Screen::Albums => {
                self.gallery.album_page = self.gallery.album_page.min(self.gallery.max_album_row());
                self.load_album_covers();
            }
            Screen::Photos => self.refresh_photos(),
            _ => {}
        }
        self.render();
        text(self.status, "Album deleted.");
        Ok(())
    }

    fn activate_tile(&mut self, slot: usize) -> Result<()> {
        if !matches!(self.flow.screen, Screen::Photos | Screen::Trash) {
            let index = if self.flow.screen == Screen::Albums {
                self.gallery.first_album() + slot
            } else {
                self.gallery.album_page * ALBUM_PAGE + slot
            };
            if index >= self.gallery.album_count() {
                return Ok(());
            }
            let album = self.gallery.album_tile(index);
            if self.flow.screen == Screen::MovePhotos && self.gallery.removing_main {
                if let Album::Custom(row) = album {
                    let name = Zeroizing::new(self.gallery.catalog.names()[row].clone());
                    self.gallery.actions = Some(GalleryActions::Confirm {
                        label: Zeroizing::new(format!("Move photos to “{}”", name.as_str())),
                        target: DeleteTarget::MainAlbum(name),
                        choice: 0,
                        remove_backup: false,
                    });
                }
                return Ok(());
            }
            if self.flow.screen == Screen::MovePhotos {
                let objects: Vec<_> = self.gallery.selection.iter().cloned().collect();
                let destination = if let Album::Custom(index) = album {
                    let name = &self.gallery.catalog.names()[index];
                    let catalog = self.store.move_to_named_album(&objects, name)?;
                    let index = catalog.album_index(name).ok_or(VaultError::AlbumNotFound)?;
                    self.set_album_catalog(catalog);
                    Album::Custom(index)
                } else {
                    let catalog = self.store.move_to_album(&objects, None)?;
                    self.set_album_catalog(catalog);
                    album
                };
                self.open_album(destination);
                text(
                    self.status,
                    &format!(
                        "{} photos moved to {}.",
                        objects.len(),
                        destination.name(&self.gallery.catalog)
                    ),
                );
            } else {
                self.open_album(album);
            }
        } else {
            let index = self.gallery.first_index() + slot;
            let Some(id) = self.gallery.ids.get(index) else {
                return Ok(());
            };
            if self.gallery.selecting {
                if !self.gallery.selection.remove(id) {
                    self.gallery.selection.insert(id.clone());
                }
                self.render();
                self.photo_status();
            } else {
                self.view_photo(index)?;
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
        self.import_paths(paths)
    }

    pub(super) fn accepts_import(&self) -> bool {
        matches!(self.flow.screen, Screen::Albums | Screen::Photos)
            && !self.shared_busy()
            && !self.gallery.busy()
            && !self.gallery.actions_open()
    }

    pub(super) fn import_paths(&mut self, paths: Vec<PathBuf>) -> Result<()> {
        if paths.is_empty() || !self.accepts_import() {
            return Ok(());
        }
        self.activity();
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
        self.gallery.images.plan(self.window, Vec::new());
        self.gallery.import = Some(Import {
            paths: paths.into(),
            target: self
                .gallery
                .album
                .slot()
                .map(|index| Zeroizing::new(self.gallery.catalog.names()[index].clone())),
            added: Vec::new(),
            failed: 0,
            total,
            decoding: None,
        });
        self.render();
        text(self.status, &format!("Importing {total} photos…"));
        Ok(())
    }

    pub(super) fn tick_import(&mut self) -> Result<bool> {
        let Some(import) = &mut self.gallery.import else {
            return Ok(false);
        };
        if let Some(job) = &import.decoding {
            let Some(result) = job.poll() else {
                return Ok(false);
            };
            import.decoding = None;
            let result = result.and_then(|(name, bytes)| self.store.import(&name, &bytes));
            match result {
                Ok(id) => import.added.push(id),
                Err(VaultError::Locked) => return Err(VaultError::Locked),
                Err(_) => import.failed += 1,
            }
            text(
                self.status,
                &format!(
                    "Importing photos | {} of {}",
                    import.total - import.paths.len(),
                    import.total
                ),
            );
            return Ok(true);
        }
        if let Some(path) = import.paths.pop_front() {
            import.decoding = Some(thumbnails::Background::start(move || {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or(VaultError::InvalidFormat)?
                    .to_owned();
                let bytes = Zeroizing::new(read_bounded(&path, MAX_MEDIA)?);
                let _wipe = Zeroizing::new(decode(&bytes)?.into_bytes());
                Ok((name, bytes))
            }));
            return Ok(false);
        }
        let import = self.gallery.import.take().unwrap();
        let assigned = match import.target.as_ref() {
            Some(target) if !import.added.is_empty() => self
                .store
                .move_to_named_album(&import.added, target)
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
            " Photos were saved in the default album because the album update failed."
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
                "Import stopped when Slate locked. {} saved photos are in this vault.",
                import.added.len()
            )
        })
    }

    fn view_photo(&mut self, index: usize) -> Result<()> {
        let id = self.gallery.ids[index].clone();
        let mut preview = None;
        for limit in [320, 160, 96] {
            let key = self.image_key(&id, limit);
            if let Some(image) = self.gallery.images.get(&key) {
                preview = Some(image);
                break;
            }
        }
        let full_key = self.image_key(&id, MAX_IMAGE_EDGE);
        let loading = !self.gallery.images.failed(&full_key);
        let has_preview = preview.is_some();
        let picture = preview.unwrap_or_else(|| Rc::new(Picture::placeholder()));
        self.gallery.viewer = Some(Viewer {
            index,
            picture,
            loading,
            has_preview,
            full_size: false,
            zoom: None,
            pan: (0, 0),
            drag: None,
            pressed_on_photo: false,
        });
        let key = self.image_key(&id, MAX_IMAGE_EDGE);
        self.gallery.images.plan(self.window, vec![key]);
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
        self.gallery.removing_main = false;
        self.gallery.leave_fullscreen(self.window);
        if let Some(viewer) = self.gallery.viewer.take() {
            self.gallery.page =
                (viewer.index / self.gallery.columns.max(1)).min(self.gallery.max_row());
        }
        self.load_tiles();
        self.page(self.gallery.photo_screen(), "");
        self.photo_status();
    }

    fn zoom_photo(&mut self, id: usize) {
        if self.gallery.viewer.as_ref().is_some_and(|v| !v.has_preview) {
            return;
        }
        self.change_zoom(
            match id {
                22 => 0.8,
                23 => 1.25,
                _ => 0.0,
            },
            None,
        );
    }

    fn change_zoom(&mut self, factor: f64, anchor: Option<(i32, i32)>) {
        if self.gallery.viewer.as_ref().is_some_and(|v| !v.has_preview) {
            return;
        }
        let viewport = viewer_viewport(self.window, self.gallery.fullscreen());
        if let Some(viewer) = &mut self.gallery.viewer {
            let fit = viewer.fit_scale(viewport);
            let zoom = (viewer.zoom.unwrap_or(fit) * factor).clamp(fit.min(2.0), fit.max(MAX_ZOOM));
            let zoom = (factor != 0.0 && (zoom - fit).abs() > 1e-8).then_some(zoom);
            viewer.zoom_at(viewport, zoom, anchor);
        }
        self.render();
    }

    pub(super) fn double_click_photo(&mut self, x: i32, y: i32) -> bool {
        if self.gallery.viewer.as_ref().is_some_and(|v| !v.has_preview) {
            return false;
        }
        if self.gallery.actions_open() {
            return false;
        }
        let Some(viewer) = &mut self.gallery.viewer else {
            return false;
        };
        let viewport = viewer_viewport(self.window, self.gallery.fullscreen.is_some());
        if !std::mem::take(&mut viewer.pressed_on_photo) || !viewer.hit_test(viewport, x, y) {
            return false;
        }
        viewer.zoom_at(viewport, viewer.next_preset(viewport), Some((x, y)));
        self.activity();
        self.render();
        true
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
        let area = viewer_viewport(window, self.gallery.fullscreen());
        if let Some(viewer) = &mut self.gallery.viewer {
            viewer.clamp_pan(area);
        }
        self.render();
    }

    pub(super) fn resize_viewer(&mut self) {
        let area = viewer_viewport(self.window, self.gallery.fullscreen());
        if let Some(viewer) = &mut self.gallery.viewer {
            viewer.clamp_pan(area);
        }
    }

    pub(super) fn navigation_key(&mut self, key: u16) -> Result<bool> {
        if key == VK_ESCAPE && self.gallery.reorder.is_some() {
            self.end_drag();
            return Ok(true);
        }
        if self.shared_busy() || self.cloud_removal_busy() {
            return Ok(true);
        }
        if self.gallery.actions_open() {
            self.gallery_action_key(key)?;
            return Ok(true);
        }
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
            VK_DELETE => {
                if let Some(viewer) = &self.gallery.viewer {
                    self.ask_to_delete(vec![self.gallery.ids[viewer.index].clone()]);
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn grid_key(&mut self, key: u16) -> Result<bool> {
        let screen = self.flow.screen;
        if key == VK_DELETE
            && matches!(screen, Screen::Photos | Screen::Trash)
            && !self.gallery.busy()
        {
            let ids = if self.gallery.selecting {
                self.selected_ids()
            } else {
                self.gallery
                    .focused_tile
                    .filter(|_| unsafe { GetFocus() } == self.window)
                    .and_then(|slot| self.gallery.ids.get(self.gallery.first_index() + slot))
                    .cloned()
                    .into_iter()
                    .collect()
            };
            self.ask_to_delete(ids);
            return Ok(true);
        }
        if self.gallery.busy()
            || self.cloud_removal_busy()
            || !matches!(
                screen,
                Screen::Albums | Screen::Photos | Screen::Trash | Screen::MovePhotos
            )
        {
            return Ok(false);
        }
        if key == VK_ESCAPE {
            match screen {
                Screen::MovePhotos => self.back_to_photos(),
                Screen::Photos | Screen::Trash if self.gallery.selecting => {
                    self.gallery_command(18)?
                }
                Screen::Photos | Screen::Trash => self.gallery_command(17)?,
                _ => return Ok(false),
            }
            return Ok(true);
        }
        let (page, total) = self.gallery.grid_size(screen);
        let page_size = self.gallery.page_size(screen);
        let columns = if matches!(screen, Screen::Photos | Screen::Trash) {
            self.gallery.columns.max(1) as isize
        } else if screen == Screen::Albums {
            self.gallery.album_columns.max(1) as isize
        } else {
            3
        };
        let start = if matches!(screen, Screen::Photos | Screen::Trash) {
            self.gallery.first_index()
        } else if screen == Screen::Albums {
            self.gallery.first_album()
        } else {
            page * page_size
        };
        let count = total.saturating_sub(start).min(page_size);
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
        if let Some(slot) = current {
            let target = (start + slot)
                .saturating_add_signed(offset)
                .min(total.saturating_sub(1));
            if target < start || target >= start + page_size {
                let backwards = target < start;
                if screen == Screen::Albums {
                    self.scroll_album_rows(if backwards { -1 } else { 1 });
                } else if matches!(screen, Screen::Photos | Screen::Trash) {
                    self.scroll_photo_rows(if backwards { -1 } else { 1 });
                } else {
                    self.step_page(!backwards);
                }
                let first = if screen == Screen::Albums {
                    self.gallery.first_album()
                } else if screen == Screen::MovePhotos {
                    self.gallery.album_page * ALBUM_PAGE
                } else {
                    self.gallery.first_index()
                };
                self.gallery.focused_tile = Some(target.saturating_sub(first));
                unsafe {
                    SetFocus(self.window);
                }
                return Ok(true);
            }
        }
        self.gallery.focused_tile =
            Some(current.map_or(0, |slot| slot.saturating_add_signed(offset).min(count - 1)));
        unsafe {
            SetFocus(self.window);
        }
        Ok(true)
    }

    fn scroll_album_rows(&mut self, delta: isize) {
        let next = self
            .gallery
            .album_page
            .saturating_add_signed(delta)
            .min(self.gallery.max_album_row());
        if next != self.gallery.album_page {
            self.gallery.album_page = next;
            self.gallery.clear_tile_focus();
            self.load_album_covers();
        }
    }
    fn scroll_photo_rows(&mut self, delta: isize) {
        let next = self
            .gallery
            .page
            .saturating_add_signed(delta)
            .min(self.gallery.max_row());
        if next != self.gallery.page {
            self.gallery.page = next;
            self.gallery.clear_tile_focus();
            self.load_tiles();
        }
    }
    pub(super) fn resize_photo_grid(&mut self) {
        if self.flow.screen == Screen::Albums {
            let (cols, count, _, _) =
                photo_geometry(layout::bounds(self.window), self.gallery_view);
            if self.gallery.album_columns != cols || self.gallery.album_visible != count {
                self.load_album_covers();
            }
        }
        if matches!(self.flow.screen, Screen::Photos | Screen::Trash) {
            let (cols, count, _, _) =
                photo_geometry(layout::bounds(self.window), self.gallery_view);
            if self.gallery.columns != cols || self.gallery.visible != count {
                self.load_tiles();
            }
        }
    }
    pub(super) fn photo_view_command(&mut self, id: usize) {
        match id {
            80 => self.gallery_view.list = !self.gallery_view.list,
            81 => self.gallery_view.hidden = !self.gallery_view.hidden,
            _ => return,
        }
        self.save_photo_view();
    }
    fn save_photo_view(&mut self) {
        let view = self.gallery_view;
        let _ = fs::write(
            self.root.join("gallery-view"),
            format!(
                "{} {} {}",
                if view.list { "list" } else { "grid" },
                if view.hidden { "hidden" } else { "visible" },
                view.size
            ),
        );
        if self.flow.screen == Screen::Albums {
            self.load_album_covers();
        } else if matches!(self.flow.screen, Screen::Photos | Screen::Trash) {
            self.load_tiles();
        }
        self.render();
        unsafe {
            InvalidateRect(self.window, std::ptr::null(), 1);
        }
    }
    pub(super) fn click_photo_view_slider(&mut self, x: i32, y: i32) -> bool {
        if !matches!(
            self.flow.screen,
            Screen::Photos | Screen::Trash | Screen::Albums
        ) || self.gallery_view.list
            || self.gallery.busy()
            || self.gallery.actions_open()
        {
            return false;
        }
        let end = (layout::bounds(self.window).right - 350).max(layout::CONTENT + 100);
        let start = layout::CONTENT + 70;
        if x < start || x > end || !(108..140).contains(&y) {
            return false;
        }
        self.gallery_view.size = (112 + (x - start) * 208 / (end - start).max(1)).clamp(112, 320);
        self.save_photo_view();
        true
    }
    fn paint_photo_view_toolbar(&self, dc: HDC, area: RECT) {
        theme::preference_text(
            dc,
            layout::rect(layout::CONTENT + 4, 111, 65, 28),
            "Size",
            true,
        );
        if !self.gallery_view.list {
            let start = layout::CONTENT + 70;
            let end = (area.right - 350).max(start + 30);
            theme::card(dc, &layout::rect(start, 122, end - start, 4), false, false);
            let knob = start + (self.gallery_view.size - 112) * (end - start) / 208;
            theme::card(dc, &layout::rect(knob - 5, 112, 10, 24), true, false);
        }
    }
    pub(super) fn wheel(&mut self, delta: i16, screen_x: i32, screen_y: i32) -> bool {
        if matches!(
            self.flow.screen,
            Screen::Photos | Screen::Trash | Screen::Albums
        ) && !self.gallery.actions_open()
            && !self.gallery.busy()
        {
            self.gallery.wheel_delta += i32::from(delta);
            let rows = self.gallery.wheel_delta / 120;
            self.gallery.wheel_delta %= 120;
            if rows != 0 {
                if self.flow.screen == Screen::Albums {
                    self.scroll_album_rows(-(rows as isize));
                } else {
                    self.scroll_photo_rows(-(rows as isize));
                }
            }
            return true;
        }
        if self.flow.screen == Screen::MovePhotos
            && !self.gallery.actions_open()
            && !self.gallery.busy()
            && delta != 0
        {
            self.step_page(delta < 0);
            return true;
        }
        if self.flow.screen == Screen::Viewer && !self.gallery.actions_open() && delta != 0 {
            let mut cursor = POINT {
                x: screen_x,
                y: screen_y,
            };
            unsafe {
                ScreenToClient(self.window, &mut cursor);
            }
            let factor = 1.15_f64.powf(f64::from(delta) / f64::from(WHEEL_DELTA));
            self.change_zoom(factor, Some((cursor.x, cursor.y)));
            true
        } else {
            false
        }
    }

    pub(super) fn begin_drag(&mut self, x: i32, y: i32) -> bool {
        if self.flow.screen == Screen::Photos && !self.gallery.selecting && !self.gallery.busy() {
            let area = layout::bounds(self.window);
            if let Some(slot) = (0..self.gallery.visible)
                .find(|slot| layout::contains(self.gallery.tile(area, *slot, Screen::Photos), x, y))
                && let Some(id) = self
                    .gallery
                    .ids
                    .get(self.gallery.first_index() + slot)
                    .cloned()
            {
                let preview = self.gallery.images.get(&self.image_key(&id, 320));
                self.gallery.reorder = Some(ReorderDrag {
                    preview,
                    id,
                    start: (x, y),
                    cursor: (x, y),
                    moved: false,
                    scrolled: Instant::now(),
                });
                unsafe {
                    SetCapture(self.window);
                }
                return true;
            }
        }
        let Some(viewer) = &mut self.gallery.viewer else {
            return false;
        };
        let viewport = viewer_viewport(self.window, self.gallery.fullscreen.is_some());
        viewer.pressed_on_photo = viewer.hit_test(viewport, x, y);
        if !viewer.can_pan(viewport) {
            return false;
        }
        viewer.drag = Some((x, y));
        unsafe {
            SetCapture(self.window);
        }
        true
    }

    pub(super) fn drag_photo(&mut self, x: i32, y: i32) -> bool {
        if let Some(drag) = &mut self.gallery.reorder {
            drag.cursor = (x, y);
            drag.moved |= (x - drag.start.0).abs() + (y - drag.start.1).abs() > 8;
            if drag.moved {
                text(
                    self.status,
                    "Release at the blue insertion marker to move this photo.",
                );
            }
            return drag.moved;
        }
        if let Some(viewer) = &mut self.gallery.viewer
            && let Some(last) = viewer.drag.as_mut()
        {
            viewer.pan.0 += x - last.0;
            viewer.pan.1 += y - last.1;
            *last = (x, y);
            viewer.clamp_pan(viewer_viewport(
                self.window,
                self.gallery.fullscreen.is_some(),
            ));
            return true;
        }
        false
    }

    pub(super) fn finish_reorder(&mut self, x: i32, y: i32) -> Result<bool> {
        let Some(ReorderDrag { id, moved, .. }) = self.gallery.reorder.take() else {
            return Ok(false);
        };
        if !moved {
            return Ok(false);
        }
        let area = layout::bounds(self.window);
        if let Some(slot) = insertion_slot(
            area,
            self.gallery.view,
            self.gallery
                .ids
                .len()
                .saturating_sub(self.gallery.first_index()),
            x,
            y,
        ) {
            let target =
                insertion_target(&self.gallery.ids, &id, self.gallery.first_index() + slot);
            self.store
                .reorder_photo(&id, &target, matches!(self.gallery.album, Album::All))?;
            self.gallery.catalog = self.store.albums()?;
            self.refresh_photos();
            text(
                self.status,
                "Photo order saved. Upload local changes to share this order.",
            );
        }
        Ok(true)
    }
    pub(super) fn tick_reorder(&mut self) {
        let area = layout::bounds(self.window);
        let Some(drag) = &mut self.gallery.reorder else {
            return;
        };
        if !drag.moved
            || drag.scrolled.elapsed() < std::time::Duration::from_millis(150)
            || drag.cursor.0 < layout::CONTENT
            || drag.cursor.0 >= area.right
        {
            return;
        }
        let previous = self.gallery.page;
        if (152..188).contains(&drag.cursor.1) {
            self.gallery.page = self.gallery.page.saturating_sub(1);
        } else if drag.cursor.1 >= area.bottom - 90 && drag.cursor.1 < area.bottom - 48 {
            self.gallery.page += 1;
        }
        drag.scrolled = Instant::now();
        self.gallery.page = self.gallery.page.min(self.gallery.max_row());
        if previous != self.gallery.page {
            self.load_tiles();
            unsafe {
                InvalidateRect(self.window, std::ptr::null(), 0);
            }
        }
    }
    pub(super) fn paint_reorder(&self, dc: HDC) {
        if self.flow.screen != Screen::Photos {
            return;
        }
        let Some(drag) = &self.gallery.reorder else {
            return;
        };
        if !drag.moved {
            return;
        }
        let area = layout::bounds(self.window);
        if let Some(slot) = insertion_slot(
            area,
            self.gallery.view,
            self.gallery
                .ids
                .len()
                .saturating_sub(self.gallery.first_index()),
            drag.cursor.0,
            drag.cursor.1,
        ) {
            let count = self
                .gallery
                .ids
                .len()
                .saturating_sub(self.gallery.first_index())
                .min(self.gallery.visible);
            let tile = self.gallery.tile(area, slot.min(count - 1), Screen::Photos);
            let marker = if self.gallery.view.list {
                layout::rect(
                    tile.left,
                    if slot == count {
                        tile.bottom + 5
                    } else {
                        tile.top - 7
                    },
                    tile.right - tile.left,
                    4,
                )
            } else {
                layout::rect(
                    if slot == count {
                        tile.right + 5
                    } else {
                        tile.left - 7
                    },
                    tile.top,
                    4,
                    tile.bottom - tile.top,
                )
            };
            theme::insertion_marker(dc, marker);
        }
        let preview = layout::rect(
            (drag.cursor.0 + 18).clamp(layout::CONTENT, (area.right - 150).max(layout::CONTENT)),
            (drag.cursor.1 + 18).clamp(152, (area.bottom - 158).max(152)),
            140,
            100,
        );
        theme::card(dc, &preview, true, true);
        if !self.gallery.view.hidden {
            if let Some(picture) = &drag.preview {
                picture.paint(
                    dc,
                    layout::rect(preview.left + 4, preview.top + 4, 132, 92),
                    1.0,
                    (0, 0),
                );
            } else {
                theme::caption(dc, preview, "Moving photo");
            }
        } else {
            theme::backup_placeholder(dc, preview);
        }
    }
    pub(super) fn end_drag(&mut self) {
        if self.gallery.reorder.take().is_some() {
            unsafe {
                InvalidateRect(self.window, std::ptr::null(), 0);
            }
        }
        if let Some(viewer) = &mut self.gallery.viewer {
            viewer.drag = None;
        }
        unsafe {
            if GetCapture() == self.window {
                ReleaseCapture();
            }
        }
    }

    pub(super) fn paint_gallery(&self, dc: HDC, dirty: RECT) {
        let area = layout::bounds(self.window);
        if self.flow.screen == Screen::Duplicates {
            self.paint_duplicates(dc, area);
            return;
        }
        if matches!(
            self.flow.screen,
            Screen::Photos | Screen::Trash | Screen::Albums
        ) {
            self.paint_photo_view_toolbar(dc, area);
        }
        let gallery = &self.gallery;
        if self.flow.screen == Screen::Viewer {
            if let Some(viewer) = &gallery.viewer {
                let footer_width = area.right - 24;
                let viewport = viewer_viewport(self.window, gallery.fullscreen());
                let area = viewport.area;
                if viewer.has_preview {
                    viewer
                        .picture
                        .paint(dc, area, viewer.relative_zoom(viewport), viewer.pan);
                } else {
                    theme::caption(
                        dc,
                        layout::rect(
                            area.left,
                            (area.top + area.bottom) / 2 - 16,
                            area.right - area.left,
                            32,
                        ),
                        if viewer.loading {
                            "Loading photo…"
                        } else {
                            "Could not open this photo"
                        },
                    );
                }
                let zoom = if viewer.has_preview {
                    viewer.zoom_label(viewport)
                } else {
                    "Loading…".into()
                };
                let (width, height) = viewer.picture.original;
                let resolution = if viewer.has_preview {
                    format!("{width} × {height} px")
                } else {
                    "Resolution pending".into()
                };
                let backup = self.backup.status(&gallery.ids[viewer.index]).label();
                let loading = if viewer.loading {
                    " · Loading full image…"
                } else if !viewer.full_size {
                    " · Preview only"
                } else {
                    ""
                };
                let position = if gallery.fullscreen() {
                    format!("{} / {}   ·   ", viewer.index + 1, gallery.ids.len())
                } else {
                    String::new()
                };
                let escape = if gallery.fullscreen() {
                    "Esc: exit fullscreen"
                } else {
                    "Esc: gallery"
                };
                theme::caption(
                    dc,
                    layout::rect(12, area.bottom + 1, footer_width, 24),
                    &format!("{position}{resolution}   ·   {zoom}   ·   {backup}{loading}"),
                );
                theme::caption(
                    dc,
                    layout::rect(12, area.bottom + 25, footer_width, 24),
                    &format!(
                        "Double-click or wheel: zoom   ·   Drag: pan   ·   ← / →: browse   ·   {escape}"
                    ),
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
                        if gallery.in_trash {
                            "Trash is empty"
                        } else {
                            "No photos here yet"
                        },
                    );
                    theme::caption(
                        dc,
                        RECT {
                            left: layout::CONTENT,
                            top: middle,
                            bottom: middle + 28,
                            ..area
                        },
                        if gallery.in_trash {
                            "Deleted photos are kept here for 30 days."
                        } else {
                            "Drop photos here or choose + Add photos."
                        },
                    );
                }
                for (slot, picture) in gallery.tiles.iter().enumerate() {
                    let index = gallery.first_index() + slot;
                    let tile = self.gallery.tile(area, slot, self.flow.screen);
                    if !intersects(tile, dirty) {
                        continue;
                    }
                    let selected = gallery.selection.contains(&gallery.ids[index])
                        || gallery
                            .reorder
                            .as_ref()
                            .is_some_and(|drag| drag.moved && drag.id == gallery.ids[index]);
                    let focused =
                        gallery.focused_tile == Some(slot) && unsafe { GetFocus() } == self.window;
                    theme::card(dc, &tile, selected, focused);
                    let preview = if gallery.view.list {
                        layout::rect(tile.left + 6, tile.top + 6, 52, 52)
                    } else {
                        layout::rect(
                            tile.left + 5,
                            tile.top + 5,
                            tile.right - tile.left - 10,
                            tile.bottom - tile.top - 35,
                        )
                    };
                    if gallery.view.hidden {
                        theme::backup_placeholder(dc, preview);
                    } else if let Some(picture) = picture {
                        picture.paint(dc, preview, 1.0, (0, 0));
                    }
                    if !gallery.view.list {
                        theme::backup_badge(dc, tile, self.backup.status(&gallery.ids[index]));
                    }
                    let name = picture.as_ref().map_or(
                        if gallery.view.hidden {
                            "Photo (preview hidden)"
                        } else if self.gallery.images.failed(&self.image_key(
                            &gallery.ids[index],
                            if gallery.view.list {
                                96
                            } else if gallery.view.size <= 160 {
                                160
                            } else {
                                320
                            },
                        )) {
                            "Preview unavailable"
                        } else {
                            "Loading preview…"
                        },
                        |photo| photo.name.as_str(),
                    );
                    let label = Zeroizing::new(if gallery.selecting {
                        format!("{} {name}", if selected { "✓" } else { "□" })
                    } else {
                        name.to_owned()
                    });
                    if gallery.view.list {
                        theme::preference_text(
                            dc,
                            layout::rect(
                                tile.left + 76,
                                tile.top + 18,
                                tile.right - tile.left - 84,
                                30,
                            ),
                            &label,
                            false,
                        );
                    } else {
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
            }
            Screen::Albums | Screen::MovePhotos => {
                let count = gallery.album_count();
                let first = if self.flow.screen == Screen::Albums {
                    gallery.first_album()
                } else {
                    gallery.album_page * ALBUM_PAGE
                };
                let visible = gallery.page_size(self.flow.screen);
                for index in (first..count).take(visible) {
                    let album = self.gallery.album_tile(index);
                    let slot = index - first;
                    let tile = self.gallery.tile(area, slot, self.flow.screen);
                    if !intersects(tile, dirty) {
                        continue;
                    }
                    let count = gallery.album_photo_count(album);
                    let focused =
                        gallery.focused_tile == Some(slot) && unsafe { GetFocus() } == self.window;
                    theme::card(dc, &tile, false, focused);
                    let cover = if self.flow.screen == Screen::Albums {
                        gallery.tiles.get(slot).and_then(Option::as_ref)
                    } else {
                        None
                    };
                    if gallery.view.list && self.flow.screen == Screen::Albums {
                        let preview = layout::rect(tile.left + 6, tile.top + 6, 52, 52);
                        if let Some(picture) = cover {
                            picture.paint(dc, preview, 1.0, (0, 0));
                        } else {
                            theme::backup_placeholder(dc, preview);
                        }
                        theme::preference_text(
                            dc,
                            layout::rect(
                                tile.left + 76,
                                tile.top + 6,
                                tile.right - tile.left - 84,
                                26,
                            ),
                            album.name(&gallery.catalog),
                            false,
                        );
                        theme::preference_text(
                            dc,
                            layout::rect(
                                tile.left + 76,
                                tile.top + 32,
                                tile.right - tile.left - 84,
                                24,
                            ),
                            &format!("{count} photos"),
                            true,
                        );
                        continue;
                    }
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
            || matches!(self.flow.screen, Screen::Photos | Screen::Trash) && gallery.has_photos()
        {
            let hint = if gallery.selecting
                && matches!(self.flow.screen, Screen::Photos | Screen::Trash)
            {
                "Space: select  ·  Esc: cancel"
            } else if self.accepts_import() {
                "Drop photos to import  ·  Enter to open"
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

fn viewer_viewport(window: HWND, fullscreen: bool) -> Viewport {
    Viewport {
        area: layout::viewer(layout::bounds(window), fullscreen),
        pixel_ratio: layout::physical_pixel_ratio(window),
    }
}

fn export_path(window: HWND, name: &str) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let safe_name = std::path::Path::new(name).file_name()?.to_str()?;
    let mut path = Zeroizing::new(vec![0u16; 32768]);
    let encoded: Vec<u16> = safe_name.encode_utf16().collect();
    if encoded.len() >= path.len() {
        return None;
    }
    path[..encoded.len()].copy_from_slice(&encoded);
    let filter = wide("Original photo\0*.*\0\0");
    let mut dialog: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    dialog.hwndOwner = window;
    dialog.lpstrFilter = filter.as_ptr();
    dialog.lpstrFile = path.as_mut_ptr();
    dialog.nMaxFile = path.len() as u32;
    dialog.Flags = OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if unsafe { GetSaveFileNameW(&mut dialog) } == 0 {
        return None;
    }
    let end = path.iter().position(|&unit| unit == 0)?;
    Some(std::path::PathBuf::from(std::ffi::OsString::from_wide(
        &path[..end],
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drag_insertion_handles_tile_halves_gaps_partial_rows_and_list_rows() {
        let area = layout::rect(0, 0, 1100, 800);
        let view = ViewPreferences::default();
        let (cols, _, width, height) = photo_geometry(area, view);
        let x = layout::CONTENT;
        assert_eq!(insertion_slot(area, view, cols + 1, x + 4, 160), Some(0));
        assert_eq!(
            insertion_slot(area, view, cols + 1, x + width - 4, 160),
            Some(1)
        );
        assert_eq!(
            insertion_slot(area, view, cols + 1, x + width + 7, 160),
            Some(1)
        );
        assert_eq!(
            insertion_slot(area, view, cols + 1, x + width + 20, 152 + height + 30),
            Some(cols + 1)
        );
        assert_eq!(insertion_slot(area, view, cols + 1, x - 1, 160), None);
        assert_eq!(insertion_slot(area, view, cols + 1, x + 4, 120), None);
        let list = ViewPreferences { list: true, ..view };
        assert_eq!(insertion_slot(area, list, 3, x + 80, 160), Some(0));
        assert_eq!(insertion_slot(area, list, 3, x + 80, 210), Some(1));
        let ids = ["a", "b", "c", "d"].map(String::from);
        assert_eq!(insertion_target(&ids, "b", 3), "d");
        assert_eq!(insertion_target(&ids, "d", 1), "b");
        assert_eq!(insertion_target(&ids, "b", 1), "c");
        assert_eq!(insertion_target(&ids, "a", 4), "");
    }

    fn test_viewer() -> Viewer {
        Viewer {
            index: 0,
            loading: false,
            has_preview: true,
            full_size: true,
            picture: Rc::new(Picture {
                name: Zeroizing::new(String::new()),
                pixels: Zeroizing::new(Vec::new()),
                width: 500,
                height: 500,
                original: (500, 500),
            }),
            zoom: None,
            pan: (0, 0),
            drag: None,
            pressed_on_photo: false,
        }
    }

    #[test]
    fn preview_to_full_image_preserves_geometry_at_high_zoom() {
        let preview = Picture {
            name: Zeroizing::new(String::new()),
            pixels: Zeroizing::new(Vec::new()),
            width: 236,
            height: 320,
            original: (5671, 7673),
        };
        let full = Picture {
            name: Zeroizing::new(String::new()),
            pixels: Zeroizing::new(Vec::new()),
            width: 5671,
            height: 7673,
            original: (5671, 7673),
        };
        for zoom in [1.0, 3.5, 10.0] {
            let a = preview.draw_rect(layout::rect(0, 0, 1280, 800), zoom, (123, -55));
            let b = full.draw_rect(layout::rect(0, 0, 1280, 800), zoom, (123, -55));
            assert_eq!(
                (a.left, a.top, a.right, a.bottom),
                (b.left, b.top, b.right, b.bottom)
            );
        }
    }
    #[test]
    fn fifty_megapixel_jpeg_decodes_within_the_allocation_budget() {
        let photo = image::GrayImage::new(8192, 6144);
        let mut encoded = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 70)
            .encode_image(&image::DynamicImage::ImageLuma8(photo))
            .unwrap();
        assert!(encoded.len() < 20 * 1024 * 1024);
        let decoded = decode(&encoded).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (8192, 6144));
        drop(decoded);
        // Change the JPEG frame to advertise a 64 MP image: reject it before decoding.
        let frame = encoded.windows(2).position(|b| b == [0xff, 0xc0]).unwrap();
        encoded[frame + 5..frame + 7].copy_from_slice(&8192u16.to_be_bytes());
        assert!(matches!(decode(&encoded), Err(VaultError::TooLarge)));
    }

    #[test]
    fn double_click_presets_start_from_the_physical_fit_scale() {
        for (area, pixel_ratio, fit_label, presets) in [
            (
                layout::rect(0, 0, 800, 300),
                1.25,
                "Fit (75%)",
                &ZOOM_PRESETS[..],
            ),
            (
                layout::rect(0, 0, 800, 400),
                1.25,
                "Fit (100%)",
                &ZOOM_PRESETS[1..],
            ),
            (
                layout::rect(0, 0, 1200, 1000),
                1.25,
                "Fit (250%)",
                &ZOOM_PRESETS[1..],
            ),
        ] {
            let mut viewer = test_viewer();
            let viewport = Viewport { area, pixel_ratio };
            assert_eq!(viewer.zoom_label(viewport), fit_label);
            for &preset in presets {
                assert_eq!(viewer.next_preset(viewport), Some(preset));
                viewer.zoom_at(viewport, Some(preset), None);
                let (width, _) = viewer
                    .picture
                    .draw_size(area, viewer.relative_zoom(viewport));
                assert_eq!((f64::from(width) * pixel_ratio).round(), 500.0 * preset);
            }
            assert_eq!(viewer.next_preset(viewport), None);
            viewer.zoom_at(viewport, Some(2.5), None);
            assert_eq!(viewer.next_preset(viewport), Some(3.0));
            viewer.zoom_at(viewport, Some(5.0), None);
            assert_eq!(viewer.next_preset(viewport), None);
        }
    }

    #[test]
    fn large_image_paints_at_the_maximum_zoom() {
        let picture = Picture {
            name: Zeroizing::new(String::new()),
            pixels: Zeroizing::new([0, 0, 255, 255].repeat(MAX_IMAGE_EDGE as usize * 16)),
            width: MAX_IMAGE_EDGE as i32,
            height: 16,
            original: (MAX_IMAGE_EDGE, 16),
        };
        let viewer = Viewer {
            picture: Rc::new(picture),
            zoom: Some(MAX_ZOOM),
            ..test_viewer()
        };
        let area = layout::rect(0, 0, 200, 140);
        let viewport = Viewport {
            area,
            pixel_ratio: 1.0,
        };
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            assert!(!screen.is_null());
            let dc = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, area.right, area.bottom);
            assert!(!dc.is_null() && !bitmap.is_null());
            let previous = SelectObject(dc, bitmap);
            viewer
                .picture
                .paint(dc, area, viewer.relative_zoom(viewport), (0, 0));
            let pixel = GetPixel(dc, 100, 70);
            SelectObject(dc, previous);
            DeleteObject(bitmap);
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
            assert_eq!(pixel, 0x0000ff);
        }
    }

    #[test]
    fn viewer_keeps_original_dimensions_when_downsampling() {
        let image = image::RgbaImage::from_pixel(400, 300, image::Rgba([40, 60, 80, 255]));
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let picture = Picture::decode_photo(
            slate_core::Photo {
                name: Zeroizing::new("sample.png".into()),
                bytes: Zeroizing::new(bytes.into_inner()),
            },
            200,
        )
        .unwrap();
        assert_eq!(picture.original, (400, 300));
        assert_eq!((picture.width, picture.height), (200, 150));
    }

    #[test]
    fn gallery_grid_and_list_fit_the_viewport_and_share_trash_geometry() {
        for area in [layout::rect(0, 0, 820, 580), layout::rect(0, 0, 1400, 900)] {
            for list in [false, true] {
                for size in [112, 176, 320] {
                    let mut gallery = Gallery {
                        view: ViewPreferences {
                            list,
                            hidden: false,
                            size,
                        },
                        ..Default::default()
                    };
                    let (cols, visible, _, _) = photo_geometry(area, gallery.view);
                    gallery.columns = cols;
                    gallery.visible = visible;
                    for slot in 0..visible {
                        let photo = gallery.tile(area, slot, Screen::Photos);
                        let trash = gallery.tile(area, slot, Screen::Trash);
                        assert_eq!(
                            (photo.left, photo.top, photo.right, photo.bottom),
                            (trash.left, trash.top, trash.right, trash.bottom)
                        );
                        assert!(photo.left >= layout::CONTENT && photo.top >= 152);
                        assert!(photo.right <= area.right && photo.bottom < area.bottom - 32);
                    }
                }
            }
        }
    }

    #[test]
    fn zoom_preserves_the_cursor_anchor_and_fit_recenters_the_photo() {
        let area = layout::rect(0, 0, 800, 500);
        let mut viewer = test_viewer();
        let anchor = (450, 300);
        let viewport = Viewport {
            area,
            pixel_ratio: 1.0,
        };
        let before = viewer
            .picture
            .draw_rect(area, viewer.relative_zoom(viewport), viewer.pan);
        viewer.zoom_at(viewport, Some(1.8), Some(anchor));
        let after = viewer
            .picture
            .draw_rect(area, viewer.relative_zoom(viewport), viewer.pan);
        for (point, start, end, new_start, new_end) in [
            (anchor.0, before.left, before.right, after.left, after.right),
            (anchor.1, before.top, before.bottom, after.top, after.bottom),
        ] {
            assert_eq!(
                (point - start) * (new_end - new_start),
                (point - new_start) * (end - start)
            );
        }
        viewer.zoom_at(viewport, None, Some(anchor));
        assert_eq!(viewer.pan, (0, 0));
    }
}
