//! HyperTK, no upstream counterpart: the per-thread shared session bus.
//!
//! `Bus::session` reads `DBUS_SESSION_BUS_ADDRESS`; this test points it at a
//! private daemon. Setting the variable is only sound while the process has
//! one thread, so the test has its own `main` (`harness = false`) and sets
//! it before anything else starts.

use std::time::Duration;

use hypertk_core::{EventLoop, sleep};
use hypertk_dbus::Bus;
use hypertk_dbus::testing::PrivateBus;

fn main() {
    let Some(daemon) = PrivateBus::start("dbshare") else {
        return;
    };
    // SAFETY: the process is single-threaded here (the daemon is a child
    // process, not a thread), and nothing reads the environment
    // concurrently.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", daemon.address()) };
    let event_loop = EventLoop::new().unwrap();
    let bounded = futures_lite::future::or(
        async {
            // Two concurrent first calls share one connection.
            let (first, second) = futures_lite::future::zip(Bus::session(), Bus::session()).await;
            let (first, second) = (first.unwrap(), second.unwrap());
            assert!(first.same(&second));
            assert_eq!(first.kind(), Some(hypertk_dbus::BusKind::Session));
            let name = first.unique_name();
            // A later call gets the same connection while one handle lives.
            let third = Bus::session().await.unwrap();
            assert!(third.same(&first));
            drop((first, second, third));
            // After the last handle, the next call connects again.
            let fresh = Bus::session().await.unwrap();
            assert_ne!(fresh.unique_name(), name);
            Some(())
        },
        async {
            sleep(Duration::from_secs(20)).await;
            None
        },
    );
    event_loop
        .block_on(bounded)
        .unwrap()
        .expect("the test timed out");
    println!("shared_bus: ok");
}
