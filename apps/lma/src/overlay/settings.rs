//! The settings window: an ordinary window that takes the keyboard, unlike the overlay. Every
//! change is saved to `settings.toml` a moment after the last edit and sent to the core.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Color32, RichText};
use tokio::sync::mpsc;
use winit::window::Window;

use crate::config::{AnswerFormat, AnswerLanguage, AudioSource, Config, WaitFor};
use crate::i18n::Lang;
use crate::settings::Settings;

use super::Gpu;

/// Edits settle this long before they are saved and applied: typing in a text box should not
/// reload the speech model on every key.
const SETTLE: Duration = Duration::from_millis(900);
const MAX_TEXT: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    General,
    Answers,
    Models,
    Speech,
    Keys,
}

pub struct SettingsWindow {
    pub window: Arc<Window>,
    pub gpu: Gpu,
    pub ctx: egui::Context,
    pub egui_state: egui_winit::State,
    /// The config file alone; the window shows it with `settings` laid over.
    base: Config,
    settings: Settings,
    path: PathBuf,
    section: Section,
    changed_at: Option<Instant>,
    saved: bool,
    error: Option<String>,
    tx: mpsc::Sender<Settings>,
}

/// What a frame of the window asks the overlay to do.
pub enum Ask {
    Close,
    ResetView,
    ConfigureKeys,
}

impl SettingsWindow {
    pub fn new(
        window: Arc<Window>,
        gpu: Gpu,
        ctx: egui::Context,
        egui_state: egui_winit::State,
        base: Config,
        path: PathBuf,
        tx: mpsc::Sender<Settings>,
    ) -> Self {
        let settings = Settings::load(&path);
        Self {
            window,
            gpu,
            ctx,
            egui_state,
            base,
            settings,
            path,
            section: Section::General,
            changed_at: None,
            saved: true,
            error: None,
            tx,
        }
    }

    /// The config as LMA runs it now.
    pub fn effective(&self) -> Config {
        let mut cfg = self.base.clone();
        self.settings.apply(&mut cfg);
        cfg
    }

    /// Saves and applies once edits have settled; returns when to look again.
    pub fn settle(&mut self) -> Option<Instant> {
        let at = self.changed_at?;
        if at.elapsed() < SETTLE {
            return Some(at + SETTLE);
        }
        self.changed_at = None;
        self.save();
        None
    }

    /// Saves now, whatever is still settling.
    pub fn flush(&mut self) {
        if self.changed_at.take().is_some() {
            self.save();
        }
    }

    fn save(&mut self) {
        if let Err(e) = self.effective().validate() {
            self.error = Some(format!("{e:#}"));
            return;
        }
        match self.settings.save(&self.path) {
            Ok(()) => {
                self.saved = true;
                self.error = None;
                let _ = self.tx.try_send(self.settings.clone());
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
        self.window.request_redraw();
    }

    fn touch(&mut self) {
        self.changed_at = Some(Instant::now());
        self.saved = false;
    }

    pub fn draw(
        &mut self,
        ui: &mut egui::Ui,
        lang: Lang,
        hotkeys: &std::collections::BTreeMap<String, String>,
    ) -> Vec<Ask> {
        let mut asks = Vec::new();
        let ru = lang == Lang::Ru;
        let t = |r: &'static str, e: &'static str| if ru { r } else { e };
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            asks.push(Ask::Close);
        }
        egui::Panel::left("sections").resizable(false).exact_size(200.0).show_inside(ui, |ui| {
            ui.add_space(10.0);
            ui.heading("LMA");
            ui.add_space(10.0);
            for (s, label) in [
                (Section::General, t("Основное", "General")),
                (Section::Answers, t("Ответы и промпты", "Answers and prompts")),
                (Section::Models, t("Модели", "Models")),
                (Section::Speech, t("Распознавание", "Speech recognition")),
                (Section::Keys, t("Горячие клавиши", "Shortcuts")),
            ] {
                if ui.selectable_label(self.section == s, label).clicked() {
                    self.section = s;
                }
            }
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                ui.label(
                    RichText::new(format!(
                        "{} {}",
                        t("Версия", "Version"),
                        env!("CARGO_PKG_VERSION")
                    ))
                    .weak(),
                );
            });
        });
        egui::Panel::bottom("status").show_inside(ui, |ui| {
            ui.horizontal(|ui| {
                match (&self.error, self.saved) {
                    (Some(e), _) => ui.colored_label(Color32::from_rgb(255, 138, 128), e),
                    (None, true) => {
                        ui.label(RichText::new(t("Настройки сохранены", "Settings saved")).weak())
                    }
                    (None, false) => ui.label(RichText::new(t("Сохраняю…", "Saving…")).weak()),
                };
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(t("Esc — закрыть", "Esc to close")).weak());
                });
            });
        });
        egui::CentralPanel::default().show_inside(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.set_max_width(620.0);
                match self.section {
                    Section::General => self.general(ui, ru, &mut asks),
                    Section::Answers => self.answers(ui, ru),
                    Section::Models => self.models(ui, ru),
                    Section::Speech => self.speech(ui, ru),
                    Section::Keys => keys(ui, ru, hotkeys, &mut asks),
                }
            });
        });
        asks
    }

    fn general(&mut self, ui: &mut egui::Ui, ru: bool, asks: &mut Vec<Ask>) {
        let t = |r: &'static str, e: &'static str| if ru { r } else { e };
        let cfg = self.effective();
        ui.heading(t("Основное", "General"));
        ui.add_space(8.0);
        let mut lang = cfg.overlay.language.clone();
        ui.label(t("Язык интерфейса", "Interface language"));
        ui.horizontal(|ui| {
            for (v, label) in [("ru", "Русский"), ("en", "English")] {
                if ui.selectable_value(&mut lang, v.to_owned(), label).changed() {
                    self.settings.language = Some(lang.clone());
                    self.touch();
                }
            }
        });
        ui.add_space(8.0);
        let mut source = cfg.audio.source;
        let source_label = |s: AudioSource| match s {
            AudioSource::Both => t("Звук созвона и микрофон", "Call sound and microphone"),
            AudioSource::System => t("Только звук созвона", "Call sound only"),
            AudioSource::Mic => t("Только микрофон", "Microphone only"),
        };
        ui.label(t("Источник звука", "Audio source"));
        egui::ComboBox::from_id_salt("source")
            .selected_text(source_label(source))
            .width(320.0)
            .show_ui(ui, |ui| {
                for s in [AudioSource::Both, AudioSource::System, AudioSource::Mic] {
                    ui.selectable_value(&mut source, s, source_label(s));
                }
            });
        if source != cfg.audio.source {
            self.settings.source = Some(source);
            self.touch();
        }
        if cfg.audio.mode == crate::config::AudioMode::VirtualSink {
            ui.label(
                RichText::new(t(
                    "В режиме virtual-sink слышно всё вместе; источник не выбирается.",
                    "In virtual-sink mode everything is one stream; the source cannot be chosen.",
                ))
                .weak(),
            );
        }
        ui.add_space(8.0);
        let mut secs = cfg.llm.context_secs;
        let secs_label = |s: u32| match s {
            0 => t("Весь созвон", "The whole meeting").to_owned(),
            s if s < 60 => format!("{s} {}", t("секунд", "seconds")),
            s => format!("{} {}", s / 60, t("мин", "min")),
        };
        ui.label(t("Сколько разговора брать для подсказки", "How much of the meeting a hint gets"));
        egui::ComboBox::from_id_salt("context")
            .selected_text(secs_label(secs))
            .width(320.0)
            .show_ui(ui, |ui| {
                for s in [30, 60, 120, 300, 600, 0] {
                    ui.selectable_value(&mut secs, s, secs_label(s));
                }
            });
        if secs != cfg.llm.context_secs {
            self.settings.context_secs = Some(secs);
            self.touch();
        }
        ui.label(
            RichText::new(t(
                "Меньше — быстрее и дешевле, больше — модель лучше понимает контекст.",
                "Less is faster and cheaper; more gives the model the context.",
            ))
            .weak(),
        );
        ui.add_space(8.0);
        let mut remember = cfg.llm.remember;
        if ui
            .checkbox(
                &mut remember,
                t(
                    "Помнить прошлые вопросы до «Нового разговора»",
                    "Remember earlier questions until New conversation",
                ),
            )
            .changed()
        {
            self.settings.remember = Some(remember);
            self.touch();
        }
        let mut shot = cfg.llm.screenshot;
        if ui
            .checkbox(
                &mut shot,
                t("Прикладывать скриншот к подсказке", "Attach a screenshot to hints"),
            )
            .changed()
        {
            self.settings.screenshot = Some(shot);
            self.touch();
        }
        ui.add_space(8.0);
        let lines_label = t("Строк субтитров на панели", "Subtitle lines on the panel");
        let mut lines = cfg.overlay.subtitle_lines;
        ui.horizontal(|ui| {
            ui.label(lines_label);
            for n in [0, 2, 4] {
                ui.selectable_value(&mut lines, n, n.to_string());
            }
        });
        if lines != cfg.overlay.subtitle_lines {
            self.settings.subtitle_lines = Some(lines);
            self.touch();
        }
        ui.add_space(12.0);
        if ui
            .button(t(
                "Вернуть панель на место и к исходному размеру",
                "Put the panel back to its place and size",
            ))
            .clicked()
        {
            asks.push(Ask::ResetView);
        }
        ui.add_space(12.0);
        ui.label(
            RichText::new(t(
                "Страница для телефона: адрес показывает `lma url`.",
                "Phone page: `lma url` prints its address.",
            ))
            .weak(),
        );
    }

    fn answers(&mut self, ui: &mut egui::Ui, ru: bool) {
        let t = |r: &'static str, e: &'static str| if ru { r } else { e };
        let cfg = self.effective();
        ui.heading(t("Ответы и промпты", "Answers and prompts"));
        ui.add_space(8.0);
        let mut al = cfg.llm.answer_language;
        let al_label = |a: AnswerLanguage| match a {
            AnswerLanguage::Auto => t("Как в разговоре", "As in the meeting"),
            AnswerLanguage::Ru => "Русский",
            AnswerLanguage::En => "English",
        };
        ui.label(t("Язык ответов", "Answer language"));
        egui::ComboBox::from_id_salt("answer_language")
            .selected_text(al_label(al))
            .width(320.0)
            .show_ui(ui, |ui| {
                for a in [AnswerLanguage::Auto, AnswerLanguage::Ru, AnswerLanguage::En] {
                    ui.selectable_value(&mut al, a, al_label(a));
                }
            });
        if al != cfg.llm.answer_language {
            self.settings.answer_language = Some(al);
            self.touch();
        }
        ui.add_space(8.0);
        let mut af = cfg.llm.answer_format;
        let af_label = |a: AnswerFormat| match a {
            AnswerFormat::Brief => t("Краткие тезисы", "Short points"),
            AnswerFormat::Natural => {
                t("Естественный ответ, чтобы сказать вслух", "Natural, to say out loud")
            }
            AnswerFormat::Prompt => t("Как в промпте ниже", "As the prompt below says"),
        };
        ui.label(t("Формат ответа", "Answer format"));
        egui::ComboBox::from_id_salt("answer_format")
            .selected_text(af_label(af))
            .width(320.0)
            .show_ui(ui, |ui| {
                for a in [AnswerFormat::Brief, AnswerFormat::Natural, AnswerFormat::Prompt] {
                    ui.selectable_value(&mut af, a, af_label(a));
                }
            });
        if af != cfg.llm.answer_format {
            self.settings.answer_format = Some(af);
            self.touch();
        }
        ui.add_space(8.0);
        ui.label(t("Язык кода", "Code language"));
        let mut code = cfg.llm.code_language.clone();
        let hint = t("Пусто — модель выберет по задаче", "Empty: the model picks from the task");
        if ui
            .add(egui::TextEdit::singleline(&mut code).hint_text(hint).desired_width(320.0))
            .changed()
        {
            self.settings.code_language = Some(code);
            self.touch();
        }
        ui.add_space(8.0);
        let about_hint = t(
            "Например: я backend на Go, 5 лет опыта; отвечай коротко, примеры на Go",
            "For example: backend on Go, 5 years; answer briefly with Go examples",
        );
        if let Some(v) = text_area(
            ui,
            ru,
            t("О себе и как отвечать", "About me and how to answer"),
            &cfg.llm.about,
            about_hint,
            self.settings.about.is_some(),
        ) {
            self.settings.about = v;
            self.touch();
        }
        ui.add_space(8.0);
        if let Some(v) = text_area(
            ui,
            ru,
            t("Что делает «Решить»", "What Solve asks for"),
            &cfg.llm.solve_task,
            "",
            self.settings.solve_task.is_some(),
        ) {
            self.settings.solve_task = v;
            self.touch();
        }
    }

    fn models(&mut self, ui: &mut egui::Ui, ru: bool) {
        let t = |r: &'static str, e: &'static str| if ru { r } else { e };
        let cfg = self.effective();
        ui.heading(t("Модели", "Models"));
        ui.label(RichText::new(t("Пробуются сверху вниз: без ключа или при сбое до первого слова берётся следующая. Ключи только из переменных окружения.", "Tried top to bottom: one without a key, or failing before its first word, hands over to the next. Keys come from environment variables only.")).weak());
        ui.add_space(8.0);
        let mut order: Vec<String> = match cfg.ordered_providers() {
            Ok(p) => p.into_iter().map(|p| p.name).collect(),
            Err(_) => cfg.llm.providers.iter().map(|p| p.name.clone()).collect(),
        };
        let mut moved = None;
        egui::Grid::new("providers").num_columns(5).spacing([10.0, 8.0]).show(ui, |ui| {
            for (i, name) in order.iter().enumerate() {
                let Some(p) = cfg.llm.providers.iter().find(|p| &p.name == name) else { continue };
                ui.label(format!("{}", i + 1));
                ui.label(&p.name);
                let mut model = p.model.clone();
                if ui.add(egui::TextEdit::singleline(&mut model).desired_width(220.0)).changed() {
                    self.settings.models.insert(p.name.clone(), model);
                    self.touch();
                }
                let key = match &p.api_key_env {
                    None => (t("ключ не нужен", "no key needed").to_owned(), true),
                    Some(var) if std::env::var_os(var).is_some() => {
                        (t("ключ есть", "key set").to_owned(), true)
                    }
                    Some(var) => (format!("{} {var}", t("нет", "no")), false),
                };
                ui.colored_label(
                    if key.1 { Color32::from_rgb(121, 199, 132) } else { Color32::GRAY },
                    key.0,
                );
                ui.horizontal(|ui| {
                    if ui.add_enabled(i > 0, egui::Button::new("↑")).clicked() {
                        moved = Some((i, i - 1));
                    }
                    if ui.add_enabled(i + 1 < order.len(), egui::Button::new("↓")).clicked() {
                        moved = Some((i, i + 1));
                    }
                });
                ui.end_row();
            }
        });
        if let Some((a, b)) = moved {
            order.swap(a, b);
            self.settings.order = Some(order);
            self.touch();
        }
    }

    fn speech(&mut self, ui: &mut egui::Ui, ru: bool) {
        let t = |r: &'static str, e: &'static str| if ru { r } else { e };
        let cfg = self.effective();
        ui.heading(t("Распознавание", "Speech recognition"));
        ui.add_space(8.0);
        let mut engines = vec![(
            "placeholder",
            t("Без распознавания (только метки речи)", "None (speech markers only)"),
        )];
        if cfg!(feature = "sherpa") {
            engines.push((
                "parakeet",
                t(
                    "Parakeet v3 — русский и английский, процессор",
                    "Parakeet v3: Russian and English, CPU",
                ),
            ));
            engines.push((
                "gigaam",
                t("GigaAM v3 — только русский, процессор", "GigaAM v3: Russian only, CPU"),
            ));
        }
        if cfg!(feature = "whisper") {
            engines.push((
                "whisper",
                t("Whisper large-v3-turbo — видеокарта", "Whisper large-v3-turbo: GPU"),
            ));
        }
        if cfg!(all(feature = "whisper", feature = "sherpa")) {
            engines.push((
                "hybrid",
                t(
                    "Гибрид — сразу черновик Parakeet, следом точный Whisper",
                    "Hybrid: Parakeet's draft at once, then Whisper's accurate text",
                ),
            ));
        }
        let mut engine = cfg.stt.engine.clone();
        let label = |e: &str| {
            engines.iter().find(|(k, _)| *k == e).map_or(e.to_owned(), |(_, l)| (*l).to_owned())
        };
        ui.label(t("Движок", "Engine"));
        egui::ComboBox::from_id_salt("engine").selected_text(label(&engine)).width(380.0).show_ui(
            ui,
            |ui| {
                for (k, l) in &engines {
                    ui.selectable_value(&mut engine, (*k).to_owned(), *l);
                }
            },
        );
        if engine != cfg.stt.engine {
            self.settings.engine = Some(engine.clone());
            self.touch();
        }
        if engine != "placeholder" {
            let mut probe = cfg.stt.clone();
            probe.engine = engine.clone();
            let (fin, draft) = crate::stt::passes(&probe);
            for pass in std::iter::once(fin).chain(draft) {
                let path = crate::stt::model_path(&pass);
                if !path.exists() {
                    ui.colored_label(
                        Color32::from_rgb(240, 179, 91),
                        format!("{} {}", t("Нет модели:", "Model missing:"), path.display()),
                    );
                }
            }
        }
        if engine == "hybrid" {
            ui.add_space(8.0);
            ui.label(t("С каким текстом отправлять подсказку", "Which text a Hint goes with"));
            let mut wait = cfg.llm.wait_for;
            for (w, label, note) in [
                (
                    WaitFor::Final,
                    t("Ждать точную версию", "Wait for the accurate text"),
                    t(
                        "Один запрос, термины верные; ответ начнётся до секунды позже.",
                        "One request with the right terms; the answer may start up to a second later.",
                    ),
                ),
                (
                    WaitFor::Draft,
                    t("Только черновик", "Draft only"),
                    t(
                        "Сразу, но термины могут быть услышаны неверно.",
                        "At once, but terms may be misheard.",
                    ),
                ),
                (
                    WaitFor::Speculate,
                    t("Быстро, с уточнением", "Fast, then corrected"),
                    t(
                        "Сразу по черновику; если Whisper поправил термин до начала ответа — \
                         запрос повторяется. Иногда два запроса вместо одного.",
                        "At once from the draft, asked again if Whisper corrects a term before \
                         the answer begins. Sometimes two requests instead of one.",
                    ),
                ),
            ] {
                ui.radio_value(&mut wait, w, label);
                ui.label(RichText::new(note).weak());
            }
            if wait != cfg.llm.wait_for {
                self.settings.wait_for = Some(wait);
                self.touch();
            }
            ui.add_space(4.0);
            let mut show = cfg.stt.show_drafts;
            if ui
                .checkbox(
                    &mut show,
                    t("Показывать черновик в субтитрах", "Show the draft in subtitles"),
                )
                .changed()
            {
                self.settings.show_drafts = Some(show);
                self.touch();
            }
            ui.label(
                RichText::new(t(
                    "Черновик бледнее; через секунду его сменяет точный текст.",
                    "The draft is fainter; the accurate text replaces it a second later.",
                ))
                .weak(),
            );
        }
        ui.add_space(8.0);
        let mut sl = cfg.stt.language.clone();
        let sl_label = |s: &str| match s {
            "ru" => "Русский",
            "en" => "English",
            _ => t("Авто: русский или английский", "Auto: Russian or English"),
        };
        ui.label(t("Язык речи", "Speech language"));
        egui::ComboBox::from_id_salt("speech_language")
            .selected_text(sl_label(&sl))
            .width(320.0)
            .show_ui(ui, |ui| {
                for s in ["auto", "ru", "en"] {
                    ui.selectable_value(&mut sl, s.to_owned(), sl_label(s));
                }
            });
        if sl != cfg.stt.language {
            self.settings.speech_language = Some(sl);
            self.touch();
        }
        ui.label(
            RichText::new(t(
                "Язык и словари сейчас учитывает только Whisper.",
                "Only Whisper uses the language and the term lists for now.",
            ))
            .weak(),
        );
        ui.add_space(8.0);
        ui.label(t("Словари терминов", "Term lists"));
        let mut dicts = cfg.stt.dictionaries.clone();
        ui.horizontal(|ui| {
            for (k, l) in [("it", "IT"), ("med", t("Медицина", "Medicine"))] {
                let mut on = dicts.iter().any(|d| d == k);
                if ui.checkbox(&mut on, l).changed() {
                    dicts.retain(|d| d != k);
                    if on {
                        dicts.push(k.to_owned());
                    }
                }
            }
        });
        if dicts != cfg.stt.dictionaries {
            self.settings.dictionaries = Some(dicts);
            self.touch();
        }
        ui.add_space(8.0);
        let words_hint = t(
            "Названия проектов, фамилии, аббревиатуры — через запятую",
            "Project names, surnames, abbreviations, comma separated",
        );
        if let Some(v) = text_area(
            ui,
            ru,
            t("Свои слова", "Own words"),
            &cfg.stt.words,
            words_hint,
            self.settings.words.is_some(),
        ) {
            self.settings.words = v;
            self.touch();
        }
        ui.add_space(8.0);
        ui.label(
            RichText::new(t(
                "Я — микрофон, Собеседник — звук созвона.",
                "Me is the microphone, They is the call's sound.",
            ))
            .weak(),
        );
    }
}

/// A multi-line field with a character count and a "default" link; returns the new override
/// (`None` back to the config) when something changed.
fn text_area(
    ui: &mut egui::Ui,
    ru: bool,
    label: &str,
    value: &str,
    hint: &str,
    overridden: bool,
) -> Option<Option<String>> {
    let mut out = None;
    ui.label(label);
    let mut text = value.to_owned();
    let edit = egui::TextEdit::multiline(&mut text)
        .hint_text(hint)
        .desired_rows(5)
        .desired_width(f32::INFINITY);
    if ui.add(edit).changed() {
        text.truncate(text.char_indices().nth(MAX_TEXT).map_or(text.len(), |(i, _)| i));
        out = Some(Some(text.clone()));
    }
    ui.horizontal(|ui| {
        let default = if ru { "По умолчанию" } else { "Default" };
        if ui.add_enabled(overridden, egui::Button::new(default).small()).clicked() {
            out = Some(None);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(format!("{} / {MAX_TEXT}", text.chars().count())).weak());
        });
    });
    out
}

fn keys(
    ui: &mut egui::Ui,
    ru: bool,
    hotkeys: &std::collections::BTreeMap<String, String>,
    asks: &mut Vec<Ask>,
) {
    let t = |r: &'static str, e: &'static str| if ru { r } else { e };
    ui.heading(t("Горячие клавиши", "Shortcuts"));
    ui.label(
        RichText::new(t(
            "Сочетания назначает GNOME. Кнопка ниже открывает его окно, где их можно поменять.",
            "GNOME assigns the shortcuts. The button below opens its window to change them.",
        ))
        .weak(),
    );
    ui.add_space(8.0);
    let rows = [
        ("ask", t("Подсказка", "Hint")),
        ("solve", t("Решить", "Solve")),
        ("record", t("Запись / пауза", "Record / pause")),
        ("toggle", t("Показать / скрыть", "Show / hide")),
        ("focus", t("Фокус (клики по панели)", "Focus (clicks on the panel)")),
        ("clear", t("Новый разговор", "New conversation")),
        ("settings", t("Настройки", "Settings")),
        ("zoom_in", t("Масштаб больше", "Zoom in")),
        ("zoom_out", t("Масштаб меньше", "Zoom out")),
        ("opacity_up", t("Плотнее", "More opaque")),
        ("opacity_down", t("Прозрачнее", "More transparent")),
    ];
    egui::Grid::new("keys").num_columns(2).spacing([24.0, 8.0]).show(ui, |ui| {
        for (id, label) in rows {
            ui.label(label);
            let key = hotkeys.get(id).map_or(t("не назначено", "not set"), String::as_str);
            ui.label(RichText::new(key).monospace());
            ui.end_row();
        }
    });
    ui.add_space(12.0);
    if ui.button(t("Изменить сочетания в GNOME", "Change shortcuts in GNOME")).clicked()
    {
        asks.push(Ask::ConfigureKeys);
    }
}
