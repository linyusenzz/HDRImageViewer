HDR 图片查看器 · Windows x64

便携版 2.0.4 请完整解压到独立目录，运行 HdrImageViewer.exe，并保留旁边的 encoders 文件夹。
需要 Windows 11 24H2 或更高版本和 Windows App Runtime 2.x（2.6.4 或更高版本，x64）。打开 WebP 等图片还需要相应的系统解码器。

按 Ctrl+O 打开，左右方向键翻图，按住鼠标右键或 Ctrl 滚动滚轮缩放。Ctrl+1 显示实际像素，Ctrl+0 适应窗口。按 G 切换显示模式，I 显示或隐藏侧栏，Alt+Enter 打开文件详情。F11 全屏，Esc 可收起浮动侧栏或退出全屏。
窄窗口里可从「更多选项」找到裁剪、导出等命令。裁剪时可拖动选区或八个手柄，按「保存选区」另存裁剪结果。顶部「导出整图」保留完整画面，Esc 取消裁剪。
有「动态」标记的照片可按空格键播放和停止，默认静音。视频播放依赖 Windows 媒体解码器。
HDR 图片默认使用 Adaptive。Adaptive 和 Alternate Image 的参考白默认为 203 nits，关闭手动覆盖即可恢复默认值。
亮度分析统计当前可见的预览像素。
点击「更多选项」进入设置或关于。配置保存在 %LOCALAPPDATA%\HDRImageViewer.Rust，不改1.x 版设置。
Ctrl+S 可另存原文件副本，或转换为 SDR PNG、JPEG 和 16 位 SDR TIFF。HDR 图片可选 PQ / HLG 的 PNG、JPEG XL、AVIF 和 HEIC，或线性浮点 TIFF、OpenEXR 和 JPEG XR。HLG 峰值可设为 400 到 1000 尼特。
「更多选项」里的「批量导出」支持多选或拖入文件夹，遇到重名自动编号。取消后可重试未完成的项目。批量单层 HDR 导出时，JPEG XL、AVIF、HEIC 使用 PQ，PNG 可选 PQ 或 1000 尼特 HLG。
JPEG、HEIC、AVIF 的增益图导出会从 HDR 画面重新生成 Display P3 基础图与增益图。单张和裁剪可选单色或 RGB，批量使用单色。
含增益图的 JPEG 另存为单层 HDR 时，可以自动匹配预览或手动设置 0% 至 100% 的重建强度。
选择「JPEG · 保留原增益图」可完整复制原文件。裁剪时会重新压缩两层 JPEG 并保留原增益参数和 ICC，不保留 EXIF 和动态片段。Apple 和反向增益图暂不支持这种裁剪。
SDR PNG 和 16 位 SDR TIFF 支持透明度，其他转换格式将透明区域合成到黑底。转换为其他格式不会保留原增益图、EXIF 和动态片段。
Delete 确认后删除原文件，能否恢复取决于所在位置。

「色域」页支持暗部筛选、非物理色度标记和三种色域边界。增益图照片还能叠加 SDR 和 HDR 色度分布。色度图所用数据和许可见 CIE-NOTICE.md。
「更多选项」→「设置」中可以跟随系统或选择 12 种界面语言。切换后选择「立即重启」会重新打开当前图片。系统对话框和部分控件仍跟随 Windows 语言。
在 HDR 屏幕上，PQ 和 HLG 动态照片优先使用 FP16 scRGB。普通 SDR 视频、SDR 屏幕或浮点纹理不可用时使用 BGRA8。播放期间可在详情面板核对实际格式。
便携 ZIP 不注册文件关联。
项目及第三方声明见 LICENSE、THIRD_PARTY_NOTICES.md、encoders\x64\licenses 和 rust-licenses。
