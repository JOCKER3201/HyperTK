//! HyperTK, no upstream counterpart: the auto traits the contract fixes.
//! Data types are `Send + Sync`; services and handles are `!Send`.

use hypertk_svc_desktop::native::{DefaultAppsScan, Disk};
use hypertk_svc_desktop::{
    AppCatalog, Applications, DesktopEntry, ExecLine, FileWatch, KeyFile, Locale, MimeApps,
    MimeAppsList, Output, Process, ProcessBuilder, Subscription, TerminalChoice, TerminalList,
};

fn send_and_sync<T: Send + Sync>() {}

/// Compiles only for types that are not `Send` (the usual trick: two
/// blanket impls that overlap for `Send` types make the call ambiguous).
trait AmbiguousIfSend<A> {
    fn check() {}
}
struct Invalid;
impl<T: ?Sized> AmbiguousIfSend<()> for T {}
impl<T: ?Sized + Send> AmbiguousIfSend<Invalid> for T {}

macro_rules! not_send {
    ($($type:ty),* $(,)?) => {
        $( <$type as AmbiguousIfSend<_>>::check(); )*
    };
}

#[test]
fn data_types_are_send_and_sync() {
    send_and_sync::<DesktopEntry>();
    send_and_sync::<KeyFile>();
    send_and_sync::<ExecLine>();
    send_and_sync::<AppCatalog>();
    send_and_sync::<MimeApps>();
    send_and_sync::<MimeAppsList>();
    send_and_sync::<TerminalList>();
    send_and_sync::<TerminalChoice>();
    send_and_sync::<Locale>();
    send_and_sync::<ProcessBuilder>();
    send_and_sync::<Output>();
    send_and_sync::<Disk>();
    send_and_sync::<DefaultAppsScan>();
}

#[test]
fn services_and_handles_are_not_send() {
    not_send!(Applications, Process, FileWatch, Subscription);
}
