# Changelog

## 2.0.5.0 - 2026-12-26

- **Compare two photos.** Press **C** to pin the left photo and browse on the right. Pan and zoom both together, drag the wipe divider, compare EXIF data or inspect luminance differences. Save, export and delete apply to the right photo.
- **Organize a folder.** Press **1–5** to rate photos, mark favorites and rejects, then sort or filter by rating, flags, HDR, SDR or gain maps. Reopen a folder to resume browsing. Ratings and flags stay on this PC and leave the original files untouched.
- **Analyze the original image.** Measure the full-resolution image or a selected region, locate the brightest pixel and check highlight percentages. Use adjustable zebra stripes on the preview and export an offline HTML report with the histogram, waveform and chromaticity plot.
- **Compare luminance across a batch.** Open **Batch export and analysis → Luminance analysis** to compare mean, peak, estimated P99 and the share of pixels at or above 1,000 nits. Save results as CSV or HTML. Folder scans skip cloud-only files by default.
- **Browse and customize.** Press **L** to keep the same zoom and position across photos or **Ctrl+Enter** to hide controls when the pointer rests. Customize shortcuts in Settings. The filmstrip reuses recent thumbnails, and large images may show a temporary SDR preview while loading.

**Portable installation:** Extract `HdrImageViewer-2.0.5-win-x64-portable.zip` to a new folder and run `HdrImageViewer.exe`. Requires Windows 11 24H2 or later and Windows App Runtime 2.x (x64, 2.6.4 or later).

## 2.0.4.0 - 2026-12-25

- **F11** now uses Windows' native fullscreen mode so the taskbar no longer covers the image and the canvas fills the display without a one-pixel gap at the top.
- Press **Esc** or **F11** to return to the previous window layout with the title bar and toolbar restored.

**Portable installation:** Extract `HdrImageViewer-2.0.4-win-x64-portable.zip` to a new folder and run `HdrImageViewer.exe`. Requires Windows 11 24H2 or later and Windows App Runtime 2.x (x64, 2.6.4 or later).

## 2.0.3.0 - 2026-12-24

- Keep the crop selection on the same source pixels when resizing the window or changing display scale. **Save selection** saves the crop, while **Export full image** exports the entire photo.
- Press **I** to toggle the sidebar or **Alt+Enter** to open file details. In narrow windows, **Esc** dismisses the floating sidebar without changing the pinned layout in wider windows.
- Keep the end of long filenames and their extensions visible in the title bar. Improve keyboard navigation in the toolbar and scrolling through export options in small windows.
- When opening multiple files, skip unreadable items until a photo opens and report how many were skipped. If opening fails, the viewer shows the filename, error details and an option to open another image.
- Zoom back in steps when Fit or Fill places an image outside the manual zoom range, instead of jumping straight to the limit.

**Portable installation:** Extract `HdrImageViewer-2.0.3-win-x64-portable.zip` to a new folder and run `HdrImageViewer.exe`. Requires Windows 11 24H2 or later and Windows App Runtime 2.x (x64, 2.6.4 or later).

## 2.0.2.0 - 2026-12-21

- Start decoding the first photo while the window and GPU initialize. When browsing folders, the filmstrip now prefers embedded HEIF and JPEG XL previews and skips unnecessary gain-map decoding.
- Reduce work during zooming, dragging and window resizing. The viewer now reuses GPU resources for large-image previews, luminance analysis and color-gamut plots.
- Improve HDR export and clipboard responsiveness by reading pixels back from the GPU asynchronously. Batch exports now limit parallel jobs based on the codec and available memory, including a fix for concurrent AVIF gain-map exports.
- Use a dedicated rendering path for SDR motion photos while preserving FP16 output for supported HDR clips.
- Fix missed clicks on settings labels, improve title-bar dragging and update the appearance of the file information button.

**Portable installation:** Extract `HdrImageViewer-2.0.2-win-x64-portable.zip` to a new folder and run `HdrImageViewer.exe`. Requires Windows 11 24H2 or later and Windows App Runtime 2.x (x64, 2.6.4 or later).

## 2.0.1.0 - 2026-12-19

- Refined the Rust title bar layout so command spacing and the drag region remain consistent across window sizes.
- Improved title-bar dragging and settings navigation, including the active inspector command background and keyboard interaction.
- Fixed side-navigation auto-hide interaction so the arrows reveal and remain usable without stealing clicks from the image surface.

## 2.0.0.0 - 2026-12-19

- Rewrote the Windows x64 viewer in Rust with Windows Reactor, WinUI 3 and Direct3D 11. The portable app no longer requires the .NET Desktop Runtime.
- Upload native image buffers directly to the GPU for HEIC and AVIF. Reuse adjacent images and cache visible regions of large photos to reduce copying when browsing and zooming.
- Reconstruct Apple and ISO gain maps on the GPU. HDR photos open in Adaptive mode, with a default reference white of 203 nits for Adaptive and Alternate Image. Press G to compare display modes.
- Zoom around the pointer with Ctrl + wheel or right button + wheel. Inspect luminance, color gamut and metadata, and play supported HDR motion clips in FP16 scRGB on HDR displays.
- Export individual photos, crops or batches in SDR, single-layer HDR or gain-map formats. Cropping while preserving the original gain parameters is not supported for Apple-specific or inverse gain maps.
- Upgrade note: 2.x uses separate settings in `%LOCALAPPDATA%\HDRImageViewer.Rust`. It does not import 1.x preferences. The viewer retains 12 interface languages.

**Portable installation:** Windows 11 24H2 or later (x64) and Windows App Runtime 2.x (x64, 2.6.4 or later) are required. Extract the entire ZIP to a new folder and run `HdrImageViewer.exe`. Keep the `encoders` folder alongside it. The ZIP is unsigned and does not register file associations.

## 1.0.50.0 - 2026-12-15

- Side navigation arrows now fade out when idle and return on pointer movement or a press in the image area. They stay visible while pressed or keyboard-focused, and the transition respects the Windows animation setting.
- Hide the side arrows while cropping and stop invisible arrows from intercepting clicks on the image.

## 1.0.49.0 - 2026-11-24

- Added a luminance heatmap with a localized, eight-band nit legend. The overlay uses the same displayed luminance as the pixel probe, including for HDR, SDR and gain-map images.
- Kept the heatmap out of image exports and analysis snapshots. The overlay pauses in comparison mode, and the legend hides when the heatmap cannot be rendered.
- Added Direct3D 11 regression coverage for heatmap colors, probe agreement, zoom boundaries, comparison mode and unchanged analysis and export outputs.
- Includes the HDR rendering, gain-map reconstruction, preview and batch export improvements listed under 1.0.48.0.

## 1.0.48.0 - 2026-11-23

- Improved HDR rendering and analysis, including HLG transfer handling, ABL-aware headroom, chromaticity plots and luminance sampling.
- Improved gain-map reconstruction for alternate color spaces and inverse maps. Added Apple HEIF MakerNote headroom support and in-process decoding of raw and Brotli-compressed JPEG XL gain-map boxes, with a CLI fallback.
- Improved large-image previews and thumbnails with linear-light downsampling and a full-resolution upgrade when needed. Updated OpenEXR preview decoding, file probing and navigation caches.
- Preserved alternate-space JPEG gain-map metadata and ICC profiles when cropping. Added single-layer HDR JPEG XL, AVIF, HEIC and JPEG XR choices to batch export.
- Added regression checks for wide-gamut gain maps, HDR rendering and analysis, previews, exports and native decoder parity.
- Kept the bundled Ultra HDR patch in LF format so it applies from a fresh Windows checkout. The v1.0.47 tag did not produce a release.

## 1.0.46.0 - 2026-11-18

- Added built-in Radiance HDR (RGBE/XYZE) decoding. JPEG XL now prefers in-process libjxl for probing, decoding and gain-map reconstruction, with command-line fallback. Updated the OpenEXR bridge and moved AVIF ISO gain-map decoding in-process.
- Reworked SDR/HDR rendering and analysis, including wide-gamut and ICC handling, alpha compositing, and GPU-backed preview diagnostics. Updated thumbnail decoding, metadata caching and image preloading.
- Changed embedded Motion Photo playback to read a bounded range of the original file instead of extracting a temporary video. Opening files from another launch now routes them to the existing viewer window.
- Updated clipboard and file actions, HDR export, and batch queue handling, including folder drag-and-drop and retry controls. Added JPEG XR as a single-layer HDR export option.
- Updated strings across all 12 languages and expanded codec, color, GPU rendering, localization and thumbnail regression coverage.

## 1.0.45.0 - 2026-11-18

- Fixed HDR JPEGs with an embedded large preview before the gain map. The probe now scans appended JPEG images for Adobe, ISO or Apple gain-map metadata instead of assuming the first auxiliary is the gain map, and keeps the base image bounded by its own end marker.
- Preserved two-image layouts with reconstruction metadata on the primary, avoided guessing between multiple unmarked auxiliaries, and prevented truncated JPEGs from consuming the next image. Version-only Adobe XMP no longer hides complete ISO metadata.
- Invalidated older metadata caches and added regression coverage for previews, metadata selection, Apple auxiliaries, legacy layouts and truncated containers.

## 1.0.44.0 - 2026-11-08

- Remembered the manually selected HDR display mode (SDR, Adaptive, Alternate Image or Gain Map) across image changes and application restarts. First launch and older settings default to Adaptive, and invalid saved mode values are normalized safely.
- Kept document-specific fallbacks separate from the saved preference: ordinary SDR images temporarily use SDR, while HDR images without a renderable gain map fall back from Gain Map to Adaptive. Opening a compatible image restores the preferred mode, and initialization or automatic fallbacks do not overwrite it.
- Updated display-mode documentation and added regression coverage for first launch, old or invalid settings, save/reload/copy round trips, unsupported-image fallbacks and explicit selection after a fallback.

## 1.0.43.0 - 2026-11-05

- Added native ScrollViewer pinch zoom and panning for precision touchpads and touchscreens. The renderer and zoom percentage track native scaling during gestures, then commit the scale into the image layout while preserving the visible position and removing scaled letterbox margins.
- Cleared stale wheel anchors when native manipulation starts, retained mouse dragging, and made Ctrl+mouse-wheel consistently zoom. Wheel commands are handled before the scroller's default behavior, and native zoom follows the touchpad gesture setting.
- Routed ordinary SDR images through the shared color-managed renderer so RGB histograms, luminance statistics, gamut plots and pixel sampling are available for both SDR and HDR previews. Direct2D captures analysis pixels from its current rendering path without switching color conversion pipelines; Gain Map comparison still requires a decodable gain map.
- Kept successfully presented black frames on the renderer instead of treating them as failed previews. Updated viewer documentation and added regression coverage for native zoom position preservation, letterbox removal, edge clamping and invalid scale values.

## 1.0.42.0 - 2026-10-31

- Fixed folder image navigation to sort numbers naturally in filenames, so images such as `2.jpg` appear before `10.jpg`. Sorting remains case-insensitive and follows the current culture, with a deterministic tie-break for equivalent names such as `1.jpg` and `01.jpg`.
- Added regression coverage for mixed-case and Chinese filenames, multiple numeric segments, leading zeros, very long numbers, cached current-image positions, and inserting newly created or missing current images into the correct natural order.

## 1.0.41.0 - 2026-10-25

- Added a default-on cloud placeholder protection setting. Background adjacent-image preloads, direct filmstrip decodes and companion-video probes skip files marked offline or recall-on-access; online-only filmstrip items use shell previews instead. Explicit opening and playback still read files on demand.
- Added cloud-state indicators to filmstrip items and refreshes for the bounded visible thumbnail window, invalidating cached previews and failures when file availability changes.
- Deferred Live Photo sidecar metadata probing until the video is locally available or playback is requested. Refreshed metadata updates the viewer and both memory and directory caches, with cancellation and stale-result checks.
- Added embedded Motion Photo video detection for AVIF and HEIC files with a final top-level `mpvd` box. The parser seeks past image payloads, validates container and video boundaries, and preserves the exact embedded video range for playback extraction.
- Invalidated older directory metadata caches so previously indexed AVIF/HEIC motion photos are detected again. Added regression coverage for malformed containers, large seekable files and cancellation, plus an opt-in real-file playback regression runner.
- Localized the new setting and indicators across all 12 supported languages, updated documentation, and added regression coverage for cloud attributes, thumbnail state transitions and deferred companion metadata.

## 1.0.40.0 - 2026-10-24

- Added compositor-driven fade/slide entrances for persistent navigation pages, the filmstrip, crop tools, inspector, analysis, gamut and comparison panels. First and repeat visits use the same entrance without stacking Frame navigation transitions.
- Entrance animations follow the Windows animation setting and clear in-flight opacity/translation when it changes. Departing pages do not retain implicit child hide animations that could overlap incoming content, and animation subscriptions are released when the window closes.
- Refined side navigation button sizing and borders, unified filmstrip icons across the viewer and settings, and added reposition transitions for inspector content.

## 1.0.39.0 - 2026-10-23

- Consolidated viewer commands into the native title bar with filename display, responsive command overflow and theme-aware caption buttons. Refined the viewer status, filmstrip controls, inspector and crop panel, with Escape handling for crop and immersive viewing modes.
- Added source-pixel-based zoom percentages, presets and a slider with 1%-800% interaction limits. Corrected actual-size scaling for small images, orientation and display scaling, with additional viewport regression tests.
- Kept crop frames within image bounds for small images and window resizing. Reorganized settings into responsive Windows-style cards with localized descriptions and accessibility names across all 12 languages.
- Updated Windows App SDK to 2.5.1 and Windows build tooling, added Community Toolkit settings controls and WinUI build analysis, and synchronized third-party notices. The portable build now requires Windows App Runtime 2.5 and the x64 .NET 10 Desktop Runtime.

## 1.0.38.0 - 2026-10-13

- Added physical/non-physical chromaticity classification against the spectral locus, with optional cross markers and separate counts for off-plot, dark-filtered and invalid samples. Signed coordinates are retained for diagnostics without clipping the captured image; boundary classification uses a half-bin tolerance.
- Added optional 0.01, 0.1 and 1 nit dark-pixel filters for chromaticity distributions. Filtering leaves the image, luminance histograms and sampled values unchanged, and applies consistently to the SDR/HDR Gain Map comparison.
- Localized the new controls and diagnostic explanations across all 12 supported languages. Added regression coverage for spectral boundaries, wide-gamut primaries, non-physical HDR samples, off-plot accounting, filter thresholds and comparison consistency.

## 1.0.37.0 - 2026-10-07

- Added Gain Map chromaticity comparison between the SDR base and reconstructed alternate image, with independently switchable layers and a neutral overlap color. Comparison captures share a preview version and retain density bins rather than extra pixel buffers.
- Improved chromaticity plot sizing, axis labels, gamut boundary labels and density contrast, with colors that follow the selected light or dark theme. Comparison mode hides the single-preview pixel marker to avoid mixing different analysis sources.
- Localized the new comparison controls and explanations across all 12 supported languages, and added regression coverage for RGB versus uniform gain, wide-gamut samples, overlap colors, layer toggles and mismatched previews.

## 1.0.36.0 - 2026-10-06

- Rebuilt 1.0.36.0 with the Store package/application display name restored to `HdrImageViewer`; translated UI and all 12 language resources are retained. This avoids submitting unreserved localized product names.
- Added WinUI localization for Simplified Chinese and 11 additional languages: English, Russian, German, French, Spanish, Italian, Brazilian Portuguese, Japanese, Korean, Polish and Ukrainian. Viewer, settings and export UI now use localized resources; saved language preferences take effect after restart.
- Added resource-key and format-placeholder consistency checks, Windows PRI loading checks and separate-process language regression coverage. Localization source scans exclude tooling worktrees and generated/dependency directories.
- Updated libultrahdr to pinned source snapshot `66821e0a261aa3a06c0e7c889f52eced52850be1` after v2.0.2; this is not a new stable upstream release, and the CLI still reports v2.0.2. Removed local patches now fixed upstream and added clean-PATH JPEG/HEIC/AVIF Gain Map smoke checks at odd dimensions (33x17).

## 1.0.35.0 - 2026-10-04

- Folder stepping now skips files that fail to open instead of repeatedly retrying the same unsupported or corrupt image. Filmstrip previews prefer direct decoding over decorated shell thumbnails and correct provisional aspect ratios when final pixels arrive.
- Unified viewer motion: panels enter with cubic deceleration and leave along the same path with cubic acceleration; interrupted motion resumes at its current position. Zoom follows rendering frames and elapsed time, including fit/fill/1:1 actions, and keeps swap-chain dimensions stable during gestures. Custom motion follows the system animation setting.
- Kept the toolbar visible while hovered or keyboard-focused, stabilized filmstrip proportions before refined thumbnails arrive, and prepared decoded images before replacing the visible document. Image handoff no longer explicitly redraws the old image using the next image's layout.

## 1.0.34.0 - 2026-10-04

- Fixed HDR filmstrip appearance: gain-map images now preview their authored SDR base instead of reconstructing maximum HDR gain and applying another fixed ACES curve. Single-layer HDR thumbnails use the viewer's SDR white reference and compress highlights with a shared RGB scale, preserving midtones and color ratios.
- Fixed SDR JPEG XL thumbnails and transparent thumbnail pixels, including HDR JPEG XL. Linear floating-point JPEG XL now retains extended-range pixels through a float decode path instead of being decoded as SDR. Added real-file pixel comparisons against an independently decoded SDR base and equivalent PQ/HLG/linear samples.
- Kept the filmstrip and toolbar on one row, with thumbnails sized to the available column. Hidden filmstrips stop decoding and release their images; refreshing a folder keeps provisional previews, and failed items are not decoded repeatedly while they remain in the retained window.
- Corrected EXIF orientation handling for HDR/SDR exports and Gain Map crops. Linear TIFF/EXR exports avoid unused PQ statistics and preserve existing destinations on cancellation.
- Moved preview analysis onto cancellable background work with stale-result protection, and cached tone-map analysis separately by view mode.
- Hardened Live Photo preparation and image navigation against stale asynchronous results; canceled video extraction no longer leaves a partial cached file.

## 1.0.33.0 - 2026-10-02

- Added HEIC / AVIF ISO Gain Map export for single images, crops, and batch queues, with monochrome/RGB maps and verified HDR readback.
- Fixed odd-dimension ISO Gain Map decoding and sRGB transfer tagging; automatic SDR bases are now correctly labeled Display P3.
- Fixed the ImageMagick EXR fallback applying an extra gamma conversion to scene-linear samples.
- Updated the pinned x64 codec stack to libultrahdr 2.0.2, libjxl 0.12.0, libavif 1.4.2, libheif 1.23.5, libde265 1.1.3 and OpenEXR 3.5.1, with updated supporting libraries and x265 4.3 multilib. Ultra HDR retains JPEG output with both XMP and ISO metadata.
- Added checksum-verified codec restoration/build scripts, runtime dependency manifests and rollback backups. CI and release builds use the same codec lock. Native runtime copies no longer keep older executables simply because their file timestamps are newer.
- Shared the assembly's native resolver between EXR and JPEG XL, supporting both MSVC and MinGW JPEG XL DLL names. Added application-level PQ/HLG export/decode and monochrome/RGB Ultra HDR round-trip checks.

## 1.0.32.0 - 2026-09-23

- Added a dedicated CIE 1931 xy chromaticity inspector with preview color density, optional sRGB / Display P3 / BT.2020 outlines, D65 reference and a pointer-linked sample marker. Extended scRGB components are preserved during coordinate conversion; black/invalid samples are omitted and stale sample markers are cleared. Includes attributed CIE observer data and coordinate regression tests.
- Added a separate Analysis inspector with overlapping RGB histogram curves, an SDR-white boundary and HDR exposure-stop grid, preview luminance statistics and pixel sampling. Histogram channels share a square-root count axis; opening Analysis refreshes missing or stale data. Readings describe the display-mapped scRGB preview, not source-file or measured panel luminance.
- Added draggable HDR/SDR comparison. Both comparison sides share the image viewport; analysis captures the HDR preview before comparison overlays. Inspector content reserves a gutter so overlay scrollbars do not cover charts or controls.
- Added a serial batch export window with format/folder settings, per-file status, cancellation and retry for unfinished items. Failed files do not stop later items; generated output names preserve existing files. Closing the window cancels the in-memory queue.
- Preserved existing destination files when export fails or is canceled: SDR crops, HDR exports and original-file copies now stage output beside the destination and replace it only after success. Ultra HDR re-probing happens before committing output, and save pickers no longer pre-delete destinations or create empty placeholders.
- Added export cancellation and a ten-minute timeout for native CLI operations, with child-process cleanup. Gain-map crop export reads JPEG segments directly instead of duplicating the entire container in memory.
- Native EXR/JXL integration tests now explicitly report missing prerequisites as skipped; set `HDRVIEWER_REQUIRE_NATIVE_TESTS=1` to require them and fail on missing dependencies. Added regression coverage for destination preservation, staging cleanup, cancellation and native-process timeouts.

## 1.0.31.0 - 2026-09-09

- Fixed crop export to calculate SDR preview bounds from the source image's oriented pixel dimensions instead of a potentially stale HDR renderer texture. Crop bounds are now centrally clamped for landscape and portrait images, and failed or duplicate crop saves now report a clear dialog without starting overlapping exports.
- Stabilized the shared-operation cancellation regression test used by the release build so it waits for the operation to register its cancellation callback before canceling its final waiter.

## 1.0.30.0 - 2026-09-02

- Sized the HDR swap chain to the visible preview viewport instead of the zoomed logical image, and pan/zoom now update shader `ImageLayout` without `ResizeBuffers`.
- Restored follow-the-finger zoom: wheel, pinch, and zoom buttons scale the current HDR frame around the pointer, then re-render the sharp crop after the gesture settles.
- When the image is smaller than the window, the HDR surface is centered at image size so the canvas keeps the page background instead of turning black.
- Zoom no longer scales the SwapChainPanel with a XAML transform; covering zooms update ImageLayout from the intended scroll offset so the frame does not clip to black or flash on commit.
- Dragging a zoomed image now redraws ImageLayout on each pointer move so the HDR frame follows the cursor instead of waiting for a coalesced scroll event.
- A click after zooming no longer treats a stale zero scroll offset as a pan, which previously jumped the crop and looked like a sudden extra zoom.
- The HDR surface now matches the visible image intersection, so zooming until only one axis overflows keeps the page canvas instead of painting black letterbox bars.
- Cached DXGI/EDID display capability per monitor so zoom and slider updates do not re-enumerate adapters.
- Wired `FolderImageIndexCache` into folder navigation and removed the leftover per-image forced Gen-2 GC.
- Shared adjacent-image preloads now cancel through `SharedAsyncOperation` instead of the first caller's token.

## 1.0.29.0 - 2026-07-21

- Added a Windows-style image context menu with Save As, Copy, Copy as Path, File Info, and recycle-bin Delete actions, including the matching keyboard shortcuts. Copy publishes both bitmap and storage-item clipboard formats for direct pasting into PowerPoint, File Info toggles the existing inspector without replaying its show animation, and deletion safely selects an adjacent image or clears the viewer when no images remain.

## 1.0.28.0 - 2026-07-16

- **Made 1:1 zoom use the original image resolution**: selecting Actual Size now upgrades the current D3D image or Ultra HDR primary image from the capped preview decode to a full-resolution texture before calculating zoom, while normal viewing and adjacent preloading retain their bounded decode sizes. The renderer also tracks decode detail so returning to an image or resizing the window cannot silently reuse an undersized texture.

## 1.0.27.0 - 2026-07-14

- **Fixed HDR JPEG XL metadata detection across libjxl versions**: `JxlProbe` now accepts both the bundled legacy single-line `jxlinfo` output and newer multiline transfer/primaries fields, reads intensity/minimum luminance keys with either spaces or underscores, and invalidates stale metadata cache entries so previously misclassified PQ/HLG files are reprobed.
- **Fixed the current filename overlapping visible filmstrip thumbnails**: responsive toolbar layout now keeps the filename hidden whenever the filmstrip is shown instead of restoring it solely based on window width.

## 1.0.26.0 - 2026-07-10

- Restricted the application, native bridge, CI, publish profiles, and packaging scripts to the maintained x64 platform.
- Upgraded to Microsoft Windows App SDK 2.2.0, Microsoft.Windows.SDK.BuildTools.WinApp 0.4.0, and Microsoft.Windows.SDK.BuildTools 10.0.28000.2270.
- Replaced whole-video companion-media probing with bounded streaming ISO BMFF box reads, including trailing `moov` metadata in large files.
- Fixed stale rapid-navigation state updates and decoded-preload cache downgrade races, and added focused regression tests.
- Made OpenEXR preview buffers exception-safe, restricted native tool discovery to trusted application/MSYS2/PATH locations, bounded resident directory metadata, and made JSON persistence atomic.
- Restored automatic high-contrast adjustment and added narrow-window viewer/settings behavior.
- Excluded development caches, source trees, test images, and Store-submission artwork from default PRI/publish globs while keeping the explicit x64 runtime codec payload.
- Fixed unpackaged portable startup by using the Windows App Runtime bootstrap package graph and publishing the app-owned XBF, PRI, and asset files instead of an invalid local reg-free runtime manifest.

## 1.0.25.0 - 2026-07-10

Large-file safety, rapid navigation cancellation, and EXR decode hardening.

- **Bounded large-container metadata probes**: JPEG gain-map probing and HEIF/AVIF probing now stop before whole-file allocations on containers larger than 64 MB, report the limited probe in the inspector, and continue with the base-image preview path instead of front-loading a huge metadata scan.
- **Made rapid image switching cancel stale loads**: opening a new image now cancels the previous load/render path, threads that cancellation through HDR mode setup, fallback image loading, renderer load, and resize, and suppresses stale status updates from an older image.
- **Serialized renderer load and resize operations**: D3D11 document loading and size-change rendering now share a gate so swap-chain/resource updates cannot interleave while an awaited decode or present operation is in progress.
- **Hardened OpenEXR decode/export sizing**: the managed EXR decoder and native bridge now validate data-window dimensions, preview block sizes, output dimensions, and decoded pixel counts before allocating RGBA16F buffers, with a 128-megapixel safety limit.
- **Extended regression coverage**: tests now cover large JPEG and HEIF/AVIF probe-limited paths so future changes do not reintroduce unbounded metadata allocations.
- **Kept HDR rendering math unchanged**: the rendering change is scheduling/serialization only; shader code, gain-map reconstruction formulas, tone mapping, swap-chain format selection, and HDR color conversion math are unchanged.

## 1.0.24.0 - 2026-07-07

Folder browsing responsiveness, preload reliability, and lower decode memory peaks.

- **Made filmstrip thumbnails show useful previews sooner**: folder navigation now fills missing filmstrip cells with the fast Windows shell/URI thumbnail path first, then replaces cached entries with HDR tone-mapped thumbnails when gain-map or HDR decoding is available.
- **Hardened thumbnail and adjacent-image preload cancellation**: background thumbnail/preload loops now own and dispose their cancellation sources safely after completion, avoiding races where rapid navigation could cancel/dispose a token source still used by an in-flight task.
- **Reduced hot-path preload overhead**: adjacent-image preloading now uses a case-insensitive set for hot preload membership checks instead of repeatedly scanning the hot list during the wider preload pass.
- **Lowered encoded-data memory spikes in fallback decode paths**: AVIF/HEIF WinRT fallback decoding now streams from the file path, Ultra HDR gain-map segment decode reads each embedded segment separately, and JPEG XL gain-map extraction scans boxes from a stream instead of loading the full container into one byte array.
- **Made metadata-cache flushes safer under concurrent updates**: cache writes now serialize a locked snapshot, avoiding dictionary mutation while JSON serialization is walking the cache.
- **Kept the rendering pipeline untouched**: no `Rendering/` code, shader code, swap-chain setup, gain-map reconstruction math, tone mapping, or HDR color conversion logic changed in this release.

## 1.0.23.0 - 2026-07-03

Folder-browsing performance follow-ups and in-process JPEG XL HDR decoding.

- **HDR JPEG XL now decodes in-process through the bundled libjxl (jxl.dll) instead of spawning djxl.exe**: a new P/Invoke binding (`JxlNativeDecoder`) drives the JxlDecoder C API (BASIC_INFO/FULL_IMAGE events, interleaved RGBA uint16 little-endian output, default orientation handling) for PQ/HLG full-quality views, removing the process spawn and temp-PPM16 round trip; the decoded pixels are verified byte-identical to the previous djxl PPM16 path on the PQ and HLG test fixtures by a new parity test. Thumbnail-sized requests keep djxl's fast DC-only `--downsampling` decode, and any in-process failure (missing jxl.dll, alpha-carrying or grayscale images, decode errors) falls back to the unchanged djxl path with the reason recorded in the decoder name, mirroring the libheif/HEIF fallback structure.
- **Fixed filmstrip thumbnails never loading past the initial window**: thumbnail loads were only queued when the filmstrip list was rebuilt, so navigating beyond the cache radius (36) left new entries as blank placeholders forever; loads are now queued around the current image on every navigation, with already-loaded items skipped.
- **SDR filmstrip thumbnails now come from the Windows shell thumbnail cache**: `StorageFile.GetThumbnailAsync` replaces decoding the full original through `BitmapImage.DecodePixelWidth`, so repeat folder visits skip decoding originals entirely; the tone-mapped pipeline for gain-map/HDR files is unchanged and the old path remains as fallback.
- **Moved the directory metadata cache to `%LocalAppData%\HdrImageViewer\metadata-cache\`**: the hidden `.hdrimageviewer.meta.json` is no longer written into browsed folders (which polluted photo directories and silently never persisted on read-only/network shares); one JSON per directory keyed by a SHA-256 path hash, with legacy in-folder files still read as fallback. Old files can be deleted by hand.
- **Made the post-navigation memory trim non-blocking**: the debounced trim used an aggressive blocking LOH-compacting collection that paused every thread including the UI, felt as a hitch after navigation settled; it is now a forced background gen-2 collection with `CompactOnce` left set for the next natural full GC.
- **Removed the per-navigation session-state copy**: `ViewerSessionState.SaveImage` stored a whitespace-filtered, deduplicated copy of the whole folder list on every navigation; it now stores the list reference (callers never mutate lists in place after saving) and deduplication happens on the rare restore path alongside the existing stale-path filtering.
- **Kept rendered pixels untouched**: no renderer, shader, gain-map reconstruction, tone-mapping, or HDR color-math code changed; the JPEG XL decoder swap above produces byte-identical pixel data and identical transfer/primaries tagging to the path it replaces.

## 1.0.22.0 - 2026-07-02

Large-folder opening responsiveness.

- **Fixed the UI freeze when opening an image in a folder with a very large number of images**: the filmstrip now rebuilds its bound collection with a single Reset notification (`RangeObservableCollection.ReplaceAll`) instead of one CollectionChanged per sibling image, the current-item highlight toggles only the two affected filmstrip entries instead of walking the whole collection, thumbnail load ordering walks outward from the focused image instead of distance-sorting every entry, and stepping through a folder reuses the sibling list for a 2.5 s window instead of re-enumerating and re-sorting the entire directory on every navigation.

## 1.0.21.0 - 2026-06-22

Detail-panel terminology and Fluent motion polish.

- **Renamed the inspector heading from `信息` to `详情`**: the visible heading and accessibility name now consistently describe the right-side panel as image details.
- **Added a Fluent-style detail-panel transition**: showing and hiding the panel uses a short 180 ms fade and horizontal slide with cubic easing, respects the Windows animation setting, and supports rapid state reversals.
- **Protected HDR presentation during the transition**: the 352-pixel layout column collapses only after the exit animation completes, avoiding continuous swap-chain resizing while the panel moves.
- **Kept image processing untouched**: no renderer, shader, decoder, gain-map reconstruction, tone-mapping, or HDR color-math code changed in this release.

## 1.0.20.0 - 2026-06-22

Viewer detail-panel controls, current Windows App SDK picker APIs, and release metadata cleanup.

- **Added an in-view detail-panel toggle**: the top-right information button now hides or restores the 352-pixel inspector panel, expands the image canvas immediately, persists through the existing app setting, stays synchronized with Settings and the `I` keyboard shortcut, and is hidden during immersive fullscreen.
- **Migrated file pickers to Windows App SDK 2.0**: open and save flows now use `Microsoft.Windows.Storage.Pickers` with the main window's `WindowId`, while preserving the existing `StorageFile`, WIC export, HDR encoder, and output cleanup paths.
- **Aligned package declarations with the actual runtime baseline**: the unused `systemAIModels` capability was removed and the MSIX minimum Windows version now matches the project's Windows 11 24H2 / build 26100 target.
- **Synchronized current documentation**: build/package examples now use 1.0.20.0, JPEG XL preview documentation reflects the direct PPM16 path, and Live Photo / Motion Photo documentation reflects the implemented companion-media feature rather than calling it planned work.
- **Kept HDR rendering untouched**: no renderer, shader, decoder, gain-map reconstruction, tone-mapping, or HDR color-math code changed in this release.

## 1.0.19.0 - 2026-06-10

Folder-navigation and image-open performance work, plus engineering hardening.

- **Made adjacent-image preloading actually serve the renderer**: the preload decode target now uses the renderer's own size formula (and full size for JPEG XR), fixing a mismatch where hot preloads were decoded too small to pass the cache's size check and were silently re-decoded on every navigation.
- **Smoothed rapid folder navigation**: the post-load blocking gen-2/LOH garbage collection is now debounced until navigation settles, viewer session state no longer stats every sibling image on each step, and concurrent loads/preloads of the same image share one in-flight decode with least-recently-used cache eviction.
- **Cut frame-analysis readback cost**: render diagnostics now copy only the sampled back-buffer rows instead of the entire FP16 surface (~66 MB at 4K) on every present.
- **Reduced JPEG open I/O**: the open path now reads the JPEG container once and shares the bytes between the gain-map probe, Motion Photo XMP scan, and EXIF reader; cached folder metadata also reuses the stored Motion Photo result instead of re-scanning JPEG XMP on every cache hit.
- **Fixed portable build version stamping**: `eng\publish-portable.ps1` now passes the release version to `dotnet publish`, so the published exe's assembly version matches the zip and tag.
- **Hardened the codebase**: builds now run with `TreatWarningsAsErrors` and latest-recommended analyzers, unit tests grew from 24 to 52 (HDR color math, ISO gain-map metadata parsing, viewer session state), a CI workflow builds and tests every push/PR, and HomePage's companion-media and folder-navigation code moved into separate partial files.

## 1.0.18.0 - 2026-06-09

- **Restored JPEG XR open/render robustness**: JPEG XR / WDP / HDP still prefer the Windows WIC FP16/scRGB path, but now fall back to WinRT RGBA16 and RGBA8 preview paths when that conversion fails, with the fallback reason surfaced in render diagnostics. Main-view JPEG XR rendering now keeps full-resolution decode again, avoiding the preview downscale path that can corrupt 128-bit float/scRGB JXR HDR samples such as `sunrise-hdr.jxr`.
- **Enabled ISO 21496-1 JPEG gain-map rendering**: JPEG APP2 ISO gain-map metadata is now parsed from the appended gain-map image and routed through the existing D3D11 reconstruction path, so ISO-only MPF-style gain-map JPEGs such as Huawei Pura samples are no longer classified as metadata-only. The directory metadata cache version was bumped so stale JPEG gain-map probe results are re-read.

## 1.0.17.0 - 2026-06-09

Live Photo / Motion Photo companion-media support, Photos-style motion UI, and HDR video diagnostics.

- **Added Live Photo / Motion Photo companion-media detection**: still images now remain on the existing HDR still-image path while `LivePhotoProbe` detects same-basename `.mov` / `.mp4` / `.m4v` sidecars and Android/Google Motion Photo JPEG XMP entries with embedded ISO BMFF video offsets.
- **Kept motion assets out of the filmstrip**: paired videos and extracted embedded clips are modelled as companion media on `HdrImageDocument`, so folder navigation continues to show the still image once instead of treating motion segments as separate images.
- **Added a Photos-style motion overlay**: images with companion media show a compact top-left `动态` affordance with a Live Photo-like motion glyph and mute toggle, matching the Windows Photos interaction shape more closely than a generic video button.
- **Added native overlay playback**: clicking the motion affordance plays the sidecar video or extracted embedded MP4 through a WinUI `MediaPlayerElement` overlay above the still HDR frame, then returns to the static renderer when playback ends.
- **Added companion video HDR diagnostics**: the viewer now probes MP4/MOV `hvcC` and `colr` boxes for HEVC profile, bit depth, BT.2020/PQ/HLG CICP metadata, range, and frame size, then reports the result in the diagnostic panel separately from WinUI playback state.
- **Documented the follow-up renderer path**: architecture and codec docs now describe the current native overlay implementation and the later option to feed decoded motion-video frames into the D3D11 HDR renderer for tighter visual matching with still images.

## 1.0.16.0 - 2026-06-08

Single-layer HDR preview performance, first-open gain-map reliability, and viewer chrome refinements.

- **Accelerated single-layer HDR previews**: viewer preview decoding now respects a window-sized decode cap while export paths continue to decode at full resolution. HDR PNG/TIFF/JXL/EXR previews avoid full-size decode work when the display surface does not need it.
- **Made AVIF HDR decode prefer in-process libheif**: single-layer AVIF HDR now tries LibHeifSharp before the slower `avifdec -> temporary PNG -> WinRT` fallback path, cutting the tested AVIF preview from multi-second decode time to sub-second loading.
- **Removed the slow JXL temporary PNG preview path**: HDR JPEG XL preview now decodes through `djxl` to 16-bit PPM and reads the raw pixels directly, avoiding PNG compression plus WinRT re-decode overhead. JXL preview status reports `djxl`, downsampling, and PPM read timings.
- **Added native OpenEXR preview decoding**: `HdrImageViewer.Native` now exposes a preview decode entry point that reads reduced scanline blocks, with a tiled/mipmap fast path when available. EXR export and full-resolution decode paths remain unchanged.
- **Added detailed renderer/decode timing diagnostics**: render status now separates probe, resize, renderer load, decode, upload, draw/present, post-load resize, and backend-specific decode stages so slow formats can be traced to their actual bottleneck.
- **Fixed first-open gain-map rendering race**: HDR mode setup is now awaited during image load instead of running fire-and-forget, preventing the first dropped gain-map image from missing HDR rendering until navigating away and back.
- **Improved SDR fallback and viewer layout handling**: SDR/ICC images that use the XAML fallback skip unnecessary D3D decode work, keep their own fallback aspect ratio, and preserve the app's existing color-managed fallback behavior.
- **Refined viewer chrome layout**: inspector visibility, filmstrip sizing, and immersive/fullscreen chrome layout now use shared sizing constants and respond more consistently to window size changes.

## 1.0.15.0 - 2026-06-06

- **Added renderable ISO gain-map support for AVIF / HEIC / JXL samples**: AVIF ISO gain maps now use bundled `avifgainmaputil` to extract the gain-map image and metadata; HEIC `tmap` item graphs now locate the derived base+gain-map relationship and decode the grid gain-map item through LibHeifSharp; JPEG XL `jhgm` boxes now extract ISO metadata plus the embedded gain-map codestream and decode it through `djxl`.
- **Unified gain-map render input dispatch**: viewer rendering, adjacent preload, thumbnails, and HDR export source creation now all go through one gain-map decoder dispatcher so JPEG Ultra HDR, HEIF/AVIF tmap, HEIF auxiliary gain maps, and JXL jhgm files share the same GPU reconstruction path.
- **Bundled AVIF gain-map tooling without mixing DLL sets**: `avifgainmaputil.exe` and its MSYS2 runtime dependencies live under `external\encoders\x64\avifgainmaputil`; project copying and `NativeToolLocator` now support tool-specific subdirectories, and `eng\verify-codecs.ps1` checks that set.
- **Corrected format classification**: HEIF/AVIF ISO tmap and JPEG XL jhgm files are classified as `HdrImageKind.GainMap` instead of SDR metadata-only candidates, so HDR display controls and gain-map view modes remain enabled.
- **Fixed Adaptive gain-map weight for standard ISO/Adobe metadata**: standard gain maps now use `HdrCapacityMin/Max` and the current display headroom to compute reconstruction weight, instead of always rendering the full alternate image. This keeps AVIF/HEIC/JXL gain-map variants with different authored alternate headroom much closer in the default Adaptive view.
- **Fixed gain-map base transfer handling**: gain-map reconstruction now decodes the SDR base with the container-marked transfer curve, so BT.709 AVIF/HEIF bases are no longer treated as sRGB while JXL/sRGB bases keep the sRGB path. The same correction is used for preview rendering, thumbnail generation, tone-map analysis, and HDR export.
- **Improved ICC color-gamut detection for HEIF/AVIF gain maps**: ICC profiles are now parsed from structured `cicp` and `rXYZ/gXYZ/bXYZ` tags before falling back to text matching, so `prof` HEIC/AVIF primaries such as Display P3 or BT.2020 are no longer missed when the profile name is sparse.

## 1.0.14.0 - 2026-06-05

Local x64 package/dependency refresh, HEIC decode/runtime hardening, and single-layer HLG reference-white fixes.

- **Bumped the project/MSIX version to 1.0.14.0**: `HdrImageViewer.csproj` and `Package.appxmanifest` now agree on `1.0.14.0`; the current local package output is `AppPackages\HdrImageViewer_1.0.14.0_x64_Test`.
- **Bundled the current x64 native tool set from the project folder**: `external\encoders\x64` now contains the checked local runtime codec/tool staging set for JXL, AVIF, HEIF/HEIC, Ultra HDR JPEG export, LibHeifSharp native loading, and OpenEXR-related app output copying. `external\_deps` keeps the synced source/build cache inside the project folder without becoming a package input.
- **Centralized native tool discovery**: `NativeToolLocator` now owns command-line tool lookup for bundled `encoders\<arch>`, project-local `external\encoders\<arch>`, MSYS2 UCRT64, and PATH fallback. Service code no longer probes ad hoc `external\libjxl`, `external\libavif`, `external\libheif`, or `external\libultrahdr` build folders at runtime.
- **Added dependency verification and MSIX packaging tooling**: `eng\verify-codecs.ps1` checks the x64 bundled encoder set and `HdrImageViewer.Native` OpenEXR bridge, `-RepairUltraHdr` copies a locally built `ultrahdr_app.exe` from `external\_deps\libultrahdr\build\Release` into `external\encoders\x64` when needed, and `eng\publish-msix.ps1` builds the signed sideload MSIX without requiring local certificates in git.
- **Clarified external-tool compliance wording**: docs now separate IPC calls to user-installed CLI tools from actual third-party binary redistribution, and treat HEVC patent/commercial risk separately from open-source license obligations.
- **Replaced the broken Release `libde265.dll` runtime**: verified that the app-local `heif.dll` matched the known-good vcpkg build and isolated the green/magenta HEIC corruption to the Release `libde265.dll`. Rebuilt and replaced the app-local/vcpkg `libde265.dll` without adding FFmpeg to the viewer path.
- **Hardened in-process HEIF loading and fallback decode**: the LibHeifSharp resolver now searches for both `libheif.dll` and `heif.dll` under app-local encoder folders, detects corrupted green-frame single-layer HDR decodes, and falls back through native HEIF CLI, WIC FP16 scRGB, and WinRT RGBA16 paths when needed.
- **Fixed Apple HEIF gain-map primary decode**: HEIF gain-map rendering now uses Windows Imaging for the primary/base image while keeping LibHeifSharp for metadata and auxiliary gain-map extraction, avoiding corrupted primary HEVC output while preserving HDR gain-map reconstruction.
- **Corrected single-layer HLG tone mapping**: HLG decoding/tone mapping now uses the BT.2100/ARIB 1000-nit reference display model with nominal diffuse white around 203 nits, while app scene-linear units remain anchored at 80 nits internally.
- **Extended custom reference-white controls to gain-map HDR**: the custom reference-white slider now affects both single-layer PQ/HLG/linear scRGB rendering and gain-map HDR reconstruction, and now lives in the display-mode section directly under the HDR display-mode selector. Standard Adobe/ISO gain maps default to the 203-nit content reference; Apple HDRGainMap defaults to the current display SDR white and can be overridden for phone-like brightness matching.
- **Restored gain-map Alternate Image clipping semantics**: Alternate Image mode reconstructs the creator-authored alternate HDR rendition without display-fit tone mapping, while Adaptive mode still compresses highlights into the current display peak.
- **Retired JPEG XR from the single-layer HDR export list**: the active single-layer export surface is now built-in 16-bit PNG, float TIFF, OpenEXR through `HdrImageViewer.Native`, and native CLI JXL/AVIF/HEIF. JPEG XR remains a WIC decode/open candidate, not a main export target.

## 1.0.12.0 - 2026-06-03

JPEG XR export support.

- **Add JPEG XR HDR export**: single-layer HDR export now includes a `.jxr` target that writes FP16 linear scRGB through the Windows WIC JPEG XR encoder, matching the viewer's existing JPEG XR decode path.
- **Expose JXR in export UI/status**: the single-layer HDR crop/save-as flow now lists JPEG XR alongside PNG, TIFF, EXR, JXL, AVIF, and HEIF/HEIC, with progress/status text that covers both built-in encoders and native CLI backends.
- **Document JXR export support**: README and backend summaries now mark JPEG XR as a supported single-layer HDR export target.

## 1.0.11.0 - 2026-06-02

GitHub release packaging and native HDR decode/distribution cleanup.

- **Add GitHub portable release workflow**: added the `release-portable.yml` workflow plus `eng` build scripts for x64 portable zip generation, native OpenEXR bridge builds through vcpkg, tests, release notes, and GitHub Release asset upload.
- **Improve OpenEXR handling**: EXR probing now reads header metadata without decoding the full frame, reports dimensions and source primaries, supports ProPhoto RGB hints, and converts BT.2020 / ProPhoto scene-linear data toward the viewer's scRGB path.
- **Refine single-layer HDR display mapping**: the D3D11 renderer now separates content white scale, SDR preview scale, and display-fit tone mapping more explicitly for HLG, PQ, linear scRGB, and scene-linear EXR sources.
- **Portable dependency discovery**: native DLLs and optional encoder tools now use a normalized platform folder (`x64` / `x86` / `ARM64`) so local builds and GitHub portable zips can find bundled native dependencies consistently.
- **Repository distribution docs**: added project licensing, third-party notices, README install/build guidance, and ignore rules for generated artifacts and external binaries.

## 1.0.10.0 - 2026-06-01

About-page polish for the packaged build.

- **Show the installed app version in About**: the About page now displays the MSIX package version, with an assembly-version fallback for development and portable runs.
- **Add Weibo profile link**: the About page now links to the author's Weibo homepage at `https://weibo.com/u/6864619718`.

## 1.0.9.0 - 2026-06-01

File association support for using HDR Image Viewer as the default handler for supported image formats.

- **Registered supported image formats with Windows**: the packaged app now declares file type associations for JPEG / Ultra HDR candidates, JPEG XR, AVIF, HEIF/HEIC, JPEG XL, OpenEXR, Radiance HDR, PNG, WebP, and TIFF so Windows can offer HDR Image Viewer in "Open with" and Default apps.
- **Open files from system activation**: launching the app from a registered image file now routes the activation path into the viewer and opens the image immediately, including multi-file activation lists when Windows supplies them.
- **Default-app settings shortcut**: Settings now includes a system section with a button that opens Windows Default apps settings. Windows still requires the user to confirm default-app changes; apps cannot silently take over file associations.

## Unreleased - 2026-05-31

- **Split HomePage crop code into a partial file**: the crop-frame geometry, pointer/resize-thumb drag handlers, crop-export option selectors and `TryCalculateCropBounds` moved into `Pages/HomePage.Crop.cs` as `partial class HomePage` (the small crop command click-handlers stay in the main file). HomePage.xaml.cs drops to ~2480 lines, zero behaviour change.
- **Split HomePage export code into a partial file**: the ~990-line block of crop/save-as export orchestration (progress UI, the per-format `Export*Async` methods, the save-as option picker, the export-only enums/records and helpers like `HasExecutableOnPath`) moved verbatim into `Pages/HomePage.Export.cs` as `partial class HomePage`. Same type, same members — purely organisational, so HomePage.xaml.cs drops from ~3770 to ~2780 lines with zero behaviour change.
- **Extract `ImagePreloadController` from HomePage**: second HomePage split. The adjacent-image background preload loop, the cache-scope keep/priority sets (with their lock) and the `ImagePreloadCache` trimming moved into `Presentation/ImagePreloadController.cs`; HomePage keeps a thin `QueueAdjacentPreloads` wrapper that passes the folder paths, focus index, preload setting/radius and decode size in. Verified manually (filmstrip + prev/next navigation). No behaviour change.
- **Extract `FilmstripThumbnailController` from HomePage**: first step of breaking up the ~4000-line `HomePage.xaml.cs` god class. The filmstrip thumbnail cache, the bounded-concurrency background loader, the focus-ordered load list and the keep-window cache pruning moved verbatim into `Presentation/FilmstripThumbnailController.cs`; HomePage now owns a single `_filmstripThumbnails` controller and passes the current focus index / folder paths in as arguments instead of carrying the cache, CTS and seven methods itself (−144 lines). No behaviour change.
- **Reuse the frame-analysis staging texture**: `AnalyzeBackBuffer` allocated a fresh CPU-readable `R16G16B16A16_Float` staging texture on every call — and it runs on every present (load / resize / zoom commit), then `CopyResource` + `Map` the whole back buffer for the `frame avg/max` diagnostics and the `visible-pixels` flag. The staging texture is now cached and only rebuilt when the swap-chain size changes (`GetOrCreateFrameAnalysisStagingTexture` / `ReleaseFrameAnalysisStagingTexture`, disposed with the pipeline), removing a texture create+destroy churn on every frame presented. The diagnostics stay on by default.

## 1.0.5.0 - 2026-05-30

Stability hardening plus a working single-layer HDR exposure control. Submitted to the Microsoft Store as package version 1.0.5.0 (x64).

- **Disabled IL trimming for packaged builds**: `PublishTrimmed` was `True` for non-Debug, which halved the package (~89 MB → ~47 MB) by dropping unused framework assemblies but also risked silently breaking reflection-based `System.Text.Json` settings (the IL2026 warnings) and WinRT interop — and `AppSettingsService` swallows the resulting exceptions, so a trimmed regression would surface as lost settings rather than a crash. A smoke test of the trimmed package showed a seeded dark-theme setting not being applied, so trimming is now off (`PublishTrimmed=False`), matching the proven untrimmed 1.0.4 Store package.

- **Single-layer HDR diffuse-white / exposure control**: PQ (and HLG / linear scRGB) base images now have a real brightness anchor. Objective `frame avg/max` measurements showed the SDR-white override was a no-op on PQ output (it only nudged a tone-map knee), so there was no effective way to dial single-layer HDR brightness to match an external reference like Lightroom. A new `D3D11HdrRenderPipeline.SingleLayerExposureScale` (passed through the free `ViewModeParams.z` shader slot) multiplies the single-layer HDR scene-linear before tone mapping; SDR base images return earlier and are unaffected. `HomePage.CalculateSingleLayerExposureScale` drives it from the override slider, interpreting the value against PQ's 203-nit reference white (BT.2408): 203 keeps the image absolute (confirmed to match Windows Photos), lower values dim it, and it is decoupled from the system SDR white level (which does not change single-layer output). The render status line reports `exposure N.NNNx (diffuse white NNN nits)` when active.
- **Relabel the override control as "自定义参考白亮度" (custom reference-white luminance)**: the slider previously read "SDR 白点" but for single-layer HDR it now sets the diffuse-white / exposure target, so the header, automation names and value readout were renamed and a tooltip added (`203 nits = 绝对显示`). The default slider value moved from 400 to 203 so toggling the override on starts at absolute (no brightness jump), the step granularity dropped to 1 nit so 203 is reachable exactly, and the upper bound was lowered from 800 to 600 nits (with the C# clamps matched).
- **Orphaned native encoder/decoder processes on cancel**: The four `RunProcessAsync` helpers (`SingleLayerHdrExportService.cs`, `GainMapHdrExportService.cs`, `BitmapDecodeService.cs`, `JxlProbe.cs`) awaited `WaitForExitAsync(token)` but never terminated the spawned CLI (`cjxl` / `avifenc` / `heif-enc` / `djxl` / `jxlinfo` / `ultrahdr_app`) when cancelled, leaving it running orphaned and holding file handles. They now kill the entire child process tree on cancellation and drain stdout/stderr with `CancellationToken.None` so the reads finish at EOF instead of surfacing as unobserved cancellations.
- **GPU resize failures crashing the whole app**: Resize / composition-scale / display-change / HDR-mode `async void` handlers in `HomePage.xaml.cs` awaited `ResizeRendererAsync` with no guard, so a D3D failure (device removed, TDR, or an FP16 swap chain the GPU can't create) propagated out of `async void` as an unhandled exception and killed the process. `ResizeRendererAsync` is now the single guarded choke point: it swallows expected cancellation/disposal and reports other GPU errors to the render status line instead of throwing.
- **Unreliable SDR fallback image on packaged builds**: The SDR fallback in `LoadImagePathAsync` set `FallbackImage.Source = new BitmapImage(new Uri(path))`, but packaged WinUI 3 apps cannot reliably load arbitrary `file://` paths through `BitmapImage.UriSource`, so the last-resort preview could silently stay blank exactly when the D3D path had already failed. The new `ShowSdrFallbackImageAsync` streams the file via `StorageFile.OpenReadAsync` + `SetSourceAsync`, keeping the old URI attempt only as an inner catch so behaviour never regresses.

## Unreleased - 2026-05-20

Added native HEIF/HEIC Gain-Map rendering, reconstruction, and export support.

- **HEIF Gain-Map Decoder**: Integrated `LibHeifSharp` in `HeifGainMapDecoder.cs` to locate and extract auxiliary gain maps (supporting Apple's proprietary `HDRGainMap 1.0` XMP namespace and standard Adobe/ISO 21496-1 parameters).
- **GPU Shader Reconstruction**: Added support for both Apple proprietary (exponential headroom-based) and standard ISO 21496-1 (log-space blending) reconstruction equations in D3D11 pixel shaders.
- **Unified Pipeline Integration**: Routed HEIF gain maps through `D3D11HdrRenderPipeline.cs`, `ImagePreloadCache.cs`, and export services (`GainMapHdrExportService.cs`, `SingleLayerHdrExportService.cs`).
- **UI Mode Toggle Fix**: Corrected the classification from `SingleLayerHdr` to `HdrImageKind.GainMap` in `DecoderCatalog.cs`, and updated `HomePage.xaml.cs` to use `HasRenderableGainMap` instead of `IsRenderableUltraHdr` so `Sdr`, `Adaptive`, `AlternateImage`, and `GainMap` modes work for HEIF gain-map images.
- **Color Profile & Metadata**: Correctly identified Display P3 color primaries / ICC profile in Apple HEIF files rather than showing "unknown/未知" tags.

## Unreleased - 2026-05-19

Decode pipeline overhaul (single-layer HDR open time went from ~12.5 s to ~400 ms on a 4240x2832 HEIC HLG sample, 31x). All decode work happens on the `decode-optimization` branch with baseline `9cc0bdc`. Roll back to that SHA to restore the previous pipeline.

- Added in-process HEIF/AVIF HDR decoding through LibHeifSharp 3.2.0 (LGPL-3.0) backed by MSYS2 ucrt64 `libheif.dll` + `libde265-0.dll` + `libdav1d-7.dll`. Replaces the previous `spawn heif-dec.exe / avifdec.exe -> write 16-bit PNG to temp -> WinRT BitmapDecoder` chain. AVIF is handled by libheif via the dav1d backend, so HEIC and AVIF now share one in-process path.
- Added a `NativeLibrary.SetDllImportResolver` hook so .NET's P/Invoke search (which does not look at PATH) finds `libheif.dll` and its transitive dlls in MSYS2 ucrt64. The resolver uses `LoadLibraryEx` with `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR` so the transitive HEVC/AV1/sharpyuv dlls resolve from the same directory as `libheif.dll`.
- Added 10/12-bit to 16-bit MSB-replicating expansion over libheif's `InterleavedRgba64LE` output. Source bit depth comes from `HeifImageHandle.BitDepth`. Expansion is parallelised across rows.
- Kept the previous `heif-dec.exe / avifdec.exe` CLI path as a fallback when the libheif binding throws (the fallback's `DecoderName` carries the binding exception type and message for diagnosis).
- Bypassed the redundant `ConvertHdrEncodedToLinearScRgb` CPU pass on the viewer base-image path. `DecodeFileAsync` now sets `preserveHdrTransfer=true` so the bitmap reaches the renderer in PQ/HLG transfer and the existing `DecodeBaseImageSample` shader path handles PQ inverse EOTF, HLG inverse OETF with OOTF, and BT.2020->BT.709 on the GPU. Thumbnail and export paths are unaffected.
- Parallelised `ConvertHdrEncodedToLinearScRgb` across rows (still used by paths that ask for linear scRGB output, e.g. the libheif fallback's non-preserve case).
- Parallelised Ultra HDR primary + gain-map JPEG decode via `Task.WhenAll` and added a `(byte[], offset, count)` overload to `BitmapDecodeService.DecodeBytesAsync` so the JPEG container byte[] is shared instead of sliced into two fresh copies.
- Replaced the `InMemoryRandomAccessStream + DataWriter.WriteBytes/StoreAsync/FlushAsync` round-trip in `BitmapDecodeService.DecodeBytesAsync` with `new MemoryStream(bytes).AsRandomAccessStream()`. Zero behaviour change, removes the WinRT writer pipeline copy.
- Replaced the `ReadAllBytesAsync(pngPath) -> InMemoryRandomAccessStream` step in the native CLI fallback with a direct `FileStream.AsRandomAccessStream`. Saves one full-image byte[] copy on the fallback path (still relevant when libheif throws).
- Moved `DirectoryMetadataCache` through an in-memory per-directory layer guarded by `SemaphoreSlim`, with a 1.5 s debounced flush via a shared `Timer`. Per-image `StoreAsync` no longer round-trips JSON through the filesystem; the hidden `.hdrimageviewer.meta.json` is rewritten in batches.
- Raised `ImagePreloadCache.MaxDecodedPixelCacheBytes` from 192 MB to 320 MB and removed the HDR-specific early return in `PreloadAsync`. Single-layer HDR neighbours (radius=1) now keep decoded pixels so prev/next navigation is effectively instant; radius>1 is still metadata-only.
- Surfaced per-phase decode timings on the renderer status line so future regressions are visible: `libheif in-process [open Nms, decode Nms, copy Nms, src N-bit]` on success, `libheif heif-dec [spawn+decode Nms] ... [winrt png Nms] [fallback because <exception>]` on fallback.

Round-trip Ultra HDR rendering fix (single-layer HDR -> exported Ultra HDR -> reopened in viewer). The bug previously reported as "pale/desaturated" turned out to be three independent problems stacked on top of each other:

- Fixed gain-map weight to use the Adobe / Ultra HDR fixed 203-nit SDR reference (`log2(displayPeak / 203)`) instead of the user's Windows SDR white setting (`log2(displayPeak / userSdrWhite)`). On a setup with SDR white 280 nit and peak 465 nit, the weight went from 0.319 to 0.521 (a 62% underdrive). The adjustment is `log2(SdrWhite / 203)`, carried through the previously unused `GainMapControl.w` shader slot, and applied only to Adobe XMP gain maps - Apple HDRGainMap keeps its display-relative convention.
- Restored wide-gamut handling for Display P3 / BT.2100 Ultra HDR bases. The earlier attempt to force `ColorManageToSrgb` up-front (to chase the pale bug) collapsed the base into BT.709 primaries before the shader ran and left SDR mode and gain-map mode looking identically narrow. `UltraHdrGainMapDecoder` now keeps `DoNotColorManage` for P3 / BT.2100 bases so the shader's `ConvertGainMapBaseToBt709` matrix runs and produces the small negative scRGB channels that the FP16 swap chain needs to drive a wide-gamut display.
- Removed the `max(ConvertGainMapBaseToBt709(hdr), 0.0f)` clip on the HDR branch of `PSMain`. P3 / BT.2020 colors outside the BT.709 hull convert to scRGB negatives, and those negatives are how wide-gamut survives on an scRGB FP16 swap chain. Clipping them collapsed every gain-map-boosted P3 color back onto BT.709 and made HDR look desaturated next to SDR. `ApplyAdaptiveToneMapWithWhiteScale` was already safe with negative inputs (peak picks the largest positive channel, the scalar remap preserves signs, `ClampToDisplayPeak` only enforces an upper bound).
- Mirrored the spec-compliant weight calculation in `CalculateGainMapWeightForStatus` (C#) so the status line shows the same weight value the GPU shader actually applies.

Other 2026-05-19 work that landed earlier on this branch baseline (`9cc0bdc`):

- Added Ultra HDR export controls for monochrome vs RGB gain maps and SDR base gamut selection.
- Added export progress UI so long Ultra HDR / HDR save operations no longer look frozen.
- Added primary JPEG ICC gamut probing for gain-map files, including BT.709/sRGB, Display P3, and BT.2020 detection.
- Added gain-map renderer plumbing for SDR base gamut diagnostics and P3/BT.2020 conversion experiments.
- Renamed `test\新建文件夹` to `test\single-layer-hdr-alt` to make the sample directory self-describing.
- Documented the Ultra HDR round-trip playback blocker (now resolved later in this same dated entry above): Ultra HDR files exported by this app from single-layer HDR sources can look correct in other software while appearing slightly pale/desaturated when reopened in this viewer.
- Rejected and removed default native `libultrahdr` full-image decode for viewing because it broke viewer display-mode/headroom semantics.

## Unreleased - 2026-05-16

- Added a user setting for adjacent image preload radius and wired it into the viewer preload queue.
- Reduced viewer memory pressure by keeping compact tone-map analysis samples instead of full CPU pixel copies after GPU texture upload.
- Changed adjacent preloading so only immediate neighbors keep decoded pixels; wider preload ranges now load metadata only and the decoded cache budget is lower.
- Avoided retaining a full XAML fallback decode when D3D rendering succeeds, disabled the duplicate D2D base-image path by default, and request LOH compaction after image loads.
- Limited filmstrip thumbnail loading/cache to nearby images and reduced thumbnail decode size to match the visible filmstrip.
- Capped the default viewer/preload decode size to a lower quick-view resolution to reduce memory spikes and improve multi-image navigation latency.
- Restored single-layer HEIF/AVIF HDR decode to the full-quality path so HLG/PQ transfer semantics are not altered by preview downscaling.
- Fixed single-layer HDR SDR view so it maps to SDR reference white instead of inheriting HDR desktop SDR-white/headroom scaling.
- Hid and ignored the SDR-white override whenever the viewer is in SDR mode.
- Refined single-layer HLG handling so HLG OOTF and tone-map reference white no longer drift when the Windows SDR content brightness changes.
- Restored the bottom filmstrip/toolbar auto-hide behavior for both normal and immersive viewing, with a short fade/slide animation on show and hide.
- Removed FFmpeg from the viewer decode path and replaced FFmpeg-backed single-layer HDR export with native CLI discovery for `cjxl.exe`, `avifenc.exe`, and `heif-enc.exe`.
- Added a main-toolbar single-layer HDR save-as command that reuses the JXL/AVIF/HEIF native export choices without entering crop mode.
- Fixed main-toolbar single-layer HDR save-as so it exports the full decoded source image instead of the current downsampled render surface region.
- Changed main-toolbar HDR save-as to prompt for export mode, including single-layer PQ/HLG, Ultra HDR conversion, and gain-map preservation when supported by the current file.
- Added main-toolbar single-layer HDR export controls for HLG target peak and gain-map reconstruction strength.
- Added JPEG XL preview through native `jxlinfo.exe` metadata probing and `djxl.exe` PNG decode, including PQ/HLG single-layer HDR routing.
- Added a hidden per-directory `.hdrimageviewer.meta.json` cache for file signature, gain-map/HEIF probes, EXIF summary, file size, and write time so folder navigation can skip repeated metadata scans without caching decoded pixels.
- Documented the WIC/HDR boundary from Microsoft WIC, DirectX Advanced Color, and Direct2D HDR guidance: WIC is a pixel/color-context source, while PQ/HLG/gain-map interpretation, reference white, headroom, tone mapping, and final HDR presentation stay in the app renderer/export pipeline.

## 0.2.0-prep - 2026-05-12

- Cleaned project root by removing monitor-driver cleanup artifacts and transient diagnostic outputs.
- Added version-control ignore rules for build outputs, local exports, logs, and local third-party checkouts.
- Documented current HDR viewer baseline, export paths, local `libultrahdr` dependency, and renderer refactor plan.
- Established the next renderer milestone: implement core display modes first (`Sdr`, `Adaptive`, `AlternateImage`, `GainMap`) and defer APL/ABL curve import.
- Added explicit HDR display modes in the UI and renderer: `SDR`, `Adaptive`, `Alternate Image`, and `Gain Map`.
- Added headroom-source UI for `Adaptive`: `System Auto`, `Manual Override`, and disabled `ABL Simulation` placeholder.
- Restored the Headroom slider for `Adaptive + Manual Override` only.
- Made `Gain Map` preserve color/per-channel gain-map previews and disabled it for single-layer HLG/PQ/scRGB images that have no gain map.
- Added an app-local SDR white override slider. This changes the viewer render baseline and status diagnostics, not the Windows global SDR white setting.
- Fixed cached Home page navigation state when switching between Settings and Viewer.
- Removed the left navigation Pipeline page and simplified the right-side image information panel.

## 0.1.x - Current Prototype Baseline

- WinUI 3 photo viewer shell with FP16 scRGB `SwapChainPanel` renderer.
- JPEG Ultra HDR / gain-map detection and shader reconstruction.
- HEIF/AVIF HDR probing and WIC/FFmpeg fallback decode paths.
- Drag-and-drop image opening, filmstrip navigation, zoom/pan, crop UI, and fullscreen/immersive viewing.
- HDR export experiments: SDR crop, JPEG Ultra HDR via `libultrahdr`, gain-map preserving JPEG crop for compatible metadata, and JXL/AVIF single-layer HDR via FFmpeg fallback.
