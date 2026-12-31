//! A single entrance and reading surface for in-window Kit dialogs.
//! Every dialog enters and leaves as a single composed layer.
mod editor;
mod exit;
use editor::Kind;
pub(super) use editor::{Editor, State, open_editor};
pub(super) use exit::{close, close_then, closing};
use gpui_kit::{
    App, Bounds, ClickEvent, Div, ElementId, Entity, Pixels, Point, SharedString, Window,
    component::{ActiveTheme, WindowExt, dialog::DialogEntrance, window_paddings},
    div,
    prelude::*,
    px,
};
use lesportal_ui::{ScrollContainer, design};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub(super) fn origin(event: &ClickEvent) -> Point<Pixels> {
    match event {
        ClickEvent::Keyboard(key) => key.bounds.center(),
        _ => event.position(),
    }
}

type Footer<T> = fn(&Entity<T>, &App) -> Div;
type Dismiss = Rc<dyn Fn(&mut App)>;
type Cancel<T> = fn(&Entity<T>, &mut Window, &mut App) -> bool;

pub(super) struct Modal<T: Render> {
    body: Entity<T>,
    width: Pixels,
    at: Option<Point<Pixels>>,
    title: Option<SharedString>,
    height: Option<fn(&Window) -> Pixels>,
    overview_motion: Option<fn(&T) -> &Cell<design::DialogZoom>>,
    footer: Option<Footer<T>>,
    dismiss: Option<Dismiss>,
    kind: Kind<T>,
    draft_state: fn(&T, &App) -> State,
    reminder: RefCell<Option<gpui_kit::Task<()>>>,
}

impl<T: Render> Modal<T> {
    pub(super) fn new(body: Entity<T>, width: Pixels, at: Option<Point<Pixels>>) -> Self {
        Self {
            body,
            width,
            at,
            title: None,
            height: None,
            overview_motion: None,
            footer: None,
            dismiss: None,
            kind: Kind::Details,
            draft_state: |_, _| State::Clean,
            reminder: RefCell::default(),
        }
    }

    pub(super) fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub(super) fn height(mut self, height: fn(&Window) -> Pixels) -> Self {
        self.height = Some(height);
        self
    }

    /// The overview can lay itself out proportionally without the compositor.
    pub(super) fn overview_motion(mut self, slot: fn(&T) -> &Cell<design::DialogZoom>) -> Self {
        self.overview_motion = Some(slot);
        self
    }

    /// A details dialog can contain a single editable section. Read its draft
    /// even when the user has switched to another tab.
    pub(super) fn draft_state(mut self, state: fn(&T, &App) -> State) -> Self {
        self.draft_state = state;
        self
    }

    pub(super) fn on_dismiss(mut self, dismiss: impl Fn(&mut App) + 'static) -> Self {
        self.dismiss = Some(Rc::new(dismiss));
        self
    }

    pub(super) fn open(self, window: &mut Window, cx: &mut App) {
        let measured = Rc::new(Cell::new(None::<Bounds<Pixels>>));
        let layout = Rc::new(design::DialogLayout::default());
        let projection = design::DialogComposition::begin(window, cx, self.at);
        let spec = Rc::new(self);
        let target = exit::Exit::new(spec.body.entity_id(), projection.as_ref(), window, cx);
        let mounted = target.mount(window, cx);
        let id = window.open_dialog(cx, move |dialog, window, cx| {
            let exit = mounted.read(cx).clone();
            // Keep controls at their final layout even if composition fails.
            // Only the overview can also lay out its contents proportionally.
            let reveal = if projection.is_none() && spec.overview_motion.is_some() {
                let id = ElementId::from(("modal-grow", spec.body.entity_id()));
                design::DialogReveal::sample(id, window, cx)
            } else {
                design::DialogReveal::COMPLETE
            };
            let progress = reveal.progress();
            let frame = measured
                .get()
                .filter(|_| progress > 0. && progress < 1.)
                .map(|inner| {
                    // GPUI snaps each border to device pixels before layout. At 150% DPI
                    // adding two logical pixels here would overshoot by one device pixel.
                    inner.dilate(window.pixel_snap(design::HAIRLINE.pixels()))
                });
            let zoom = if let Some(slot) = spec.overview_motion {
                let zoom = if progress == 0. {
                    design::DialogZoom::MEASURE
                } else if frame.is_some() {
                    reveal.zoom()
                } else {
                    design::DialogZoom::FULL
                };
                slot(spec.body.read(cx)).set(zoom);
                zoom
            } else {
                design::DialogZoom::FULL
            };
            let theme = cx.theme();
            let animating = projection.as_ref().is_some_and(|p| p.running());
            let cancel_exit = exit.clone();
            let cancel_spec = spec.clone();
            let dialog = dialog
                // Kit routes both Escape and backdrop presses to on_cancel.
                // A dirty editor needs the press to explain why it stays open.
                .overlay_closable(!matches!(spec.kind, Kind::Confirm(_)))
                .on_cancel(move |_, w, cx| {
                    cancel_spec.request_cancel(&cancel_exit, false, w, cx);
                    // Exit owns removal by ID, including the no-animation case.
                    false
                })
                .entrance(if projection.is_some() {
                    DialogEntrance::None
                } else {
                    DialogEntrance::Fade
                })
                .close_button(false)
                .on_ok(|_, _, _| false)
                .centered()
                .bg(design::dialog_background(cx))
                .text_color(theme.popover_foreground)
                .p_0()
                .gap_0()
                .min_h_0()
                .overflow_hidden();
            let dialog = if let Some(layer) = &projection {
                layer.shell(dialog, cx)
            } else {
                dialog
            };
            let dialog = if let Some(outer) = frame {
                let scale = zoom.factor();
                let width = outer.size.width * scale;
                let height = outer.size.height * scale;
                let offset = spec
                    .at
                    .map_or_else(Point::default, |at| (at - outer.center()) * (1. - scale));
                let pad = window_paddings(window);
                let room = window.viewport_size();
                let dx = ((room.width - pad.left - pad.right - width) * 0.5).max(px(0.));
                let dy = ((room.height - pad.top - pad.bottom - height) * 0.5).max(px(0.));
                dialog
                    .width(width)
                    .h(height)
                    .left(offset.x.clamp(-dx, dx))
                    .top(offset.y.clamp(-dy, dy))
            } else {
                dialog
                    .width(spec.width)
                    .when_some(spec.height, |d, height| d.h(height(window)))
            };

            let spec = spec.clone();
            let measured = measured.clone();
            let layout = layout.clone();
            let projection = projection.clone();
            let exit = exit.clone();
            dialog.content(move |content, _, cx| {
                // Only the resting layout is comparable. The overview's
                // fallback animation deliberately changes every inner size.
                let column = spec.column(zoom, &exit, cx).when(progress == 1., |column| {
                    layout.track(
                        column,
                        projection.as_deref(),
                        spec.title.is_some(),
                        spec.footer.is_some(),
                    )
                });
                let panel = match &projection {
                    Some(layer) => layer.panel(column, cx),
                    None => column.into_any_element(),
                };
                let mut clip = div()
                    .relative()
                    .w_full()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .when(spec.height.is_some() || frame.is_some(), |v| v.h_full())
                    .overflow_hidden()
                    .child(panel);
                if progress == 0. {
                    // The first Kit fade frame is transparent. Measure the complete
                    // content once, including wrapped buttons and enlarged text.
                    let measured = measured.clone();
                    clip = clip.on_children_prepainted(move |children, _, _| {
                        measured.set(children.first().copied());
                    });
                }
                if animating || progress < 1. {
                    clip = clip.child(div().absolute().inset_0().occlude());
                }
                content.min_h_0().child(exit.protect(clip))
            })
        });
        target.id.set(Some(id));
    }

    fn column(self: &Rc<Self>, zoom: design::DialogZoom, exit: &Rc<exit::Exit>, cx: &App) -> Div {
        let mut column = zoom
            .column()
            .w_full()
            .min_h_0()
            .when(self.height.is_some(), |v| v.h_full())
            .map(|root| design::window_font(root, cx));
        if let Some(title) = &self.title {
            column = column.child(self.heading(title.clone(), zoom, exit, cx));
        }
        if let Some(buttons) = self.footer {
            column
                .child(
                    ScrollContainer::vertical(
                        div()
                            .id("modal-fields")
                            .min_h_0()
                            // Keep the outer scrollbar in the dialog margin,
                            // separate from any independently scrolling list.
                            .mr(-lesportal_ui::design::CARD_PADDING)
                            .pr(lesportal_ui::design::CARD_PADDING)
                            .child(self.body.clone()),
                    )
                    .with_subtle_scrollbar(),
                )
                .child(
                    buttons(&self.body, cx)
                        .w_full()
                        .flex_shrink_0()
                        .mt(lesportal_ui::design::COMPACT_INSET),
                )
        } else {
            column.child(
                div()
                    .min_h_0()
                    .when(self.height.is_some(), |v| v.flex_1())
                    .child(self.body.clone()),
            )
        }
    }
}

pub(super) fn open_confirm<T: Render>(
    form: Entity<T>,
    title: impl Into<SharedString>,
    width: Pixels,
    at: Point<Pixels>,
    footer: Footer<T>,
    cancel: Cancel<T>,
    window: &mut Window,
    cx: &mut App,
) {
    let mut modal = Modal::new(form, width, Some(at)).title(title);
    modal.footer = Some(footer);
    modal.kind = Kind::Confirm(cancel);
    modal.open(window, cx);
}
