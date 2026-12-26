# `hypertk-image`: the binding contract (batch 2)

Version 0.0.1. Owner: the image build agent. Binding as `docs/API.md` section
2 says: implement exactly the public items of `crates/image/src` (names,
signatures, auto traits, the semantics in their doc comments and below).
Where something cannot work as written, implement the closest working form,
keep every dependant compiling, and report it under `contract_issues`.

The items of `crates/image/src/lib.rs` that the toolkit codes against from
the start (`Pixmap`, `ImageSource`, `LoadRequest`, `ImageError`, `decode`,
`IconTheme` with `from_name` and `lookup`, `ImageLoader` with `new` and
`load`, `LoadHandle`) never change; everything else in the stubs is final
too. Private fields are placeholders: replace them, keeping the auto traits.

## 1. Place, dependencies, threading

- Layer B. Dependencies (already in the manifest): `hypertk-core`
  (`EventLoop`, `channel`, `watch_path`, `add_idle`, `XdgDirs`), `png` 0.18,
  `zune-jpeg` 0.5, `image-webp` 0.2, `resvg` 0.51 (default features off;
  `raster-images`, `svgz`; use its re-exports `resvg::usvg` and
  `resvg::tiny_skia`, never another version), `rustix`, `log`. Nothing else;
  `#![deny(unsafe_code)]` stays (nothing here needs `unsafe`).
- `Send + Sync`: `Pixmap`, `ImageSource`, `LoadRequest`, `ImageError`
  (`Send`), `IconTheme` (an `Arc`; its caches behind a `Mutex`), `IconSearchPath`,
  `DecodeOptions`, the free functions.
- `!Send` (the stubs fix it with `Rc`/`PhantomData<Rc<()>>`): `ImageLoader`
  (cheap `Clone`), `LoadHandle`, `Subscription`, `ThemeWatch`.
- Worker threads decode; results return through `EventLoop::channel`.
  Callbacks run on the loop's thread, never inside the call that started the
  load (a cache hit is delivered from an idle callback).

## 2. Pixels

- `Pixmap`: RGBA8, **premultiplied**, sRGB-encoded, rows tightly packed,
  `data.len() == width * height * 4`; this is what the renderer uploads
  (ARCHITECTURE.md sections 6 and 7: blending in encoded space).
- Premultiplying straight values: `c' = (c * a + 127) / 255` (integer
  arithmetic, per colour channel). `to_straight_rgba` inverts it as
  `c = min(255, (c' * 255 + a / 2) / a)`, 0 where `a == 0`.
- No colour management: gamma (`gAMA`, `cHRM`, `sRGB`, `iCCP`) and ICC
  profiles are ignored in every format; the stored values are taken as sRGB.
- Limits: an image wider or taller than 16384 pixels, or whose decoded
  output would exceed 256 MiB, fails with `ImageError::Format("too large")`
  before allocating.

## 3. Decoding

`decode_with` detects the format with `detect_format` (magic bytes as its doc
says; the extension is never used), decodes, then fits (section 4).
`decode` is `decode_with` without a resources directory; `decode_path`
reads the file and sets `resources_dir` to its parent. `image_size` reads
headers only.

- **PNG** (`png` 0.18): `Transformations::EXPAND` plus 16-to-8 bit
  stripping (`STRIP_16`, which takes the high byte), so palette (with `tRNS`),
  grey, grey+alpha, RGB, RGBA at 1, 2, 4, 8, 16 bits all end as 8-bit; grey
  is replicated to R, G, B; no alpha means 255. Interlaced images work. An
  APNG gives its default image. Premultiply.
- **JPEG** (`zune-jpeg` 0.5): output RGB (grey and CMYK converted by the
  decoder), alpha 255. The EXIF orientation is applied after decoding: read
  the APP1 `Exif\0\0` TIFF block the decoder exposes, IFD0 tag `0x0112`
  (SHORT, either byte order); 1 = as is, 2 = mirror horizontally, 3 = rotate
  180, 4 = mirror vertically, 5 = transpose (mirror along the main
  diagonal), 6 = rotate 90 clockwise, 7 = transverse, 8 = rotate 90
  counter-clockwise (TIFF 6.0 / EXIF 2.32). Missing or other values: 1.
  `image_size` reports the size after orientation.
- **WebP** (`image-webp` 0.2): lossy, lossless, with and without alpha
  (VP8, VP8L, VP8X with ALPH). An animation gives its first frame composited
  on a transparent canvas of the animation's size. Premultiply.
- **SVG and SVGZ** (`resvg::usvg` 0.51): `usvg::Options` with
  `resources_dir` from the options, an empty font database (text nodes are
  not rendered: no text support, as icons carry text as paths), everything
  else default; relative `href`s resolve against `resources_dir` (none:
  not loaded). Intrinsic size: the tree's `size()`. The pixmap size is
  `fit_size(intrinsic, size)` when `size` is given, else
  `ceil(intrinsic * scale)`; render with `resvg::render` into a
  `tiny_skia::Pixmap` of that size with the transform
  `scale(w / intrinsic_w, h / intrinsic_h)`; tiny-skia's output is already
  premultiplied RGBA8 and is taken as is. Vector images are never resampled.
- **XPM** (legacy icons in pixmaps directories): XPM3 (`/* XPM */` C array)
  and XPM2 (`! XPM2`). Values line `width height ncolors cpp [x_hot y_hot]`;
  colour lines use the `c` key (else `g`, `g4`, `m`, `s` in that order of
  preference) with `#RGB`, `#RRGGBB`, `#RRRRGGGGBBBB` (high bytes),
  `None`/`none` (transparent) and the X11 names `black`, `white`, `red`,
  `green`, `blue`, `yellow`, `cyan`, `magenta`, `gray`/`grey`; any other name
  decodes as black with one `log::warn!` per image. Malformed data is
  `ImageError::Format`.
- Errors: I/O as `ImageError::Io`; unknown magic, truncated or corrupt data,
  unsupported variants as `ImageError::Format(<what>)`. Never panic on input.

## 4. Fitting and resampling

- `fit_size(size, bounds)`: `s = min(bw / w, bh / h)` (f64); result
  `(max(1, round(w * s)), max(1, round(h * s)))`, round half away from zero.
  It upscales too. A zero in `size` or `bounds` gives `(1, 1)`.
- Raster images decoded with `size: Some(bounds)` are resampled to
  `fit_size(own, bounds)` with `resize` unless that equals their own size.
  `scale` does not affect raster images (only SVG intrinsic sizing and icon
  lookup).
- `resize`: separable, horizontal pass then vertical, on the premultiplied
  values as f32. For an axis of source length `n` and destination length
  `m`: ratio `r = n / m`, support factor `f = max(1, r)`; output sample `i`
  has centre `s = (i + 0.5) * r - 0.5`; taps `j` from `floor(s - 2f)` to
  `ceil(s + 2f)` with weight `K((j - s) / f)` where `K` is Catmull-Rom
  (Keys' cubic with a = -0.5): `K(x) = 1.5|x|^3 - 2.5|x|^2 + 1` for
  `|x| < 1`, `-0.5|x|^3 + 2.5|x|^2 - 4|x| + 2` for `1 <= |x| < 2`, else 0.
  Taps outside `0..n` are dropped and the remaining weights renormalised to
  sum 1. The final values are rounded half up, clamped to 0..=255, and each
  colour channel clamped to at most the pixel's alpha. The intermediate
  image between the passes stays f32.

## 5. Icon themes

Written from the Icon Theme Specification 0.13.

- **Search path** (`IconSearchPath::from_xdg`): base directories
  `$HOME/.icons`, `$XDG_DATA_HOME/icons` (default `$HOME/.local/share/icons`,
  as `XdgDirs` resolves it), each `$XDG_DATA_DIRS/icons` in order; fallback
  directory `/usr/share/pixmaps`. `IconTheme::from_name` uses
  `XdgDirs::from_env()`.
- **Theme directory**: `<base>/<theme>/` in every base directory that has
  it; `index.theme` is read from the first base directory that has one
  (group `[Icon Theme]`: `Inherits` (comma separated), `Directories`,
  `ScaledDirectories`; one group per directory with `Size` (required; a
  directory without it is skipped), `Scale` (default 1), `Type` (`Fixed`,
  `Scalable`, `Threshold`; default `Threshold`), `MaxSize` and `MinSize`
  (default `Size`), `Threshold` (default 2)). `Directories` and
  `ScaledDirectories` together form the directory list, in that order, each
  name once. A theme without `index.theme` does not exist.
- **Chain** (`chain()`): the theme (or `hicolor` when it does not exist),
  then its `Inherits`, recursively depth first in listed order, each theme
  once, missing themes skipped, `hicolor` excluded; then `hicolor` last
  (when it exists).
- **Lookup** (`lookup(icon, size, scale)`), the specification's
  pseudo-code:
  - `icon` starting with `/`: that file if it is a regular file, else
    `None` (no theme lookup). An `icon` ending in `.png`, `.svg` or `.xpm`
    is looked up without the extension (desktop entries sometimes give one).
  - For each theme of the chain: `LookupIcon`: first pass over the
    directory list, for each directory over the base directories in order,
    for each extension `png`, `svg`, `xpm`: the first existing
    `<base>/<theme>/<dir>/<icon>.<ext>` whose directory
    `DirectoryMatchesSize(dir, size, scale)`; second pass the same, keeping
    the file with the smallest `DirectorySizeDistance` (strictly smaller
    replaces). The first theme with a result wins.
  - Then `LookupFallbackIcon`: `<base>/<icon>.<ext>` for each base
    directory, then `<fallback>/<icon>.<ext>`, extensions in the same order.
  - `DirectoryMatchesSize`: `Scale == scale` and Fixed: `Size == size`;
    Scalable: `MinSize <= size <= MaxSize`; Threshold:
    `Size - Threshold <= size <= Size + Threshold`.
  - `DirectorySizeDistance` (with `s = size * scale`): Fixed:
    `|Size * Scale - s|`; Scalable: `MinSize * Scale - s` below,
    `s - MaxSize * Scale` above, else 0; Threshold: below
    `(Size - Threshold) * Scale` it is `MinSize * Scale - s`, above
    `(Size + Threshold) * Scale` it is `s - MaxSize * Scale`, else 0 (the
    specification's text, `MinSize`/`MaxSize` included, as written).
- **Caches**: existence checks use cached directory listings (one
  `read_dir` per `<base>/<theme>/<dir>`, missing directories cached as
  empty) and cached parsed `index.theme` files; nothing calls `stat` per
  candidate. `invalidate()` drops them. `watch()` adds hypertk-core
  inotify watches (`CREATE | DELETE | MOVED_FROM | MOVED_TO | CLOSE_WRITE |
  DELETE_SELF`) on each existing base directory, each existing theme
  directory of the chain and each of its existing icon directories, and the
  fallback directories; any event invalidates, re-arms the watches (new
  directories), and runs `changed` once per loop iteration at most.
- `lookup_with_fallbacks` strips trailing `-part`s one at a time until a
  lookup succeeds or no `-` is left.

## 6. The loader

- `ImageLoader::new(event_loop, theme)` = `with_options(...,
  LoaderOptions::default())`; it starts `workers` threads and
  `theme.watch(...)` on the loop.
- `load(request, done)`: key = the request (its `Hash`/`Eq`). Cached
  result: delivered on an idle callback. Same key pending: the waiter joins
  it (one decode). Otherwise queued FIFO for the workers. A worker resolves
  the source: `Path` with `decode_path`; `Bytes` with `decode`; `Icon` by
  `theme.lookup(name, logical, scale)` where `logical = ceil(max(w, h) /
  scale)` for `size: Some((w, h))` and 48 for `None` (not found:
  `ImageError::NotFound(name)`), then `decode_path` of the file. The result
  goes back over the channel; every waiter whose handle is alive gets it
  (the `Arc<Pixmap>` is shared).
- Cancellation: dropping a `LoadHandle` (or `cancel`) removes its waiter;
  its callback never runs. A job whose waiters are all gone is skipped if
  not started; a finished one is still cached.
- Cache: LRU by key with a byte budget (`Pixmap::byte_len`); a hit makes the
  entry most recent; inserting evicts least recent entries until the total
  fits; a pixmap larger than the whole budget is delivered but not cached.
  Errors are not cached, except `NotFound` of `Icon` sources (cached until
  the next icon change). `cached()` peeks without touching the LRU order.
- Icon changes: the theme watch firing, or `set_theme`, drops cached `Icon`
  results (and negative entries) and runs the `subscribe_icon_changes`
  callbacks once on the loop's thread. `invalidate(source)` drops the
  entries of that source; `clear_cache` all.
- Dropping the last `ImageLoader` clone closes the queue; workers finish
  their current job and exit (no join on the main thread); pending callbacks
  are dropped.

## 7. Tests and where their expectations come from

- PNG variants (palette with `tRNS`, grey 1/2/4/8/16-bit, grey with
  `tRNS`, grey+alpha, RGB16, RGBA16, RGBA, APNG) are encoded by the tests
  with the `png` crate; the Adam7-interlaced PNG is built chunk by chunk
  (stored deflate blocks, CRC by hand), since the `png` encoder does not
  interlace. Expected pixels follow from the PNG specification.
- Fixtures under `crates/image/tests/fixtures/`, committed, made once with
  the system's tools and described (tool and generator) in
  `tests/fixtures/README.md`: Python's Pillow (`PIL`) for baseline,
  progressive and greyscale JPEG and lossy, lossless, alpha and animated
  WebP; exiv2 to set the EXIF orientation (1 to 8) on a small asymmetric
  JPEG. Expected pixels: what Pillow decodes (stored next
  to the fixture as raw RGBA or as listed values in the test); lossy formats
  within a tolerance of 2 per channel, lossless exact. Never values obtained
  by running this crate.
- SVG: small hand-written files whose result follows from the SVG
  specification (an opaque full-viewBox `rect` gives exactly its colour;
  `viewBox` scaling; a half-covering rect gives exact pixels away from the
  edge; `opacity="0.5"` on white gives 128 ± 1 premultiplied); a relative
  `<image href>` resolved against the file's directory; text ignored.
- XPM: a hand-written XPM3 and XPM2 file with `None` and hex colours.
- `resize`: values computed from the kernel definition of section 4 by hand
  (constant images stay exactly constant; a 4:2 downscale of a known row;
  colour never exceeds alpha), and `fit_size` cases from its formula.
- Icon themes: a fixture tree under `CARGO_TARGET_TMPDIR` built by the test
  (two themes with `Inherits`, `hicolor`, Fixed/Scalable/Threshold and
  scaled directories, a pixmaps fallback) with expected files chosen by
  hand from the specification's pseudo-code; an inotify test (an icon file
  created after the first lookup is found after the change callback).
  Never the real `/usr/share/icons` or the user's directories.
- Loader: on an `EventLoop` in the test: coalescing (two loads, one decode:
  count with a `Bytes` source decoded through a counting hook in tests, or
  observe one worker job via `cache_bytes`), cancellation (callback never
  runs), LRU eviction order with a small budget, delivery on the loop's
  thread, `cached()`.
- Done: build, tests, clippy `-D warnings`, the glibc check, and
  `cargo check --workspace --all-targets` (the toolkit depends on this
  crate).

## 8. Implementation notes (where the text above left a choice)

- WebP animation: `image-webp` composites on a transparent canvas, but an
  animated file whose VP8X header lacks the alpha flag is decoded as RGB,
  so the canvas outside the first frame comes out opaque black there (as
  libwebp/Pillow show it). Files with the alpha flag behave as section 3
  says.
- XPM: `#RGB` repeats each digit (`#f80` = `#ff8800`); longer forms take
  the high byte of each component; `gray`/`grey` is X11's (190, 190, 190).
- SVG: an absolute `href` path is loaded even without `resources_dir`
  (usvg's default resolver); only relative ones need it. A panic inside a
  third-party decoder on bad input is caught and becomes
  `ImageError::Format`.
- Icon lookup: an `icon` that contains `/` without starting with it, or is
  empty, gives `None`. Existence comes from directory listings (names,
  symbolic links included; no file-type check), as section 5 requires.
- Loader: a failing `theme.watch` (no inotify, watch limit) is logged with
  `log::warn!` and the loader works without icon change notifications;
  `new` fails only when the channel or a worker thread cannot be created.
  An `Icon` result that was looked up before an icon change is delivered
  to its waiters but not cached. A job cancelled before it started is
  restarted when an equal request joins it before the worker skipped it.
  A load of an `Icon` source made after an icon change does not join a job
  still pending from before it: that job is replaced by one in the current
  theme, whose result every waiter gets. A panic while a worker resolves a
  request (no decoder is known to panic) becomes `ImageError::Format`
  instead of ending the worker.
- SVGZ: the crate decompresses gzip data itself (RFC 1951/1952, first
  member, CRC-32 and length checked) before `usvg` parses it, for the
  document and for SVG images it embeds (`data:` URLs) or references;
  more than 64 MiB of output is `ImageError::Format("too large")` for the
  document and leaves an embedded or referenced image out. (`usvg`'s own
  decompression reads to the end: a few hundred kilobytes could make it
  allocate gigabytes.)
- XPM: a hex colour with a character that is not a hex digit is an
  unknown colour (black, logged once), like an unknown name.
