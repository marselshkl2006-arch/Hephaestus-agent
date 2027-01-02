#!/usr/bin/env python3
"""Нарисовать set-of-marks на снимке экрана (для computer_observe annotate=true).

usage: sofm_draw.py <input.png> <output.png> <marks.json>
marks.json: [{"id":"a1","source":"atspi","label":"OK","x":..,"y":..,"w":..,"h":..}, ...]
Рамки AT-SPI — голубые, OCR — оранжевые; у каждой метки id в цветной плашке.
"""
import json
import sys

from PIL import Image, ImageDraw, ImageFont


def load_font(size):
    for p in (
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/truetype/liberation2/LiberationSans-Bold.ttf",
    ):
        try:
            return ImageFont.truetype(p, size)
        except Exception:
            pass
    return ImageFont.load_default()


def main():
    inp, out, marks_path = sys.argv[1], sys.argv[2], sys.argv[3]
    im = Image.open(inp).convert("RGB")
    draw = ImageDraw.Draw(im, "RGBA")
    marks = json.load(open(marks_path, encoding="utf-8"))
    font = load_font(max(14, int(im.width / 140)))
    for m in marks:
        x, y, w, h = int(m["x"]), int(m["y"]), int(m["w"]), int(m["h"])
        color = (0, 200, 255) if m.get("source") == "atspi" else (255, 170, 0)
        draw.rectangle([x, y, x + w, y + h], outline=color, width=3)
        label = str(m.get("id", "?"))
        tb = draw.textbbox((0, 0), label, font=font)
        tw, th = tb[2] - tb[0], tb[3] - tb[1]
        ly = max(0, y - th - 8)
        draw.rectangle([x, ly, x + tw + 10, ly + th + 8], fill=color + (235,))
        draw.text((x + 5, ly + 2), label, fill=(0, 0, 0), font=font)
    im.save(out)


if __name__ == "__main__":
    main()
