//! One background decoder, coalesced viewport requests, and a bounded memory-only cache.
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
struct Worker {
    queue: Arc<(Mutex<Queue>, Condvar)>,
    events: mpsc::Receiver<Event>,
}
fn notify(window: usize) {
    if window != 0 {
        unsafe {
            PostMessageW(window as HWND, super::IMAGE_READY, 0, 0);
        }
    }
}
impl Worker {
    fn new(window: usize) -> Self {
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
                        let photo = ticket.read()?;
                        if !ticket.is_valid() {
                            return Err(VaultError::Locked);
                        }
                        let image = Picture::decode_rotated(photo, key.limit, key.turns)?;
                        if !ticket.is_valid() {
                            return Err(VaultError::Locked);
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
    order: VecDeque<Key>,
    bytes: usize,
    failed: HashMap<Key, Instant>,
    worker: Option<Worker>,
}
impl Thumbnails {
    pub fn get(&mut self, key: &Key) -> Option<Rc<Picture>> {
        let image = self.cache.get(key)?.clone();
        self.order.retain(|k| k != key);
        self.order.push_back(key.clone());
        Some(image)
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
        self.order.retain(|k| k != &key);
        self.order.push_back(key.clone());
        self.cache.insert(key, image.clone());
        while self.bytes > 48 * 1024 * 1024 || self.cache.len() > 128 {
            if let Some(key) = self.order.pop_front() {
                if let Some(old) = self.cache.remove(&key) {
                    self.bytes -= old.byte_len();
                }
            } else {
                break;
            }
        }
        image
    }
    pub fn forget(&mut self, id: &str) {
        self.order.retain(|key| key.id != id);
        self.failed.retain(|key, _| key.id != id);
        self.cache.retain(|key, image| {
            if key.id == id {
                self.bytes -= image.byte_len();
                false
            } else {
                true
            }
        });
        if let Some(worker) = &self.worker {
            let mut q = worker.queue.0.lock().unwrap();
            q.wanted.retain(|key| key.id != id);
            q.pending.retain(|key| key.id != id);
        }
    }
    pub fn plan(&mut self, window: HWND, wanted: Vec<Key>) {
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
            .get_or_insert_with(|| Worker::new(window as usize));
        worker.queue.0.lock().unwrap().replace(wanted, missing);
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
    fn cache_is_reused_bounded_and_distinguishes_rotation_and_trash() {
        let mut cache = Thumbnails::default();
        for n in 0..150 {
            cache.insert(key(&n.to_string()), Picture::test_picture(320, 320));
        }
        assert!(cache.cache.len() <= 128);
        assert!(cache.bytes <= 48 * 1024 * 1024);
        assert!(cache.get(&key("0")).is_none());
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
            "10 generated 1920x1080 JPEGs: synchronous load+decode={synchronous:?}; 1000 scroll plans={scheduled:?}; longest UI result/permit poll={max_poll:?}; cached={}",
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
