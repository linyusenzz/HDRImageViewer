"""Check batch benchmark HDR outputs independently with FFmpeg and NumPy."""

import csv
import hashlib
import json
from pathlib import Path
import subprocess
import sys

import numpy as np


def decode(path):
    raw = subprocess.check_output([
        "ffmpeg", "-nostdin", "-v", "error", "-i", str(path), "-frames:v", "1",
        "-pix_fmt", "rgb48le", "-f", "rawvideo", "-"
    ])
    return np.frombuffer(raw, dtype="<u2").reshape(3000, 4000, 3)


def check_tags(path, kind):
    tags = json.loads(subprocess.check_output([
        "ffprobe", "-v", "error", "-select_streams", "v:0", "-show_streams",
        "-of", "json", str(path)
    ]))["streams"][0]
    fmt, matrix = {
        "AVIF": ("yuv444p10le", "bt2020nc"),
        "HEIC": ("yuv420p10le", "bt2020nc"),
        "JXL": ("rgb48le", "gbr"),
    }[kind]
    expected = dict(width=4000, height=3000, pix_fmt=fmt, color_range="pc",
                    color_space=matrix, color_transfer="smpte2084", color_primaries="bt2020")
    for key, value in expected.items():
        if tags.get(key) != value:
            raise ValueError(f"{path}: expected {key}={value}, got {tags.get(key)}")


def verify(root):
    # Each run alternates copies of the same green and red ramps.
    # Compare file hashes before decoding just one copy per ramp and build.
    hashes = {}
    samples = {}
    with (root / "batch.csv").open(encoding="utf-8-sig") as stream:
        for row in csv.DictReader(stream):
            kind = row["Format"]
            trc = {"HLG": 18, "PQ": 16}.get(kind)
            if trc is None and kind not in ("AVIF", "HEIC", "JXL"):
                raise ValueError(f"Unsupported comparison format {kind}")
            ext = "png" if trc else kind.lower()
            folder = root / f'{row["Build"]}-{row["Round"]}' / "输出"
            for number in range(1, int(row["Count"]) + 1):
                image = folder / f"{number}-export.{ext}"
                data = image.read_bytes()
                if trc and (data[16:26] != bytes.fromhex("00000fa000000bb81002")
                        or b"cICP" + bytes([9, trc, 0, 1]) not in data[:80]):
                    raise ValueError(f"Unexpected dimensions, depth or cICP in {image}")
                key = row["Build"], number % 2
                if not trc and key not in hashes:
                    check_tags(image, kind)
                digest = hashlib.sha256(data).digest()
                if hashes.setdefault(key, digest) != digest:
                    raise ValueError(f"Non-repeatable output in {image}")
                samples[key] = image

    for i, name in enumerate(["red", "green"]):
        reference = decode(samples["official", i])
        actual = decode(samples["rust", i])
        diff = np.abs(reference.astype(np.int32) - actual)
        rms = np.sqrt(np.mean(np.square(diff, dtype=np.float64)))
        maximum = diff.max()
        print(f"{name}: {diff.size} channels, RMS {rms:.4f}, max {maximum}")
        if not trc:
            # Lossy encoders need not give identical quantized values.
            # Compare RMS in PQ code space relative to the reference.
            relative = rms / np.sqrt(np.mean(np.square(reference, dtype=np.float64)))
            print(f"{name}: relative PQ RMS {relative:.4%}")
            if not np.isfinite(relative) or relative > 0.02:
                raise ValueError(f"{name} relative RMS exceeds 2%")
        elif maximum > 2:
            raise ValueError(f"{name} ramp differs by more than two 16-bit code values")


if __name__ == "__main__":
    verify(Path(sys.argv[1]))
