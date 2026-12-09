"""Convert original artwork to one 256x256 BC7 texture in console 4 KiB tiles."""
import argparse
from itertools import combinations
from pathlib import Path

from PIL import Image

SIZE = 256
WEIGHTS = (0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64)


def block_offset(x, y):
    a, b = x % 16, y % 16
    block = (b & 3) | ((a & 3) << 2) | ((b & 4) << 2) | ((a & 4) << 3)
    block |= ((b & 8) << 3) | ((a & 8) << 4)
    return ((y // 16 * 4 + x // 16) * 256 + block) * 16


def distance(a, b):
    return sum((x - y) ** 2 for x, y in zip(a, b))


def encode_block(pixels):
    # Mode 6 stores two RGBA endpoints. Use opaque, odd-valued endpoints so
    # the shared low bit preserves alpha=255 for both endpoints.
    a, b = max(combinations(pixels, 2), key=lambda ab: distance(*ab))
    a, b = tuple(v | 1 for v in a), tuple(v | 1 for v in b)
    palette = [tuple((x * (64 - w) + y * w + 32) // 64 for x, y in zip(a, b)) for w in WEIGHTS]
    indices = [min(range(16), key=lambda i: distance(p, palette[i])) for p in pixels]
    if indices[0] >= 8:
        a, b = b, a
        indices = [15 - i for i in indices]
    word, bits = 1 << 6, 7
    for channel in zip((*a, 255), (*b, 255)):
        for endpoint in channel:
            word |= (endpoint >> 1) << bits
            bits += 7
    word |= 3 << bits
    bits += 2
    for i, index in enumerate(indices):
        word |= index << bits
        bits += 3 if i == 0 else 4
    return word.to_bytes(16, "little")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    with Image.open(args.image) as original:
        image = original.convert("RGB").resize((SIZE, SIZE), Image.Resampling.LANCZOS)
    texture = bytearray(SIZE * SIZE)
    for y in range(SIZE // 4):
        for x in range(SIZE // 4):
            pixels = [image.getpixel((x * 4 + i % 4, y * 4 + i // 4)) for i in range(16)]
            offset = block_offset(x, y)
            texture[offset:offset + 16] = encode_block(pixels)
    args.output.write_bytes(texture)


if __name__ == "__main__":
    main()
