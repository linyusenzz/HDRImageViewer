"""Check batch benchmark HDR outputs independently with FFmpeg and NumPy."""

import csv
import hashlib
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


def verify(root):
    # Each run alternates copies of the same green and red ramps.
    # Compare file hashes before decoding just one copy per ramp and build.
    hashes = {}
    samples = {}
    with (root / "batch.csv").open(encoding="utf-8-sig") as stream:
        for row in csv.DictReader(stream):
            trc = {"HLG": 18, "PQ": 16}[row["Format"]]
            folder = root / f'{row["Build"]}-{row["Round"]}' / "输出"
            for number in range(1, int(row["Count"]) + 1):
                image = folder / f"{number}-export.png"
                data = image.read_bytes()
                if (data[16:26] != bytes.fromhex("00000fa000000bb81002")
                        or b"cICP" + bytes([9, trc, 0, 1]) not in data[:80]):
                    raise ValueError(f"Unexpected dimensions, depth or cICP in {image}")
                key = row["Build"], number % 2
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
        if maximum > 2:
            raise ValueError(f"{name} ramp differs by more than two 16-bit code values")


if __name__ == "__main__":
    verify(Path(sys.argv[1]))
