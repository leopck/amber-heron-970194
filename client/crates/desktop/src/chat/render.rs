//! How each kind of row looks, after `.md`, `.user-bubble`, `.tool` and friends in web/src/styles.css.

use std::ops::Range;

use gpui::{
    AnyElement, Context, FontWeight, ImageSource, InteractiveElement, IntoElement, MouseButton, ObjectFit,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, StyledImage, StyledText, Window, div, img,
    prelude::FluentBuilder, px, relative,
};

use super::{
    row::{Nesting, RichText, Row, RowBody, TextKind, ToolStep, TurnState},
    style::text_runs,
    selection::{HitMap, SelectableText},
    view::{ChatEvent, ChatView},
};
use crate::{
    images::ImageState,
    theme::{Theme, size, theme},
};

/// Width of the text column, as `.thread.narrow`.
pub const COLUMN_WIDTH: f32 = 880.0;
const SIDE_PADDING: f32 = 28.0;
/// Pictures get a box of this height whether loaded or not, so rows never change height when a picture arrives.
pub const IMAGE_HEIGHT: f32 = 270.0;
pub const IMAGE_WIDTH: f32 = 480.0;
const LIST_INDENT: f32 = 22.0;
const TOOL_OUTPUT_LINES: usize = 3;

pub struct RowContext<'a> {
    pub ix: usize,
    pub row: &'a Row,
    pub continues_code: bool,
    pub selected: Option<Range<usize>>,
    pub whole_selected: bool,
    pub hits: &'a HitMap,
    pub images: &'a gpui::Entity<crate::images::ImageStore>,
}

/// Whether `next` is the following piece of the same code block as `row`.
pub fn continues_code(row: &Row, next: &Row) -> bool {
    matches!(row.body, RowBody::Code { .. }) && matches!(next.body, RowBody::Code { first: false, .. })
}

pub fn row(rc: RowContext, window: &mut Window, cx: &mut Context<ChatView>) -> AnyElement {
    let t = theme(cx).clone();
    let body = match &rc.row.body {
        RowBody::Prompt { text, attachments, state } => prompt(&rc, text, attachments, *state, &t),
        RowBody::ResponseHead { label, model, provider, state } => response_head(label, model, t.provider(provider), *state, &t),
        RowBody::Text { text, kind, nesting } => text_block(&rc, text, *kind, nesting, &t),
        RowBody::Code { lang, text, first, nesting } => code(&rc, lang, text, *first, nesting, &t, cx),
        RowBody::Table { header, rows, .. } => table(header.as_deref(), rows, rc.whole_selected, &t),
        RowBody::Image { url, alt } => image(rc.images, url, alt, &t, window, cx),
        RowBody::Rule => div().my(px(6.)).h(px(1.)).bg(t.border).into_any_element(),
        RowBody::Tools { group, steps, open } => tools(&rc, group, steps, *open, &t, cx),
        RowBody::Thinking { part_id, text, open } => thinking(&rc, part_id, text, *open, &t, cx),
        RowBody::Question { response_id, question, options, live } => {
            question_card(&rc, response_id, question, options, *live, &t, cx)
        }
        RowBody::Error(text) => div()
            .rounded(px(8.))
            .bg(t.err_soft)
            .px(px(12.))
            .py(px(10.))
            .text_size(px(13.))
            .font_family(t.mono.clone())
            .child(selectable(&rc, text, &t))
            .into_any_element(),
        RowBody::Note(note) => div().text_size(px(size::SMALL)).text_color(t.muted).child(note.clone()).into_any_element(),
        RowBody::Working => div()
            .flex()
            .gap(px(6.))
            .items_center()
            .text_size(px(size::META))
            .text_color(t.muted)
            .child(div().size(px(8.)).rounded_full().bg(t.accent))
            .child("Working…")
            .into_any_element(),
    };
    div()
        .w_full()
        .flex()
        .justify_center()
        .px(px(SIDE_PADDING))
        .child(div().w_full().max_w(px(COLUMN_WIDTH)).pb(px(rc.row.gap_after)).child(body))
        .into_any_element()
}

/// A turn that is not loaded yet: an empty block of its estimated height with faint lines where text will be.
pub fn placeholder(height: f32, cx: &mut Context<ChatView>) -> AnyElement {
    let t = theme(cx);
    let bar = |width: f32| div().h(px(10.)).w(relative(width)).rounded(px(4.)).bg(t.panel_2);
    div()
        .w_full()
        .flex()
        .justify_center()
        .px(px(SIDE_PADDING))
        .h(px(height))
        .overflow_hidden()
        .child(
            div()
                .w_full()
                .max_w(px(COLUMN_WIDTH))
                .flex()
                .flex_col()
                .gap(px(12.))
                .pt(px(12.))
                .child(bar(0.4))
                .child(bar(0.9))
                .child(bar(0.75)),
        )
        .into_any_element()
}

fn selectable(rc: &RowContext, text: &RichText, t: &Theme) -> SelectableText {
    SelectableText::new(rc.ix, text.text.clone(), text_runs(&text.runs, t), rc.hits, rc.selected.clone(), t.selection)
}

fn state_label(state: TurnState) -> Option<&'static str> {
    match state {
        TurnState::Queued => Some("Queued"),
        TurnState::Running => Some("Running"),
        TurnState::Done => None,
        TurnState::Failed => Some("Failed"),
        TurnState::Cancelled => Some("Stopped"),
        TurnState::Interrupted => Some("Interrupted"),
    }
}

fn prompt(rc: &RowContext, text: &RichText, attachments: &[SharedString], state: TurnState, t: &Theme) -> AnyElement {
    let bubble = div()
        .max_w(relative(0.85))
        .bg(t.panel_3)
        .border_1()
        .border_color(t.border)
        .px(px(15.))
        .py(px(11.))
        .rounded_tl(px(16.))
        .rounded_tr(px(16.))
        .rounded_bl(px(16.))
        .rounded_br(px(4.))
        .text_size(px(size::BODY))
        .line_height(relative(1.55))
        .when(state == TurnState::Queued, |d| d.opacity(0.6))
        .cursor_text()
        .child(selectable(rc, text, t));
    div()
        .flex()
        .flex_col()
        .items_end()
        .gap(px(6.))
        .child(bubble)
        .when(!attachments.is_empty(), |d| {
            d.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(attachments.iter().map(|a| chip(a.clone(), t))),
            )
        })
        .into_any_element()
}

fn chip(label: SharedString, t: &Theme) -> impl IntoElement {
    div()
        .px(px(8.))
        .py(px(3.))
        .rounded(px(6.))
        .border_1()
        .border_color(t.border)
        .bg(t.panel_2)
        .text_size(px(size::SMALL))
        .text_color(t.text_2)
        .child(label)
}

fn response_head(label: &SharedString, model: &SharedString, color: gpui::Hsla, state: TurnState, t: &Theme) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(9.))
        .child(div().size(px(10.)).rounded_full().bg(color))
        .child(div().text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).text_color(t.text).child(label.clone()))
        .child(div().text_size(px(size::META)).font_family(t.mono.clone()).text_color(t.muted).child(model.clone()))
        .when_some(state_label(state), |d, s| {
            let color = if state == TurnState::Failed { t.err } else { t.muted };
            d.child(div().text_size(px(size::META)).text_color(color).child(s))
        })
        .into_any_element()
}

fn text_block(rc: &RowContext, text: &RichText, kind: TextKind, nesting: &Nesting, t: &Theme) -> AnyElement {
    let (font_size, line) = match kind {
        TextKind::Paragraph => (size::BODY, size::BODY_LINE),
        TextKind::Heading(1) => (size::H1, 1.3),
        TextKind::Heading(2) => (size::H2, 1.3),
        TextKind::Heading(3) => (size::H3, 1.3),
        TextKind::Heading(_) => (size::BODY, 1.3),
    };
    let text = div()
        .flex_1()
        .min_w_0()
        .text_size(px(font_size))
        .line_height(relative(line))
        .cursor_text()
        .when(matches!(kind, TextKind::Heading(_)), |d| d.pt(px(8.)))
        .child(selectable(rc, text, t));
    nested(nesting, text.into_any_element(), font_size, t)
}

/// Indents a row for its list depth, puts its list marker in front, and draws quote bars.
fn nested(nesting: &Nesting, content: AnyElement, font_size: f32, t: &Theme) -> AnyElement {
    let depth = nesting.list_depth as f32;
    let mut el = div().flex().w_full().pl(px((depth - 1.).max(0.) * LIST_INDENT));
    if nesting.list_depth > 0 {
        let marker = nesting.marker.clone().unwrap_or_default();
        el = el.child(
            div()
                .w(px(LIST_INDENT))
                .flex_none()
                .text_size(px(font_size))
                .line_height(relative(size::BODY_LINE))
                .text_color(t.muted)
                .child(marker),
        );
    }
    el = el.child(content);
    for _ in 0..nesting.quote_depth {
        el = div().flex().w_full().border_l(px(3.)).border_color(t.border_2).pl(px(14.)).child(el);
    }
    el.into_any_element()
}

fn code(
    rc: &RowContext,
    lang: &SharedString,
    text: &RichText,
    first: bool,
    nesting: &Nesting,
    t: &Theme,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let copy_text = text.text.clone();
    let head = div()
        .flex()
        .justify_between()
        .items_center()
        .px(px(12.))
        .py(px(5.))
        .bg(t.panel_2)
        .border_b_1()
        .border_color(t.border)
        .text_size(px(11.))
        .font_family(t.mono.clone())
        .text_color(t.muted)
        .child(if lang.is_empty() { SharedString::from("code") } else { lang.clone() })
        .child(
            div()
                .id(("copy-code", rc.ix))
                .px(px(6.))
                .rounded(px(5.))
                .cursor_pointer()
                .hover(|s| s.text_color(t.text).bg(t.panel_3))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_text.to_string()));
                }))
                .child("Copy"),
        );
    let radius = px(10.);
    let block = div()
        .w_full()
        .bg(t.bg_2)
        .border_l_1()
        .border_r_1()
        .border_color(t.border)
        .when(first, |d| d.border_t_1().rounded_tl(radius).rounded_tr(radius).child(head))
        .when(!rc.continues_code, |d| d.border_b_1().rounded_bl(radius).rounded_br(radius).mb(px(2.)))
        .child(
            div()
                .px(px(14.))
                .when(first, |d| d.pt(px(12.)))
                .when(!rc.continues_code, |d| d.pb(px(12.)))
                .text_size(px(size::CODE))
                .line_height(relative(size::CODE_LINE))
                .font_family(t.mono.clone())
                .cursor_text()
                .child(selectable(rc, text, t)),
        );
    nested(nesting, block.into_any_element(), size::CODE, t)
}

fn cell(text: &RichText, t: &Theme) -> StyledText {
    StyledText::new(text.text.clone()).with_runs(text_runs(&text.runs, t))
}

fn table(header: Option<&[RichText]>, rows: &[Vec<RichText>], selected: bool, t: &Theme) -> AnyElement {
    let line = |cells: &[RichText], head: bool| {
        div()
            .flex()
            .w_full()
            .when(head, |d| d.bg(t.panel_2))
            .children(cells.iter().map(|c| {
                div().flex_1().min_w_0().px(px(10.)).py(px(6.)).border_1().border_color(t.border).child(cell(c, t))
            }))
    };
    div()
        .w_full()
        .text_size(px(size::TABLE))
        .line_height(relative(1.5))
        .when(selected, |d| d.bg(t.selection))
        .when_some(header, |d, h| d.child(line(h, true)))
        .children(rows.iter().map(|r| line(r, false)))
        .into_any_element()
}

fn image(images: &gpui::Entity<crate::images::ImageStore>, url: &SharedString, alt: &SharedString, t: &Theme, window: &mut Window, cx: &mut Context<ChatView>) -> AnyElement {
    let max_px = (IMAGE_WIDTH * window.scale_factor()).round() as u32;
    let state = images.update(cx, |store, cx| store.fetch(url, max_px, cx));
    let frame = div()
        .w(px(IMAGE_WIDTH))
        .h(px(IMAGE_HEIGHT))
        .rounded(px(8.))
        .overflow_hidden()
        .bg(t.panel_2)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(size::SMALL))
        .text_color(t.muted);
    match state {
        ImageState::Ready(image) => frame
            .child(img(ImageSource::Render(image)).w(px(IMAGE_WIDTH)).h(px(IMAGE_HEIGHT)).object_fit(ObjectFit::Contain))
            .into_any_element(),
        ImageState::Loading => frame.child(alt.clone()).into_any_element(),
        ImageState::Failed(reason) => frame.child(format!("{alt}: {reason}")).into_any_element(),
    }
}

fn toggle_fold(rc: &RowContext, group: &SharedString, cx: &mut Context<ChatView>) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static {
    let turn = rc.row.turn_id.clone();
    let group = group.clone();
    cx.listener(move |this, _, _, cx| this.emit_event(ChatEvent::ToggleFold { turn: turn.clone(), group: group.clone() }, cx))
}

fn tools(rc: &RowContext, group: &SharedString, steps: &[ToolStep], open: bool, t: &Theme, cx: &mut Context<ChatView>) -> AnyElement {
    let failed = steps.iter().filter(|s| s.state == TurnState::Failed).count();
    let summary = match failed {
        0 => format!("{} Used {} tools", if open { "▾" } else { "▸" }, steps.len()),
        n => format!("{} Used {} tools · {n} failed", if open { "▾" } else { "▸" }, steps.len()),
    };
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .id(("tools", rc.ix))
                .text_size(px(size::SMALL))
                .text_color(t.muted)
                .cursor_pointer()
                .hover(|s| s.text_color(t.text))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(toggle_fold(rc, group, cx))
                .child(summary),
        )
        .when(open, |d| d.children(steps.iter().map(|s| tool_step(s, t))))
        .into_any_element()
}

fn tool_step(step: &ToolStep, t: &Theme) -> impl IntoElement {
    let (mark, color) = match step.state {
        TurnState::Running | TurnState::Queued => ("…", t.accent),
        TurnState::Failed => ("✕", t.err),
        _ => ("✓", t.ok),
    };
    let preview: String = step.output.lines().take(TOOL_OUTPUT_LINES).collect::<Vec<_>>().join("\n");
    div()
        .border_1()
        .border_color(t.border)
        .bg(t.panel_2)
        .rounded(px(8.))
        .overflow_hidden()
        .text_size(px(12.5))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .py(px(6.))
                .child(div().text_color(color).child(mark))
                .child(div().font_weight(FontWeight::SEMIBOLD).text_color(t.text).child(step.name.clone()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(t.mono.clone())
                        .text_size(px(size::META))
                        .text_color(t.muted)
                        .child(step.input.clone()),
                ),
        )
        .when(!preview.is_empty(), |d| {
            d.child(
                div()
                    .border_t_1()
                    .border_color(t.border)
                    .bg(t.bg_2)
                    .px(px(10.))
                    .py(px(6.))
                    .font_family(t.mono.clone())
                    .text_size(px(size::META))
                    .text_color(t.text_2)
                    .child(preview),
            )
        })
}

fn thinking(rc: &RowContext, part_id: &SharedString, text: &RichText, open: bool, t: &Theme, cx: &mut Context<ChatView>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .id(("thinking", rc.ix))
                .text_size(px(size::SMALL))
                .text_color(t.muted)
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(toggle_fold(rc, part_id, cx))
                .child(if open { "▾ Thinking" } else { "▸ Thinking" }),
        )
        .when(open, |d| {
            d.child(
                div()
                    .pl(px(12.))
                    .border_l(px(2.))
                    .border_color(t.border)
                    .text_size(px(13.))
                    .line_height(relative(1.55))
                    .child(selectable(rc, text, t)),
            )
        })
        .into_any_element()
}

fn question_card(
    rc: &RowContext,
    response: &SharedString,
    question: &SharedString,
    options: &[SharedString],
    live: bool,
    t: &Theme,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let buttons = options.iter().enumerate().map(|(i, option)| {
        let event = ChatEvent::Answer { turn: rc.row.turn_id.clone(), response: response.clone(), text: option.clone() };
        div()
            .id(("question-option", rc.ix * 64 + i))
            .px(px(12.))
            .py(px(6.))
            .rounded(px(8.))
            .border_1()
            .border_color(t.border_2)
            .text_size(px(13.))
            .when(live, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(t.panel_3))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| this.emit_event(event.clone(), cx)))
            })
            .when(!live, |d| d.text_color(t.muted))
            .child(option.clone())
    });
    div()
        .p(px(12.))
        .rounded(px(8.))
        .border_1()
        .border_color(t.border_2)
        .bg(t.accent_soft)
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(div().text_size(px(11.)).text_color(t.accent).child(if live { "QUESTION" } else { "QUESTION (ANSWERED)" }))
        .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(size::BODY)).child(question.clone()))
        .child(div().flex().flex_wrap().gap(px(8.)).children(buttons))
        .into_any_element()
}
