-- global.lua: edge cases (HyperTK, no upstream counterpart).
global = 3
global.field = 4
global(1)
local t = { global = global, [global] = global.field }
do
  global gx, gy <const> = 1, 2
  global function gf(a, ...) return a, ... end
  global print
  print(gx, gy, gf)
end
do global<const> *; print(t) end
do
  global
  late = 1
end
local global = 5
function t.global(global) return global end
