//! HyperTK, no upstream counterpart: the asynchronous loader on an event
//! loop in the test: delivery on the loop's thread and never inside
//! `load`, coalescing, cache hits, cancellation, LRU eviction, `Icon`
//! sources and icon change notifications.

mod common;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use common::{run_for, run_until, solid_png, temp_dir, write};
use hypertk_core::EventLoop;
use hypertk_image::{
    IconSearchPath, IconTheme, ImageError, ImageLoader, ImageSource, LoadRequest, LoaderOptions,
    Pixmap,
};

type Slot = Rc<RefCell<Option<Result<Arc<Pixmap>, ImageError>>>>;

fn slot() -> Slot {
    Rc::new(RefCell::new(None))
}

fn store(slot: &Slot) -> impl FnOnce(Result<Arc<Pixmap>, ImageError>) + 'static {
    let slot = slot.clone();
    move |result| *slot.borrow_mut() = Some(result)
}

fn bytes_request(bytes: Vec<u8>) -> LoadRequest {
    LoadRequest {
        source: ImageSource::Bytes(Arc::from(bytes)),
        size: None,
        scale: 1,
    }
}

/// A theme over an empty directory (no system directories).
fn empty_theme(tag: &str) -> IconTheme {
    let dir = temp_dir(tag);
    IconTheme::with_search_path(
        "hicolor",
        IconSearchPath {
            base_dirs: vec![dir.join("icons")],
            fallback_dirs: vec![],
        },
    )
}

fn one_worker(cache_bytes: usize) -> LoaderOptions {
    LoaderOptions {
        workers: 1,
        cache_bytes,
    }
}

#[test]
fn delivers_on_the_loop_thread_never_inside_load() {
    let event_loop = EventLoop::new().unwrap();
    let loader = ImageLoader::new(&event_loop, empty_theme("deliver")).unwrap();
    let request = bytes_request(solid_png(3, 2, [10, 20, 30, 255]));
    let result = slot();
    let thread = Rc::new(Cell::new(None));
    let seen_thread = thread.clone();
    let inner = store(&result);
    let handle = loader.load(request.clone(), move |r| {
        seen_thread.set(Some(std::thread::current().id()));
        inner(r);
    });
    assert!(result.borrow().is_none());
    assert!(handle.is_pending());
    run_until(&event_loop, || result.borrow().is_some());
    assert!(!handle.is_pending());
    assert_eq!(thread.get(), Some(std::thread::current().id()));
    let pixmap = result.borrow_mut().take().unwrap().unwrap();
    assert_eq!((pixmap.width, pixmap.height), (3, 2));
    assert_eq!(pixmap.pixel(0, 0), [10, 20, 30, 255]);
    assert_eq!(loader.cache_bytes(), 24);
    assert!(Arc::ptr_eq(&loader.cached(&request).unwrap(), &pixmap));

    // A cache hit also arrives later, from an idle callback.
    let again = slot();
    let _hit = loader.load(request, store(&again));
    assert!(again.borrow().is_none());
    event_loop.dispatch(Some(Duration::ZERO)).unwrap();
    let hit = again.borrow_mut().take().unwrap().unwrap();
    assert!(Arc::ptr_eq(&hit, &pixmap));
}

#[test]
fn equal_requests_share_one_decode() {
    let event_loop = EventLoop::new().unwrap();
    let loader =
        ImageLoader::with_options(&event_loop, empty_theme("coalesce"), one_worker(1 << 20))
            .unwrap();
    let request = bytes_request(solid_png(4, 4, [1, 2, 3, 255]));
    let (first, second) = (slot(), slot());
    let _a = loader.load(request.clone(), store(&first));
    let _b = loader.clone().load(request, store(&second));
    run_until(&event_loop, || {
        first.borrow().is_some() && second.borrow().is_some()
    });
    let a = first.borrow_mut().take().unwrap().unwrap();
    let b = second.borrow_mut().take().unwrap().unwrap();
    // One decode: both callbacks hold the same pixmap.
    assert!(Arc::ptr_eq(&a, &b));
    assert_eq!(loader.cache_bytes(), 64);
}

#[test]
fn cancelled_loads_never_call_back() {
    let event_loop = EventLoop::new().unwrap();
    let loader =
        ImageLoader::with_options(&event_loop, empty_theme("cancel"), one_worker(1 << 20)).unwrap();
    let called = Rc::new(Cell::new(false));
    let flag = called.clone();
    let handle = loader.load(bytes_request(solid_png(2, 2, [5, 5, 5, 255])), move |_| {
        flag.set(true)
    });
    drop(handle);
    let flag = called.clone();
    loader
        .load(bytes_request(solid_png(9, 9, [5, 5, 5, 255])), move |_| {
            flag.set(true)
        })
        .cancel();
    // A later job on the single FIFO worker finishes after both.
    let later = slot();
    let _later = loader.load(
        bytes_request(solid_png(1, 1, [0, 0, 0, 255])),
        store(&later),
    );
    run_until(&event_loop, || later.borrow().is_some());
    run_for(&event_loop, Duration::from_millis(50));
    assert!(!called.get());

    // Cancelling a cache hit before its idle callback.
    let request = bytes_request(solid_png(1, 1, [0, 0, 0, 255]));
    assert!(loader.cached(&request).is_some());
    let flag = called.clone();
    let hit = loader.load(request, move |_| flag.set(true));
    assert!(hit.is_pending());
    drop(hit);
    run_for(&event_loop, Duration::from_millis(20));
    assert!(!called.get());
}

#[test]
fn a_cancelled_job_restarts_when_a_waiter_joins() {
    let event_loop = EventLoop::new().unwrap();
    let loader =
        ImageLoader::with_options(&event_loop, empty_theme("rejoin"), one_worker(1 << 20)).unwrap();
    let request = bytes_request(solid_png(6, 6, [7, 7, 7, 255]));
    drop(loader.load(request.clone(), |_| {}));
    let result = slot();
    let _handle = loader.load(request, store(&result));
    run_until(&event_loop, || result.borrow().is_some());
    assert!(result.borrow().as_ref().unwrap().is_ok());
}

#[test]
fn least_recently_used_entries_go_first() {
    let event_loop = EventLoop::new().unwrap();
    // 4 x 4 pixmaps are 64 bytes; room for two.
    let loader =
        ImageLoader::with_options(&event_loop, empty_theme("lru"), one_worker(128)).unwrap();
    let request = |v: u8| bytes_request(solid_png(4, 4, [v, v, v, 255]));
    let load = |r: LoadRequest| {
        let result = slot();
        let handle = loader.load(r, store(&result));
        run_until(&event_loop, || result.borrow().is_some());
        drop(handle);
    };
    load(request(1));
    load(request(2));
    assert_eq!(loader.cache_bytes(), 128);
    // Using 1 makes 2 the least recently used; cached() does not touch.
    load(request(1));
    assert!(loader.cached(&request(2)).is_some());
    load(request(3));
    assert!(loader.cached(&request(2)).is_none());
    assert!(loader.cached(&request(1)).is_some());
    assert!(loader.cached(&request(3)).is_some());
    assert_eq!(loader.cache_bytes(), 128);
    // A pixmap above the whole budget is delivered, not cached.
    let big = bytes_request(solid_png(8, 8, [9, 9, 9, 255]));
    let result = slot();
    let _big = loader.load(big.clone(), store(&result));
    run_until(&event_loop, || result.borrow().is_some());
    assert!(result.borrow().as_ref().unwrap().is_ok());
    assert!(loader.cached(&big).is_none());
    assert_eq!(loader.cache_bytes(), 128);

    loader.invalidate(&request(1).source);
    assert!(loader.cached(&request(1)).is_none());
    assert_eq!(loader.cache_bytes(), 64);
    loader.clear_cache();
    assert_eq!(loader.cache_bytes(), 0);
}

#[test]
fn errors_reach_every_waiter() {
    let event_loop = EventLoop::new().unwrap();
    let loader = ImageLoader::new(&event_loop, empty_theme("errors")).unwrap();
    let request = bytes_request(b"not an image".to_vec());
    let (a, b) = (slot(), slot());
    let _a = loader.load(request.clone(), store(&a));
    let _b = loader.load(request.clone(), store(&b));
    run_until(&event_loop, || a.borrow().is_some() && b.borrow().is_some());
    assert!(matches!(
        a.borrow().as_ref().unwrap(),
        Err(ImageError::Format(_))
    ));
    assert!(matches!(
        b.borrow().as_ref().unwrap(),
        Err(ImageError::Format(_))
    ));
    assert!(loader.cached(&request).is_none());
    assert_eq!(loader.cache_bytes(), 0);

    let missing = slot();
    let _m = loader.load(
        LoadRequest {
            source: ImageSource::Path(temp_dir("errors-path").join("none.png")),
            size: None,
            scale: 1,
        },
        store(&missing),
    );
    run_until(&event_loop, || missing.borrow().is_some());
    assert!(matches!(
        missing.borrow().as_ref().unwrap(),
        Err(ImageError::Io(_))
    ));
}

#[test]
fn icon_sources_and_icon_changes() {
    let root = temp_dir("icons");
    let base = root.join("icons");
    write(
        &base.join("hicolor/index.theme"),
        b"[Icon Theme]\nName=Hicolor\nDirectories=16x16/apps,32x32/apps\n\
          [16x16/apps]\nSize=16\nType=Fixed\n[32x32/apps]\nSize=32\nType=Fixed\n",
    );
    write(
        &base.join("hicolor/16x16/apps/app.png"),
        &solid_png(16, 16, [255, 0, 0, 255]),
    );
    write(
        &base.join("hicolor/32x32/apps/app.png"),
        &solid_png(32, 32, [0, 0, 255, 255]),
    );
    let theme = IconTheme::with_search_path(
        "hicolor",
        IconSearchPath {
            base_dirs: vec![base.clone()],
            fallback_dirs: vec![],
        },
    );
    let event_loop = EventLoop::new().unwrap();
    let loader = ImageLoader::new(&event_loop, theme).unwrap();
    let changes = Rc::new(Cell::new(0));
    let counter = changes.clone();
    let subscription = loader.subscribe_icon_changes(move || counter.set(counter.get() + 1));

    let icon = |size: Option<(u32, u32)>, scale: u32| LoadRequest {
        source: ImageSource::Icon("app".into()),
        size,
        scale,
    };
    let load = |request: LoadRequest| {
        let result = slot();
        let handle = loader.load(request, store(&result));
        run_until(&event_loop, || result.borrow().is_some());
        drop(handle);
        result.borrow_mut().take().unwrap()
    };
    // 16 device pixels at scale 1: logical 16, the 16x16 file.
    let small = load(icon(Some((16, 16)), 1)).unwrap();
    assert_eq!(
        (small.width, small.height, small.pixel(0, 0)),
        (16, 16, [255, 0, 0, 255])
    );
    // 32 device pixels at scale 2: logical 16 at scale 2 matches no
    // directory (both have scale 1); the distances to 32 device pixels are
    // |16 - 32| = 16 and |32 - 32| = 0, so the 32x32 file, at 32 x 32.
    let hidpi = load(icon(Some((32, 32)), 2)).unwrap();
    assert_eq!(
        (hidpi.width, hidpi.height, hidpi.pixel(0, 0)),
        (32, 32, [0, 0, 255, 255])
    );
    // No size: logical 48; the closest is 32x32, at its own size.
    let default = load(icon(None, 1)).unwrap();
    assert_eq!((default.width, default.pixel(0, 0)), (32, [0, 0, 255, 255]));
    // Not found.
    let missing = loader.load(
        LoadRequest {
            source: ImageSource::Icon("absent".into()),
            size: None,
            scale: 1,
        },
        |_| {},
    );
    drop(missing);
    let absent = load(LoadRequest {
        source: ImageSource::Icon("absent".into()),
        size: None,
        scale: 1,
    });
    assert!(matches!(absent, Err(ImageError::NotFound(name)) if name == "absent"));
    assert!(loader.cached(&icon(Some((16, 16)), 1)).is_some());

    // A file appearing in a watched directory: cached icons dropped, the
    // subscribers run once, the new file is found.
    write(
        &base.join("hicolor/16x16/apps/absent.png"),
        &solid_png(16, 16, [0, 255, 0, 255]),
    );
    run_until(&event_loop, || changes.get() > 0);
    run_for(&event_loop, Duration::from_millis(30));
    assert!(loader.cached(&icon(Some((16, 16)), 1)).is_none());
    let found = load(LoadRequest {
        source: ImageSource::Icon("absent".into()),
        size: Some((16, 16)),
        scale: 1,
    })
    .unwrap();
    assert_eq!(found.pixel(0, 0), [0, 255, 0, 255]);

    // set_theme drops Icon results (not others) and notifies.
    let other = bytes_request(solid_png(2, 2, [1, 1, 1, 255]));
    load(other.clone()).unwrap();
    load(icon(Some((16, 16)), 1)).unwrap();
    let before = changes.get();
    loader.set_theme(empty_theme("icons-replaced"));
    assert_eq!(loader.theme().name(), "hicolor");
    assert!(loader.cached(&icon(Some((16, 16)), 1)).is_none());
    assert!(loader.cached(&other).is_some());
    run_until(&event_loop, || changes.get() == before + 1);
    assert!(matches!(
        load(icon(Some((16, 16)), 1)),
        Err(ImageError::NotFound(_))
    ));

    // Unsubscribed callbacks no longer run.
    drop(subscription);
    let before = changes.get();
    loader.set_theme(empty_theme("icons-replaced-again"));
    run_for(&event_loop, Duration::from_millis(30));
    assert_eq!(changes.get(), before);
}

#[test]
fn dropping_the_loader_drops_pending_callbacks() {
    let event_loop = EventLoop::new().unwrap();
    let called = Rc::new(Cell::new(false));
    let handle = {
        let loader = ImageLoader::new(&event_loop, empty_theme("drop")).unwrap();
        let flag = called.clone();
        loader.load(
            bytes_request(solid_png(64, 64, [3, 3, 3, 255])),
            move |_| flag.set(true),
        )
    };
    assert!(!handle.is_pending());
    run_for(&event_loop, Duration::from_millis(50));
    assert!(!called.get());
}

/// A theme named `name` in its own directory whose `app` icon is one colour.
fn one_icon_theme(tag: &str, rgba: [u8; 4]) -> IconTheme {
    let base = temp_dir(tag).join("icons");
    write(
        &base.join("hicolor/index.theme"),
        b"[Icon Theme]\nName=Hicolor\nDirectories=16x16/apps\n[16x16/apps]\nSize=16\nType=Fixed\n",
    );
    write(
        &base.join("hicolor/16x16/apps/app.png"),
        &solid_png(16, 16, rgba),
    );
    IconTheme::with_search_path(
        "hicolor",
        IconSearchPath {
            base_dirs: vec![base],
            fallback_dirs: vec![],
        },
    )
}

// Review regression: a load made after `set_theme` joined the icon job that
// was still pending from before the change, so it was answered from the old
// theme (and, not cached, with no further change notification to fix it).
#[test]
fn a_load_after_a_theme_change_does_not_join_the_old_job() {
    let event_loop = EventLoop::new().unwrap();
    let old_theme = one_icon_theme("stale-join-old", [255, 0, 0, 255]);
    let new_theme = one_icon_theme("stale-join-new", [0, 0, 255, 255]);
    let loader = ImageLoader::with_options(&event_loop, old_theme, one_worker(1 << 20)).unwrap();
    let request = LoadRequest {
        source: ImageSource::Icon("app".into()),
        size: Some((16, 16)),
        scale: 1,
    };
    let before = slot();
    let after = slot();
    // Nothing runs on the loop between these calls: the first job is still
    // pending when the theme changes and the second load is made.
    let first = loader.load(request.clone(), store(&before));
    loader.set_theme(new_theme);
    let second = loader.load(request.clone(), store(&after));
    run_until(&event_loop, || {
        before.borrow().is_some() && after.borrow().is_some()
    });
    drop((first, second));
    let after = after.borrow_mut().take().unwrap().unwrap();
    assert_eq!(after.pixel(0, 0), [0, 0, 255, 255]);
    // The waiter from before the change gets the current theme's icon too.
    let before = before.borrow_mut().take().unwrap().unwrap();
    assert_eq!(before.pixel(0, 0), [0, 0, 255, 255]);
    // And it is cached as the current theme's.
    assert_eq!(
        loader.cached(&request).unwrap().pixel(0, 0),
        [0, 0, 255, 255]
    );
}

// Review regression: an XPM colour with a multi-byte character among its
// digits panicked on a worker thread; the worker died and every later load
// waited forever.
#[test]
fn a_hostile_file_does_not_stop_the_workers() {
    let event_loop = EventLoop::new().unwrap();
    let loader =
        ImageLoader::with_options(&event_loop, empty_theme("hostile"), one_worker(1 << 20))
            .unwrap();
    let xpm = "/* XPM */\nstatic char *x[] = {\n\"1 1 1 1\",\n\". c #a\u{e9}aab\",\n\".\"};\n";
    let bad = slot();
    let _bad_handle = loader.load(bytes_request(xpm.as_bytes().to_vec()), store(&bad));
    let good = slot();
    let _good_handle = loader.load(bytes_request(solid_png(1, 1, [9, 9, 9, 255])), store(&good));
    run_until(&event_loop, || good.borrow().is_some());
    assert!(bad.borrow().as_ref().is_some_and(|result| result.is_ok()));
    assert_eq!(
        good.borrow_mut().take().unwrap().unwrap().pixel(0, 0),
        [9, 9, 9, 255]
    );
}
