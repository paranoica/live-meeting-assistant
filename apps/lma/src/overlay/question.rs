//! A small window to type a question to the model: it takes the keyboard, which the overlay
//! never does. Enter sends, Escape closes.

use std::sync::Arc;

use egui::RichText;
use winit::window::Window;

use super::Gpu;

pub struct QuestionWindow {
    pub window: Arc<Window>,
    pub gpu: Gpu,
    pub ctx: egui::Context,
    pub egui_state: egui_winit::State,
    text: String,
    /// The text box is given the keyboard once, when the window opens.
    focused: bool,
}

pub enum Done {
    Send(String),
    Close,
}

impl QuestionWindow {
    pub fn new(
        window: Arc<Window>,
        gpu: Gpu,
        ctx: egui::Context,
        egui_state: egui_winit::State,
    ) -> Self {
        Self { window, gpu, ctx, egui_state, text: String::new(), focused: false }
    }

    pub fn draw(&mut self, ui: &mut egui::Ui, ru: bool) -> Option<Done> {
        let t = |r: &'static str, e: &'static str| if ru { r } else { e };
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            return Some(Done::Close);
        }
        let mut done = None;
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.label(
                RichText::new(t(
                    "Вопрос модели: разговор и документы пойдут как контекст. Enter — спросить, Esc — закрыть.",
                    "Ask the model: the meeting and documents go along as context. Enter asks, Esc closes.",
                ))
                .weak(),
            );
            ui.add_space(6.0);
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.text)
                    .hint_text(t("Например: как объяснить CAP-теорему простыми словами?", "For example: how to explain the CAP theorem simply?"))
                    .char_limit(crate::control::QUESTION_CHARS)
                    .desired_width(f32::INFINITY),
            );
            if !self.focused {
                edit.request_focus();
                self.focused = true;
            }
            let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if entered && !self.text.trim().is_empty() {
                done = Some(Done::Send(std::mem::take(&mut self.text)));
            }
        });
        done
    }
}
