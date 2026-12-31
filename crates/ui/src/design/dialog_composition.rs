//! Transform Kit's deferred dialog in place. Its backdrop stays on the window base.
use super::{ColorToken, runtime};
use gpui_kit::{
    AnyElement, App, Bounds, CompositionSurfaceId, DevicePixels, Element, ElementId, Entity,
    GlobalElementId, InspectorElementId, LayoutId, Pixels, PlatformSurfaceAttachment, Point,
    Result, Subscription, Window, WindowCompositionSurface,
    base::motion::Easing,
    component::{ActiveTheme, WindowExt, dialog::Dialog, window_paddings},
    div,
    prelude::*,
};
use std::{
    any::Any,
    cell::{Cell, RefCell},
    panic::Location,
    rc::Rc,
    time::{Duration, Instant},
};
use windows::{
    Win32::Graphics::DirectComposition::{
        DCompositionCreateDevice2, IDCompositionDevice, IDCompositionEffectGroup,
        IDCompositionVisual,
    },
    core::{IUnknown, Interface},
};
use windows_numerics::Matrix3x2;

// Ant Design Modal uses zoom and a linear fade.
const ENTER: Duration = Duration::from_millis(300);
const LEAVE: Duration = Duration::from_millis(200);
const FADE: Duration = Duration::from_millis(200);
const ZOOM_IN: Easing = Easing::CubicBezier {
    x1: 0.08,
    y1: 0.82,
    x2: 0.17,
    y2: 1.,
};
const ZOOM_OUT: Easing = Easing::CubicBezier {
    x1: 0.78,
    y1: 0.14,
    x2: 0.15,
    y2: 0.86,
};

#[derive(Clone, Copy)]
struct Sample {
    panel: f32,
    mask: f32,
}

impl Sample {
    const HIDDEN: Self = Self {
        panel: 0.,
        mask: 0.,
    };
    const SHOWN: Self = Self {
        panel: 1.,
        mask: 1.,
    };

    fn at(elapsed: Duration, leaving: Option<Self>) -> (Self, bool) {
        let fraction =
            |duration: Duration| (elapsed.as_secs_f32() / duration.as_secs_f32()).min(1.);
        if let Some(from) = leaving {
            let panel = from.panel * (1. - runtime::progress(ZOOM_OUT.sample(fraction(LEAVE))));
            let mask = from.mask * (1. - fraction(FADE));
            (Self { panel, mask }, elapsed >= LEAVE.max(FADE))
        } else {
            let panel = runtime::progress(ZOOM_IN.sample(fraction(ENTER)));
            let mask = fraction(FADE);
            (Self { panel, mask }, elapsed >= ENTER.max(FADE))
        }
    }
}

struct Visual {
    device: IDCompositionDevice,
    root: IDCompositionVisual,
    opacity: IDCompositionEffectGroup,
    bounds: Cell<Bounds<DevicePixels>>,
    dirty: Cell<bool>,
}

impl Visual {
    fn new(bounds: Bounds<DevicePixels>) -> Result<Rc<Self>> {
        // The window thread owns this parent and effect. Fast owns the
        // existing overlay visual and swap chain placed under the parent.
        unsafe {
            let device: IDCompositionDevice = DCompositionCreateDevice2(None)?;
            let root = device.CreateVisual()?;
            let opacity = device.CreateEffectGroup()?;
            opacity.SetOpacity2(0.)?;
            root.SetEffect(&opacity)?;
            device.Commit()?;
            Ok(Rc::new(Self {
                device,
                root,
                opacity,
                bounds: Cell::new(bounds),
                dirty: Cell::new(false),
            }))
        }
    }

    fn apply(&self, pivot: Point<Pixels>, dpi: f32, progress: f32) -> Result<()> {
        let scale = 0.2 + 0.8 * progress;
        let offset = pivot * ((1. - scale) * dpi);
        let matrix = Matrix3x2 {
            M11: scale,
            M12: 0.,
            M21: 0.,
            M22: scale,
            M31: f32::from(offset.x),
            M32: f32::from(offset.y),
        };
        // DirectComposition copies the complete matrix in this call.
        unsafe {
            self.root.SetTransform2(&matrix)?;
            self.opacity.SetOpacity2(progress)?;
            self.device.Commit()?;
        }
        Ok(())
    }
}

impl PlatformSurfaceAttachment for Visual {
    fn platform_handle(&self) -> Result<Box<dyn Any>> {
        Ok(Box::new(self.root.cast::<IUnknown>()?))
    }
    fn bounds(&self) -> Bounds<DevicePixels> {
        self.bounds.get()
    }
    fn set_bounds(&self, bounds: Bounds<DevicePixels>) -> Result<()> {
        self.bounds.set(bounds);
        Ok(())
    }
    fn set_parent_origin(&self, origin: Point<DevicePixels>) -> Result<()> {
        let p = self.bounds.get().origin;
        // Fast reattaches all children on order changes. External parents
        // must detach their children on their own composition device.
        unsafe {
            self.root.SetOffsetX2((p.x - origin.x).0 as f32)?;
            self.root.SetOffsetY2((p.y - origin.y).0 as f32)?;
            self.root.RemoveAllVisuals()?;
            self.dirty.set(true);
        }
        Ok(())
    }
    fn set_visible(&self, show: bool) -> Result<()> {
        // Fast can restore visibility when it rolls back a failed removal.
        unsafe {
            self.opacity.SetOpacity2(if show { 1. } else { 0. })?;
            self.device.Commit()?;
        }
        Ok(())
    }
}

struct Frame {
    visual: Rc<Visual>,
    host: WindowCompositionSurface,
    base: CompositionSurfaceId,
    ready: Cell<bool>,
    finished: Cell<bool>,
    failed: Cell<bool>,
}

impl Frame {
    fn bounds(window: &Window) -> Bounds<DevicePixels> {
        Bounds::new(
            Point::default(),
            window
                .viewport_size()
                .to_device_pixels(window.scale_factor()),
        )
    }

    fn attach(window: &mut Window) -> Result<Option<Rc<Self>>> {
        let c = window.enable_window_composition()?;
        let base = c.base_surface();
        let overlay = c.overlay_surface();
        // Don't borrow an overlay already shared with another compositor.
        if c.children(None)? != [base, overlay]
            || !c.children(Some(base))?.is_empty()
            || !c.children(Some(overlay))?.is_empty()
        {
            return Ok(None);
        }

        let visual = Visual::new(Self::bounds(window))?;
        let host = c.create_external_gpu_surface(visual.clone())?;
        // Kit's popup, its hitboxes and deferred menus all stay on the
        // default overlay. Only its parent gets a transform. Moving content
        // between swap chains at 100% is not atomic on the D3D11 renderer.
        let frame = Rc::new(Self {
            visual,
            host,
            base,
            ready: Cell::new(false),
            finished: Cell::new(false),
            failed: Cell::new(false),
        });
        if let Err(error) = c.reparent(overlay, Some(frame.host.id())) {
            // Reparent rolled back. An unused native host must not block
            // the window's hitboxes if removal needs a retry.
            let _ = frame
                .host
                .platform_surface()
                .and_then(|s| s.set_bounds(Bounds::default()));
            frame.finish(window);
            return Err(error);
        }
        Ok(Some(frame))
    }

    fn resize(self: &Rc<Self>, window: &mut Window) {
        let bounds = Self::bounds(window);
        if !self.finished.get()
            && bounds != self.visual.bounds()
            && self
                .host
                .platform_surface()
                .and_then(|s| s.set_bounds(bounds))
                .is_err()
        {
            runtime::report_dialog_fallback();
            self.clone().finish(window);
        }
    }

    fn bind(self: &Rc<Self>, window: &mut Window, cx: &mut App) -> Entity<Subscription> {
        // The parent's bounds also clip Fast's input regions. Update them
        // from the window observer, never as a native placement in prepaint.
        // A resize may already have happened before the first tick.
        self.resize(window);
        let frame = self.clone();
        let lease = cx.new(|cx| cx.observe_window_bounds(window, move |_, w, _| frame.resize(w)));
        // Kit may unmount a dialog without going through request_close.
        let frame = self.clone();
        window
            .observe_release(&lease, cx, move |_, w, _| frame.finish(w))
            .detach();
        lease
    }

    fn finish(self: Rc<Self>, window: &mut Window) {
        if !self.finished.replace(true) {
            self.remove(window, 1);
        }
    }

    fn remove(self: Rc<Self>, window: &mut Window, retries: u8) {
        // Removing only our parent promotes its child to its original root
        // slot. Never remove Fast's overlay or reparent a visible old frame.
        let result = window
            .enable_window_composition()
            .and_then(|c| c.remove_surface(self.host.id()));
        if result.is_err() {
            runtime::report_dialog_fallback();
            if retries > 0 {
                window.on_next_frame(move |w, _| self.remove(w, retries - 1));
            } else {
                // Restore the default overlay before clearing the native
                // parent's input bounds, which would also clip its children.
                let _ = self.visual.apply(Point::default(), 1., 1.);
                if let Ok(c) = window.enable_window_composition() {
                    let overlay = c.overlay_surface();
                    if c.parent(overlay).ok() == Some(None)
                        || (c.parent(overlay).ok() == Some(Some(self.host.id()))
                            && c.reparent(overlay, None).is_ok())
                    {
                        let _ = self
                            .host
                            .platform_surface()
                            .and_then(|s| s.set_bounds(Bounds::default()));
                        let _ = c.remove_surface(self.host.id());
                    }
                }
            }
        }
        window.refresh();
    }
}

#[derive(Clone, Copy)]
struct Motion {
    attached: Instant,
    viewport: Bounds<DevicePixels>,
    scale_factor: f32,
    started: Option<Instant>,
    leaving: Option<Sample>,
}

impl Motion {
    fn new(window: &Window, leaving: Option<Sample>) -> Self {
        Self {
            attached: Instant::now(),
            viewport: Frame::bounds(window),
            scale_factor: window.scale_factor(),
            started: None,
            leaving,
        }
    }
}

type CloseDialog = Box<dyn FnOnce(&mut Window, &mut App)>;

/// Only the Kit dialog owns this controller. A scheduled frame must not keep
/// a dismissed dialog (or a view captured by its callback) alive.
pub struct DialogComposition {
    origin: Option<Point<Pixels>>,
    frame: Rc<Frame>,
    lease: RefCell<Option<Entity<Subscription>>>,
    motion: Cell<Option<Motion>>,
    current: Cell<Sample>,
    handed_off: Cell<bool>,
    close: RefCell<Option<CloseDialog>>,
}

impl DialogComposition {
    fn enabled(cx: &App) -> bool {
        !cx.reduce_motion() && !cx.theme().motion_tokens().duration_normal.is_zero()
    }

    pub fn begin(window: &mut Window, cx: &App, origin: Option<Point<Pixels>>) -> Option<Rc<Self>> {
        if !Self::enabled(cx) {
            return None;
        }
        let frame = Frame::attach(window)
            .inspect_err(|_| runtime::report_dialog_fallback())
            .ok()??;
        let dialog = Rc::new(Self {
            origin,
            frame,
            lease: RefCell::new(None),
            motion: Cell::new(Some(Motion::new(window, None))),
            current: Cell::new(Sample::HIDDEN),
            handed_off: Cell::new(false),
            close: RefCell::new(None),
        });
        dialog.schedule(window);
        Some(dialog)
    }

    /// Return true to let Kit close immediately, false while we own the exit.
    pub fn request_close(
        self: &Rc<Self>,
        window: &mut Window,
        cx: &App,
        done: impl FnOnce(&mut Window, &mut App) + 'static,
    ) -> bool {
        if self.close.borrow().is_some() {
            return false;
        }
        let from = self.current.get();
        if !Self::enabled(cx) || self.frame.finished.get() || from.panel == 0. {
            self.motion.set(None);
            self.frame.clone().finish(window);
            return true;
        }
        self.close.replace(Some(Box::new(done)));
        // Reverse an entrance from its actual sample, using its pending tick.
        if self
            .motion
            .replace(Some(Motion::new(window, Some(from))))
            .is_none()
        {
            self.schedule(window);
        }
        window.refresh();
        false
    }

    fn schedule(self: &Rc<Self>, window: &Window) {
        let owner = Rc::downgrade(self);
        let frame = self.frame.clone();
        window.on_next_frame(move |window, cx| {
            let Some(dialog) = owner.upgrade() else {
                frame.finish(window);
                return;
            };
            let Some(mut motion) = dialog.motion.get() else {
                return;
            };
            if dialog.lease.borrow().is_none() {
                dialog.lease.replace(Some(frame.bind(window, cx)));
            }
            let failed =
                frame.failed.get() || (!frame.ready.get() && motion.attached.elapsed() > ENTER);
            if failed || frame.finished.get() || !window.has_active_dialog(cx) {
                if failed {
                    runtime::report_dialog_fallback();
                }
                dialog.finish(window, cx, false);
                return;
            }
            let interrupted = !Self::enabled(cx)
                || window.scale_factor() != motion.scale_factor
                || Frame::bounds(window) != motion.viewport;
            if !interrupted && !frame.ready.get() {
                dialog.schedule(window);
                return;
            }
            let (sample, complete) = if interrupted {
                (
                    if motion.leaving.is_some() {
                        Sample::HIDDEN
                    } else {
                        Sample::SHOWN
                    },
                    true,
                )
            } else {
                let start = motion.started.get_or_insert_with(Instant::now);
                Sample::at(start.elapsed(), motion.leaving)
            };
            let pivot = dialog.origin.unwrap_or_else(|| {
                let size = window.viewport_size();
                gpui_kit::point(size.width * 0.5, size.height * 0.5)
            });
            if frame
                .visual
                .apply(pivot, motion.scale_factor, sample.panel)
                .is_err()
            {
                runtime::report_dialog_fallback();
                dialog.finish(window, cx, false);
                return;
            }
            let previous = dialog.current.replace(sample);
            if complete {
                dialog.finish(window, cx, motion.leaving.is_none());
                return;
            }
            // The panel is transformed by DComp. Only the dim on the base
            // surface needs new GPUI pixels while its opacity is changing.
            if previous.mask != sample.mask {
                window.refresh();
            }
            dialog.motion.set(Some(motion));
            dialog.schedule(window);
        });
    }

    fn finish(&self, window: &mut Window, cx: &mut App, shown: bool) {
        self.motion.set(None);
        self.handed_off.set(shown);
        if !shown {
            self.frame.clone().finish(window);
        }
        if let Some(done) = self.close.take() {
            done(window, cx);
        }
        window.refresh();
    }

    pub fn running(&self) -> bool {
        self.motion.get().is_some()
    }

    pub(super) fn handed_off(&self) -> bool {
        self.handed_off.get()
    }

    /// Keep the same Kit surface, border and children at all scales.
    pub fn shell(&self, dialog: Dialog, _cx: &App) -> Dialog {
        dialog.shadow_none().overlay(!self.running())
    }

    pub fn panel(&self, content: impl IntoElement, _cx: &App) -> AnyElement {
        OnSurface {
            frame: self.frame.clone(),
            target: Target::Panel(self.motion.get().map(|_| self.current.get().mask)),
            child: content.into_any_element(),
        }
        .into_any_element()
    }
}

enum Target {
    Panel(Option<f32>),
    Backdrop,
}

struct OnSurface {
    frame: Rc<Frame>,
    target: Target,
    child: AnyElement,
}

impl Element for OnSurface {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Target::Panel(Some(alpha)) = self.target {
            // Kit normally paints the dim on the base, outside the deferred
            // popup's clip. Use the very same surface, color and insets.
            let pad = window_paddings(window);
            let view = window.viewport_size();
            let size = gpui_kit::size(
                view.width - pad.left - pad.right,
                view.height - pad.top - pad.bottom,
            );
            let mut element = OnSurface {
                frame: self.frame.clone(),
                target: Target::Backdrop,
                child: div()
                    .size_full()
                    .bg(ColorToken::dialog_overlay(cx, alpha))
                    .into_any_element(),
            }
            .into_any_element();
            element.layout_as_root(size.map(gpui_kit::AvailableSpace::Definite), window, cx);
            window.defer_draw(element, gpui_kit::point(pad.left, pad.top), 0, None);
        }
        if matches!(self.target, Target::Backdrop) {
            if window
                .with_composition_surface(self.frame.base, |w| self.child.prepaint(w, cx))
                .is_err()
            {
                self.frame.failed.set(true);
            }
        } else {
            self.child.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if matches!(self.target, Target::Backdrop) {
            if !self.frame.failed.get()
                && window
                    .with_composition_surface(self.frame.base, |w| self.child.paint(w, cx))
                    .is_err()
            {
                self.frame.failed.set(true);
            }
            return;
        }
        self.child.paint(window, cx);
        // A new geometry/order can reattach the overlay to our external
        // visual. Commit that device too, including after an idle resize.
        if self.frame.visual.dirty.replace(false)
            && unsafe { self.frame.visual.device.Commit() }.is_err()
            && !self.frame.failed.replace(true)
        {
            // A resting dialog has no scheduled tick to recover a lost
            // device. Retire outside paint also in that case.
            runtime::report_dialog_fallback();
            let frame = self.frame.clone();
            window.on_next_frame(move |w, _| frame.finish(w));
        }
        self.frame.ready.set(true);
    }
}
