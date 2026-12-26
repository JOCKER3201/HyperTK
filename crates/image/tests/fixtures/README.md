# `hypertk-image` test fixtures

HyperTK, no upstream counterpart. The JPEG and WebP files here were made
once with the system's tools and are committed; the tests never regenerate
them. PNG, SVG, SVGZ and XPM inputs are not stored: the tests build them
(the `png` crate, chunk by chunk for the interlaced PNG, hand-written text,
stored-block gzip), except `grid.svgz`.

Tools: Python 3 with Pillow 13.0 (libjpeg-turbo 3.2, libwebp 1.6) and
exiv2 for the EXIF orientation. Expected pixels in the tests are what Pillow
decodes from these files (`Image.open(f).convert("RGBA").getpixel(...)`),
compared within 2 per channel for lossy files and exactly for lossless ones.

| File | Content |
| --- | --- |
| `baseline.jpg` | 32 x 16, left 16 x 16 block (220, 30, 40), right (30, 60, 200); quality 95, 4:4:4 |
| `progressive.jpg` | the same image, progressive |
| `grey.jpg` | 32 x 16 greyscale (mode L), blocks 100 and 160; quality 95 |
| `orientation-1.jpg` ... `orientation-8.jpg` | 24 x 16, 3 x 2 blocks of 8 x 8 (red, green, blue / yellow, cyan, magenta), quality 100, 4:4:4, EXIF orientation 1 to 8 |
| `lossy.webp` | the image of `baseline.jpg`, lossy, quality 90 |
| `lossy-alpha.webp` | 32 x 16, left (220, 30, 40, 255), right (30, 60, 200, 128); lossy, quality 90, alpha quality 100 |
| `lossless.webp` | 4 x 4 RGBA, pixel (r, g) = (60r, 60g, 30(r + g), [255, 200, 64, 0][g]); lossless, `exact` |
| `grid.svgz` | `gzip -9 -n` (the system's gzip; one block of dynamic Huffman codes) of an 8 x 8 SVG: `<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8">`, a newline, then for y and x from 0 to 7 (y outer) the lines `<rect x="X" y="Y" width="1" height="1" fill="#XXYY40"/>` with XX = 32x and YY = 32y in two lowercase hex digits, then `</svg>` and a newline |
| `animated.webp` | 16 x 16 canvas, frame 1: transparent with x 8..16 green (0, 200, 0) and (8, 0) = (200, 0, 0, 128), frame 2 opaque blue; lossless; libwebp crops frame 1 to x 8..16 |

The generator, run with `python3 -I gen.py <this directory>`:

```python
import sys, subprocess
from PIL import Image
out = sys.argv[1]
def blocks(w, h, bw, bh, colors, mode="RGB"):
    im = Image.new(mode, (w, h))
    cols = w // bw
    for i, c in enumerate(colors):
        x0, y0 = (i % cols) * bw, (i // cols) * bh
        im.paste(c, (x0, y0, x0 + bw, y0 + bh))
    return im
two = blocks(32, 16, 16, 16, [(220, 30, 40), (30, 60, 200)])
two.save(f"{out}/baseline.jpg", quality=95, subsampling=0)
two.save(f"{out}/progressive.jpg", quality=95, subsampling=0, progressive=True)
blocks(32, 16, 16, 16, [100, 160], "L").save(f"{out}/grey.jpg", quality=95)
six = blocks(24, 16, 8, 8, [(255,0,0),(0,255,0),(0,0,255),(255,255,0),(0,255,255),(255,0,255)])
for n in range(1, 9):
    p = f"{out}/orientation-{n}.jpg"
    six.save(p, quality=100, subsampling=0)
    subprocess.run(["exiv2", "-q", "-M", f"set Exif.Image.Orientation Short {n}", p], check=True)
two.save(f"{out}/lossy.webp", quality=90)
la = Image.new("RGBA", (32, 16))
la.paste((220, 30, 40, 255), (0, 0, 16, 16)); la.paste((30, 60, 200, 128), (16, 0, 32, 16))
la.save(f"{out}/lossy-alpha.webp", quality=90, alpha_quality=100)
ll = Image.new("RGBA", (4, 4))
ll.putdata([(r*60, g*60, (r+g)*30, a) for r in range(4) for g, a in zip(range(4), (255, 200, 64, 0))])
ll.save(f"{out}/lossless.webp", lossless=True, exact=True)
f1 = Image.new("RGBA", (16, 16), (0, 0, 0, 0)); f1.paste((0, 200, 0, 255), (8, 0, 16, 16))
f1.putpixel((8, 0), (200, 0, 0, 128))
f2 = Image.new("RGBA", (16, 16), (0, 0, 255, 255))
f1.save(f"{out}/animated.webp", save_all=True, append_images=[f2], duration=100, lossless=True, loop=0)
```
