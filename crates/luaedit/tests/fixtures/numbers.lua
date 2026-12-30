-- numbers.lua: edge cases (HyperTK, no upstream counterpart).
local n = {
  3, 345, 0xff, 0xBEBADA, 9223372036854775807,
  3.0, 3.1416, 314.16e-2, 0.31416E1, 34e1,
  0x0.1E, 0xA23p-4, 0X1.921FB54442D18P+1, 0x.8p1, 0x1P-2,
  .5, 3., 1e+10, 1E-10, -7, - 7.5, 9223372036854775808,
}
hyperwm.config{ a = -1, b = 0x10, c = 1e3, d = .25, e = 0x1p4, f = - 2 }
