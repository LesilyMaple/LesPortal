//! UI016 is shared by the source scanner and post-expansion compiler.
//! A capability belongs to one operation in one adapter, never an entire
//! package or file. Business code may supply content, not paint callbacks.
const UI: &str = "lesportal-ui";
pub fn trust_binding(name: &str) -> bool {
    matches!(
        name,
        "BCryptOpenAlgorithmProvider"
            | "BCryptCloseAlgorithmProvider"
            | "BCryptHash"
            | "BCryptImportKeyPair"
            | "BCryptVerifySignature"
            | "BCryptDestroyKey"
            | "NCryptOpenStorageProvider"
            | "NCryptOpenKey"
            | "NCryptExportKey"
            | "NCryptSignHash"
            | "NCryptFreeObject"
    )
}
const HOST: &str = "lesportal-host";
const CAPTURE: &str = "lesportal-screenshot";
const HISTORY: &str = "lesportal-clipboard";
const PREVIEW: &str = "lesportal-quick-preview";
const UNLOCKER: &str = "lesportal-file-unlocker";
const DRAWING: &str = "design/drawing.rs";
const DIALOG: &str = "design/dialog_composition.rs";

type Site<'a> = (&'a str, &'a str, &'a str);

pub fn forbidden(package: &str, entry: (&str, &str), owner: &str, name: &str, kit: bool) -> bool {
    let site = (package, entry.0, entry.1);
    if native_api(name) {
        return !native(site, name);
    }
    if owner == "LayeredBitmap" {
        return match name {
            // A zeroed allocation cannot draw. Each way to access its
            // pixels, obtain the native context or present it is guarded.
            "dc" | "pixels_mut" | "upload" => !bitmap(site, name),
            _ => false,
        };
    }
    // These public content adapters accept pixel data. Restrict the final
    // display operation, including calls through aliases or helper modules.
    match name {
        "wheel_caption_mask" => {
            return site != (HOST, "desktop/wheel/overlay/labels.rs", "draw_batches");
        }
        "paint_capture_edge" => return site != (CAPTURE, "live/frame.rs", "edge_proc"),
        "countdown_surface" => {
            return site != (CAPTURE, "live/record/countdown.rs", "Countdown::show");
        }
        "clipboard_png" => {
            return !matches!(
                site,
                (
                    HISTORY,
                    "ui.rs",
                    "Thumbnails::receive" | "HistoryWindow::receive"
                )
            );
        }
        "clipboard_thumbnail" => return site != (HISTORY, "ui/history_row.rs", "preview_slot"),
        "clipboard_image" => {
            return site != (HISTORY, "ui/presentation.rs", "HistoryWindow::details_view");
        }
        "preview_texture" => return site != (PREVIEW, "view/picture.rs", "Raster::prepare"),
        "quick_preview_frame" => return site != (PREVIEW, "view/picture.rs", "Raster::element"),
        "relation_layer" => {
            return !matches!(
                site,
                (UNLOCKER, "graph.rs", "graph") | (UI, DRAWING, "relation_sample")
            );
        }
        "capture_texture" => {
            return !matches!(
                site,
                (CAPTURE, "editor.rs", "start")
                    | (CAPTURE, "editor/overlay.rs", "Overlay::render")
                    | (CAPTURE, "views.rs", "image_tiles")
                    | (CAPTURE, "live/player.rs", "decode")
            );
        }
        "capture_drag" => return site != (CAPTURE, "editor/overlay.rs", "Overlay::render"),
        "placed_overlay" => {
            return !matches!(
                site,
                (CAPTURE, "editor/overlay.rs", "Overlay::render")
                    | (CAPTURE, "editor/toolbar.rs", "Overlay::toolbar")
            );
        }
        "overlay" if owner == "WheelSectors" => {
            return site
                != (
                    HOST,
                    "library_ui/wheel_board/scene.rs",
                    "render_scene_board",
                );
        }
        "capture_image" => {
            return !matches!(
                site,
                (CAPTURE, "views.rs", "Pin::render" | "LongView::render")
                    | (CAPTURE, "views/recognition.rs", "OcrView::render")
                    | (CAPTURE, "live/player/toolbar.rs", "Player::render")
                    | (CAPTURE, "editor/overlay.rs", "Overlay::render")
            );
        }
        _ => {}
    }
    if !kit {
        return false;
    }
    match (owner, name) {
        ("OnSurface", "impl Element")
            if package == UI && entry.0 == DIALOG && !entry.1.is_empty() =>
        {
            false
        }
        (_, "enable_window_composition") => {
            !matches!(site, (UI, DIALOG, "Frame::attach" | "Frame::remove"))
        }
        (_, "create_external_gpu_surface" | "create_gpui_surface") => {
            site != (UI, DIALOG, "Frame::attach")
        }
        (_, "with_composition_surface") => !matches!(
            site,
            (UI, DIALOG, "OnSurface::prepaint" | "OnSurface::paint")
        ),
        ("InputRegion", "impl Element")
            if package == UI && entry.0 == "scroll/input_region.rs" && !entry.1.is_empty() =>
        {
            false
        }
        ("ScreenshotAssets", "impl AssetSource")
            if package == CAPTURE && entry.0 == "toolbar_icons.rs" && !entry.1.is_empty() =>
        {
            false
        }
        (
            _,
            "impl Element"
            | "impl AssetSource"
            | "impl IconNamed"
            | "impl Plot"
            | "impl ImageCache"
            | "impl ImageCacheProvider",
        ) => true,
        (_, "canvas") => !matches!(
            site,
            (UI, "input.rs", "Input::render")
                | (
                    UI,
                    DRAWING,
                    "visible_icon"
                        | "placed_overlay"
                        | "wheel_input"
                        | "capture_drag"
                        | "relation_layer"
                        | "WheelSectors::overlay"
                )
        ),
        (_, "paint") => !matches!(
            site,
            (UI, "scroll/input_region.rs", "InputRegion::paint")
                | (UI, DIALOG, "OnSurface::paint")
                | (UI, DRAWING, "visible_icon" | "placed_overlay")
        ),
        (_, "paint_quad") => site != (UI, "input/frame.rs", "Frame::span"),
        (_, "paint_layer") => site != (UI, "input/frame.rs", "paint"),
        (_, "paint_path") | ("PathBuilder", "stroke" | "fill" | "new") => !matches!(
            site,
            (UI, DRAWING, "WheelSectors::overlay" | "relation_layer")
        ),
        (_, n) if n.starts_with("paint_") => true,
        // GPUI resolves these inside Kit, so there is no img/svg call at
        // the caller to inspect. Keep ordinary text and icon names usable.
        ("Avatar" | "AvatarImage" | "AttachmentMedia" | "ImageNode", "new" | "image" | "src")
        | ("TextView" | "TextViewState" | "PlotElement", "new")
        | ("ImageSource", "Custom")
        | (
            _,
            "image_source"
            | "with_image_source"
            | "image_cache"
            | "with_image_cache"
            | "set_icon_resolver"
            | "add_fonts"
            | "set_text_rendering_mode"
            | "with_font_family_overrides"
            | "with_asset_source"
            | "with_text_system_and_assets"
            | "html"
            | "markdown"
            | "markdown_block_renderer",
        ) => true,
        (_, "svg")
        | ("Svg", "new" | "data" | "path" | "external_path" | "with_transformation" | "default")
        | ("Icon", "transform" | "rotate") => true,
        ("Icon", "path") => !matches!(
            site,
            (UI, "icons.rs", "kit_icon") | (CAPTURE, "toolbar_icons.rs", "ToolbarIcon::icon")
        ),
        ("Icon", "data") => !matches!(
            site,
            (UI, "icons.rs", "kit_icon" | "IconView::render_content")
        ),
        (_, "img") | ("Img", "new") => !matches!(
            site,
            (
                UI,
                DRAWING,
                "app_icon"
                    | "clipboard_thumbnail"
                    | "clipboard_image"
                    | "capture_image"
                    | "quick_preview_frame"
                    | "ResourceIcon::render"
            ) | (UI, "icons.rs", "IconView::render_content")
        ),
        ("RenderImage", "new" | "from" | "from_bytes") => !matches!(
            site,
            (UI, DRAWING, "capture_texture" | "preview_texture")
                | (UI, "application_icon.rs", "load")
        ),
        ("Image", "from_bytes") if site == (UI, DRAWING, "ResourceIcon::render") => false,
        ("Image", "from_bytes" | "new" | "from_file" | "from_path") => !matches!(
            site,
            (UI, DRAWING, "clipboard_png") | (UI, "icons.rs", "IconView::render_content")
        ),
        _ => false,
    }
}

fn bitmap(site: Site<'_>, name: &str) -> bool {
    match site {
        (UI, "application_icon.rs", "render_icon") => matches!(name, "pixels_mut" | "dc"),
        (UI, "design/native.rs", "text_mask") => name == "dc",
        (UI, "design/native.rs", "HintFrames::capture" | "HintFrames::write_to") => {
            name == "pixels_mut"
        }
        (UI, "design/native.rs", "countdown_surface" | "paint_hint")
        | (HOST, "desktop/wheel/overlay/labels.rs", "draw_batches") => name == "pixels_mut",
        (UI, "material/corners.rs", "paint")
        | (HOST, "desktop/wheel/overlay/cache.rs", "Plate::prepare") => name == "pixels_mut",
        (UI, "material/corners.rs", "Corners::place") => name == "upload",
        (UI, "transient_hint.rs", "Placement::reveal") => name == "upload",
        (HOST, "desktop/wheel/overlay.rs", "Canvas::present")
        | (HOST, "desktop/wheel/overlay/prewarm.rs", "Canvas::prepare_pixels") => {
            matches!(name, "pixels_mut" | "upload")
        }
        (CAPTURE, "live/record/countdown.rs", "Countdown::show") => name == "upload",
        _ => false,
    }
}

fn native_api(name: &str) -> bool {
    name.starts_with("Gdip")
        || matches!(
            name,
            "GetProcAddress" | "LdrGetProcedureAddress" | "GetProcAddressForCaller"
        )
        || name.starts_with("D2D1Create")
        || name.starts_with("D3D") && name.contains("Create")
        || name.starts_with("DComposition")
        || name.starts_with("NtGdi")
        || name.starts_with("wgl")
        || name.starts_with("gl") && name.as_bytes().get(2).is_some_and(u8::is_ascii_uppercase)
        || name.starts_with("Draw") && name.as_bytes().get(4).is_some_and(u8::is_ascii_uppercase)
        || name.starts_with("CreateFont")
        || name.starts_with("CreatePen")
        || name.starts_with("Create") && name.ends_with("Brush")
        || matches!(
            name,
            "BeginPaint"
                | "EndPaint"
                | "BeginBufferedPaint"
                | "EndBufferedPaint"
                | "BufferedPaintSetAlpha"
                | "DWriteCreateFactory"
                | "CreateWindowExW"
                | "CreateWindowExA"
                | "RegisterClassW"
                | "RegisterClassA"
                | "RegisterClassExW"
                | "RegisterClassExA"
                | "SetClassLongW"
                | "SetClassLongA"
                | "SetClassLongPtrW"
                | "SetClassLongPtrA"
                | "SetWindowTheme"
                | "SetWindowThemeAttribute"
                | "SetSysColors"
                | "GetDC"
                | "GetDCEx"
                | "GetWindowDC"
                | "ReleaseDC"
                | "CreateCompatibleDC"
                | "DeleteDC"
                | "CreateDIBSection"
                | "CreateCompatibleBitmap"
                | "CreateBitmap"
                | "CreateBitmapIndirect"
                | "CreateDIBitmap"
                | "SelectObject"
                | "CreateDCA"
                | "CreateDCW"
                | "BitBlt"
                | "PatBlt"
                | "MaskBlt"
                | "PlgBlt"
                | "StretchBlt"
                | "SetDIBits"
                | "SetDIBitsToDevice"
                | "StretchDIBits"
                | "AlphaBlend"
                | "TransparentBlt"
                | "GradientFill"
                | "GdiAlphaBlend"
                | "GdiTransparentBlt"
                | "GdiGradientFill"
                | "UpdateLayeredWindow"
                | "UpdateLayeredWindowIndirect"
                | "SetLayeredWindowAttributes"
                | "SetPixel"
                | "SetPixelV"
                | "SetDCBrushColor"
                | "SetDCPenColor"
                | "SetTextColor"
                | "SetBkMode"
                | "SetBkColor"
                | "TextOutW"
                | "TextOutA"
                | "ExtTextOutW"
                | "ExtTextOutA"
                | "PolyTextOutW"
                | "PolyTextOutA"
                | "ExtCreatePen"
                | "FillRect"
                | "FrameRect"
                | "InvertRect"
                | "RoundRect"
                | "Rectangle"
                | "Ellipse"
                | "LineTo"
                | "MoveToEx"
                | "Arc"
                | "ArcTo"
                | "AngleArc"
                | "PolyDraw"
                | "PolyPolyline"
                | "FloodFill"
                | "ExtFloodFill"
                | "SetBitmapBits"
                | "PlayMetaFile"
                | "PlayEnhMetaFile"
                | "SetPixelFormat"
                | "SwapBuffers"
                | "Chord"
                | "Pie"
                | "PolyBezier"
                | "PolyBezierTo"
                | "PolylineTo"
                | "Polyline"
                | "Polygon"
                | "PolyPolygon"
                | "StrokePath"
                | "FillPath"
                | "StrokeAndFillPath"
                | "FillRgn"
                | "FrameRgn"
                | "PaintRgn"
                | "InvertRgn"
                | "SetWindowRgn"
                | "CreateRectRgn"
                | "CreateRoundRectRgn"
                | "CreateEllipticRgn"
                | "CreatePolygonRgn"
                | "SetWindowCompositionAttribute"
                | "DwmSetWindowAttribute"
                | "DwmExtendFrameIntoClientArea"
                | "DwmEnableBlurBehindWindow"
                | "SetBrush"
                | "SetStrokeBrush"
                | "SetColor"
                | "SetFillBrush"
                | "SetStrokeThickness"
                | "CreateDesktopWindowTarget"
                | "CreateContainerVisual"
                | "CreateSpriteVisual"
                | "CreateShapeVisual"
                | "CreateRoundedRectangleGeometry"
                | "CreateGeometricClipWithGeometry"
                | "CreateSpriteShapeWithGeometry"
                | "CreateSolidColorBrush"
                | "BeginDraw"
                | "EndDraw"
                | "FillRectangle"
                | "FillRoundedRectangle"
                | "FillEllipse"
                | "FillGeometry"
                | "ClearRenderTargetView"
                | "CreateSwapChain"
                | "CreateSwapChainForHwnd"
                | "CreateSwapChainForComposition"
        )
}

fn native(site: Site<'_>, name: &str) -> bool {
    if name == "DCompositionCreateDevice2" {
        return site == (UI, DIALOG, "Visual::new");
    }
    // A registered class can paint its own background without calling a
    // drawing API. Keep window creation with the existing platform adapters.
    if name == "RegisterClassW" {
        return matches!(
            site,
            (UI, "material.rs", "register_class")
                | (HOST, "desktop/wheel/overlay.rs", "create_window")
                | (CAPTURE, "live/frame.rs", "show")
        );
    }
    if name == "CreateWindowExW" {
        return matches!(
            site,
            (UI, "material.rs", "NativeWindow::new")
                | (UI, "material/corners.rs", "Pane::new")
                | (UI, "transient_hint.rs", "Placement::reveal")
                | (HISTORY, "native.rs", "service")
                | (CAPTURE, "live/frame.rs", "show")
                | (CAPTURE, "live/record/countdown.rs", "Countdown::new")
                | (CAPTURE, "live/record/toolbar/hints.rs", "create")
                | (HOST, "desktop/wheel.rs", "dpi_probe")
                | (HOST, "desktop/wheel/overlay.rs", "create_window")
                | (HOST, "desktop/context/tests.rs", "HiddenEdit::create")
                | (HOST, "desktop/wheel/target/tests.rs", "Window::new")
                | (
                    HOST,
                    "desktop/wheel/replay/tests.rs",
                    "directed_pair_completes_a_queued_down_during_shutdown_and_blocks_new_work"
                )
        );
    }
    match site {
        (UI, "material.rs", "is_arranged") | (UI, "material/accent.rs", "apply") => {
            name == "GetProcAddress"
        }
        (UI, "application_icon.rs", "render_icon") => name == "DrawIconEx",
        (UI, "layered_bitmap.rs", "LayeredBitmap::rectangular")
        | (CAPTURE, "native.rs", "Dib::new") => {
            matches!(
                name,
                "CreateCompatibleDC" | "CreateDIBSection" | "SelectObject" | "DeleteDC"
            )
        }
        (UI, "layered_bitmap.rs", "LayeredBitmap::drop") | (CAPTURE, "native.rs", "Dib::drop") => {
            matches!(name, "SelectObject" | "DeleteDC")
        }
        (UI, "layered_bitmap.rs", "LayeredBitmap::upload") => name == "UpdateLayeredWindow",
        (UI, "material.rs", "gaussian_scene") => {
            matches!(name, "DwmSetWindowAttribute" | "SetLayeredWindowAttributes")
        }
        (CAPTURE, "live/frame.rs", "show") => name == "SetLayeredWindowAttributes",
        (UI, "material/frame.rs", "WindowRegion::apply") => matches!(
            name,
            "CreateRoundRectRgn" | "CreateRectRgn" | "SetWindowRgn"
        ),
        (UI, "material/frame.rs", "symmetric_region") => name == "CreateRectRgn",
        (UI, "material/effect.rs", "loaded_brush") => {
            matches!(name, "CreateBrush" | "CreateHostBackdropBrush")
        }
        (UI, "material/scene.rs", "Scene::new") => matches!(
            name,
            "CreateColorBrush"
                | "CreateLinearGradientBrush"
                | "SetBrush"
                | "SetStrokeBrush"
                | "SetStrokeThickness"
                | "CreateContainerVisual"
                | "CreateSpriteVisual"
                | "CreateShapeVisual"
                | "CreateDesktopWindowTarget"
                | "CreateRoundedRectangleGeometry"
                | "CreateGeometricClipWithGeometry"
                | "CreateSpriteShapeWithGeometry"
        ),
        (UI, "material/scene.rs", "Scene::ready") => name == "SetBrush",
        (UI, "material/scene.rs", "Scene::set_dark") => name == "SetColor",
        (UI, "material.rs", "set_transitions_disabled")
        | (CAPTURE, "live.rs", "cloak")
        | (CAPTURE, "native.rs", "place_popup") => name == "DwmSetWindowAttribute",
        (UI, "design/native.rs", "text_mask") => matches!(
            name,
            "CreateFontW"
                | "SelectObject"
                | "SetBkMode"
                | "SetBkColor"
                | "SetTextColor"
                | "PatBlt"
                | "DrawTextW"
        ),
        (UI, "design/native.rs", "paint_capture_edge") => matches!(
            name,
            "BeginPaint" | "SetDCBrushColor" | "FillRect" | "EndPaint"
        ),
        (CAPTURE, "native.rs", "capture") => matches!(name, "GetDC" | "ReleaseDC" | "BitBlt"),
        // GDI+ writes captured content in an offscreen DIB. The annotation
        // engine never receives permission to draw on a window or desktop.
        (CAPTURE, "annotation.rs", "engine") => name == "GdiplusStartup",
        (CAPTURE, "annotation.rs", "Engine::drop") => name == "GdiplusShutdown",
        (CAPTURE, "annotation.rs", "brush") => {
            matches!(name, "GdipCreateSolidFill" | "GdipDeleteBrush")
        }
        (CAPTURE, "annotation.rs", "text") => matches!(
            name,
            "GdipCreateFontFamilyFromName"
                | "GdipDeleteFontFamily"
                | "GdipCreateFont"
                | "GdipDeleteFont"
                | "GdipCreateStringFormat"
                | "GdipDeleteStringFormat"
                | "GdipSetStringFormatAlign"
                | "GdipSetStringFormatLineAlign"
                | "GdipDrawString"
        ),
        (CAPTURE, "annotation.rs", "draw") => matches!(
            name,
            "GdipFillEllipse"
                | "GdipCreateBitmapFromScan0"
                | "GdipDisposeImage"
                | "GdipSetPixelOffsetMode"
                | "GdipDrawImageRectRectI"
                | "GdipCreatePen1"
                | "GdipDeletePen"
                | "GdipDrawRectangleI"
                | "GdipDrawEllipseI"
                | "GdipSetPenLineCap197819"
                | "GdipSetPenLineJoin"
                | "GdipDrawLines"
                | "GdipDrawLine"
                | "GdipFillPolygon"
        ),
        (CAPTURE, "annotation.rs", "render_at") => matches!(
            name,
            "GdipCreateFromHDC"
                | "GdipDeleteGraphics"
                | "GdipSetPageUnit"
                | "GdipSetSmoothingMode"
                | "GdipSetInterpolationMode"
                | "GdipSetTextRenderingHint"
                | "GdipTranslateWorldTransform"
        ),
        _ => false,
    }
}
