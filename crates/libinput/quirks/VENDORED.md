# Vendored libinput quirks

The `*.quirks` files in this directory, and the `README.md` that describes their
format, are copied byte for byte from the `quirks/` directory of libinput 1.31.3
(MIT license, see `LICENSES/libinput-MIT.txt` at the root of this repository).
They are unchanged: when libinput is updated, the whole directory is replaced
with the new upstream `quirks/` directory.

`README.md` is upstream's own file and documents the data format; this file is
the only one added by this repository. (The note about where the data comes from
lives here instead of in `README.md` so that the vendored files stay identical to
upstream.)

How the directory is used:

- The package installs it as `/usr/share/hypertk/libinput`, which is the default
  data directory of `hypertk-libinput`. A build can use another location by
  setting the `HYPERTK_LIBINPUT_QUIRKS_DIR` environment variable at compile time.
- `LIBINPUT_QUIRKS_DIR` at runtime replaces the data directory and disables the
  local override file, exactly as in upstream libinput. Without it, the local
  override file `/etc/libinput/local-overrides.quirks` is read after the data
  files.
- The tests of `hypertk-libinput` read this directory through
  `CARGO_MANIFEST_DIR`; they never read an installed copy.
