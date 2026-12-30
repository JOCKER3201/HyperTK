-- escapes.lua: edge cases (HyperTK, no upstream counterpart).
local s = {
  "\a\b\f\n\r\t\v\\\"\'",
  '\x41\x7a\x00\xFF',
  "\65\066\0067\255\0",
  "\u{48}\u{20AC}\u{10FFFF}\u{7FFFFFFF}",
  "zap \z
       spaces",
  "escaped \
line break",
  'single "quotes" inside',
  "double 'quotes' inside",
  "",
  '',
}
hypershell.config{ ["with \"quote\""] = "a\tb", plain = 'it\'s' }
