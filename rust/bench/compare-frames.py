"""Measure clean FP16 preview differences before dithering and presentation."""

import csv
from pathlib import Path
import sys

import numpy as np


def read_frame(path, width, height):
    rgba = np.fromfile(path, dtype="<f2").reshape(height, width, 4)
    if not np.isfinite(rgba).all():
        raise ValueError(f"Non-finite samples in {path.name}")
    return rgba[:, :, :3].astype(np.float64)


def metrics(rgb):
    y = np.maximum(0, 80 * (rgb @ [0.2126, 0.7152, 0.0722]))
    peak_y, peak_x = np.unravel_index(y.argmax(), y.shape)
    return [round(v, 4) for v in (y.mean(), y.max(), y[y.shape[0] // 2, y.shape[1] // 2])], (peak_x, peak_y)


def split_column(frame, sdr, adaptive):
    # Only count columns in which the two full-frame modes differ. Every
    # column must match exactly one side, in a single SDR -> HDR transition.
    same_sdr = (frame == sdr).all(axis=(0, 2))
    same_hdr = (frame == adaptive).all(axis=(0, 2))
    if not np.all(same_sdr ^ same_hdr):
        raise ValueError("Ambiguous or unmatched split column")
    cut = int(same_sdr.sum())
    if not 0 < cut < len(same_sdr) or not same_sdr[:cut].all():
        raise ValueError("Expected one SDR/HDR boundary")
    return cut


def compare(root):
    modes = {}
    rows = []
    for index, line in enumerate((root / "frames.tsv").read_text(encoding="utf-8").splitlines()):
        name, width, height, canvas, mode = line.split("\t")
        w, h = int(width), int(height)
        pair = [read_frame(root / f"{index}{suffix}.rgba16f", w, h) for suffix in ("", ".rust")]
        ref, rust = pair
        total = np.sum(ref * ref)
        if not total:
            raise ValueError(f"Empty reference frame {index}")
        relative = 100 * np.sqrt(np.sum((rust - ref) ** 2) / total)
        values = []
        for frame in pair:
            stats, peak = metrics(frame)
            if name.endswith("single-pixel-peak.exr") and (peak != (1117, 823) or stats[1] != 3200):
                raise ValueError(f"Lost single-pixel highlight {peak} {stats}")
            values.extend(stats)
        cuts = ["", ""]
        if name.endswith("orientation-6.jpg"):
            if mode == "C":
                cuts = [split_column(frame, modes[canvas, "S"][i], modes[canvas, "A"][i])
                        for i, frame in enumerate(pair)]
            else:
                modes[canvas, mode] = pair
        rows.append([name, width, height, canvas, mode, round(relative, 5), *values, *cuts])
    if not rows:
        raise ValueError("No frames")
    with (root / "comparison.csv").open("w", encoding="utf-8", newline="") as stream:
        output = csv.writer(stream, lineterminator="\n")
        output.writerow(["File", "Width", "Height", "CanvasWidth", "Mode", "RelativeRgbErrorPct",
                         "OfficialMean", "OfficialPeak", "OfficialCenter", "RustMean", "RustPeak",
                         "RustCenter", "OfficialSdrColumns", "RustSdrColumns"])
        output.writerows(rows)
    print(f"Compared {len(rows)} FP16 frames. Measurements in {root / 'comparison.csv'}")
    print("Largest RGB differences (measurements only, no parity threshold):")
    for file, width, height, canvas, mode, err, *other in sorted(rows, key=lambda r: -r[5])[:10]:
        print(f"  {err:9.5f}% {file} {width}x{height} (canvas {canvas}) {mode}")


if __name__ == "__main__":
    compare(Path(sys.argv[1]))
