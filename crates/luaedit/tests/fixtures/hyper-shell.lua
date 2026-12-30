-- hyper-shell.lua: shell settings (HyperTK, no upstream counterpart).
hypershell.config{
  dark_mode = true, seed_color = "#3465a4", theme_source = "wallpaper",
  wallpaper = "/usr/share/backgrounds/example.jpg", draw_wallpaper = true,
  idle = { dim_ac = 120 }, screensaver = { enabled = false }, wallpaper_video = { enabled = false },
  appearance = { gtk_theme = "Adwaita", icon_theme = "Adwaita", font = "Cantarell 11" },
  clock = { format = "24h" },
  notifications = { show_banners = true, apps = { ["org.example.App"] = { enable = false } } },
}
