# HDR Image Viewer · Rust 预览版

这一分支保留仓库根目录的 C# 1.0.50，独立运行的 Rust 查看器在 `rust/` 下。它使用 Windows Reactor 0.101.0、WinUI 3、D3D11 和 FP16 scRGB 交换链。当前目标是验证原生解码到 HDR 显示的路径。

## 在 Windows x64 上运行

需要 Rust MSVC 工具链、Visual Studio C++ 生成工具、Windows SDK 和兼容的 Windows App Runtime 2.x（Reactor 目标版本 2.6.4）。脚本默认使用 rustup 工具链 1.100.1，可通过 `-Toolchain stable` 指定已安装的其他兼容版本。以下命令在仓库根目录运行。

```powershell
.\rust\build.ps1
.\rust\target\release\hdr-image-viewer.exe
```

指定 Cargo 目标目录时以脚本输出的路径为准。可将图片路径作为第一个参数传入，也可以拖入文件或按 Ctrl+O。左右方向键或 Page Up / Page Down 翻图，+ 和 - 缩放，放大后按住左键平移。双击图片或按 0 适应窗口，倍数相对于适应窗口的尺寸。

- HEIF、HEIC 和 AVIF 使用现有的 `external/encoders/x64` 解码组件。缺少时按照[编解码器说明](../docs/CODEC_UPGRADE_2026-10.md)恢复。仅测试 WIC 或 Radiance 可使用 `-SkipCodecs` 跳过复制。运行时保留 EXE 旁的 `encoders/x64` 目录。
- 仓库包含预编译的着色器。修改 `shaders/Heif.hlsl` 或共享 `Rendering/Shaders/GainMap.hlsl` 后，使用 `.\rust\build.ps1 -CompileShader` 重新生成 HEIF 着色器。共享顶点和基础图像着色器沿用 `eng/CompileShaders.ps1`。
- 这是一份本地开发构建。编解码器的来源及许可见[项目声明](../THIRD_PARTY_NOTICES.md)。

## 图像路径和边界

1. 后台线程用 libheif 解码主图，由 `Plane` 独占解码结果，同时保留真实行跨度、位深和 NCLX 色彩信息。单边上限 16384 像素，单个解码像素缓冲上限 1 GiB。
2. D3D11 从原生缓冲直接初始化不可变纹理。上传仍需 CPU 到 GPU 的传输。应用无需额外分配一份 CPU 全图和一份 CPU 预览图。纹理创建完成后即可释放原生图像。
3. GPU 对低位对齐的 10/12 位样本做归一化，按 PQ 或 HLG 解码并转换色域。缩小时按线性光和透明度做面积平均，极端缩小时每个目标像素最多采样 8 × 8 个点。放大和平移复用同一张全尺寸纹理。
4. 普通 JPEG、PNG、BMP、TIFF 和 GIF 走 WIC SDR 路径，动图只读首帧。JPEG XR 通过 WIC 转到浮点，Radiance RGBE / XYZE 由 Rust 解码。

尚未合成增益图，Ultra HDR JPEG 和带增益图的 HEIF / AVIF 只显示主图。尚未迁移显示器自适应映射、完整 ICC 支持、动态照片、JXL、EXR、缩略图带和导出。当前以 scRGB 1.0 对应 80 nit、HLG 参考峰值 1000 nit 处理，未校准物理显示器。

## 验证

```powershell
cargo +1.100.1 test --locked --release --manifest-path rust/Cargo.toml
cargo +1.100.1 clippy --locked --release --all-targets --manifest-path rust/Cargo.toml -- -D warnings
```

默认测试包括 D3D11 纹理回读、PQ 和 HLG 的亮度、线性光缩小、文件导航和解码边界。可选测试使用本地图片。性能测试接受分号分隔的任意支持格式路径，原生缓冲生命周期测试另需名为 `pq.avif` 和 `hlg-test.heic` 的两张 BT.2020 10 位不透明测试图。

```powershell
$env:HDR_VIEWER_HEIF_SAMPLES = (Resolve-Path '.\test\heif').Path
$env:HDR_VIEWER_BENCH_INPUT = "$env:HDR_VIEWER_HEIF_SAMPLES\pq.avif;$env:HDR_VIEWER_HEIF_SAMPLES\hlg-test.heic"
cargo +1.100.1 test --locked --release --manifest-path rust/Cargo.toml -- --ignored --nocapture --test-threads=1
```

### 本机对照结果

Ryzen 7 9850X3D、RTX 5080，两张 4000 × 3000 合成测试图，每种预热 3 次后交替测量 15 次。下表是从开始解码到 D3D11 纹理及视图创建完成的 CPU 端耗时中位数。C# 基准调用 1.0.50 发布程序集的 `DecodeDocumentAsync`，使用预先探测的文档，再通过 Vortice 创建同格式不可变纹理。两端使用相同的 libheif。未计入启动、UI 排队、实际绘制、GPU 完成或屏幕刷新。

| 输入 | C# 3072 × 2304 预览 | C# 全尺寸 | Rust 全尺寸直接上传 |
| --- | ---: | ---: | ---: |
| AVIF PQ | 116.86 ms | 111.81 ms | 101.81 ms |
| HEIC HLG | 164.89 ms | 159.72 ms | 149.43 ms |

C# 预览路径每次累计分配约 145.65 MiB 托管内存，其中两份像素数组合计约 145.55 MiB。新路径省去这两份数组，全尺寸 RGBA16 纹理的理论数据量则从 54 MiB 增至 91.55 MiB。数字没有计入驱动暂存、行对齐、缓存和其他纹理，不能用来推算整机峰值内存或完整首帧加速比。
