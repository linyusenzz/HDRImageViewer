<h1 align="center">
  <img src="docs/images/header.svg" width="100%" alt="HDR Image Viewer · Windows 11 x64">
</h1>

<p align="center">
  <strong>在 Windows 上查看、分析和导出 HDR 照片</strong><br>
  Ultra HDR · HEIC · AVIF · JPEG XL · OpenEXR
</p>

<p align="center">
  <a href="https://apps.microsoft.com/detail/9p1nw91g1qmw"><img src="https://get.microsoft.com/images/zh-cn%20dark.svg" width="161" alt="从 Microsoft Store 安装"></a>
  <a href="https://github.com/linyusenzz/HDRImageViewer/releases/latest"><img src="docs/images/portable.svg" width="161" alt="下载 Windows x64 便携版 ZIP"></a>
</p>

<p align="center">
  <a href="README.en.md">English</a> &nbsp;·&nbsp;
  <a href="#安装">安装说明</a> &nbsp;·&nbsp;
  <a href="#格式与导出">格式支持</a> &nbsp;·&nbsp;
  <a href="https://github.com/linyusenzz/HDRImageViewer/blob/codex/rust/CHANGELOG.md">更新日志</a>
</p>

![上海外滩夜景与色域分布，右侧色度图标出了 sRGB、Display P3 和 BT.2020 的边界](docs/images/hdr-image-viewer.webp)

<p align="center"><sub>2.0.2 · 上海外滩（OpenEXR） · SDR 截图</sub></p>

## 夜景里的灯光有多亮？

右侧的「色域」面板标出了 sRGB、Display P3 和 BT.2020 的边界。切到「分析」，就能用同一张照片对比明暗，找出最亮的灯牌。

| SDR / HDR 分屏 | 亮度热图 |
| :--- | :--- |
| [![分屏对比，左侧为 SDR，右侧为自适应 HDR](docs/images/split.webp)](docs/images/split.webp) | [![亮度热图和八档亮度图例，右侧显示直方图和亮度读数](docs/images/heat.webp)](docs/images/heat.webp) |
| 拖动分界线，对比同一块灯牌的明暗细节。双击分界线即可居中。 | 对照右侧的八档图例，查看天空、灯牌和地面反光各有多亮。 |

这次预览的平均亮度是 **5.7 尼特**，峰值达到 **1029.7 尼特**。截图时参考白设为 80 尼特。读数来自可见区域的预览像素，随缩放和显示设置变化，不代表屏幕实测亮度。

## 安装

需要 **Windows 11 24H2 或更高版本（x64）**。要看 HDR 效果，请在支持 HDR 的显示器上开启 Windows HDR。

- **[Microsoft Store](https://apps.microsoft.com/detail/9p1nw91g1qmw)**　推荐日常使用，由商店管理安装和更新。
- **[GitHub 便携版](https://github.com/linyusenzz/HDRImageViewer/releases/latest)**　需要 [Windows App Runtime 2.x](https://learn.microsoft.com/zh-cn/windows/apps/windows-app-sdk/downloads)（x64，至少 2.6.4），无需 .NET Desktop Runtime。

<details>
<summary><strong>便携版安装步骤与 1.x 升级说明</strong></summary>

1. 在[最新发布页](https://github.com/linyusenzz/HDRImageViewer/releases/latest)的 **Assets** 下下载以 `-win-x64-portable.zip` 结尾的文件。
2. 完整解压到新目录，保留 `encoders` 文件夹，运行 `HdrImageViewer.exe`。

便携包未签名，不注册文件关联。2.x 的设置保存在 `%LOCALAPPDATA%\HDRImageViewer.Rust`，不会导入或覆盖 1.x 设置。

</details>

## 看图

- **浏览文件夹**　拖入照片，用 <kbd>←</kbd> <kbd>→</kbd> 翻图，按 <kbd>B</kbd> 开关胶片栏。用 <kbd>Ctrl</kbd> + 滚轮围绕指针缩放。
- **查看增益图**　按 <kbd>G</kbd> 切换显示模式。带增益图的照片可以单独查看增益图，也能在「色域」中叠加 SDR 和 HDR 的颜色分布。
- **播放动态照片**　看到「动态」标记时，按空格键播放或停止 Live Photo 和 Motion Photo。视频播放需要对应的 Windows 媒体解码器。

<details>
<summary><strong>更多快捷键与使用说明</strong></summary>

| 操作 | 快捷键 |
| --- | --- |
| 打开一张或多张图片 | <kbd>Ctrl</kbd> + <kbd>O</kbd> |
| 实际像素 / 适应窗口 | <kbd>Ctrl</kbd> + <kbd>1</kbd> / <kbd>Ctrl</kbd> + <kbd>0</kbd> |
| 显示或隐藏侧栏 | <kbd>I</kbd> |
| 打开文件详情 | <kbd>Alt</kbd> + <kbd>Enter</kbd> |
| 全屏 / 退出全屏 | <kbd>F11</kbd> / <kbd>Esc</kbd> |
| 另存为 | <kbd>Ctrl</kbd> + <kbd>S</kbd> |

支持 12 种界面语言。详见[使用说明](https://github.com/linyusenzz/HDRImageViewer/blob/codex/rust/rust/README.txt)。

</details>

## 格式与导出

支持 JPEG（含 Ultra HDR）、HEIF / HEIC、AVIF、JPEG XL、PNG、TIFF、JPEG XR、OpenEXR 和 Radiance HDR 等格式。WebP 需要系统解码器。

| 导出用途 | 可选格式 |
| --- | --- |
| 分享 SDR 图片 | JPEG、PNG、16 位 TIFF |
| 一份文件兼顾 SDR 和 HDR | 带增益图的 JPEG、HEIC、AVIF |
| 单层 HDR（PQ 或 HLG） | PNG、JPEG XL、AVIF、HEIC |
| 线性浮点图像 | TIFF、OpenEXR、JPEG XR |

**裁剪与批量导出**　按「保存选区」另存裁剪结果，按顶部「导出整图」可导出完整画面。想一次转换整个文件夹，打开「更多选项」→「批量导出」，拖入文件夹即可。同名文件自动编号，取消后可以重试未完成的项目。

<details>
<summary><strong>批量格式限制、增益图和元数据</strong></summary>

- 批量导出单层 HDR 时，JPEG XL、AVIF 和 HEIC 使用 PQ，PNG 可选 PQ 或 HLG。
- 导出增益图时会生成新的基础图和增益图。单张和裁剪可选单色或 RGB，批量使用单色。
- 支持的双层 JPEG 还可以保留增益参数裁剪。两层 JPEG 都会重新压缩，Apple 和反向增益图暂不支持这种裁剪。
- 格式转换不会保留原增益图、EXIF 或动态片段。要保留文件内的这些内容，请选择「原文件副本」。同名的独立视频文件需另外复制。

</details>

## 开发与许可

**2.x 正式版** 使用 Rust、Windows Reactor、WinUI 3 和 Direct3D 11。构建前请切换到 [`codex/rust` 分支](https://github.com/linyusenzz/HDRImageViewer/tree/codex/rust)。主程序源码位于 [`rust/`](https://github.com/linyusenzz/HDRImageViewer/tree/codex/rust/rust)。默认分支 `main` 仍是 C# 1.x。

[反馈问题](https://github.com/linyusenzz/HDRImageViewer/issues) · [构建与测试](https://github.com/linyusenzz/HDRImageViewer/blob/codex/rust/rust/README.md) · [迁移与性能实测](https://github.com/linyusenzz/HDRImageViewer/blob/codex/rust/PROGRESS.md) · [C# 1.x 文档](https://github.com/linyusenzz/HDRImageViewer/blob/v1.0.49/README.md) · [GPLv3 或后续版本](LICENSE) · [第三方组件](THIRD_PARTY_NOTICES.md)

样片 [Shanghai Bund](https://polyhaven.com/a/shanghai_bund) 由 Greg Zaal 拍摄，来自 Poly Haven（[CC0](https://polyhaven.com/license)）。色度图所用数据见 [CIE 数据与许可](Rendering/Data/NOTICE.md)。
