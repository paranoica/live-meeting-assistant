//! The overlay's look: a control bar with the hotkeys, the question, the answer card.

use std::time::Duration;

use egui::text::{LayoutJob, TextFormat};
use egui::{Align, Color32, CornerRadius, FontId, Layout, Margin, RichText, Sense, Stroke, Vec2};

use crate::control::Command;
use crate::hub::{AskKind, ViewState};
use crate::i18n::{Lang, Text};
use crate::md::{Block, Span};

const PANEL: Color32 = Color32::from_rgb(24, 26, 30);
const BAR: Color32 = Color32::from_rgb(32, 35, 40);
const CARD: Color32 = Color32::from_rgb(30, 33, 38);
const KEY_BG: Color32 = Color32::from_rgb(48, 52, 60);
const KEY_FG: Color32 = Color32::from_rgb(178, 184, 194);
const TEXT: Color32 = Color32::from_rgb(214, 218, 224);
const BRIGHT: Color32 = Color32::from_rgb(244, 246, 249);
const DIM: Color32 = Color32::from_rgb(140, 147, 158);
const TEAL: Color32 = Color32::from_rgb(110, 205, 215);
const TEAL_BG: Color32 = Color32::from_rgb(20, 54, 60);
const ORANGE: Color32 = Color32::from_rgb(240, 166, 80);
const ORANGE_BG: Color32 = Color32::from_rgb(62, 42, 18);
const RED: Color32 = Color32::from_rgb(235, 87, 87);
const RED_BG: Color32 = Color32::from_rgb(70, 30, 33);
const GREEN: Color32 = Color32::from_rgb(76, 175, 80);
const ERR: Color32 = Color32::from_rgb(255, 138, 128);

/// What a click on the panel asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Core(Command),
    Focus,
    Zoom(f32),
    Opacity(f32),
    Lang,
    Reset,
    /// How far the pointer had moved since the press when the drag was recognised, in points.
    DragStart(Vec2),
    Drag,
    DragEnd,
}

pub struct View<'a> {
    pub state: &'a ViewState,
    /// The answer, parsed once per change rather than once per frame.
    pub blocks: &'a [Block],
    pub lang: Lang,
    pub focus: bool,
    pub font: f32,
    pub recorded: Duration,
}

pub fn draw(ui: &mut egui::Ui, v: &View) -> Vec<Action> {
    let mut out = Vec::new();
    let t = v.lang.text();
    let frame = egui::Frame::new()
        .fill(PANEL)
        .stroke(if v.focus { Stroke::new(1.0, TEAL) } else { Stroke::NONE })
        .inner_margin(Margin::same(8));
    frame.show(ui, |ui| {
        ui.set_min_size(ui.available_size());
        // Registered first so every widget drawn later sits above it and keeps its clicks.
        // egui still offers a press on a button to the drag widget below; one that also senses
        // clicks only starts dragging once the pointer has really moved.
        if v.focus {
            let handle = ui.interact(ui.max_rect(), ui.id().with("drag"), Sense::click_and_drag());
            if handle.drag_started() {
                let moved = ui.input(|i| {
                    let p = &i.pointer;
                    p.latest_pos().zip(p.press_origin()).map_or(Vec2::ZERO, |(now, at)| now - at)
                });
                out.push(Action::DragStart(moved));
            } else if handle.drag_stopped() {
                out.push(Action::DragEnd);
            } else if handle.dragged() {
                out.push(Action::Drag);
            }
        }
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        // Selectable text would take the drag that should move the panel.
        ui.style_mut().interaction.selectable_labels = false;
        toolbar(ui, v, t, &mut out);
        actions(ui, v, t, &mut out);
        subtitles(ui, v);
        question(ui, v, t, &mut out);
        answer(ui, v, t, &mut out);
    });
    out
}

fn small(v: &View) -> f32 {
    v.font * 0.78
}

fn key(ui: &mut egui::Ui, v: &View, id: &str) {
    let Some(label) = v.state.hotkeys.get(id) else { return };
    egui::Frame::new()
        .fill(KEY_BG)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(label).font(FontId::monospace(small(v) * 0.92)).color(KEY_FG));
        });
}

fn label(ui: &mut egui::Ui, v: &View, text: &str) {
    ui.label(RichText::new(text).size(small(v)).color(TEXT));
}

fn tiny_button(ui: &mut egui::Ui, v: &View, text: &str) -> bool {
    ui.add(
        egui::Button::new(RichText::new(text).size(small(v)).color(TEXT))
            .fill(KEY_BG)
            .corner_radius(CornerRadius::same(4))
            .min_size(Vec2::new(small(v) * 1.6, small(v) * 1.3)),
    )
    .clicked()
}

/// An on/off pill like a phone switch; `None` when it cannot be used.
fn switch(ui: &mut egui::Ui, v: &View, on: Option<bool>) -> egui::Response {
    let size = Vec2::new(small(v) * 2.4, small(v) * 1.25);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let (fill, text, fg) = match on {
        Some(true) => (GREEN.gamma_multiply(0.35), "on", GREEN),
        Some(false) => (RED_BG, "off", RED),
        None => (KEY_BG, "off", DIM),
    };
    ui.painter().rect_filled(rect, CornerRadius::same(255), fill);
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        FontId::proportional(small(v) * 0.85),
        fg,
    );
    resp
}

fn toolbar(ui: &mut egui::Ui, v: &View, t: &Text, out: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(header(v, t)).size(small(v)).color(TEAL));
        ui.separator();
        label(ui, v, t.show_hide);
        key(ui, v, "toggle");
        ui.separator();
        label(ui, v, t.scale);
        if tiny_button(ui, v, "−") {
            out.push(Action::Zoom(-0.1));
        }
        if tiny_button(ui, v, "+") {
            out.push(Action::Zoom(0.1));
        }
        ui.separator();
        label(ui, v, t.focus);
        if switch(ui, v, Some(v.focus)).clicked() {
            out.push(Action::Focus);
        }
        key(ui, v, "focus");
        ui.separator();
        label(ui, v, t.opacity);
        if tiny_button(ui, v, "−") {
            out.push(Action::Opacity(-0.1));
        }
        if tiny_button(ui, v, "+") {
            out.push(Action::Opacity(0.1));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let reset = egui::Button::new(RichText::new(t.reset).size(small(v)).color(RED))
                .fill(RED_BG)
                .corner_radius(CornerRadius::same(5));
            if ui.add(reset).clicked() {
                out.push(Action::Reset);
            }
            if tiny_button(ui, v, v.lang.other().code()) {
                out.push(Action::Lang);
            }
        });
    });
}

fn header(v: &View, t: &Text) -> String {
    match (&v.state.provider, v.state.first_token_ms) {
        (Some(p), Some(ms)) => format!("{p} · {:.1}s", ms as f64 / 1000.0),
        (Some(p), None) => p.clone(),
        (None, _) => status_label(t, &v.state.status).to_owned(),
    }
}

pub fn status_label<'a>(t: &'a Text, status: &'a str) -> &'a str {
    match status {
        "listening" => t.listening,
        "asking" => t.asking,
        "paused" => t.paused,
        other => other,
    }
}

/// `mm:ss`, or `h:mm:ss` from the first hour on.
pub fn clock(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

/// A rounded button-like area. Its click target is registered before its content, so a
/// widget inside it (the Auto switch) stays on top and keeps its own clicks.
fn chip(
    ui: &mut egui::Ui,
    id: &str,
    width: f32,
    fill: Color32,
    stroke: Color32,
    add: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let height = ui.spacing().interact_size.y * 1.5;
    ui.allocate_ui_with_layout(
        Vec2::new(width, height),
        Layout::left_to_right(Align::Center),
        |ui| {
            let click = ui.interact(ui.max_rect(), ui.id().with(id), Sense::click());
            egui::Frame::new()
                .fill(fill)
                .stroke(Stroke::new(1.0, stroke))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(10, 5))
                .show(ui, |ui| {
                    ui.set_width((width - 22.0).max(0.0));
                    ui.horizontal(add);
                });
            click
        },
    )
    .inner
}

fn actions(ui: &mut egui::Ui, v: &View, t: &Text, out: &mut Vec<Action>) {
    let gap = ui.spacing().item_spacing.x;
    let w = ui.available_width() - 2.0 * gap;
    ui.horizontal(|ui| {
        let rec = v.state.recording;
        let record = chip(ui, "record", w * 0.27, BAR, KEY_BG, |ui| {
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(small(v) * 0.7), Sense::hover());
            ui.painter().circle_filled(
                dot.center(),
                dot.width() / 2.0,
                if rec { RED } else { DIM },
            );
            let mono = FontId::monospace(small(v));
            ui.label(RichText::new(clock(v.recorded)).font(mono).color(TEXT));
            label(ui, v, if rec { t.recording } else { t.paused });
            key(ui, v, "record");
        });
        if record.clicked() {
            out.push(Action::Core(Command::Record));
        }
        let mut auto_clicked = false;
        let hint = chip(ui, "hint", w * 0.48, TEAL_BG, TEAL.gamma_multiply(0.45), |ui| {
            ui.label(RichText::new(t.hint).size(small(v) * 1.08).color(TEAL));
            key(ui, v, "ask");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let s = switch(ui, v, v.state.auto_available.then_some(v.state.auto));
                let s = if v.state.auto_available { s } else { s.on_hover_text(t.auto_needs_stt) };
                auto_clicked = s.clicked() && v.state.auto_available;
                label(ui, v, t.auto);
            });
        });
        if auto_clicked {
            out.push(Action::Core(Command::Auto));
        } else if hint.clicked() {
            out.push(Action::Core(Command::Ask));
        }
        let solve = chip(ui, "solve", w * 0.25, ORANGE_BG, ORANGE.gamma_multiply(0.45), |ui| {
            ui.label(RichText::new(t.solve).size(small(v) * 1.08).color(ORANGE));
            key(ui, v, "solve");
        });
        if solve.clicked() {
            out.push(Action::Core(Command::Solve));
        }
    });
}

fn subtitles(ui: &mut egui::Ui, v: &View) {
    let lines: Vec<&String> = v.state.subtitles.iter().rev().take(2).collect();
    if lines.is_empty() {
        return;
    }
    let text = lines.into_iter().rev().map(String::as_str).collect::<Vec<_>>().join("  ·  ");
    ui.add(egui::Label::new(RichText::new(text).size(small(v)).color(DIM)).truncate());
}

fn bar_with_close(
    ui: &mut egui::Ui,
    v: &View,
    fill: Color32,
    add: impl FnOnce(&mut egui::Ui),
) -> bool {
    let mut closed = false;
    egui::Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    let x =
                        egui::Button::new(RichText::new("×").size(v.font).color(DIM)).frame(false);
                    closed = ui.add(x).clicked();
                    ui.with_layout(Layout::left_to_right(Align::Min), add);
                });
            });
        });
    closed
}

fn question(ui: &mut egui::Ui, v: &View, t: &Text, out: &mut Vec<Action>) {
    if !v.state.show_question {
        return;
    }
    let text = match (&v.state.question, v.state.kind) {
        (Some(q), _) => q.as_str(),
        (None, Some(AskKind::Solve)) => t.task_on_screen,
        _ => return,
    };
    let closed = bar_with_close(ui, v, BAR, |ui| {
        ui.add(egui::Label::new(RichText::new(text).size(v.font * 0.95).color(BRIGHT)).wrap());
    });
    if closed {
        out.push(Action::Core(Command::Dismiss));
    }
}

fn answer(ui: &mut egui::Ui, v: &View, t: &Text, out: &mut Vec<Action>) {
    let s = v.state;
    if s.kind.is_none() && s.answer.is_empty() && s.error.is_none() {
        ui.add_space(4.0);
        ui.label(RichText::new(t.empty).size(small(v)).color(DIM));
        return;
    }
    let (title, accent) = match s.kind {
        Some(AskKind::Solve) => (t.solve_card, ORANGE),
        _ => (t.hint_card, TEAL),
    };
    let card = egui::Frame::new()
        .fill(CARD)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin { left: 14, right: 10, top: 6, bottom: 8 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(ui.available_height().max(0.0));
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).size(small(v)).color(DIM));
                if s.answering {
                    ui.add(egui::Spinner::new().size(small(v)).color(accent));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let x =
                        egui::Button::new(RichText::new("×").size(v.font).color(DIM)).frame(false);
                    if ui.add(x).clicked() {
                        out.push(Action::Core(Command::Clear));
                    }
                });
            });
            egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false; 2]).show(
                ui,
                |ui| {
                    if let Some(err) = &s.error {
                        ui.label(RichText::new(err).size(v.font).color(ERR));
                    }
                    markdown(ui, v, v.blocks);
                },
            );
        });
    let r = card.response.rect;
    let stripe = egui::Rect::from_min_size(r.min, Vec2::new(3.0, r.height()));
    ui.painter().rect_filled(stripe, CornerRadius { nw: 6, sw: 6, ne: 0, se: 0 }, accent);
}

fn markdown(ui: &mut egui::Ui, v: &View, blocks: &[Block]) {
    for block in blocks.iter().cloned() {
        match block {
            Block::Heading { level, spans } => {
                let size = if level <= 2 { v.font * 1.08 } else { v.font };
                ui.add(egui::Label::new(job(&spans, size, BRIGHT, true)).wrap());
            }
            Block::Para(spans) => {
                ui.add(egui::Label::new(job(&spans, v.font, TEXT, false)).wrap());
            }
            Block::Item { marker, depth, spans } => {
                ui.horizontal_top(|ui| {
                    ui.add_space(f32::from(depth) * v.font * 1.1);
                    let m = marker.unwrap_or_else(|| "•".into());
                    ui.label(RichText::new(m).size(v.font).color(DIM));
                    ui.add(egui::Label::new(job(&spans, v.font, TEXT, false)).wrap());
                });
            }
            Block::Code(code) => {
                egui::Frame::new()
                    .fill(PANEL)
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let font = FontId::monospace(v.font * 0.88);
                        ui.add(egui::Label::new(RichText::new(code).font(font).color(TEXT)).wrap());
                    });
            }
            Block::Rule => {
                ui.separator();
            }
        }
    }
}

fn job(spans: &[Span], size: f32, color: Color32, strong: bool) -> LayoutJob {
    let mut job = LayoutJob::default();
    for s in spans {
        let bold = strong || s.bold;
        let font = if s.code {
            FontId::monospace(size * 0.9)
        } else if bold {
            FontId::new(size, egui::FontFamily::Name(super::BOLD.into()))
        } else {
            FontId::proportional(size)
        };
        let format = TextFormat {
            font_id: font,
            color: if s.code {
                TEAL
            } else if bold {
                BRIGHT
            } else {
                color
            },
            italics: s.italic,
            background: if s.code { KEY_BG } else { Color32::TRANSPARENT },
            ..TextFormat::default()
        };
        job.append(&s.text, 0.0, format);
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_switches_to_hours() {
        assert_eq!(clock(Duration::ZERO), "00:00");
        assert_eq!(clock(Duration::from_millis(17_999)), "00:17");
        assert_eq!(clock(Duration::from_secs(3599)), "59:59");
        assert_eq!(clock(Duration::from_secs(3600)), "1:00:00");
        assert_eq!(clock(Duration::from_secs(3 * 3600 + 62)), "3:01:02");
    }

    #[test]
    fn known_statuses_are_translated_and_others_shown_as_is() {
        let ru = Lang::Ru.text();
        assert_eq!(status_label(ru, "listening"), "слушаю");
        assert_eq!(status_label(ru, "paused"), "Пауза");
        assert_eq!(status_label(Lang::En.text(), "asking"), "thinking");
        assert_eq!(status_label(ru, "claude failed: 529"), "claude failed: 529");
    }

    /// Runs one frame per step through `draw` in focus mode; a step is the pointer position
    /// and, if any, the button change at it.
    fn press_and_release(steps: &[((f32, f32), Option<bool>)]) -> Vec<Action> {
        let ctx = egui::Context::default();
        let state = ViewState::default();
        let view = View {
            state: &state,
            blocks: &[],
            lang: Lang::En,
            focus: true,
            font: 16.0,
            recorded: Duration::ZERO,
        };
        let mut out = Vec::new();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(960.0, 380.0));
        for (i, &((x, y), button)) in std::iter::once(&((0.0, 0.0), None)).chain(steps).enumerate()
        {
            let pos = egui::pos2(x, y);
            let mut events = vec![egui::Event::PointerMoved(pos)];
            if let Some(pressed) = button {
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::default(),
                });
            }
            let raw = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(i as f64 * 0.05),
                events,
                ..Default::default()
            };
            let _ = ctx.run_ui(raw, |ui| out.extend(draw(ui, &view)));
        }
        out
    }

    #[test]
    fn a_click_on_a_button_with_a_shaky_hand_does_not_move_the_panel() {
        let out = press_and_release(&[
            ((60.0, 50.0), None),
            ((60.0, 50.0), Some(true)),
            ((61.0, 51.0), None),
            ((62.0, 51.0), Some(false)),
            ((62.0, 51.0), None),
        ]);
        assert_eq!(out, vec![Action::Core(Command::Record)]);
    }

    #[test]
    fn dragging_the_background_moves_the_panel() {
        let out = press_and_release(&[
            ((480.0, 300.0), None),
            ((480.0, 300.0), Some(true)),
            ((530.0, 320.0), None),
            ((580.0, 340.0), None),
            ((580.0, 340.0), Some(false)),
            ((580.0, 340.0), None),
        ]);
        assert_eq!(out.first(), Some(&Action::DragStart(Vec2::new(50.0, 20.0))), "{out:?}");
        assert!(out.contains(&Action::Drag), "{out:?}");
        assert_eq!(out.last(), Some(&Action::DragEnd), "{out:?}");
        assert!(!out.iter().any(|a| matches!(a, Action::Core(_))), "{out:?}");
    }
}
