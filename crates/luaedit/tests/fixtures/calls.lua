-- calls.lua: edge cases (HyperTK, no upstream counterpart).
local obj = { items = {} }
obj:add(1):add(2)
obj.items[1] = obj:get("a").value
hyperwm.config{ a = 1 }; hyperwm.config{ b = 2 };
;;
hyperwm.config({ c = 3 })
hyperwm.config "string arg"
hyperwm.config(make_table())
hyperwm.config()
hyperwm.notify[[long arg]]
f{}{}("x")[1]:m()
local v = (f)(1)
pcall(hyperwm.config, { d = 4 })
x, y.z, w[1] = 1, 2, 3
::label:: goto label
