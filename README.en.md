<h1 align="center">
  <img src="docs/images/header.svg" width="100%" alt="HDR Image Viewer · Windows 11 x64">
</h1>

<p align="center">
  <strong>View, analyze and export HDR photos on Windows.</strong><br>
  Ultra HDR · HEIC · AVIF · JPEG XL · OpenEXR
</p>

<p align="center">
  <a href="https://apps.microsoft.com/detail/9p1nw91g1qmw"><img src="https://get.microsoft.com/images/en-us%20dark.svg" width="161" alt="Get it from Microsoft"></a>
  <a href="https://github.com/linyusenzz/HDRImageViewer/releases/latest"><img src="docs/images/portable.svg" width="161" alt="Download the portable ZIP for Windows x64"></a>
</p>

<p align="center">
  <a href="README.md">简体中文</a> &nbsp;·&nbsp;
  <a href="#installation">Installation</a> &nbsp;·&nbsp;
  <a href="#formats-and-export">Formats</a> &nbsp;·&nbsp;
  <a href="https://github.com/linyusenzz/HDRImageViewer/blob/codex/rust/CHANGELOG.md">Changelog</a>
</p>

![An OpenEXR panorama of the Shanghai skyline and its CIE xy plot with sRGB, Display P3 and BT.2020 boundaries](docs/images/hdr-image-viewer.webp)

<p align="center"><sub>2.0.2 · Shanghai Bund (OpenEXR) · SDR screenshot</sub></p>

## Where are the highlights?

The gamut plot above shows how the colors of the Shanghai skyline fall within the sRGB, Display P3 and BT.2020 boundaries. Switch to **Analysis** to see what happens to the lights in SDR and how bright they get in HDR.

| SDR / HDR comparison | Luminance heatmap |
| :--- | :--- |
| [![Split view with SDR on the left and adaptive HDR on the right](docs/images/split.webp)](docs/images/split.webp) | [![Eight-band luminance heatmap with a histogram and preview statistics](docs/images/heat.webp)](docs/images/heat.webp) |
| Drag the divider across a neon sign to compare the same detail in SDR and HDR. Double-click to recenter it. | Match the colors of the sky and the signs to the eight bands in the legend to find the brightest areas. |

With reference white set to 80 nits, this view averages **5.7 nits** and peaks at **1,029.7 nits**. The viewer calculates these values from the visible preview pixels. They vary with zoom and display settings and do not measure the panel itself.

Choose **Measure a source region** and drag over a detail to see its mean, peak and estimated P99 luminance. **Highlight zebras** marks highlights above a threshold you set for the preview. The gamut panel shows how many eligible pixels fall within sRGB, P3 and BT.2020. These ranges overlap.

To find the brightest spot anywhere in the photo, open **Analysis**, turn on **Analyze full-resolution image**, then choose **Find brightest pixel**. The panel shows the percentage of pixels at or above 203, 400, 1,000 and 2,000 nits. **Export analysis report** saves the statistics, histogram, waveform and chromaticity plot in a single HTML file you can read offline.

## Installation

Requires **Windows 11 24H2 or later (x64)**. For HDR output, turn on HDR in Windows on an HDR-capable display.

- **[Microsoft Store](https://apps.microsoft.com/detail/9p1nw91g1qmw)** handles installation and updates.
- **[Portable ZIP](https://github.com/linyusenzz/HDRImageViewer/releases/latest)** requires [Windows App Runtime 2.x](https://learn.microsoft.com/en-us/windows/apps/windows-app-sdk/downloads) for x64, version 2.6.4 or later. No .NET Desktop Runtime is required.

<details>
<summary><strong>Portable setup and upgrading from 1.x</strong></summary>

1. Under **Assets** on the [latest release](https://github.com/linyusenzz/HDRImageViewer/releases/latest), download the file ending in `-win-x64-portable.zip`.
2. Extract the entire ZIP into a new folder. Keep the `encoders` folder next to `HdrImageViewer.exe` and run the executable.

The ZIP is unsigned and does not register file associations. Version 2.x stores preferences in `%LOCALAPPDATA%\HDRImageViewer.Rust`. It leaves your 1.x preferences untouched and starts with fresh settings.

</details>

## Viewing photos

- **Browse a folder.** Drop in a photo, use <kbd>←</kbd> and <kbd>→</kbd> to browse, and press <kbd>B</kbd> to toggle the filmstrip. The filmstrip reuses recent thumbnails as you scroll. A temporary SDR preview may appear while a large image loads. Wait for the full image before judging brightness or color.
- **Check the same detail across photos.** Hold <kbd>Ctrl</kbd> and scroll to zoom around the pointer. Press <kbd>L</kbd> to keep the zoom and position as you browse with the arrow keys. Press it again to unlock.
- **Compare two photos.** Press <kbd>C</kbd> to pin the left photo. Browse or open another file to change the right photo. Zoom and pan either side to move both. Choose **EXIF** to compare camera settings. Save, export and delete apply to the right photo. Press <kbd>C</kbd> again to exit.
- **Inspect differences.** Drag the divider in **Wipe** or hold the backslash key to see A. **Probe** reads both previews at corresponding points. In **Difference**, blue means A is brighter, orange means B is brighter, and gray means equal luminance.
- **Organize photos.** Press 1–5 to rate a photo. Open **More options → Organize and filter** to mark favorites or rejects, sort by date taken, resolution, size or rating, or filter by HDR, SDR, gain maps and flags. Ratings and flags stay on this PC. Marking a reject leaves the file intact. Drop a folder or open it from this panel to resume browsing. Opening a specific file takes priority.
- **Clean view.** Press Ctrl+Enter and let the pointer rest to hide the controls. Press Esc to exit.
- **Inspect gain maps.** Press <kbd>G</kbd> to cycle display modes. For photos with a gain map, you can view the map itself or overlay SDR and HDR distributions on the gamut plot.
- **Play motion photos.** Press <kbd>Space</kbd> to start or stop a supported Live Photo or Motion Photo. Video playback requires the corresponding Windows media codecs.

<details>
<summary><strong>More keyboard shortcuts</strong></summary>

| Action | Shortcut |
| --- | --- |
| Open one or more files | <kbd>Ctrl</kbd> + <kbd>O</kbd> |
| Actual pixels / fit to window | <kbd>Ctrl</kbd> + <kbd>1</kbd> / <kbd>Ctrl</kbd> + <kbd>0</kbd> |
| Show or hide the sidebar | <kbd>I</kbd> |
| Open file details | <kbd>Alt</kbd> + <kbd>Enter</kbd> |
| Full screen / exit full screen | <kbd>F11</kbd> / <kbd>Esc</kbd> |
| Save as | <kbd>Ctrl</kbd> + <kbd>S</kbd> |

These are the default bindings. Open **Settings → Keyboard shortcuts** to customize shortcuts for comparison, browsing, analysis, cropping and other commands. Settings also lets you choose from 12 interface languages.

</details>

## Formats and export

Open JPEG (including Ultra HDR), HEIF / HEIC, AVIF, JPEG XL, PNG, TIFF, JPEG XR, OpenEXR and Radiance HDR. WebP requires a system decoder.

| Export goal | Formats |
| --- | --- |
| Share an SDR image | JPEG, PNG, 16-bit TIFF |
| One file for SDR and HDR | JPEG, HEIC or AVIF with a gain map |
| Single-layer HDR (PQ or HLG) | PNG, JPEG XL, AVIF, HEIC |
| Linear floating point | TIFF, OpenEXR, JPEG XR |

**Analyze a batch.** Under **Batch export and analysis → Luminance analysis**, add files or a folder. Scanning shows progress and skip reasons, supports cancellation and skips cloud-only files by default. Run the analysis to compare full-resolution mean, peak, estimated P99 and the share of pixels at or above 1,000 nits. Save the table as CSV or HTML.

**Crops and batches.** Choose **Save selection** to save the crop, or **Export full image** in the toolbar to export the entire photo. To convert a whole folder, open **More options → Batch export and analysis** and drag the folder in. Duplicate filenames get a number. If you cancel, you can retry unfinished items.

<details>
<summary><strong>Batch formats, gain maps and metadata</strong></summary>

- Single-layer HDR batches use PQ for JPEG XL, AVIF and HEIC. PNG supports both PQ and HLG.
- Gain-map export generates a new base image and gain map. Single images and crops support monochrome and RGB gain maps. Batches use monochrome.
- For supported dual-layer JPEGs, cropping can retain the original gain parameters while recompressing both layers. This option is unavailable for Apple-specific and inverse gain maps.
- Conversion discards the original gain map, EXIF and embedded video. Choose **Copy original** to keep the file intact. Copy any separate companion video too.

</details>

## Development and license

The **2.x release** uses Rust, Windows Reactor, WinUI 3 and Direct3D 11. Check out [`codex/rust`](https://github.com/linyusenzz/HDRImageViewer/tree/codex/rust) for the [`rust/` source directory](https://github.com/linyusenzz/HDRImageViewer/tree/codex/rust/rust). The default branch, `main`, still contains the C# 1.x viewer.

[Report an issue](https://github.com/linyusenzz/HDRImageViewer/issues) · [Build and test (中文)](https://github.com/linyusenzz/HDRImageViewer/blob/codex/rust/rust/README.md) · [Benchmarks (中文)](https://github.com/linyusenzz/HDRImageViewer/blob/codex/rust/PROGRESS.md) · [C# 1.x docs (中文)](https://github.com/linyusenzz/HDRImageViewer/blob/v1.0.49/README.md) · [GPLv3 or later](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)

[Shanghai Bund](https://polyhaven.com/a/shanghai_bund) by Greg Zaal, via Poly Haven ([CC0](https://polyhaven.com/license)). See the [CIE data credits and license](Rendering/Data/NOTICE.md) for the chromaticity plot.
