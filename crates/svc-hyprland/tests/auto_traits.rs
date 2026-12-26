//! HyperTK, no upstream counterpart: the auto traits the contract fixes
//! (API.md section 2): the data types and `Ipc` are `Send + Sync`, the
//! service and its subscriptions are `!Send` (they hold `Rc`s).

use hypertk_svc_hyprland::{
    Address, Change, Client, ConnectionState, Devices, Event, Hyprland, Ipc, IpcError, Layer,
    Monitor, OptionValue, SocketPaths, Subscription, Workspace, WorkspaceRule,
};

fn send_sync<T: Send + Sync>() {}

#[test]
fn data_and_requests_are_send_and_sync() {
    send_sync::<Ipc>();
    send_sync::<SocketPaths>();
    send_sync::<IpcError>();
    send_sync::<Address>();
    send_sync::<Event>();
    send_sync::<Change>();
    send_sync::<ConnectionState>();
    send_sync::<Monitor>();
    send_sync::<Workspace>();
    send_sync::<Client>();
    send_sync::<Layer>();
    send_sync::<Devices>();
    send_sync::<WorkspaceRule>();
    send_sync::<OptionValue>();
}

/// `Send` is detected through method resolution: the inherent function of
/// the probe wins when `T: Send`, the trait's fallback otherwise.
trait NotSend {
    const IS_SEND: bool = false;
}
impl<T: ?Sized> NotSend for T {}

struct Probe<T: ?Sized>(std::marker::PhantomData<T>);

impl<T: ?Sized + Send> Probe<T> {
    #[allow(dead_code)]
    const IS_SEND: bool = true;
}

#[test]
fn the_service_and_subscriptions_are_not_send() {
    const { assert!(Probe::<Ipc>::IS_SEND) };
    const { assert!(!Probe::<Hyprland>::IS_SEND) };
    const { assert!(!Probe::<Subscription>::IS_SEND) };
}
