//! The overlay's look: a toolbar of labelled actions, each with its shortcut, and under it the
//! answer or the conversation feed.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use egui::epaint::Shadow;
use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Galley, Layout, Margin, Pos2, Rect, RichText,
    Sense, Stroke, StrokeKind, UiBuilder, Vec2, pos2, vec2,
};

use crate::control::Command;
use crate::hub::{AskKind, Turn, ViewState};
use crate::i18n::{Lang, Text};
use crate::md::{Block, Span};

/// Opaque: how see-through the panel is is the window opacity, which the user sets.
const SURFACE: Color32 = Color32::from_rgb(34, 36, 41);
const LINE: Color32 = Color32::from_rgba_premultiplied(18, 18, 18, 18);
const HOVER: Color32 = Color32::from_rgba_premultiplied(15, 15, 15, 15);
const KEY_BG: Color32 = Color32::from_rgba_premultiplied(18, 18, 18, 18);
const CODE_BG: Color32 = Color32::from_rgba_premultiplied(0, 0, 0, 64);
const TEXT: Color32 = Color32::from_rgb(228, 231, 236);
const BRIGHT: Color32 = Color32::from_rgb(245, 247, 250);
const DIM: Color32 = Color32::from_rgb(144, 151, 161);
const FAINT: Color32 = Color32::from_rgb(107, 113, 122);
const ACCENT: Color32 = Color32::from_rgb(110, 168, 254);
const AMBER: Color32 = Color32::from_rgb(240, 179, 91);
const RED: Color32 = Color32::from_rgb(239, 91, 82);
const ERR: Color32 = Color32::from_rgb(255, 138, 128);

/// Transparent room around the panels for their shadow.
pub const MARGIN: f32 = 12.0;
pub const TOOLBAR_H: f32 = 56.0;
pub const SUBBAR_H: f32 = 44.0;
pub const GAP: f32 = 8.0;

/// Window size in points for an answer card of `card` points.
pub fn window_size(card: Vec2) -> Vec2 {
    vec2(card.x + 2.0 * MARGIN, MARGIN + TOOLBAR_H + GAP + SUBBAR_H + GAP + card.y + MARGIN)
}

/// What a click on the panel asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Core(Command),
    Focus,
    Zoom(f32),
    Opacity(f32),
    /// How far the pointer had moved since the press when the drag was recognised, in points.
    DragStart(Vec2),
    Drag,
    DragEnd,
    /// The card's drawn height in points: a short answer gives a card shorter than its limit.
    ResizeStart(f32),
    Resize,
    ResizeEnd,
    /// Fold or unfold an earlier turn of the feed, by its id.
    Expand(u64),
    ToBottom,
}

/// An earlier turn, parsed once: its first line for the folded view and all of it unfolded.
pub struct TurnView {
    pub summary: String,
    pub blocks: Vec<Block>,
}

impl TurnView {
    pub fn new(turn: &Turn) -> Self {
        let blocks = crate::md::parse(&turn.answer);
        let summary = blocks
            .iter()
            .find_map(|b| match b {
                Block::Heading { spans, .. } | Block::Para(spans) | Block::Item { spans, .. } => {
                    Some(spans.iter().map(|s| s.text.as_str()).collect::<String>())
                }
                Block::Code(code) => code.lines().next().map(str::to_owned),
                Block::Rule => None,
            })
            .or_else(|| turn.error.clone())
            .unwrap_or_default();
        Self { summary, blocks }
    }
}

pub struct View<'a> {
    pub state: &'a ViewState,
    /// The current answer, parsed once per change rather than once per frame.
    pub blocks: &'a [Block],
    pub turns: &'a [TurnView],
    pub expanded: &'a BTreeSet<u64>,
    pub lang: Lang,
    pub focus: bool,
    pub font: f32,
    pub recorded: Duration,
    pub zoom: f32,
    pub opacity: f32,
    pub subtitle_lines: usize,
    /// Scroll the feed to the newest answer on this frame.
    pub to_bottom: bool,
}

/// What a frame produced: the clicks, and the panels' rectangles, which are the only parts of
/// the window that take the pointer in focus mode.
pub struct Drawn {
    pub actions: Vec<Action>,
    pub hit: Vec<Rect>,
    /// Width of the toolbar in points; the window must be at least this wide plus margins.
    pub toolbar_width: f32,
    /// Named click targets, for tests.
    pub targets: Vec<(&'static str, Rect)>,
}

pub fn draw(ui: &mut egui::Ui, v: &View) -> Drawn {
    let mut d =
        Drawn { actions: Vec::new(), hit: Vec::new(), toolbar_width: 0.0, targets: Vec::new() };
    let t = v.lang.text();
    let area = ui.max_rect();
    // Registered first so every widget drawn later sits above it and keeps its clicks.
    // egui still offers a press on a button to the drag widget below; one that also senses
    // clicks only starts dragging once the pointer has really moved.
    if v.focus {
        let handle = ui.interact(area, ui.id().with("drag"), Sense::click_and_drag());
        if handle.drag_started() {
            let moved = ui.input(|i| {
                let p = &i.pointer;
                p.latest_pos().zip(p.press_origin()).map_or(Vec2::ZERO, |(now, at)| now - at)
            });
            d.actions.push(Action::DragStart(moved));
        } else if handle.drag_stopped() {
            d.actions.push(Action::DragEnd);
        } else if handle.dragged() {
            d.actions.push(Action::Drag);
        }
    }
    ui.style_mut().interaction.selectable_labels = false;
    let card_w = area.width() - 2.0 * MARGIN;
    let bar = toolbar(ui, v, t, area, &mut d);
    let mut top = bar.bottom() + GAP;
    if v.focus {
        let sub = subbar(ui, v, t, pos2(area.center().x, top), &mut d);
        top = sub.bottom() + GAP;
    }
    let bottom = area.bottom() - MARGIN;
    if top < bottom && has_card(v) {
        let rect = Rect::from_min_max(
            pos2(area.center().x - card_w / 2.0, top),
            pos2(area.center().x + card_w / 2.0, bottom),
        );
        card(ui, v, t, rect, &mut d);
    }
    d
}

fn has_card(v: &View) -> bool {
    let s = v.state;
    s.notice.is_some()
        || s.kind.is_some()
        || s.error.is_some()
        || !s.turns.is_empty()
        || (v.subtitle_lines > 0 && !s.subtitles.is_empty())
}

fn font(v: &View, scale: f32) -> FontId {
    FontId::proportional(v.font * scale)
}

fn bold(v: &View, scale: f32) -> FontId {
    FontId::new(v.font * scale, FontFamily::Name(super::BOLD.into()))
}

fn galley(ui: &egui::Ui, text: impl Into<String>, font: FontId, color: Color32) -> Arc<Galley> {
    ui.painter().layout_no_wrap(text.into(), font, color)
}

#[derive(Clone, Copy)]
enum Icon {
    Dot(bool),
    Bulb,
    Code,
    Pointer,
    Sliders,
    Cross,
    Plus,
    Chat,
}

/// Line icons on a 16-point grid, drawn rather than loaded so they scale with the zoom.
fn paint_icon(p: &egui::Painter, icon: Icon, at: Rect, color: Color32) {
    let s = at.width() / 16.0;
    let q = |x: f32, y: f32| at.min + vec2(x * s, y * s);
    let stroke = Stroke::new(1.5 * s.max(0.75), color);
    let line = |pts: &[(f32, f32)]| {
        p.line(pts.iter().map(|&(x, y)| q(x, y)).collect(), stroke);
    };
    match icon {
        Icon::Dot(on) => {
            p.circle_filled(at.center(), 4.0 * s, if on { RED } else { FAINT });
        }
        Icon::Bulb => {
            p.circle_stroke(q(8.0, 6.5), 4.6 * s, stroke);
            line(&[(6.3, 11.0), (6.3, 12.6), (9.7, 12.6), (9.7, 11.0)]);
            line(&[(6.8, 14.8), (9.2, 14.8)]);
        }
        Icon::Code => {
            line(&[(5.0, 4.0), (1.5, 8.0), (5.0, 12.0)]);
            line(&[(11.0, 4.0), (14.5, 8.0), (11.0, 12.0)]);
            line(&[(9.3, 3.0), (6.7, 13.0)]);
        }
        Icon::Pointer => {
            line(&[(3.5, 2.0), (13.0, 7.5), (8.6, 8.8), (6.6, 13.5), (3.5, 2.0)]);
        }
        Icon::Sliders => {
            line(&[(2.0, 5.0), (8.6, 5.0)]);
            line(&[(12.4, 5.0), (14.0, 5.0)]);
            p.circle_stroke(q(10.5, 5.0), 1.8 * s, stroke);
            line(&[(2.0, 11.0), (3.6, 11.0)]);
            line(&[(7.4, 11.0), (14.0, 11.0)]);
            p.circle_stroke(q(5.5, 11.0), 1.8 * s, stroke);
        }
        Icon::Cross => {
            line(&[(4.0, 4.0), (12.0, 12.0)]);
            line(&[(12.0, 4.0), (4.0, 12.0)]);
        }
        Icon::Plus => {
            line(&[(8.0, 3.0), (8.0, 13.0)]);
            line(&[(3.0, 8.0), (13.0, 8.0)]);
        }
        Icon::Chat => {
            line(&[
                (2.0, 3.0),
                (14.0, 3.0),
                (14.0, 11.0),
                (6.5, 11.0),
                (3.5, 14.0),
                (3.5, 11.0),
                (2.0, 11.0),
                (2.0, 3.0),
            ]);
        }
    }
}

/// One toolbar button: the icon centred against two lines, the label and its shortcut.
struct Tool {
    id: &'static str,
    icon: Icon,
    label: Arc<Galley>,
    key: Option<Arc<Galley>>,
    color: Color32,
    active: bool,
    action: Action,
}

impl Tool {
    const PAD: Vec2 = vec2(10.0, 6.0);
    const ICON: f32 = 16.0;
    const ICON_GAP: f32 = 8.0;

    fn text_size(&self) -> Vec2 {
        let key = self.key.as_ref().map_or(Vec2::ZERO, |k| k.size());
        vec2(self.label.size().x.max(key.x), self.label.size().y + key.y)
    }

    fn size(&self) -> Vec2 {
        let text = self.text_size();
        vec2(
            Self::PAD.x * 2.0 + 2.0 + Self::ICON + Self::ICON_GAP + text.x,
            Self::PAD.y * 2.0 + text.y,
        )
    }
}

fn key_label(v: &View, id: &str) -> Option<String> {
    v.state.hotkeys.get(id).cloned()
}

fn toolbar(ui: &mut egui::Ui, v: &View, t: &Text, area: Rect, d: &mut Drawn) -> Rect {
    let tool = |id, icon, label: String, color, label_font: FontId, action| Tool {
        id,
        icon,
        label: galley(ui, label, label_font, color),
        key: key_label(v, id).map(|k| galley(ui, k, font(v, 0.78), DIM)),
        color,
        active: false,
        action,
    };
    let label_font = font(v, 0.96);
    let focus_label = if v.focus { t.focus_on } else { t.focus };
    let focus_color = if v.focus { ACCENT } else { TEXT };
    let mut focus = tool(
        "focus",
        Icon::Pointer,
        focus_label.into(),
        focus_color,
        label_font.clone(),
        Action::Focus,
    );
    focus.active = v.focus;
    let tools = [
        Some(tool(
            "record",
            Icon::Dot(v.state.recording),
            clock(v.recorded),
            TEXT,
            FontId::monospace(v.font * 0.93),
            Action::Core(Command::Record),
        )),
        None,
        Some(tool(
            "ask",
            Icon::Bulb,
            t.hint.into(),
            ACCENT,
            label_font.clone(),
            Action::Core(Command::Ask),
        )),
        Some(tool(
            "solve",
            Icon::Code,
            t.solve.into(),
            AMBER,
            label_font.clone(),
            Action::Core(Command::Solve),
        )),
        None,
        Some(focus),
        Some(tool(
            "settings",
            Icon::Sliders,
            t.settings.into(),
            TEXT,
            label_font,
            Action::Core(Command::Settings),
        )),
    ];
    const PAD: f32 = 5.0;
    const DIV: f32 = 7.0;
    const SPACING: f32 = 2.0;
    let height = tools.iter().flatten().map(|t| t.size().y).fold(0.0, f32::max);
    let width: f32 = tools.iter().map(|t| t.as_ref().map_or(DIV, Tool::size_x)).sum::<f32>()
        + 2.0 * PAD
        + SPACING * (tools.len() - 1) as f32;
    let rect = Rect::from_min_size(
        pos2(area.center().x - width / 2.0, area.top() + MARGIN),
        vec2(width, height + 2.0 * PAD),
    );
    panel(ui, rect);
    if v.focus {
        ui.painter().rect_stroke(
            rect.expand(2.5),
            CornerRadius::same(14),
            Stroke::new(1.0, ACCENT),
            StrokeKind::Middle,
        );
    }
    let mut x = rect.left() + PAD;
    for item in tools {
        let Some(tool) = item else {
            let line_x = x + DIV / 2.0;
            ui.painter().line_segment(
                [pos2(line_x, rect.top() + 14.0), pos2(line_x, rect.bottom() - 14.0)],
                Stroke::new(1.0, LINE),
            );
            x += DIV + SPACING;
            continue;
        };
        let r = Rect::from_min_size(pos2(x, rect.top() + PAD), vec2(tool.size().x, height));
        x += tool.size().x + SPACING;
        let resp = ui.interact(r, ui.id().with(tool.id), Sense::click());
        d.targets.push((tool.id, r));
        if tool.active || (v.focus && resp.hovered()) {
            ui.painter().rect_filled(r, CornerRadius::same(8), HOVER);
        }
        let icon = Rect::from_center_size(
            pos2(r.left() + Tool::PAD.x + 2.0 + Tool::ICON / 2.0, r.center().y),
            Vec2::splat(Tool::ICON),
        );
        paint_icon(ui.painter(), tool.icon, icon, tool.color);
        let text_x = icon.right() + Tool::ICON_GAP;
        let mut y = r.center().y - tool.text_size().y / 2.0;
        ui.painter().galley(pos2(text_x, y), tool.label.clone(), tool.color);
        y += tool.label.size().y;
        if let Some(k) = tool.key {
            ui.painter().galley(pos2(text_x, y), k, DIM);
        }
        if resp.clicked() {
            d.actions.push(tool.action);
        }
    }
    d.hit.push(rect.expand(3.0));
    d.toolbar_width = rect.expand(3.0).width();
    rect
}

impl Tool {
    fn size_x(&self) -> f32 {
        self.size().x
    }
}

fn shadow() -> Shadow {
    Shadow { offset: [0, 4], blur: 12, spread: 0, color: Color32::from_black_alpha(80) }
}

/// The rounded, shadowed surface every panel sits on.
fn panel(ui: &egui::Ui, rect: Rect) {
    ui.painter().add(shadow().as_shape(rect, CornerRadius::same(12)));
    ui.painter().rect(
        rect,
        CornerRadius::same(12),
        SURFACE,
        Stroke::new(1.0, LINE),
        StrokeKind::Inside,
    );
}

/// Scale and opacity, shown under the toolbar in focus mode.
fn subbar(ui: &mut egui::Ui, v: &View, t: &Text, top_center: Pos2, d: &mut Drawn) -> Rect {
    struct Stepper {
        id: &'static str,
        label: Arc<Galley>,
        value: Arc<Galley>,
        keys: Option<Arc<Galley>>,
        down: Action,
        up: Action,
    }
    const BTN: f32 = 22.0;
    const VAL: f32 = 44.0;
    // "Ctrl+Alt+= / -": the second key without its repeated modifiers.
    let pair = |a: &str, b: &str| match (key_label(v, a), key_label(v, b)) {
        (Some(a), Some(b)) => {
            let short = b.rsplit_once('+').map_or(b.as_str(), |(_, k)| k).to_owned();
            Some(format!("{a} / {short}"))
        }
        _ => None,
    };
    let value_font = FontId::monospace(v.font * 0.86);
    let steppers = [
        Stepper {
            id: "zoom",
            label: galley(ui, t.scale, font(v, 0.93), TEXT),
            value: galley(ui, format!("{:.0}%", v.zoom * 100.0), value_font.clone(), DIM),
            keys: pair("zoom_in", "zoom_out").map(|k| galley(ui, k, font(v, 0.78), DIM)),
            down: Action::Zoom(-0.1),
            up: Action::Zoom(0.1),
        },
        Stepper {
            id: "opacity",
            label: galley(ui, t.opacity, font(v, 0.93), TEXT),
            value: galley(ui, format!("{:.0}%", v.opacity * 100.0), value_font, DIM),
            keys: pair("opacity_up", "opacity_down").map(|k| galley(ui, k, font(v, 0.78), DIM)),
            down: Action::Opacity(-0.1),
            up: Action::Opacity(0.1),
        },
    ];
    let widths: Vec<f32> = steppers
        .iter()
        .map(|s| {
            let keys = s.keys.as_ref().map_or(0.0, |k| 8.0 + k.size().x);
            10.0 + s.label.size().x + 8.0 + BTN + VAL + BTN + keys + 10.0
        })
        .collect();
    let width = widths.iter().sum::<f32>() + 10.0;
    let rect =
        Rect::from_min_size(pos2(top_center.x - width / 2.0, top_center.y), vec2(width, SUBBAR_H));
    panel(ui, rect);
    let cy = rect.center().y;
    let mut x = rect.left() + 5.0;
    for (s, w) in steppers.into_iter().zip(widths) {
        let mut cx = x + 10.0;
        ui.painter().galley(pos2(cx, cy - s.label.size().y / 2.0), s.label.clone(), TEXT);
        cx += s.label.size().x + 8.0;
        let down = Rect::from_min_size(pos2(cx, cy - BTN / 2.0), Vec2::splat(BTN));
        cx += BTN;
        let value_pos = pos2(cx + (VAL - s.value.size().x) / 2.0, cy - s.value.size().y / 2.0);
        ui.painter().galley(value_pos, s.value.clone(), DIM);
        cx += VAL;
        let up = Rect::from_min_size(pos2(cx, cy - BTN / 2.0), Vec2::splat(BTN));
        cx += BTN;
        for (name, b, action) in [("down", down, s.down), ("up", up, s.up)] {
            let resp = ui.interact(b, ui.id().with((s.id, name)), Sense::click());
            d.targets.push((if s.id == "zoom" { name } else { "" }, b));
            let fill = if resp.hovered() { HOVER.gamma_multiply(2.0) } else { HOVER };
            ui.painter().rect_filled(b, CornerRadius::same(6), fill);
            let stroke = Stroke::new(1.5, TEXT);
            ui.painter()
                .line_segment([pos2(b.left() + 7.0, cy), pos2(b.right() - 7.0, cy)], stroke);
            if name == "up" {
                let mx = b.center().x;
                ui.painter()
                    .line_segment([pos2(mx, b.top() + 7.0), pos2(mx, b.bottom() - 7.0)], stroke);
            }
            if resp.clicked() {
                d.actions.push(action);
            }
        }
        if let Some(k) = s.keys {
            ui.painter().galley(pos2(cx + 8.0, cy - k.size().y / 2.0), k, DIM);
        }
        x += w;
    }
    d.hit.push(rect);
    rect
}

fn card(ui: &mut egui::Ui, v: &View, t: &Text, max: Rect, d: &mut Drawn) {
    let s = v.state;
    let frame = egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(12))
        .shadow(shadow())
        .inner_margin(Margin { left: 16, right: 16, top: 10, bottom: 12 });
    let mut child =
        ui.new_child(UiBuilder::new().max_rect(max).layout(Layout::top_down(Align::Min)));
    // Inner margins (16 + 16, 10 + 12) and the 1-point stroke on each side.
    let inner_max_h = (max.height() - 24.0).max(0.0);
    let resp = frame.show(&mut child, |ui| {
        ui.set_width(max.width() - 34.0);
        notice(ui, v);
        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
        subtitles(ui, v);
        if s.turns.is_empty() {
            single(ui, v, t, inner_max_h, d);
        } else {
            feed(ui, v, t, inner_max_h, d);
        }
    });
    let rect = resp.response.rect;
    d.hit.push(rect);
    if v.focus {
        grip(ui, rect, d);
    }
}

/// A problem that is not about the answer, such as lost audio capture.
fn notice(ui: &mut egui::Ui, v: &View) {
    if let Some(text) = &v.state.notice {
        ui.add(egui::Label::new(RichText::new(text).font(font(v, 0.9)).color(ERR)).wrap());
    }
}

fn subtitles(ui: &mut egui::Ui, v: &View) {
    if v.subtitle_lines == 0 {
        return;
    }
    let lines: Vec<_> = v.state.subtitles.iter().rev().take(v.subtitle_lines).collect();
    for line in lines.into_iter().rev() {
        ui.add(egui::Label::new(subtitle_job(v, line)).truncate());
    }
}

/// "Собеседник: text"; a draft is fainter and slanted until the accurate text replaces it.
fn subtitle_job(v: &View, line: &crate::hub::Subtitle) -> LayoutJob {
    let t = v.lang.text();
    let mut job = LayoutJob::default();
    let who = match (line.who, line.voice) {
        (Some(crate::transcript::Speaker::Me), _) => Some(t.me.to_owned()),
        (Some(crate::transcript::Speaker::Them), Some(n)) if v.state.voices > 1 => {
            Some(format!("{} {n}", t.they))
        }
        (Some(crate::transcript::Speaker::Them), _) => Some(t.they.to_owned()),
        (None, _) => None,
    };
    if let Some(who) = who {
        job.append(&format!("{who}: "), 0.0, plain(v, 0.9, FAINT));
    }
    let text = if line.draft {
        TextFormat { italics: true, ..plain(v, 0.9, FAINT) }
    } else {
        plain(v, 0.9, DIM)
    };
    job.append(&line.text, 0.0, text);
    job
}

fn plain(v: &View, scale: f32, color: Color32) -> TextFormat {
    TextFormat { font_id: font(v, scale), color, ..TextFormat::default() }
}

/// "Собеседник: <question>" or "Task on screen", above an answer.
fn question_job(v: &View, t: &Text, kind: AskKind, question: Option<&str>) -> Option<LayoutJob> {
    let mut job = LayoutJob::default();
    match (question, kind) {
        (Some(q), _) => {
            job.append(&format!("{}: ", t.they), 0.0, plain(v, 0.93, DIM));
            job.append(q, 0.0, plain(v, 0.93, TEXT));
        }
        (None, AskKind::Solve) => job.append(t.task_on_screen, 0.0, plain(v, 0.93, DIM)),
        (None, AskKind::Hint) => return None,
    }
    Some(job)
}

/// What a folded turn answered: the question, the screen, or the conversation as a whole.
fn asked(t: &Text, kind: AskKind, question: Option<&str>) -> String {
    match (question, kind) {
        (Some(q), _) => format!("{}: {q}", t.they),
        (None, AskKind::Solve) => t.task_on_screen.to_owned(),
        (None, AskKind::Hint) => t.on_conversation.to_owned(),
    }
}

fn kind_label(t: &Text, kind: AskKind) -> (&'static str, Color32) {
    match kind {
        AskKind::Hint => (t.hint_card, ACCENT),
        AskKind::Solve => (t.solve_card, AMBER),
    }
}

struct Header<'a> {
    /// Recording clock shown before the title, in the feed.
    at: Option<u64>,
    kind: AskKind,
    provider: Option<&'a str>,
    first_token_ms: Option<u64>,
    busy: bool,
}

/// "Подсказка  claude · 1,4 с", and the clear link on the right when there is one.
fn answer_header(ui: &mut egui::Ui, v: &View, t: &Text, h: &Header, clear: Option<&mut Drawn>) {
    ui.horizontal(|ui| {
        if let Some(ms) = h.at {
            time_label(ui, v, ms);
        }
        let (title, color) = kind_label(t, h.kind);
        ui.label(RichText::new(title).font(bold(v, 0.93)).color(color));
        let meta = match (h.provider, h.first_token_ms) {
            (Some(p), Some(ms)) => format!("{p} · {}", seconds(ms, v.lang)),
            (Some(p), None) => p.to_owned(),
            (None, _) => String::new(),
        };
        if !meta.is_empty() {
            ui.label(RichText::new(meta).font(font(v, 0.88)).color(DIM));
        }
        if h.busy {
            ui.add(egui::Spinner::new().size(v.font * 0.8).color(color));
            ui.label(RichText::new(t.asking).font(font(v, 0.88)).color(DIM));
        }
        if let Some(d) = clear {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let text = with_key(t.clear, key_label(v, "clear"));
                if link(ui, v, "clear", Icon::Cross, &text, d) {
                    d.actions.push(Action::Core(Command::Clear));
                }
            });
        }
    });
}

/// A small text button with an icon: "× Очистить · Ctrl+Alt+C".
fn link(
    ui: &mut egui::Ui,
    v: &View,
    id: &'static str,
    icon: Icon,
    text: &str,
    d: &mut Drawn,
) -> bool {
    let g = galley(ui, text, font(v, 0.88), DIM);
    let size = vec2(14.0 + 6.0 + g.size().x + 8.0, g.size().y + 6.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    d.targets.push((id, rect));
    if v.focus && resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(6), HOVER);
    }
    let ir = Rect::from_center_size(pos2(rect.left() + 11.0, rect.center().y), Vec2::splat(14.0));
    paint_icon(ui.painter(), icon, ir, DIM);
    ui.painter().galley(pos2(ir.right() + 6.0, rect.center().y - g.size().y / 2.0), g, DIM);
    resp.clicked()
}

fn with_key(label: &str, key: Option<String>) -> String {
    match key {
        Some(k) => format!("{label} · {k}"),
        None => label.to_owned(),
    }
}

fn single(ui: &mut egui::Ui, v: &View, t: &Text, max_h: f32, d: &mut Drawn) {
    let s = v.state;
    if s.kind.is_some() || s.error.is_some() {
        let kind = s.kind.unwrap_or(AskKind::Hint);
        if s.show_question
            && let Some(job) = question_job(v, t, kind, s.question.as_deref())
        {
            ui.add(egui::Label::new(job).wrap());
        }
        let header = Header {
            at: None,
            kind,
            provider: s.provider.as_deref(),
            first_token_ms: s.first_token_ms,
            busy: s.answering && s.answer.is_empty(),
        };
        answer_header(ui, v, t, &header, Some(d));
    }
    let used = ui.min_rect().height();
    egui::ScrollArea::vertical()
        .id_salt("answer")
        .max_height((max_h - used).max(0.0))
        .auto_shrink([false, true])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            if let Some(err) = &s.error {
                ui.label(RichText::new(err).font(font(v, 1.0)).color(ERR));
            }
            markdown(ui, v, v.blocks);
        });
}

fn time_label(ui: &mut egui::Ui, v: &View, ms: u64) {
    let text = clock(Duration::from_millis(ms));
    ui.label(RichText::new(text).font(FontId::monospace(v.font * 0.8)).color(FAINT));
}

fn separator(ui: &egui::Ui, bleed: f32) {
    let y = ui.min_rect().bottom() + 3.0;
    let r = ui.max_rect();
    ui.painter().line_segment(
        [pos2(r.left() - bleed, y), pos2(r.right() + bleed, y)],
        Stroke::new(1.0, LINE),
    );
}

fn feed(ui: &mut egui::Ui, v: &View, t: &Text, max_h: f32, d: &mut Drawn) {
    let s = v.state;
    let asked = s.turns.len() + usize::from(s.kind.is_some());
    ui.horizontal(|ui| {
        let (ir, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
        paint_icon(ui.painter(), Icon::Chat, ir, DIM);
        ui.label(RichText::new(v.lang.questions(asked)).font(font(v, 0.88)).color(TEXT));
        ui.label(RichText::new(format!("· {}", t.remembers)).font(font(v, 0.88)).color(DIM));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let text = with_key(t.new_conversation, key_label(v, "clear"));
            if link(ui, v, "clear", Icon::Plus, &text, d) {
                d.actions.push(Action::Core(Command::Clear));
            }
        });
    });
    separator(ui, 16.0);
    ui.add_space(8.0);
    let used = ui.min_rect().height();
    let mut area = egui::ScrollArea::vertical()
        .id_salt("feed")
        .max_height((max_h - used).max(0.0))
        .auto_shrink([false, true])
        .stick_to_bottom(true);
    if v.to_bottom {
        area = area.vertical_scroll_offset(f32::MAX);
    }
    let out = area.show(ui, |ui| {
        for (turn, view) in s.turns.iter().zip(v.turns) {
            let i = turn.id;
            if v.expanded.contains(&i) {
                open_turn(ui, v, t, i, turn, view, d);
            } else {
                folded_turn(ui, v, t, i, turn, view, d);
            }
            separator(ui, 0.0);
            ui.add_space(8.0);
        }
        if let Some(kind) = s.kind {
            let question = question_job(v, t, kind, s.question.as_deref());
            let has_question = question.is_some();
            if let Some(job) = question {
                ui.horizontal(|ui| {
                    time_label(ui, v, s.asked_ms);
                    ui.add(egui::Label::new(job).wrap());
                });
            }
            let header = Header {
                at: (!has_question).then_some(s.asked_ms),
                kind,
                provider: s.provider.as_deref(),
                first_token_ms: s.first_token_ms,
                busy: s.answering && s.answer.is_empty(),
            };
            answer_header(ui, v, t, &header, None);
        }
        if let Some(err) = &s.error {
            ui.label(RichText::new(err).font(font(v, 1.0)).color(ERR));
        }
        markdown(ui, v, v.blocks);
    });
    let at_bottom = out.state.offset.y + out.inner_rect.height() >= out.content_size.y - 2.0;
    if !at_bottom && v.focus {
        let g = galley(ui, t.to_new, font(v, 0.86), TEXT);
        let size = g.size() + vec2(20.0, 8.0);
        let center = pos2(out.inner_rect.center().x, out.inner_rect.bottom() - size.y / 2.0 - 4.0);
        let rect = Rect::from_center_size(center, size);
        let resp = ui.interact(rect, ui.id().with("to_bottom"), Sense::click());
        d.targets.push(("to_bottom", rect));
        let fill = Color32::from_rgb(51, 54, 61);
        ui.painter().rect(
            rect,
            CornerRadius::same(8),
            fill,
            Stroke::new(1.0, LINE),
            StrokeKind::Inside,
        );
        ui.painter().galley(rect.min + vec2(10.0, 4.0), g, TEXT);
        if resp.clicked() {
            d.actions.push(Action::ToBottom);
        }
    }
}

/// Two lines: when, what was asked, and the start of the answer. Clicking unfolds it.
fn folded_turn(
    ui: &mut egui::Ui,
    v: &View,
    t: &Text,
    i: u64,
    turn: &Turn,
    view: &TurnView,
    d: &mut Drawn,
) {
    let top = ui.min_rect().bottom();
    let indent = v.font * 3.4;
    ui.horizontal(|ui| {
        time_label(ui, v, turn.at_ms);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(t.expand).font(font(v, 0.82)).color(FAINT));
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let q = asked(t, turn.kind, turn.question.as_deref());
                ui.add(egui::Label::new(RichText::new(q).font(font(v, 0.9)).color(DIM)).truncate());
            });
        });
    });
    ui.horizontal(|ui| {
        ui.add_space(indent - 6.0);
        let (title, color) = kind_label(t, turn.kind);
        let mut job = LayoutJob::default();
        let title_format = TextFormat { font_id: bold(v, 0.9), color, ..TextFormat::default() };
        job.append(title, 0.0, title_format);
        job.append(&format!("  {}", view.summary), 0.0, plain(v, 0.9, TEXT));
        ui.add(egui::Label::new(job).truncate());
    });
    let rect = Rect::from_min_max(
        pos2(ui.max_rect().left(), top),
        pos2(ui.max_rect().right(), ui.min_rect().bottom()),
    );
    turn_toggle(ui, v, i, rect, d);
}

fn open_turn(
    ui: &mut egui::Ui,
    v: &View,
    t: &Text,
    i: u64,
    turn: &Turn,
    view: &TurnView,
    d: &mut Drawn,
) {
    let top = ui.min_rect().bottom();
    ui.horizontal(|ui| {
        time_label(ui, v, turn.at_ms);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(t.collapse).font(font(v, 0.82)).color(FAINT));
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                if let Some(job) = question_job(v, t, turn.kind, turn.question.as_deref()) {
                    ui.add(egui::Label::new(job).truncate());
                }
            });
        });
    });
    let header_bottom = ui.min_rect().bottom();
    let header = Header {
        at: None,
        kind: turn.kind,
        provider: turn.provider.as_deref(),
        first_token_ms: turn.first_token_ms,
        busy: false,
    };
    answer_header(ui, v, t, &header, None);
    if let Some(err) = &turn.error {
        ui.label(RichText::new(err).font(font(v, 1.0)).color(ERR));
    }
    markdown(ui, v, &view.blocks);
    let rect = Rect::from_min_max(
        pos2(ui.max_rect().left(), top),
        pos2(ui.max_rect().right(), header_bottom),
    );
    turn_toggle(ui, v, i, rect, d);
}

fn turn_toggle(ui: &mut egui::Ui, v: &View, i: u64, rect: Rect, d: &mut Drawn) {
    if !v.focus {
        return;
    }
    let resp = ui.interact(rect, ui.id().with(("turn", i)), Sense::click());
    d.targets.push(("turn", rect));
    if resp.hovered() {
        ui.painter().rect_filled(rect.expand2(vec2(6.0, 2.0)), CornerRadius::same(6), HOVER);
    }
    if resp.clicked() {
        d.actions.push(Action::Expand(i));
    }
}

/// Three diagonal strokes in the card's corner; dragging them resizes the card.
fn grip(ui: &mut egui::Ui, card: Rect, d: &mut Drawn) {
    let r = Rect::from_min_max(card.right_bottom() - vec2(16.0, 16.0), card.right_bottom());
    let resp = ui.interact(r, ui.id().with("grip"), Sense::drag());
    d.targets.push(("grip", r));
    let color = if resp.hovered() || resp.dragged() { TEXT } else { DIM };
    for k in [4.0, 8.0, 12.0] {
        ui.painter().line_segment(
            [
                pos2(r.right() - 3.0 - k, r.bottom() - 3.0),
                pos2(r.right() - 3.0, r.bottom() - 3.0 - k),
            ],
            Stroke::new(1.2, color),
        );
    }
    if resp.drag_started() {
        d.actions.push(Action::ResizeStart(card.height()));
    } else if resp.drag_stopped() {
        d.actions.push(Action::ResizeEnd);
    } else if resp.dragged() {
        d.actions.push(Action::Resize);
    }
}

/// "1,4 с" / "1.4 s".
fn seconds(ms: u64, lang: Lang) -> String {
    let s = format!("{:.1}", ms as f64 / 1000.0);
    match lang {
        Lang::Ru => format!("{} с", s.replace('.', ",")),
        Lang::En => format!("{s} s"),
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

fn markdown(ui: &mut egui::Ui, v: &View, blocks: &[Block]) {
    for block in blocks.iter().cloned() {
        match block {
            Block::Heading { level, spans } => {
                let size = if level <= 2 { v.font * 1.07 } else { v.font };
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
                    .fill(CODE_BG)
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(10, 8))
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
            FontId::new(size, FontFamily::Name(super::BOLD.into()))
        } else {
            FontId::proportional(size)
        };
        let format = TextFormat {
            font_id: font,
            color: if bold && !s.code { BRIGHT } else { color },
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
    fn seconds_use_the_language_decimal_mark() {
        assert_eq!(seconds(1400, Lang::Ru), "1,4 с");
        assert_eq!(seconds(1400, Lang::En), "1.4 s");
        assert_eq!(seconds(0, Lang::Ru), "0,0 с");
    }

    fn turn(kind: AskKind, answer: &str, error: Option<&str>) -> Turn {
        Turn {
            id: 0,
            kind,
            question: None,
            answer: answer.into(),
            error: error.map(str::to_owned),
            provider: None,
            first_token_ms: None,
            at_ms: 0,
            cut: false,
        }
    }

    #[test]
    fn a_folded_turn_says_what_it_answered() {
        let ru = Lang::Ru.text();
        assert_eq!(asked(ru, AskKind::Hint, None), "Подсказка по разговору");
        assert_eq!(asked(ru, AskKind::Solve, None), "Задача на экране");
        assert_eq!(
            asked(ru, AskKind::Hint, Some("что такое поток?")),
            "Собеседник: что такое поток?"
        );
        assert_eq!(asked(ru, AskKind::Solve, Some("а это?")), "Собеседник: а это?");
        assert_eq!(asked(Lang::En.text(), AskKind::Hint, None), "Hint on the conversation");
    }

    #[test]
    fn a_draft_subtitle_looks_unfinished_until_it_is_confirmed() {
        let state = ViewState::default();
        let (blocks, expanded) = (Vec::new(), BTreeSet::new());
        let view = View {
            state: &state,
            blocks: &blocks,
            turns: &[],
            expanded: &expanded,
            lang: Lang::Ru,
            focus: false,
            font: 14.0,
            recorded: Duration::ZERO,
            zoom: 1.0,
            opacity: 1.0,
            subtitle_lines: 2,
            to_bottom: false,
        };
        let line = |draft| crate::hub::Subtitle {
            id: 1,
            who: Some(crate::transcript::Speaker::Them),
            text: "Redis".into(),
            draft,
            voice: None,
        };
        let text_format = |job: LayoutJob| job.sections.last().unwrap().format.clone();
        let draft = text_format(subtitle_job(&view, &line(true)));
        assert_eq!((draft.color, draft.italics), (FAINT, true));
        let done = text_format(subtitle_job(&view, &line(false)));
        assert_eq!((done.color, done.italics), (DIM, false));
        assert_eq!(subtitle_job(&view, &line(true)).text, "Собеседник: Redis");
        let second = crate::hub::Subtitle { voice: Some(2), ..line(false) };
        assert_eq!(subtitle_job(&view, &second).text, "Собеседник: Redis", "one voice so far");
        let mut two = ViewState::default();
        two.voices = 2;
        let view = View { state: &two, ..view };
        assert_eq!(subtitle_job(&view, &second).text, "Собеседник 2: Redis");
    }

    #[test]
    fn a_folded_turn_shows_the_first_line_of_its_answer_or_its_error() {
        let summary = |a: &str, e: Option<&str>| TurnView::new(&turn(AskKind::Hint, a, e)).summary;
        assert_eq!(summary("## Процесс и поток\n1. **свой** адрес", None), "Процесс и поток");
        assert_eq!(summary("---\n- `nginx` workers", None), "nginx workers");
        assert_eq!(summary("", Some("claude failed: 529")), "claude failed: 529");
        assert_eq!(summary("", None), "");
    }

    struct Frame {
        state: ViewState,
        turns: Vec<TurnView>,
        expanded: BTreeSet<u64>,
        focus: bool,
        card: Vec2,
        font: f32,
    }

    type Step = ((f32, f32), Option<bool>);

    impl Frame {
        fn new(state: ViewState, focus: bool) -> Self {
            let turns = state.turns.iter().map(TurnView::new).collect();
            Self {
                state,
                turns,
                expanded: BTreeSet::new(),
                focus,
                card: vec2(640.0, 420.0),
                font: 14.0,
            }
        }

        /// Runs one frame per step; a step is the pointer position and, if any, the button
        /// change at it. The window has the default card size.
        fn run(&self, steps: &[Step]) -> (Vec<Action>, Drawn) {
            let ctx = egui::Context::default();
            super::super::install_fonts(&ctx);
            let blocks = crate::md::parse(&self.state.answer);
            let view = View {
                state: &self.state,
                blocks: &blocks,
                turns: &self.turns,
                expanded: &self.expanded,
                lang: Lang::Ru,
                focus: self.focus,
                font: self.font,
                recorded: Duration::ZERO,
                zoom: 1.0,
                opacity: 0.97,
                subtitle_lines: 0,
                to_bottom: false,
            };
            let screen = Rect::from_min_size(Pos2::ZERO, window_size(self.card));
            let mut actions = Vec::new();
            let mut last = None;
            let first: Step = ((-1.0, -1.0), None);
            for (i, &((x, y), button)) in std::iter::once(&first).chain(steps).enumerate() {
                let pos = pos2(x, y);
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
                let _ = ctx.run_ui(raw, |ui| {
                    let drawn = draw(ui, &view);
                    actions.extend(drawn.actions.iter().copied());
                    last = Some(drawn);
                });
            }
            (actions, last.expect("at least one frame"))
        }

        fn target(&self, name: &str) -> Rect {
            let (_, d) = self.run(&[]);
            d.targets.iter().find(|(n, _)| *n == name).unwrap_or_else(|| panic!("no {name}")).1
        }

        fn press_move_release(&self, from: Pos2, by: Vec2) -> Vec<Action> {
            let (a, b) = ((from.x, from.y), (from.x + by.x, from.y + by.y));
            let half = (from.x + by.x / 2.0, from.y + by.y / 2.0);
            self.run(&[
                (a, None),
                (a, Some(true)),
                (half, None),
                (b, None),
                (b, Some(false)),
                (b, None),
            ])
            .0
        }

        /// A click whose hand moves one point between press and release.
        fn click(&self, name: &str) -> Vec<Action> {
            let c = self.target(name).center();
            let (at, near) = ((c.x, c.y), (c.x + 1.0, c.y + 1.0));
            self.run(&[
                (at, None),
                (at, Some(true)),
                (near, None),
                (near, Some(false)),
                (near, None),
            ])
            .0
        }
    }

    fn answered() -> ViewState {
        let mut s = ViewState::default();
        s.kind = Some(AskKind::Hint);
        s.answer = "## Процесс и поток\n1. своё адресное пространство\n".into();
        s.provider = Some("claude".into());
        s
    }

    #[test]
    fn every_button_does_its_job_even_with_a_shaky_hand() {
        let f = Frame::new(ViewState::default(), true);
        assert_eq!(f.click("record"), vec![Action::Core(Command::Record)]);
        assert_eq!(f.click("ask"), vec![Action::Core(Command::Ask)]);
        assert_eq!(f.click("solve"), vec![Action::Core(Command::Solve)]);
        assert_eq!(f.click("focus"), vec![Action::Focus]);
        assert_eq!(f.click("settings"), vec![Action::Core(Command::Settings)]);
        assert_eq!(f.click("down"), vec![Action::Zoom(-0.1)]);
        assert_eq!(f.click("up"), vec![Action::Zoom(0.1)]);
        let f = Frame::new(answered(), true);
        assert_eq!(f.click("clear"), vec![Action::Core(Command::Clear)]);
    }

    #[test]
    fn dragging_a_panel_moves_it() {
        let f = Frame::new(answered(), true);
        let card = f.run(&[]).1.hit[2];
        let out =
            f.press_move_release(pos2(card.center().x, card.bottom() - 6.0), vec2(100.0, 40.0));
        assert_eq!(out.first(), Some(&Action::DragStart(vec2(50.0, 20.0))), "{out:?}");
        assert!(out.contains(&Action::Drag), "{out:?}");
        assert_eq!(out.last(), Some(&Action::DragEnd), "{out:?}");
    }

    #[test]
    fn the_corner_resizes_the_card_and_does_not_drag_it() {
        let f = Frame::new(answered(), true);
        let out = f.press_move_release(f.target("grip").center(), vec2(30.0, 30.0));
        let card = f.run(&[]).1.hit[2];
        assert_eq!(out.first(), Some(&Action::ResizeStart(card.height())), "{out:?}");
        assert!(card.height() < 200.0, "a short answer, a short card: {card:?}");
        assert!(out.contains(&Action::Resize), "{out:?}");
        assert_eq!(out.last(), Some(&Action::ResizeEnd), "{out:?}");
        assert!(!out.iter().any(|a| matches!(a, Action::DragStart(_))), "{out:?}");
        let passive = Frame::new(answered(), false).run(&[]).1;
        assert!(!passive.targets.iter().any(|(n, _)| *n == "grip"), "no grip outside focus");
    }

    #[test]
    fn only_the_drawn_panels_take_clicks() {
        let window = window_size(vec2(640.0, 420.0));
        let bottom = pos2(window.x / 2.0, window.y - 2.0);
        let idle = Frame::new(ViewState::default(), true).run(&[]).1;
        assert_eq!(idle.hit.len(), 2, "toolbar and the scale bar, no card");
        let answer = Frame::new(answered(), true).run(&[]).1;
        assert_eq!(answer.hit.len(), 3);
        let card = answer.hit[2];
        assert!(
            card.bottom() < window.y - MARGIN - 100.0,
            "a short answer, a short card: {card:?}"
        );
        assert!(answer.hit.iter().all(|r| !r.contains(bottom)));
        let passive = Frame::new(answered(), false).run(&[]).1;
        assert_eq!(passive.hit.len(), 2, "no scale bar outside focus mode");
    }

    #[test]
    fn earlier_turns_fold_and_unfold_on_click() {
        let mut state = answered();
        state.turns = Arc::new(vec![Turn { id: 7, ..turn(AskKind::Solve, "two pointers", None) }]);
        let f = Frame::new(state, true);
        assert_eq!(f.click("turn"), vec![Action::Expand(7)]);
        assert_eq!(f.click("clear"), vec![Action::Core(Command::Clear)], "New conversation");
        let passive = Frame::new(f.state.clone(), false).run(&[]).1;
        assert!(!passive.targets.iter().any(|(n, _)| *n == "turn"));
    }

    #[test]
    fn at_the_smallest_card_the_grip_stays_inside_the_window() {
        let mut state = answered();
        state.kind = Some(AskKind::Solve);
        state.show_question = true;
        state.question = Some("a long question that needs two lines in a narrow card, ".repeat(3));
        let mut f = Frame::new(state, true);
        let (w, h) = crate::config::CARD_MIN;
        f.card = vec2(w as f32, h as f32);
        let grip = f.target("grip");
        let window = window_size(f.card);
        let inside = window - vec2(MARGIN, MARGIN);
        assert!(grip.max.y <= inside.y && grip.max.x <= inside.x, "{grip:?} in {inside:?}");
    }

    #[test]
    fn the_toolbar_reports_its_width() {
        let mut state = ViewState::default();
        state.hotkeys =
            [("ask", "Ctrl+Alt+Space"), ("solve", "Ctrl+Alt+S"), ("record", "Ctrl+Alt+R")]
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect();
        let mut f = Frame::new(state, false);
        let normal = f.run(&[]).1.toolbar_width;
        assert!(normal > 300.0 && normal < 640.0, "{normal}");
        f.font = 22.0;
        let big = f.run(&[]).1.toolbar_width;
        assert!(big > 640.0, "a big font makes the toolbar wider than the default card: {big}");
    }

    #[test]
    fn the_window_holds_the_toolbar_scale_bar_and_card() {
        let expected = vec2(664.0, 12.0 + 56.0 + 8.0 + 44.0 + 8.0 + 420.0 + 12.0);
        assert_eq!(window_size(vec2(640.0, 420.0)), expected);
    }
}
