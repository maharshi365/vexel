"""Generate a deterministic, synthetic desktop JPEG. Requires Python + Pillow.

python bench/fixture.py <output.jpg>
npm run bench -- <output.jpg> [iterations]
"""
import random
import sys
from pathlib import Path
from PIL import Image, ImageDraw

rng = random.Random(20261215)
width, height = 2560, 1440
# A textured preview makes JPEG entropy realistic, rather than padding a tiny image.
image = Image.frombytes("RGB", (width, height), rng.randbytes(width * height * 3))
draw = ImageDraw.Draw(image)
draw.rectangle((0, 0, width, 90), fill="#202530")
draw.text((30, 35), "Vexel local benchmark - synthetic desktop", fill="white")
draw.rectangle((0, 90, 420, height), fill="#303744")
for row in range(24):
    draw.text((30, 120 + row * 48), f"Project item {row:02d}", fill="white")
draw.rectangle((450, 120, 1600, 650), fill="#f3f4f6")
for row in range(16):
    draw.text((480, 150 + row * 28), f"Synthetic workspace row {row:02d}: no private data", fill="#202530")
image.save(sys.argv[1], "JPEG", quality=90, subsampling=2)
print(f"{sys.argv[1]}: {Path(sys.argv[1]).stat().st_size} bytes")
