use super::*;
use sha2::{Digest, Sha256};
use slate_core::duplicates::{DuplicatePair, Fingerprint, candidates};
#[derive(Default)]
pub(super) struct Review {
    pending: std::collections::VecDeque<String>,
    fingerprints: Vec<Fingerprint>,
    pairs: Vec<DuplicatePair>,
    at: usize,
    pictures: Vec<gallery::Picture>,
    scanning: bool,
    removed: bool,
    skipped: usize,
}
impl App {
    pub(super) fn duplicate_action_enabled(&self, id: usize) -> bool {
        if id == 92 {
            return self.duplicates.removed;
        }
        !(85..=88).contains(&id) || (!self.duplicates.scanning && !self.duplicates.pairs.is_empty())
    }
    pub(super) fn duplicate_command(&mut self, id: usize) -> Result<()> {
        if id == 84 {
            self.duplicates = Review::default();
            self.duplicates.pending = self.store.list()?.into();
            self.duplicates.scanning = true;
            self.page(Screen::Duplicates, "Scanning this vault. Photos stay on this device; nothing is removed automatically.");
            return Ok(());
        }
        if id == 89 {
            self.duplicates = Review::default();
            return self.open_library("Choose an album.");
        }
        if self.duplicates.scanning {
            return Ok(());
        }
        let pair = self.duplicates.pairs.get(self.duplicates.at).cloned();
        if let Some(pair) = pair {
            match id {
                85 => {
                    self.store
                        .ignore_duplicate_pair(&pair.first, &pair.second)?;
                    self.duplicates.pairs.remove(self.duplicates.at);
                }
                86 | 87 => {
                    let id = if id == 86 { pair.first } else { pair.second };
                    self.store.trash_photo(&id)?;
                    self.duplicates.removed = true;
                    self.duplicates
                        .pairs
                        .retain(|pair| pair.first != id && pair.second != id);
                }
                88 => {
                    self.duplicates.at += 1;
                }
                _ => {}
            }
        }
        self.load_duplicate_pair()
    }
    pub(super) fn tick_duplicates(&mut self) -> Result<bool> {
        if self.flow.screen != Screen::Duplicates || !self.duplicates.scanning {
            return Ok(false);
        }
        self.activity();
        if let Some(id) = self.duplicates.pending.pop_front() {
            let result = (|| -> Result<Fingerprint> {
                let photo = self.store.read(&id)?;
                let exact: [u8; 32] = Sha256::digest(&photo.bytes).into();
                let image = gallery::decode(&photo.bytes)?;
                let (width, height) = (image.width(), image.height());
                let small = image
                    .resize_exact(9, 8, image::imageops::FilterType::Triangle)
                    .to_rgb8();
                let mut difference = 0u64;
                let mut colors = [0u64; 3];
                for y in 0..8 {
                    for x in 0..9 {
                        let rgb = small.get_pixel(x, y).0;
                        for c in 0..3 {
                            colors[c] += u64::from(rgb[c]);
                        }
                        if x < 8 {
                            let next = small.get_pixel(x + 1, y).0;
                            let luma = |c: [u8; 3]| {
                                u32::from(c[0]) * 299
                                    + u32::from(c[1]) * 587
                                    + u32::from(c[2]) * 114
                            };
                            if luma(rgb) > luma(next) {
                                difference |= 1 << (y * 8 + x);
                            }
                        }
                    }
                }
                let _wipe = Zeroizing::new(image.into_bytes());
                Ok(Fingerprint {
                    id: id.clone(),
                    exact,
                    difference,
                    width,
                    height,
                    color: colors.map(|v| (v / 72) as u8),
                })
            })();
            match result {
                Ok(item) => self.duplicates.fingerprints.push(item),
                Err(_) => self.duplicates.skipped += 1,
            }
            text(
                self.status,
                &format!(
                    "Scanning photos · {} checked · {} remaining · {} unreadable",
                    self.duplicates.fingerprints.len(),
                    self.duplicates.pending.len(),
                    self.duplicates.skipped
                ),
            );
        } else {
            self.duplicates.pairs =
                candidates(&self.duplicates.fingerprints, &self.store.albums()?);
            self.duplicates.fingerprints.clear();
            self.duplicates.scanning = false;
            self.load_duplicate_pair()?;
        }
        Ok(true)
    }
    fn load_duplicate_pair(&mut self) -> Result<()> {
        self.duplicates.pictures.clear();
        let count = self.duplicates.pairs.len();
        if count == 0 {
            self.duplicates.at = 0;
            text(
                self.status,
                &format!(
                    "No more duplicate candidates. {} unreadable photos were skipped. Nothing was deleted automatically.",
                    self.duplicates.skipped
                ),
            );
        } else {
            self.duplicates.at %= count;
            let pair = &self.duplicates.pairs[self.duplicates.at];
            for id in [&pair.first, &pair.second] {
                self.duplicates
                    .pictures
                    .push(gallery::Picture::load(&mut self.store, id, 1600)?);
            }
            text(
                self.status,
                &format!(
                    "{} · Pair {} of {} · Compare before moving either photo to Trash.",
                    if pair.exact {
                        "Exact file copies"
                    } else {
                        "Similar photos — review carefully"
                    },
                    self.duplicates.at + 1,
                    count
                ),
            );
        }
        self.render();
        unsafe {
            InvalidateRect(self.window, std::ptr::null(), 1);
        }
        Ok(())
    }
    pub(super) fn paint_duplicates(&self, dc: HDC, area: RECT) {
        let width = (area.right - 72) / 2;
        for (index, picture) in self.duplicates.pictures.iter().enumerate() {
            picture.paint(
                dc,
                layout::rect(
                    24 + (width + 24) * index as i32,
                    160,
                    width,
                    (area.bottom - 274).max(80),
                ),
                1.0,
                (0, 0),
            );
        }
        theme::caption(
            dc,
            layout::rect(24, area.bottom - 102, area.right - 48, 24),
            "Not duplicates is remembered. Trash is recoverable. Next keeps both.",
        );
    }
}
