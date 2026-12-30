//! HyperTK, no upstream counterpart: screenshots and the colour picker,
//! written from ext-image-copy-capture-v1, wlr-screencopy-unstable-v1
//! (version 3), hyperwm-toplevel-export-v1 and xdg-output-unstable-v1.
//! Owner: svc-wayland-capture.
//!
//! Screenshots are taken into `wl_shm` buffers (CPU-readable; no GPU work):
//! the backend table of [`capture`](crate::capture) applies, except that a
//! `region` of an output uses wlr-screencopy's `capture_output_region`
//! (logical coordinates; the compositor maps scale and transform) when it is
//! bound, and otherwise captures the whole output and crops in buffer
//! pixels (`region` scaled by the buffer width over the output's logical
//! width from `zxdg_output_v1.logical_size`, transformed by the frame's
//! transform). The pixels are converted to premultiplied RGBA8 upright (the
//! buffer transform undone): 8-bit formats as they are (X formats opaque),
//! 10-bit formats (`XRGB2101010` and the like) rounded to 8 bits. The values
//! are whatever encoding the compositor captures in, and the conversion does
//! not touch the colour: HyperWM (and Hyprland) always capture in sRGB, so on
//! an HDR output the capture is the output tonemapped to sRGB SDR (203 cd/m²
//! become sRGB white), not its PQ or HLG signal, and SDR content is captured
//! exactly. A caller must not tag or convert the pixels by the output's own
//! colour description ([`OutputColors`](crate::OutputColors)): it describes
//! the output, not the capture.
//!
//! The replacement of the QML shell's `dms screenshot` and `dms color pick`
//! (hyper-shell-rust's PORT-MAP, section 3).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::poll_fn;
use std::io::{self, Write};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Poll, Waker};
use std::time::Duration;

use hypertk_core::geom::{Color, IRect};
use hypertk_image::Pixmap;
use hypertk_protocols::wayland;
use hypertk_scene::BufferTransform;
use hypertk_wayland_client::Proxy;

use crate::capture::{
    BackendEvent, Capture, CaptureBuffer, CaptureInner, CaptureSource, Failure,
    READABLE_SHM_FORMATS, Session, Target, XdgOutput, to_rgba,
};
use crate::error::Error;

/// Options of a screenshot.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct ScreenshotOptions {
    /// Draw the cursor.
    pub paint_cursor: bool,
}

/// One captured frame in memory.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Screenshot {
    /// The pixels, upright, premultiplied RGBA8 (sRGB-encoded for SDR
    /// outputs).
    pub pixmap: Pixmap,
    /// The buffer size the compositor gave before cropping and rotating.
    pub buffer_size: (u32, u32),
}

/// Straight (unpremultiplied) RGBA8 of premultiplied RGBA8.
fn unpremultiply(data: &[u8]) -> Vec<u8> {
    let mut out = data.to_vec();
    for px in out.as_chunks_mut::<4>().0 {
        let a = u32::from(px[3]);
        if a == 0 {
            px[..3].fill(0);
        } else if a < 255 {
            for c in &mut px[..3] {
                *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    out
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

impl Screenshot {
    /// The PNG encoding (8-bit RGBA, straight alpha as PNG requires).
    pub fn encode_png(&self) -> io::Result<Vec<u8>> {
        let (width, height) = (self.pixmap.width, self.pixmap.height);
        if width == 0 || height == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "an empty screenshot has no PNG encoding",
            ));
        }
        let data = unpremultiply(&self.pixmap.data);
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().map_err(io::Error::other)?;
            writer.write_image_data(&data).map_err(io::Error::other)?;
        }
        Ok(out)
    }

    /// Writes the PNG encoding to `path` atomically (a temporary file in
    /// the same directory, then a rename).
    pub fn save_png(&self, path: &Path) -> io::Result<()> {
        let data = self.encode_png()?;
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the path names no file"))?;
        let dir = match path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir,
            _ => Path::new("."),
        };
        let mut temp_name = std::ffi::OsString::from(".");
        temp_name.push(name);
        temp_name.push(format!(
            ".{}.{}.tmp",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let temp = dir.join(temp_name);
        let result = (|| {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?;
            file.write_all(&data)?;
            file.sync_all()?;
            std::fs::rename(&temp, path)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        result
    }
}

/// The pixels of a `width × height` RGBA8 buffer turned upright: the
/// inverse of `transform` applied (`BufferTransform::buffer_point`, which
/// follows wlroots' `wlr_box_transform`). Returns the upright size too.
pub(crate) fn upright(
    data: &[u8],
    width: u32,
    height: u32,
    transform: BufferTransform,
) -> (Vec<u8>, u32, u32) {
    let (uw, uh) = transform.upright_size(width, height);
    if transform == BufferTransform::Normal {
        return (data.to_vec(), uw, uh);
    }
    let mut out = vec![0u8; uw as usize * uh as usize * 4];
    for y in 0..uh {
        for x in 0..uw {
            let s = (x as f32 + 0.5) / uw as f32;
            let t = (y as f32 + 0.5) / uh as f32;
            let (u, v) = transform.buffer_point(s, t);
            let bx = ((u * width as f32).floor() as u32).min(width - 1);
            let by = ((v * height as f32).floor() as u32).min(height - 1);
            let from = (by as usize * width as usize + bx as usize) * 4;
            let to = (y as usize * uw as usize + x as usize) * 4;
            out[to..to + 4].copy_from_slice(&data[from..from + 4]);
        }
    }
    (out, uw, uh)
}

/// Crops an RGBA8 picture to `rect` (in its pixels, clamped).
fn crop(data: &[u8], width: u32, height: u32, rect: IRect) -> Option<Pixmap> {
    let x0 = rect.x.clamp(0, width as i32) as u32;
    let y0 = rect.y.clamp(0, height as i32) as u32;
    let x1 = (rect.x + rect.width).clamp(0, width as i32) as u32;
    let y1 = (rect.y + rect.height).clamp(0, height as i32) as u32;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let (w, h) = (x1 - x0, y1 - y0);
    let mut out = Vec::with_capacity(w as usize * h as usize * 4);
    for y in y0..y1 {
        let start = (y as usize * width as usize + x0 as usize) * 4;
        out.extend_from_slice(&data[start..start + w as usize * 4]);
    }
    Some(Pixmap {
        width: w,
        height: h,
        data: out,
    })
}

/// The events of a screenshot's session, waited for asynchronously.
#[derive(Default)]
struct Inbox {
    events: VecDeque<BackendEvent>,
    waker: Option<Waker>,
}

async fn next_event(inbox: &Rc<RefCell<Inbox>>) -> BackendEvent {
    poll_fn(|cx| {
        let mut inbox = inbox.borrow_mut();
        match inbox.events.pop_front() {
            Some(event) => Poll::Ready(event),
            None => {
                inbox.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    })
    .await
}

/// The `zxdg_output_v1` logical size of `output`, created on first use;
/// `None` without `zxdg_output_manager_v1`.
async fn logical_size(capture: &Rc<CaptureInner>, output: &Proxy) -> Option<(i32, i32)> {
    let manager = capture.xdg_output_manager.as_ref()?;
    let (size, waker) = {
        let mut outputs = capture.xdg_outputs.borrow_mut();
        outputs.retain(|o| !o.output.is_destroyed());
        match outputs.iter().find(|o| o.output == *output) {
            Some(o) => (o.logical_size.clone(), o.waker.clone()),
            None => {
                let wrapper = wayland::CcWlOutput::new(output.create_wrapper());
                let xdg = manager.send_get_xdg_output(&wrapper);
                // The wrapper only names the output: dropping it sends nothing.
                if let Some(proxy) = wrapper.proxy() {
                    proxy.destroy();
                }
                let xdg = hypertk_protocols::xdg_output_unstable_v1::CcZxdgOutputV1::new(xdg?);
                let size: Rc<Cell<Option<(i32, i32)>>> = Rc::new(Cell::new(None));
                let waker: Rc<RefCell<Option<Waker>>> = Rc::new(RefCell::new(None));
                let (s, w) = (size.clone(), waker.clone());
                xdg.set_logical_size(move |_, width, height| {
                    s.set(Some((width, height)));
                    if let Some(waker) = w.borrow_mut().take() {
                        waker.wake();
                    }
                });
                outputs.push(XdgOutput {
                    output: output.clone(),
                    xdg,
                    logical_size: size.clone(),
                    waker: waker.clone(),
                });
                (size, waker)
            }
        }
    };
    poll_fn(|cx| match size.get() {
        Some(size) => Poll::Ready(Some(size)),
        None => {
            *waker.borrow_mut() = Some(cx.waker().clone());
            Poll::Pending
        }
    })
    .await
}

/// One `wl_shm` frame of `target`, converted to RGBA8 (not yet upright)
/// with its transform.
async fn take_frame(
    capture: &Rc<CaptureInner>,
    target: Target,
    paint_cursor: bool,
) -> Result<(Vec<u8>, u32, u32, BufferTransform), Error> {
    let inbox: Rc<RefCell<Inbox>> = Rc::new(RefCell::new(Inbox::default()));
    let sink = Rc::downgrade(&inbox);
    let session = Session::start(
        capture,
        target,
        paint_cursor,
        Rc::new(move |event| {
            if let Some(inbox) = sink.upgrade() {
                let waker = {
                    let mut inbox = inbox.borrow_mut();
                    inbox.events.push_back(event);
                    inbox.waker.take()
                };
                if let Some(waker) = waker {
                    waker.wake();
                }
            }
        }),
    )?;
    let mut attempts = 0;
    loop {
        attempts += 1;
        if attempts > 3 {
            return Err(Error::Failed("the buffer constraints kept changing".into()));
        }
        // The frame's constraints.
        let constraints = match session.begin_frame()? {
            Some(constraints) => constraints,
            None => loop {
                match next_event(&inbox).await {
                    BackendEvent::Constraints(c) => break c,
                    BackendEvent::Stopped => return Err(Error::Gone),
                    BackendEvent::Failed(Failure::Stopped) => return Err(Error::Gone),
                    BackendEvent::Failed(_) => {
                        return Err(Error::Failed("the compositor refused the capture".into()));
                    }
                    BackendEvent::Ready(_) => {}
                }
            },
        };
        let format = READABLE_SHM_FORMATS
            .iter()
            .copied()
            .find(|f| constraints.shm_formats.contains(f))
            .ok_or_else(|| {
                Error::Unsupported(format!(
                    "no readable wl_shm format among {:?}",
                    constraints.shm_formats
                ))
            })?;
        let buffer = CaptureBuffer::shm(
            &capture.shm,
            constraints.width,
            constraints.height,
            format,
            constraints.shm_stride,
        )?;
        session.capture(&buffer.wl_buffer, buffer.width, buffer.height)?;
        loop {
            match next_event(&inbox).await {
                BackendEvent::Ready(transform) => {
                    let crate::capture::Backing::Shm { memory, stride, .. } = &buffer.backing
                    else {
                        unreachable!("a wl_shm buffer");
                    };
                    let rgba =
                        to_rgba(format, memory.bytes(), buffer.width, buffer.height, *stride)
                            .ok_or_else(|| {
                                Error::Unsupported(format!("wl_shm format {format:#x}"))
                            })?;
                    return Ok((rgba, buffer.width, buffer.height, transform));
                }
                // ext: the next attempt reads the new constraints.
                BackendEvent::Constraints(_) => {}
                BackendEvent::Failed(Failure::BufferConstraints) => break,
                BackendEvent::Failed(Failure::Stopped) | BackendEvent::Stopped => {
                    return Err(Error::Gone);
                }
                BackendEvent::Failed(Failure::Unknown) => {
                    return Err(Error::Failed("the compositor failed the frame".into()));
                }
            }
        }
    }
}

/// The time a screenshot may take.
const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(5);

impl Capture {
    /// One frame of `source` into memory; `region` (output-local logical
    /// coordinates) only for an output source, else [`Error::Invalid`].
    /// Bounded by 5 s ([`Error::Failed`] on timeout).
    pub async fn screenshot(
        &self,
        source: CaptureSource,
        region: Option<IRect>,
        options: ScreenshotOptions,
    ) -> Result<Screenshot, Error> {
        if let Some(region) = region {
            if !matches!(source, CaptureSource::Output(_)) {
                return Err(Error::Invalid(
                    "a screenshot region needs an output source".into(),
                ));
            }
            if region.width <= 0 || region.height <= 0 {
                return Err(Error::Invalid(format!("an empty region {region:?}")));
            }
        }
        let capture = self.inner.clone();
        let work = async move {
            let region_output = match (&source, region) {
                (CaptureSource::Output(output), Some(region)) => Some((output.clone(), region)),
                _ => None,
            };
            if let Some((output, region)) = &region_output
                && capture.screencopy.is_some()
            {
                // The compositor maps scale and transform itself.
                let target = Target::WlrRegion(output.clone(), *region);
                let (rgba, width, height, transform) =
                    take_frame(&capture, target, options.paint_cursor).await?;
                let (data, uw, uh) = upright(&rgba, width, height, transform);
                return Ok(Screenshot {
                    pixmap: Pixmap {
                        width: uw,
                        height: uh,
                        data,
                    },
                    buffer_size: (width, height),
                });
            }
            let target = match capture.target(&source) {
                Ok(target) => target,
                Err(None) => return Err(Error::Gone),
                Err(Some(error)) => return Err(error),
            };
            let (rgba, width, height, transform) =
                take_frame(&capture, target, options.paint_cursor).await?;
            let (data, uw, uh) = upright(&rgba, width, height, transform);
            let pixmap = match region_output {
                None => Pixmap {
                    width: uw,
                    height: uh,
                    data,
                },
                Some((output, region)) => {
                    let logical = logical_size(&capture, &output)
                        .await
                        .filter(|(w, h)| *w > 0 && *h > 0)
                        .unwrap_or((uw as i32, uh as i32));
                    let scale_x = f64::from(uw) / f64::from(logical.0);
                    let scale_y = f64::from(uh) / f64::from(logical.1);
                    let x0 = (f64::from(region.x) * scale_x).floor() as i32;
                    let y0 = (f64::from(region.y) * scale_y).floor() as i32;
                    let x1 = (f64::from(region.x + region.width) * scale_x).ceil() as i32;
                    let y1 = (f64::from(region.y + region.height) * scale_y).ceil() as i32;
                    crop(&data, uw, uh, IRect::new(x0, y0, x1 - x0, y1 - y0)).ok_or_else(|| {
                        Error::Invalid(format!("the region {region:?} lies outside the output"))
                    })?
                }
            };
            Ok(Screenshot {
                pixmap,
                buffer_size: (width, height),
            })
        };
        let timeout = async {
            hypertk_core::sleep(SCREENSHOT_TIMEOUT).await;
            Err(Error::Failed("the screenshot took longer than 5 s".into()))
        };
        futures_lite::future::or(work, timeout).await
    }

    /// The colour of the pixel at `(x, y)` in `output`'s logical
    /// coordinates (a 1×1 region; with a scale above 1 the top-left pixel of
    /// the scaled block), straight alpha 1.
    pub async fn pick_color(&self, output: &Proxy, x: i32, y: i32) -> Result<Color, Error> {
        let shot = self
            .screenshot(
                CaptureSource::Output(output.clone()),
                Some(IRect::new(x, y, 1, 1)),
                ScreenshotOptions::default(),
            )
            .await?;
        let px = shot
            .pixmap
            .data
            .get(..4)
            .ok_or_else(|| Error::Failed("an empty screenshot".into()))?;
        let straight = unpremultiply(px);
        Ok(Color::from_rgba8(
            straight[0],
            straight[1],
            straight[2],
            255,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpremultiply_rounds() {
        assert_eq!(unpremultiply(&[64, 32, 0, 128]), [128, 64, 0, 128]);
        assert_eq!(unpremultiply(&[10, 10, 10, 0]), [0, 0, 0, 0]);
        assert_eq!(unpremultiply(&[1, 2, 3, 255]), [1, 2, 3, 255]);
    }

    #[test]
    fn crop_clamps() {
        let data: Vec<u8> = (0..4 * 2 * 4).map(|i| i as u8).collect();
        let p = crop(&data, 4, 2, IRect::new(3, 1, 5, 5)).unwrap();
        assert_eq!((p.width, p.height), (1, 1));
        assert_eq!(p.data, data[28..32]);
        assert!(crop(&data, 4, 2, IRect::new(4, 0, 1, 1)).is_none());
    }
}
