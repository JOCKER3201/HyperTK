// HyperTK, no upstream counterpart: tests of `Animatable`.

use hypertk_anim::Animatable;
use hypertk_core::geom::{Color, CornerRadii, Insets, Point, Rect, Size};

fn round_trip<T: Animatable + std::fmt::Debug>(value: T) {
    assert_eq!(T::from_components(value.to_components()), value);
}

#[test]
fn components_round_trip() {
    round_trip(1.5_f32);
    round_trip(-2.25_f64);
    round_trip(Point::new(1.0, -2.0));
    round_trip(Size::new(3.0, 4.0));
    round_trip(Rect::new(1.0, 2.0, 3.0, 4.0));
    round_trip(Color::new(0.25, 0.5, 0.75, 1.0));
    round_trip(CornerRadii {
        top_left: 1.0,
        top_right: 2.0,
        bottom_right: 3.0,
        bottom_left: 4.0,
    });
    round_trip(Insets {
        left: 1.0,
        top: 2.0,
        right: 3.0,
        bottom: 4.0,
    });
}

#[test]
fn lerp_interpolates_per_component_and_overshoots() {
    let a = Rect::new(0.0, 10.0, 100.0, 50.0);
    let b = Rect::new(100.0, 20.0, 200.0, 50.0);
    assert_eq!(a.lerp(&b, 0.5), Rect::new(50.0, 15.0, 150.0, 50.0));
    assert_eq!(a.lerp(&b, 1.5), Rect::new(150.0, 25.0, 250.0, 50.0));
    assert_eq!(0.0_f64.lerp(&10.0, 0.25), 2.5);
}
