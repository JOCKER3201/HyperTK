# HyperTK

Version 0.0.1. The UI toolkit of HyperDE's Rust desktop: a Wayland client
toolkit in Rust that renders with Vulkan, with the desktop shell's services
(notifications, tray, MPRIS, PipeWire, NetworkManager, BlueZ, UPower, the
compositor's IPC, session lock, the on-screen keyboard and more). Settings
live in dconf, through HyperTK's own implementation of it.

Only permissively licensed code and dependencies are used; Rust only; it runs
on musl and glibc.

- `docs/ARCHITECTURE.md`: the design.
- `docs/API.md`: the binding public interfaces of batch 1.

## License

Apache License 2.0, see `LICENSE`.
