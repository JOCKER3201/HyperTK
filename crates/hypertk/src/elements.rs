//! HyperTK, no upstream counterpart: the visual elements. Group A
//! (tk-items).
//!
//! `Rectangle`, `Text`, `Image`, `Icon`, `ShaderEffect`, `Blur`,
//! `MultiEffect`, `Shadow` and `ClippingRectangle`. Each is an element
//! handle (`element_handle!`): its data derefs to its `Item`, its props are
//! public fields, and its `ItemContent` builds its scene nodes in the frame
//! pass. (`TextInput` is group D's, `Flickable` and the views are group
//! B's.)
//!
//! Text layout and image loading need the app's font database and image
//! loader before any window exists (QML elements know their implicit size
//! at once): [`set_font_db`] and [`set_image_loader`] install them for the
//! thread (`App::new` does; headless tests call them with their own).

mod effects;
mod image;
mod rectangle;
mod text;

use std::cell::RefCell;
use std::rc::Rc;

use hypertk_image::ImageLoader;
use hypertk_text::{FontDb, ParagraphStyle, RichText, Shaper, TextLayout, TextStyle};

use crate::reactive::Prop;

pub use effects::{
    Blur, BlurData, ClippingRectangle, ClippingRectangleData, MultiEffect, MultiEffectData,
    ShaderEffect, ShaderEffectData, ShaderRef, ShaderSource, Shadow, ShadowData, UniformValue,
};
pub use image::{Icon, IconData, IconSource, Image, ImageData, ImageStatus};
pub use rectangle::{Gradient, Rectangle, RectangleData};
pub use text::{HAlign, Text, TextData, TextFormat, VAlign};

/// Installs the thread's font database (used by `Text`, `Icon`,
/// `TextInput` for layout and implicit sizes).
pub fn set_font_db(fonts: Rc<RefCell<FontDb>>) {
    FONT_DB.with(|slot| *slot.borrow_mut() = Some(fonts));
    FONT_DB_VERSION.with(|version| version.update(|v| *v += 1));
}

/// The thread's font database (`None` before [`set_font_db`]; text then
/// lays out as empty).
pub fn font_db() -> Option<Rc<RefCell<FontDb>>> {
    FONT_DB.with(|slot| slot.borrow().clone())
}

/// Installs the thread's image loader (used by `Image` and theme `Icon`s).
pub fn set_image_loader(loader: Rc<ImageLoader>) {
    IMAGE_LOADER.with(|slot| *slot.borrow_mut() = Some(loader));
    IMAGE_LOADER_VERSION.with(|version| version.update(|v| *v += 1));
}

/// The thread's image loader (`None` before [`set_image_loader`]; images
/// then stay `ImageStatus::Null`).
pub fn image_loader() -> Option<Rc<ImageLoader>> {
    IMAGE_LOADER.with(|slot| slot.borrow().clone())
}

/// Removes the thread's image loader (an embedded app that drops leaves no
/// thread-local behind, docs/EMBEDDED.md section 7.4): the loader holds the
/// app's event loop, which must not outlive the app.
pub(crate) fn clear_image_loader() {
    let removed = IMAGE_LOADER
        .try_with(|slot| slot.borrow_mut().take())
        .ok()
        .flatten();
    if removed.is_some() {
        let _ = IMAGE_LOADER_VERSION.try_with(|version| version.update(|v| *v += 1));
    }
    drop(removed);
}

thread_local! {
    static FONT_DB: RefCell<Option<Rc<RefCell<FontDb>>>> = const { RefCell::new(None) };
    static IMAGE_LOADER: RefCell<Option<Rc<ImageLoader>>> = const { RefCell::new(None) };
    /// Bumped by `set_font_db`: layouts read it, so a new database (or
    /// fonts added through it, see [`fonts_changed`]) lays text out again.
    static FONT_DB_VERSION: Prop<u64> = Prop::new(0);
    /// Bumped by `set_image_loader`: images and theme icons load again.
    static IMAGE_LOADER_VERSION: Prop<u64> = Prop::new(0);
    /// A shaper for layouts computed in bindings.
    static SHAPER: RefCell<Shaper> = RefCell::new(Shaper::new());
}

/// Tells text elements that the font database's contents changed (fonts
/// added): every layout is computed again.
pub fn fonts_changed() {
    FONT_DB_VERSION.with(|version| version.update(|v| *v += 1));
}

/// The font database version (tracked; see [`fonts_changed`]).
pub(crate) fn font_db_version() -> u64 {
    FONT_DB_VERSION.with(Prop::get)
}

/// The image loader version (tracked).
pub(crate) fn image_loader_version() -> u64 {
    IMAGE_LOADER_VERSION.with(Prop::get)
}

/// Lays out `text` with the thread's font database (an empty layout
/// without one).
pub(crate) fn layout_text(
    text: &RichText,
    style: &TextStyle,
    paragraph: &ParagraphStyle,
) -> TextLayout {
    let _ = font_db_version();
    let Some(fonts) = font_db() else {
        return TextLayout::default();
    };
    let Ok(fonts) = fonts.try_borrow() else {
        log::warn!("text layout: the font database is borrowed; laid out as empty");
        return TextLayout::default();
    };
    SHAPER.with(|shaper| match shaper.try_borrow_mut() {
        Ok(mut shaper) => hypertk_text::layout(&fonts, &mut shaper, text, style, paragraph),
        Err(_) => hypertk_text::layout(&fonts, &mut Shaper::new(), text, style, paragraph),
    })
}

#[cfg(test)]
mod tests;
