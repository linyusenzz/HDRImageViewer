using HdrImageViewer.Infrastructure;
using HdrImageViewer.Rendering;
using HdrImageViewer.Models;
using HdrImageViewer.Presentation;
using HdrImageViewer.Services;
using HdrImageViewer.ViewModels;
using Microsoft.Graphics.Display;
using Microsoft.UI;
using Microsoft.Windows.Storage.Pickers;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Microsoft.UI.Xaml.Media.Animation;
using SharpGen.Runtime;
using System.Collections.ObjectModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using Vortice.DXGI;
using Windows.Media.Core;
using Windows.Media.Playback;
using Windows.Graphics.Imaging;
using Windows.Storage;
using Windows.System;
using Windows.UI.Core;
using Windows.ApplicationModel.DataTransfer;
using Windows.Storage.Streams;
using WinRT.Interop;

// To learn more about WinUI, the WinUI project structure,
// and more about our project templates, see: http://aka.ms/winui-project-info.

namespace HdrImageViewer.Pages;

[System.Diagnostics.CodeAnalysis.SuppressMessage(
    "Design",
    "CA1001:Types that own disposable fields should be disposable",
    Justification = "WinUI pages are never disposed by the framework; the disposable fields are cleaned up in HomePage_Unloaded, and _renderer/_lifetime intentionally live for the app's lifetime.")]
public sealed partial class HomePage : Page
{
    private const uint MonitorDefaultToNearest = 2;
    private const int ZoomRenderDebounceMilliseconds = 60;
    private const int ViewerChromeAutoHideMilliseconds = 2200;
    private const int ViewerChromeAnimationMilliseconds = 160;
    private const int InspectorAnimationMilliseconds = 180;
    private const double InspectorAnimationOffset = 24.0;
    private const double MinCropWidth = 96.0;
    private const double MinCropHeight = 72.0;
    private const double InspectorPanelWidth = 352.0;
    private const double InspectorMinimumWindowWidth = 920.0;
    private const double ViewerChromeMaxWidth = 1180.0;
    private const double PanMoveThreshold = 3.0;

    private readonly D3D11HdrRenderPipeline _renderer = new();
    private readonly CancellationTokenSource _lifetime = new();
    private readonly CancellationToken _lifetimeToken;
    private readonly FolderImageIndexCache _folderImageIndex = new();
    private DisplayInformation? _displayInformation;
    private HdrImageDocument? _currentDocument;
    private List<string> _folderImagePaths = [];
    private int _currentFolderIndex = -1;
    private FilmstripImageItem? _currentFilmstripItem;
    private bool _isFolderNavigationLoading;
    private double _zoomScale = 1.0;
    private double _targetZoomScale = 1.0;
    private double _committedZoomScale = 1.0;
    private bool _hasPendingZoomAnchor;
    private double _pendingZoomAnchorX = 0.5;
    private double _pendingZoomAnchorY = 0.5;
    private double _pendingZoomViewportX = 0.5;
    private double _pendingZoomViewportY = 0.5;
    private bool _isFitZoom = true;
    private bool _isFillZoom;
    private double _wheelNavigateAccumulator;
    private bool _isCropModeEnabled;
    private bool _isDraggingCropFrame;
    private bool _isPanning;
    private bool _panHasMoved;
    private bool _isZoomCommitInProgress;
    private bool _suppressSwapChainSizeChangedForZoom;
    private bool _hasRestoredViewerSession;
    private bool _currentNavigationIsExplicit;
    private Windows.Foundation.Point _panStartPointerPosition;
    private double _panStartScrollOffsetX;
    private double _panStartScrollOffsetY;
    private uint _panPointerId;
    private Windows.Foundation.Point _cropDragStartPointerPosition;
    private Thickness _cropDragStartMargin;
    private uint _cropDragPointerId;
    private CancellationTokenSource? _folderRefreshCts;
    private CancellationTokenSource? _zoomRenderCts;
    private CancellationTokenSource? _actualSizeCts;
    private CancellationTokenSource? _fullResolutionUpgradeCts;
    private HdrImageDocument? _fullResolutionDocument;
    private long _fullResolutionDeviceGeneration;
    private bool _zoomRenderingAttached;
    private bool _zoomRetargetPending;
    private bool _zoomTargetFit;
    private bool _zoomTargetFill;
    private readonly RetargetableViewerMotion _zoomMotion = new(1);
    private readonly Windows.UI.ViewManagement.UISettings _motionSettings = new();
    private Storyboard? _viewerChromeStoryboard;
    private bool _isPointerOverViewerChrome;
    private Microsoft.UI.Dispatching.DispatcherQueueTimer? _viewerChromeHideTimer;
    private bool _canShowSideNavigation;
    private Windows.Foundation.Point? _lastSideNavigationPointerPosition;
    private readonly Microsoft.UI.Dispatching.DispatcherQueueTimer _sideNavigationHideTimer;
    private Storyboard? _inspectorStoryboard;
    private bool _isViewerChromeVisible = true;
    private bool _hasAppliedInspectorLayout;
    private bool _inspectorTargetVisible = true;
    private bool _narrowInspectorRequested;
    private bool _inspectorIsOverlay;
    private bool _hasZoomAnimationAnchor;
    private double _zoomAnimationAnchorX = 0.5;
    private double _zoomAnimationAnchorY = 0.5;
    private double _zoomAnimationViewportX = 0.5;
    private double _zoomAnimationViewportY = 0.5;
    private readonly ImagePreloadController _imagePreloads;
    private readonly FilmstripThumbnailController _filmstripThumbnails;
    private readonly ImageLoadController _imageLoads;
    private readonly ImageLoadController _companionLoads;
    private Microsoft.UI.Dispatching.DispatcherQueueTimer? _filmstripViewportTimer;
    private bool _isCompanionMediaPreparing;
    private AppUserSettings _settings = AppSettingsService.Current;
    private bool _updatingHdrModeControls;
    private bool _isImmersiveEventAttached;
    private bool _isDisplayInformationEventAttached;
    private bool _isSettingsEventAttached;
    private bool _isExportInProgress;
    private bool _useXamlFallbackLayoutAspectRatio;
    private double? _xamlFallbackDisplayAspectRatio;
    private double? _preparedDisplayAspectRatio;
    private uint _fallbackPixelWidth;
    private uint _fallbackPixelHeight;
    private sealed record PreparedSdrFrame(BitmapImage Bitmap, uint Width, uint Height);
    private MediaPlayer? _livePhotoMediaPlayer;
    private ScrollViewer? _filmstripScrollViewer;
    private bool _isCompanionMediaPlaybackActive;
    private bool _isShutDown;
    private IntPtr _cachedMonitorHandle;
    private double? _cachedDxgiPeakNits;
    private double? _cachedDxgiFullFrameNits;
    private string _cachedDxgiDetails = "DXGI output unavailable";
    private string? _cachedDxgiDeviceName;
    private EdidHdrMetadata? _cachedEdidMetadata;
    private bool _displayOutputCacheValid;

    public ImageWorkspaceViewModel ViewModel { get; } = new();

    public RangeObservableCollection<FilmstripImageItem> FilmstripItems { get; } = [];

    public static Visibility BoolToVisibility(bool value) =>
        value ? Visibility.Visible : Visibility.Collapsed;

    public static Visibility InverseBoolToVisibility(bool value) =>
        value ? Visibility.Collapsed : Visibility.Visible;

    public static string ThumbnailPlaceholderGlyph(bool hasError) => hasError ? "\uE783" : "\uEB9F";

    public static string CompanionMuteGlyph(bool muted) =>
        muted ? "\uE74F" : "\uE767";

    private enum CropExportMode
    {
        SdrPreview,
        GainMapPreserve,
        UltraHdrConvert,
        SingleLayerHdr,
    }

    private enum SaveAsExportMode
    {
        SingleLayerHdr,
        UltraHdrConvert,
        GainMapPreserve,
    }

    public HomePage()
    {
        _lifetimeToken = _lifetime.Token;
        InitializeComponent();
        InitializeLocalizedUI();
        _renderer.HeatmapPresentationChanged += UpdateLuminanceHeatmapControls;
        InitializeViewerChrome();
        _filmstripThumbnails = new FilmstripThumbnailController(FilmstripItems, _lifetimeToken);
        _imagePreloads = new ImagePreloadController(_lifetimeToken);
        _imageLoads = new ImageLoadController(_lifetimeToken);
        _companionLoads = new ImageLoadController(_lifetimeToken);
        _filmstripViewportTimer = DispatcherQueue.CreateTimer();
        _filmstripViewportTimer.Interval = TimeSpan.FromMilliseconds(80);
        _filmstripViewportTimer.IsRepeating = false;
        _filmstripViewportTimer.Tick += (_, _) => QueueVisibleFilmstripThumbnails();
        _viewerChromeHideTimer = DispatcherQueue.CreateTimer();
        _viewerChromeHideTimer.Interval = TimeSpan.FromMilliseconds(ViewerChromeAutoHideMilliseconds);
        _viewerChromeHideTimer.Tick += ViewerChromeHideTimer_Tick;
        _sideNavigationHideTimer = DispatcherQueue.CreateTimer();
        _sideNavigationHideTimer.Interval = _viewerChromeHideTimer.Interval;
        _sideNavigationHideTimer.IsRepeating = false;
        _sideNavigationHideTimer.Tick += SideNavigationHideTimer_Tick;
        UpdateFolderNavigationOverlay();
        UpdateZoomControls();
        Loaded += HomePage_Loaded;
        Unloaded += HomePage_Unloaded;
    }

    private void InitializeLocalizedUI()
    {
        // Surfaces & player
        AutomationProperties.SetName(HdrSwapChainHost, Localization.GetString("SurfaceHdrHost"));
        AutomationProperties.SetName(ImageScroller, Localization.GetString("SurfaceImageCanvas"));
        AutomationProperties.SetName(FallbackImage, Localization.GetString("SurfacePreviewFallback"));
        AutomationProperties.SetName(LivePhotoButton, Localization.GetString("LivePhotoPlay"));
        AutomationProperties.SetName(LivePhotoMuteToggle, Localization.GetString("LivePhotoMute"));
        ToolTipService.SetToolTip(LivePhotoMuteToggle, Localization.GetString("LivePhotoMute"));
        ToolTipService.SetToolTip(ComparisonDivider, Localization.GetString("ComparisonDividerToolTip"));

        // Context menu items
        SaveAsMenuItem.Text = Localization.GetString("ContextMenuSaveAs");
        CopyImageMenuItem.Text = Localization.GetString("ContextMenuCopy");
        CopyPathMenuItem.Text = Localization.GetString("ContextMenuCopyPath");
        ShowInExplorerMenuItem.Text = Localization.GetString("ContextMenuShowInExplorer");
        FileInfoMenuItem.Text = Localization.GetString("ContextMenuFileInfo");
        DeleteImageMenuItem.Text = Localization.GetString("ContextMenuDelete");

        // Side nav
        AutomationProperties.SetName(SidePreviousImageButton, Localization.GetString("NavPrevious"));
        ToolTipService.SetToolTip(SidePreviousImageButton, Localization.GetString("NavPrevious"));
        AutomationProperties.SetName(SideNextImageButton, Localization.GetString("NavNext"));
        ToolTipService.SetToolTip(SideNextImageButton, Localization.GetString("NavNext"));

        // Top action bar
        AutomationProperties.SetName(TopBatchExportButton, Localization.GetString("TopToolbarBatchExport"));
        ToolTipService.SetToolTip(TopBatchExportButton, Localization.GetString("TopToolbarBatchExport"));
        AutomationProperties.SetName(TopViewerToolsButton, Localization.GetString("ToolbarViewerTools"));
        ToolTipService.SetToolTip(TopViewerToolsButton, Localization.GetString("ToolbarViewerToolsToolTip"));
        AutomationProperties.SetName(TopInspectorToggleButton, Localization.GetString("TopToolbarToggleInspector"));
        ToolTipService.SetToolTip(TopInspectorToggleButton, Localization.GetString("InspectorToggleHide"));
        AutomationProperties.SetName(TopCropButton, Localization.GetString("TopToolbarCrop"));
        ToolTipService.SetToolTip(TopCropButton, Localization.GetString("TopToolbarCrop"));

        // Crop overlay & thumbs
        AutomationProperties.SetName(CropTopThumb, Localization.GetString("CropHandleTop"));
        AutomationProperties.SetName(CropBottomThumb, Localization.GetString("CropHandleBottom"));
        AutomationProperties.SetName(CropLeftThumb, Localization.GetString("CropHandleLeft"));
        AutomationProperties.SetName(CropRightThumb, Localization.GetString("CropHandleRight"));
        AutomationProperties.SetName(CropTopLeftThumb, Localization.GetString("CropHandleTopLeft"));
        AutomationProperties.SetName(CropTopRightThumb, Localization.GetString("CropHandleTopRight"));
        AutomationProperties.SetName(CropBottomLeftThumb, Localization.GetString("CropHandleBottomLeft"));
        AutomationProperties.SetName(CropBottomRightThumb, Localization.GetString("CropHandleBottomRight"));
        AutomationProperties.SetName(CropExportModeSelector, Localization.GetString("CropExportMode"));
        AutomationProperties.SetName(CropHdrTransferSelector, Localization.GetString("CropHdrCurve"));
        AutomationProperties.SetName(CropUltraHdrGainMapModeSelector, Localization.GetString("CropUltraHdrGainMapMode"));
        AutomationProperties.SetName(CropUltraHdrBaseGamutSelector, Localization.GetString("CropUltraHdrBaseGamut"));
        AutomationProperties.SetName(CancelCropButton, Localization.GetString("CropCancel"));
        CancelCropButton.Content = Localization.GetString("CropCancel");
        AutomationProperties.SetName(ApplyCropButton, Localization.GetString("CropApply"));
        ApplyCropButton.Content = Localization.GetString("CropApply");

        CropModeSdrPreviewItem.Content = Localization.GetString("CropModeSdrPreview");
        CropModeGainMapPreserveItem.Content = Localization.GetString("CropModeGainMapLossless");
        CropModeUltraHdrConvertItem.Content = Localization.GetString("CropModeConvertToUltraHdr");
        CropModeSingleLayerHdrItem.Content = Localization.GetString("CropModeSingleLayerHdr");
        CropUltraHdrMonoItem.Content = Localization.GetString("CropUltraHdrMonochrome");
        CropUltraHdrRgbItem.Content = Localization.GetString("SaveAsGainMapRgb");
        CropUltraHdrBaseGamutP3Item.Content = Localization.GetString("CropUltraHdrBaseGamutP3");

        // Photo toolbar overlay
        AutomationProperties.SetName(OpenImageButton, Localization.GetString("ToolbarOpenImage"));
        ToolTipService.SetToolTip(OpenImageButton, Localization.GetString("ToolbarOpen"));
        AutomationProperties.SetName(ReloadImageButton, Localization.GetString("ToolbarReloadImage"));
        ToolTipService.SetToolTip(ReloadImageButton, Localization.GetString("ToolbarReload"));
        AutomationProperties.SetName(PreviousImageButton, Localization.GetString("NavPrevious"));
        ToolTipService.SetToolTip(PreviousImageButton, Localization.GetString("NavPrevious"));
        AutomationProperties.SetName(ImageFilmstrip, Localization.GetString("FilmstripAutomationName"));
        AutomationProperties.SetName(NextImageButton, Localization.GetString("NavNext"));
        ToolTipService.SetToolTip(NextImageButton, Localization.GetString("NavNext"));
        AutomationProperties.SetName(SingleLayerHdrSaveAsButton, Localization.GetString("ToolbarSingleLayerSaveAs"));
        ToolTipService.SetToolTip(SingleLayerHdrSaveAsButton, Localization.GetString("ToolbarSingleLayerSaveAsToolTip"));
        AutomationProperties.SetName(ZoomOutButton, Localization.GetString("ToolbarZoomOut"));
        ToolTipService.SetToolTip(ZoomOutButton, Localization.GetString("ToolbarZoomOut"));
        AutomationProperties.SetName(ZoomInButton, Localization.GetString("ToolbarZoomIn"));
        ToolTipService.SetToolTip(ZoomInButton, Localization.GetString("ToolbarZoomIn"));
        AutomationProperties.SetName(ActualSizeButton, Localization.GetString("ToolbarZoomActual"));
        ToolTipService.SetToolTip(ActualSizeButton, Localization.GetString("ToolbarZoomActual"));
        AutomationProperties.SetName(ZoomFitButton, Localization.GetString("ToolbarZoomFit"));
        ToolTipService.SetToolTip(ZoomFitButton, Localization.GetString("ToolbarZoomFit"));
        AutomationProperties.SetName(FullScreenButton, Localization.GetString("ToolbarFullScreen"));
        ToolTipService.SetToolTip(FullScreenButton, Localization.GetString("ToolbarFullScreen"));
        AutomationProperties.SetName(ZoomFillButton, Localization.GetString("ToolbarZoomFillCanvas"));
        ToolTipService.SetToolTip(ZoomFillButton, Localization.GetString("ToolbarZoomFillCanvas"));

        // Inspector tabs & scroll
        InspectorDetailsTab.Text = Localization.GetString("InspectorTabDetails.Text");
        InspectorAnalysisTab.Text = Localization.GetString("InspectorTabAnalysis.Text");
        InspectorGamutTab.Text = Localization.GetString("InspectorTabGamut.Text");
        AutomationProperties.SetName(InspectorScroll, Localization.GetString("InspectorDetailsHeader"));
        FileExpander.Header = Localization.GetString("InspectorSectionFile.Header");
        ExifExpander.Header = Localization.GetString("InspectorSectionExifHeader");
        HdrInfoExpander.Header = Localization.GetString("InspectorSectionHdrInfoHeader");
        DisplayModeExpander.Header = Localization.GetString("InspectorSectionDisplayMode.Header");
        DiagnosticsExpander.Header = Localization.GetString("InspectorSectionDiagnostic.Header");

        HdrPreviewModeSdrItem.Content = Localization.GetString("HdrPreviewModeSdr");
        HdrPreviewModeAdaptiveItem.Content = Localization.GetString("HdrPreviewModeAdaptive");
        HdrPreviewModeAlternateItem.Content = Localization.GetString("HdrPreviewModeAlternate");
        HdrPreviewModeGainMapItem.Content = Localization.GetString("HdrPreviewModeGainMap");
        HdrHeadroomSystemAutoItem.Content = Localization.GetString("HdrHeadroomSystemAuto");
        HdrHeadroomManualItem.Content = Localization.GetString("HdrHeadroomManualOverride");
        HdrHeadroomAblItem.Content = Localization.GetString("HdrHeadroomAblSimulation");

        AutomationProperties.SetName(HdrPreviewModeSelector, Localization.GetString("InspectorHdrDisplayMode"));
        SdrWhiteHeaderLabel.Text = Localization.GetString("InspectorCustomWhiteNits");
        AutomationProperties.SetName(SdrWhiteOverrideToggle, Localization.GetString("InspectorCustomWhiteNits"));
        ToolTipService.SetToolTip(SdrWhiteOverrideToggle, Localization.GetString("InspectorCustomWhiteNitsToolTip"));
        AutomationProperties.SetName(InspectorSectionSelector, Localization.GetString("InspectorSectionSelectorName"));
        AutomationProperties.SetName(SdrWhiteSlider, Localization.GetString("InspectorCustomWhiteNits"));
        AutomationProperties.SetName(HdrHeadroomModeSelector, Localization.GetString("InspectorHeadroomSource"));
        AutomationProperties.SetName(HdrGainSlider, Localization.GetString("InspectorTargetHeadroom"));
        AutomationProperties.SetName(ResetHdrGainToDisplayPeakButton, Localization.GetString("InspectorResetToPeak"));
        ToolTipService.SetToolTip(ResetHdrGainToDisplayPeakButton, Localization.GetString("InspectorResetToPeak"));
        ResetHdrGainToDisplayPeakButton.Content = Localization.GetString("InspectorReset.Content");
        AutomationProperties.SetName(RenderStatusTextBox, Localization.GetString("InspectorRenderStatus"));

        // Gamut tools panel
        AutomationProperties.SetName(RefreshGamutButton, Localization.GetString("GamutRefreshAnalysis"));
        ToolTipService.SetToolTip(RefreshGamutButton, Localization.GetString("GamutRefreshToolTip"));
        AutomationProperties.SetName(ChromaticityCanvas, Localization.GetString("GamutDiagramDescription"));
        AutomationProperties.SetName(SrgbBoundaryToggle, Localization.GetString("GamutShowSrgbBoundary"));
        AutomationProperties.SetName(P3BoundaryToggle, Localization.GetString("GamutShowDisplayP3Boundary"));
        AutomationProperties.SetName(Bt2020BoundaryToggle, Localization.GetString("GamutShowBt2020Boundary"));
        GamutSummaryText.Text = Localization.GetString("GamutSummaryText.Text");
        ChromaticitySampleText.Text = Localization.GetString("ChromaticitySampleText.Text");
        ChromaticityGamutText.Text = Localization.GetString("ChromaticityGamutText.Text");
        GamutAboutButton.Content = Localization.GetString("GamutAboutButton.Content");
        GamutAboutDescriptionText.Text = Localization.GetString("GamutAboutDescription.Text");
        GamutAboutDataSourceText.Text = Localization.GetString("GamutCieNotice.Text");

        // Viewer tools panel
        AutomationProperties.SetName(RefreshAnalysisButton, Localization.GetString("HistogramRefresh"));
        ToolTipService.SetToolTip(RefreshAnalysisButton, Localization.GetString("HistogramRefreshToolTip"));
        AutomationProperties.SetName(LuminanceHistogram, Localization.GetString("HistogramDescription"));
        HistogramEmptyText.Text = Localization.GetString("HistogramEmptyText.Text");
        HistogramWhiteText.Text = Localization.GetString("HistogramWhiteText.Text");
        AnalysisSummary.Text = Localization.GetString("AnalysisSummary.Text");
        AutomationProperties.SetName(ResetViewerToolsButton, Localization.GetString("AnalysisCloseAssist"));
        ToolTipService.SetToolTip(ResetViewerToolsButton, Localization.GetString("AnalysisCloseAssistToolTip"));
        AutomationProperties.SetName(ComparisonToggle, Localization.GetString("AnalysisSplitScreen"));
        ToolTipService.SetToolTip(ComparisonToggle, Localization.GetString("AnalysisSplitScreenToolTip"));
        AutomationProperties.SetName(CenterComparisonButton, Localization.GetString("AnalysisCenterComparison.Content"));
        ToolTipService.SetToolTip(CenterComparisonButton, Localization.GetString("AnalysisCenterComparisonToolTip"));
        CenterComparisonButton.Content = Localization.GetString("AnalysisCenterComparison.Content");
        AutomationProperties.SetName(ComparisonSlider, Localization.GetString("AnalysisComparisonSlider"));
        InitializeLuminanceHeatmapLegend();
        PixelSampleText.Text = Localization.GetString("PixelSampleText.Text");
        AnalysisAboutValuesButton.Content = Localization.GetString("AnalysisAboutValuesButton.Content");
        AnalysisAboutValuesText.Text = Localization.GetString("AnalysisAboutValuesDescription.Text");

        // Export overlay
        ExportProgressTitleText.Text = Localization.GetString("ExportOverlayTitle.Text");
        ExportProgressDetailText.Text = Localization.GetString("ExportOverlayPreparing.Text");
        CancelExportButton.Content = Localization.GetString("ExportOverlayCancel.Content");
        AutomationProperties.SetName(CancelExportButton, Localization.GetString("ExportOverlayCancel.Content"));
    }

    private void InitializeLivePhotoPlayer()
    {
        var previous = _livePhotoMediaPlayer;
        _livePhotoMediaPlayer = new MediaPlayer
        {
            IsMuted = ViewModel.IsCompanionMediaMuted,
        };
        _livePhotoMediaPlayer.MediaOpened += LivePhotoMediaPlayer_MediaOpened;
        _livePhotoMediaPlayer.MediaEnded += LivePhotoMediaPlayer_MediaEnded;
        _livePhotoMediaPlayer.MediaFailed += LivePhotoMediaPlayer_MediaFailed;
        _livePhotoMediaPlayer.PlaybackSession.PlaybackStateChanged += LivePhotoMediaPlayer_PlaybackStateChanged;
        LivePhotoPlayer.SetMediaPlayer(_livePhotoMediaPlayer);
        if (previous is not null)
        {
            DetachAndDisposeLivePhotoPlayerInstance(previous);
        }
    }

    private void DetachAndDisposeLivePhotoPlayerInstance(MediaPlayer player)
    {
        player.MediaOpened -= LivePhotoMediaPlayer_MediaOpened;
        player.MediaEnded -= LivePhotoMediaPlayer_MediaEnded;
        player.MediaFailed -= LivePhotoMediaPlayer_MediaFailed;
        try
        {
            player.PlaybackSession.PlaybackStateChanged -= LivePhotoMediaPlayer_PlaybackStateChanged;
        }
        catch
        {
        }

        try
        {
            player.Source = null;
        }
        catch
        {
        }

        player.Dispose();
    }

    private void ReleaseLivePhotoPlayer()
    {
        var player = _livePhotoMediaPlayer;
        _livePhotoMediaPlayer = null;
        LivePhotoPlayer?.SetMediaPlayer(null);
        if (player is not null)
        {
            DetachAndDisposeLivePhotoPlayerInstance(player);
        }

        DisposeCompanionMediaSource();
    }

    private void HandleUnexpectedUiException(Exception ex)
    {
        if (ex is OperationCanceledException or ObjectDisposedException || _lifetimeToken.IsCancellationRequested)
        {
            return;
        }

        App.LogUnhandledUiException("HomePage", ex);
        ViewModel.UpdateRenderStatus($"{ex.GetType().Name}: {ex.Message}");
    }

    internal async void NotifyWindowPositionChanged()
    {
        try
        {
            if (_isShutDown || !IsLoaded || App.MainWindow is null || _lifetimeToken.IsCancellationRequested)
            {
                return;
            }

            var hwnd = WindowNative.GetWindowHandle(App.MainWindow);
            var monitor = MonitorFromWindow(hwnd, MonitorDefaultToNearest);
            if (_displayOutputCacheValid && monitor != IntPtr.Zero && monitor == _cachedMonitorHandle)
            {
                return;
            }

            RefreshRendererDisplayConfiguration(forceOutputQuery: true);
            UpdateSdrWhiteControls();
            UpdateHdrGainValueText();
            await PresentViewportAsync(_lifetimeToken);
            if (!_lifetimeToken.IsCancellationRequested)
            {
                ViewModel.UpdateRenderStatus(_renderer.LastRenderStatus);
                ScheduleAnalysisAutoRefresh();
            }
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    internal void Shutdown()
    {
        if (_isShutDown)
        {
            return;
        }

        _isShutDown = true;
        try
        {
            _lifetime.Cancel();
        }
        catch (ObjectDisposedException)
        {
        }

        CleanupViewerSubsystems();
        DisposeClipboardStream();
        if (_batchExportWindow is { } batchWindow)
        {
            _batchExportWindow = null;
            try
            {
                batchWindow.Close();
            }
            catch
            {
            }
        }

        _renderer.HeatmapPresentationChanged -= UpdateLuminanceHeatmapControls;
        _renderer.Dispose();
        _lifetime.Dispose();
    }

    private async void HomePage_Loaded(object sender, RoutedEventArgs e)
    {
        try
        {
            CleanupLegacyMotionPhotoTempDirectoryOnce();
            AttachFilmstripScrollViewer();
            InitializeDisplayInformation();
            AttachSettingsChanged();
            _settings = AppSettingsService.Current;
            RefreshRendererDisplayConfiguration();
            if (App.MainWindow is MainWindow mainWindow)
            {
                if (!_isImmersiveEventAttached)
                {
                    mainWindow.ImmersiveViewingChanged += MainWindow_ImmersiveViewingChanged;
                    _isImmersiveEventAttached = true;
                }

                ApplyImmersiveViewingState(mainWindow.IsImmersiveViewing);
            }

            ApplyViewerSettings();

            _renderer.Attach(HdrSwapChainHost);
            await PresentViewportAsync();
            _lifetimeToken.ThrowIfCancellationRequested();
            if (!_hasRestoredViewerSession && !ViewModel.HasImage)
            {
                _hasRestoredViewerSession = true;
                await RestoreViewerSessionAsync();
            }
        }
        catch (OperationCanceledException)
        {
        }
        catch (ObjectDisposedException)
        {
        }
        catch (Exception ex)
        {
            ViewModel.UpdateRenderStatus(Localization.GetString("StatusPageLoadFailedFormat", ex.GetType().Name, ex.Message));
        }
    }

    private void HomePage_Unloaded(object sender, RoutedEventArgs e)
    {
        CleanupViewerSubsystems();
    }

    private void CleanupViewerSubsystems()
    {
        StopCompanionMediaPlayback(resetSource: true);
        _inspectorStoryboard?.Stop();
        _viewerChromeStoryboard?.Stop();
        _analysisAutoRefreshTimer?.Stop();
        DetachSettingsChanged();
        DetachZoomRendering();
        DetachFilmstripScrollViewer();
        _viewportPresentTimer?.Stop();

        if (_displayInformation is not null && _isDisplayInformationEventAttached)
        {
            _displayInformation.AdvancedColorInfoChanged -= DisplayInformation_AdvancedColorInfoChanged;
            _isDisplayInformationEventAttached = false;
        }

        _imagePreloads.Dispose();
        _imageLoads.Dispose();
        _companionLoads.Dispose();
        _filmstripViewportTimer?.Stop();
        CancelAndDispose(ref _folderRefreshCts);
        _folderImageIndex.Dispose();
        _filmstripThumbnails.Dispose();
        CancelAndDispose(ref _zoomRenderCts);
        CancelAndDispose(ref _fullResolutionUpgradeCts);
        _actualSizeCts?.Cancel();
        _viewerChromeHideTimer?.Stop();
        _sideNavigationHideTimer.Stop();
        SideNavigationFadeIn.Stop();
        SideNavigationFadeOut.Stop();
        if (App.MainWindow is MainWindow mainWindow && _isImmersiveEventAttached)
        {
            mainWindow.ImmersiveViewingChanged -= MainWindow_ImmersiveViewingChanged;
            _isImmersiveEventAttached = false;
        }

        ReleaseLivePhotoPlayer();
    }

    private void HomeRoot_SizeChanged(object sender, SizeChangedEventArgs e)
    {
        ApplyInspectorLayout();
        UpdateFilmstripChromeLayout();
    }

    private void MainWindow_ImmersiveViewingChanged(object? sender, bool isImmersive)
    {
        ApplyImmersiveViewingState(isImmersive);
    }

    private void ApplyImmersiveViewingState(bool isImmersive)
    {
        ApplyInspectorLayout(isImmersive);
        TopActionBar.Visibility = isImmersive ? Visibility.Collapsed : Visibility.Visible;
        Grid.SetRow(PhotoToolbarOverlay, isImmersive ? 1 : 2);
        PhotoToolbarOverlay.VerticalAlignment = isImmersive ? VerticalAlignment.Bottom : VerticalAlignment.Stretch;
        UpdateFolderNavigationOverlay();
        FullScreenIcon.Glyph = isImmersive ? "\uE73F" : "\uE740";
        ToolTipService.SetToolTip(FullScreenButton, isImmersive ? Localization.GetString("ToolbarExitFullScreen") : Localization.GetString("ToolbarFullScreen"));
        ShowViewerChromeTemporarily();
        UpdateFilmstripChromeLayout();
        _ = ApplyViewportResizeAsync();
    }

    private void ApplyInspectorLayout(bool? immersiveOverride = null)
    {
        if (InspectorPanel is null || InspectorColumn is null || InspectorPanelTransform is null)
        {
            return;
        }

        var isImmersive = immersiveOverride
            ?? (App.MainWindow is MainWindow mainWindow && mainWindow.IsImmersiveViewing);
        var hasInspectorWidth = HomeRoot.ActualWidth >= InspectorMinimumWindowWidth;
        var showInspector = !_isCropModeEnabled && _settings.ShowInspectorPanel && !isImmersive && (hasInspectorWidth || _narrowInspectorRequested);
        var overlayChanged = _inspectorIsOverlay != !hasInspectorWidth;
        _inspectorIsOverlay = !hasInspectorWidth;
        Grid.SetColumn(InspectorPanel, _inspectorIsOverlay ? 0 : 1);
        Grid.SetColumnSpan(InspectorPanel, _inspectorIsOverlay ? 2 : 1);
        InspectorPanel.HorizontalAlignment = _inspectorIsOverlay ? HorizontalAlignment.Right : HorizontalAlignment.Stretch;
        InspectorPanel.Width = _inspectorIsOverlay ? Math.Min(InspectorPanelWidth - 28, Math.Max(240, HomeRoot.ActualWidth - 32)) : double.NaN;
        if (TopInspectorToggleButton is not null)
        {
            TopInspectorToggleButton.IsChecked = showInspector;
            TopInspectorToggleButton.Visibility = isImmersive
                ? Visibility.Collapsed
                : Visibility.Visible;
            ToolTipService.SetToolTip(
                TopInspectorToggleButton,
                showInspector ? Localization.GetString("InspectorToggleHide") : Localization.GetString("InspectorToggleShow"));
        }

        CropToolsPanel.Visibility = _isCropModeEnabled ? Visibility.Visible : Visibility.Collapsed;
        Grid.SetColumn(CropToolsPanel, _inspectorIsOverlay ? 0 : 1);
        Grid.SetColumnSpan(CropToolsPanel, _inspectorIsOverlay ? 2 : 1);
        // In a narrow window, crop controls get their own row so every handle remains reachable.
        var cropBelowImage = _isCropModeEnabled && !hasInspectorWidth;
        Grid.SetRow(CropToolsPanel, cropBelowImage ? 1 : 0);
        CropToolsPanel.HorizontalAlignment = HorizontalAlignment.Stretch;
        CropToolsPanel.Width = double.NaN;
        CropToolsPanel.MaxHeight = cropBelowImage ? Math.Max(160, Math.Min(240, HomeRoot.ActualHeight * 0.45)) : double.PositiveInfinity;
        if (_isCropModeEnabled)
        {
            SetInspectorLayoutImmediate(false);
            return;
        }

        var shouldAnimate = _hasAppliedInspectorLayout
            && !overlayChanged
            && _motionSettings.AnimationsEnabled;
        _hasAppliedInspectorLayout = true;
        if (!shouldAnimate)
        {
            SetInspectorLayoutImmediate(showInspector);
        }
        else
        {
            AnimateInspectorLayout(showInspector);
        }

        if (showInspector)
        {
            ScheduleAnalysisAutoRefresh();
        }
    }

    private async Task ApplyViewportResizeAsync()
    {
        double anchorX = 0.5, anchorY = 0.5, anchorViewportX = 0.5, anchorViewportY = 0.5;
        var preserveAnchor = !_isFitZoom && !_isFillZoom
            && TryCaptureViewportAnchor(out anchorX, out anchorY, out anchorViewportX, out anchorViewportY);
        await Task.Yield();
        UpdateImageSurfaceLayout();
        if (preserveAnchor)
        {
            RestoreViewportAnchor(anchorX, anchorY, anchorViewportX, anchorViewportY);
        }
        else
        {
            CenterScrollableImage();
        }

        RefreshRendererDisplayConfiguration();
        await PresentViewportAsync();
        ViewModel.UpdateRenderStatus(_renderer.LastRenderStatus);
    }

    private async void OpenImage_Click(object sender, RoutedEventArgs e)
    {
        try
        {
            await OpenImageFromPickerAsync();
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private async Task OpenImageFromPickerAsync()
    {
        if (_isExportInProgress)
        {
            return;
        }

        var picker = new FileOpenPicker(GetMainWindowId())
        {
            SuggestedStartLocation = PickerLocationId.PicturesLibrary,
            ViewMode = PickerViewMode.Thumbnail,
        };

        foreach (var fileType in DecoderCatalog.FileTypeFilter)
        {
            picker.FileTypeFilter.Add(fileType);
        }

        var file = await picker.PickSingleFileAsync();
        if (file is null)
        {
            return;
        }

        _ = await LoadImagePathAsync(file.Path, invalidateRendererCache: true);
    }

    private static WindowId GetMainWindowId()
    {
        return App.MainWindow?.AppWindow.Id
            ?? throw new InvalidOperationException(Localization.GetString("ErrorMainWindowNotInit"));
    }

    private void Page_DragOver(object sender, DragEventArgs e)
    {
        if (e.DataView.Contains(StandardDataFormats.StorageItems))
        {
            e.AcceptedOperation = DataPackageOperation.Copy;
            e.DragUIOverride.Caption = Localization.GetString("DragDropOpenCaption");
            e.DragUIOverride.IsCaptionVisible = true;
            e.DragUIOverride.IsContentVisible = true;
            e.DragUIOverride.IsGlyphVisible = true;
        }
        else
        {
            e.AcceptedOperation = DataPackageOperation.None;
        }
    }

    private async void Page_Drop(object sender, DragEventArgs e)
    {
        if (!e.DataView.Contains(StandardDataFormats.StorageItems))
        {
            return;
        }

        try
        {
            var items = await e.DataView.GetStorageItemsAsync();
            var paths = items
                .OfType<StorageFile>()
                .Select(file => file.Path)
                .Where(path => !string.IsNullOrWhiteSpace(path) && IsSupportedImagePath(path))
                .Distinct(StringComparer.OrdinalIgnoreCase)
                .ToList();

            if (paths.Count == 0)
            {
                ViewModel.UpdateRenderStatus(Localization.GetString("StatusDragDropNoSupportedFiles"));
                return;
            }

            await LoadDroppedImagePathsAsync(paths);
        }
        catch (Exception ex)
        {
            ViewModel.UpdateRenderStatus(Localization.GetString("StatusDragDropFailedFormat", ex.GetType().Name, ex.Message));
        }
    }

    private async Task LoadDroppedImagePathsAsync(IReadOnlyList<string> paths)
    {
        if (paths.Count == 0)
        {
            return;
        }

        if (paths.Count == 1)
        {
            await LoadImagePathAsync(paths[0], invalidateRendererCache: true);
            return;
        }

        await LoadImagePathAsync(paths[0], invalidateRendererCache: true, explicitNavigationPaths: paths);
        ViewModel.UpdateRenderStatus($"{_renderer.LastRenderStatus}; {Localization.GetString("StatusDragDropLoadedCountFormat", paths.Count)}");
    }

    public async Task OpenImagePathsAsync(IReadOnlyList<string> paths)
    {
        var supportedPaths = paths
            .Where(path => !string.IsNullOrWhiteSpace(path) && IsSupportedImagePath(path))
            .Distinct(StringComparer.OrdinalIgnoreCase)
            .ToList();

        if (supportedPaths.Count == 0)
        {
            ViewModel.UpdateRenderStatus(Localization.GetString("StatusSystemAssociationNotHandled"));
            return;
        }

        await LoadDroppedImagePathsAsync(supportedPaths);
        if (supportedPaths.Count == 1)
        {
            ViewModel.UpdateRenderStatus($"{_renderer.LastRenderStatus}; {Localization.GetString("StatusSystemAssociationOpened")}");
        }
        else
        {
            ViewModel.UpdateRenderStatus($"{_renderer.LastRenderStatus}; {Localization.GetString("StatusSystemAssociationOpenedCountFormat", supportedPaths.Count)}");
        }
    }

    private async void ReloadImage_Click(object sender, RoutedEventArgs e)
    {
        try
        {
            if (string.IsNullOrWhiteSpace(ViewModel.FilePath))
            {
                return;
            }

            _ = await LoadImagePathAsync(ViewModel.FilePath, invalidateRendererCache: true, preserveNavigationList: true);
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private static async Task<PreparedSdrFrame> PrepareSdrFallbackImageAsync(string path, int decodePixelWidth, CancellationToken cancellationToken)
    {
        var file = await StorageFile.GetFileFromPathAsync(path);
        using var stream = await file.OpenReadAsync();
        cancellationToken.ThrowIfCancellationRequested();
        var decoder = await BitmapDecoder.CreateAsync(stream);
        var width = decoder.OrientedPixelWidth;
        var height = decoder.OrientedPixelHeight;
        stream.Seek(0);
        var bitmap = new BitmapImage { DecodePixelWidth = decodePixelWidth };
        await bitmap.SetSourceAsync(stream);
        cancellationToken.ThrowIfCancellationRequested();
        return new PreparedSdrFrame(bitmap, width, height);
    }

    private void CommitSdrFallbackImage(PreparedSdrFrame frame)
    {
        _fallbackPixelWidth = frame.Width;
        _fallbackPixelHeight = frame.Height;
        SetXamlFallbackDisplayAspectRatio(frame.Bitmap.PixelWidth, frame.Bitmap.PixelHeight);
        FallbackImage.Source = frame.Bitmap;
        ShowFallbackImageLayer();
        UpdateImageSurfaceLayout();
    }

    private async Task ShowSdrFallbackImageAsync(string path, CancellationToken cancellationToken)
    {
        var bitmap = await PrepareSdrFallbackImageAsync(path, CalculateViewerPreloadMaxPixelSize(), cancellationToken);
        cancellationToken.ThrowIfCancellationRequested();
        CommitSdrFallbackImage(bitmap);
    }

    private void SetXamlFallbackDisplayAspectRatio(int pixelWidth, int pixelHeight)
    {
        if (pixelWidth > 0 && pixelHeight > 0)
        {
            _xamlFallbackDisplayAspectRatio = (double)pixelWidth / pixelHeight;
        }
    }

    private void ShowFallbackImageLayer()
    {
        _useXamlFallbackLayoutAspectRatio = true;
        _renderer.DetachSwapChainForXamlFallback();
        HdrSwapChainHost.Visibility = Visibility.Collapsed;
        FallbackImage.Visibility = Visibility.Visible;
        UpdateLuminanceHeatmapControls();
    }

    private void HideFallbackImageLayer()
    {
        _useXamlFallbackLayoutAspectRatio = false;
        _xamlFallbackDisplayAspectRatio = null;
        FallbackImage.Source = null;
        FallbackImage.Visibility = Visibility.Collapsed;
        ShowHdrSwapChainHost();
        _renderer.RestoreSwapChainPanelBinding();
    }

    private double? GetPreparedDisplayAspectRatio(HdrImageDocument document, DateTime lastWriteTimeUtc)
    {
        int? size = DecoderCatalog.IsJpegXrExtension(Path.GetExtension(document.Path)) ? null : CalculateViewerPreloadMaxPixelSize();
        if (document.HasRenderableGainMap && ImagePreloadCache.TryGetGainMapInputs(document.Path, lastWriteTimeUtc, size, out var inputs))
        {
            var orientation = new ExifOrientationTransform(inputs.Primary.PixelWidth, inputs.Primary.PixelHeight, (int)inputs.Constants.Orientation.X);
            return (double)orientation.Width / orientation.Height;
        }

        return ImagePreloadCache.TryGetBaseBitmap(document.Path, lastWriteTimeUtc, size, out var bitmap)
            ? (double)bitmap.PixelWidth / bitmap.PixelHeight
            : null;
    }

    private static (DateTime LastWriteTimeUtc, long? FileLength) ReadFileMetadata(string path)
    {
        try
        {
            var info = new FileInfo(path);
            return info.Exists
                ? (info.LastWriteTimeUtc, info.Length)
                : (DateTime.MinValue, null);
        }
        catch
        {
            return (DateTime.MinValue, null);
        }
    }

    private async Task<ImageLoadOutcome> LoadImagePathAsync(
        string path,
        bool invalidateRendererCache,
        IReadOnlyList<string>? explicitNavigationPaths = null,
        bool preserveNavigationList = false)
    {
        explicitNavigationPaths = ImageNavigationContext.ResolveExplicitPaths(
            path, explicitNavigationPaths, _folderImagePaths, _currentNavigationIsExplicit, preserveNavigationList);
        if (invalidateRendererCache) _filmstripThumbnails.Invalidate(path);
        var imageLoad = _imageLoads.Begin();
        var cancellationToken = imageLoad.Token;
        _zoomRenderCts?.Cancel();
        _actualSizeCts?.Cancel();
        CancelAndDispose(ref _fullResolutionUpgradeCts);
        _fullResolutionDocument = null;
        _fullResolutionDeviceGeneration = 0;
        CancelAndDispose(ref _folderRefreshCts);
        StopCompanionMediaPlayback(resetSource: true);
        ImageSurface.Visibility = Visibility.Visible;
        StopZoomAnimation();

        var renderStatus = string.Empty;
        try
        {
            ViewModel.BeginFileLoad();
            var openTimer = Stopwatch.StartNew();
            RefreshRendererDisplayConfiguration(forceOutputQuery: false);
            var probeTimer = Stopwatch.StartNew();
            var loadResult = await ImageWorkspaceViewModel.LoadFileAsync(path, cancellationToken);
            cancellationToken.ThrowIfCancellationRequested();
            if (!_imageLoads.IsCurrent(imageLoad))
            {
                return ImageLoadOutcome.Canceled;
            }

            var document = loadResult.Document;
            // Decode before changing the visible document or its layout. The
            // shared color-managed renderer also supplies SDR analysis pixels.
            int? preloadMaxPixelSize = DecoderCatalog.IsJpegXrExtension(Path.GetExtension(path))
                ? null
                : CalculateViewerPreloadMaxPixelSize();
            await ImagePreloadCache.PreloadAsync(path, preloadMaxPixelSize, cancellationToken);
            cancellationToken.ThrowIfCancellationRequested();
            if (!_imageLoads.IsCurrent(imageLoad)) return ImageLoadOutcome.Canceled;
            var (lastWriteTimeUtc, fileLength) = await Task.Run(() => ReadFileMetadata(path), cancellationToken);
            cancellationToken.ThrowIfCancellationRequested();
            if (!_imageLoads.IsCurrent(imageLoad)) return ImageLoadOutcome.Canceled;
            var knownOrientedSize = TryResolveKnownOrientedSize(
                document,
                lastWriteTimeUtc,
                preloadMaxPixelSize,
                out var preloadedAtFullResolution);
            (int Width, int Height)? resolvedSourceSize = knownOrientedSize;
            if (resolvedSourceSize is null)
            {
                var winrtSize = await PhotoThumbnailService.TryGetOrientedSizeAsync(path, cancellationToken);
                if (winrtSize is { } s)
                {
                    resolvedSourceSize = (checked((int)s.Width), checked((int)s.Height));
                }
                cancellationToken.ThrowIfCancellationRequested();
                if (!_imageLoads.IsCurrent(imageLoad)) return ImageLoadOutcome.Canceled;
            }

            _preparedDisplayAspectRatio = GetPreparedDisplayAspectRatio(document, lastWriteTimeUtc);
            _presentedImageWidth = 0;
            _presentedImageHeight = 0;
            ClearLayoutScrollOverride();
            ViewModel.ApplyLoadResult(loadResult);
            _currentDocument = document;
            _currentDocumentFileLength = fileLength;
            _statusFileSizePath = document.Path;
            _statusFileSize = fileLength is { } bytes ? FormatFileSizeBytes(bytes) : string.Empty;
            _sourceOrientedPixelSize = resolvedSourceSize;
            if (preloadedAtFullResolution)
            {
                _fullResolutionDocument = document;
                _fullResolutionDeviceGeneration = _renderer.DeviceGeneration;
            }
            ResetViewerToolsForDocument();
            await UpdateHdrModeControlsForDocumentAsync(document, cancellationToken);
            cancellationToken.ThrowIfCancellationRequested();
            if (explicitNavigationPaths is not null)
            {
                _currentNavigationIsExplicit = true;
                SetExplicitImageList(explicitNavigationPaths, path);
            }
            else
            {
                _currentNavigationIsExplicit = false;
                SelectCurrentFolderImage(path);
            }
            ResetZoomToFit();
            ResetInteractionScaleTransform();
            probeTimer.Stop();
            HdrSwapChainHost.Visibility = Visibility.Visible;
            _renderer.RestoreSwapChainPanelBinding();

            var resizeTimer = Stopwatch.StartNew();
            UpdateImageSurfaceLayout();
            resizeTimer.Stop();

            var renderTimer = Stopwatch.StartNew();
            {
                if (invalidateRendererCache)
                {
                    _renderer.InvalidateImageCache();
                }

                var loadTimer = Stopwatch.StartNew();
                if (!TryGetSwapChainHostLayout(out var preparedLayout))
                    throw new InvalidOperationException(Localization.GetString("ExceptionImageDisplayAreaNotReady"));
                ApplySwapChainHostPlacement(preparedLayout);
                if (!TryCreateRenderViewport(preparedLayout, out var preparedViewport))
                    throw new InvalidOperationException(Localization.GetString("ExceptionImageDisplayAreaInvalidSize"));
                // Submit the new image and its layout together, never redraw
                // the old image into the next image's aspect ratio.
                await _renderer.LoadAsync(document, preparedViewport, cancellationToken);
                cancellationToken.ThrowIfCancellationRequested();
                RememberPresentedImageSize();
                loadTimer.Stop();
                renderStatus = $"{_renderer.LastRenderStatus}; renderer load {loadTimer.ElapsedMilliseconds}ms";
                var postLayoutTimer = Stopwatch.StartNew();
                if (UpdateImageSurfaceLayout())
                {
                    await PresentViewportAsync(cancellationToken);
                    cancellationToken.ThrowIfCancellationRequested();
                }
                postLayoutTimer.Stop();
                if (postLayoutTimer.ElapsedMilliseconds > 0)
                {
                    renderStatus = $"{renderStatus}; post-load layout+resize {postLayoutTimer.ElapsedMilliseconds}ms";
                }

                // Use Contains rather than StartsWith: the base-image shader status
                // can be prefixed with a "Base D2D system pipeline skipped: ..."
                // note (e.g. when the decoder already applied ICC -> sRGB for a
                // wide-gamut SDR image), which would otherwise defeat a StartsWith
                // match and wrongly fall through to the XAML Image fallback.
                var gainMapPresented = document.HasRenderableGainMap
                    && renderStatus.Contains("Gain-map shader presented", StringComparison.Ordinal);
                var d3dPresented = renderStatus.Contains("Gain-map shader presented", StringComparison.Ordinal)
                    || renderStatus.Contains("Base image D2D system pipeline presented", StringComparison.Ordinal)
                    || renderStatus.Contains("Base image D2D color-managed pipeline presented", StringComparison.Ordinal)
                    || renderStatus.Contains("Base image shader presented", StringComparison.Ordinal);
                if (d3dPresented && _renderer.IsSwapChainPanelBound)
                {
                    HideFallbackImageLayer();
                }
                else if (gainMapPresented)
                {
                    renderStatus = $"{renderStatus}; showing SDR fallback while D3D surface is verified";
                }
                else if (!document.HasRenderableGainMap
                    && document.HeifAvifProbe?.HasHdrTransfer != true
                    && document.Format.Kind != HdrImageKind.SingleLayerHdr)
                {
                    await ShowSdrFallbackImageAsync(path, cancellationToken);
                    cancellationToken.ThrowIfCancellationRequested();
                }
            }
            renderTimer.Stop();

            if (!_imageLoads.IsCurrent(imageLoad))
            {
                return ImageLoadOutcome.Canceled;
            }

            PositionComparisonDivider();
            ScheduleAnalysisAutoRefresh();
            openTimer.Stop();
            renderStatus = $"{renderStatus}; open timing probe {probeTimer.ElapsedMilliseconds}ms, resize {resizeTimer.ElapsedMilliseconds}ms, render {renderTimer.ElapsedMilliseconds}ms, total {openTimer.ElapsedMilliseconds}ms";
            ViewerSessionState.SaveImage(document.Path, _folderImagePaths, _currentNavigationIsExplicit);
            if (_currentNavigationIsExplicit)
            {
                QueueAdjacentPreloads();
            }
            else
            {
                QueueFolderImageListRefresh(path);
            }
            if (!string.IsNullOrWhiteSpace(renderStatus)
                && _imageLoads.IsCurrent(imageLoad))
            {
                ViewModel.UpdateRenderStatus(renderStatus);
            }
            return ImageLoadOutcome.Opened;
        }
        catch (OperationCanceledException)
        {
            return ImageLoadOutcome.Canceled;
        }
        catch (Exception ex)
        {
            if (!_imageLoads.IsCurrent(imageLoad)) return ImageLoadOutcome.Canceled;
            ViewModel.UpdateRenderStatus(Localization.GetString("StatusOpenFailedFormat", Path.GetFileName(path), ex.GetType().Name, ex.Message));

            return ImageLoadOutcome.Failed;
        }
        finally
        {
            if (_imageLoads.IsCurrent(imageLoad)) _preparedDisplayAspectRatio = null;
            _imageLoads.Complete(imageLoad);
        }
    }

    private void UpdateFolderNavigationOverlay()
    {
        UpdateViewerStatus(readFileSize: true);
        FilmstripToggleButton.IsChecked = _settings.ShowFilmstrip;
        FilmstripToggleButton.IsEnabled = _folderImagePaths.Count > 1 && !_isCropModeEnabled;
        var hasImage = _folderImagePaths.Count > 0 && _currentFolderIndex >= 0;
        var canGoPrevious = hasImage && _currentFolderIndex > 0;
        var canGoNext = hasImage && _currentFolderIndex < _folderImagePaths.Count - 1;
        PreviousImageButton.IsEnabled = canGoPrevious;
        NextImageButton.IsEnabled = canGoNext;
        UpdateSideNavigation(canGoPrevious && !_isCropModeEnabled, canGoNext && !_isCropModeEnabled);
        if (!hasImage)
        {
            _viewerChromeHideTimer?.Stop();
            SetViewerChromeVisible(true, animate: false);
            FilmstripRow.Visibility = Visibility.Collapsed;
            StopFilmstripThumbnailLoads();
            ImageFilmstrip.SelectedIndex = -1;
            FolderPositionText.Text = "0 / 0";
            TopCropButton.IsEnabled = false;
            FullScreenButton.IsEnabled = false;
            UpdateFilmstripChromeLayout();
            UpdateZoomControls();
            return;
        }

        var showFilmstrip = _settings.ShowFilmstrip && _folderImagePaths.Count > 1 && !_isCropModeEnabled && !IsImmersiveViewer;
        FilmstripRow.Visibility = showFilmstrip ? Visibility.Visible : Visibility.Collapsed;
        if (!showFilmstrip) StopFilmstripThumbnailLoads();
        FolderPositionText.Text = $"{_currentFolderIndex + 1} / {_folderImagePaths.Count}";
        var currentFileName = Path.GetFileName(_folderImagePaths[_currentFolderIndex]);
        TopCropButton.IsEnabled = true;
        FullScreenButton.IsEnabled = true;
        UpdateFilmstripSelection();
        UpdateFilmstripChromeLayout();
        UpdateZoomControls();
        ShowViewerChromeTemporarily();
    }

    private void RefreshFilmstripItems()
    {
        _filmstripThumbnails.PruneCache(_folderImagePaths, _currentFolderIndex);

        var needsRebuild = FilmstripItems.Count != _folderImagePaths.Count;
        if (!needsRebuild)
        {
            for (var index = 0; index < FilmstripItems.Count; index++)
            {
                if (!string.Equals(FilmstripItems[index].Path, _folderImagePaths[index], StringComparison.OrdinalIgnoreCase))
                {
                    needsRebuild = true;
                    break;
                }
            }
        }

        if (needsRebuild)
        {
            var items = new List<FilmstripImageItem>(_folderImagePaths.Count);
            foreach (var path in _folderImagePaths)
            {
                var item = new FilmstripImageItem(path);
                if (_filmstripThumbnails.TryGetCached(path, out var cachedThumbnail))
                {
                    item.Thumbnail = cachedThumbnail;
                }

                items.Add(item);
            }

            // Single Reset instead of one Add per item: a per-item rebuild of a
            // bound ListView freezes the UI thread for seconds when the folder
            // holds tens of thousands of images.
            FilmstripItems.ReplaceAll(items);
        }

        // Queue on every refresh, not only on rebuild: navigation moves the
        // focus window, and items entering it would otherwise never get a
        // thumbnail once the initial window around the opening image finished.
        // Already-thumbnailed items are skipped, so repeat calls are cheap.
        if (_settings.ShowFilmstrip && _folderImagePaths.Count > 1)
            _filmstripThumbnails.QueueLoads(_currentFolderIndex);
        else
            StopFilmstripThumbnailLoads();

        UpdateFilmstripSelection();
        UpdateFilmstripChromeLayout();
    }

    private void UpdateFilmstripSelection()
    {
        if (ImageFilmstrip is null)
        {
            return;
        }

        if (_currentFolderIndex < 0 || _currentFolderIndex >= FilmstripItems.Count)
        {
            ImageFilmstrip.SelectedIndex = -1;
            if (_currentFilmstripItem is not null)
            {
                _currentFilmstripItem.IsCurrent = false;
                _currentFilmstripItem = null;
            }

            return;
        }

        ImageFilmstrip.SelectedIndex = _currentFolderIndex;
        var selectedItem = FilmstripItems[_currentFolderIndex];
        if (!ReferenceEquals(_currentFilmstripItem, selectedItem))
        {
            // IsCurrent is only ever set here, so toggling the two affected
            // items replaces the old walk over the whole collection (slow in
            // folders with tens of thousands of images).
            if (_currentFilmstripItem is not null)
            {
                _currentFilmstripItem.IsCurrent = false;
            }

            selectedItem.IsCurrent = true;
            _currentFilmstripItem = selectedItem;
        }
        DispatcherQueue.TryEnqueue(() =>
        {
            if (!ReferenceEquals(_currentFilmstripItem, selectedItem)
                || FilmstripRow.Visibility != Visibility.Visible) return;
            ImageFilmstrip.ScrollIntoView(selectedItem, ScrollIntoViewAlignment.Default);
            _filmstripViewportTimer?.Start();
        });
    }

    private void ImageFilmstrip_Loaded(object sender, RoutedEventArgs e)
    {
        AttachFilmstripScrollViewer();
    }

    private void AttachFilmstripScrollViewer()
    {
        if (_filmstripScrollViewer is not null || ImageFilmstrip is null)
        {
            return;
        }

        _filmstripScrollViewer = FindVisualDescendant<ScrollViewer>(ImageFilmstrip);
        if (_filmstripScrollViewer is not null)
        {
            _filmstripScrollViewer.ViewChanged += ImageFilmstripScrollViewer_ViewChanged;
        }
    }

    private void DetachFilmstripScrollViewer()
    {
        if (_filmstripScrollViewer is { } scrollViewer)
        {
            scrollViewer.ViewChanged -= ImageFilmstripScrollViewer_ViewChanged;
            _filmstripScrollViewer = null;
        }
    }

    private void ImageFilmstripScrollViewer_ViewChanged(object? sender, ScrollViewerViewChangedEventArgs e)
    {
        if (FilmstripRow.Visibility == Visibility.Visible)
        {
            _filmstripViewportTimer?.Start();
        }
    }

    private void ImageFilmstrip_PointerWheelChanged(object sender, Microsoft.UI.Xaml.Input.PointerRoutedEventArgs e)
    {
        AttachFilmstripScrollViewer();
        var pointerPoint = e.GetCurrentPoint(ImageFilmstrip);
        var wheelDelta = pointerPoint.Properties.MouseWheelDelta;
        if (wheelDelta == 0)
        {
            return;
        }

        if (pointerPoint.Properties.IsHorizontalMouseWheel)
        {
            if (FilmstripRow.Visibility == Visibility.Visible)
            {
                _filmstripViewportTimer?.Start();
            }

            return;
        }

        if (_filmstripScrollViewer is { ScrollableWidth: > 0 } scrollViewer)
        {
            var targetOffset = Math.Clamp(scrollViewer.HorizontalOffset - wheelDelta, 0.0, scrollViewer.ScrollableWidth);
            _ = scrollViewer.ChangeView(targetOffset, null, null, disableAnimation: false);
            if (FilmstripRow.Visibility == Visibility.Visible)
            {
                _filmstripViewportTimer?.Start();
            }

            e.Handled = true;
        }
    }

    private static T? FindVisualDescendant<T>(DependencyObject root)
        where T : DependencyObject
    {
        var count = VisualTreeHelper.GetChildrenCount(root);
        for (var i = 0; i < count; i++)
        {
            var child = VisualTreeHelper.GetChild(root, i);
            if (child is T match)
            {
                return match;
            }

            if (FindVisualDescendant<T>(child) is { } nested)
            {
                return nested;
            }
        }

        return null;
    }

    private void ImageFilmstrip_ContainerContentChanging(ListViewBase sender, ContainerContentChangingEventArgs args)
    {
        AttachFilmstripScrollViewer();
        if (FilmstripRow.Visibility == Visibility.Visible)
            _filmstripViewportTimer?.Start();
    }

    private void FilmstripThumbnail_SizeChanged(object sender, SizeChangedEventArgs e)
    {
        if (FilmstripRow.Visibility == Visibility.Visible)
            _filmstripViewportTimer?.Start();
    }

    private void StopFilmstripThumbnailLoads()
    {
        _filmstripViewportTimer?.Stop();
        _filmstripThumbnails?.Cancel();
    }

    private void QueueVisibleFilmstripThumbnails()
    {
        if (!IsLoaded || FilmstripRow.Visibility != Visibility.Visible) return;
        UpdateFilmstripChromeLayout();
        var panel = ImageFilmstrip.ItemsPanelRoot as ItemsStackPanel;
        _filmstripThumbnails.QueueLoads(_currentFolderIndex, panel?.FirstVisibleIndex ?? -1, panel?.LastVisibleIndex ?? -1);
    }

    private void UpdateFilmstripChromeLayout()
    {
        if (ImageFilmstrip is null || PhotoToolbarOverlay is null) return;
        var width = HomeRoot.ActualWidth;
        ZoomSlider.Visibility = width >= 760 ? Visibility.Visible : Visibility.Collapsed;
        ZoomOutButton.Visibility = width >= 560 ? Visibility.Visible : Visibility.Collapsed;
        ZoomInButton.Visibility = width >= 560 ? Visibility.Visible : Visibility.Collapsed;
        PreviousImageButton.Visibility = width >= 480 ? Visibility.Visible : Visibility.Collapsed;
        NextImageButton.Visibility = width >= 480 ? Visibility.Visible : Visibility.Collapsed;
        ImageStatusText.Visibility = width >= 640 ? Visibility.Visible : Visibility.Collapsed;
        TopActionBar.DefaultLabelPosition = width >= 640
            ? CommandBarDefaultLabelPosition.Right : CommandBarDefaultLabelPosition.Collapsed;

        var availableWidth = Math.Max(1, PreviewSurface.ActualWidth - 32);
        var filmstripWidth = 4.0;
        foreach (var item in FilmstripItems)
        {
            filmstripWidth += item.PreviewWidth + 8;
            if (filmstripWidth >= availableWidth) break;
        }
        FilmstripRow.MaxWidth = Math.Min(filmstripWidth, availableWidth);
    }

    private async void ImageFilmstrip_ItemClick(object sender, ItemClickEventArgs e)
    {
        try
        {
            if (e.ClickedItem is not FilmstripImageItem item)
            {
                return;
            }

            if (_isFolderNavigationLoading
                || string.Equals(item.Path, ViewModel.FilePath, StringComparison.OrdinalIgnoreCase))
            {
                UpdateFilmstripSelection();
                return;
            }

            _isFolderNavigationLoading = true;
            try
            {
                _ = await LoadImagePathAsync(item.Path, invalidateRendererCache: false, preserveNavigationList: true);
            }
            finally
            {
                _isFolderNavigationLoading = false;
                // ListView selects before loading; rejected or failed opens must
                // not leave its selection on a different item from the viewer.
                UpdateFilmstripSelection();
            }
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private static bool IsSupportedImagePath(string path)
    {
        var extension = Path.GetExtension(path);
        return DecoderCatalog.FileTypeFilter.Any(
            filter => string.Equals(filter, extension, StringComparison.OrdinalIgnoreCase));
    }

    private async void HdrSwapChainHost_SizeChanged(object sender, SizeChangedEventArgs e)
    {
        try
        {
            if (_isZoomCommitInProgress
                || _suppressSwapChainSizeChangedForZoom
                || _isZoomPreviewActive
                || _isUpdatingSwapChainHostLayout)
            {
                return;
            }

            RefreshRendererDisplayConfiguration();
            await PresentViewportAsync();
            ViewModel.UpdateRenderStatus(_renderer.LastRenderStatus);
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private async void PreviewSurface_SizeChanged(object sender, SizeChangedEventArgs e)
    {
        try
        {
            double anchorX = 0.5, anchorY = 0.5, anchorViewportX = 0.5, anchorViewportY = 0.5;
            var preserveAnchor = !_isFitZoom && !_isFillZoom
                && TryCaptureViewportAnchor(out anchorX, out anchorY, out anchorViewportX, out anchorViewportY);
            UpdatePreviewSurfaceClip();
            UpdateFilmstripChromeLayout();
            UpdateImageSurfaceLayout();
            if (preserveAnchor)
            {
                RestoreViewportAnchor(anchorX, anchorY, anchorViewportX, anchorViewportY);
            }
            else
            {
                CenterScrollableImage();
            }

            if (_isZoomPreviewActive || _isUpdatingSwapChainHostLayout)
            {
                return;
            }

            RefreshRendererDisplayConfiguration();
            await PresentViewportAsync();
            ViewModel.UpdateRenderStatus(_renderer.LastRenderStatus);
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private async void HdrSwapChainHost_CompositionScaleChanged(SwapChainPanel sender, object args)
    {
        try
        {
            UpdateZoomPresentation();
            if (_isZoomPreviewActive || _isUpdatingSwapChainHostLayout)
            {
                return;
            }

            RefreshRendererDisplayConfiguration();
            await PresentViewportAsync();
            ViewModel.UpdateRenderStatus(_renderer.LastRenderStatus);
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private async void DisplayInformation_AdvancedColorInfoChanged(DisplayInformation sender, object args)
    {
        try
        {
            RefreshRendererDisplayConfiguration(forceOutputQuery: true);
            await PresentViewportAsync();
            ViewModel.UpdateRenderStatus(_renderer.LastRenderStatus);
            ScheduleAnalysisAutoRefresh();
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private async void HdrPreviewModeSelector_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        try
        {
            if (_updatingHdrModeControls)
            {
                return;
            }

            // Ignore XAML initialization and automatic per-document fallbacks.
            if (IsLoaded && _currentDocument is not null && HdrPreviewModeSelector.SelectedIndex >= 0)
            {
                var viewMode = GetSelectedHdrViewMode();
                if (_settings.HdrViewMode != viewMode)
                {
                    _settings.HdrViewMode = viewMode;
                    AppSettingsService.SetHdrViewMode(viewMode);
                    if (_isSettingsEventAttached)
                    {
                        // SettingsChanged applies the renderer settings and redraws.
                        return;
                    }
                }
            }

            await ApplyHdrPreviewOverrideAsync();
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private async void HdrHeadroomModeSelector_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        try
        {
            if (_updatingHdrModeControls)
            {
                return;
            }

            await ApplyHdrPreviewOverrideAsync();
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private async void SdrWhiteOverrideToggle_Toggled(object sender, RoutedEventArgs e)
    {
        try
        {
            UpdateSdrWhiteControls();
            await ApplyHdrPreviewOverrideAsync();
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private async void SdrWhiteSlider_ValueChanged(object sender, Microsoft.UI.Xaml.Controls.Primitives.RangeBaseValueChangedEventArgs e)
    {
        try
        {
            UpdateSdrWhiteControls();
            await ApplyHdrPreviewOverrideAsync();
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private async void HdrGainSlider_ValueChanged(object sender, Microsoft.UI.Xaml.Controls.Primitives.RangeBaseValueChangedEventArgs e)
    {
        try
        {
            UpdateHdrGainValueText();
            if (HdrPreviewModeSelector is not null && HdrGainPanel?.Visibility == Visibility.Visible)
            {
                await ApplyHdrPreviewOverrideAsync();
            }
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private async void ResetHdrGainToDisplayPeak_Click(object sender, RoutedEventArgs e)
    {
        try
        {
            SnapHdrGainSliderToDisplayPeak(force: true);
            await ApplyHdrPreviewOverrideAsync();
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private void AppSettingsService_SettingsChanged(object? sender, EventArgs e)
    {
        _settings = AppSettingsService.Current;
        ApplyViewerSettings();
        QueueAdjacentPreloads();
        _ = ApplyHdrPreviewOverrideAsync();
    }

    internal async void HandleViewerKeyDown(object sender, Microsoft.UI.Xaml.Input.KeyRoutedEventArgs e)
    {
        try
        {
            if (e.Handled || _isShutDown)
            {
                return;
            }

            var focused = XamlRoot is null
                ? null
                : Microsoft.UI.Xaml.Input.FocusManager.GetFocusedElement(XamlRoot) as DependencyObject;
            if (IsInsideContentDialog(focused))
            {
                return;
            }

            var isControlDown = IsKeyDown(VirtualKey.Control);
            var isShiftDown = IsKeyDown(VirtualKey.Shift);
            var isAltDown = IsKeyDown(VirtualKey.Menu);
            var isTextInputFocused = IsTextInputControlFocused(focused);
            var isSliderOrComboFocused = isTextInputFocused || IsSliderOrComboFocused(focused);
            var hasSelectedTextBlock = focused is TextBlock { SelectedText.Length: > 0 };

            switch (e.Key)
            {
                case VirtualKey.O when isControlDown && !isShiftDown && !isAltDown && !isTextInputFocused:
                    e.Handled = true;
                    await OpenImageFromPickerAsync();
                    break;
                case VirtualKey.S when isControlDown && !isShiftDown && !isAltDown && !isTextInputFocused && ViewModel.HasImage:
                    e.Handled = true;
                    await SaveCurrentImageAsAsync();
                    break;
                case VirtualKey.E when isControlDown && !isShiftDown && !isAltDown && !isTextInputFocused && ViewModel.HasImage:
                    e.Handled = true;
                    ShowCurrentImageInExplorer();
                    break;
                case VirtualKey.C when isControlDown && isShiftDown && !isAltDown && !isTextInputFocused && ViewModel.HasImage:
                    e.Handled = true;
                    await CopyCurrentImagePathAsync();
                    break;
                case VirtualKey.C when isControlDown && !isShiftDown && !isAltDown && !isTextInputFocused && !hasSelectedTextBlock && ViewModel.HasImage:
                    e.Handled = true;
                    await CopyCurrentImageAsync();
                    break;
                case VirtualKey.Enter when isAltDown && !isControlDown && !isTextInputFocused && ViewModel.HasImage:
                    ToggleCurrentFileInfo();
                    e.Handled = true;
                    break;
                case VirtualKey.Delete when !isControlDown && !isShiftDown && !isAltDown && !isTextInputFocused && ViewModel.HasImage:
                    e.Handled = true;
                    await DeleteCurrentImageAsync();
                    break;
                case VirtualKey.Left when !isControlDown && !isAltDown && !isSliderOrComboFocused:
                    e.Handled = true;
                    await NavigateFolderImageAsync(-1);
                    break;
                case VirtualKey.Right when !isControlDown && !isAltDown && !isSliderOrComboFocused:
                    e.Handled = true;
                    await NavigateFolderImageAsync(1);
                    break;
                case VirtualKey.Home when !isControlDown && !isShiftDown && !isAltDown && !isSliderOrComboFocused:
                    e.Handled = true;
                    await NavigateToFolderEdgeAsync(toLast: false);
                    break;
                case VirtualKey.End when !isControlDown && !isShiftDown && !isAltDown && !isSliderOrComboFocused:
                    e.Handled = true;
                    await NavigateToFolderEdgeAsync(toLast: true);
                    break;
                case VirtualKey.Space when !isControlDown && !isShiftDown && !isAltDown && !isSliderOrComboFocused && !IsInteractiveButtonOrToggleFocused(focused) && ViewModel.HasCompanionMedia:
                    e.Handled = true;
                    await ToggleCompanionMediaPlaybackAsync();
                    break;
                case VirtualKey.F11 when !isControlDown && !isShiftDown && !isAltDown && !isTextInputFocused && ViewModel.HasImage:
                case VirtualKey.F when !isControlDown && !isShiftDown && !isAltDown && !isTextInputFocused && ViewModel.HasImage:
                    FullScreen_Click(this, new RoutedEventArgs());
                    e.Handled = true;
                    break;
                case VirtualKey.I when !isControlDown && !isShiftDown && !isAltDown && !isTextInputFocused:
                    ToggleInspectorPanel();
                    e.Handled = true;
                    break;
                case VirtualKey.B when !isControlDown && !isShiftDown && !isAltDown && !isTextInputFocused:
                    AppSettingsService.SetShowFilmstrip(!_settings.ShowFilmstrip);
                    e.Handled = true;
                    break;
                case VirtualKey.Add when !isAltDown && !isSliderOrComboFocused && ViewModel.HasImage:
                case (VirtualKey)187 when !isAltDown && !isSliderOrComboFocused && ViewModel.HasImage:
                    e.Handled = true;
                    SetPendingZoomAnchorToViewportCenter();
                    await ZoomByFactorAsync(1.25, deferRender: true);
                    break;
                case VirtualKey.Subtract when !isAltDown && !isSliderOrComboFocused && ViewModel.HasImage:
                case (VirtualKey)189 when !isAltDown && !isSliderOrComboFocused && ViewModel.HasImage:
                    e.Handled = true;
                    SetPendingZoomAnchorToViewportCenter();
                    await ZoomByFactorAsync(1.0 / 1.25, deferRender: true);
                    break;
                case VirtualKey.Number0 when !isShiftDown && !isAltDown && !isSliderOrComboFocused:
                case VirtualKey.NumberPad0 when !isShiftDown && !isAltDown && !isSliderOrComboFocused:
                    if (ViewModel.HasImage)
                    {
                        AnimateZoomToMode(fill: false);
                        e.Handled = true;
                    }

                    break;
                case VirtualKey.Number1 when isControlDown && !isShiftDown && !isAltDown && !isSliderOrComboFocused:
                case VirtualKey.NumberPad1 when isControlDown && !isShiftDown && !isAltDown && !isSliderOrComboFocused:
                    if (ViewModel.HasImage)
                    {
                        e.Handled = true;
                        await ApplyActualSizeAsync();
                    }

                    break;
            }
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private static bool IsKeyDown(VirtualKey key)
    {
        return (Microsoft.UI.Input.InputKeyboardSource.GetKeyStateForCurrentThread(key)
            & CoreVirtualKeyStates.Down) == CoreVirtualKeyStates.Down;
    }

    private static bool IsInsideContentDialog(DependencyObject? element)
    {
        for (var current = element; current is not null; current = VisualTreeHelper.GetParent(current))
        {
            if (current is ContentDialog)
            {
                return true;
            }
        }

        return false;
    }

    private static bool IsTextInputControlFocused(DependencyObject? focused)
    {
        for (var current = focused; current is not null; current = VisualTreeHelper.GetParent(current))
        {
            if (current is TextBox or RichEditBox or PasswordBox or NumberBox)
            {
                return true;
            }
        }

        return false;
    }

    private static bool IsSliderOrComboFocused(DependencyObject? focused)
    {
        for (var current = focused; current is not null; current = VisualTreeHelper.GetParent(current))
        {
            if (current is Slider or ComboBox or ComboBoxItem)
            {
                return true;
            }
        }

        return false;
    }

    private static bool IsInteractiveButtonOrToggleFocused(DependencyObject? focused)
    {
        return focused is ButtonBase or ToggleSwitch or SelectorBarItem;
    }

    private void AttachSettingsChanged()
    {
        if (_isSettingsEventAttached)
        {
            return;
        }

        AppSettingsService.SettingsChanged += AppSettingsService_SettingsChanged;
        _isSettingsEventAttached = true;
    }

    private void DetachSettingsChanged()
    {
        if (!_isSettingsEventAttached)
        {
            return;
        }

        AppSettingsService.SettingsChanged -= AppSettingsService_SettingsChanged;
        _isSettingsEventAttached = false;
    }

    private async void PreviewSurface_PointerWheelChanged(object sender, Microsoft.UI.Xaml.Input.PointerRoutedEventArgs e)
    {
        try
        {
            if (!ViewModel.HasImage)
            {
                return;
            }

            var pointerPoint = e.GetCurrentPoint(PreviewSurface);
            var wheelDelta = pointerPoint.Properties.MouseWheelDelta;
            if (wheelDelta == 0 || pointerPoint.Properties.IsHorizontalMouseWheel)
            {
                return;
            }

            var isControlDown = (Microsoft.UI.Input.InputKeyboardSource.GetKeyStateForCurrentThread(VirtualKey.Control)
                & CoreVirtualKeyStates.Down) == CoreVirtualKeyStates.Down;
            var shouldZoom = isControlDown || _settings.MouseWheelBehavior == MouseWheelBehavior.ZoomImage;
            // Set this before awaiting so the native control cannot also scroll/zoom.
            e.Handled = true;

            if (shouldZoom)
            {
                SetPendingZoomAnchor(pointerPoint.Position);
                var factor = Math.Pow(1.06, wheelDelta / 120.0);
                await ZoomByFactorAsync(factor, deferRender: true);
            }
            else
            {
                _wheelNavigateAccumulator += wheelDelta;
                if (Math.Abs(_wheelNavigateAccumulator) >= 120.0)
                {
                    var direction = _wheelNavigateAccumulator < 0.0 ? 1 : -1;
                    _wheelNavigateAccumulator = 0.0;
                    await NavigateFolderImageAsync(direction);
                }
            }

            e.Handled = true;
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private void PreviewSurface_PointerPressed(object sender, Microsoft.UI.Xaml.Input.PointerRoutedEventArgs e)
    {
        if (!ViewModel.HasImage || _isCropModeEnabled || ImageScroller is null)
        {
            return;
        }

        ShowSideNavigationTemporarily();
        var point = e.GetCurrentPoint(PreviewSurface);
        // Touch/pen belong to ScrollViewer's native pan/pinch recognizer.
        if (point.PointerDeviceType != Microsoft.UI.Input.PointerDeviceType.Mouse
            || !point.Properties.IsLeftButtonPressed)
        {
            return;
        }

        CommitNativeZoom();
        if (!CanPanImage())
        {
            return;
        }

        if (_zoomRenderingAttached)
        {
            _targetZoomScale = _zoomScale;
            StopZoomAnimation();
            _zoomRenderCts?.Cancel();
            EndSwapChainZoomPreview();
        }
        _isPanning = true;
        _panHasMoved = false;
        _panPointerId = e.Pointer.PointerId;
        _panStartPointerPosition = point.Position;
        _panStartScrollOffsetX = _layoutScrollX ?? ImageScroller.HorizontalOffset;
        _panStartScrollOffsetY = _layoutScrollY ?? ImageScroller.VerticalOffset;
        PreviewSurface.CapturePointer(e.Pointer);
        e.Handled = true;
    }

    private void PreviewSurface_PointerMoved(object sender, Microsoft.UI.Xaml.Input.PointerRoutedEventArgs e)
    {
        UpdatePixelSample(e);
        ShowViewerChromeTemporarily();

        // WinUI can report pointer movement while the cursor is stationary.
        var point = e.GetCurrentPoint(PreviewSurface);
        if (!e.IsGenerated && _lastSideNavigationPointerPosition != point.Position)
        {
            _lastSideNavigationPointerPosition = point.Position;
            ShowSideNavigationTemporarily();
        }

        if (!_isPanning || e.Pointer.PointerId != _panPointerId || ImageScroller is null)
        {
            return;
        }

        var deltaX = _panStartPointerPosition.X - point.Position.X;
        var deltaY = _panStartPointerPosition.Y - point.Position.Y;
        if (!_panHasMoved
            && (Math.Abs(deltaX) < PanMoveThreshold && Math.Abs(deltaY) < PanMoveThreshold))
        {
            e.Handled = true;
            return;
        }

        _panHasMoved = true;
        var maxScrollX = Math.Max(0.0, ImageViewport.Width - PreviewSurface.ActualWidth);
        var maxScrollY = Math.Max(0.0, ImageViewport.Height - PreviewSurface.ActualHeight);
        var newOffsetX = Math.Clamp(_panStartScrollOffsetX + deltaX, 0.0, maxScrollX);
        var newOffsetY = Math.Clamp(_panStartScrollOffsetY + deltaY, 0.0, maxScrollY);
        SetLayoutScrollOverride(newOffsetX, newOffsetY);
        ImageScroller.ChangeView(newOffsetX, newOffsetY, null, disableAnimation: true);
        _ = PresentViewportAsync(_lifetimeToken);
        e.Handled = true;
    }

    private void PreviewSurface_PointerReleased(object sender, Microsoft.UI.Xaml.Input.PointerRoutedEventArgs e)
    {
        EndPan(e);
    }

    private void PreviewSurface_PointerCaptureLost(object sender, Microsoft.UI.Xaml.Input.PointerRoutedEventArgs e)
    {
        EndPan(e);
    }

    private void EndPan(Microsoft.UI.Xaml.Input.PointerRoutedEventArgs e)
    {
        if (e.Pointer.PointerId != _panPointerId)
        {
            return;
        }

        var hadMoved = _panHasMoved;
        _isPanning = false;
        _panHasMoved = false;
        PreviewSurface.ReleasePointerCapture(e.Pointer);
        if (hadMoved)
        {
            _ = PresentViewportAsync(_lifetimeToken);
        }

        e.Handled = true;
    }

    private bool CanPanImage()
    {
        if (ImageScroller is null)
        {
            return false;
        }

        return ImageScroller.ScrollableWidth > 1.0 || ImageScroller.ScrollableHeight > 1.0;
    }

    private async void ZoomOut_Click(object sender, RoutedEventArgs e)
    {
        try
        {
            if (!ViewModel.HasImage)
            {
                return;
            }

            SetPendingZoomAnchorToViewportCenter();
            await ZoomByFactorAsync(1.0 / 1.25, deferRender: true);
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private async void ZoomIn_Click(object sender, RoutedEventArgs e)
    {
        try
        {
            if (!ViewModel.HasImage)
            {
                return;
            }

            SetPendingZoomAnchorToViewportCenter();
            await ZoomByFactorAsync(1.25, deferRender: true);
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private async void ActualSize_Click(object sender, RoutedEventArgs e)
    {
        try
        {
            await ApplyActualSizeAsync();
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private Task ApplyActualSizeAsync() => ApplyZoomPercentageAsync(100);

    private async Task ApplyZoomPercentageAsync(double percentage, bool debounce = false)
    {
        if (!ViewModel.HasImage)
        {
            return;
        }

        _actualSizeCts?.Cancel();
        var source = CancellationTokenSource.CreateLinkedTokenSource(_lifetimeToken);
        _actualSizeCts = source;
        var cancellationToken = source.Token;
        var document = _currentDocument;
        try
        {
            if (debounce) await Task.Delay(180, cancellationToken);
            cancellationToken.ThrowIfCancellationRequested();
            if (!ReferenceEquals(document, _currentDocument)) return;

            if (document is not null && !HasCurrentFullResolutionLoaded(document)
                && HdrSwapChainHost.Visibility == Visibility.Visible)
            {
                CancelAndDispose(ref _fullResolutionUpgradeCts);
                ViewModel.UpdateRenderStatus(Localization.GetString("StatusLoadingFullResolution"));
                await _renderer.LoadFullResolutionAsync(document, cancellationToken);
                cancellationToken.ThrowIfCancellationRequested();
                if (!ReferenceEquals(document, _currentDocument))
                {
                    return;
                }
                _fullResolutionDocument = document;
                _fullResolutionDeviceGeneration = _renderer.DeviceGeneration;
                _sourceOrientedPixelSize ??= _renderer.ContentOrientation is >= 5 and <= 8
                    ? (_renderer.ContentPixelHeight, _renderer.ContentPixelWidth)
                    : (_renderer.ContentPixelWidth, _renderer.ContentPixelHeight);
            }

            if (document is not null && FallbackImage.Visibility == Visibility.Visible
                && (FallbackImage.Source is not BitmapImage bitmap
                    || bitmap.PixelWidth < _fallbackPixelWidth || bitmap.PixelHeight < _fallbackPixelHeight))
            {
                var original = await PrepareSdrFallbackImageAsync(document.Path, 0, cancellationToken);
                cancellationToken.ThrowIfCancellationRequested();
                if (!ReferenceEquals(document, _currentDocument)) return;
                CommitSdrFallbackImage(original);
            }
            UpdateViewerStatus();
            AnimateZoomTo(CalculateActualSizeZoomScale() * percentage / 100);
            cancellationToken.ThrowIfCancellationRequested();
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception ex)
        {
            ViewModel.UpdateRenderStatus(Localization.GetString("StatusLoadingFullResolutionFailedFormat", ex.GetType().Name, ex.Message));
        }
        finally
        {
            if (ReferenceEquals(_actualSizeCts, source))
            {
                _actualSizeCts = null;
            }

            source.Dispose();
        }
    }

    private void ZoomFit_Click(object sender, RoutedEventArgs e) => AnimateZoomToMode(fill: false);

    private void ZoomFill_Click(object sender, RoutedEventArgs e) => AnimateZoomToMode(fill: true);

    private void AnimateZoomToMode(bool fill)
    {
        _actualSizeCts?.Cancel();
        if (!ViewModel.HasImage || ImageSurface.Height <= 0 || PreviewSurface.ActualWidth <= 0 || PreviewSurface.ActualHeight <= 0) return;
        var aspect = ImageSurface.Width / ImageSurface.Height;
        var fitSize = ViewerViewportMath.CalculateFitSize(PreviewSurface.ActualWidth, PreviewSurface.ActualHeight, aspect);
        var fillSize = ViewerViewportMath.CalculateFillSize(PreviewSurface.ActualWidth, PreviewSurface.ActualHeight, aspect);
        AnimateZoomTo(fill ? fillSize.Width / fitSize.Width : 1, fit: !fill, fill: fill);
    }

    private void AnimateZoomTo(double target, bool fit = false, bool fill = false)
    {
        CommitNativeZoom();
        if (!ViewModel.HasImage || ImageSurface.Height <= 0 || PreviewSurface.ActualWidth <= 0 || PreviewSurface.ActualHeight <= 0) return;
        var fitSize = ViewerViewportMath.CalculateFitSize(PreviewSurface.ActualWidth, PreviewSurface.ActualHeight,
            ImageSurface.Width / ImageSurface.Height);
        var displayedScale = ImageSurface.Width / fitSize.Width;
        var hasAnchor = TryCaptureViewportAnchor(out var x, out var y, out var viewportX, out var viewportY);
        StopZoomAnimation();
        _zoomScale = displayedScale;
        _isFitZoom = _isFillZoom = false;
        _zoomTargetFit = fit;
        _zoomTargetFill = fill;
        _targetZoomScale = target;
        StartZoomAnimation(hasAnchor, x, y, viewportX, viewportY);
    }

    private void CropButton_Click(object sender, RoutedEventArgs e)
    {
        if (!ViewModel.HasImage)
        {
            return;
        }

        SetCropMode(!_isCropModeEnabled);
    }

    private void TopInspectorToggleButton_Click(object sender, RoutedEventArgs e)
    {
        ToggleInspectorPanel();
    }

    private void ToggleInspectorPanel()
    {
        if (_isCropModeEnabled) return;
        _narrowInspectorRequested = !_inspectorTargetVisible;
        AppSettingsService.SetShowInspectorPanel(!_inspectorTargetVisible);
        ApplyInspectorLayout();
    }

    private void ShowInspectorForTools()
    {
        _narrowInspectorRequested = true;
        AppSettingsService.SetShowInspectorPanel(true);
        ApplyInspectorLayout();
    }

    private void CancelCrop_Click(object sender, RoutedEventArgs e)
    {
        SetCropMode(false);
    }

    private async void ApplyCrop_Click(object sender, RoutedEventArgs e)
    {
        if (_isExportInProgress || sender is not Button button || !button.IsEnabled)
        {
            return;
        }

        button.IsEnabled = false;
        try
        {
            await ExportCurrentCropAsync();
        }
        catch (Exception ex)
        {
            try
            {
                await ShowCropExportErrorAsync(ex.Message);
            }
            catch (Exception dialogEx)
            {
                HandleUnexpectedUiException(dialogEx);
            }
        }
        finally
        {
            button.IsEnabled = true;
        }
    }

    private async Task ShowCropExportErrorAsync(string message)
    {
        ViewModel.UpdateRenderStatus($"{_renderer.LastRenderStatus}; {Localization.GetString("StatusCropSavedFailedFormat", message)}");
        var dialog = new ContentDialog
        {
            XamlRoot = XamlRoot,
            Title = Localization.GetString("DialogCannotSaveCropTitle"),
            Content = message,
            CloseButtonText = Localization.GetString("DialogOk"),
        };
        await dialog.ShowAsync();
    }

    private async void SingleLayerHdrSaveAs_Click(object sender, RoutedEventArgs e)
    {
        try
        {
            await ExportSingleLayerHdrSaveAsAsync();
        }
        catch (Exception ex)
        {
            HandleUnexpectedUiException(ex);
        }
    }

    private void FullScreen_Click(object sender, RoutedEventArgs e)
    {
        if (App.MainWindow is MainWindow mainWindow)
        {
            var isImmersive = mainWindow.ToggleImmersiveViewing();
            ApplyImmersiveViewingState(isImmersive);
        }
    }

    private async Task ApplyZoomAsync(CancellationToken cancellationToken = default)
    {
        var effectiveCancellationToken = cancellationToken == default ? _lifetimeToken : cancellationToken;
        StopZoomAnimation();
        _targetZoomScale = _zoomScale;
        var hasAnchor = TryConsumePendingZoomAnchor(
                out var anchorX,
                out var anchorY,
                out var anchorViewportX,
                out var anchorViewportY)
            || TryCaptureViewportAnchor(out anchorX, out anchorY, out anchorViewportX, out anchorViewportY);
        EndSwapChainZoomPreview();
        ResetInteractionScaleTransform();
        UpdateImageSurfaceLayout();
        if (!_isFitZoom && !_isFillZoom && hasAnchor)
        {
            RestoreViewportAnchor(anchorX, anchorY, anchorViewportX, anchorViewportY);
        }

        await PresentViewportAsync(effectiveCancellationToken);
        effectiveCancellationToken.ThrowIfCancellationRequested();

        _committedZoomScale = _zoomScale;
        if (_isFitZoom || _isFillZoom || !hasAnchor)
        {
            CenterScrollableImage();
        }
        else
        {
            RestoreViewportAnchor(anchorX, anchorY, anchorViewportX, anchorViewportY);
        }

        UpdateZoomControls();
        ViewModel.UpdateRenderStatus(_renderer.LastRenderStatus);
        QueueFullResolutionUpgradeIfNeeded();
    }

    private void PreviewDeferredZoom()
    {
        UpdateZoomControls();
    }

    private void ResetInteractionScaleTransform()
    {
        ImageInteractionScaleTransform.ScaleX = 1.0;
        ImageInteractionScaleTransform.ScaleY = 1.0;
        ImageSurface.RenderTransformOrigin = new Windows.Foundation.Point(0.5, 0.5);
    }

    private async Task ZoomByFactorAsync(double factor, bool deferRender = false)
    {
        CommitNativeZoom();
        _zoomTargetFit = _zoomTargetFill = false;
        if ((_isFitZoom || _isFillZoom) && ImageSurface.Height > 0 && PreviewSurface.ActualWidth > 0 && PreviewSurface.ActualHeight > 0)
        {
            var fit = ViewerViewportMath.CalculateFitSize(PreviewSurface.ActualWidth, PreviewSurface.ActualHeight,
                ImageSurface.Width / ImageSurface.Height);
            _zoomScale = _targetZoomScale = ImageSurface.Width / fit.Width;
        }
        _isFitZoom = false;
        _isFillZoom = false;
        var hasAnchor = TryConsumePendingZoomAnchor(
                out var anchorX,
                out var anchorY,
                out var anchorViewportX,
                out var anchorViewportY)
            || TryCaptureViewportAnchor(out anchorX, out anchorY, out anchorViewportX, out anchorViewportY);
        ResetInteractionScaleTransform();
        var clampedScale = ViewerViewportMath.ClampUserZoomScale(_targetZoomScale * factor, CalculateActualSizeZoomScale());
        // Fit can be outside the manual zoom range; never reverse the requested direction.
        _targetZoomScale = factor >= 1 ? Math.Max(_targetZoomScale, clampedScale) : Math.Min(_targetZoomScale, clampedScale);
        if (deferRender)
        {
            StartZoomAnimation(hasAnchor, anchorX, anchorY, anchorViewportX, anchorViewportY);
            return;
        }

        _zoomScale = _targetZoomScale;
        await ApplyZoomAsync();
    }

    private void StartZoomAnimation(
        bool hasAnchor,
        double anchorX,
        double anchorY,
        double anchorViewportX,
        double anchorViewportY)
    {
        _hasZoomAnimationAnchor = hasAnchor;
        _zoomAnimationAnchorX = anchorX;
        _zoomAnimationAnchorY = anchorY;
        _zoomAnimationViewportX = anchorViewportX;
        _zoomAnimationViewportY = anchorViewportY;
        BeginSwapChainZoomPreview();
        _zoomRetargetPending = true;
        if (!_zoomRenderingAttached)
        {
            _zoomMotion.Reset(_zoomScale);
            _zoomMotion.Retarget(_targetZoomScale, MotionClockMilliseconds);
            _zoomRetargetPending = false;
            CompositionTarget.Rendering += ZoomAnimation_Rendering;
            _zoomRenderingAttached = true;
        }
    }

    private void StopZoomAnimation()
    {
        DetachZoomRendering();
        _hasZoomAnimationAnchor = false;
        _zoomTargetFit = _zoomTargetFill = false;
        _isZoomCommitInProgress = false;
        _suppressSwapChainSizeChangedForZoom = false;
    }

    private static double MotionClockMilliseconds => Stopwatch.GetTimestamp() * 1000.0 / Stopwatch.Frequency;

    private void DetachZoomRendering()
    {
        if (!_zoomRenderingAttached) return;
        CompositionTarget.Rendering -= ZoomAnimation_Rendering;
        _zoomRenderingAttached = false;
    }

    private void ZoomAnimation_Rendering(object? sender, object args)
    {
        if (!ViewModel.HasImage || _lifetimeToken.IsCancellationRequested)
        {
            StopZoomAnimation();
            return;
        }
        var now = MotionClockMilliseconds;
        if (_zoomRetargetPending)
        {
            _zoomMotion.Retarget(_targetZoomScale, now);
            _zoomRetargetPending = false;
        }
        var complete = !_motionSettings.AnimationsEnabled || Visibility != Visibility.Visible
            || _zoomMotion.IsComplete(now);
        _zoomScale = complete ? _targetZoomScale : _zoomMotion.Sample(now);
        ApplyAnimatedZoomFrame();
        if (complete)
        {
            DetachZoomRendering();
            if (_zoomTargetFit || _zoomTargetFill)
            {
                _isFitZoom = _zoomTargetFit;
                _isFillZoom = _zoomTargetFill;
                _zoomScale = _targetZoomScale = 1;
                _zoomTargetFit = _zoomTargetFill = false;
                UpdateZoomControls();
            }
            _committedZoomScale = _zoomScale;
            QueueDeferredZoomRender();
        }
    }

    private void ApplyAnimatedZoomFrame()
    {
        if (!TryCalculateImageSurfaceTargetSize(out var targetWidth, out var targetHeight))
        {
            return;
        }

        var anchorX = _zoomAnimationAnchorX;
        var anchorY = _zoomAnimationAnchorY;
        var anchorViewportX = _zoomAnimationViewportX;
        var anchorViewportY = _zoomAnimationViewportY;
        NormalizeAnchorForTargetSize(
            ref anchorX,
            ref anchorY,
            ref anchorViewportX,
            ref anchorViewportY,
            targetWidth,
            targetHeight);

        _isZoomCommitInProgress = true;
        _suppressSwapChainSizeChangedForZoom = true;
        try
        {
            ApplyImageSurfaceSize(targetWidth, targetHeight);
        }
        finally
        {
            _isZoomCommitInProgress = false;
        }

        if (_hasZoomAnimationAnchor)
        {
            RestoreViewportAnchor(anchorX, anchorY, anchorViewportX, anchorViewportY);
        }
        else
        {
            CenterScrollableImage();
        }

        ApplySwapChainZoomPreview(
            targetWidth,
            targetHeight,
            anchorViewportX,
            anchorViewportY);
        UpdateZoomControls();
    }

    private void QueueDeferredZoomRender()
    {
        CancelAndDispose(ref _zoomRenderCts);
        _zoomRenderCts = CancellationTokenSource.CreateLinkedTokenSource(_lifetimeToken);
        var token = _zoomRenderCts.Token;
        _ = RenderZoomAfterInputSettlesAsync(token);
    }

    private async Task RenderZoomAfterInputSettlesAsync(CancellationToken cancellationToken)
    {
        try
        {
            await Task.Delay(ZoomRenderDebounceMilliseconds, cancellationToken);
            if (!TryCalculateImageSurfaceTargetSize(out var targetWidth, out var targetHeight))
            {
                return;
            }

            _isZoomCommitInProgress = true;
            try
            {
                await PresentViewportAsync(cancellationToken);
            }
            finally
            {
                // A canceled commit must not end a newer zoom gesture.
                if (!cancellationToken.IsCancellationRequested)
                {
                    EndSwapChainZoomPreview();
                    _isZoomCommitInProgress = false;
                    _suppressSwapChainSizeChangedForZoom = false;
                }
            }

            if (!cancellationToken.IsCancellationRequested)
            {
                _committedZoomScale = _zoomScale;
                UpdateZoomControls();
                ViewModel.UpdateRenderStatus(_renderer.LastRenderStatus);
                QueueFullResolutionUpgradeIfNeeded();
            }
        }
        catch (OperationCanceledException)
        {
        }
    }

    private bool HasCurrentFullResolutionLoaded(HdrImageDocument document)
    {
        return ReferenceEquals(document, _fullResolutionDocument)
            && _fullResolutionDeviceGeneration == _renderer.DeviceGeneration;
    }

    private static (int Width, int Height)? TryResolveKnownOrientedSize(
        HdrImageDocument document,
        DateTime lastWriteTimeUtc,
        int? preloadMaxPixelSize,
        out bool preloadedAtFullResolution)
    {
        preloadedAtFullResolution = false;
        if (document.HasRenderableGainMap
            && ImagePreloadCache.TryGetGainMapInputs(document.Path, lastWriteTimeUtc, preloadMaxPixelSize, out var inputs)
            && (preloadMaxPixelSize is null
                || Math.Max(inputs.Primary.PixelWidth, inputs.Primary.PixelHeight) < preloadMaxPixelSize.Value))
        {
            preloadedAtFullResolution = true;
            var orientation = new ExifOrientationTransform(
                inputs.Primary.PixelWidth,
                inputs.Primary.PixelHeight,
                (int)inputs.Constants.Orientation.X);
            return (orientation.Width, orientation.Height);
        }

        if (!document.HasRenderableGainMap
            && ImagePreloadCache.TryGetBaseBitmap(document.Path, lastWriteTimeUtc, preloadMaxPixelSize, out var bitmap)
            && (preloadMaxPixelSize is null
                || Math.Max(bitmap.PixelWidth, bitmap.PixelHeight) < preloadMaxPixelSize.Value))
        {
            preloadedAtFullResolution = true;
            return (bitmap.PixelWidth, bitmap.PixelHeight);
        }

        if (document.ExrProbe is { PixelWidth: > 0 and var exrWidth, PixelHeight: > 0 and var exrHeight })
        {
            return (exrWidth, exrHeight);
        }

        if (document.RadianceHdrProbe is { Width: > 0 and var hdrWidth, Height: > 0 and var hdrHeight })
        {
            return (hdrWidth, hdrHeight);
        }

        if (document.JxlProbe is { PixelWidth: > 0 and var jxlWidth, PixelHeight: > 0 and var jxlHeight })
        {
            return (jxlWidth, jxlHeight);
        }

        if (document.WicImageProbe is { IsPng: true, PixelWidth: > 0 and var pngWidth, PixelHeight: > 0 and var pngHeight })
        {
            return (checked((int)pngWidth), checked((int)pngHeight));
        }

        return null;
    }

    private void QueueFullResolutionUpgradeIfNeeded()
    {
        var document = _currentDocument;
        if (document is null
            || _isFitZoom
            || _isFillZoom
            || HasCurrentFullResolutionLoaded(document)
            || HdrSwapChainHost.Visibility != Visibility.Visible)
        {
            CancelAndDispose(ref _fullResolutionUpgradeCts);
            return;
        }

        var loadedWidth = _renderer.ContentOrientation is >= 5 and <= 8
            ? _renderer.ContentPixelHeight
            : _renderer.ContentPixelWidth;
        var loadedHeight = _renderer.ContentOrientation is >= 5 and <= 8
            ? _renderer.ContentPixelWidth
            : _renderer.ContentPixelHeight;
        if (loadedWidth <= 0 || loadedHeight <= 0)
        {
            return;
        }

        var sourceSize = GetKnownSourcePixelSize();
        if (sourceSize is { } full && full.Width <= loadedWidth && full.Height <= loadedHeight)
        {
            _fullResolutionDocument = document;
            _fullResolutionDeviceGeneration = _renderer.DeviceGeneration;
            return;
        }

        var displayedPixelsX = ImageSurface.Width * NativeZoomFactor * Math.Max(1.0, HdrSwapChainHost.CompositionScaleX);
        var displayedPixelsY = ImageSurface.Height * NativeZoomFactor * Math.Max(1.0, HdrSwapChainHost.CompositionScaleY);
        if (displayedPixelsX <= loadedWidth + 16.0 && displayedPixelsY <= loadedHeight + 16.0)
        {
            return;
        }

        CancelAndDispose(ref _fullResolutionUpgradeCts);
        var source = CancellationTokenSource.CreateLinkedTokenSource(_lifetimeToken);
        _fullResolutionUpgradeCts = source;
        _ = UpgradeCurrentDocumentToFullResolutionAsync(document, source);
    }

    private async Task UpgradeCurrentDocumentToFullResolutionAsync(
        HdrImageDocument document,
        CancellationTokenSource source)
    {
        var token = source.Token;
        try
        {
            await Task.Delay(220, token);
            if (!ReferenceEquals(document, _currentDocument)
                || HasCurrentFullResolutionLoaded(document)
                || _isFitZoom
                || HdrSwapChainHost.Visibility != Visibility.Visible)
            {
                return;
            }

            ViewModel.UpdateRenderStatus(Localization.GetString("StatusLoadingFullResolution"));
            await _renderer.LoadFullResolutionAsync(document, token);
            token.ThrowIfCancellationRequested();
            if (!ReferenceEquals(document, _currentDocument))
            {
                return;
            }

            _fullResolutionDocument = document;
            _fullResolutionDeviceGeneration = _renderer.DeviceGeneration;
            _sourceOrientedPixelSize ??= _renderer.ContentOrientation is >= 5 and <= 8
                ? (_renderer.ContentPixelHeight, _renderer.ContentPixelWidth)
                : (_renderer.ContentPixelWidth, _renderer.ContentPixelHeight);
            UpdateViewerStatus();
            await PresentViewportAsync(token);
            if (!token.IsCancellationRequested && ReferenceEquals(document, _currentDocument))
            {
                ViewModel.UpdateRenderStatus(_renderer.LastRenderStatus);
                ScheduleAnalysisAutoRefresh();
            }
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception ex)
        {
            if (!token.IsCancellationRequested && ReferenceEquals(document, _currentDocument))
            {
                ViewModel.UpdateRenderStatus(Localization.GetString("StatusLoadingFullResolutionFailedFormat", ex.GetType().Name, ex.Message));
            }
        }
        finally
        {
            if (ReferenceEquals(_fullResolutionUpgradeCts, source))
            {
                _fullResolutionUpgradeCts = null;
            }

            source.Dispose();
        }
    }

    private void ResetZoomToFit()
    {
        ResetNativeZoom();
        StopZoomAnimation();
        _isFitZoom = true;
        _isFillZoom = false;
        _zoomScale = 1.0;
        _targetZoomScale = 1.0;
        _committedZoomScale = 1.0;
        ClearPendingZoomAnchor();
        EndSwapChainZoomPreview();
        ResetInteractionScaleTransform();
        UpdateZoomControls();
    }

    private void UpdateZoomControls()
    {
        if (ZoomLevelText is null)
        {
            return;
        }

        var hasImage = ViewModel.HasImage;

        ZoomFitButton.IsEnabled = hasImage && !_isFitZoom;
        ActualSizeButton.IsEnabled = hasImage;
        ZoomFillButton.IsEnabled = hasImage && !_isFillZoom;
        UpdateZoomPresentation();
        UpdateViewerStatus();
    }

    private async Task ApplyHdrPreviewOverrideAsync(bool redraw = true, CancellationToken cancellationToken = default)
    {
        if (HdrPreviewModeSelector is null)
        {
            return;
        }

        var effectiveCancellationToken = cancellationToken == default
            ? _lifetimeToken
            : cancellationToken;
        effectiveCancellationToken.ThrowIfCancellationRequested();

        var viewMode = GetSelectedHdrViewMode();
        var headroomMode = HdrHeadroomModeSelector?.SelectedIndex switch
        {
            1 => HdrHeadroomMode.Manual,
            2 => HdrHeadroomMode.AblSoftProof,
            _ => HdrHeadroomMode.SystemAdaptive,
        };

        var headroomControlsEnabled = viewMode == GainmapViewMode.Adaptive;
        var usesSlider = headroomControlsEnabled && headroomMode == HdrHeadroomMode.Manual;
        if (HdrHeadroomModeSelector is not null)
        {
            HdrHeadroomModeSelector.IsEnabled = headroomControlsEnabled;
            HdrHeadroomModeSelector.Opacity = headroomControlsEnabled ? 1.0 : 0.55;
            HdrHeadroomModeSelector.Visibility = headroomControlsEnabled ? Visibility.Visible : Visibility.Collapsed;
        }

        if (HdrGainPanel is not null)
        {
            HdrGainPanel.Visibility = usesSlider ? Visibility.Visible : Visibility.Collapsed;
        }

        if (HdrGainSlider is not null)
        {
            HdrGainSlider.IsEnabled = true;
            HdrGainSlider.IsHitTestVisible = usesSlider;
            HdrGainSlider.Opacity = usesSlider ? 1.0 : 0.55;
        }

        UpdateSdrWhiteControls();
        UpdateHdrGainValueText();

        var displayConfiguration = IsLoaded
            ? CreateDisplayConfiguration()
            : _renderer.DisplayConfiguration;
        _renderer.ApplySettings(new HdrRendererSettings(
            viewMode,
            headroomMode,
            usesSlider && HdrGainSlider is not null ? CalculateManualDisplayCapacityStops() : null,
            AdaptiveToneMappingEnabled: headroomMode == HdrHeadroomMode.AblSoftProof,
            CalculateReferenceWhiteExposureScale(),
            _settings.ColorGamutMappingMode,
            displayConfiguration));

        if (IsLoaded && redraw)
        {
            await PresentViewportAsync(effectiveCancellationToken);
            effectiveCancellationToken.ThrowIfCancellationRequested();
            ViewModel.UpdateRenderStatus(_renderer.LastRenderStatus);
            ScheduleAnalysisAutoRefresh();
        }
    }

    private void UpdateHdrGainValueText()
    {
        if (HdrGainValueText is not null && HdrGainSlider is not null)
        {
            HdrGainValueText.Text = Localization.GetString("HdrGainStopsFormat", $"{HdrGainSlider.Value:0}", $"{CalculateManualDisplayCapacityStops():0.##}");
        }
    }

    private async Task UpdateHdrModeControlsForDocumentAsync(
        HdrImageDocument document,
        CancellationToken cancellationToken = default)
    {
        if (HdrPreviewModeSelector is null)
        {
            return;
        }

        var effectiveCancellationToken = cancellationToken == default
            ? _lifetimeToken
            : cancellationToken;
        effectiveCancellationToken.ThrowIfCancellationRequested();

        var hasGainMap = document.HasRenderableGainMap;
        var isSingleLayerHdr = document.Format.Kind == HdrImageKind.SingleLayerHdr
            || document.HeifAvifProbe?.HasHdrTransfer == true;
        var supportsHdrModes = hasGainMap || isSingleLayerHdr;

        _updatingHdrModeControls = true;
        try
        {
            SetHdrModeItemEnabled(0, true);
            SetHdrModeItemEnabled(1, supportsHdrModes);
            SetHdrModeItemEnabled(2, supportsHdrModes);
            SetHdrModeItemEnabled(3, hasGainMap);

            HdrPreviewModeSelector.SelectedIndex = (int)_settings.GetEffectiveHdrViewMode(hasGainMap, isSingleLayerHdr);

            if (HdrHeadroomModeSelector is not null && HdrHeadroomModeSelector.SelectedIndex < 0)
            {
                HdrHeadroomModeSelector.SelectedIndex = 0;
            }
        }
        finally
        {
            _updatingHdrModeControls = false;
        }

        UpdateSdrWhiteControls();
        await ApplyHdrPreviewOverrideAsync(redraw: false, cancellationToken: effectiveCancellationToken);
        effectiveCancellationToken.ThrowIfCancellationRequested();
    }

    private void SetHdrModeItemEnabled(int index, bool enabled)
    {
        if (HdrPreviewModeSelector?.Items.Count > index
            && HdrPreviewModeSelector.Items[index] is ComboBoxItem item)
        {
            item.IsEnabled = enabled;
            item.Opacity = enabled ? 1.0 : 0.45;
            item.Visibility = enabled ? Visibility.Visible : Visibility.Collapsed;
        }
    }

    private void ApplyViewerSettings()
    {
        ImageScroller.ZoomMode = _settings.TouchpadGesturesEnabled ? ZoomMode.Enabled : ZoomMode.Disabled;
        _renderer.ApplySettings(_renderer.Settings with
        {
            ColorGamutMappingMode = _settings.ColorGamutMappingMode,
        });

        ApplyInspectorLayout();

        UpdateFolderNavigationOverlay();
    }

    private void SnapHdrGainSliderToDisplayPeakIfNeeded()
    {
        SnapHdrGainSliderToDisplayPeak(force: false);
    }

    private void SnapHdrGainSliderToDisplayPeak(bool force)
    {
        if (HdrGainSlider is null)
        {
            return;
        }

        var displayPeak = _renderer.DisplayConfiguration.MaxLuminanceInNits;
        if (displayPeak <= 0.0)
        {
            return;
        }

        if (force || Math.Abs(HdrGainSlider.Value - 1000.0) <= 1.0)
        {
            HdrGainSlider.Value = Math.Clamp(displayPeak, HdrGainSlider.Minimum, HdrGainSlider.Maximum);
        }
    }

    private float CalculateManualDisplayCapacityStops()
    {
        if (HdrGainSlider is null)
        {
            return 0.0f;
        }

        var sdrWhite = Math.Max(_renderer.DisplayConfiguration.SdrWhiteLevelInNits, 80.0);
        var targetPeak = Math.Max(HdrGainSlider.Value, sdrWhite);
        return (float)Math.Clamp(Math.Log2(targetPeak / sdrWhite), 0.0, 16.0);
    }

    private void InitializeDisplayInformation()
    {
        if (App.MainWindow is null)
        {
            return;
        }

        try
        {
            if (_displayInformation is null)
            {
                var hwnd = WindowNative.GetWindowHandle(App.MainWindow);
                var windowId = Win32Interop.GetWindowIdFromWindow(hwnd);
                _displayInformation = DisplayInformation.CreateForWindowId(windowId);
            }

            if (!_isDisplayInformationEventAttached)
            {
                _displayInformation.AdvancedColorInfoChanged += DisplayInformation_AdvancedColorInfoChanged;
                _isDisplayInformationEventAttached = true;
            }
        }
        catch
        {
            _displayInformation = null;
            _isDisplayInformationEventAttached = false;
        }
    }

    private void RefreshRendererDisplayConfiguration(bool forceOutputQuery = false)
    {
        if (forceOutputQuery)
        {
            InvalidateDisplayOutputCache();
        }

        _renderer.ApplySettings(_renderer.Settings with
        {
            DisplayConfiguration = CreateDisplayConfiguration(),
            ReferenceWhiteExposureScale = CalculateReferenceWhiteExposureScale(),
        });
    }

    // The reference-white override slider is a diffuse-white / exposure control.
    // Single-layer PQ/HLG and standard gain maps use a 203-nit content reference;
    // Apple HDRGainMap defaults to the current display SDR white. App
    // scene-linear units remain anchored at 80 nits internally.
    private float CalculateReferenceWhiteExposureScale()
    {
        var hasOverride = SdrWhiteOverrideToggle?.IsOn == true
            && SdrWhiteSlider is not null
            && CurrentDocumentUsesReferenceWhite()
            && SelectedViewModeUsesReferenceWhite();
        if (!hasOverride)
        {
            return 1.0f;
        }

        var targetWhite = Math.Clamp(SdrWhiteSlider!.Value, 80.0, 600.0);
        return (float)(targetWhite / GetCurrentReferenceWhiteNits());
    }

    private double GetCurrentReferenceWhiteNits(double? displaySdrWhiteNits = null)
    {
        if (_currentDocument?.HasRenderableGainMap == true)
        {
            return CurrentDocumentUsesAppleGainMapReferenceWhite()
                ? Math.Max(displaySdrWhiteNits ?? (_renderer.DisplayConfiguration.SceneToSdrWhiteScale * 80.0), 80.0)
                : 203.0;
        }

        if (CurrentViewModelLooksLikeGainMapHdr())
        {
            return CurrentDocumentUsesAppleGainMapReferenceWhite()
                ? Math.Max(displaySdrWhiteNits ?? (_renderer.DisplayConfiguration.SceneToSdrWhiteScale * 80.0), 80.0)
                : 203.0;
        }

        return 203.0;
    }

    private bool CurrentDocumentUsesReferenceWhite()
    {
        if (_currentDocument is { } document
            && (document.HasRenderableGainMap
                || document.Format.Kind == HdrImageKind.SingleLayerHdr
                || document.HeifAvifProbe?.HasHdrTransfer == true))
        {
            return true;
        }

        return CurrentViewModelLooksLikeGainMapHdr() || CurrentViewModelLooksLikeSingleLayerHdr();
    }

    private bool CurrentDocumentUsesAppleGainMapReferenceWhite()
    {
        if (_currentDocument is { } document)
        {
            return document.HasRenderableGainMap
                && (document.GainMapProbe?.Metadata?.Source.StartsWith("Apple HDRGainMap", StringComparison.Ordinal) == true
                    || document.HeifAvifProbe?.HasAppleHdrGainMapSignal == true);
        }

        return ViewModel.IsAppleGainMapHdr;
    }

    private bool CurrentViewModelLooksLikeGainMapHdr()
    {
        if (_currentDocument is { } document)
        {
            return document.HasRenderableGainMap;
        }

        return ViewModel.HasImage && ViewModel.IsGainMapHdr;
    }

    private bool CurrentViewModelLooksLikeSingleLayerHdr()
    {
        if (_currentDocument is { } document)
        {
            return document.Format.Kind == HdrImageKind.SingleLayerHdr
                || document.HeifAvifProbe?.HasHdrTransfer == true;
        }

        return ViewModel.HasImage && ViewModel.IsSingleLayerHdr;
    }

    private void InvalidateDisplayOutputCache()
    {
        _displayOutputCacheValid = false;
        _cachedMonitorHandle = IntPtr.Zero;
        _cachedDxgiPeakNits = null;
        _cachedDxgiFullFrameNits = null;
        _cachedDxgiDetails = "DXGI output unavailable";
        _cachedDxgiDeviceName = null;
        _cachedEdidMetadata = null;
    }

    private HdrDisplayConfiguration CreateDisplayConfiguration()
    {
        if (_displayInformation is null)
        {
            return HdrDisplayConfiguration.Unknown;
        }

        try
        {
            var advancedColorInfo = _displayInformation.GetAdvancedColorInfo();
            var kind = advancedColorInfo.CurrentAdvancedColorKind;
            var sdrWhite = advancedColorInfo.SdrWhiteLevelInNits > 0.0
                ? advancedColorInfo.SdrWhiteLevelInNits
                : 80.0;
            var systemSdrWhite = sdrWhite;
            var hasReferenceWhiteOverride = SdrWhiteOverrideToggle?.IsOn == true
                && SdrWhiteSlider is not null
                && CurrentDocumentUsesReferenceWhite()
                && SelectedViewModeUsesReferenceWhite();
            var advancedColorPeak = advancedColorInfo.MaxLuminanceInNits;
            var advancedColorFullFrame = advancedColorInfo.MaxAverageFullFrameLuminanceInNits;
            var peakLuminance = advancedColorPeak;
            var fullFrameLuminance = advancedColorFullFrame;
            var details = "Windows App SDK DisplayInformation";
            string? dxgiDisplayDeviceName = null;
            EdidHdrMetadata? edidMetadata = null;

            if (App.MainWindow is not null)
            {
                var hwnd = WindowNative.GetWindowHandle(App.MainWindow);
                var monitor = MonitorFromWindow(hwnd, MonitorDefaultToNearest);
                if (_displayOutputCacheValid
                    && monitor != IntPtr.Zero
                    && monitor == _cachedMonitorHandle)
                {
                    dxgiDisplayDeviceName = _cachedDxgiDeviceName;
                    edidMetadata = _cachedEdidMetadata;
                    if (_cachedDxgiPeakNits is > 0.0)
                    {
                        peakLuminance = _cachedDxgiPeakNits.Value;
                        fullFrameLuminance = _cachedDxgiFullFrameNits ?? fullFrameLuminance;
                        details = $"DXGI output luminance; {_cachedDxgiDetails}; AdvancedColor peak/full-frame {advancedColorPeak:0}/{advancedColorFullFrame:0} nits";
                    }
                }
                else
                {
                    var dxgiPeak = TryGetDxgiMaxLuminanceForWindow(
                        hwnd,
                        out var dxgiFullFrame,
                        out var dxgiDetails,
                        out dxgiDisplayDeviceName);
                    if (kind == DisplayAdvancedColorKind.HighDynamicRange)
                    {
                        _ = EdidHdrMetadataReader.TryReadForDisplay(dxgiDisplayDeviceName, out edidMetadata);
                    }

                    _cachedMonitorHandle = monitor;
                    _cachedDxgiPeakNits = dxgiPeak;
                    _cachedDxgiFullFrameNits = dxgiFullFrame;
                    _cachedDxgiDetails = dxgiDetails;
                    _cachedDxgiDeviceName = dxgiDisplayDeviceName;
                    _cachedEdidMetadata = edidMetadata;
                    _displayOutputCacheValid = monitor != IntPtr.Zero;
                    if (dxgiPeak is > 0.0)
                    {
                        peakLuminance = dxgiPeak.Value;
                        fullFrameLuminance = dxgiFullFrame ?? fullFrameLuminance;
                        details = $"DXGI output luminance; {dxgiDetails}; AdvancedColor peak/full-frame {advancedColorPeak:0}/{advancedColorFullFrame:0} nits";
                    }
                }
            }

            if (kind == DisplayAdvancedColorKind.HighDynamicRange && edidMetadata is not null)
            {
                var edidSummary = edidMetadata.MaxFrameAverageLuminanceInNits is > 0.0
                    ? $"EDID HDR peak/full-frame {edidMetadata.MaxLuminanceInNits:0}/{edidMetadata.MaxFrameAverageLuminanceInNits.Value:0} nits from {edidMetadata.Source}"
                    : $"EDID HDR peak {edidMetadata.MaxLuminanceInNits:0} nits from {edidMetadata.Source}";

                if (ShouldUseEdidPeakFallback(
                    peakLuminance,
                    fullFrameLuminance,
                    sdrWhite,
                    edidMetadata.MaxLuminanceInNits))
                {
                    peakLuminance = edidMetadata.MaxLuminanceInNits;
                    fullFrameLuminance = edidMetadata.MaxFrameAverageLuminanceInNits ?? fullFrameLuminance;
                    details = $"{details}; using {edidSummary} because Windows peak is not reliable";
                }
                else
                {
                    details = $"{details}; {edidSummary}";
                }
            }

            if (hasReferenceWhiteOverride)
            {
                details = $"{details}; reference white override {SdrWhiteSlider!.Value:0} nits (auto {GetCurrentReferenceWhiteNits(systemSdrWhite):0} nits; display SDR white {systemSdrWhite:0} nits)";
            }

            return new HdrDisplayConfiguration(
                kind.ToString(),
                kind == DisplayAdvancedColorKind.HighDynamicRange,
                advancedColorInfo.IsAdvancedColorKindAvailable(DisplayAdvancedColorKind.HighDynamicRange),
                sdrWhite,
                peakLuminance,
                fullFrameLuminance,
                details);
        }
        catch (Exception ex)
        {
            InvalidateDisplayOutputCache();
            return HdrDisplayConfiguration.Unknown with
            {
                Details = $"Display HDR state unavailable: {ex.GetType().Name}"
            };
        }
    }

    private void UpdateSdrWhiteControls()
    {
        if (SdrWhitePanel is null || SdrWhiteOverrideToggle is null || SdrWhiteSlider is null || SdrWhiteValueText is null)
        {
            return;
        }

        if (!SelectedViewModeUsesReferenceWhite()
            || !CurrentDocumentUsesReferenceWhite())
        {
            SdrWhitePanel.Visibility = Visibility.Collapsed;
            SdrWhiteSlider.IsEnabled = false;
            SdrWhiteSlider.Visibility = Visibility.Collapsed;
            SdrWhiteValueText.Text = Localization.GetString("SdrWhiteFixed");
            return;
        }

        SdrWhitePanel.Visibility = Visibility.Visible;
        var enabled = SdrWhiteOverrideToggle.IsOn;
        SdrWhiteSlider.IsEnabled = enabled;
        SdrWhiteSlider.Visibility = enabled ? Visibility.Visible : Visibility.Collapsed;
        var defaultPrefix = _currentDocument?.HasRenderableGainMap == true || CurrentViewModelLooksLikeGainMapHdr()
            ? Localization.GetString("SdrWhiteAuto")
            : Localization.GetString("SdrWhiteAbsolute");
        SdrWhiteValueText.Text = enabled
            ? $"{SdrWhiteSlider.Value:0} nits"
            : $"{defaultPrefix} {GetCurrentReferenceWhiteNits():0} nits";
    }

    private GainmapViewMode GetSelectedHdrViewMode()
    {
        return HdrPreviewModeSelector?.SelectedIndex switch
        {
            0 => GainmapViewMode.Sdr,
            2 => GainmapViewMode.AlternateImage,
            3 => GainmapViewMode.GainMap,
            _ => GainmapViewMode.Adaptive,
        };
    }

    private bool SelectedViewModeUsesReferenceWhite()
    {
        return GetSelectedHdrViewMode() is not GainmapViewMode.Sdr and not GainmapViewMode.GainMap;
    }


    private bool UpdateImageSurfaceLayout()
    {
        CommitNativeZoom();
        if (!TryCalculateImageSurfaceTargetSize(out var targetWidth, out var targetHeight))
        {
            return false;
        }

        return ApplyImageSurfaceSize(targetWidth, targetHeight);
    }

    private bool TryCalculateImageSurfaceTargetSize(out double targetWidth, out double targetHeight)
    {
        UpdatePreviewSurfaceClip();
        var availableWidth = PreviewSurface.ActualWidth;
        var availableHeight = PreviewSurface.ActualHeight;
        targetWidth = availableWidth;
        targetHeight = availableHeight;
        if (availableWidth <= 0.0 || availableHeight <= 0.0)
        {
            return false;
        }

        var contentAspectRatio = _preparedDisplayAspectRatio ?? (_useXamlFallbackLayoutAspectRatio
            ? _xamlFallbackDisplayAspectRatio
            : _renderer.ContentDisplayAspectRatio);
        if (contentAspectRatio is { } aspectRatio && aspectRatio > 0.0)
        {
            (targetWidth, targetHeight) = _isFillZoom
                ? ViewerViewportMath.CalculateFillSize(availableWidth, availableHeight, aspectRatio)
                : ViewerViewportMath.CalculateFitSize(availableWidth, availableHeight, aspectRatio);
        }

        if (!_isFitZoom && !_isFillZoom)
        {
            targetWidth *= _zoomScale;
            targetHeight *= _zoomScale;
        }

        return true;
    }

    private void UpdatePreviewSurfaceClip()
    {
        if (PreviewSurface.ActualWidth <= 0.0 || PreviewSurface.ActualHeight <= 0.0)
        {
            return;
        }

        PreviewSurface.Clip = new RectangleGeometry
        {
            Rect = new Windows.Foundation.Rect(0.0, 0.0, PreviewSurface.ActualWidth, PreviewSurface.ActualHeight)
        };
    }

    private bool ApplyImageSurfaceSize(double width, double height)
    {
        var targetWidth = Math.Max(1.0, width);
        var targetHeight = Math.Max(1.0, height);
        var viewportWidth = Math.Max(PreviewSurface.ActualWidth, targetWidth);
        var viewportHeight = Math.Max(PreviewSurface.ActualHeight, targetHeight);
        var changed = Math.Abs(ImageSurface.Width - targetWidth) > 0.5
            || Math.Abs(ImageSurface.Height - targetHeight) > 0.5
            || double.IsNaN(ImageViewport.Width)
            || double.IsNaN(ImageViewport.Height)
            || Math.Abs(ImageViewport.Width - viewportWidth) > 0.5
            || Math.Abs(ImageViewport.Height - viewportHeight) > 0.5;
        ImageViewport.Width = viewportWidth;
        ImageViewport.Height = viewportHeight;
        ImageSurface.Width = targetWidth;
        ImageSurface.Height = targetHeight;
        FallbackImage.Width = ImageSurface.Width;
        FallbackImage.Height = ImageSurface.Height;
        ImageSurface.Clip = new RectangleGeometry
        {
            Rect = new Windows.Foundation.Rect(0.0, 0.0, ImageSurface.Width, ImageSurface.Height)
        };
        if (!_isZoomPreviewActive) ImageSurface.UpdateLayout();
        if (!_isZoomPreviewActive)
        {
            ApplySwapChainHostPlacement(targetWidth, targetHeight);
        }

        UpdateZoomPresentation();
        UpdateNativeZoomLimits();
        return changed;
    }

    private double CalculateActualSizeZoomScale()
    {
        var availableWidth = PreviewSurface.ActualWidth;
        var availableHeight = PreviewSurface.ActualHeight;
        var isSdr = FallbackImage.Visibility == Visibility.Visible && _fallbackPixelHeight > 0;
        var sourceSize = GetKnownSourcePixelSize();
        var aspectRatio = sourceSize is { } size ? (double)size.Width / size.Height
            : isSdr ? (double)_fallbackPixelWidth / _fallbackPixelHeight : _renderer.ContentDisplayAspectRatio;
        if (availableWidth <= 0.0 || availableHeight <= 0.0 || aspectRatio is null or <= 0.0)
        {
            return 1.0;
        }

        var contentWidth = sourceSize?.Width ?? (isSdr ? checked((int)_fallbackPixelWidth) : _renderer.ContentPixelWidth);
        var contentHeight = sourceSize?.Height ?? (isSdr ? checked((int)_fallbackPixelHeight) : _renderer.ContentPixelHeight);
        var orientationSwapsDimensions = sourceSize is null && !isSdr && _renderer.ContentOrientation is >= 5 and <= 8;
        return ViewerViewportMath.CalculateActualSizeZoomScale(
            availableWidth,
            availableHeight,
            aspectRatio.Value,
            contentWidth,
            contentHeight,
            HdrSwapChainHost.CompositionScaleX,
            HdrSwapChainHost.CompositionScaleY,
            orientationSwapsDimensions);
    }

    private void CenterScrollableImage()
    {
        if (ImageScroller is null || ImageViewport is null)
        {
            return;
        }

        var horizontalOffset = Math.Max(0.0, (ImageViewport.Width - PreviewSurface.ActualWidth) / 2.0);
        var verticalOffset = Math.Max(0.0, (ImageViewport.Height - PreviewSurface.ActualHeight) / 2.0);
        SetLayoutScrollOverride(horizontalOffset, verticalOffset);
        ImageScroller.ChangeView(horizontalOffset, verticalOffset, null, true);
    }

    private bool TryCaptureViewportAnchor(
        out double anchorX,
        out double anchorY,
        out double anchorViewportX,
        out double anchorViewportY)
    {
        return TryCaptureViewportPointAnchor(
            new Windows.Foundation.Point(
                PreviewSurface.ActualWidth / 2.0,
                PreviewSurface.ActualHeight / 2.0),
            out anchorX,
            out anchorY,
            out anchorViewportX,
            out anchorViewportY);
    }

    private void SetPendingZoomAnchorToViewportCenter()
    {
        if (PreviewSurface.ActualWidth <= 1.0 || PreviewSurface.ActualHeight <= 1.0)
        {
            ClearPendingZoomAnchor();
            return;
        }

        SetPendingZoomAnchor(new Windows.Foundation.Point(
            PreviewSurface.ActualWidth / 2.0,
            PreviewSurface.ActualHeight / 2.0));
    }

    private void SetPendingZoomAnchor(Windows.Foundation.Point pointInPreview)
    {
        CommitNativeZoom();
        if (!TryCaptureViewportPointAnchor(pointInPreview, out var anchorX, out var anchorY, out var anchorViewportX, out var anchorViewportY))
        {
            ClearPendingZoomAnchor();
            return;
        }

        _hasPendingZoomAnchor = true;
        _pendingZoomAnchorX = anchorX;
        _pendingZoomAnchorY = anchorY;
        _pendingZoomViewportX = anchorViewportX;
        _pendingZoomViewportY = anchorViewportY;
    }

    private bool TryCaptureViewportPointAnchor(
        Windows.Foundation.Point pointInPreview,
        out double anchorX,
        out double anchorY,
        out double anchorViewportX,
        out double anchorViewportY)
    {
        anchorX = 0.5;
        anchorY = 0.5;
        anchorViewportX = Math.Clamp(pointInPreview.X, 0.0, Math.Max(0.0, PreviewSurface.ActualWidth));
        anchorViewportY = Math.Clamp(pointInPreview.Y, 0.0, Math.Max(0.0, PreviewSurface.ActualHeight));
        if (ImageScroller is null
            || ImageViewport is null
            || ImageSurface.Width <= 1.0
            || ImageSurface.Height <= 1.0)
        {
            return false;
        }

        var imageLeft = Math.Max(0.0, (ImageViewport.Width - ImageSurface.Width) / 2.0);
        var imageTop = Math.Max(0.0, (ImageViewport.Height - ImageSurface.Height) / 2.0);
        var contentX = ImageScroller.HorizontalOffset + anchorViewportX;
        var contentY = ImageScroller.VerticalOffset + anchorViewportY;
        var layoutX = (contentX - imageLeft) / ImageSurface.Width;
        var layoutY = (contentY - imageTop) / ImageSurface.Height;
        var scaleX = Math.Abs(ImageInteractionScaleTransform.ScaleX) > 0.0001
            ? ImageInteractionScaleTransform.ScaleX
            : 1.0;
        var scaleY = Math.Abs(ImageInteractionScaleTransform.ScaleY) > 0.0001
            ? ImageInteractionScaleTransform.ScaleY
            : 1.0;
        var origin = ImageSurface.RenderTransformOrigin;
        anchorX = Math.Clamp(origin.X + ((layoutX - origin.X) / scaleX), 0.0, 1.0);
        anchorY = Math.Clamp(origin.Y + ((layoutY - origin.Y) / scaleY), 0.0, 1.0);
        return true;
    }

    private bool TryConsumePendingZoomAnchor(
        out double anchorX,
        out double anchorY,
        out double anchorViewportX,
        out double anchorViewportY)
    {
        anchorX = _pendingZoomAnchorX;
        anchorY = _pendingZoomAnchorY;
        anchorViewportX = _pendingZoomViewportX;
        anchorViewportY = _pendingZoomViewportY;
        if (!_hasPendingZoomAnchor)
        {
            return false;
        }

        _hasPendingZoomAnchor = false;
        return true;
    }

    private void ClearPendingZoomAnchor()
    {
        _hasPendingZoomAnchor = false;
        _pendingZoomAnchorX = 0.5;
        _pendingZoomAnchorY = 0.5;
        _pendingZoomViewportX = 0.5;
        _pendingZoomViewportY = 0.5;
    }

    private void NormalizeAnchorForTargetSize(ref double anchorX, ref double anchorY, double targetWidth, double targetHeight)
    {
        var horizontalBlend = ViewerViewportMath.CalculatePointerAnchorBlend(targetWidth, PreviewSurface.ActualWidth);
        var verticalBlend = ViewerViewportMath.CalculatePointerAnchorBlend(targetHeight, PreviewSurface.ActualHeight);
        anchorX = ViewerViewportMath.Lerp(0.5, anchorX, horizontalBlend);
        anchorY = ViewerViewportMath.Lerp(0.5, anchorY, verticalBlend);
    }

    private void NormalizeAnchorForTargetSize(
        ref double anchorX,
        ref double anchorY,
        ref double anchorViewportX,
        ref double anchorViewportY,
        double targetWidth,
        double targetHeight)
    {
        var horizontalBlend = ViewerViewportMath.CalculatePointerAnchorBlend(targetWidth, PreviewSurface.ActualWidth);
        var verticalBlend = ViewerViewportMath.CalculatePointerAnchorBlend(targetHeight, PreviewSurface.ActualHeight);
        anchorX = ViewerViewportMath.Lerp(0.5, anchorX, horizontalBlend);
        anchorY = ViewerViewportMath.Lerp(0.5, anchorY, verticalBlend);
        anchorViewportX = ViewerViewportMath.Lerp(PreviewSurface.ActualWidth / 2.0, anchorViewportX, horizontalBlend);
        anchorViewportY = ViewerViewportMath.Lerp(PreviewSurface.ActualHeight / 2.0, anchorViewportY, verticalBlend);
    }

    private void RestoreViewportAnchor(double anchorX, double anchorY, double anchorViewportX, double anchorViewportY)
    {
        if (ImageScroller is null || ImageViewport is null)
        {
            return;
        }

        var imageLeft = Math.Max(0.0, (ImageViewport.Width - ImageSurface.Width) / 2.0);
        var imageTop = Math.Max(0.0, (ImageViewport.Height - ImageSurface.Height) / 2.0);
        var viewportX = Math.Clamp(anchorViewportX, 0.0, Math.Max(0.0, PreviewSurface.ActualWidth));
        var viewportY = Math.Clamp(anchorViewportY, 0.0, Math.Max(0.0, PreviewSurface.ActualHeight));
        var maxScrollX = Math.Max(0.0, ImageViewport.Width - PreviewSurface.ActualWidth);
        var maxScrollY = Math.Max(0.0, ImageViewport.Height - PreviewSurface.ActualHeight);
        var targetOffsetX = imageLeft + (ImageSurface.Width * Math.Clamp(anchorX, 0.0, 1.0)) - viewportX;
        var targetOffsetY = imageTop + (ImageSurface.Height * Math.Clamp(anchorY, 0.0, 1.0)) - viewportY;
        targetOffsetX = Math.Clamp(targetOffsetX, 0.0, maxScrollX);
        targetOffsetY = Math.Clamp(targetOffsetY, 0.0, maxScrollY);
        SetLayoutScrollOverride(targetOffsetX, targetOffsetY);
        ImageScroller.ChangeView(targetOffsetX, targetOffsetY, null, disableAnimation: true);
    }

    private void QueueAdjacentPreloads()
    {
        _imagePreloads.QueueAdjacent(
            _folderImagePaths,
            _currentFolderIndex,
            _settings.PreloadAdjacentImages,
            AppUserSettings.NormalizeAdjacentPreloadRadius(_settings.AdjacentPreloadRadius),
            _settings.SkipCloudPlaceholders,
            CalculateViewerPreloadMaxPixelSize());
    }

    private static void CancelAndDispose(ref CancellationTokenSource? cancellationTokenSource)
    {
        var source = cancellationTokenSource;
        cancellationTokenSource = null;
        if (source is null)
        {
            return;
        }

        try
        {
            source.Cancel();
        }
        finally
        {
            source.Dispose();
        }
    }

    private int CalculateViewerPreloadMaxPixelSize()
    {
        // Same formula as the renderer's own decode request. The swap chain is
        // viewport-sized, so adjacent preloads derived from PreviewSurface stay
        // usable after zoom.
        var compositionScale = Math.Max(HdrSwapChainHost?.CompositionScaleX ?? 1.0, HdrSwapChainHost?.CompositionScaleY ?? 1.0);
        var width = PreviewSurface?.ActualWidth > 0.0 ? PreviewSurface.ActualWidth : 1280.0;
        var height = PreviewSurface?.ActualHeight > 0.0 ? PreviewSurface.ActualHeight : 900.0;
        return D3D11HdrRenderPipeline.CalculateDecodeTargetForSurface(Math.Max(width, height) * compositionScale);
    }

    private static bool ShouldUseEdidPeakFallback(
        double reportedPeakLuminance,
        double reportedFullFrameLuminance,
        double sdrWhiteLuminance,
        double edidPeakLuminance)
    {
        if (edidPeakLuminance <= 0.0)
        {
            return false;
        }

        if (reportedPeakLuminance <= 0.0 || reportedPeakLuminance <= sdrWhiteLuminance)
        {
            return true;
        }

        var reportedPeakLooksLikeFullFrame = reportedFullFrameLuminance > 0.0
            && Math.Abs(reportedPeakLuminance - reportedFullFrameLuminance) <= Math.Max(1.0, reportedPeakLuminance * 0.02);

        return reportedPeakLooksLikeFullFrame && edidPeakLuminance > reportedPeakLuminance * 1.25;
    }

    private static double? TryGetDxgiMaxLuminanceForWindow(
        IntPtr hwnd,
        out double? fullFrameLuminance,
        out string details,
        out string? displayDeviceName)
    {
        fullFrameLuminance = null;
        details = "DXGI output unavailable";
        displayDeviceName = null;
        var monitor = MonitorFromWindow(hwnd, MonitorDefaultToNearest);
        if (monitor == IntPtr.Zero)
        {
            return null;
        }

        try
        {
            using var factory = Vortice.DXGI.DXGI.CreateDXGIFactory1<IDXGIFactory1>();
            double? firstAttachedPeak = null;
            double? firstAttachedFullFrame = null;
            string? firstAttachedDetails = null;
            string? firstAttachedDisplayDeviceName = null;

            for (uint adapterIndex = 0; ; adapterIndex++)
            {
                var adapterResult = factory.EnumAdapters1(adapterIndex, out var adapter);
                if (adapterResult.Failure)
                {
                    break;
                }

                using (adapter)
                {
                    for (uint outputIndex = 0; ; outputIndex++)
                    {
                        var outputResult = adapter.EnumOutputs(outputIndex, out var output);
                        if (outputResult.Failure)
                        {
                            break;
                        }

                        using (output)
                        using (var output6 = output.QueryInterfaceOrNull<IDXGIOutput6>())
                        {
                            if (output6 is null)
                            {
                                continue;
                            }

                            var description = output6.Description1;
                            if (!description.AttachedToDesktop)
                            {
                                continue;
                            }

                            var outputDetails = $"{description.DeviceName} max {description.MaxLuminance:0} nits full-frame {description.MaxFullFrameLuminance:0} nits";
                            if (description.Monitor == monitor)
                            {
                                details = outputDetails;
                                displayDeviceName = description.DeviceName;
                                if (description.MaxLuminance <= 0.0f)
                                {
                                    return null;
                                }

                                fullFrameLuminance = description.MaxFullFrameLuminance;
                                return description.MaxLuminance;
                            }

                            if (description.MaxLuminance <= 0.0f)
                            {
                                continue;
                            }

                            firstAttachedPeak ??= description.MaxLuminance;
                            firstAttachedFullFrame ??= description.MaxFullFrameLuminance;
                            firstAttachedDetails ??= outputDetails;
                            firstAttachedDisplayDeviceName ??= description.DeviceName;
                        }
                    }
                }
            }

            if (firstAttachedPeak is not null)
            {
                fullFrameLuminance = firstAttachedFullFrame;
                details = $"{firstAttachedDetails}; monitor handle match unavailable";
                displayDeviceName = firstAttachedDisplayDeviceName;
                return firstAttachedPeak;
            }
        }
        catch (Exception ex)
        {
            details = $"DXGI output unavailable: {ex.GetType().Name}";
        }

        return null;
    }

    [DllImport("user32.dll")]
    private static extern IntPtr MonitorFromWindow(IntPtr hwnd, uint flags);
}



