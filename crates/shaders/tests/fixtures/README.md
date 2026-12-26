# Shader fixtures

HyperTK, no upstream counterpart (this file). The shaders next to it are
copied unchanged from hyper-shell 0.0.1, so that the tests compile exactly the
files the shell ships:

| file | origin in hyper-shell | license |
|---|---|---|
| `frame.frag` | `Shaders/frame.frag` | MIT: derived from DankMaterialShell's `Shaders/frag/connected_arc.frag`, Copyright (c) 2025 Avenge Media LLC (see its header and `LICENSES/MIT-DankMaterialShell.txt`) |
| `wallpaper.frag` | `Shaders/wallpaper.frag` | Apache-2.0, Copyright 2026 The hyper-shell authors |
| `silhouette.frag` | `Modules/Notifications/silhouette.frag` | Apache-2.0, Copyright 2026 The hyper-shell authors |

The files must stay byte-identical to the originals: `frame.frag` and
`wallpaper.frag` compile as they are, `silhouette.frag` through the
combined-sampler adaptation of `hypertk_shaders::compiler`. Their notices are
listed in the workspace `NOTICE`.
