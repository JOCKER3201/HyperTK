// HyperTK, no upstream counterpart: an integration test.
//
// DRM syncobj timelines on the first render node (no GPU work): create,
// signal, query, wait (with and without WAIT_FOR_SUBMIT), signal_eventfd,
// export and import of the syncobj fd, and sync files moved in and out of
// timeline points (merge and wait). Runs only when /dev/dri/renderD* exists
// and opens read-write; prints "skipped" otherwise. `harness = false`.

use std::os::fd::AsFd;
use std::path::PathBuf;
use std::time::Duration;

use hypertk_vk::drm::sync_file;
use hypertk_vk::{DrmDevice, DrmNode, Syncobj};

fn first_render_node() -> Option<PathBuf> {
    let mut nodes: Vec<PathBuf> = std::fs::read_dir("/dev/dri")
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("renderD"))
        })
        .collect();
    nodes.sort();
    nodes.into_iter().next()
}

fn readable(fd: std::os::fd::BorrowedFd<'_>, timeout: Duration) -> bool {
    sync_file::wait(fd, Some(timeout)).expect("poll")
}

fn main() {
    let Some(path) = first_render_node() else {
        println!("syncobj: skipped (no /dev/dri/renderD* node)");
        return;
    };
    let device = match DrmDevice::open_path(&path) {
        Ok(d) => d,
        Err(e) => {
            println!(
                "syncobj: skipped ({} cannot be opened: {e})",
                path.display()
            );
            return;
        }
    };

    eprintln!("test drm_node ...");
    let node = DrmNode::from_path(&path).expect("node");
    assert_eq!(node, device.node());
    assert!(node.is_render());
    let reopened = DrmDevice::open(node).expect("open by node");
    assert_eq!(reopened.node(), node);
    eprintln!("test drm_node ... ok");

    if !device.supports_syncobj_timeline() {
        println!(
            "syncobj: skipped ({} lacks DRM_CAP_SYNCOBJ_TIMELINE)",
            path.display()
        );
        return;
    }

    eprintln!("test signal_query_wait ...");
    let timeline = Syncobj::create(&device).expect("create");
    assert_ne!(timeline.handle(), 0);
    assert_eq!(timeline.query().unwrap(), 0);
    timeline.signal(1).expect("signal 1");
    assert_eq!(timeline.query().unwrap(), 1);
    assert!(timeline.wait(1, Some(Duration::ZERO), false).unwrap());
    assert!(
        !timeline
            .wait(2, Some(Duration::from_millis(20)), true)
            .unwrap()
    );
    eprintln!("test signal_query_wait ... ok");

    eprintln!("test signal_eventfd ...");
    let eventfd = rustix::event::eventfd(
        0,
        rustix::event::EventfdFlags::CLOEXEC | rustix::event::EventfdFlags::NONBLOCK,
    )
    .expect("eventfd");
    timeline
        .signal_eventfd(3, eventfd.as_fd(), false)
        .expect("register eventfd");
    assert!(!readable(eventfd.as_fd(), Duration::from_millis(20)));
    timeline.signal(3).expect("signal 3");
    assert!(readable(eventfd.as_fd(), Duration::from_secs(5)));
    let mut counter = [0u8; 8];
    rustix::io::read(&eventfd, &mut counter).expect("read eventfd");
    assert_eq!(u64::from_ne_bytes(counter), 1);
    // An already signalled point fires at once.
    timeline
        .signal_eventfd(2, eventfd.as_fd(), false)
        .expect("register signalled point");
    assert!(readable(eventfd.as_fd(), Duration::from_secs(5)));
    rustix::io::read(&eventfd, &mut counter).expect("read eventfd");
    eprintln!("test signal_eventfd ... ok");

    eprintln!("test export_import ...");
    let fd = timeline.export().expect("export");
    let imported = Syncobj::import(&device, fd.as_fd()).expect("import");
    assert_ne!(imported.handle(), timeline.handle());
    assert_eq!(imported.query().unwrap(), 3, "the same timeline");
    imported.signal(4).unwrap();
    assert_eq!(timeline.query().unwrap(), 4);
    eprintln!("test export_import ... ok");

    eprintln!("test sync_files ...");
    // No fence at point 10 yet: exporting fails.
    assert!(timeline.export_sync_file(10).is_err());
    let signalled = timeline.export_sync_file(4).expect("export point 4");
    assert!(sync_file::wait(signalled.as_fd(), Some(Duration::from_secs(5))).unwrap());
    let again = timeline.export_sync_file(3).expect("export point 3");
    let merged = sync_file::merge(signalled.as_fd(), again.as_fd()).expect("merge");
    assert!(sync_file::wait(merged.as_fd(), None).unwrap());
    // A signalled sync file imported at a later point signals that point.
    let other = Syncobj::create(&device).expect("second timeline");
    other
        .import_sync_file(7, merged.as_fd())
        .expect("import at 7");
    assert!(other.wait(7, Some(Duration::from_secs(5)), true).unwrap());
    assert_eq!(other.query().unwrap(), 7);
    eprintln!("test sync_files ... ok");

    println!("syncobj: 5 cases passed on {}", path.display());
}
