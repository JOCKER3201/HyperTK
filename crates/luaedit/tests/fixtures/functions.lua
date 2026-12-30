-- functions.lua: edge cases (HyperTK, no upstream counterpart).
local function outer(a, b, ...)
  local function inner(c)
    return function(...) return c, ... end
  end
  if a then
    while b do b = b - 1 end
  elseif b then
    repeat a = not a until a
  else
    for k, v in pairs({ ... }) do print(k, v) end
  end
  do local z <close> = nil end
  return inner(a)
end
function M_method(self, ...t) return t end
local M = {}
function M.sub.fn() end
function M:method(x) return self, x end
hyperwm.config{
  handler = function(x) return x end,
  general = { gaps_in = outer(1, 2) },
}
return M
