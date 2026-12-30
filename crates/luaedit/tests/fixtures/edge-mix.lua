-- edge-mix.lua (HyperTK, no upstream counterpart): CRLF line breaks, tab indentation, no final newline.
local cfg = {
	name = 'mixed',
	nested = { deep = { deeper = { 1, 2, 3 } } },
}
hyperwm.config{
	general = {
		gaps_in = 4,
		border_size = 1
	},
}
if cfg.name == 'mixed' then hyperwm.config{ general = { gaps_out = 8 } } end
local s = 'a' .. "b" .. [[c]]
local n = #s + 2^3 // 1 % 5 & 3 | 4 ~ 1 << 2 >> 1
local ok = not (n ~= 1) and n <= 2 or n >= 3 and n < 4 or n > 5 or n == 6
local f = function(...) local a, b = ... return a end
local x <const>, y <close> = 1, nil
hyperwm.config{ misc = { vfr = true } }