# HDR Image Viewer · Rust 2.0

正式版从仓库根目录运行 `.\rust\package-msix.ps1 -Release`，将 ZIP 输出到 `artifacts`，未签名商店包输出到 `AppPackages`。仅生成正式版 ZIP 可运行 `.\rust\package-preview.ps1 -Release`。两者均要求 Cargo 与商店清单版本一致。下文的预览包和对照结果记录开发过程，“正式版”在历史对照中指 C# 1.0.50。

预览包 `5ff7d56f` 的[桌面回归、iPhone 16 Pro 实拍画质与性能数据](../PROGRESS.md#最新预览包验证结果)已更新。旧包数据用于历史对照。

这一分支保留仓库根目录的 C# 1.0.50，独立运行的 Rust 查看器在 `rust/` 下。它使用 Windows Reactor 0.101.0、WinUI 3、D3D11 和 FP16 scRGB 交换链。[正式版功能对照](PARITY.md)列出当前已验证的能力、限制和待迁移项。

[预览包 3b7a5f66](PARITY.md#预览包-3b7a5f66)记录了 [HEIC 和 AVIF 桌面实测](PARITY.md#heic-和-avif-桌面实测)、[Apple 增益图与实拍样片](PARITY.md#apple-增益图与实拍样片)、[双层解码与预加载](PARITY.md#双层解码与预加载)、[批量拖放和动态照片](PARITY.md#批量拖放和动态照片)。

[上一轮 PNG 桌面实测](PARITY.md#缩放与颜色修正后的桌面复测)对比 1.0.50.0 与预览包 0c1f8662 的首帧、翻图、内存和显存。另见[文件信息](PARITY.md#文件信息和窄窗口详情栏)、[主窗口拖放](PARITY.md#主窗口拖放与翻图)、[屏幕 HDR](PARITY.md#屏幕-hdr-信息与系统白点)、[高反差缩小](PARITY.md#高反差缩小与直接采样)、[增益图 JPEG 分段 ICC](PARITY.md#增益图-jpeg-的分段-icc)。

## 在 Windows x64 上运行

需要 Rust MSVC 工具链、Visual Studio C++ 生成工具、Windows SDK 和兼容的 Windows App Runtime 2.x（Reactor 目标版本 2.6.4）。脚本默认使用 rustup 工具链 1.100.1，可通过 `-Toolchain stable` 指定已安装的其他兼容版本。以下命令在仓库根目录运行。

```powershell
.\rust\build.ps1
.\rust\target\release\hdr-image-viewer.exe
```

运行 `.\rust\package-preview.ps1` 可在 `artifacts` 下生成本地测试 ZIP。脚本要求 PowerShell 7.3 或更高版本、完整编解码库和已编译的 OpenEXR 原生桥接库，会新建暂存目录并逐文件验证归档 SHA-256。请解压到独立目录，运行 `HdrImageViewer.exe`。程序名与正式版相同，切勿覆盖正式版目录。开发构建仍使用 Cargo 的 `hdr-image-viewer.exe`。此包依赖已安装的 Windows App Runtime，不含运行库安装程序，未签名。

运行 `.\rust\package-msix.ps1` 会为同一次构建生成 ZIP 和未签名的开发用 MSIX。需要 Windows SDK 的 x64 MakePri 和 MakeAppx。MSIX 使用独立包标识 `LinYuSen.HDRImageViewer.RustPreview`，声明 16 种图片扩展名和 12 种语言，最低要求为 Windows 11 24H2 x64、Microsoft.WindowsAppRuntime.2 2.6.4.0 和 Microsoft.VCLibs.140.00.UWPDesktop 14.0.33728.0。脚本只打包并解包校验，不安装应用、不导入证书、不修改默认打开方式。直接试用请选 ZIP。

在交互式桌面上，准备好 `winapp` 命令和正式版集成样本后，可以从仓库根目录复测打包结果。

```powershell
$preview = .\rust\package-msix.ps1
.\rust\test-package.ps1 -Zip $preview.Zip -Unpacked $preview.Unpacked -Integration .\artifacts\integration-1.0.50
```

「更多选项」→「设置」支持跟随系统或选择正式版的 12 种语言。修改后可立即重启并恢复当前图片，或在下次启动时生效。设置保存在 Rust 版独立的 viewer.ini 中。Windows 文件选择器、部分系统控件和编解码库返回的诊断信息可能使用其他语言。

构建时从项目的 `Strings/<语言>/Resources.resw` 读取正式版资源。`rust/strings/languages.txt` 定义顺序，`viewer.txt` 存放 Rust 新增文案，`labels.txt` 从译文生成快捷键及带格式名称的标签。构建会检查每种语言是否缺少条目、占位符是否一致，Rust 编译器会检查调用时的参数数量。预览包无需附带 XML。

再次运行同一位置的查看器并传入图片时，预览版会尝试复用相同配置下的主窗口。无参数启动会另开空窗口。若要将图片单独打开，在预览包目录下用 `HdrImageViewer.exe --new-window "D:\照片\示例.png"`。主窗口正在选择文件或导出时，新图片会在独立窗口打开。

指定 Cargo 目标目录时以脚本输出的路径为准。可从命令行传入一个或多个图片路径，也可以拖入或用 Ctrl+O 多选。单张图片按文件夹自然顺序浏览，多张按传入顺序浏览。按 B 切换胶片栏，Home / End 跳至首尾，F5 重新读取当前图片并刷新目录。左右方向键（也可按住 Shift）、Page Up / Page Down 或滚轮翻图，移动鼠标可显示侧边箭头。按住鼠标右键或 Ctrl 滚动滚轮，可围绕指针缩放。单击右键仍打开菜单。在「设置」的「鼠标滚轮」中可将默认操作改为「放大缩小」。使用 + 和 - 或底部滑块调整大小，放大后按住左键平移。双击图片、按 0 或 Ctrl+0 适应窗口，Ctrl+1 切换到实际像素大小。底部的缩放百分比菜单还提供填充窗口和常用比例。双指捏合或张开时围绕两指中点缩放，也可在设置里关闭。手动缩放范围为 1% 到 800%，适应与填充可超出这个范围。按 **G** 可循环切换显示模式。也可在「详情」的「显示模式」下拉框中选择 SDR、Adaptive、Alternate Image 或 Gain Map。单层 HDR 会跳过增益图，普通 SDR 图片自动显示为 SDR。

**整理与筛选**　从「更多选项」进入「整理与筛选」。按 1–5 评分，点 × 清除评分。可标记收藏或待删除，按拍摄时间、分辨率、文件大小或评分排序，筛选 HDR、SDR、含增益图或带标记的照片。点「应用」更新列表，点「重置」恢复原顺序。

拖入单个文件夹或点「打开文件夹」可继续上次浏览，直接打开文件时优先显示指定照片。评分、标记和位置保存在本机，标记待删除不会改动原文件。这些记录保存在设置目录下的 `library-v1` 文件夹。

按 Ctrl+Enter 进入纯净看图。鼠标静止后控件自动隐藏，按 Esc 退出。

**翻图时锁定缩放和位置**　先放大到感兴趣的区域，按 **L**，再用方向键或胶片栏翻图。手动倍率按源像素保持，取景中心按图像宽高的相对位置换算，超出边缘时自动限位。「适应窗口」和「填充窗口」仍按每张图重新计算。再按 L 解除锁定。锁定只在本窗口有效。

**双图对比**　按 **C** 或从「更多选项」选择「双图对比」。左侧 A 固定当前图，右侧 B 优先打开下一张，已到末尾时打开上一张。没有相邻图片时可按 Ctrl+O 选择另一张。方向键、胶片栏和打开文件都只更换 B。点「EXIF」可并排查看两张照片的拍摄参数。侧栏详情、复制、另存、导出和删除针对 B。再按 C 或点对比栏的关闭按钮，保留 B 并返回单图。进入裁剪、分析或播放动态照片时也会结束对比。

在对比栏选「分界」可拖动分界线，按住反斜杠键暂看 A。「取样」显示两张预览在对应位置的亮度和差值。「差异」中蓝色表示 A 更亮，橙色表示 B 更亮，灰色表示亮度相同。

并排对比中两侧独立适应或填充各自的半幅视口。拖动任一侧可同步平移。手动缩放时两张图使用同一倍率，按 Ctrl+1 可一起检查实际像素。两侧共用显示偏好，各自按原图的 HDR 信号、增益图和色彩信息渲染。对比时需要保留两张图的原始纹理。若已回收当前图的原始纹理，会先尝试重新读取。

单图浏览时，系统启用动画后，加减号、缩放按钮、缩放菜单和滚轮会平滑过渡到新倍率。连续滚动时可随时反向，拖动滑块或捏合时画面直接跟随手势。原图纹理已回收时仍能直接切换到缓存的居中 100% 和适应窗口。详见[缩放实测](PARITY.md#缩放过渡与桌面回读)。

底栏的胶片栏开关会保留偏好。只有一张图片时开关不可点击。将指针停在图片格式或尺寸上，可查看文件名、HDR 类型和当前渲染尺寸。

左上角出现「动态」时点击或按空格键播放，再按一次停止。每张图默认静音。支持同名 MOV、MP4、M4V，以及 JPEG、HEIC、HEIF 和 AVIF 的内嵌视频。详情面板列出视频来源与可识别的编码参数。需要可用的 Windows 媒体解码器。HDR 屏幕上，PQ、HLG 和未标记传递函数的高位深 HEVC 视频优先使用 FP16 scRGB。SDR 视频、SDR 屏幕或浮点输出失败时使用 BGRA8。播放时可在「详情」→「动态照片」核对实际纹理格式。播放结束后恢复原图。

在图片上右键或按 Shift+F10 可打开文件菜单。Ctrl+C 同时提供原文件和整图位图，Ctrl+Shift+C 复制路径。常用 SDR 格式会按 EXIF 方向和色彩配置转换为 sRGB PNG，转换失败时保留原文件流。Ctrl+S 和右键「另存为」始终保存整图。普通 SDR 图片直接另存原文件，若需转换格式，可用工具栏「导出」。

HDR 图片默认打开「另存为 HDR」，选好模式和参数后点击「继续」，再在 Windows 保存窗口中选择文件类型。默认使用单层 HDR 和 PQ HDR10。切到 HLG 可以设置 400 到 1000 尼特的目标峰值，默认 1000 尼特。每次打开另存为对话框都会恢复默认值。裁剪面板单独保留选择，按「保存选区」导出裁剪结果，按顶部「导出整图」可导出完整画面。编辑时仍可用底部上一张和下一张按钮翻图。画布获得焦点时也可用左右方向键、Page Up / Page Down 和 Home / End。选区按画面位置换算到新图，超出图像边界的部分会被裁掉。

开始保存后可点「取消导出」。如果正在运行原生编码器，界面会显示等待提示。取消时保留现有目标文件和裁剪选区。已完成的保存不会撤销。

| 导出模式 | Windows 保存窗口中的文件类型 |
| --- | --- |
| 单层 HDR | 16 位 PNG、32 位浮点 TIFF、JPEG XR、OpenEXR、JPEG XL、AVIF、HEIC |
| 转为 Gain Map HDR | JPEG、AVIF、HEIC，可选单色或 RGB 增益图，自动生成 Display P3 底图 |
| Gain-map 保真另存为 | 保持原始数据的增益图 JPEG |
| SDR 预览 | 8 位 PNG、16 位 TIFF、JPEG |
| 原文件副本 | 保持源文件格式 |

PQ 和 HLG 适用于 BT.2020 PNG、JPEG XL、10 位 AVIF 和 HEIC。浮点 TIFF、半精度 OpenEXR 和 JPEG XR 使用线性 scRGB。SDR PNG 与 TIFF 保留透明度，SDR JPEG 和 HDR 转换将透明区域合成到黑底。转换格式会重新编码，不保留原增益图和原始元数据。查看器里的热图、分隔线和缩放效果不会写入导出图像。

含增益图的 JPEG 另存为单层 HDR 时，默认自动匹配当前预览。关闭「自动计算 Gain-map 重建强度」可以输入 0% 到 100%。该设置只影响这次整图导出。选择「Gain-map 保真另存为」时，整图会原样复制。选择「Gain-map 保真裁剪」会分别重新压缩基础图和增益图，保留原增益参数和两层 ICC，移除 EXIF 和动态片段。Apple 和反向增益图不提供这种裁剪方式。

单张导出时，默认文件名会标明导出方式并区分整图和裁剪图。例如 `原图-single-layer-hdr.png` 和 `原图-crop-single-layer-hdr.png`。普通 SDR 图片裁剪使用 `-crop`，HDR 图片裁剪后转 SDR 使用 `-crop-sdr-preview`。[完整命名和验证范围](PARITY.md#单张导出默认文件名)列出各增益图选项。

在「批量导出与分析」窗口选择「亮度分析」，添加文件或文件夹后点「开始分析」。可保存 CSV 或 HTML，对比原图平均亮度、峰值、估算 P99 和达到 1000 尼特的像素占比。扫描时可查看进度、跳过原因或取消，默认跳过仅云端文件。

在「更多选项」中打开「批量导出与分析」。可以多选图片，或把图片和文件夹拖入独立窗口。选好格式和输出目录，点击「开始导出」。支持 SDR PNG、JPEG、16 位 SDR TIFF、HDR PQ 和 HLG PNG（批量 HLG 固定 1000 尼特）、PQ 的 JPEG XL、AVIF 和 HEIC，线性浮点 TIFF、OpenEXR 和 JPEG XR，以及原文件副本。JPEG、HEIC 和 AVIF 的增益图选项默认使用单色。导出为 HDR 需要源图有 HDR 数据。同名文件自动编号，失败不影响后续文件。取消或关闭批量窗口时保留已完成的文件，窗口仍打开时可点「重试未完成」。Ctrl 或 Shift 配合点击可多选，Ctrl+A 全选，Delete 只从队列中移除。

窗口缩小时，标题栏会按顺序把放不下的命令移入「更多选项」。最小窗口为 420 × 320 DIP，包含边框。胶片栏、显示模式和全屏仍可分别用 B、G、F11 操作。

选择「裁剪」后，拖动选区或八个手柄调整裁剪框。输出选项按原图支持的能力提供 SDR 预览、保留原增益图、转为 Ultra HDR 和单层 HDR 转换。单层 HDR 默认使用 PQ，选择 HLG 后可以调峰值。EXR、浮点 TIFF 和 JPEG XR 使用线性输出。选择「保存选区」后指定另存位置，按 Esc 取消，原图不变。

窄窗口下裁剪控件显示在图片下方。可以在面板内滚动查看选区尺寸、坐标、重置和全选。裁剪时可继续翻图、调整缩放或按 F11 切换全屏。框在预览区的位置保持不变，尺寸和坐标按当前画面换算为原图像素。「重置」根据可见图像重新居中，「全选」包含画面以外的像素。全屏裁剪时底栏保持可用，按一次 Esc 退出裁剪，再按一次退出全屏。裁剪中按 Ctrl+O 或 Delete 可以打开文件选择器或删除确认框，取消后保留选区。B 和 Alt+Enter 会改变退出裁剪后胶片栏和信息栏的显示偏好。

选择「SDR 预览」裁剪 JPEG、PNG、GIF 或 BMP 时，后台通过 Windows 图像解码器按原图方向和色彩配置读取选区，保留 DPI。这与正式版的保存行为一致。HDR 图片的 SDR 裁剪与屏幕显示可能有色调差异。详见[裁剪与导出对照](PARITY.md#裁剪时的缩放全屏和导出)。

按 **I** 显示或隐藏侧栏，按 **Alt+Enter** 打开文件详情。窄窗口下按 **Esc** 可收起浮动侧栏，不影响宽窗口的固定显示偏好。选择「详情」可查文件、解码器、HDR 信号、拍摄参数及显示模式。拍摄参数按需读取，受系统安装的元数据组件影响。Adaptive 默认使用系统峰值，也能手动设置或模拟全屏亮度限制 (ABL)。Alternate Image 显示未经显示器峰值压缩的场景。两种 HDR 模式均可调参考白。「诊断」中的渲染状态会显示屏幕亮度参数，SDR 白点按 [Windows DisplayConfig 的单位定义](https://learn.microsoft.com/en-us/windows/win32/api/wingdi/ns-wingdi-displayconfig_sdr_white_level)换算。切换屏幕或更改系统显示设置时会自动更新。

展开「详情」中的「诊断」，可查看当前文件路径、解码和显示模式、色彩标记、动态照片轨道信息及 D3D11 输出尺寸。JPEG 增益图显示起始字节和长度，HEIF 显示主图与辅助图编号。重建参数来自正在显示的纹理。容器里有标记但解码失败时，面板只显示实际使用的图层和模式。

选择标题栏「分析」可查看亮度、RGB 通道直方图和像素取样。默认统计当前可见的预览像素，读数会随取景、缩放和显示参数变化。打开「分析整张原图」后，按线性 HDR 导出的方式重建整张图，在黑底合成透明区域，统计所有原图像素。缩放和屏幕设置不影响这组读数。指针取样始终显示原图坐标以及当前预览的亮度、线性 scRGB 值。

「框选原图区域」按原始分辨率统计选区内的亮度。「高光斑马纹」按自定阈值标出当前预览中的高光。波形图横向对应图像位置，纵向表示亮度。P90、P95、P99、P99.9 由分桶估算。色域占比按筛选后具有有效物理色度的像素计算，三个范围可重叠。

「高光像素占比」列出亮度达到 203、400、1000 和 2000 尼特的像素比例。各档分别统计，包括更亮的像素。点「定位最亮像素」会放大并短暂标出当前统计范围的亮度峰值。点「导出分析报告」可将统计范围、读数、直方图、波形图和色度图保存为单个 HTML 文件，离线也能打开。报告包含文件名，不嵌入原图和完整路径。

直方图中线是系统 SDR 白点，右侧每条虚线增加一档曝光。开启亮度热图可查看八档亮度分布。分屏对比同一张照片的 SDR 和自适应 HDR，分别显示在左侧和右侧，支持拖动分界线、滑块和居中按钮。进入分屏时热图暂停，退出分屏后自动恢复。在分屏中关闭热图可取消恢复。点击画面辅助旁的重置按钮可同时关闭热图和分屏。

对照 C# 和 Rust 预览时应统一模式、白点、画布大小、缩放和取景。对于大尺寸 JPEG，C# 首次打开时可能会先缩小解码。先在原版按 Ctrl+1 加载原图，等加载完成后按 Ctrl+0 适应窗口，再比较两版读数。

「色域」页显示预览的 CIE 1931 xy 分布，尚未打开图片时也可查看光谱轨迹和 D65 白点。可切换 sRGB、Display P3 和 BT.2020 边界，查看指针位置对应的 xy 坐标和色域归属。可选择忽略低于 0.01、0.1 或 1 尼特的像素。红叉代表光谱边界外的非物理色度。筛选只影响色度统计。对于含可渲染增益图的图片，开启叠加可分别查看青色 SDR、橙色 HDR 和灰色重叠区域。重叠表示处于同一个色度网格，两层亮度可能不同。「关于色域图」会根据当前模式解释单图或叠加图的读法，并提供 CIE 数据来源链接。按 F 或 F11 切换全屏，Esc 退出全屏。

从「更多选项」打开「设置」或按 Ctrl+逗号。主题可跟随系统，亦可切换为亮色和暗色。Esc 返回看图。HDR 图片默认使用 Adaptive，手动选择后会记住上次的模式。Adaptive 和 Alternate Image 的参考白默认均为 203 nits，包括 Apple HDRGainMap 照片。关闭手动覆盖后立即恢复 203 nits。屏幕的 SDR 白点和峰值亮度仍由系统提供。普通 SDR 图片临时使用 SDR，不会改变 HDR 偏好。主题、快捷键、预加载、显示模式、色域、滚轮、触控缩放、胶片栏和侧栏开关保存在 `%LOCALAPPDATA%\HDRImageViewer.Rust\viewer.ini`。手动亮度和白点覆盖仅本次运行有效。设置 `HDR_VIEWER_SETTINGS_DIR` 可指定独立测试目录。

上文列出默认按键。展开「设置」→「键盘快捷键」，可调整双图对比、锁定取景、胶片栏、侧栏、显示模式和全屏的按键，也能给分析、裁剪、导出、批量导出及前后翻图分配快捷键。点选一项后按字母键或功能键，可搭配 Ctrl 和 Shift。按退格清除、Esc 取消，重复或保留的组合会有提示。点「恢复默认快捷键」可重置所有自定义绑定。方向键、F5、F11 和内置文件操作快捷键仍然可用。

- HEIF、HEIC、AVIF 和 JPEG XL 使用现有的 `external/encoders/x64` 编解码组件。缺少时按照[编解码器说明](../docs/CODEC_UPGRADE_2026-10.md)恢复。仅测试 WIC 或 Radiance 可使用 `-SkipCodecs` 跳过复制。运行时保留 EXE 旁的 `encoders/x64` 目录。
- 增益图编码需要项目锁定版本的 `libuhdr.dll` 和 `libheif-uhdr.dll`。前者来自 `python eng/build-codecs.py` 的本机构建，位于 `external/_deps/codec-upgrade/build-ultrahdr-66821e0a261a/`。后者随常规编解码组件提供。预览包会同时带上两个 DLL。
- OpenEXR 复用[项目的原生库](../native/HdrImageViewer.Native/README.md)。先生成 x64 Release 版本，再运行 Rust 构建脚本。找不到该库时脚本会提示，其他格式仍可使用。
- 仓库包含预编译的着色器。修改 `shaders/Export.hlsl`、`shaders/Heif.hlsl`、`shaders/Fit.hlsl` 或共享 `Rendering/Shaders/GainMap.hlsl` 后，使用 `.\rust\build.ps1 -CompileShader` 重新生成单层图、空闲预览、增益图和 HDR 导出着色器。共享顶点和基础图像着色器沿用 `eng/CompileShaders.ps1`。
- 这是一份本地开发构建。编解码器的来源及许可见[项目声明](../THIRD_PARTY_NOTICES.md)。

滚轮输入通过 Windows App SDK 的 [InputPointerSource](https://learn.microsoft.com/en-us/windows/windows-app-sdk/api/winrt/microsoft.ui.input.inputpointersource) 事件获取。主窗口在启动时绑定查看画布的 ContentIsland。后续打开的批量导出窗口使用自己的列表滚动。

## 图像路径和边界

对于 10 位 BT.2020 非恒定亮度矩阵的 PQ 或 HLG 照片，查看器可把 Y、Cb、Cr 三个平面直接上传给 D3D11。保留原生 4:2:0、4:2:2 或 4:4:4 采样格式，文件详情中会显示对应的标记，例如 `YUV 4:2:0 → GPU`。CPU 仍负责 HEVC 或 AV1 解码。GPU 在滤波之前完成色度采样、颜色转换和线性化。4000 × 3000 图片的原始纹理从 91.55 MiB 分别降至 34.33、45.78 或 68.66 MiB，不含驱动对齐、预览和交换链。带透明度、ICC、增益图，或解码后颜色信息与文件标记不一致等情况沿用原来的处理方式。

直方图、波形和色域统计按块在 GPU 上累加，合并后再读回。批量亮度分析只计算报告需要的指标。在本地固定磁盘且内存充足时，后台可提前解码下一张，预读预算最多 128 MiB。网络盘、脱机文件和仅云端可用的文件跳过这项预读。

1. 后台线程用 libheif 解码主图，由 `Plane` 独占解码结果，同时保留真实行跨度、位深和 NCLX 色彩信息。查看器的单边上限为 131,072 像素，单层解码像素上限为 1 GiB。各格式还受解码器限制。
2. D3D11 从原生缓冲直接初始化不可变纹理。上传仍需 CPU 到 GPU 的传输。应用无需额外分配一份 CPU 全图和一份 CPU 预览图。纹理创建完成后即可释放原生图像。
3. GPU 对低位对齐的 10/12 位样本做归一化，按 PQ 或 HLG 解码并转换色域。缩放单层静态图片时，优先在线性光下预乘透明度后滤波。放大时只转换可见块和滤波边界。单边超过 16,384 像素时沿长边分块上传，重叠区域也计入纹理缓存。支持的分块 HDR 图片在适应窗口时优先通过计算着色器按面积缩小。计算着色器或所需的无序访问视图不可用时，尝试使用 FP32 像素着色器按相同权重累加。直接滤波在平均之后应用 HLG 系统伽马和显示曲线。临时预览纹理预算为 64 MiB。大图超过预算又需要大幅缩小时，尝试按面积累加到较小的目标纹理，保留孤立高光。无法分配纹理或设备不支持时仍可回退到原有采样路径。详见[离屏对照](PARITY.md#离屏逐像素对照)。
4. JPEG、PNG、BMP、TIFF、GIF 和 WebP 通过 WIC 读取，动图只读首帧。WebP 依赖系统解码器。PNG 读取 cICP 信息并保留 16 位样本。整数 PNG 预览与正式版一致，PQ 和 HLG 使用各自的传递函数，其余已识别的 cICP 标记使用 SDR 曲线。批量输出浮点格式时，标为线性光的 PNG 可保留负值和超白。浮点 TIFF 和 JPEG XR 通过 WIC 读取线性像素。ICC 优先解析标识和 D50 色度矩阵，可识别 P3、BT.2020、Adobe RGB、ProPhoto 等常用配置。
5. Ultra HDR JPEG 优先读取 ISO 21496-1 元数据，也可解析 Adobe XMP。WIC 分别解码主图和增益图，增益数据保留原始码值。HEIC / AVIF 通过 libheif 的 `tmap` 和 `dimg` 关联定位增益图。Apple JPEG 和 HEIF 系列辅助图使用单独的重建曲线，读取 XMP 或 MakerNote 的亮度余量。GPU 采样两张纹理，按增益、偏移、伽马和色域信息重建 HDR。切换模式无需重新解码。
6. OpenEXR 使用原生 RGBA16F 缓冲直接创建纹理。JPEG XL 在进程内用 libjxl 解码 8 位、16 位、半精度浮点和透明通道，可读取普通及 Brotli 压缩的 `jhgm` 增益图。[备用色域字段省略时](PARITY.md#jpeg-xl-增益图的备用色域)保留增益图并沿用正式版的 Display P3 默认值。同时支持[独立压缩的备用 ICC](PARITY.md#独立压缩的备用-icc)，按文件声明的色域重建。Radiance RGBE / XYZE 由 Rust 解码。
7. 优先预加载翻图方向的近邻。若在同一相册内跳出预加载范围，仍可在缓存预算内复用上一张图的纹理。这张图不会加入后台读取队列。跨过多张图片时先显示目标图，停留后再补周围的图与缺失的缩略图。普通相邻翻图不等待。默认前后各 5 张，可关闭或设为每侧 1 至 12 张。缓存按路径、文件大小和修改时间校验。普通文件还会在文件系统支持时核对卷标识、文件 ID 和更改时间，防止原图被同长度、同修改时间的文件替换后仍然导出。占位文件和重解析点跳过这项额外检查。默认跳过脱机和标有按需下载属性的条目，关闭「避免下载云端文件」后，后台预加载和胶片栏可能触发文件下载。相邻和最近查看的纹理预算会根据当前图大小、可用内存和显卡预算调整，包含增益图和多级纹理，不含当前图片、对比参考图、解码缓冲、驱动临时分配和交换链。超预算的图片仍可直接打开。
8. 文件夹索引监听变化通知，在不支持通知的目录中短暂缓存结果。目录就绪后先更新胶片栏，再分两批查询相邻文件，优先检查前后各一张。胶片栏只创建可见范围附近的控件。滚动时按文件标识复用最近的缩略图，缓存只保存在内存中。启用默认保护时，对云端占位文件只查询系统缩略图缓存，主动打开图片可能触发下载。单图加载较慢时会尝试先显示临时 SDR 预览，优先复用胶片栏缩略图，也可从本地固定磁盘读取系统已缓存的缩略图或缩小解码 JPEG。原图就绪后会替换预览。临时图不用于分析、复制和导出，双图对比和锁定取景时也不会显示。
9. 单张、裁剪和批量导出共用 GPU 转换。JPEG XL 在进程内送入 libjxl。AVIF 和 HEIC 在着色器里将 BT.2020 转为 10 位全范围 YUV，计算场景亮度统计，分别交给 libavif 和 libheif。JPEG XR 使用系统 WIC 编码器。增益图导出则将线性 BT.2100 半精度数据送入 libultrahdr。以上路径均不需要外部编码程序或临时 PNG。
10. WIC 高位深和 JPEG XL 路径可在同一窗口内复用一块 16 位 CPU 缓冲，最大 128 MiB。只有纹理上传成功后才归还缓冲，空闲约 2 秒后释放。
11. 固定磁盘上的大图在适应窗口时可以[回收原始纹理](PARITY.md#大图空闲缓存与原图恢复)。超过 64 MiB 的单层纹理进入相邻缓存后，可改存适应窗口和居中 100% 的两份 FP16 画面。按两张完整画布计算能至少节省一半时才启用，实际仅缓存图像所在的矩形，跳过空白边。直接打开的当前图只在纹理超过 128 MiB 且窗口空闲时回收。视口和显示参数不变时，两份画面可以直接切换。平移、其他倍率、分析、裁剪、导出或改变窗口时，后台重新读取原图。恢复期间可能短暂显示缩放后的缓存画面。如果文件已改变，按 F5 重新加载。

**超宽和超高图片**仍需整层解码。单独获取胶片栏缩略图时，EXR 可直接请求长边 240 像素的预览，JPEG XL 仍需整图解码。超出单张纹理尺寸时，PNG、TIFF、EXR 和单层 HDR JPEG XL 支持分块回读再拼接，仍须为完整输出分配内存。普通 JPEG 单边最多 65,535 像素，具体取决于编码器。HEIC、AVIF、JPEG XR 和增益图导出单边最多 16,384 像素，可以先裁剪到支持的尺寸。详见[分块与裁剪验证](PARITY.md#超宽和超高图片)。

目前优先显示 PQ / HLG 主图，无法解析增益图时保留主图。HEIF 和 AVIF 需要在备用色域重建时，读取 tmap 项目关联的 nclx 或 ICC，未识别时按 Display P3 处理。scRGB 1.0 对应 80 尼特，HLG 按目标屏幕峰值调整，SDR 预览使用 1000 尼特参考峰值。

显示器亮度优先采用 Windows 上报值。当峰值无效或与全屏持续亮度接近时，程序会检查当前屏幕的 EDID。复制屏幕时不使用这项补偿。这些值未经物理校准。

## 验证

```powershell
cargo +1.100.1 test --locked --release --manifest-path rust/Cargo.toml
cargo +1.100.1 clippy --locked --release --all-targets --manifest-path rust/Cargo.toml -- -D warnings
```

默认测试包括 D3D11 纹理回读、四种显示模式、PQ 和 HLG 亮度、线性光缩小、缩放、滚轮、文件导航、缓存预算和解码边界。桌面交互回归另需 Windows App Development CLI、PowerShell 7 和正式版集成测试样片。请在简体中文桌面依次运行，脚本会启动测试窗口并发送鼠标和键盘输入。测试样片与偏好使用独立临时目录。单图导出测试通过系统保存对话框输出文件，检查整图哈希、保留与重新生成的增益图裁剪、HLG PNG 的位深和色彩标记、三个重建强度的 PQ 亮度，以及 JPEG XL 编码期间的取消和临时文件清理。裁剪验证需要仓库里的 ultrahdr_app.exe。

```powershell
.\rust\test-ui.ps1 -Integration .\artifacts\integration-1.0.50
.\rust\test-right-wheel.ps1 -Integration .\artifacts\integration-1.0.50
.\rust\test-panorama.ps1
.\rust\test-fit.ps1
.\rust\test-fit.ps1 -Photo
.\rust\test-fit.ps1 -ZoomTiming
.\rust\measure-zoom.ps1
.\rust\test-languages.ps1 -Integration .\artifacts\integration-1.0.50
.\rust\test-export.ps1 -Integration .\artifacts\integration-1.0.50
.\rust\test-batch.ps1 -Integration .\artifacts\integration-1.0.50
# 在同一个窗口中间隔 70 秒导出两批 JPEG，核对解码、哈希和重试
.\rust\test-batch-idle.ps1 -Integration .\artifacts\integration-1.0.50
.\rust\test-motion.ps1
# 还需要 Windows HEVC 解码器、带 libx265 的新版 FFmpeg，SDR 显示器加 -SdrDisplay
.\rust\test-hdr-motion.ps1
```

[窗口对照测试](test-layout.ps1)、[设置页对照测试](test-settings.ps1)、[单张另存为对照测试](test-save-dialog.ps1)和[详情与分析对照测试](test-inspector.ps1)需要已解压的正式版 1.0.50.0 x64 便携包。在没有运行正式版的情况下执行下列命令，脚本使用各自独立的设置和样片副本。对照测试会移动两个测试窗口，逐点核对 PQ PNG 和 EXIF 旋转增益图 JPEG 的取样坐标。设置页检查 11 种窗宽下的控件位置，检查器还验证分组折叠状态与滑块方向键步长。另存为测试会对照两版的曲线、增益图选项和手动值，并将窗口截图保存到脚本输出的目录。测试期间需让两个程序轮流处于前台。

```powershell
$sha = (Get-FileHash .\artifacts\HdrImageViewer-1.0.50-win-x64-portable.zip).Hash
$official = ".\rust\target\compare\$sha\HdrImageViewer.exe"
.\rust\test-batch-drop.ps1 -Official $official -Viewer .\rust\target\release\hdr-image-viewer.exe
.\rust\test-zoom-motion.ps1 -Official $official
.\rust\test-inspector-motion.ps1 -Official $official
.\rust\test-inspector-sections.ps1 -Official $official -Integration .\artifacts\integration-1.0.50
.\rust\test-pan-anchor.ps1 -Official $official
.\rust\test-gamut-refresh.ps1 -Official $official -Integration .\artifacts\integration-1.0.50
.\rust\test-activation.ps1 -Official $official -Integration .\artifacts\integration-1.0.50
.\rust\test-crop-navigation.ps1 -Official $official -Integration .\artifacts\integration-1.0.50
.\rust\test-crop-navigation.ps1 -Official $official -Integration .\artifacts\integration-1.0.50 -Shortcuts
.\rust\test-crop-zoom.ps1 -Official $official -Integration .\artifacts\integration-1.0.50
.\rust\test-layout.ps1 -Official $official -Integration .\artifacts\integration-1.0.50
.\rust\test-exif.ps1 -Official $official -Integration .\artifacts\integration-1.0.50
.\rust\test-more-click.ps1 -Official $official -Integration .\artifacts\integration-1.0.50
.\rust\test-settings.ps1 -Official $official -Integration .\artifacts\integration-1.0.50
.\rust\test-save-dialog.ps1 -Official $official -Integration .\artifacts\integration-1.0.50
.\rust\test-inspector.ps1 -Official $official -Integration .\artifacts\integration-1.0.50
# 以下两项在 4K 桌面、150% 缩放下验证。测试窗口为 3650 × 2030 物理像素。
.\rust\test-inspector.ps1 -Official $official -Integration .\artifacts\integration-1.0.50 -LargeCanvas
.\rust\compare-analysis.ps1 -Official $official -Integration .\artifacts\integration-1.0.50 -Rounds 3
```

[分析面板计时](compare-analysis.ps1)按轮换顺序启动两版，可用 `-Previous` 指定第三个可执行文件。脚本从调用「分析」起计时，直到 UI 自动化首次读到完整像素数，在 1.25 秒后记录进程专用内存。结果保存到 `rust/target/analysis-*/analysis.csv`。详见[分块回读和桌面实测](PARITY.md#分析面板的回读量)。

[入场动画对照](test-inspector-sections.ps1)需要启用系统动画并保持测试窗口无遮挡。传入 `-Integration` 时检查三个标签页、胶片栏、裁剪工具和分屏滑块。不传时仅检查标签页。输出的 `sections.json` 包含逐次偏移与匹配值。

[详情栏 EXIF 对照](test-exif.ps1)在正式版和预览包中分别展开同一张照片，逐行检查文件信息和相机参数。它还生成带方向和拍摄参数的 JPEG，并核对三张源文件在操作前后的哈希。命令默认使用本地 Release 构建，`-Viewer` 可指定解压后的预览包程序。

[PNG 传递函数对照](bench/verify-png-transfer.py)用 `python -X utf8 rust/bench/verify-png-transfer.py --rust` 运行。需要正式版便携包、集成样片和下文离屏对照的依赖。它单独生成 26 个输出，与默认 97 帧对照分开。 加 `--matrix` 可另测 48 个 PNG 输入的 96 帧结果，覆盖 8 位、16 位和三个色域。

[菜单首击对照](test-more-click.ps1)在 420 × 570 DIP 窗口中用右键打开图片菜单，Esc 收起，再用鼠标点击一次「更多选项」。默认交替顺序测试两轮。`-PreviewOnly -Keyboard` 只运行 Rust 版，用 Shift+F10 打开图片菜单。`-EndOnly` 在松开鼠标一秒后才检查菜单，`-LegacyPreview` 适配仍用 ViewerMoreButton 的旧包。脚本记录窗口命中区域、展开状态和设置项可见性。测试时请让出鼠标、键盘和前台窗口。

`-CheckShortcut` 在 Rust 菜单展开后按 Esc，再直接按 I 确认可以打开详情栏。`-SkipExport` 和 `-SkipImageMenu` 可分别跳过导出对话框和图片菜单，以便单独复现。默认仍测试完整流程。结果中 `CanvasActivation` 表示启动时是否通过点击画布激活窗口。 `-HoldMs` 设置标题栏主键按住的毫秒数，默认 95，测试短按可用 12，长按可用 510。

首次打开说明还可单独运行 [test-first-flyout.ps1](test-first-flyout.ps1)，参数同检查器测试，无需 `-LargeCanvas`。默认真实点击，`-Action invoke` 即时调用按钮，`-Action cached` 提前取得调用接口后等到相同时间调用。用 `-Viewer` 指向预览包的 `HdrImageViewer.exe`。本机预览包的两次预取调用均通过，直接运行 Cargo 输出的 `hdr-image-viewer.exe` 仍观察过说明自动收起。输出表中的 `FirstVisibleMs`、`FirstMissingAfterOpenMs` 记录从调用开始到第一次检测到打开、首次检测到随后关闭的时间，单位为毫秒。

[裁剪菜单测试](test-crop-menu.ps1)和[详情开关测试](test-inspector-toggle.ps1)均使用 `-Official` 指向 1.0.50.0 主程序、`-Integration` 指向集成测试样片目录、`-Viewer` 指向解压后的 `HdrImageViewer.exe`。请在无遮挡的简体中文桌面上分别运行，脚本会激活窗口并操作鼠标。裁剪测试操作独立图片副本，检查打开其他页面、批量导出和重载后的手柄坐标。开关测试在宽、窄窗口间切换，核对标题栏和「更多选项」内的原生开关与实际详情栏状态。

[文件信息快捷键](test-info-command.ps1)和[主窗口拖放](test-drop.ps1)也使用上述三个路径参数和独立设置目录。快捷键测试默认对照 420 和 1320 DIP，加 `-Fullscreen` 测全屏和退出后的状态。拖放测试会在当前查看器上方创建临时按钮，移动鼠标并按下、释放左键。请在测试过程中保持桌面空闲。默认按正式版、Rust 顺序各运行一次，`-RustFirst` 反转顺序，`-ImagesOnly` 改用纯图片列表。脚本保留 CSV 实测数据，不写入剪贴板。

单独验证窗口高级颜色订阅可运行 `cargo +1.100.1 test --manifest-path rust/Cargo.toml --release --locked --features reference-tests display::advanced::window_color_subscription -- --ignored --nocapture --test-threads=1`。该项短暂打开 WinUI 窗口，连续两次读取高级颜色信息并检查处理程序解除订阅后的释放情况。整个过程只读取系统显示配置。

可加 `-FirstProbeDelayMs 1200` 在打开操作返回后等待 1.2 秒才开始查询自动化树。随后仍观察约 1.15 秒。等待期间出现又消失的弹窗不会被记录，`Observed=False` 只能说明查询时未找到。默认延迟为 0 毫秒。

批量和动态照片测试还需要本地 FFmpeg。所有桌面测试脚本都接受 `-Viewer`，可传入解压后的 `HdrImageViewer.exe` 绝对路径。正式版与 Rust 版的[批量 PNG 性能和内存对照](PARITY.md#批量-png-的内存占用)包含采样方法、逐像素校验和原始数据。

运行交互脚本时请预留桌面，单独运行每个脚本。若调用终端处于后台且 Windows 拒绝激活新窗口，可仅在本次测试进程设置 `$env:HDRIV_TEST_ACTIVATE_CANVAS='1'`。启动时助手会核对窗口所属进程，必要时短暂置顶并单击测试画布。默认关闭此行为。计时脚本 `compare-view.ps1 -KeepVisible` 可将两版的测试窗口分别置顶到该轮结束，保持桌面采样点可见。计时按目标进程投递按键，无需单击。

下列可选测试需要本地样图。缓存测试用两张按文件名自然排序时相邻的 BT.2020 10 位不透明测试图。单独运行 `bench::decode_and_upload` 时可以将 `HDR_VIEWER_BENCH_INPUT` 设为分号分隔的其他图片路径。

```powershell
$env:HDR_VIEWER_HEIF_SAMPLES = (Resolve-Path '.\test\heif').Path
$env:HDR_VIEWER_BENCH_INPUT = "$env:HDR_VIEWER_HEIF_SAMPLES\pq.avif;$env:HDR_VIEWER_HEIF_SAMPLES\hlg-test.heic"
cargo +1.100.1 test --locked --release --manifest-path rust/Cargo.toml bench:: -- --ignored --nocapture --test-threads=1
cargo +1.100.1 test --locked --release --manifest-path rust/Cargo.toml native_planes -- --ignored
```

增益图测试使用 C# 集成测试生成的 `codecs` 目录，其中四张 HEIF 系列样图已有对应的 libultrahdr 浮点参考文件。以下命令为另外三张 JPEG 生成同样格式的参考文件。测试按集成测试的采样网格回读 scRGB 帧，分别换算至线性 Display P3 和 BT.2020，对照阈值为相对均方根误差 2.5%。本机 7 张样图结果为 0.176% 至 0.459%。

```powershell
$env:HDR_VIEWER_VIDEO = & .\rust\bench\New-HdrMotionSamples.ps1
$env:HDR_VIEWER_INTEGRATION = (Resolve-Path '.\artifacts\integration-1.0.50').Path
$env:HDR_VIEWER_GAIN_SAMPLES = (Resolve-Path '.\artifacts\integration-1.0.50\codecs').Path
foreach ($name in 'ultrahdr-Rgb.jpg', 'ultrahdr-Monochrome.jpg', 'alternate.jpg') {
    $jpeg = Join-Path $env:HDR_VIEWER_GAIN_SAMPLES $name
    & .\external\encoders\x64\ultrahdr_app.exe -m 1 -j $jpeg -o 0 -O 4 -z "$jpeg.reference.raw"
    if ($LASTEXITCODE -ne 0) { throw "生成参考文件失败 $jpeg" }
}
cargo +1.100.1 test --locked --release --manifest-path rust/Cargo.toml -- --include-ignored --nocapture --test-threads=1
```

上面的 `--include-ignored` 还会读取主屏 EDID，需要主屏连接单独的显示目标并可读取 EDID。在远程会话、复制屏幕或缺少 EDID 的设备上，可追加 `--skip primary_monitor_descriptor` 跳过这项实机检查。默认测试包含合成数据的回退阈值和损坏输入检查。

### 后台画质对照

在仓库根目录用 PowerShell 7 运行以下命令。需要 x64 .NET 10 SDK 与运行时、正式版便携包、Python 和 NumPy，以及集成测试生成的 `gpu-pipeline`、`codecs`、`thumbnails` 和根目录 PQ PNG 样本。先按上文完成 Rust 原生组件构建。

```powershell
.\rust\compare.ps1 -Integration .\artifacts\integration-1.0.50
```

测试使用两版渲染器离屏捕获 97 对 FP16 帧，不启动查看器窗口。每次在 `rust/target/frames-*` 下保留两版原始帧、`frames.tsv`、`comparison.csv` 和 `probes.csv`，控制台列出最大的十组差异。`probes.csv` 对比 Rust 单像素回读与同版整帧的四个位置。详见[对照结果和已知偏差](PARITY.md#离屏逐像素对照)。计时仍使用原有的 `-Images` 参数，独立运行。

[Apple 实拍验证](PARITY.md#apple-增益图与实拍样片)使用的 HEIC 样片需另备。下面的 `$photo` 是本地文件路径。`-GainImage` 会在 `rust/target/frames-*` 里保留输入副本、两版帧和测量结果。尺寸均为偶数时还对照半尺寸画面。`-WithGainMap` 要求全部输入都能解码主图和增益图，可加 `-RustFirst` 反转计时顺序。最后一行会启动桌面窗口，仅适用于文中 SHA-256 对应的样片。

```powershell
.\rust\compare.ps1 -GainImage $photo
.\rust\compare.ps1 -Images @($photo) -WithGainMap
.\rust\test-apple.ps1 -Sample $photo
```

要把 D3D11 调用与透明度扫描、测光、胶片栏生成分开计时，可运行[双层图片分项测试](src/renderer/gain_bench.rs)。`$photo` 指向双层照片，长边不超过 16,384 像素。输出单位为微秒。各项使用同一份已解码数据，预热 4 次后取 61 次的中位数。`alpha scan` 强制执行完整的透明度检测，实际加载会跳过不含 Alpha 通道的 HEIF。每项独立计时，实际上传会并行处理部分工作，不能直接相加。完整加载耗时仍用 `-WithGainMap` 测量。

```powershell
$env:HDR_VIEWER_BENCH_INPUT = (Resolve-Path -LiteralPath $photo).Path
cargo +1.100.1 test --locked --release --manifest-path rust/Cargo.toml --features reference-tests gain_stage_timings -- --ignored --nocapture
```

`-GainImage` 在原尺寸和半尺寸对照中都使用完整的主图。正式版预览解码尺寸与原图不一致时，工具会调用全分辨率加载并检查结果。控制台的 `Surface` 行记录加载前后的输入尺寸。

对于含有 ISO `tmap` 的 Display P3 HEIC，可另用 [CPU 重建脚本](bench/check-iso-heic.py)核对原尺寸 Alternate Image。传入上条 `-GainImage` 命令打印的 `Reference captures in` 目录。需要支持 HEIF 增益图流组的 FFmpeg 和 FFprobe，本机使用 9.1。脚本只覆盖全范围 8 位 4:2:0、BT.601 矩阵、半尺寸单通道增益、使用主图色域的分块照片。它不适用于上面的 Apple 专有样片。结果是相对 CPU 整帧线性 RGB 的均方根误差，包含解码、插值与精度差异。

```powershell
python -X utf8 .\rust\bench\check-iso-heic.py $frames
```

[复制图片对照](bench/ClipboardReference.cs.txt)直接调用正式版的 WIC 编码方法，将返回的 PNG 和 Rust 复制数据包中的位图逐字节比较。使用普通 SDR 图片，例如 `.\rust\compare.ps1 -ClipboardImages @('.\a.jpg','.\b.png')`。样本副本和参考输出写入 `rust/target/clipboard-*`，不会写入系统剪贴板。

### 本机对照结果

预览包 589c588d 通过 217 项 Release 测试。[缩窗检查](PARITY.md#大窗口缩小后的相邻图片回收)记录 4K 下缩小窗口前后的显存回收。[桌面复测](PARITY.md#缩窗修复后的桌面复测)列出四图组和全景图组的首帧、首次往返、连续翻图和内存数据。前一个包 5e75373e 的[标题栏对照](PARITY.md#窄窗口文件名和详情栏状态)覆盖 32 个请求宽度，[解码与纹理提交](PARITY.md#pq-查表优化后的后台实测)记录五种格式在不同运行顺序下的表现。

预览包 db414999 通过 212 项 Release 测试。[原生命令栏对照](PARITY.md#原生命令栏与窄窗口菜单)记录了 24 种请求宽度、12 种语言和首击未打开的复现步骤。[解码与纹理提交实测](PARITY.md#原生命令栏更新后的后台实测)按两种运行顺序比较 PNG、AVIF、HEIC、JPEG XL 和 OpenEXR。[桌面实测](PARITY.md#原生命令栏更新后的桌面实测)记录了这个包的两组首帧、翻图延迟、内存和显存。

[预览包 ccf13a10 的桌面实测](PARITY.md#裁剪缩放更新后的桌面实测)记录 211 项 Release 测试、[裁剪缩放和全屏对照](PARITY.md#裁剪时的缩放全屏和导出)，以及四图组和全景图的可见延迟、内存和显存。

[预览包 93a68c19 的桌面实测](PARITY.md#复制和裁剪快捷键更新后的桌面实测)包含 202 项 Release 测试、223 项界面检查、[复制图片和裁剪快捷键对照](PARITY.md#复制图片和裁剪快捷键)、两组 PQ PNG 的性能与内存。

[预览包 44d8b1da 的桌面实测](PARITY.md#六处入场动画更新后的桌面实测)记录 199 项 Release 测试、221 项界面检查、[六处入场动画对照](PARITY.md#检查器胶片栏裁剪和分屏过渡)、两组 PQ PNG 的性能与内存。

[预览包 8fcccded 的桌面实测](PARITY.md#详情栏和视口修复后的桌面实测)包含四图组和全景图的首帧、连续翻图中位数与 P95、工作集和显存占用。本轮还验证 24 种窗宽，完成 221 项界面检查和 194 项 Release 测试。

[详情栏过渡与开关状态](PARITY.md#详情栏过渡与开关状态)对照窄屏叠加、宽屏停靠、键盘焦点和背景颜色。[手动缩放下的画面中心](PARITY.md#手动缩放下的画面中心)记录放大、平移后切换侧栏及改变窗口尺寸时的偏移。

预览包 d94b678a 增加了 [JPEG XL 备用 ICC 的单通道和三通道对照](PARITY.md#独立压缩的备用-icc)。190 项 Release 测试通过，独立桌面验证覆盖 24 张 JPEG XL 图片。

[预览包 55cc87f9 的桌面实测](PARITY.md#缩放过渡和高光修复后的桌面实测)记录四图组与全景图的首帧、翻图和内存。[五种格式解码计时](PARITY.md#高光和增益图修复后的解码复测)包含两种测试顺序。[缩放过渡与桌面回读](PARITY.md#缩放过渡与桌面回读)列出中间位置与到达目标倍率的时间。

[预览包 77932f2c 的桌面实测](PARITY.md#窗口复用和大图缓存更新后的实测)包含首帧、翻图、独占及共享显存。[五种格式的后台实测](PARITY.md#并行生成缩略图后的解码复测)记录解码和纹理提交。[窗口复用与裁剪翻图](PARITY.md#再次启动与裁剪中翻图)记录与正式版的交互对照。

[预览包 8e865cf1 的桌面实测](PARITY.md#底栏和导出进度更新后的实测)记录四图和全景图的首帧、翻图、内存和显存。

[单张保存界面更新后的实测](PARITY.md#单张保存界面更新后的实测)记录预览包 1864e5e8 的首帧、连续翻图、内存和显存数据。

[缓存空白边优化后的实测](PARITY.md#缓存空白边优化后的实测)记录预览包 b7aaeb80 的照片与全景图结果。[相邻纹理回收后的实测](PARITY.md#相邻纹理回收后的实测)记录预览包 fe700eec 的结果。[连续翻图测试](PARITY.md#连续翻图和大图缓存)对照默认窗口下的耗时、进程内存与专用显存。[大图空闲内存和放大测试](PARITY.md#大图空闲缓存复测)包含恢复原图前后的对照。[桌面性能对照](PARITY.md#窄窗口和裁剪界面更新后)记录了 PNG、HEIC、AVIF 和 JPEG XL 从启动或按键到桌面出现目标图片的耗时。下面保留最初的 HEIF 预览对照。含 JPEG XL、PNG、EXR 以及复用缓冲后的两轮全尺寸对照见[最新测试结果](PARITY.md#解码和上传性能)。

Ryzen 7 9850X3D、RTX 5080，两张 4000 × 3000 合成测试图，每种预热 3 次后交替测量 15 次。下表是从开始解码到 D3D11 纹理及视图创建完成的 CPU 端耗时中位数。C# 基准调用 1.0.50 发布程序集的 `DecodeDocumentAsync`，使用预先探测的文档，再通过 Vortice 创建同格式不可变纹理。两端使用相同的 libheif。未计入启动、UI 排队、实际绘制、GPU 完成或屏幕刷新。

| 输入 | C# 3072 × 2304 预览 | C# 全尺寸 | Rust 全尺寸直接上传 |
| --- | ---: | ---: | ---: |
| AVIF PQ | 116.86 ms | 111.81 ms | 101.81 ms |
| HEIC HLG | 164.89 ms | 159.72 ms | 149.43 ms |

C# 预览路径每次累计分配约 145.65 MiB 托管内存，其中两份像素数组合计约 145.55 MiB。新路径省去这两份数组，全尺寸 RGBA16 纹理的理论数据量则从 54 MiB 增至 91.55 MiB。数字没有计入驱动暂存、行对齐、缓存和其他纹理，不能用来推算整机峰值内存或完整首帧加速比。

### 相邻纹理缓存

在同一台电脑上用上述两张图片往返切换，预热 3 轮后记录 30 次缓存命中。两次独立运行中，从枚举文件夹、核对文件信息到切换纹理的 CPU 耗时中位数分别为 **0.150 ms 和 0.171 ms**，额外保留一张 91.55 MiB 的纹理。同期重新解码并提交纹理的中位数为 AVIF 102.64–103.47 ms、HEIC 145.52–148.76 ms。

缓存将解码和上传提前到后台。若翻得快于解码速度，仍可能需要等待。目录规模和存储速度也会影响切换时间。上述测量不含 Reactor 消息调度、绘制、垂直同步和屏幕刷新。
