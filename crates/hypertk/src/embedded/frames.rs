//! HyperTK, no upstream counterpart: the embedded backend's frames (docs/EMBEDDED.md section 5.4,
//! 5.5; unit embed-draw).
//!
//! Interface (embedded/mod.rs, "The pixels"): `presented` receives `Event::Presented` of the frames
//! the shell rendered.
//!
//! Animation time comes from the frame itself (`FrameContext::predicted_presentation`, read by
//! `elements::render`); the presentation feedback is kept per output so that frame timing can step
//! from the last real presentation, as the client backend's frame callbacks do with wp_presentation
//! (`last_presented`). Nothing waits for it: a discarded frame changes nothing, since the
//! compositor keeps the images and the scene the shell handed over.

use std::cell::RefCell;
use std::collections::BTreeMap;

use hyperwm_embed::OutputId;
use hyperwm_embed::render::Presentation;

thread_local! {
    /// The last shown frame per output (bounded by the outputs the compositor reported).
    static PRESENTED: RefCell<BTreeMap<OutputId, Presentation>> =
        const { RefCell::new(BTreeMap::new()) };
}

/// A frame the shell rendered was presented or discarded (frame-time feedback; nothing waits for
/// it).
pub(crate) fn presented(presentation: &Presentation) {
    if presentation.discarded {
        log::trace!(
            "frame {} of output {} was discarded",
            presentation.sequence,
            presentation.output.0
        );
        return;
    }
    PRESENTED.with(|presented| {
        let mut presented = presented.borrow_mut();
        let newer = presented
            .get(&presentation.output)
            .is_none_or(|last| last.sequence <= presentation.sequence);
        if newer {
            presented.insert(presentation.output, *presentation);
        }
    });
}

/// The last frame of `output` that turned into light, if any.
pub(crate) fn last_presented(output: OutputId) -> Option<Presentation> {
    PRESENTED.with(|presented| presented.borrow().get(&output).copied())
}

/// The last presentation of `output` as the client backend's frame timing carries it
/// (`FrameTiming::last_presented`): the flags are `wp_presentation_feedback.kind`'s bits.
pub(crate) fn feedback(output: OutputId) -> Option<hypertk_present::Presented> {
    let presentation = last_presented(output)?;
    let flags = u32::from(presentation.vsync)
        | u32::from(presentation.hw_clock) << 1
        | u32::from(presentation.hw_completion) << 2
        | u32::from(presentation.zero_copy) << 3;
    Some(hypertk_present::Presented {
        time: presentation.time,
        refresh: (!presentation.refresh.is_zero()).then_some(presentation.refresh),
        sequence: presentation.sequence,
        flags,
    })
}

/// Forgets the feedback of `output` (it went away) or, with `None`, of every output (the embedded
/// app went).
pub(crate) fn forget(output: Option<OutputId>) {
    PRESENTED.with(|presented| {
        let mut presented = presented.borrow_mut();
        match output {
            Some(output) => {
                presented.remove(&output);
            }
            None => presented.clear(),
        }
    });
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn presentation(output: i64, sequence: u64, discarded: bool) -> Presentation {
        let mut presentation = Presentation::default();
        presentation.output = OutputId(output);
        presentation.sequence = sequence;
        presentation.time = Duration::from_millis(16 * sequence);
        presentation.refresh = Duration::from_micros(16_666);
        presentation.discarded = discarded;
        presentation
    }

    #[test]
    fn the_last_shown_frame_is_kept_per_output() {
        forget(None);
        assert_eq!(last_presented(OutputId(1)), None);
        presented(&presentation(1, 2, false));
        presented(&presentation(2, 7, false));
        // An older report and a discarded frame change nothing.
        presented(&presentation(1, 1, false));
        presented(&presentation(1, 3, true));
        assert_eq!(last_presented(OutputId(1)).map(|p| p.sequence), Some(2));
        assert_eq!(last_presented(OutputId(2)).map(|p| p.sequence), Some(7));
        forget(Some(OutputId(2)));
        assert_eq!(last_presented(OutputId(2)), None);
        forget(None);
        assert_eq!(last_presented(OutputId(1)), None);
    }

    #[test]
    fn feedback_is_the_client_backends_presented() {
        forget(None);
        assert_eq!(feedback(OutputId(3)), None);
        let mut shown = presentation(3, 5, false);
        shown.vsync = true;
        shown.zero_copy = true;
        presented(&shown);
        let feedback = feedback(OutputId(3)).expect("feedback of output 3");
        assert_eq!(feedback.time, Duration::from_millis(80));
        assert_eq!(feedback.refresh, Some(Duration::from_micros(16_666)));
        assert_eq!(feedback.sequence, 5);
        assert_eq!(feedback.flags, 0b1001);
        // An unknown refresh is no refresh.
        let mut unknown = presentation(4, 1, false);
        unknown.refresh = Duration::ZERO;
        presented(&unknown);
        assert_eq!(super::feedback(OutputId(4)).and_then(|f| f.refresh), None);
        forget(None);
    }
}
