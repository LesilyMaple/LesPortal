//! Compositor-owned visuals for the auxiliary material HWND. Geometry is in DIPs.
use std::{
    cell::{Cell, OnceCell, RefCell},
    time::Instant,
};

use windows::{
    UI::{
        Color,
        Composition::{
            CompositionColorBrush, CompositionColorGradientStop, CompositionEffectFactory,
            CompositionPropertySet, CompositionRoundedRectangleGeometry, Compositor,
            ContainerVisual, Desktop::DesktopWindowTarget, ShapeVisual, SpriteVisual, Visual,
        },
    },
    Win32::{Foundation::HWND, System::WinRT::Composition::ICompositorDesktopInterop},
    core::{HSTRING, Interface, Result},
};
use windows_future::{AsyncStatus, IAsyncAction};
use windows_numerics::{Vector2, Vector3};

const HIGHLIGHT: f32 = 0.7;

fn xy(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

fn xyz(x: f32, y: f32, z: f32) -> Vector3 {
    Vector3 { X: x, Y: y, Z: z }
}

fn rgba(r: u8, g: u8, b: u8, opacity: f32) -> Color {
    Color {
        R: r,
        G: g,
        B: b,
        A: (opacity * 255.0).round() as u8,
    }
}

fn material_colors(dark: bool) -> (Color, Color) {
    if dark {
        (rgba(28, 28, 32, 0.42), rgba(10, 10, 12, 0.38))
    } else {
        (rgba(246, 246, 248, 0.42), rgba(255, 255, 255, 0.38))
    }
}

pub(crate) fn edge_tint(dark: bool) -> gpui_kit::Rgba {
    let (tint, luminosity) = material_colors(dark);
    let rgba = |c: Color| gpui_kit::Rgba {
        r: f32::from(c.R) / 255.0,
        g: f32::from(c.G) / 255.0,
        b: f32::from(c.B) / 255.0,
        a: f32::from(c.A) / 255.0,
    };
    super::over(rgba(tint), rgba(luminosity))
}

pub(super) struct Scene {
    target: DesktopWindowTarget,
    root: ContainerVisual,
    panel: ContainerVisual,
    backdrop: SpriteVisual,
    factory: CompositionEffectFactory,
    blur_properties: OnceCell<CompositionPropertySet>,
    pending: RefCell<Option<BlurCommit>>,
    confirmed_sigma: Cell<Option<u8>>,
    geometry: CompositionRoundedRectangleGeometry,
    edges: ShapeVisual,
    inner_edge: CompositionRoundedRectangleGeometry,
    outer_edge: CompositionRoundedRectangleGeometry,
    tint: CompositionColorBrush,
    luminosity: CompositionColorBrush,
    outline: CompositionColorBrush,
    highlights: Vec<CompositionColorGradientStop>,
    // Keep the owning compositor alive until the last visual in this scene is released.
    compositor: Compositor,
}

struct BlurCommit {
    // Cleared when newer scene geometry or colors still need their own commit.
    sigma_dip: Option<u8>,
    action: IAsyncAction,
    requested_at: Instant,
}

impl Scene {
    /// The caller owns a live material HWND on this thread and has enabled its host backdrop.
    pub(super) fn new(hwnd: HWND, dark: bool) -> Result<Self> {
        let compositor = Compositor::new()?;
        let root = compositor.CreateContainerVisual()?;
        let geometry = compositor.CreateRoundedRectangleGeometry()?;

        // The host HWND owns its system shadow. Every material pixel falls inside the
        // client rectangle, including the edge strokes below.
        let panel = compositor.CreateContainerVisual()?;
        panel.SetClip(&compositor.CreateGeometricClipWithGeometry(&geometry)?)?;
        root.Children()?.InsertAtTop(&panel)?;
        let luminosity = compositor.CreateColorBrush()?;
        let tint = compositor.CreateColorBrush()?;
        let factory = super::effect::backdrop_factory(&compositor)?;
        let backdrop = compositor.CreateSpriteVisual()?;
        backdrop.SetRelativeSizeAdjustment(xy(1.0, 1.0))?;
        panel.Children()?.InsertAtTop(&backdrop)?;
        for brush in [&luminosity, &tint] {
            let sprite = compositor.CreateSpriteVisual()?;
            sprite.SetRelativeSizeAdjustment(xy(1.0, 1.0))?;
            sprite.SetBrush(brush)?;
            panel.Children()?.InsertAtTop(&sprite)?;
        }

        let edges = compositor.CreateShapeVisual()?;
        let outer_edge = compositor.CreateRoundedRectangleGeometry()?;
        outer_edge.SetOffset(xy(0.5, 0.5))?;
        let outline = compositor.CreateColorBrush()?;
        let outer_stroke = compositor.CreateSpriteShapeWithGeometry(&outer_edge)?;
        outer_stroke.SetStrokeThickness(1.0)?;
        outer_stroke.SetStrokeBrush(&outline)?;
        edges.Shapes()?.Append(&outer_stroke)?;

        let inner_edge = compositor.CreateRoundedRectangleGeometry()?;
        inner_edge.SetOffset(xy(1.5, 1.5))?;
        let gradient = compositor.CreateLinearGradientBrush()?;
        gradient.SetStartPoint(xy(0.0, 0.0))?;
        gradient.SetEndPoint(xy(0.0, 1.0))?;
        let mut highlights = Vec::with_capacity(4);
        for position in [0.0, 0.3, 0.7, 1.0] {
            let stop = compositor.CreateColorGradientStop()?;
            stop.SetOffset(position)?;
            gradient.ColorStops()?.Append(&stop)?;
            highlights.push(stop);
        }
        let inner_stroke = compositor.CreateSpriteShapeWithGeometry(&inner_edge)?;
        inner_stroke.SetStrokeThickness(1.0)?;
        inner_stroke.SetStrokeBrush(&gradient)?;
        edges.Shapes()?.Append(&inner_stroke)?;
        root.Children()?.InsertAtTop(&edges)?;

        let interop: ICompositorDesktopInterop = compositor.cast()?;
        // SAFETY: the handle is the auxiliary HWND on this compositor thread.
        let target = unsafe { interop.CreateDesktopWindowTarget(hwnd, false)? };
        let scene = Self {
            target,
            root,
            panel,
            backdrop,
            factory,
            blur_properties: OnceCell::new(),
            pending: RefCell::new(None),
            confirmed_sigma: Cell::new(None),
            geometry,
            edges,
            inner_edge,
            outer_edge,
            tint,
            luminosity,
            outline,
            highlights,
            compositor,
        };
        scene.set_dark(dark)?;
        scene.target.SetRoot(&scene.root)?;
        Ok(scene)
    }

    /// Factory compilation can finish on a later dispatcher turn. Keep the content window
    /// opaque until its actual host-backdrop brush has been bound.
    pub(super) fn ready(&self) -> Result<bool> {
        if self.blur_properties.get().is_some() {
            return Ok(true);
        }
        let Some(brush) = super::effect::loaded_brush(&self.factory)? else {
            return Ok(false);
        };
        let properties = brush.Properties()?;
        self.backdrop.SetBrush(&brush)?;
        self.blur_properties.get_or_init(|| properties);
        Ok(true)
    }

    pub(super) fn confirmed_sigma(&self) -> Option<u8> {
        self.confirmed_sigma.get()
    }

    pub(super) fn require_new_commit(&self) {
        self.confirmed_sigma.set(None);
        if let Some(previous) = self.pending.borrow_mut().as_mut() {
            // Let this action finish before submitting the replacement. Its
            // completion can no longer certify the updated scene.
            previous.sigma_dip = None;
        }
    }

    pub(super) fn hide_edges(&self) -> Result<()> {
        self.edges.SetIsVisible(false)
    }

    /// Serialize commits so that each completion identifies the value applied to this brush.
    /// When input changes during a commit, submit only the latest requested value afterwards.
    pub(super) fn commit_sigma(&self, sigma_dip: u8) -> Result<bool> {
        let mut pending = self.pending.borrow_mut();
        if let Some(commit) = pending.as_ref() {
            match commit.action.Status()? {
                AsyncStatus::Started => {
                    if commit.requested_at.elapsed() > super::COMPOSITOR_TIMEOUT {
                        return Err(super::E_PENDING.into());
                    }
                    return Ok(false);
                }
                AsyncStatus::Completed => commit.action.GetResults()?,
                _ => {
                    commit.action.GetResults()?;
                    return Err(windows::Win32::Foundation::E_ABORT.into());
                }
            }
            self.confirmed_sigma.set(commit.sigma_dip);
            pending.take();
        }
        if self.confirmed_sigma.get() == Some(sigma_dip) {
            return Ok(true);
        }
        self.blur_properties
            .get()
            .ok_or(windows::Win32::Foundation::E_UNEXPECTED)?
            .InsertScalar(
                &HSTRING::from(super::effect::BLUR_AMOUNT),
                f32::from(sigma_dip),
            )?;
        *pending = Some(BlurCommit {
            sigma_dip: Some(sigma_dip),
            action: self.compositor.RequestCommitAsync()?,
            requested_at: Instant::now(),
        });
        Ok(false)
    }

    pub(super) fn set_dark(&self, dark: bool) -> Result<()> {
        let (tint, luminosity) = material_colors(dark);
        let (rim, stops) = if dark {
            (0.22, [1.0, 0.6, 0.45, 0.65])
        } else {
            (0.75, [1.0, 0.3, 0.1, 0.45])
        };
        self.tint.SetColor(tint)?;
        self.luminosity.SetColor(luminosity)?;
        self.outline
            .SetColor(rgba(0, 0, 0, if dark { 0.0 } else { 0.1 * HIGHLIGHT }))?;
        for (stop, strength) in self.highlights.iter().zip(stops) {
            stop.SetColor(rgba(255, 255, 255, rim * HIGHLIGHT * strength))?;
        }
        Ok(())
    }

    pub(super) fn resize(
        &self,
        width: f32,
        height: f32,
        scale: f32,
        corner_radius: f32,
    ) -> Result<()> {
        let size = xy(width, height);
        let radius = corner_radius.min(width.min(height) * 0.5);
        self.root.SetSize(size)?;
        self.root.SetScale(xyz(scale, scale, 1.0))?;
        self.geometry.SetSize(size)?;
        self.geometry.SetCornerRadius(xy(radius, radius))?;
        self.panel.SetSize(size)?;
        self.edges.SetSize(size)?;
        for (edge, inset) in [(&self.outer_edge, 0.5), (&self.inner_edge, 1.5)] {
            let r = (radius - inset).max(0.0);
            edge.SetCornerRadius(xy(r, r))?;
            edge.SetSize(xy(
                (width - 2.0 * inset).max(0.0),
                (height - 2.0 * inset).max(0.0),
            ))?;
        }
        Ok(())
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        let _ = self.target.SetRoot(None::<&Visual>);
        let _ = self.target.Close();
    }
}
