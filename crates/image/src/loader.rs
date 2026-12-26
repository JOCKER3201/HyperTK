//! HyperTK, no upstream counterpart: the asynchronous image loader (worker
//! threads, request coalescing, an LRU cache with a byte budget, icon
//! change notifications).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use hypertk_core::{EventLoop, Registration, Sender};

use crate::{
    IconTheme, ImageError, ImageSource, LoadRequest, LoaderOptions, Pixmap, ThemeWatch, decode,
    decode_path,
};

type Callback = Box<dyn FnOnce(Result<Arc<Pixmap>, ImageError>)>;

/// One decode for the workers.
struct Job {
    id: u64,
    request: LoadRequest,
    theme: IconTheme,
    cancelled: Arc<AtomicBool>,
    generation: u64,
}

/// A worker's answer: `outcome` is `None` when the job was skipped
/// (cancelled before it started).
struct Done {
    id: u64,
    request: LoadRequest,
    generation: u64,
    outcome: Option<Result<Pixmap, ImageError>>,
}

#[derive(Default)]
struct QueueState {
    jobs: VecDeque<Job>,
    closed: bool,
}

/// The FIFO the workers take jobs from.
#[derive(Default)]
struct Queue {
    state: Mutex<QueueState>,
    ready: Condvar,
}

impl Queue {
    fn lock(&self) -> std::sync::MutexGuard<'_, QueueState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, job: Job) {
        let mut state = self.lock();
        if !state.closed {
            state.jobs.push_back(job);
            self.ready.notify_one();
        }
    }

    fn pop(&self) -> Option<Job> {
        let mut state = self.lock();
        loop {
            if state.closed {
                return None;
            }
            if let Some(job) = state.jobs.pop_front() {
                return Some(job);
            }
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
        state.jobs.clear();
        self.ready.notify_all();
    }
}

/// What a worker does with one request.
fn resolve(request: &LoadRequest, theme: &IconTheme) -> Result<Pixmap, ImageError> {
    let scale = request.scale.max(1);
    match &request.source {
        ImageSource::Path(path) => decode_path(path, request.size, scale),
        ImageSource::Bytes(bytes) => decode(bytes, request.size, scale),
        ImageSource::Icon(name) => {
            let logical = match request.size {
                Some((w, h)) => w.max(h).div_ceil(scale),
                None => 48,
            };
            let path = theme
                .lookup(name, logical, scale)
                .ok_or_else(|| ImageError::NotFound(name.clone()))?;
            decode_path(&path, request.size, scale)
        }
    }
}

fn worker(queue: Arc<Queue>, sender: Sender<Done>) {
    while let Some(job) = queue.pop() {
        let outcome = if job.cancelled.load(Ordering::Acquire) {
            None
        } else {
            // A panic must not end the worker: its job would never answer
            // and every later job would wait for a worker that is gone.
            let resolved = catch_unwind(AssertUnwindSafe(|| resolve(&job.request, &job.theme)));
            Some(resolved.unwrap_or_else(|_| {
                Err(ImageError::Format("the decoder failed unexpectedly".into()))
            }))
        };
        let done = Done {
            id: job.id,
            request: job.request,
            generation: job.generation,
            outcome,
        };
        if sender.send(done).is_err() {
            break;
        }
    }
}

/// A cached result.
#[derive(Clone)]
enum Entry {
    Pixmap(Arc<Pixmap>),
    /// An `Icon` source the theme chain does not have.
    NotFound,
}

impl Entry {
    fn bytes(&self) -> usize {
        match self {
            Entry::Pixmap(pixmap) => pixmap.byte_len(),
            Entry::NotFound => 0,
        }
    }

    fn result(&self, request: &LoadRequest) -> Result<Arc<Pixmap>, ImageError> {
        match self {
            Entry::Pixmap(pixmap) => Ok(pixmap.clone()),
            Entry::NotFound => Err(not_found(request)),
        }
    }
}

fn not_found(request: &LoadRequest) -> ImageError {
    match &request.source {
        ImageSource::Icon(name) => ImageError::NotFound(name.clone()),
        _ => ImageError::NotFound(String::new()),
    }
}

/// An equal error for a further waiter of the same job.
fn copy_error(error: &ImageError) -> ImageError {
    match error {
        ImageError::Io(io) => ImageError::Io(std::io::Error::new(io.kind(), io.to_string())),
        ImageError::Format(message) => ImageError::Format(message.clone()),
        ImageError::NotFound(name) => ImageError::NotFound(name.clone()),
    }
}

/// Least recently used cache with a byte budget.
struct Lru {
    budget: usize,
    total: usize,
    tick: u64,
    entries: HashMap<LoadRequest, (Entry, u64)>,
    order: BTreeMap<u64, LoadRequest>,
}

impl Lru {
    fn new(budget: usize) -> Lru {
        Lru {
            budget,
            total: 0,
            tick: 0,
            entries: HashMap::new(),
            order: BTreeMap::new(),
        }
    }

    fn get(&mut self, key: &LoadRequest) -> Option<Entry> {
        self.tick += 1;
        let tick = self.tick;
        let (entry, stamp) = self.entries.get_mut(key)?;
        self.order.remove(stamp);
        *stamp = tick;
        self.order.insert(tick, key.clone());
        Some(entry.clone())
    }

    fn peek(&self, key: &LoadRequest) -> Option<&Entry> {
        self.entries.get(key).map(|(entry, _)| entry)
    }

    fn remove(&mut self, key: &LoadRequest) {
        if let Some((entry, stamp)) = self.entries.remove(key) {
            self.order.remove(&stamp);
            self.total -= entry.bytes();
        }
    }

    fn insert(&mut self, key: LoadRequest, entry: Entry) {
        self.remove(&key);
        let bytes = entry.bytes();
        if bytes > self.budget {
            return;
        }
        self.tick += 1;
        self.order.insert(self.tick, key.clone());
        self.entries.insert(key, (entry, self.tick));
        self.total += bytes;
        while self.total > self.budget {
            let Some((_, oldest)) = self.order.pop_first() else {
                break;
            };
            if let Some((entry, _)) = self.entries.remove(&oldest) {
                self.total -= entry.bytes();
            }
        }
    }

    fn retain(&mut self, mut keep: impl FnMut(&LoadRequest) -> bool) {
        let gone: Vec<LoadRequest> = self.entries.keys().filter(|k| !keep(k)).cloned().collect();
        for key in gone {
            self.remove(&key);
        }
    }
}

struct Pending {
    job: u64,
    waiters: Vec<u64>,
    cancelled: Arc<AtomicBool>,
    /// The icon generation the job was started in (its theme).
    generation: u64,
}

struct Waiter {
    key: LoadRequest,
    callback: Callback,
    /// A cache hit waiting for its idle callback.
    hit: Option<(Result<Arc<Pixmap>, ImageError>, Registration)>,
}

struct State {
    next_id: u64,
    cache: Lru,
    pending: HashMap<LoadRequest, Pending>,
    waiters: HashMap<u64, Waiter>,
    icon_generation: u64,
}

impl State {
    fn alloc_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }
}

type Subscriber = Rc<RefCell<dyn FnMut()>>;

/// The shared state of an [`crate::ImageLoader`] and its clones.
pub(crate) struct LoaderInner {
    event_loop: EventLoop,
    queue: Arc<Queue>,
    state: RefCell<State>,
    theme: RefCell<IconTheme>,
    theme_watch: RefCell<Option<ThemeWatch>>,
    subscribers: RefCell<Vec<(u64, Subscriber)>>,
    next_subscriber: Cell<u64>,
    notify_idle: RefCell<Option<Registration>>,
    channel: RefCell<Option<Registration>>,
}

impl Drop for LoaderInner {
    fn drop(&mut self) {
        self.queue.close();
    }
}

pub(crate) fn create(
    event_loop: &EventLoop,
    theme: IconTheme,
    options: LoaderOptions,
) -> std::io::Result<Rc<LoaderInner>> {
    let inner = Rc::new(LoaderInner {
        event_loop: event_loop.clone(),
        queue: Arc::new(Queue::default()),
        state: RefCell::new(State {
            next_id: 0,
            cache: Lru::new(options.cache_bytes),
            pending: HashMap::new(),
            waiters: HashMap::new(),
            icon_generation: 0,
        }),
        theme: RefCell::new(theme),
        theme_watch: RefCell::new(None),
        subscribers: RefCell::new(Vec::new()),
        next_subscriber: Cell::new(0),
        notify_idle: RefCell::new(None),
        channel: RefCell::new(None),
    });
    let weak = Rc::downgrade(&inner);
    let (sender, registration) = event_loop.channel(move |done: Done| {
        if let Some(inner) = weak.upgrade() {
            on_done(&inner, done);
        }
    })?;
    *inner.channel.borrow_mut() = Some(registration);
    for index in 0..options.workers.max(1) {
        let queue = inner.queue.clone();
        let sender = sender.clone();
        std::thread::Builder::new()
            .name(format!("hypertk-image-{index}"))
            .spawn(move || worker(queue, sender))?;
    }
    start_watch(&inner);
    Ok(inner)
}

fn start_watch(inner: &Rc<LoaderInner>) {
    let weak = Rc::downgrade(inner);
    let theme = inner.theme.borrow().clone();
    let watch = theme.watch(&inner.event_loop, move || {
        if let Some(inner) = weak.upgrade() {
            icons_changed(&inner);
        }
    });
    let watch = match watch {
        Ok(watch) => Some(watch),
        Err(error) => {
            log::warn!("cannot watch the icon theme directories: {error}");
            None
        }
    };
    let old = inner.theme_watch.replace(watch);
    drop(old);
}

/// Drops `Icon` results and schedules the subscribers.
fn icons_changed(inner: &Rc<LoaderInner>) {
    {
        let mut state = inner.state.borrow_mut();
        state.icon_generation += 1;
        state
            .cache
            .retain(|key| !matches!(key.source, ImageSource::Icon(_)));
    }
    if inner.notify_idle.borrow().is_some() {
        return;
    }
    let weak = Rc::downgrade(inner);
    let idle = inner.event_loop.add_idle(move || {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        if let Some(registration) = inner.notify_idle.borrow_mut().take() {
            registration.detach();
        }
        let subscribers: Vec<Subscriber> = inner
            .subscribers
            .borrow()
            .iter()
            .map(|(_, callback)| callback.clone())
            .collect();
        for callback in subscribers {
            if let Ok(mut callback) = callback.try_borrow_mut() {
                callback();
            }
        }
    });
    *inner.notify_idle.borrow_mut() = Some(idle);
}

fn on_done(inner: &Rc<LoaderInner>, done: Done) {
    let mut deliveries: Vec<(Callback, Result<Arc<Pixmap>, ImageError>)> = Vec::new();
    {
        let mut state = inner.state.borrow_mut();
        let current = state
            .pending
            .get(&done.request)
            .is_some_and(|pending| pending.job == done.id);
        let Some(outcome) = done.outcome else {
            // Skipped: a waiter may have joined after the cancellation.
            if current {
                let waiting = state
                    .pending
                    .get(&done.request)
                    .is_some_and(|p| !p.waiters.is_empty());
                if waiting {
                    let id = state.alloc_id();
                    let generation = state.icon_generation;
                    let pending = state.pending.get_mut(&done.request).expect("pending job");
                    pending.job = id;
                    pending.generation = generation;
                    pending.cancelled.store(false, Ordering::Release);
                    let job = Job {
                        id,
                        request: done.request,
                        theme: inner.theme.borrow().clone(),
                        cancelled: pending.cancelled.clone(),
                        generation,
                    };
                    inner.queue.push(job);
                } else {
                    state.pending.remove(&done.request);
                }
            }
            return;
        };
        let waiters = if current {
            state
                .pending
                .remove(&done.request)
                .map(|p| p.waiters)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let is_icon = matches!(done.request.source, ImageSource::Icon(_));
        let cacheable = !is_icon || done.generation == state.icon_generation;
        let callbacks: Vec<Callback> = waiters
            .iter()
            .filter_map(|id| state.waiters.remove(id).map(|w| w.callback))
            .collect();
        match outcome {
            Ok(pixmap) => {
                let pixmap = Arc::new(pixmap);
                if cacheable {
                    state
                        .cache
                        .insert(done.request.clone(), Entry::Pixmap(pixmap.clone()));
                }
                deliveries.extend(callbacks.into_iter().map(|c| (c, Ok(pixmap.clone()))));
            }
            Err(error) => {
                if cacheable && is_icon && matches!(error, ImageError::NotFound(_)) {
                    state.cache.insert(done.request.clone(), Entry::NotFound);
                }
                let mut error = Some(error);
                let count = callbacks.len();
                for (index, callback) in callbacks.into_iter().enumerate() {
                    let this = if index + 1 == count {
                        error.take().expect("error for the last waiter")
                    } else {
                        copy_error(error.as_ref().expect("error"))
                    };
                    deliveries.push((callback, Err(this)));
                }
            }
        }
    }
    for (callback, result) in deliveries {
        callback(result);
    }
}

impl LoaderInner {
    pub(crate) fn load(self: &Rc<Self>, request: LoadRequest, done: Callback) -> u64 {
        let mut state = self.state.borrow_mut();
        let id = state.alloc_id();
        if let Some(entry) = state.cache.get(&request) {
            let result = entry.result(&request);
            let weak = Rc::downgrade(self);
            let idle = self.event_loop.add_idle(move || {
                if let Some(inner) = weak.upgrade() {
                    inner.deliver_hit(id);
                }
            });
            state.waiters.insert(
                id,
                Waiter {
                    key: request,
                    callback: done,
                    hit: Some((result, idle)),
                },
            );
            return id;
        }
        state.waiters.insert(
            id,
            Waiter {
                key: request.clone(),
                callback: done,
                hit: None,
            },
        );
        let generation = state.icon_generation;
        let stale = matches!(request.source, ImageSource::Icon(_))
            && state
                .pending
                .get(&request)
                .is_some_and(|pending| pending.generation != generation);
        if stale {
            // The pending job looks the icon up in the theme of before an
            // icon change: joining it would deliver the old icon to a load
            // made after the change (the reload its notification asks for).
            // A job in the current theme replaces it, for every waiter.
            let job_id = state.alloc_id();
            let cancelled = Arc::new(AtomicBool::new(false));
            let pending = state.pending.get_mut(&request).expect("pending job");
            pending.cancelled.store(true, Ordering::Release);
            pending.cancelled = cancelled.clone();
            pending.job = job_id;
            pending.generation = generation;
            pending.waiters.push(id);
            let job = Job {
                id: job_id,
                request,
                theme: self.theme.borrow().clone(),
                cancelled,
                generation,
            };
            drop(state);
            self.queue.push(job);
            return id;
        }
        if let Some(pending) = state.pending.get_mut(&request) {
            pending.waiters.push(id);
            pending.cancelled.store(false, Ordering::Release);
            return id;
        }
        let job_id = state.alloc_id();
        let cancelled = Arc::new(AtomicBool::new(false));
        state.pending.insert(
            request.clone(),
            Pending {
                job: job_id,
                waiters: vec![id],
                cancelled: cancelled.clone(),
                generation,
            },
        );
        let job = Job {
            id: job_id,
            request,
            theme: self.theme.borrow().clone(),
            cancelled,
            generation: state.icon_generation,
        };
        drop(state);
        self.queue.push(job);
        id
    }

    fn deliver_hit(&self, id: u64) {
        let waiter = self.state.borrow_mut().waiters.remove(&id);
        if let Some(Waiter {
            callback,
            hit: Some((result, registration)),
            ..
        }) = waiter
        {
            registration.detach();
            callback(result);
        }
    }

    pub(crate) fn cancel(&self, id: u64) {
        let waiter = {
            let mut state = self.state.borrow_mut();
            let Some(waiter) = state.waiters.remove(&id) else {
                return;
            };
            if waiter.hit.is_none()
                && let Some(pending) = state.pending.get_mut(&waiter.key)
            {
                pending.waiters.retain(|w| *w != id);
                if pending.waiters.is_empty() {
                    pending.cancelled.store(true, Ordering::Release);
                }
            }
            waiter
        };
        // The callback and an idle registration drop outside the borrow.
        drop(waiter);
    }

    pub(crate) fn is_pending(&self, id: u64) -> bool {
        self.state.borrow().waiters.contains_key(&id)
    }

    pub(crate) fn cached(&self, request: &LoadRequest) -> Option<Arc<Pixmap>> {
        match self.state.borrow().cache.peek(request) {
            Some(Entry::Pixmap(pixmap)) => Some(pixmap.clone()),
            _ => None,
        }
    }

    pub(crate) fn theme(&self) -> IconTheme {
        self.theme.borrow().clone()
    }

    pub(crate) fn set_theme(self: &Rc<Self>, theme: IconTheme) {
        *self.theme.borrow_mut() = theme;
        start_watch(self);
        icons_changed(self);
    }

    pub(crate) fn subscribe(self: &Rc<Self>, callback: Subscriber) -> crate::Subscription {
        let id = self.next_subscriber.get() + 1;
        self.next_subscriber.set(id);
        self.subscribers.borrow_mut().push((id, callback));
        let weak: Weak<LoaderInner> = Rc::downgrade(self);
        crate::Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                let removed: Vec<(u64, Subscriber)> = {
                    let mut subscribers = inner.subscribers.borrow_mut();
                    let (gone, kept) = subscribers.drain(..).partition(|(s, _)| *s == id);
                    *subscribers = kept;
                    gone
                };
                drop(removed);
            }
        })
    }

    pub(crate) fn invalidate(&self, source: &ImageSource) {
        self.state
            .borrow_mut()
            .cache
            .retain(|key| key.source != *source);
    }

    pub(crate) fn clear_cache(&self) {
        self.state.borrow_mut().cache.retain(|_| false);
    }

    pub(crate) fn cache_bytes(&self) -> usize {
        self.state.borrow().cache.total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u8) -> LoadRequest {
        LoadRequest {
            source: ImageSource::Bytes(Arc::from(vec![n])),
            size: None,
            scale: 1,
        }
    }

    fn entry(bytes: usize) -> Entry {
        Entry::Pixmap(Arc::new(Pixmap {
            width: 1,
            height: 1,
            data: vec![0; bytes],
        }))
    }

    #[test]
    fn lru_evicts_least_recent_first() {
        let mut lru = Lru::new(10);
        lru.insert(key(1), entry(4));
        lru.insert(key(2), entry(4));
        assert!(lru.get(&key(1)).is_some());
        lru.insert(key(3), entry(4));
        assert!(lru.peek(&key(2)).is_none());
        assert!(lru.peek(&key(1)).is_some() && lru.peek(&key(3)).is_some());
        assert_eq!(lru.total, 8);
        lru.insert(key(4), entry(11));
        assert!(lru.peek(&key(4)).is_none());
        assert_eq!(lru.total, 8);
        lru.insert(key(1), entry(2));
        assert_eq!(lru.total, 6);
    }
}
