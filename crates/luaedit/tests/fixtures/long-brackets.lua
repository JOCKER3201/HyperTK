--[[ HyperTK, no upstream counterpart: a long comment
spanning lines ]]
--[==[ level two: ]] and ]=] do not close it
]==]
local a = [[plain long string]]
local b = [=[contains ]] inside]=]
local c = [==[
first newline is skipped ]=] ]] still inside
]==]
local d = [[]] .. [=[]=] -- empty long strings
--[ not a long comment
--[=[]=] x = 1
--[====[
]====]
hyperwm.config{ banner = [[multi
line]], note = [==[a]]b]==] } --[[ trailing ]] --[=[ another
one ]=]
