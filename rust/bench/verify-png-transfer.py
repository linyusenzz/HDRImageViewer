"""Capture independent 1.0.50 PNG transfer controls. Does not run the 97-frame suite.

Run python rust/bench/verify-png-transfer.py after generating the integration
thumbnails. The printed directory is also a valid HDR_VIEWER_REFERENCE_DIR for
renderer::analysis::tests::capture_reference_cases and compare-frames.py.
Use --matrix for a separate 8/16-bit, three-gamut PNG comparison.
"""

import argparse
import csv
import hashlib
import math
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import zipfile
import zlib


BENCH = Path(__file__).resolve().parent
ARTIFACTS = BENCH.parent.parent / "artifacts"
PNG = b"\x89PNG\r\n\x1a\n"


def chunks(data):
    if not data.startswith(PNG):
        raise ValueError("Not a PNG")
    offset = len(PNG)
    while offset < len(data):
        length, tag = struct.unpack_from(">I4s", data, offset)
        end = offset + 8 + length
        crc, = struct.unpack_from(">I", data, end)
        if zlib.crc32(data[offset + 4:end]) != crc:
            raise ValueError(f"Invalid CRC for {tag!r}")
        yield tag, data[offset + 8:end]
        offset = end + 4


def chunk(tag, data):
    return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))


def variant(parts, transfer, keep):
    out = bytearray(PNG)
    for tag, data in parts:
        if tag in (b"sRGB", b"gAMA") and tag not in keep:
            continue
        if tag == b"cICP":
            if transfer is None:
                continue
            data = bytes([1, transfer, 0, 1])
        out += chunk(tag, data)
    return bytes(out)


def fixtures(thumbnails, root):
    def untouched(seq):
        return [(k, v) for k, v in seq if k not in (b"cICP", b"sRGB", b"gAMA")]

    source = (thumbnails / "transparent-bt709.png").read_bytes()
    parts = list(chunks(source))
    for tag, payload in [(b"cICP", bytes([1, 1, 0, 1])), (b"sRGB", b"\0"), (b"gAMA", struct.pack(">I", 45455))]:
        if [data for kind, data in parts if kind == tag] != [payload]:
            raise ValueError(f"Unexpected source {tag!r}")
    generated = root / "generated"
    generated.mkdir()
    variants = {}
    for transfer in (1, 13, None):
        for name, keep in [("both", (b"sRGB", b"gAMA")), ("srgb", (b"sRGB",)),
                           ("gama", (b"gAMA",)), ("neither", ())]:
            filename = f"cicp-{transfer or 'none'}-{name}.png"
            data = variant(parts, transfer, keep)
            # Compare all untouched chunks, including compressed scanlines.
            if untouched(chunks(data)) != untouched(parts):
                raise ValueError(f"Changed source pixels or unrelated metadata in {filename}")
            (generated / filename).write_bytes(data)
            variants["generated/" + filename] = str(transfer or "")
    if (generated / "cicp-1-both.png").read_bytes() != source:
        raise ValueError("Original PNG changed")
    shutil.copyfile(thumbnails / "transparent-bt709.jxl", generated / "bt709.jxl")
    variants["generated/bt709.jxl"] = ""
    return variants


def matrix_fixtures(root):
    # Preserve identical normalized straight RGBA codes in both bit depths.
    # Only the declared primaries, transfer and bit depth vary between files.
    (root / "generated").mkdir()
    variants = {}
    for depth in (8, 16):
        header = chunk(b"IHDR", struct.pack(">2I5B", 384, 96, depth, 6, 0, 0, 0))
        scanline = b"\0"
        for alpha in (0, 128, 255):
            codes = bytes([200, 100, 50, alpha])
            pixel = codes if depth == 8 else b"".join(bytes([v, v]) for v in codes)
            scanline += 128 * pixel
        data = chunk(b"IDAT", zlib.compress(scanline * 96))
        for primaries in (1, 9, 12):
            for transfer in (1, 6, 8, 13, 14, 15, 16, 18):
                name = f"generated/d{depth:02}-p{primaries:02}-t{transfer:02}.png"
                tags = chunk(b"cICP", bytes([primaries, transfer, 0, 1]))
                (root / name).write_bytes(PNG + header + tags + data + chunk(b"IEND", b""))
                variants[name] = (depth, primaries, transfer)
    return variants


def latest(parent, pattern):
    versions = [p for p in parent.iterdir() if p.is_dir() and re.fullmatch(pattern, p.name)]
    if not versions:
        raise RuntimeError(f"Missing .NET SDK or reference pack in {parent}")
    return max(versions, key=lambda p: tuple(map(int, p.name.split("."))))


def capture(portable, root):
    dotnet = Path(shutil.which("dotnet") or "dotnet").resolve(strict=True)
    sdk = latest(dotnet.parent / "sdk", r"\d+\.\d+\.\d+")
    pack = latest(dotnet.parent / "packs/Microsoft.NETCore.App.Ref", r"10\.\d+\.\d+")
    with portable.open("rb") as stream:
        sha = hashlib.file_digest(stream, "sha256").hexdigest()
    print(f"Portable SHA256 {sha}", flush=True)
    (root / "portable.sha256").write_text(sha + "\n", encoding="ascii")
    # Compile in a private extraction. A concurrent compare.ps1 can keep its
    # own integration assembly and settings, even for the same portable ZIP.
    with tempfile.TemporaryDirectory(dir=root) as tmp:
        stage = Path(tmp)
        with zipfile.ZipFile(portable) as archive:
            archive.extractall(stage)
        refs = [*(pack / "ref/net10.0").glob("*.dll"), *stage.glob("Vortice.*.dll"),
                *stage.glob("SharpGen.Runtime*.dll"), stage / "HdrImageViewer.dll"]
        runner = stage / "HdrImageViewer.IntegrationTests.dll"
        subprocess.run([dotnet, sdk / "Roslyn/bincore/csc.dll", "/nologo", "/noconfig",
                        "/nostdlib+", "/optimize+", "/target:exe", f"/out:{runner}",
                        *(f"/r:{ref}" for ref in refs), BENCH / "PreviewReference.cs.txt"], check=True)
        env = dict(os.environ, HDRIV_SETTINGS_PATH=str(root / "official.json"),
                   HDRIV_METADATA_CACHE_DIR=str(root / "metadata"))
        subprocess.run([dotnet, "exec", "--runtimeconfig", stage / "HdrImageViewer.runtimeconfig.json",
                        runner, root, root, "--png-transfer"], env=env, check=True)


def decoded_rgba(row):
    # The lossless JXL control stores the same straight-alpha patches in
    # 16-bit channels. A clean S capture composites them over black.
    unit = {"Rgba8Unorm": 1, "Rgba16Unorm": 257}[row["PixelFormat"]]
    alpha = {"64": 0, "192": 128, "320": 255}[row["X"]]
    codes = [200, 100, 50, alpha]
    if [int(row[c]) for c in "RGBA"] != [x * unit for x in codes]:
        raise ValueError(f"Unexpected decoded patch in {row}")
    return codes


def reference_rgb(row):
    codes = decoded_rgba(row)
    alpha = codes[3]
    if row["EffectiveColorGamut"] != "Bt709":
        raise ValueError(f"Unexpected primaries in {row}")

    def linear(v):
        # Each nonzero RGB code in this fixture exceeds both linear toes.
        if row["Transfer"] == "Bt709":
            return ((v + 0.099) / 1.099) ** (1 / 0.45)
        if row["Transfer"] == "Sdr":
            return ((v + 0.055) / 1.055) ** 2.4
        raise ValueError(f"Unexpected transfer in {row}")

    return [linear(x / 255) * (alpha / 255) for x in codes[:3]]


def verify_matrix_decode(row, variant):
    depth, primaries, transfer = variant
    curve = {16: "Pq", 18: "Hlg"}.get(transfer, "Sdr")
    gamut = {1: "Bt709", 9: "Bt2100", 12: "DisplayP3"}[primaries]
    managed = primaries == 1 and curve == "Sdr"
    fmt = "Rgba8Unorm" if managed and depth == 8 else "Rgba16Unorm"
    expected = (str(transfer), curve, str(managed), fmt, gamut)
    fields = ("CicpTransfer", "Transfer", "ColorManagedToSrgb", "PixelFormat", "EffectiveColorGamut")
    if tuple(row[key] for key in fields) != expected:
        raise ValueError(f"Unexpected release PNG decode path in {row}")
    decoded_rgba(row)


def verify(root, variants, rust=False, matrix=False):
    with (root / "official-decoded.csv").open(encoding="utf-8-sig", newline="") as src:
        decoded = list(csv.DictReader(src))
    expected = [(name, str(x)) for name in sorted(variants) for x in (64, 192, 320)]
    if [(row["File"], row["X"]) for row in decoded] != expected:
        raise ValueError("Incomplete or unexpected decoder results")
    patches = {}
    for row in decoded:
        if matrix:
            verify_matrix_decode(row, variants[row["File"]])
            continue
        if row["CicpTransfer"] != variants[row["File"]]:
            raise ValueError(f"Unexpected PNG metadata in {row}")
        # Use 1.0.50's measured decode path for both renderers. The PNG
        # source tag and the actual transfer applied by WIC are distinct.
        expected_transfer = "Bt709" if row["File"].endswith(".jxl") else "Sdr"
        if row["Transfer"] != expected_transfer:
            raise ValueError(f"Unexpected transfer in {row}")
        patches[row["File"], int(row["X"])] = reference_rgb(row)
    cases = (root / "frames.tsv").read_text(encoding="utf-8-sig").splitlines()
    if cases != [f"{name}\t{w}\t{h}\t{w}\tS" for name in sorted(variants) for w, h in [(384, 96), (96, 24)]]:
        raise ValueError("Unexpected reference dimensions, modes or file order")
    report = "rust-patches.csv" if rust else "official-patches.csv"
    sdr_frames = {}
    with (root / report).open("x", encoding="utf-8", newline="") as dst:
        out = csv.writer(dst, lineterminator="\n")
        out.writerow(["Frame", "File", "Width", "Height", "X", "Y", "R", "G", "B", "A", "Nits"])
        for index, line in enumerate(cases):
            name, width, height, _, _ = line.split("\t")
            w, h = int(width), int(height)
            filename = f"{index}.rust.rgba16f" if rust else f"{index}.rgba16f"
            frame = (root / filename).read_bytes()
            if len(frame) != w * h * 8:
                raise ValueError(f"Incomplete FP16 frame {index}")
            if matrix:
                depth, primaries, transfer = variants[name]
                # All non-PQ/HLG integer PNGs use the release's SDR preview.
                if transfer in (1, 6, 8, 13, 14, 15):
                    group = (depth, primaries, w, h)
                    if frame != sdr_frames.setdefault(group, frame):
                        raise ValueError(f"Inconsistent SDR transfer in {name} at {w}x{h}")
            for x in (w // 6, w // 2, 5 * w // 6):
                y = h // 2
                r, g, b, a = struct.unpack_from("<4e", frame, (y * w + x) * 8)
                nits = 80 * (0.2126 * r + 0.7152 * g + 0.0722 * b)
                out.writerow([index, name, w, h, x, y, r, g, b, a, round(nits, 6)])
                if a != 1 or not all(math.isfinite(v) for v in (r, g, b)):
                    raise ValueError(f"Invalid color or alpha in {name} at {w}x{h} ({x}, {y})")
                if matrix:
                    continue
                rgb = patches[name, x * 384 // w]
                if not all(math.isclose(v, ref, abs_tol=0.001) for v, ref in zip((r, g, b), rgb)):
                    raise ValueError(f"Transfer or alpha mismatch in {name} at {w}x{h} ({x}, {y})")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--integration", type=Path, default=ARTIFACTS / "integration-1.0.50")
    parser.add_argument("--portable", type=Path, default=ARTIFACTS / "HdrImageViewer-1.0.50-win-x64-portable.zip")
    parser.add_argument("--rust", action="store_true", help="Also verify the Rust renderer and compare both captures")
    parser.add_argument("--matrix", action="store_true", help="Generate 48 PNGs and compare SDR aliases per gamut and depth")
    parser.add_argument("--toolchain", default="1.100.1")
    args = parser.parse_args()
    target = BENCH.parent / "target"
    target.mkdir(exist_ok=True)
    output = Path(tempfile.mkdtemp(prefix="png-transfer-", dir=target))
    print(f"Reference captures in {output}", flush=True)
    variants = matrix_fixtures(output) if args.matrix else fixtures(args.integration / "thumbnails", output)
    capture(args.portable, output)
    verify(output, variants, matrix=args.matrix)
    print(f"Verified {len(variants)} release decodes. See official-decoded.csv and official-patches.csv.")
    if args.rust:
        env = dict(os.environ, HDR_VIEWER_REFERENCE_DIR=str(output), HDR_VIEWER_INTEGRATION=str(args.integration.resolve()),
                   HDR_VIEWER_SETTINGS_DIR=str(output / "rust-settings"))
        subprocess.run(["cargo", f"+{args.toolchain}", "test", "--manifest-path", BENCH.parent / "Cargo.toml",
                        "--release", "--locked", "--features", "reference-tests",
                        "renderer::analysis::tests::capture_reference_cases", "--", "--exact", "--ignored"],
                       env=env, check=True)
        verify(output, variants, rust=True, matrix=args.matrix)
        subprocess.run([sys.executable, "-X", "utf8", BENCH / "compare-frames.py", output], check=True)
        if args.matrix:
            print("Verified Rust SDR aliases. See comparison.csv for measured differences including linear, PQ and HLG.")
        else:
            print("Verified 78 Rust patches against the release transfer functions. See rust-patches.csv.")
