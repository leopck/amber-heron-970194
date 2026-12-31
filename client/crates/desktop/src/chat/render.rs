//! How each kind of row looks, after `.md`, `.user-bubble`, `.tool` and friends in web/src/styles.css.

use std::ops::Range;

use gpui::{
    AnyElement, Context, FontWeight, ImageSource, InteractiveElement, IntoElement, MouseButton, ObjectFit,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, StyledImage, StyledText, Window, div, img,
    prelude::FluentBuilder, px, relative,
};

use super::{
    links::{LinkBase, image_source},
    prepare::{FEW_FILES, part_key},
    row::{AttachedFile, GeneratedFile, Nesting, OutputLength, RichText, Row, RowBody, TextKind, ToolStep, TurnState},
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
/// Folders shown in the summary of a folded file list, as the website.
const FOLDED_FILE_GROUPS: usize = 4;

pub struct RowContext<'a> {
    pub ix: usize,
    pub row: &'a Row,
    pub continues_code: bool,
    pub selected: Option<Range<usize>>,
    pub whole_selected: bool,
    /// This row is a question the person can answer now: it is in the last turn and nothing runs.
    pub answerable: bool,
    /// Where an answerable question's typed answer goes.
    pub reply: Option<&'a gpui::Entity<gpui_component::input::InputState>>,
    /// What picture addresses resolve against; `None` takes them as they are (the generated bench conversation).
    pub links: Option<LinkBase<'a>>,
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
        RowBody::Prompt { text, attachments, state } => prompt(&rc, text, attachments, *state, &t, cx),
        RowBody::ResponseHead { label, model, provider, state } => response_head(label, model, t.provider(provider), *state, &t),
        RowBody::Text { text, kind, nesting } => text_block(&rc, text, *kind, nesting, &t),
        RowBody::Code { lang, text, first, nesting } => code(&rc, lang, text, *first, nesting, &t, cx),
        RowBody::Table { header, rows, .. } => table(header.as_deref(), rows, rc.whole_selected, &t),
        RowBody::Image { url, alt } => image(&rc, url, alt, &t, window, cx),
        RowBody::Rule => div().my(px(6.)).h(px(1.)).bg(t.border).into_any_element(),
        RowBody::ToolGroup { group, count, failed, open } => tool_group(&rc, group, *count, *failed, *open, &t, cx),
        RowBody::ToolStep { step, open } => tool_step(&rc, step, *open, &t, cx),
        RowBody::ToolOutput { label, text, last } => tool_output(&rc, label.as_ref(), text, *last, &t),
        RowBody::ShowAll { part_id, length } => show_all(&rc, part_id, *length, &t, cx),
        RowBody::Thinking { part_id, text, open } => thinking(&rc, part_id, text, *open, &t, cx),
        RowBody::Question { question, options } => question_card(&rc, question, options, &t, cx),
        RowBody::Files { group, files, open } => generated_files(&rc, group, files, *open, &t, cx),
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

fn prompt(rc: &RowContext, text: &RichText, attachments: &[AttachedFile], state: TurnState, t: &Theme, cx: &mut Context<ChatView>) -> AnyElement {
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
            d.child(div().flex().flex_wrap().gap(px(6.)).children(attachments.iter().enumerate().map(|(i, a)| {
                let event = ChatEvent::Download { path: a.url.clone(), name: a.name.clone() };
                chip(a.name.clone(), t)
                    .id(("attachment", rc.ix * 64 + i))
                    .cursor_pointer()
                    .hover(|s| s.border_color(t.border_2))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| this.emit_event(event.clone(), cx)))
            })))
        })
        .when_some(prompt_action(state), |d, label| {
            let event = ChatEvent::Cancel { turn: rc.row.turn_id.clone() };
            d.child(
                div()
                    .id(("turn-action", rc.ix))
                    .text_size(px(size::META))
                    .text_color(t.muted)
                    .cursor_pointer()
                    .hover(|s| s.text_color(t.text))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| this.emit_event(event.clone(), cx)))
                    .child(label),
            )
        })
        .into_any_element()
}

/// What the line under a person's message offers: stopping a running turn, removing a queued one.
fn prompt_action(state: TurnState) -> Option<&'static str> {
    match state {
        TurnState::Running => Some("■ Stop"),
        TurnState::Queued => Some("Queued — starts when the current turn finishes · ✕ Remove"),
        _ => None,
    }
}

fn chip(label: SharedString, t: &Theme) -> gpui::Div {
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

fn image(rc: &RowContext, url: &SharedString, alt: &SharedString, t: &Theme, window: &mut Window, cx: &mut Context<ChatView>) -> AnyElement {
    let max_px = (IMAGE_WIDTH * window.scale_factor()).round() as u32;
    let source = match rc.links {
        Some(base) => image_source(url, base).map(SharedString::from),
        None => Some(url.clone()),
    };
    let state = match source {
        Some(source) => rc.images.update(cx, |store, cx| store.fetch(&source, max_px, cx)),
        None => ImageState::Failed("not loaded from this address".into()),
    };
    let placeholder = || {
        div()
            .w(px(IMAGE_WIDTH))
            .h(px(IMAGE_HEIGHT))
            .rounded(px(8.))
            .bg(t.panel_2)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(size::SMALL))
            .text_color(t.muted)
    };
    match state {
        ImageState::Ready(image) => {
            let (width, height) = fitted_size(image.size(0).width.0 as f32, image.size(0).height.0 as f32);
            // The row keeps the box's height either way; the picture sits at the start of the text column.
            div()
                .h(px(IMAGE_HEIGHT))
                .child(img(ImageSource::Render(image)).w(px(width)).h(px(height)).rounded(px(8.)).object_fit(ObjectFit::Contain))
                .into_any_element()
        }
        ImageState::Loading => placeholder().child(alt.clone()).into_any_element(),
        ImageState::Failed(reason) => placeholder().child(format!("{alt}: {reason}")).into_any_element(),
    }
}

/// The size a picture of `width` × `height` pixels is shown at: as large as fits the picture box, same shape.
fn fitted_size(width: f32, height: f32) -> (f32, f32) {
    if width <= 0. || height <= 0. {
        return (IMAGE_WIDTH, IMAGE_HEIGHT);
    }
    let scale = (IMAGE_WIDTH / width).min(IMAGE_HEIGHT / height);
    (width * scale, height * scale)
}

fn on_click_emit(event: ChatEvent, cx: &mut Context<ChatView>) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static {
    cx.listener(move |this, _, _, cx| this.emit_event(event.clone(), cx))
}

fn toggle_fold(rc: &RowContext, group: &SharedString, cx: &mut Context<ChatView>) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static {
    on_click_emit(ChatEvent::ToggleFold { turn: rc.row.turn_id.clone(), group: group.clone() }, cx)
}

/// A small clickable line of muted text.
fn link_line(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>, t: &Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .text_size(px(size::SMALL))
        .text_color(t.muted)
        .cursor_pointer()
        .hover(|s| s.text_color(t.text))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(label.into())
}

fn tool_group(rc: &RowContext, group: &SharedString, count: usize, failed: usize, open: bool, t: &Theme, cx: &mut Context<ChatView>) -> AnyElement {
    let arrow = if open { "▾" } else { "▸" };
    let summary = match failed {
        0 => format!("{arrow} Used {count} tools"),
        n => format!("{arrow} Used {count} tools · {n} failed"),
    };
    link_line(("tools", rc.ix), summary, t).on_click(toggle_fold(rc, group, cx)).into_any_element()
}

fn tool_step(rc: &RowContext, step: &ToolStep, open: bool, t: &Theme, cx: &mut Context<ChatView>) -> AnyElement {
    let (mark, color) = match step.state {
        TurnState::Running | TurnState::Queued => ("…", t.accent),
        TurnState::Failed => ("✕", t.err),
        _ => ("✓", t.ok),
    };
    let event = ChatEvent::ToggleStep { turn: rc.row.turn_id.clone(), part: step.part_id.clone() };
    div()
        .id(("tool-step", rc.ix))
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .py(px(6.))
        .border_1()
        .border_color(t.border)
        .bg(t.panel_2)
        .rounded(px(8.))
        .text_size(px(12.5))
        .cursor_pointer()
        .hover(|s| s.border_color(t.border_2))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click_emit(event, cx))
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
        )
        .child(div().text_color(t.muted).child(if open { "▾" } else { "▸" }))
        .into_any_element()
}

/// A piece of an opened tool call's input or output, set like the website's `.tool-body`.
fn tool_output(rc: &RowContext, label: Option<&SharedString>, text: &RichText, last: bool, t: &Theme) -> AnyElement {
    div()
        .ml(px(12.))
        .px(px(10.))
        .when(label.is_some(), |d| d.pt(px(6.)))
        .when(last, |d| d.pb(px(8.)))
        .border_l(px(2.))
        .border_color(t.border)
        .font_family(t.mono.clone())
        .text_size(px(size::META))
        .line_height(relative(1.5))
        .when_some(label, |d, label| d.child(div().text_color(t.muted).text_size(px(11.)).child(label.clone())))
        .child(div().cursor_text().child(selectable(rc, text, t)))
        .into_any_element()
}

fn show_all(rc: &RowContext, part_id: &SharedString, length: OutputLength, t: &Theme, cx: &mut Context<ChatView>) -> AnyElement {
    let label = match length {
        OutputLength::Shortened { total } => format!("Show all ({} chars)", group_thousands(total)),
        OutputLength::Fetching => "Loading…".to_owned(),
        OutputLength::Whole => "Show less".to_owned(),
    };
    let line = link_line(("show-all", rc.ix), label, t).ml(px(24.)).text_color(t.accent);
    match length {
        OutputLength::Fetching => line.into_any_element(),
        _ => line
            .on_click(on_click_emit(ChatEvent::ShowAll { turn: rc.row.turn_id.clone(), part: part_id.clone() }, cx))
            .into_any_element(),
    }
}

/// 12345 as "12,345", as the website's `toLocaleString()` shows it.
fn group_thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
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
                .on_click(toggle_fold(rc, &part_key(&rc.row.turn_id, part_id), cx))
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

fn question_card(rc: &RowContext, question: &SharedString, options: &[SharedString], t: &Theme, cx: &mut Context<ChatView>) -> AnyElement {
    let live = rc.answerable;
    let buttons = options.iter().enumerate().map(|(i, option)| {
        let event = ChatEvent::Answer { text: option.clone() };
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
        .child(div().text_size(px(11.)).text_color(t.accent).child(if live { "THE AGENT IS ASKING YOU" } else { "QUESTION" }))
        .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(size::BODY)).child(question.clone()))
        .child(div().flex().flex_wrap().gap(px(8.)).children(buttons))
        .when_some(rc.reply.filter(|_| live), |d, reply| {
            d.child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(gpui_component::input::Input::new(reply)),
            )
        })
        .into_any_element()
}

/// "Files created or updated", after `GeneratedFiles` on the website: a few as chips, many folded into a summary
/// of their folders until opened.
fn generated_files(rc: &RowContext, group: &SharedString, files: &[GeneratedFile], open: bool, t: &Theme, cx: &mut Context<ChatView>) -> AnyElement {
    let turn = rc.row.turn_id.clone();
    let zip = ChatEvent::Download { path: format!("/api/turns/{turn}/files.zip").into(), name: "files.zip".into() };
    let foldable = files.len() > FEW_FILES;
    let head = div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(
            div()
                .id(("files-toggle", rc.ix))
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .when(foldable, |d| d.cursor_pointer().on_click(toggle_fold(rc, group, cx)))
                .child(match (foldable, open) {
                    (false, _) => "Files created or updated".to_owned(),
                    (true, true) => format!("▾ Files created or updated · {}", files.len()),
                    (true, false) => format!("▸ Files created or updated · {}", files.len()),
                }),
        )
        .child(link_line(("files-zip", rc.ix), "Download ZIP", t).on_click(on_click_emit(zip, cx)));
    let body = if open {
        div().flex().flex_wrap().gap(px(6.)).children(files.iter().enumerate().map(|(i, f)| {
            let name: SharedString = f.path.clone();
            let event = ChatEvent::DownloadProjectFile { path: f.path.clone() };
            let label: SharedString = match f.size {
                Some(size) => format!("{name} · {}", human_size(size)).into(),
                None => name,
            };
            chip(label, t)
                .id(("generated-file", rc.ix * 4096 + i))
                .cursor_pointer()
                .hover(|s| s.border_color(t.border_2))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(on_click_emit(event, cx))
        }))
    } else {
        div().flex().flex_wrap().gap(px(6.)).children(folder_summary(files).into_iter().map(|label| chip(label, t)))
    };
    div()
        .p(px(12.))
        .rounded(px(10.))
        .border_1()
        .border_color(t.border)
        .bg(t.bg_2)
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(head)
        .child(body)
        .into_any_element()
}

/// Folders of a folded file list with their file counts, smallest first, as the website groups them.
fn folder_summary(files: &[GeneratedFile]) -> Vec<SharedString> {
    let mut groups: Vec<(String, usize)> = Vec::new();
    for file in files {
        let parts: Vec<&str> = file.path.split('/').collect();
        let dir = match parts.len() {
            n if n >= 3 => parts[..2].join("/"),
            2 => parts[0].to_owned(),
            _ => String::new(),
        };
        match groups.iter_mut().find(|(d, _)| *d == dir) {
            Some((_, n)) => *n += 1,
            None => groups.push((dir, 1)),
        }
    }
    groups.sort_by(|a, b| b.0.is_empty().cmp(&a.0.is_empty()).then(a.1.cmp(&b.1)).then(a.0.cmp(&b.0)));
    let more = groups.len().saturating_sub(FOLDED_FILE_GROUPS);
    let mut labels: Vec<SharedString> = groups
        .into_iter()
        .take(FOLDED_FILE_GROUPS)
        .map(|(dir, n)| format!("{} {n}", if dir.is_empty() { "project folder" } else { &dir }).into())
        .collect();
    if more > 0 {
        labels.push(format!("+{more} more folders").into());
    }
    labels
}

/// Bytes as the website's `fmtSize` shows them.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if value < 10.0 { format!("{value:.1} {}", UNITS[unit]) } else { format!("{value:.0} {}", UNITS[unit]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_keeps_its_shape_and_fits_the_box() {
        assert_eq!(fitted_size(400., 400.), (IMAGE_HEIGHT, IMAGE_HEIGHT));
        assert_eq!(fitted_size(1920., 1080.), (IMAGE_WIDTH, IMAGE_HEIGHT));
        let (w, h) = fitted_size(3000., 500.);
        assert_eq!(w, IMAGE_WIDTH);
        assert!((h - IMAGE_WIDTH / 6.).abs() < 0.01);
        assert_eq!(fitted_size(0., 10.), (IMAGE_WIDTH, IMAGE_HEIGHT));
    }
}
