//! HyperTK, no upstream counterpart: the adapter against the installed AT-SPI
//! bus launcher and registry daemon (skipped when they are missing).

mod common;

fn main() {
    common::run(common::Mode::System);
}
