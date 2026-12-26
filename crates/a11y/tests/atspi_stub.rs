//! HyperTK, no upstream counterpart: the adapter against AT-SPI services
//! served by the test itself (needs only `dbus-daemon`).

mod common;

fn main() {
    common::run(common::Mode::Stub);
}
