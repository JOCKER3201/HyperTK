-- hyperwm.lua: compositor settings for a test desktop (HyperTK, no upstream counterpart).
-- Values here beat every module in hyperwm.lua.d/.

hyperwm.config{
  general = {
    gaps_in = 5,
    gaps_out = 10, -- outer gaps in pixels
    border_size = 2,
    layout = "dwindle",
    col = {
      active_border = { "0xff33ccff", "0xff00ff99", angle = 45 },
      inactive_border = 0xff595959,
    },
  },
  decoration = {
    rounding = 8,
    active_opacity = 1.0,
    inactive_opacity = 0.92,
    blur = { enabled = true, size = 6, passes = 2 },
  },
  ["input:kb_layout"] = "us",
  ["input.follow_mouse"] = 1,
  input = {
    sensitivity = -0.25,
    touchpad = {
      natural_scroll = true,
    },
  },
  misc = { disable_autoreload = false; force_default_wallpaper = 0 },
}

local mod = "SUPER"
local terminal = "foot"

hyperwm.monitor{ output = "DP-1", mode = "2560x1440@144", position = "0x0", scale = 1 }
hyperwm.monitor{ output = "desc:Example Display 1234", mode = "preferred", position = "auto", scale = 1.5 }

hyperwm.bind(mod .. " + Return", "exec " .. terminal)
hyperwm.bind("SUPER + Q", hyperwm.dsp.window.close())
hyperwm.bind("SUPER + J", function() hyperwm.dispatch("movefocus", "d") end, { repeating = true })
hyperwm.bind{ keys = "SUPER + M", dispatcher = "exit" }

for i = 1, 9 do
  hyperwm.bind(mod .. " + " .. i, "workspace " .. i)
end

hyperwm.window_rule({ name = "pip", match = { class = "^(mpv)$" }, float = true, size = "640 360" })
hyperwm.window_rule{
  name = "dialogs",
  match = { title = "^(Open File|Save As)$" },
  float = true,
  center = true,
}

hyperwm.exec{ name = "bar", command = "example-bar", when = "once" }

hyperwm.on("window.open", function(w)
  if w.class == "example-player" then
    hyperwm.dispatch("togglefloating", "address:" .. w.address)
  end
end)

local function on_monitor_added(m)
  for _, rule in ipairs({ "a", "b" }) do
    print(m.name, rule)
  end
  return #m.name > 0
end
hyperwm.on("monitor.added", on_monitor_added)
