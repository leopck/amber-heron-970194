//! Buttons, switches and labels shared by the device windows, in the website's colours.
use gpui::{
    App, ClickEvent, Div, ElementId, FontWeight, Hsla, InteractiveElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

use crate::theme::{Theme, size, theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    /// The main action of a place.
    Primary,
    Plain,
    /// Stops or removes something.
    Danger,
}

pub type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// A clickable label. `on_click` is `None` for a disabled button.
pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>, kind: ButtonKind, on_click: Option<ClickHandler>, cx: &App) -> Stateful<Div> {
    let t = theme(cx);
    let (bg, fg, border) = match kind {
        ButtonKind::Primary => (t.accent, gpui::white(), t.accent),
        ButtonKind::Plain => (t.panel_2, t.text, t.border_2),
        ButtonKind::Danger => (t.err_soft, t.err, t.err),
    };
    let enabled = on_click.is_some();
    let hover = t.panel_3;
    div()
        .id(id)
        .flex_none()
        .px(px(12.))
        .py(px(5.))
        .rounded(px(7.))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(px(size::SMALL + 1.))
        .font_weight(FontWeight::MEDIUM)
        .child(label.into())
        .when(!enabled, |d| d.opacity(0.45))
        .when_some(on_click, move |d, on_click| {
            d.cursor_pointer().when(kind == ButtonKind::Plain, |d| d.hover(move |s| s.bg(hover))).on_click(on_click)
        })
}

/// An on/off switch with its label; `on_toggle` gets the new value.
pub fn switch(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    switch_look(id, label, on, cx).cursor_pointer().on_click(move |_, window, cx| on_toggle(!on, window, cx))
}

/// A switch that shows its setting but takes no clicks, dimmed like a disabled button.
pub fn inactive_switch(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool, cx: &App) -> Stateful<Div> {
    switch_look(id, label, on, cx).opacity(0.45)
}

fn switch_look(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool, cx: &App) -> Stateful<Div> {
    let t = theme(cx);
    let track = if on { t.accent } else { t.border_2 };
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(10.))
        .child(
            div()
                .flex_none()
                .w(px(34.))
                .h(px(20.))
                .rounded(px(10.))
                .bg(track)
                .p(px(2.))
                .flex()
                .when(on, |d| d.justify_end())
                .child(div().size(px(16.)).rounded(px(8.)).bg(gpui::white())),
        )
        .child(div().text_size(px(size::BODY - 0.5)).text_color(t.text).font_weight(FontWeight::MEDIUM).child(label.into()))
}

/// A small coloured dot, e.g. online state.
pub fn dot(color: Hsla) -> Div {
    div().flex_none().size(px(8.)).rounded(px(4.)).bg(color)
}

pub fn muted(text: impl Into<SharedString>, t: &Theme) -> Div {
    div().text_size(px(size::SMALL)).text_color(t.muted).child(text.into())
}

/// A rounded panel, as `.card` on the website.
pub fn card(t: &Theme) -> Div {
    div().flex().flex_col().gap(px(10.)).p(px(16.)).rounded(px(12.)).border_1().border_color(t.border).bg(t.bg_2)
}
