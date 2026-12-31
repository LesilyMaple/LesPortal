//! Each result is a single hit target, including its trailing space.
use super::*;

impl Palette {
    pub(super) fn result_rows(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let scale = self.text_scale;
        let highlight = self.highlight.sample(&self.scroll, scale, window, cx);
        let render = cx.processor(move |p, range: std::ops::Range<usize>, _, cx| {
            range
                .map(|i| p.result_item(i, highlight, cx))
                .collect::<Vec<_>>()
        });
        let list = uniform_list("palette-results", self.visible.len(), render).size_full();
        surface::list(ScrollContainer::uniform_list(list, &self.scroll).with_subtle_scrollbar())
    }

    fn result_item(
        &self,
        index: usize,
        highlight: motion::Highlight,
        cx: &mut Context<Self>,
    ) -> design::ListRow {
        // Bind to the exact immutable index shown on mouse-down. Only a click
        // needs owned target strings, even while a selection animation redraws.
        let row = self.visible[index];
        let candidate = &self.candidates[row];
        let selected = self
            .selected
            .as_ref()
            .is_some_and(|c| candidate.matches_choice(c));
        let candidates = self.candidates.clone();
        let down = candidates.clone();
        let up = candidates.clone();
        candidate
            .result_row(self, selected, highlight.lift(index, selected), cx)
            .aria_position_in_set(index + 1)
            .aria_size_of_set(self.visible.len())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |p, _, w, cx| {
                    if p.busy() || p.menu.is_some() {
                        return;
                    }
                    p.shortcut_recording = None;
                    p.highlight = SelectionMotion::default();
                    let choice = down[row].choice();
                    p.row_hint = index;
                    p.selected = Some(choice.clone());
                    p.pressed = Some(choice);
                    p.query.focus_handle(cx).focus(w, cx);
                    p.error = None;
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |p, _, w, cx| {
                    if let Some(pressed) = p.pressed.take()
                        && up[row].matches_choice(&pressed)
                        && !p.busy()
                        && p.menu.is_none()
                    {
                        p.submit(pressed, None, w, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |p, _, w, cx| {
                    p.open_result_menu(candidates[row].choice(), index, w, cx)
                }),
            )
    }

    fn open_result_menu(
        &mut self,
        choice: Choice,
        index: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy() || self.menu.is_some() {
            return;
        }
        self.shortcut_recording = None;
        self.pressed = None;
        self.highlight = SelectionMotion::default();
        self.row_hint = index;
        self.selected = Some(choice);
        self.open_menu(w, cx);
    }
}
