//! HyperTK, no upstream counterpart: `SenderGate` against a private
//! dbus-daemon.
//!
//! Expected behaviour: the D-Bus Specification 0.43 (a method call carries
//! its sender's unique name; `NameOwnerChanged` when a well-known name
//! changes hands; `org.freedesktop.DBus.Error.AccessDenied` is the standard
//! error name for a refused call). Every connection here is an async `Bus`
//! on the test's `EventLoop`; every wait is bounded.

use std::future::Future;
use std::time::Duration;

use hypertk_core::{EventLoop, sleep};
use hypertk_dbus::testing::PrivateBus;
use hypertk_dbus::{Bus, NameFlags, NameWatch, OwnedName, SenderGate, Served};

/// Runs `future` on the loop, failing after 20 s.
fn run<F: Future>(event_loop: &EventLoop, future: F) -> F::Output {
    let bounded = futures_lite::future::or(async { Some(future.await) }, async {
        sleep(Duration::from_secs(20)).await;
        None
    });
    event_loop
        .block_on(bounded)
        .unwrap()
        .expect("the test timed out")
}

/// Waits until `done` is true.
async fn until(done: impl Fn() -> bool) {
    while !done() {
        sleep(Duration::from_millis(5)).await;
    }
}

/// An agent interface that answers only the owner of a well-known name.
struct Agent {
    gate: SenderGate,
}

#[zbus::interface(name = "org.hypertk.Agent")]
impl Agent {
    async fn ask(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<String> {
        self.gate.check(&header)?;
        Ok("answer".into())
    }
}

async fn ask(caller: &Bus, agent: &str) -> Result<String, hypertk_dbus::Error> {
    let reply = caller
        .call(agent, "/org/hypertk/agent", "org.hypertk.Agent", "Ask", &())
        .await?;
    Ok(reply.body().deserialize::<String>().unwrap())
}

#[test]
fn an_agent_answers_only_the_owner_of_the_name() {
    let Some(daemon) = PrivateBus::start("dbgate") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let service = daemon.connect().await.unwrap();
        let owned = OwnedName::request(&service, "org.hypertk.Daemon", NameFlags::default())
            .await
            .unwrap();
        assert!(owned.is_owner());

        let agent_bus = daemon.connect().await.unwrap();
        let agent_name = agent_bus.unique_name().unwrap();
        let watch = NameWatch::new(&agent_bus, "org.hypertk.Daemon").unwrap();
        until(|| watch.owner().is_some()).await;
        let (gate, _follow) = SenderGate::follow(&watch);
        assert_eq!(gate.owner(), service.unique_name());
        let _served = Served::new(
            &agent_bus,
            "/org/hypertk/agent",
            Agent { gate: gate.clone() },
        )
        .await
        .unwrap();

        // The owner is answered; anyone else is refused.
        assert_eq!(ask(&service, &agent_name).await.unwrap(), "answer");
        let rogue = daemon.connect().await.unwrap();
        let refused = ask(&rogue, &agent_name).await.unwrap_err();
        assert_eq!(
            refused.error_name(),
            Some(hypertk_dbus::sender::ACCESS_DENIED),
            "{refused:?}"
        );

        // The name changes hands: the gate follows it.
        owned.release().await.unwrap();
        let _taken = OwnedName::request(&rogue, "org.hypertk.Daemon", NameFlags::default())
            .await
            .unwrap();
        until(|| gate.owner() == rogue.unique_name()).await;
        assert_eq!(ask(&rogue, &agent_name).await.unwrap(), "answer");
        let old = ask(&service, &agent_name).await.unwrap_err();
        assert_eq!(old.error_name(), Some(hypertk_dbus::sender::ACCESS_DENIED));
    });
}

#[test]
fn a_gate_without_an_owner_refuses_everyone() {
    let Some(daemon) = PrivateBus::start("dbgate0") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let agent_bus = daemon.connect().await.unwrap();
        let agent_name = agent_bus.unique_name().unwrap();
        let watch = NameWatch::new(&agent_bus, "org.hypertk.Nobody").unwrap();
        until(|| watch.is_known()).await;
        let (gate, _follow) = SenderGate::follow(&watch);
        assert_eq!(gate.owner(), None);
        let _served = Served::new(&agent_bus, "/org/hypertk/agent", Agent { gate })
            .await
            .unwrap();
        let caller = daemon.connect().await.unwrap();
        let refused = ask(&caller, &agent_name).await.unwrap_err();
        assert_eq!(
            refused.error_name(),
            Some(hypertk_dbus::sender::ACCESS_DENIED)
        );
    });
}
