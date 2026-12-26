//! Priority decoding, session-retained previews, and vault-encrypted persistent thumbnails.
use super::gallery::Picture;
use super::*;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
    sync::{Arc, Condvar, Mutex, mpsc},
    thread,
    time::Duration,
};
// Large source-image allocations are serialized, even when another operation was canceled.
static DECODE: Mutex<()> = Mutex::new(());
pub(super) fn decode_guard() -> std::sync::MutexGuard<'static, ()> {
    DECODE.lock().unwrap()
}
pub(super) struct Background<T> {
    cancel: Arc<AtomicBool>,
    reply: mpsc::Receiver<Result<T>>,
}
impl<T: Send + 'static> Background<T> {
    pub fn start(work: impl FnOnce() -> Result<T> + Send + 'static) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&cancel);
        let (send, reply) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let _guard = DECODE.lock().unwrap();
            if stopped.load(Ordering::Acquire) {
                return;
            }
            let result = work();
            if !stopped.load(Ordering::Acquire) {
                let _ = send.send(result);
            }
        });
        Self { cancel, reply }
    }
    pub fn poll(&self) -> Option<Result<T>> {
        match self.reply.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(_) => Some(Err(VaultError::Io)),
        }
    }
}
impl<T> Drop for Background<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct Key {
    pub id: String,
    pub trash: bool,
    pub turns: u8,
    pub limit: u32,
}
#[derive(Default)]
struct Queue {
    wanted: HashSet<Key>,
    pending: VecDeque<Key>,
    active: Option<Key>,
    completed: HashSet<Key>,
    stop: bool,
    urgent: HashSet<Key>,
    defer_until: Option<Instant>,
}
impl Queue {
    fn replace(&mut self, wanted: Vec<Key>, missing: Vec<Key>) {
        self.wanted = wanted.into_iter().collect();
        let mut seen = HashSet::new();
        self.pending = missing
            .into_iter()
            .filter(|k| {
                self.active.as_ref() != Some(k)
                    && !self.completed.contains(k)
                    && seen.insert(k.clone())
            })
            .collect();
    }
}
enum Event {
    Permit(Key, mpsc::SyncSender<Result<slate_core::PhotoReadTicket>>),
    Ready(Key, Option<Picture>),
}
#[derive(Clone)]
struct DiskCache {
    root: PathBuf,
    key: Arc<Zeroizing<[u8; 32]>>,
}
impl DiskCache {
    fn open(store: &mut LocalVault) -> Result<Self> {
        let root = store.storage_root().join("windows-thumbnails-v1");
        fs::create_dir_all(&root)?;
        let path = root.join("key");
        let key = if path.exists() {
            let photo = store.vault.decrypt(&read_bounded(&path, 1024)?)?;
            Zeroizing::new(
                photo
                    .bytes
                    .as_slice()
                    .try_into()
                    .map_err(|_| VaultError::InvalidFormat)?,
            )
        } else {
            let key = random_secret()?;
            let wrapped = store.vault.import("Windows thumbnail cache", &key[..])?;
            // Never replace another process's cache key.
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => file.write_all(wrapped.envelope())?,
                Err(_) => {
                    let photo = store.vault.decrypt(&read_bounded(&path, 1024)?)?;
                    return Ok(Self {
                        root,
                        key: Arc::new(Zeroizing::new(
                            photo
                                .bytes
                                .as_slice()
                                .try_into()
                                .map_err(|_| VaultError::InvalidFormat)?,
                        )),
                    });
                }
            }
            key
        };
        Ok(Self {
            root,
            key: Arc::new(key),
        })
    }
    fn path(&self, key: &Key) -> PathBuf {
        self.root.join(format!("{}-{}.thumb", key.id, key.turns))
    }
    fn signature(&self, key: &Key) -> Result<Vec<u8>> {
        use sha2::{Digest, Sha256};
        use std::io::Read;
        let parent = self.root.parent().ok_or(VaultError::Io)?;
        let source = if key.trash {
            parent.join("recently-deleted")
        } else {
            parent.to_owned()
        }
        .join(format!("{}.vobj", key.id));
        let mut file = fs::File::open(source)?;
        let meta = file.metadata()?;
        let mut prefix = [0; 112];
        file.read_exact(&mut prefix)?;
        let mut hash = Sha256::new();
        hash.update(prefix);
        hash.update(meta.len().to_le_bytes());
        hash.update(
            meta.modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| VaultError::Io)?
                .as_nanos()
                .to_le_bytes(),
        );
        hash.update([key.turns]);
        Ok(hash.finalize().to_vec())
    }
    fn read(&self, key: &Key, signature: &[u8]) -> Option<Picture> {
        use chacha20poly1305::{
            KeyInit, XChaCha20Poly1305, XNonce,
            aead::{Aead, Payload},
        };
        let bytes = read_bounded(&self.path(key), 420_000).ok()?;
        if bytes.len() < 40 {
            return None;
        }
        let clear = Zeroizing::new(
            XChaCha20Poly1305::new_from_slice(&self.key[..])
                .ok()?
                .decrypt(
                    XNonce::from_slice(&bytes[..24]),
                    Payload {
                        msg: &bytes[24..],
                        aad: signature,
                    },
                )
                .ok()?,
        );
        Picture::from_cache(&clear).ok()
    }
    fn write(&self, key: &Key, signature: &[u8], picture: &Picture) -> Result<()> {
        use chacha20poly1305::{
            KeyInit, XChaCha20Poly1305, XNonce,
            aead::{Aead, Payload},
        };
        let nonce = random_secret()?;
        let clear = picture.cache_bytes();
        let encrypted = XChaCha20Poly1305::new_from_slice(&self.key[..])
            .map_err(|_| VaultError::Io)?
            .encrypt(
                XNonce::from_slice(&nonce[..24]),
                Payload {
                    msg: &clear,
                    aad: signature,
                },
            )
            .map_err(|_| VaultError::Io)?;
        let path = self.path(key);
        let temp = path.with_extension(format!("{}.tmp", slate_core::hex(&nonce[..8])));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(&nonce[..24])?;
        file.write_all(&encrypted)?;
        drop(file);
        if fs::rename(&temp, path).is_err() {
            let _ = fs::remove_file(temp);
        }
        Ok(())
    }
}
struct Worker {
    queue: Arc<(Mutex<Queue>, Condvar)>,
    events: mpsc::Receiver<Event>,
}
fn canonical(mut key: Key) -> Key {
    if key.limit <= 320 {
        key.limit = 320;
    }
    key
}
fn notify(window: usize) {
    if window != 0 {
        unsafe {
            PostMessageW(window as HWND, super::IMAGE_READY, 0, 0);
        }
    }
}
impl Worker {
    fn new(window: usize, disk: Option<DiskCache>) -> Self {
        let queue = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
        let state = Arc::clone(&queue);
        let (send, events) = mpsc::sync_channel(2);
        thread::spawn(move || {
            loop {
                let key = {
                    let (mutex, changed) = &*state;
                    let mut q = mutex.lock().unwrap();
                    while q.pending.is_empty() && !q.stop {
                        q = changed.wait(q).unwrap();
                    }
                    if q.stop {
                        return;
                    }
                    if q.pending.front().is_some_and(|key| !q.urgent.contains(key))
                        && let Some(until) = q.defer_until
                        && let Some(delay) = until.checked_duration_since(Instant::now())
                    {
                        drop(changed.wait_timeout(q, delay).unwrap());
                        continue;
                    }
                    let key = q.pending.pop_front().unwrap();
                    q.active = Some(key.clone());
                    key
                };
                let (reply, receive) = mpsc::sync_channel(1);
                if send.send(Event::Permit(key.clone(), reply)).is_err() {
                    return;
                }
                notify(window);
                let ticket = loop {
                    match receive.recv_timeout(Duration::from_millis(50)) {
                        Ok(ticket) => break ticket,
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        Err(_) => {
                            if state.0.lock().unwrap().stop {
                                return;
                            }
                        }
                    }
                };
                let result = ticket
                    .and_then(|ticket| {
                        let _decode = DECODE.lock().unwrap();
                        {
                            let q = state.0.lock().unwrap();
                            if q.stop || !q.wanted.contains(&key) {
                                return Err(VaultError::Locked);
                            }
                        }
                        let signature = disk.as_ref().and_then(|disk| disk.signature(&key).ok());
                        if key.limit <= 320
                            && let (Some(disk), Some(signature)) = (&disk, &signature)
                            && let Some(image) = disk.read(&key, signature)
                            && ticket.is_valid()
                        {
                            return Ok(image);
                        }
                        let photo = ticket.read()?;
                        if !ticket.is_valid() {
                            return Err(VaultError::Locked);
                        }
                        let image = Picture::decode_rotated(photo, key.limit, key.turns)?;
                        if !ticket.is_valid() {
                            return Err(VaultError::Locked);
                        }
                        if key.limit <= 320
                            && let (Some(disk), Some(signature)) = (&disk, &signature)
                        {
                            // Serialize the final cache write with forget(): a deleted photo
                            // must not leave a preview behind when an in-flight decode finishes.
                            let q = state.0.lock().unwrap();
                            if !q.stop && q.wanted.contains(&key) && ticket.is_valid() {
                                let _ = disk.write(&key, signature, &image);
                            }
                        }
                        Ok(image)
                    })
                    .ok();
                let wanted = {
                    let mut q = state.0.lock().unwrap();
                    q.active = None;
                    if q.stop {
                        return;
                    }
                    let wanted = q.wanted.contains(&key);
                    if wanted {
                        q.completed.insert(key.clone());
                    }
                    wanted
                };
                if wanted {
                    if send.send(Event::Ready(key, result)).is_err() {
                        return;
                    }
                    notify(window);
                }
            }
        });
        Self { queue, events }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        let mut q = self.queue.0.lock().unwrap();
        q.stop = true;
        q.pending.clear();
        q.wanted.clear();
        self.queue.1.notify_one();
    }
}
#[derive(Default)]
pub(super) struct Thumbnails {
    cache: HashMap<Key, Rc<Picture>>,
    bytes: usize,
    disk: Option<DiskCache>,
    failed: HashMap<Key, Instant>,
    worker: Option<Worker>,
}
impl Thumbnails {
    pub fn configure(&mut self, store: &mut LocalVault) {
        if self.disk.is_none() && self.worker.is_none() {
            self.disk = DiskCache::open(store).ok();
        }
    }
    pub fn get(&mut self, key: &Key) -> Option<Rc<Picture>> {
        self.cache.get(&canonical(key.clone())).cloned()
    }
    pub fn failed(&self, key: &Key) -> bool {
        self.failed
            .get(key)
            .is_some_and(|at| at.elapsed() < Duration::from_secs(5))
    }
    fn insert(&mut self, key: Key, image: Picture) -> Rc<Picture> {
        let image = Rc::new(image);
        if key.limit > 320 {
            return image;
        }
        if let Some(old) = self.cache.remove(&key) {
            self.bytes -= old.byte_len();
        }
        self.bytes += image.byte_len();
        self.cache.insert(key, image.clone());
        image
    }
    pub fn forget(&mut self, id: &str) {
        if let Some(worker) = &self.worker {
            let mut q = worker.queue.0.lock().unwrap();
            q.wanted.retain(|key| key.id != id);
            q.pending.retain(|key| key.id != id);
        }
        if let Some(disk) = &self.disk {
            for turns in 0..4 {
                let _ = fs::remove_file(disk.path(&Key {
                    id: id.into(),
                    trash: false,
                    turns,
                    limit: 320,
                }));
            }
        }
        self.failed.retain(|key, _| key.id != id);
        self.cache.retain(|key, image| {
            if key.id == id {
                self.bytes -= image.byte_len();
                false
            } else {
                true
            }
        });
    }
    pub fn plan(&mut self, window: HWND, wanted: Vec<Key>) {
        self.plan_background(window, wanted, Vec::new());
    }
    pub fn plan_background(&mut self, window: HWND, wanted: Vec<Key>, background: Vec<Key>) {
        let urgent: HashSet<_> = wanted.iter().cloned().map(canonical).collect();
        let wanted: Vec<_> = wanted
            .into_iter()
            .chain(background)
            .map(canonical)
            .collect();
        if wanted.is_empty() && self.worker.is_none() {
            return;
        }
        let missing = wanted
            .iter()
            .filter(|k| !self.cache.contains_key(*k) && !self.failed(k))
            .cloned()
            .collect();
        let worker = self
            .worker
            .get_or_insert_with(|| Worker::new(window as usize, self.disk.clone()));
        {
            let mut queue = worker.queue.0.lock().unwrap();
            queue.replace(wanted, missing);
            queue.urgent = urgent;
            queue.defer_until = Some(Instant::now() + Duration::from_millis(300));
        }
        worker.queue.1.notify_one();
    }
    pub fn poll(&mut self, store: &mut LocalVault) -> Vec<(Key, Option<Rc<Picture>>)> {
        let mut ready = Vec::new();
        for _ in 0..4 {
            let Some(worker) = &self.worker else {
                break;
            };
            let Ok(event) = worker.events.try_recv() else {
                break;
            };
            match event {
                Event::Permit(key, reply) => {
                    let valid = worker.queue.0.lock().unwrap().wanted.contains(&key);
                    let ticket = if valid {
                        store.photo_read_ticket(&key.id, key.trash)
                    } else {
                        Err(VaultError::Locked)
                    };
                    let _ = reply.send(ticket);
                }
                Event::Ready(key, image) => {
                    worker.queue.0.lock().unwrap().completed.remove(&key);
                    if !worker.queue.0.lock().unwrap().wanted.contains(&key) {
                        continue;
                    }
                    let image = image.map(|image| self.insert(key.clone(), image));
                    if image.is_none() {
                        if self.failed.len() >= 128 {
                            self.failed.clear();
                        }
                        self.failed.insert(key.clone(), Instant::now());
                    }
                    ready.push((key, image));
                }
            }
        }
        ready
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn key(id: &str) -> Key {
        Key {
            id: id.into(),
            trash: false,
            turns: 0,
            limit: 320,
        }
    }
    #[test]
    fn fast_scroll_replaces_obsolete_requests_and_keeps_only_latest_visible_work() {
        let mut q = Queue {
            active: Some(key("decoding")),
            ..Queue::default()
        };
        q.replace(vec![key("old")], vec![key("old")]);
        for n in 0..1000 {
            let k = key(&n.to_string());
            q.replace(vec![k.clone()], vec![k.clone(), k]);
            assert_eq!(q.pending.len(), 1);
        }
        assert_eq!(q.pending.front(), Some(&key("999")));
        assert!(!q.wanted.contains(&key("old")));
        q.completed.insert(key("ready"));
        q.replace(vec![key("ready")], vec![key("ready")]);
        assert!(q.pending.is_empty());
    }
    #[test]
    fn cache_retains_all_previews_and_distinguishes_rotation_and_trash() {
        let mut cache = Thumbnails::default();
        for n in 0..150 {
            cache.insert(key(&n.to_string()), Picture::test_picture(320, 320));
        }
        assert_eq!(cache.cache.len(), 150);
        assert_eq!(cache.bytes, 150 * 320 * 320 * 4);
        assert!(cache.get(&key("0")).is_some());
        let a = cache.get(&key("149")).unwrap();
        let b = cache.get(&key("149")).unwrap();
        assert!(Rc::ptr_eq(&a, &b));
        let mut rotated = key("149");
        rotated.turns = 1;
        assert!(cache.get(&rotated).is_none());
        rotated.turns = 0;
        rotated.trash = true;
        assert!(cache.get(&rotated).is_none());
        cache.forget("149");
        assert!(cache.get(&key("149")).is_none());
    }
    #[test]
    fn foreground_requests_precede_preloads_and_small_views_share_one_preview() {
        let mut cache = Thumbnails::default();
        let mut small = key("visible");
        small.limit = 96;
        cache.plan_background(
            std::ptr::null_mut(),
            vec![small.clone()],
            vec![key("later"), key("visible")],
        );
        let worker = cache.worker.as_ref().unwrap();
        let q = worker.queue.0.lock().unwrap();
        assert!(q.urgent.contains(&key("visible")));
        assert!(!q.urgent.contains(&key("later")));
        assert_eq!(q.pending.back(), Some(&key("later")));
        assert!(q.defer_until.is_some());
        drop(q);
        let image = cache.insert(key("visible"), Picture::test_picture(320, 240));
        assert!(Rc::ptr_eq(&image, &cache.get(&small).unwrap()));
        cache.plan(std::ptr::null_mut(), Vec::new());
        assert!(cache.get(&small).is_some());
    }
    #[test]
    fn encrypted_previews_survive_reopen_reject_tampering_and_require_the_vault() {
        let (root, mut vault, ids) = fixture();
        let disk = DiskCache::open(&mut vault).unwrap();
        assert_eq!(vault.list().unwrap().len(), ids.len());
        let key = key(&ids[0]);
        let signature = disk.signature(&key).unwrap();
        let image = Picture::load(&mut vault, &ids[0], 320).unwrap();
        disk.write(&key, &signature, &image).unwrap();
        let raw = fs::read(disk.path(&key)).unwrap();
        assert!(
            !raw.windows(b"generated.jpg".len())
                .any(|w| w == b"generated.jpg")
        );
        let reopened = DiskCache::open(&mut vault).unwrap();
        let original_path = root.join(format!("{}.vobj", ids[0]));
        let original = fs::read(&original_path).unwrap();
        let mut changed = original.clone();
        changed.push(0);
        fs::write(&original_path, changed).unwrap();
        assert!(
            reopened
                .read(&key, &reopened.signature(&key).unwrap())
                .is_none()
        );
        fs::write(original_path, original).unwrap();
        let cached = reopened.read(&key, &signature).unwrap();
        assert_eq!(
            cached.cache_bytes().as_slice(),
            image.cache_bytes().as_slice()
        );
        let mut wrong = signature.clone();
        wrong[0] ^= 1;
        assert!(reopened.read(&key, &wrong).is_none());
        let mut damaged = raw;
        let last = damaged.len() - 1;
        damaged[last] ^= 1;
        fs::write(disk.path(&key), damaged).unwrap();
        assert!(disk.read(&key, &signature).is_none());
        // A corrupt preview is replaced, never treated as a damaged original.
        disk.write(&key, &signature, &image).unwrap();
        assert!(disk.read(&key, &signature).is_some());
        assert!(Picture::from_cache(&[0; 20]).is_err());
        vault.vault.lock();
        assert!(DiskCache::open(&mut vault).is_err());
        drop(disk);
        drop(reopened);
        drop(vault);
        let _ = fs::remove_dir_all(root);
    }
    #[test]
    fn forgetting_a_photo_removes_disk_and_queued_previews() {
        let (root, mut vault, ids) = fixture();
        let mut cache = Thumbnails::default();
        cache.configure(&mut vault);
        let disk = cache.disk.clone().unwrap();
        let k = key(&ids[0]);
        let signature = disk.signature(&k).unwrap();
        disk.write(&k, &signature, &Picture::test_picture(320, 240))
            .unwrap();
        let guard = DECODE.lock().unwrap();
        cache.plan(std::ptr::null_mut(), vec![k.clone()]);
        cache.forget(&ids[0]);
        assert!(!disk.path(&k).exists());
        drop(guard);
        let start = Instant::now();
        loop {
            cache.poll(&mut vault);
            let q = cache.worker.as_ref().unwrap().queue.0.lock().unwrap();
            if q.active.is_none() && q.pending.is_empty() {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            drop(q);
            thread::sleep(Duration::from_millis(2));
        }
        assert!(!disk.path(&k).exists());
        assert!(cache.get(&k).is_none());
        drop(cache);
        drop(vault);
        let _ = fs::remove_dir_all(root);
    }
    fn fixture() -> (std::path::PathBuf, LocalVault, Vec<String>) {
        let root = std::env::temp_dir().join(format!(
            "slate-thumbnails-{}",
            slate_core::hex(&random_secret().unwrap()[..16])
        ));
        let (mut vault, _) = slate_core::vault_set::VaultSet::new(&root)
            .create_pin(b"2345", &[1; 32])
            .unwrap();
        let image = image::RgbImage::from_fn(1920, 1080, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
        });
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90)
            .encode_image(&image)
            .unwrap();
        let ids = (0..10)
            .map(|_| vault.import("generated.jpg", &bytes).unwrap())
            .collect();
        (root, vault, ids)
    }
    #[test]
    fn background_thumbnails_authenticate_decode_and_reuse_the_same_cached_pixels() {
        let (root, mut vault, ids) = fixture();
        let mut cache = Thumbnails::default();
        let k = key(&ids[0]);
        cache.plan(std::ptr::null_mut(), vec![k.clone()]);
        assert!(cache.get(&k).is_none());
        let start = Instant::now();
        let image = loop {
            let ready = cache.poll(&mut vault);
            if let Some((_, Some(image))) = ready.into_iter().next() {
                break image;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(image.original_size(), (1920, 1080));
        assert!(image.byte_len() <= 320 * 320 * 4);
        cache.plan(std::ptr::null_mut(), vec![k.clone()]);
        assert!(
            cache
                .worker
                .as_ref()
                .unwrap()
                .queue
                .0
                .lock()
                .unwrap()
                .pending
                .is_empty()
        );
        assert!(Rc::ptr_eq(&image, &cache.get(&k).unwrap()));
        vault.vault.lock();
        drop(cache);
        drop(vault);
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    #[ignore = "Manual scroll scheduling comparison; prints timing without fragile timing assertions"]
    fn compare_synchronous_decoding_with_coalesced_scroll_scheduling() {
        let (root, mut vault, ids) = fixture();
        let start = Instant::now();
        for id in &ids {
            drop(Picture::load(&mut vault, id, 320).unwrap());
        }
        let synchronous = start.elapsed();
        let disk = DiskCache::open(&mut vault).unwrap();
        let mut signatures = Vec::new();
        for id in &ids {
            let k = key(id);
            let signature = disk.signature(&k).unwrap();
            disk.write(&k, &signature, &Picture::load(&mut vault, id, 320).unwrap())
                .unwrap();
            signatures.push((k, signature));
        }
        let start = Instant::now();
        for (k, signature) in &signatures {
            drop(disk.read(k, signature).unwrap());
        }
        let encrypted_previews = start.elapsed();
        let mut cache = Thumbnails::default();
        let keys: Vec<_> = ids.iter().map(|id| key(id)).collect();
        let start = Instant::now();
        for _ in 0..1000 {
            cache.plan(std::ptr::null_mut(), keys.clone());
        }
        let scheduled = start.elapsed();
        let start = Instant::now();
        let mut max_poll = Duration::ZERO;
        while cache.cache.len() < ids.len() {
            let t = Instant::now();
            let _ = cache.poll(&mut vault);
            max_poll = max_poll.max(t.elapsed());
            assert!(start.elapsed() < Duration::from_secs(20));
            thread::sleep(Duration::from_millis(2));
        }
        eprintln!(
            "10 generated 1920x1080 JPEGs: synchronous load+decode={synchronous:?}; encrypted preview reads={encrypted_previews:?}; 1000 scroll plans={scheduled:?}; longest UI result/permit poll={max_poll:?}; cached={}",
            cache.cache.len()
        );
        vault.vault.lock();
        drop(cache);
        drop(vault);
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn canceled_background_work_is_skipped_before_decoding() {
        struct Probe {
            called: bool,
            done: mpsc::SyncSender<bool>,
        }
        impl Probe {
            fn mark(&mut self) {
                self.called = true;
            }
        }
        impl Drop for Probe {
            fn drop(&mut self) {
                let _ = self.done.send(self.called);
            }
        }
        let gate = DECODE.lock().unwrap();
        let (done, receive) = mpsc::sync_channel(1);
        let mut probe = Probe {
            called: false,
            done,
        };
        let job = Background::start(move || {
            probe.mark();
            Ok(())
        });
        drop(job);
        drop(gate);
        assert!(!receive.recv_timeout(Duration::from_secs(10)).unwrap());
    }
}
