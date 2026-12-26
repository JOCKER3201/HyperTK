//! HyperTK, no upstream counterpart: the demo's card, its scene and its
//! interaction, kept apart from the window so that input can be tested with
//! synthetic events (the test rig has no touch screen or pen).
//!
//! The card is 640×360 logical pixels: a rounded rectangle with a border
//! and a gradient, hyper-shell's default wallpaper as a shader node, a title,
//! a wrapped paragraph and an elided one, a button that lights up under a
//! hovering pointer or pen and toggles on a tap of the mouse, a finger or a
//! pen, an indicator of the toggle and a line naming the last device that
//! tapped.

use std::rc::Rc;

use hypertk::core::geom::{Color, CornerRadii, Point, Rect, Size};
use hypertk::input::detectors::{Detector, Gesture, TapDetector};
use hypertk::input::{DeviceClass, MotionAction, MotionEvent, ViewConfiguration};
use hypertk::scene::{
    Border, Fill, GradientStop, LinearGradient, NodeId, NodeKind, RectNode, Scene, ShaderNode,
    TextNode,
};
use hypertk::shaders::{ShaderModule, UniformWriter};
use hypertk::text::{Elide, FontDb, ParagraphStyle, RichText, Shaper, TextStyle, Weight, Wrap};

mod shaders {
    include!(concat!(env!("OUT_DIR"), "/shaders.rs"));
}

/// The card's logical size.
pub const CARD_SIZE: Size = Size::new(640.0, 360.0);
/// The card's corner radius.
pub const CARD_RADIUS: f32 = 28.0;
/// The card's border.
pub const CARD_BORDER: f32 = 2.0;
/// The shader node.
pub const SHADER_RECT: Rect = Rect::new(24.0, 24.0, 272.0, 180.0);
/// The button.
pub const BUTTON_RECT: Rect = Rect::new(24.0, 240.0, 272.0, 64.0);
/// The indicator (a circle).
pub const INDICATOR_RECT: Rect = Rect::new(320.0, 248.0, 48.0, 48.0);

/// The card's border colour.
pub const BORDER_COLOR: Color = Color::new(0.541, 0.706, 1.0, 1.0);
/// The gradient's first and last stop.
pub const GRADIENT: [Color; 2] = [
    Color::new(0.106, 0.141, 0.251, 1.0),
    Color::new(0.231, 0.122, 0.290, 1.0),
];
/// Button colours: [off, off hovered, on, on hovered].
pub const BUTTON_COLORS: [Color; 4] = [
    Color::new(0.239, 0.353, 0.996, 1.0),
    Color::new(0.435, 0.525, 1.0, 1.0),
    Color::new(0.0, 0.533, 0.333, 1.0),
    Color::new(0.208, 0.776, 0.506, 1.0),
];
/// Indicator colours: [off, on].
pub const INDICATOR_COLORS: [Color; 2] = [
    Color::new(0.333, 0.357, 0.400, 1.0),
    Color::new(0.0, 0.902, 0.463, 1.0),
];

const TITLE: &str = "HyperTK 0.0.1";
const WRAPPED: &str = "A layer surface drawn with Vulkan: rounded rectangles, a gradient, \
     a shader node and text, presented without the Vulkan Wayland WSI.";
const ELIDED: &str = "This second paragraph is far too long for its single line, so it \
     ends with an ellipsis instead of running out of the card.";
const TEXT_X: f32 = 320.0;
const TEXT_WIDTH: f32 = 296.0;

/// The button's colour for a state.
pub fn button_color(on: bool, hovered: bool) -> Color {
    BUTTON_COLORS[usize::from(on) * 2 + usize::from(hovered)]
}

/// What the user did to the card.
pub struct Interaction {
    tap: TapDetector,
    gestures: Vec<Gesture>,
    /// A pointer or pen hovers over the button.
    pub hovered: bool,
    /// The toggle.
    pub on: bool,
    /// The device of the last tap that toggled.
    pub last_tap: Option<DeviceClass>,
}

impl Default for Interaction {
    fn default() -> Self {
        Interaction::new()
    }
}

impl Interaction {
    /// Off, nothing hovered.
    pub fn new() -> Interaction {
        let mut tap = TapDetector::new(ViewConfiguration::new(1.0));
        // A tap is reported at once on release: no long press, no double
        // tap (both would need a timer).
        tap.long_press = false;
        tap.double_tap = false;
        Interaction {
            tap,
            gestures: Vec::new(),
            hovered: false,
            on: false,
            last_tap: None,
        }
    }

    /// Feeds an event; returns whether the card's state changed.
    pub fn on_motion(&mut self, event: &MotionEvent) -> bool {
        let before = (self.hovered, self.on, self.last_tap);
        let over_button = BUTTON_RECT.contains(event.position());
        match event.action {
            MotionAction::HoverEnter | MotionAction::HoverMove => self.hovered = over_button,
            MotionAction::HoverExit | MotionAction::Cancel => self.hovered = false,
            // A mouse or touchpad still points while a button is held; a
            // finger or a pen on the screen does not hover.
            MotionAction::Down | MotionAction::Move | MotionAction::Up => {
                self.hovered = matches!(event.device, DeviceClass::Mouse | DeviceClass::TouchPad)
                    && over_button;
            }
            _ => {}
        }
        self.gestures.clear();
        self.tap.on_motion(event, &mut self.gestures);
        for gesture in self.gestures.drain(..) {
            if let Gesture::Tap {
                position, device, ..
            } = gesture
                && BUTTON_RECT.contains(position)
            {
                self.on = !self.on;
                self.last_tap = Some(device);
            }
        }
        before != (self.hovered, self.on, self.last_tap)
    }
}

/// The card's nodes in a scene.
pub struct Card {
    button: NodeId,
    label: NodeId,
    indicator: NodeId,
    status: NodeId,
    shaper: Shaper,
}

fn text_style(size: f32, weight: Weight) -> TextStyle {
    TextStyle {
        size,
        weight,
        ..TextStyle::default()
    }
}

/// Where a text node goes.
#[derive(Clone, Copy)]
enum Place {
    /// The top-left corner of the text's box.
    At(Point),
    /// The centre of the text's box.
    Centre(Point),
}

/// A text node laid out and placed.
fn text_node(
    fonts: &FontDb,
    shaper: &mut Shaper,
    text: &str,
    style: &TextStyle,
    paragraph: &ParagraphStyle,
    place: Place,
    color: Color,
) -> NodeKind {
    let layout = hypertk::text::layout(fonts, shaper, &RichText::plain(text), style, paragraph);
    let origin = match place {
        Place::At(origin) => origin,
        Place::Centre(centre) => Point::new(
            (centre.x - layout.size.width / 2.0).round(),
            (centre.y - layout.size.height / 2.0).round(),
        ),
    };
    NodeKind::Text(TextNode {
        origin,
        runs: Rc::from(layout.runs),
        color,
        decorations: layout.decorations,
    })
}

/// The wallpaper shader's uniform block for a node of `size`.
fn wallpaper_uniforms(shader: &ShaderModule, size: Size) -> Vec<u8> {
    let block = shader
        .block(0)
        .expect("wallpaper.frag has its uniform block at binding 0");
    let mut uniforms = vec![0u8; block.size as usize];
    let mut writer = UniformWriter::new(block, &mut uniforms);
    writer.set_f32("widthPx", size.width);
    writer.set_f32("heightPx", size.height);
    writer.set_vec4("baseColor", [0.07, 0.08, 0.10, 1.0]);
    writer.set_vec4("glowColor1", [0.25, 0.35, 0.80, 1.0]);
    writer.set_vec4("glowColor2", [0.70, 0.30, 0.55, 1.0]);
    writer.set_vec4("glowColor3", [0.30, 0.60, 0.50, 1.0]);
    uniforms
}

impl Card {
    /// Builds the card under the scene's root.
    pub fn build(scene: &mut Scene, fonts: &FontDb, state: &Interaction) -> Card {
        let root = scene.root();
        let mut shaper = Shaper::new();
        scene.append(
            root,
            NodeKind::Rect(RectNode {
                rect: Rect::from_size(CARD_SIZE),
                fill: Fill::Linear(LinearGradient {
                    start: Point::new(0.0, 0.0),
                    end: Point::new(CARD_SIZE.width, CARD_SIZE.height),
                    stops: vec![
                        GradientStop {
                            offset: 0.0,
                            color: GRADIENT[0],
                        },
                        GradientStop {
                            offset: 1.0,
                            color: GRADIENT[1],
                        },
                    ],
                }),
                radii: CornerRadii::uniform(CARD_RADIUS),
                border: Some(Border {
                    width: CARD_BORDER,
                    color: BORDER_COLOR,
                }),
                antialiasing: true,
            }),
        );
        let shader: &'static ShaderModule = &shaders::WALLPAPER_FRAG;
        scene.append(
            root,
            NodeKind::Shader(ShaderNode {
                rect: SHADER_RECT,
                shader,
                uniforms: wallpaper_uniforms(shader, SHADER_RECT.size()),
                textures: Vec::new(),
                blending: false,
            }),
        );
        let white = Color::WHITE;
        let grey = Color::new(0.80, 0.82, 0.88, 1.0);
        scene.append(
            root,
            text_node(
                fonts,
                &mut shaper,
                TITLE,
                &text_style(30.0, Weight::BOLD),
                &ParagraphStyle::default(),
                Place::At(Point::new(TEXT_X, 22.0)),
                white,
            ),
        );
        scene.append(
            root,
            text_node(
                fonts,
                &mut shaper,
                WRAPPED,
                &text_style(16.0, Weight::NORMAL),
                &ParagraphStyle {
                    max_width: Some(TEXT_WIDTH),
                    wrap: Wrap::Word,
                    ..ParagraphStyle::default()
                },
                Place::At(Point::new(TEXT_X, 72.0)),
                grey,
            ),
        );
        scene.append(
            root,
            text_node(
                fonts,
                &mut shaper,
                ELIDED,
                &text_style(16.0, Weight::NORMAL),
                &ParagraphStyle {
                    max_width: Some(TEXT_WIDTH),
                    elide: Elide::End,
                    max_lines: Some(1),
                    ..ParagraphStyle::default()
                },
                Place::At(Point::new(TEXT_X, 168.0)),
                grey,
            ),
        );
        let button = scene.append(root, NodeKind::Group);
        let label = scene.append(root, NodeKind::Group);
        let indicator = scene.append(root, NodeKind::Group);
        let status = scene.append(root, NodeKind::Group);
        let mut card = Card {
            button,
            label,
            indicator,
            status,
            shaper,
        };
        card.apply(scene, fonts, state);
        card
    }

    /// Updates the nodes that show `state`.
    pub fn apply(&mut self, scene: &mut Scene, fonts: &FontDb, state: &Interaction) {
        let button = NodeKind::Rect(RectNode {
            rect: BUTTON_RECT,
            fill: Fill::Solid(button_color(state.on, state.hovered)),
            radii: CornerRadii::uniform(BUTTON_RECT.height / 2.0),
            border: Some(Border {
                width: 2.0,
                color: Color::new(1.0, 1.0, 1.0, 0.5),
            }),
            antialiasing: true,
        });
        let indicator = NodeKind::Rect(RectNode {
            rect: INDICATOR_RECT,
            fill: Fill::Solid(INDICATOR_COLORS[usize::from(state.on)]),
            radii: CornerRadii::uniform(INDICATOR_RECT.width / 2.0),
            border: Some(Border {
                width: 2.0,
                color: Color::WHITE,
            }),
            antialiasing: true,
        });
        let label = text_node(
            fonts,
            &mut self.shaper,
            if state.on {
                "Toggle: on"
            } else {
                "Toggle: off"
            },
            &text_style(22.0, Weight::BOLD),
            &ParagraphStyle::default(),
            Place::Centre(Point::new(
                BUTTON_RECT.x + BUTTON_RECT.width / 2.0,
                BUTTON_RECT.y + BUTTON_RECT.height / 2.0,
            )),
            Color::WHITE,
        );
        let status = text_node(
            fonts,
            &mut self.shaper,
            &match state.last_tap {
                None => "Tap the button".to_owned(),
                Some(device) => format!("Last tap: {}", device_name(device)),
            },
            &text_style(16.0, Weight::NORMAL),
            &ParagraphStyle::default(),
            Place::At(Point::new(
                INDICATOR_RECT.x + INDICATOR_RECT.width + 16.0,
                262.0,
            )),
            Color::WHITE,
        );
        for (id, kind) in [
            (self.button, button),
            (self.indicator, indicator),
            (self.label, label),
            (self.status, status),
        ] {
            if *scene.kind(id) != kind {
                scene.set_kind(id, kind);
            }
        }
    }
}

/// A device's name for the status line.
pub fn device_name(device: DeviceClass) -> &'static str {
    match device {
        DeviceClass::Mouse => "mouse",
        DeviceClass::TouchPad => "touchpad",
        DeviceClass::TouchScreen => "touch",
        DeviceClass::Stylus => "pen",
        DeviceClass::Eraser => "eraser",
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    use hypertk::input::{Buttons, Modifiers, PointerCoords};
    use hypertk::wayland_client::{Connection, Proxy};

    use super::*;

    /// Synthetic events on a dummy surface (the display proxy of a
    /// connection without a server).
    struct Events {
        _conn: Connection,
        surface: Proxy,
        time: u64,
        down_time: Duration,
    }

    impl Events {
        fn new() -> Events {
            let (a, _b) = UnixStream::pair().expect("socketpair");
            let conn = Connection::connect_to_fd(a.into()).expect("connection");
            let surface = conn.display();
            Events {
                _conn: conn,
                surface,
                time: 1000,
                down_time: Duration::ZERO,
            }
        }

        fn event(
            &mut self,
            action: MotionAction,
            device: DeviceClass,
            x: f32,
            y: f32,
        ) -> MotionEvent {
            self.time += 16;
            let time = Duration::from_millis(self.time);
            if action == MotionAction::Down {
                self.down_time = time;
            }
            let held = matches!(action, MotionAction::Down | MotionAction::Move);
            MotionEvent {
                action,
                action_index: 0,
                device,
                time,
                down_time: self.down_time,
                pointers: vec![PointerCoords {
                    id: 0,
                    position: Point::new(x, y),
                    pressure: 1.0,
                    ..PointerCoords::default()
                }],
                buttons: if held { Buttons(1) } else { Buttons(0) },
                action_button: matches!(device, DeviceClass::Mouse | DeviceClass::TouchPad)
                    .then_some(hypertk::input::Button::Primary)
                    .filter(|_| matches!(action, MotionAction::Down | MotionAction::Up)),
                modifiers: Modifiers::default(),
                surface: self.surface.clone(),
                scroll: None,
                serial: 1,
            }
        }

        /// Down and up at one place.
        fn tap(&mut self, interaction: &mut Interaction, device: DeviceClass, x: f32, y: f32) {
            interaction.on_motion(&self.event(MotionAction::Down, device, x, y));
            interaction.on_motion(&self.event(MotionAction::Up, device, x, y));
        }
    }

    const INSIDE: (f32, f32) = (100.0, 270.0);
    const OUTSIDE: (f32, f32) = (500.0, 100.0);

    #[test]
    fn a_hovering_mouse_lights_the_button_up_and_leaving_turns_it_off() {
        let mut events = Events::new();
        let mut state = Interaction::new();
        assert!(!state.on_motion(&events.event(
            MotionAction::HoverEnter,
            DeviceClass::Mouse,
            OUTSIDE.0,
            OUTSIDE.1
        )));
        assert!(!state.hovered);
        assert!(state.on_motion(&events.event(
            MotionAction::HoverMove,
            DeviceClass::Mouse,
            INSIDE.0,
            INSIDE.1
        )));
        assert!(state.hovered);
        assert_eq!(button_color(state.on, state.hovered), BUTTON_COLORS[1]);
        assert!(state.on_motion(&events.event(
            MotionAction::HoverExit,
            DeviceClass::Mouse,
            INSIDE.0,
            INSIDE.1
        )));
        assert!(!state.hovered);
    }

    #[test]
    fn a_click_toggles_and_a_second_click_toggles_back() {
        let mut events = Events::new();
        let mut state = Interaction::new();
        events.tap(&mut state, DeviceClass::Mouse, INSIDE.0, INSIDE.1);
        assert!(state.on);
        assert_eq!(state.last_tap, Some(DeviceClass::Mouse));
        // The mouse still points at the button after the click.
        assert!(state.hovered);
        // Wait past the double-tap timeout, as a person would.
        events.time += 400;
        events.tap(&mut state, DeviceClass::Mouse, INSIDE.0, INSIDE.1);
        assert!(!state.on);
    }

    #[test]
    fn a_finger_tap_toggles_without_hovering() {
        let mut events = Events::new();
        let mut state = Interaction::new();
        events.tap(&mut state, DeviceClass::TouchScreen, INSIDE.0, INSIDE.1);
        assert!(state.on);
        assert!(!state.hovered);
        assert_eq!(state.last_tap, Some(DeviceClass::TouchScreen));
    }

    #[test]
    fn a_pen_hovers_and_taps() {
        let mut events = Events::new();
        let mut state = Interaction::new();
        state.on_motion(&events.event(
            MotionAction::HoverEnter,
            DeviceClass::Stylus,
            INSIDE.0,
            INSIDE.1,
        ));
        assert!(state.hovered);
        events.tap(&mut state, DeviceClass::Stylus, INSIDE.0, INSIDE.1);
        assert!(state.on);
        assert_eq!(state.last_tap, Some(DeviceClass::Stylus));
        state.on_motion(&events.event(
            MotionAction::HoverExit,
            DeviceClass::Stylus,
            INSIDE.0,
            INSIDE.1,
        ));
        assert!(!state.hovered);
    }

    #[test]
    fn taps_outside_the_button_and_drags_do_nothing() {
        let mut events = Events::new();
        let mut state = Interaction::new();
        events.tap(&mut state, DeviceClass::TouchScreen, OUTSIDE.0, OUTSIDE.1);
        assert!(!state.on);
        // A finger that goes down on the button and moves past the touch
        // slop (8 dp) is a drag, not a tap.
        state.on_motion(&events.event(
            MotionAction::Down,
            DeviceClass::TouchScreen,
            INSIDE.0,
            INSIDE.1,
        ));
        state.on_motion(&events.event(
            MotionAction::Move,
            DeviceClass::TouchScreen,
            INSIDE.0 + 40.0,
            INSIDE.1,
        ));
        state.on_motion(&events.event(
            MotionAction::Up,
            DeviceClass::TouchScreen,
            INSIDE.0 + 40.0,
            INSIDE.1,
        ));
        assert!(!state.on);
        // A cancelled press is not a tap either.
        state.on_motion(&events.event(
            MotionAction::Down,
            DeviceClass::TouchScreen,
            INSIDE.0,
            INSIDE.1,
        ));
        state.on_motion(&events.event(
            MotionAction::Cancel,
            DeviceClass::TouchScreen,
            INSIDE.0,
            INSIDE.1,
        ));
        assert!(!state.on);
        assert_eq!(state.last_tap, None);
    }

    #[test]
    fn the_layout_constants_fit_the_card() {
        let card = Rect::from_size(CARD_SIZE);
        for rect in [SHADER_RECT, BUTTON_RECT, INDICATOR_RECT] {
            assert!(card.contains(rect.origin()));
            assert!(rect.x + rect.width <= card.width && rect.y + rect.height <= card.height);
        }
        const { assert!(TEXT_X + TEXT_WIDTH <= CARD_SIZE.width) };
        assert_eq!(device_name(DeviceClass::Stylus), "pen");
    }

    #[test]
    fn the_wallpaper_block_takes_the_node_size() {
        let shader: &'static ShaderModule = &shaders::WALLPAPER_FRAG;
        let uniforms = wallpaper_uniforms(shader, Size::new(272.0, 180.0));
        let block = shader.block(0).unwrap();
        assert_eq!(uniforms.len(), block.size as usize);
        // qt_Matrix (64 bytes) and qt_Opacity come first: widthPx at 68.
        assert_eq!(&uniforms[68..72], &272.0f32.to_ne_bytes());
        assert_eq!(&uniforms[72..76], &180.0f32.to_ne_bytes());
    }
}
