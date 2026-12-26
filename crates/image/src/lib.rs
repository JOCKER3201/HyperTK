//! HyperTK, no upstream counterpart: crate root of `hypertk-image`.
//!
//! Image decoding (PNG, JPEG, WebP, SVG through `resvg`), freedesktop icon
//! themes and an asynchronous loader whose results arrive on the event loop's
//! thread. The public interface is fixed in `docs/api/hypertk-image.md`.
//!
//! The items in this file are the cross-crate contract the toolkit (`hypertk`'s
//! `Image` and `Icon` elements) codes against from the start of batch 2: their
//! names and signatures do not change. The crate's own work adds to them.
//!
//! Threading: [`Pixmap`], [`ImageSource`], [`LoadRequest`], [`IconTheme`]
//! and the free functions are `Send + Sync` (workers use them);
//! [`ImageLoader`], [`LoadHandle`] and [`Subscription`] are `!Send`: they
//! live on the thread of the event loop the loader was made with.

#![deny(unsafe_code)]
mod decode;
pub mod format;
mod inflate;
mod loader;
pub mod scale;
pub mod theme;
mod xpm;

use std::fmt;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use hypertk_core::{EventLoop, XdgDirs};

pub use format::{ImageFormat, detect_format};
pub use scale::{fit_size, resize};
pub use theme::{IconSearchPath, ThemeWatch};

/// Decoded pixels: premultiplied RGBA, 8 bits per channel, sRGB-encoded, rows
/// tightly packed (`data.len() == width * height * 4`).
#[derive(Clone, PartialEq, Eq)]
pub struct Pixmap {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Pixmap {
    /// A transparent pixmap.
    pub fn new(width: u32, height: u32) -> Pixmap {
        Pixmap {
            width,
            height,
            data: vec![0; width as usize * height as usize * 4],
        }
    }

    /// From straight (not premultiplied) sRGB RGBA8, premultiplying each
    /// pixel: `c' = (c * a + 127) / 255` in integers. Panics when `data` has
    /// not `width * height * 4` bytes (a bug of the caller).
    pub fn from_straight_rgba(width: u32, height: u32, data: Vec<u8>) -> Pixmap {
        assert_eq!(
            data.len(),
            width as usize * height as usize * 4,
            "Pixmap::from_straight_rgba: wrong data length"
        );
        let mut data = data;
        for pixel in data.as_chunks_mut::<4>().0 {
            let alpha = u32::from(pixel[3]);
            if alpha == 255 {
                continue;
            }
            for c in &mut pixel[..3] {
                *c = ((u32::from(*c) * alpha + 127) / 255) as u8;
            }
        }
        Pixmap {
            width,
            height,
            data,
        }
    }

    /// The pixels as straight RGBA8 (`c = (c' * 255 + a / 2) / a`, 0 where
    /// `a == 0`): what colour extraction (`hypertk-color`) reads.
    pub fn to_straight_rgba(&self) -> Vec<u8> {
        let mut data = self.data.clone();
        for pixel in data.as_chunks_mut::<4>().0 {
            let alpha = u32::from(pixel[3]);
            match alpha {
                255 => {}
                0 => pixel[..3].fill(0),
                _ => {
                    for c in &mut pixel[..3] {
                        *c = ((u32::from(*c) * 255 + alpha / 2) / alpha).min(255) as u8;
                    }
                }
            }
        }
        data
    }

    /// Bytes of pixel data (what the loader's cache budget counts).
    pub fn byte_len(&self) -> usize {
        self.data.len()
    }

    /// The premultiplied RGBA of one pixel; panics out of bounds.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        [
            self.data[i],
            self.data[i + 1],
            self.data[i + 2],
            self.data[i + 3],
        ]
    }
}

impl fmt::Debug for Pixmap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pixmap")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

/// Where an image comes from.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ImageSource {
    /// A file. The format is taken from the contents (magic bytes), not from
    /// the extension.
    Path(PathBuf),
    /// Encoded bytes in memory.
    Bytes(Arc<[u8]>),
    /// A freedesktop icon name (`firefox`, `folder-documents`) or an absolute
    /// path, as a desktop entry's `Icon` key holds it; looked up in the
    /// loader's icon theme.
    Icon(String),
}

/// One load: the size is in device pixels. `None` keeps the image's own size
/// (for SVG, its intrinsic size times `scale`). An image is scaled to fit the
/// size, keeping its aspect ratio.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LoadRequest {
    pub source: ImageSource,
    pub size: Option<(u32, u32)>,
    /// The output's integer buffer scale used for icon lookup (1, 2, ...).
    pub scale: u32,
}

/// Why an image could not be loaded.
#[derive(Debug)]
pub enum ImageError {
    Io(std::io::Error),
    /// Unknown or corrupt data, or an unsupported variant of a format.
    Format(String),
    /// An icon name the theme chain does not have.
    NotFound(String),
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImageError::Io(error) => write!(f, "{error}"),
            ImageError::Format(message) => write!(f, "image format error: {message}"),
            ImageError::NotFound(name) => write!(f, "icon not found: {name}"),
        }
    }
}

impl std::error::Error for ImageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ImageError::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<std::io::Error> for ImageError {
    fn from(error: std::io::Error) -> ImageError {
        ImageError::Io(error)
    }
}

/// Decodes encoded bytes (PNG, JPEG, WebP or SVG) synchronously, scaled to fit
/// `size` (device pixels) when given. The loader's workers call this; so do
/// tests.
pub fn decode(bytes: &[u8], size: Option<(u32, u32)>, scale: u32) -> Result<Pixmap, ImageError> {
    decode_with(
        bytes,
        &DecodeOptions {
            size,
            scale,
            resources_dir: None,
        },
    )
}

/// Options of [`decode_with`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodeOptions<'a> {
    /// Fit into this many device pixels, keeping the aspect ratio; `None`:
    /// the image's own size (SVG: intrinsic size times `scale`).
    pub size: Option<(u32, u32)>,
    /// Device pixels per logical pixel, at least 1 (0 is treated as 1).
    pub scale: u32,
    /// Where an SVG's relative `href`s resolve (its file's directory);
    /// `None`: relative references are not loaded.
    pub resources_dir: Option<&'a Path>,
}

/// [`decode`] with all options: PNG, JPEG, WebP, SVG/SVGZ and XPM, the format
/// from the magic bytes ([`detect_format`]).
pub fn decode_with(bytes: &[u8], options: &DecodeOptions<'_>) -> Result<Pixmap, ImageError> {
    decode::decode_with(bytes, options)
}

/// Reads and decodes a file; an SVG's relative resources resolve against the
/// file's directory.
pub fn decode_path(
    path: &Path,
    size: Option<(u32, u32)>,
    scale: u32,
) -> Result<Pixmap, ImageError> {
    let bytes = std::fs::read(path)?;
    decode_with(
        &bytes,
        &DecodeOptions {
            size,
            scale,
            resources_dir: path.parent(),
        },
    )
}

/// The image's own size in pixels from its header, without decoding the
/// pixels (JPEG: after the EXIF orientation; SVG: the intrinsic size rounded
/// up, at scale 1).
pub fn image_size(bytes: &[u8]) -> Result<(u32, u32), ImageError> {
    decode::image_size(bytes)
}

/// A freedesktop icon theme (Icon Theme Specification) with its inherited
/// themes and `hicolor`, plus the `pixmaps` fallback. Cheap to clone.
#[derive(Clone)]
pub struct IconTheme {
    inner: Arc<theme::ThemeInner>,
}

impl fmt::Debug for IconTheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IconTheme")
            .field("name", &self.inner.name())
            .finish_non_exhaustive()
    }
}

impl IconTheme {
    /// The theme of that name from the XDG data directories, or `hicolor` when
    /// it does not exist.
    pub fn from_name(name: &str) -> IconTheme {
        IconTheme::from_name_in(name, &XdgDirs::from_env())
    }

    /// The file that best matches `icon` at `size` logical pixels and `scale`,
    /// by the specification's lookup algorithm; `None` when no theme of the
    /// chain and no fallback has it.
    pub fn lookup(&self, icon: &str, size: u32, scale: u32) -> Option<PathBuf> {
        self.inner.lookup(icon, size, scale)
    }

    /// The theme of that name in an explicit search path (tests, programs
    /// with their own directories); `hicolor` when it does not exist there.
    pub fn with_search_path(name: &str, search_path: IconSearchPath) -> IconTheme {
        IconTheme {
            inner: Arc::new(theme::ThemeInner::new(name, search_path)),
        }
    }

    /// [`IconTheme::from_name`] with the directories of `xdg`.
    pub fn from_name_in(name: &str, xdg: &XdgDirs) -> IconTheme {
        IconTheme::with_search_path(name, IconSearchPath::from_xdg(xdg))
    }

    /// The name of the theme this was made for when it exists, else `hicolor`.
    pub fn name(&self) -> String {
        self.inner.name()
    }

    /// The themes searched, in order: this one, its `Inherits` depth first
    /// (each theme once, missing ones skipped), then `hicolor`.
    pub fn chain(&self) -> Vec<String> {
        self.inner.chain().to_vec()
    }

    /// The search path.
    pub fn search_path(&self) -> IconSearchPath {
        self.inner.search_path().clone()
    }

    /// [`IconTheme::lookup`] for each name in turn: the first found.
    pub fn lookup_first(&self, icons: &[&str], size: u32, scale: u32) -> Option<PathBuf> {
        icons.iter().find_map(|icon| self.lookup(icon, size, scale))
    }

    /// [`IconTheme::lookup`], then the name without its last `-part`, and so
    /// on (`folder-documents-symbolic`, `folder-documents`, `folder`).
    pub fn lookup_with_fallbacks(&self, icon: &str, size: u32, scale: u32) -> Option<PathBuf> {
        let mut name = icon;
        loop {
            if let Some(path) = self.lookup(name, size, scale) {
                return Some(path);
            }
            name = name.rsplit_once('-')?.0;
        }
    }

    /// Forgets every cached directory listing and `index.theme`.
    pub fn invalidate(&self) {
        self.inner.invalidate()
    }

    /// Watches the search path with inotify on `event_loop`: a change in a
    /// base directory, a theme directory or one of its icon directories
    /// invalidates the cached listings and runs `changed`. The watch ends
    /// when the returned value is dropped.
    pub fn watch(
        &self,
        event_loop: &EventLoop,
        changed: impl FnMut() + 'static,
    ) -> std::io::Result<ThemeWatch> {
        theme::watch(self, event_loop, changed)
    }
}

/// Loads images on worker threads and calls back on the event loop's thread.
/// Results are cached by request; equal requests share one decode.
///
/// `!Send`; cheap to clone (clones share the workers, the cache and the theme).
#[derive(Clone)]
pub struct ImageLoader {
    inner: Rc<loader::LoaderInner>,
}

impl fmt::Debug for ImageLoader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImageLoader")
            .field("cache_bytes", &self.inner.cache_bytes())
            .finish_non_exhaustive()
    }
}

/// Options of [`ImageLoader::with_options`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoaderOptions {
    /// Worker threads (at least 1). Default: `available_parallelism()`
    /// clamped to 1..=4.
    pub workers: usize,
    /// Byte budget of the cache of decoded pixmaps ([`Pixmap::byte_len`]);
    /// least recently used entries go first. Default 64 MiB.
    pub cache_bytes: usize,
}

impl Default for LoaderOptions {
    fn default() -> LoaderOptions {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .clamp(1, 4);
        LoaderOptions {
            workers,
            cache_bytes: 64 << 20,
        }
    }
}

impl ImageLoader {
    /// A loader whose callbacks run on `event_loop` and whose `Icon` sources
    /// are looked up in `theme`.
    pub fn new(event_loop: &EventLoop, theme: IconTheme) -> std::io::Result<ImageLoader> {
        ImageLoader::with_options(event_loop, theme, LoaderOptions::default())
    }

    /// Starts a load. `done` runs once on the loop's thread, unless the
    /// returned handle is dropped first, which cancels the load.
    pub fn load(
        &self,
        request: LoadRequest,
        done: impl FnOnce(Result<Arc<Pixmap>, ImageError>) + 'static,
    ) -> LoadHandle {
        let id = self.inner.load(request, Box::new(done));
        LoadHandle {
            loader: Rc::downgrade(&self.inner),
            id,
        }
    }

    /// [`ImageLoader::new`] with explicit options.
    pub fn with_options(
        event_loop: &EventLoop,
        theme: IconTheme,
        options: LoaderOptions,
    ) -> std::io::Result<ImageLoader> {
        Ok(ImageLoader {
            inner: loader::create(event_loop, theme, options)?,
        })
    }

    /// The cached result of an equal request, without loading.
    pub fn cached(&self, request: &LoadRequest) -> Option<Arc<Pixmap>> {
        self.inner.cached(request)
    }

    /// The icon theme `Icon` sources are looked up in.
    pub fn theme(&self) -> IconTheme {
        self.inner.theme()
    }

    /// Replaces the icon theme: cached `Icon` results are dropped and the
    /// icon-change subscribers run.
    pub fn set_theme(&self, theme: IconTheme) {
        self.inner.set_theme(theme)
    }

    /// Runs `callback` on the loop's thread whenever `Icon` results may have
    /// changed (theme replaced, icon directories changed on disk): the
    /// toolkit reloads its icons then.
    pub fn subscribe_icon_changes(&self, callback: impl FnMut() + 'static) -> Subscription {
        self.inner
            .subscribe(Rc::new(std::cell::RefCell::new(callback)))
    }

    /// Drops the cached results of a source (all sizes); pending loads finish.
    pub fn invalidate(&self, source: &ImageSource) {
        self.inner.invalidate(source)
    }

    /// Drops every cached result.
    pub fn clear_cache(&self) {
        self.inner.clear_cache()
    }

    /// Bytes the cache holds now.
    pub fn cache_bytes(&self) -> usize {
        self.inner.cache_bytes()
    }
}

/// A pending load; dropping it cancels the load and its callback.
pub struct LoadHandle {
    loader: Weak<loader::LoaderInner>,
    id: u64,
}

impl Drop for LoadHandle {
    fn drop(&mut self) {
        if let Some(loader) = self.loader.upgrade() {
            loader.cancel(self.id);
        }
    }
}

impl fmt::Debug for LoadHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadHandle")
            .field("pending", &self.is_pending())
            .finish()
    }
}

impl LoadHandle {
    /// Whether the callback has not run yet.
    pub fn is_pending(&self) -> bool {
        self.loader
            .upgrade()
            .is_some_and(|loader| loader.is_pending(self.id))
    }

    /// Cancels the load (as dropping does).
    pub fn cancel(self) {
        drop(self)
    }
}

/// A callback registration; dropping it unsubscribes (the pattern of the
/// service crates, `docs/api/hypertk-svc-desktop.md`; the type lives in
/// `hypertk-core`).
pub use hypertk_core::Subscription;
