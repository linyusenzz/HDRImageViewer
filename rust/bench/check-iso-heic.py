"""Cross-check a Display P3 HEIC gain photo captured by compare.ps1 -GainImage.

Requires FFmpeg/ffprobe with HEIF gain-map stream groups and NumPy. For this
specific case the base is full-range 8-bit 4:2:0 with a Display P3 ICC profile
and the half-resolution gain plane is monochrome. This is a CPU cross-check,
not a general HEIF decoder. Neither viewer supplies reconstruction parameters.
"""
import json
import subprocess
import sys
from fractions import Fraction
from pathlib import Path

import numpy as np


def require(ok, message):
    if not ok:
        raise ValueError(message)


def gain_pair(photo):
    groups = json.loads(subprocess.check_output([
        "ffprobe", "-v", "error", "-show_stream_groups", "-of", "json", str(photo)
    ]))["stream_groups"]
    pairs = [g for g in groups if g["type"].startswith("Gain Map")]
    require(len(pairs) == 1, "Expected one split HEIC gain map. Check FFmpeg version.")
    pair = pairs[0]
    require(pair["components"][0]["el_index"] == 1, "Expected base first")
    require("Display P3".encode("utf-16-be") in photo.read_bytes(), "Expected Display P3")
    by_id = {g["id"]: g for g in groups}
    base, gain = [by_id[item["id"]] for item in pair["stream_groups"]]
    meta, = [s for s in gain["side_data_list"] if s["side_data_type"] == "Gain Map Parameters"]
    require(meta["use_base_color_space"] == 1 and meta["nb_channels"] == 1,
            "Expected a single-channel gain in the base color space")
    require(Fraction(meta["alternate_hdr_headroom"]) > Fraction(meta["base_hdr_headroom"]),
            "Expected the base to be the SDR rendition")
    return base, gain, meta["components"][0]


def decode_grid(photo, group, pixel_format):
    grid, = group["components"]
    require(grid["horizontal_offset"] == grid["vertical_offset"] == 0, "Unexpected grid offset")
    w, h = grid["width"], grid["height"]
    require(0 < w <= 8192 and 0 < h <= 8192 and not (w % 2 or h % 2), "Unexpected grid size")
    indexes, layout = [], []
    for tile in grid["subcomponents"]:
        stream = group["streams"][tile["stream_index"]]
        require(stream["pix_fmt"] == pixel_format and stream["color_range"] == "pc",
                "Expected full-range " + pixel_format)
        if pixel_format == "yuvj420p":
            require(stream["color_space"] == "smpte170m", "Expected BT.601 matrix")
        indexes.append(f"[0:{int(stream['index'])}]")
        layout.append(f"{int(tile['tile_horizontal_offset'])}_{int(tile['tile_vertical_offset'])}")
    graph = (f"{''.join(indexes)}xstack=inputs={len(indexes)}:layout={'|'.join(layout)},"
             f"crop={w}:{h}:0:0[out]")
    raw = subprocess.check_output([
        "ffmpeg", "-v", "error", "-threads", "1", "-noautorotate", "-i", str(photo),
        "-filter_complex_threads", "2", "-filter_complex", graph, "-map", "[out]",
        "-frames:v", "1", "-pix_fmt", pixel_format, "-threads:v", "1", "-f", "rawvideo", "pipe:1"
    ])
    angle = next((s["rotation"] for s in group.get("side_data_list", []) if "rotation" in s), 0)
    require(angle % 90 == 0, "Unexpected rotation")
    plane = np.frombuffer(raw, dtype=np.uint8)
    return np.rot90(plane[:w*h].reshape(h, w), angle // 90), plane[w*h:], angle // 90


def linear_p3(photo, base):
    y, chroma, turns = decode_grid(photo, base, "yuvj420p")
    h, w = y.shape
    ch, cw = (w, h) if turns % 2 else (h, w)

    def expand(data):
        channel = np.rot90(data.reshape(ch // 2, cw // 2), turns)
        return channel.repeat(2, 0).repeat(2, 1).astype(np.float32) - 128

    cb, cr = map(expand, np.split(chroma, 2))
    rgb = np.stack((y + 1.402 * cr, y - 0.344136 * cb - 0.714136 * cr, y + 1.772 * cb), axis=-1)
    rgb = np.clip(np.rint(rgb), 0, 255) / 255
    return np.where(rgb <= 0.04045, rgb / 12.92, ((rgb + 0.055) / 1.055) ** 2.4)


def gain_factor(photo, gain, params):
    plane, rest, _ = decode_grid(photo, gain, "gray")
    require(not rest.size, "Expected monochrome auxiliary plane")
    # Interpolate at pixel centres with bilinear weights. The GPU uses
    # clamped cubic interpolation, so small edge differences are expected.
    v = plane.astype(np.float32) / 255
    for axis in (0, 1):
        a = np.arange(v.shape[axis] * 2)
        src = a // 2
        near = np.clip(src + 2 * (a % 2) - 1, 0, v.shape[axis] - 1)
        v = v.take(src, axis) * 0.75 + v.take(near, axis) * 0.25
    gamma = params["gamma"]
    require(gamma > 0, "Invalid gamma")
    lo, hi = params["gain_map_min"], params["gain_map_max"]
    return np.exp2(lo + (hi - lo) * v ** (1 / gamma))

def compare(root):
    rows = [line.split("\t") for line in (root / "frames.tsv").read_text(encoding="utf-8").splitlines()]
    require(len({row[0] for row in rows}) == 1, "Expected a single photo")
    photo = (root / rows[0][0]).resolve()
    require(photo.parent == (root / "generated").resolve() and photo.stem == "photo",
            "Expected compare.ps1 -GainImage output")
    base, gain, metadata = gain_pair(photo)
    params = {k: float(Fraction(v)) for k, v in metadata.items()}
    print("ISO gain map", params)
    linear = linear_p3(photo, base)
    height, width, _ = linear.shape
    factor = gain_factor(photo, gain, params)
    require(factor.shape == (height, width), "Expected a half-size gain plane")
    alt = np.maximum((linear + params["base_offset"]) * factor[:, :, None]
                     - params["alternate_offset"], 0)
    # Display P3 D65 linear RGB to linear sRGB, scRGB 1.0 = 80 nits.
    transform = np.array([[1.224940, -0.224940, 0],
                          [-0.042057, 1.042057, 0],
                          [-0.019638, -0.078636, 1.098274]], dtype=np.float32)
    ref = (alt @ transform.T) * (203 / 80)
    del alt, factor, linear
    energy = np.sum(ref ** 2, dtype=np.float64)
    require(np.isfinite(energy) and energy > 0, "Empty or invalid reference")

    def describe(label, frame):
        y = (frame @ np.array([0.2126, 0.7152, 0.0722], np.float32)) * 80
        require(np.isfinite(y).all(), "Invalid luminance")
        error = 100 * np.sqrt(np.sum((ref - frame) ** 2, dtype=np.float64) / energy)
        print(f"{label}: mean {y.mean(dtype=np.float64):.4f}, peak {y.max():.4f} nits, "
              f"relative RGB RMS {error:.5f}%")

    index, = [i for i, (_, w, h, canvas, mode) in enumerate(rows)
              if mode == "H" and (int(w), int(h), int(canvas)) == (width, height, width)]
    describe("CPU ISO", ref)
    for suffix, label in (("", "C#"), (".rust", "Rust")):
        pixels = np.fromfile(root / f"{index}{suffix}.rgba16f", dtype="<f2")
        describe(label, pixels.reshape(height, width, 4)[:, :, :3].astype(np.float32))


if __name__ == "__main__":
    compare(Path(sys.argv[1]))
