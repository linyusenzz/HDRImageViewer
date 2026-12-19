"""Generate small opaque SDR files with the only gamut signal in the ICC matrix."""
import csv
import struct
import subprocess
import sys
import zlib
from pathlib import Path

from PIL import ImageCms


def profile(values):
    # Keep the valid TRCs, white point and header from Little CMS. Use a
    # neutral name so that only rXYZ, gXYZ, bXYZ can identify the gamut.
    data = bytearray(ImageCms.ImageCmsProfile(ImageCms.createProfile("sRGB")).tobytes())
    count = struct.unpack_from(">I", data, 128)[0]
    entries = {k: (offset, size) for k, offset, size in
               struct.iter_unpack(">4sII", data[132:132 + count * 12])}
    for i, key in enumerate((b"rXYZ", b"gXYZ", b"bXYZ")):
        offset, _ = entries[key]
        struct.pack_into(">iii", data, offset + 8, *(round(v * 65536) for v in values[i]))
    offset, size = entries[b"desc"]
    label = "Studio".encode("utf-16be")
    assert data[offset:offset+4] == b"mluc" and size >= 28+len(label)
    struct.pack_into(">II", data, offset + 20, len(label), 28)
    data[offset+28:offset+size] = label.ljust(size-28, b"\0")
    data[84:100] = bytes(16)
    return bytes(data)


def chunk(tag, value):
    return struct.pack(">I", len(value)) + tag + value + struct.pack(">I", zlib.crc32(tag + value))


def generate(folder):
    tools = Path(__file__).resolve().parents[2] / "external" / "encoders" / "x64"
    matrices = {
        "p3": ((.515102, .241182, -.001049), (.291965, .692236, .041882), (.157153, .066582, .784378)),
        "bt2020": ((.673459, .279033, -.001931), (.165661, .675338, .029979), (.125100, .045629, .797162)),
    }
    # The 128-pixel blocks align to chroma sampling and codec block edges.
    line = b"\0" + b"".join(bytes(rgb) * 128 for rgb in [(219, 41, 72), (25, 182, 37), (69, 87, 228)])
    for gamut, matrix in matrices.items():
        icc = profile(matrix)
        base = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 384, 96, 8, 2, 0, 0, 0))
                + chunk(b"iCCP", b"Studio\0\0" + zlib.compress(icc))
                + chunk(b"IDAT", zlib.compress(line * 96)) + chunk(b"IEND", b""))
        png = folder / (gamut + ".png")
        png.write_bytes(base)
        for codec, arguments in [
            ("avif", ["avifenc.exe", "--speed", "10", "--cicp", "2/2/6", "--qcolor", "100"]),
            ("heic", ["heif-enc.exe", "--quality", "100", "--colour_primaries", "2",
                      "--transfer_characteristic", "2", "--matrix_coefficients", "6", "--output"]),
        ]:
            name = f"{gamut}.{codec}"
            cmd = [tools / arguments[0], *arguments[1:]]
            cmd.extend([name, png.name] if codec == "heic" else [png.name, name])
            subprocess.run(cmd, cwd=folder, check=True, stdout=subprocess.DEVNULL)
            path = folder / name
            payload = path.read_bytes()
            if icc not in payload:
                raise ValueError(f"Encoder omitted ICC in {name}")
            if b"colrnclx" in payload:
                # Remove the unspecified nclx property in the ICC-only case
                # without moving coded data or changing property indices.
                assert payload.count(b"colrnclx") == 1
                payload = payload.replace(b"colrnclx", b"freenclx")
                path.write_bytes(payload)


def check_centres(root):
    """Check flat interiors independently of the release's WinRT decoder."""
    import numpy as np

    # Same linear transformations as Rendering/Shaders/GainMap.hlsl. The
    # reference reads the encoded file with FFmpeg, not the source PNG.
    matrices = {
        "p3": [[1.224940, -.224940, 0], [-.042057, 1.042057, 0], [-.019638, -.078636, 1.098274]],
        "bt2020": [[1.660491, -.587641, -.072850], [-.124550, 1.132900, -.008349], [-.018151, -.100579, 1.118730]],
    }
    rows = []
    for i, case in enumerate((root / "frames.tsv").read_text(encoding="utf-8").splitlines()):
        name, w, h, _, _ = case.split("\t")
        if (w, h) != ("384", "96"):
            continue
        decoded = subprocess.check_output([
            "ffmpeg", "-nostdin", "-v", "error", "-i", str(root / name),
            "-frames:v", "1", "-pix_fmt", "rgb24", "-f", "rawvideo", "pipe:1",
        ])
        codes = np.frombuffer(decoded, dtype=np.uint8).reshape(96, 384, 3)[48, 64::128]
        if not np.array_equal(codes.argmax(axis=1), [0, 1, 2]):
            raise ValueError(f"Unexpected block order for {name}")
        rgb = codes.astype(np.float64) / 255
        linear = np.where(rgb <= .04045, rgb / 12.92, ((rgb + .055) / 1.055) ** 2.4)
        expected = linear @ np.asarray(matrices[Path(name).stem]).T
        for label, suffix in [("release", ""), ("rust", ".rust")]:
            frame = np.fromfile(root / f"{i}{suffix}.rgba16f", dtype="<f2").reshape(96, 384, 4)
            for j, value in enumerate(frame[48, 64::128, :3].astype(np.float64)):
                error = np.max(np.abs(value - expected[j]))
                rows.append([name, label, 64 + j * 128, *codes[j], *expected[j], *value, error])
    with (root / "icc-centres.csv").open("w", newline="", encoding="utf-8") as stream:
        writer = csv.writer(stream, lineterminator="\n")
        writer.writerow(["File", "Build", "X", "FfmpegR", "FfmpegG", "FfmpegB", "ExpectedR", "ExpectedG",
                         "ExpectedB", "ActualR", "ActualG", "ActualB", "MaxAbsChannelError"])
        writer.writerows(rows)
    if len(rows) != 24:
        raise ValueError("Missing ICC samples")
    for label in ["release", "rust"]:
        worst = max(row[-1] for row in rows if row[1] == label)
        print(f"HEIF ICC centres {label}: largest absolute scRGB channel error {worst:.6f}")
        # Allow small RGB code rounding differences between native decoders.
        if label == "rust" and worst > .03:
            raise ValueError("Check decoded RGB and gamut selection in icc-centres.csv")


if __name__ == "__main__":
    path = Path(sys.argv[1]).resolve()
    if sys.argv[2:] == ["--check"]:
        check_centres(path)
    else:
        generate(path)
