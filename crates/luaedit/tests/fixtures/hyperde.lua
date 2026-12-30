-- hyperde.lua: session settings (HyperTK, no upstream counterpart).
hyperde.config{
  standalone_compositor = { "hyperwm" }, session_bus = "auto", stop_timeout = 10,
  autostart = true, portals = true, accessibility = false,
  dev = { enabled = false }, apps = { },
  background = { never_stop = { "org.example.Player" }, freeze = true, freeze_delay = 30 },
  portal = { toplevel_dynamic_bind = false,
             screencopy = { max_fps = 120, allow_token_by_default = false, custom_picker_binary = "",
                            force_shm = false, cursor_mode = 0 } },
}
hyperde.service{ name = "x", command = { "x", "--flag" }, optional = true, restart_delay = 2 }
hyperde.service{ name = "y", command = { "y" } }
