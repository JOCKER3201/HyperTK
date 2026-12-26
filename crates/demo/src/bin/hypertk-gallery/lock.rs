//! HyperTK, no upstream counterpart: the gallery's session lock.
//!
//! `SessionLock::lock`, then one `LockWindow` per screen (`per_screen`)
//! filled with `primaryContainer`, a title and a text field (a
//! `surfaceContainerHigh` box of 400×48 centred 40 pixels below the
//! middle). Typing `unlock` and Return in a field, or the `--unlock-after`
//! timer, unlocks; the program quits half a second after the unlock.

use std::rc::Rc;
use std::time::Duration;

use hypertk::core::Timer;
use hypertk::core::geom::Rect;
use hypertk::{App, EchoMode, HAlign, Rectangle, SessionLock, Text, TextInput, VAlign};

use crate::theme::{Palette, color};

/// The lock and what keeps it going.
pub struct Lock {
    _lock: SessionLock,
    _timers: Vec<Timer>,
    _quit: Rc<Timer>,
}

/// Unlocks (once) and starts `quit`.
fn unlock(lock: &SessionLock, quit: &Timer, why: &str) {
    if !lock.is_locked().get_untracked() {
        return;
    }
    log::info!("lock: unlocking ({why})");
    lock.unlock();
    log::info!("lock: unlocked");
    quit.start(Duration::from_millis(500));
}

/// Locks the session.
pub fn start(app: &App, palette: Palette, unlock_after: Option<f64>) -> Result<Lock, String> {
    let lock = SessionLock::lock(app).map_err(|e| format!("lock: {e}"))?;
    lock.locked()
        .connect(|_| log::info!("lock: locked"))
        .detach();
    {
        let app = app.clone();
        lock.finished()
            .connect(move |_| {
                log::warn!("lock: finished by the compositor");
                app.quit(1);
            })
            .detach();
    }
    let lock_handle = Rc::new(lock.clone());
    let quit = {
        let app = app.clone();
        Rc::new(Timer::new(&app.event_loop(), move || app.quit(0)).map_err(|e| e.to_string())?)
    };
    {
        let (lock_handle, quit) = (lock_handle.clone(), quit.clone());
        lock.per_screen(move |window| {
            window.color().set(color(palette.primary_container));
            let root = window.content_item();
            let size = window.lock_screen().logical_geometry().size();
            let title = Text::new();
            title.x.set(0.0);
            title.y.set(size.height / 2.0 - 60.0);
            title.width.set(size.width);
            title.height.set(40.0);
            title.text.set("Locked: type unlock".into());
            title.font_size.set(24.0);
            title.color.set(color(palette.on_primary_container));
            title.horizontal_alignment.set(HAlign::Center);
            root.add_child(&title);
            let field = Rectangle::new();
            let area = Rect::new(
                (size.width - 400.0) / 2.0,
                size.height / 2.0 + 40.0 - 24.0,
                400.0,
                48.0,
            );
            field.x.set(area.x);
            field.y.set(area.y);
            field.width.set(area.width);
            field.height.set(area.height);
            field.radius.set(8.0);
            field.color.set(color(palette.surface_container_high));
            root.add_child(&field);
            let input = TextInput::new();
            input.item.x.set(12.0);
            input.item.y.set(8.0);
            input.item.width.set(376.0);
            input.item.height.set(32.0);
            input.font_size.set(18.0);
            input.color.set(color(palette.on_surface));
            input.echo_mode.set(EchoMode::Password);
            input.vertical_alignment.set(VAlign::Center);
            input.item.accessible().name.set("Unlock".into());
            field.add_child(&input.item);
            input.item.force_active_focus();
            let screen = window.lock_screen().name();
            log::info!("lock: window on {screen} ({}x{})", size.width, size.height);
            let (lock_handle, quit, text) = (lock_handle.clone(), quit.clone(), input.text.clone());
            input
                .accepted
                .connect(move |_| {
                    let typed = text.get_untracked();
                    log::info!(
                        "lock: {} characters entered on {screen}",
                        typed.chars().count()
                    );
                    if typed == "unlock" {
                        unlock(&lock_handle, &quit, "typed");
                    } else {
                        text.set(String::new());
                    }
                })
                .detach();
        });
    }
    let mut timers = Vec::new();
    if let Some(seconds) = unlock_after {
        let (lock_handle, quit) = (lock_handle.clone(), quit.clone());
        let timer = Timer::new(&app.event_loop(), move || {
            unlock(&lock_handle, &quit, "timer");
        })
        .map_err(|e| e.to_string())?;
        timer.start(Duration::from_secs_f64(seconds));
        timers.push(timer);
    }
    Ok(Lock {
        _lock: lock,
        _timers: timers,
        _quit: quit,
    })
}
