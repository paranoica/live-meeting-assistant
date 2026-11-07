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
    Setup,
    General,
    Answers,
    Models,
    Speech,
    Keys,
    History,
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
    /// The local model server, asked once the Models section is opened.
    ollama: Option<crate::local::Ollama>,
    /// A model name typed in to pull.
    custom_model: String,
    /// A model to switch to once its download has succeeded.
    pending_model: Option<String>,
    /// Keys being typed in, by variable name; cleared once handed to the keyring.
    key_input: std::collections::HashMap<String, String>,
    saver: crate::keys::Saver,
    /// How the last keyring call went.
    key_note: Option<Result<String, String>>,
    /// Bumped on every save or removal, so a key field starts without the old one's undo.
    key_round: u32,
    importer: crate::context::Importer,
    /// How the last document import went.
    doc_note: Option<crate::context::Outcome>,
    /// A path typed in when the file chooser is not there.
    doc_path: String,
    /// Each document's file name and length, read again after an import or removal.
    doc_status: Option<Vec<Option<(String, usize)>>>,
    /// The name being typed for a new profile.
    new_profile: Option<String>,
    /// The meetings on record, read when History is opened.
    past: Option<Vec<crate::session::Past>>,
    /// The meeting whose delete button was pressed once.
    confirm_delete: Option<String>,
    /// Kept by the overlay, so a download goes on with the window closed.
    downloader: crate::setup::Downloader,
    commands: mpsc::Sender<crate::control::Command>,
    /// A running `lma retranscribe`: the session name and the child.
    retranscribing: Option<(String, std::process::Child)>,
    /// How granting the screenshot permission went.
    shot_note: std::sync::Arc<std::sync::Mutex<Option<Result<(), String>>>>,
    /// The system checks, made when Setup is first drawn.
    checks: Arc<std::sync::Mutex<Option<Vec<crate::setup::Check>>>>,
    checks_asked: bool,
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
        link: &super::SettingsLink,
        downloader: crate::setup::Downloader,
        commands: mpsc::Sender<crate::control::Command>,
    ) -> Self {
        let (base, path, tx) = (link.base.clone(), link.path.clone(), link.tx.clone());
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
            ollama: None,
            custom_model: String::new(),
            pending_model: None,
            key_input: std::collections::HashMap::new(),
            saver: crate::keys::Saver::default(),
            key_note: None,
            key_round: 0,
            importer: crate::context::Importer::default(),
            doc_note: None,
            doc_path: String::new(),
            doc_status: None,
            new_profile: None,
            past: None,
            confirm_delete: None,
            downloader,
            commands,
            shot_note: Default::default(),
            checks: Arc::default(),
            checks_asked: false,
            retranscribing: None,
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
        if let Some(outcome) = self.importer.last.lock().expect("import outcome lock").take() {
            // Core reads the documents again whenever settings come.
            if matches!(outcome.1, Ok(Some(_))) {
                let _ = self.tx.try_send(self.settings.clone());
            }
            self.doc_note = Some(outcome);
            self.doc_status = None;
        }
        egui::Panel::left("sections").resizable(false).exact_size(200.0).show_inside(ui, |ui| {
            ui.add_space(10.0);
            ui.heading("LMA");
            ui.add_space(10.0);
            for (s, label) in [
                (Section::Setup, t("Установка", "Setup")),
                (Section::General, t("Основное", "General")),
                (Section::Answers, t("Ответы и промпты", "Answers and prompts")),
                (Section::Models, t("Модели", "Models")),
                (Section::Speech, t("Распознавание", "Speech recognition")),
                (Section::Keys, t("Горячие клавиши", "Shortcuts")),
                (Section::History, t("История", "History")),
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
            // A floating bar would cover the right edge of the text boxes.
            ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.set_max_width(620.0);
                match self.section {
                    Section::General => self.general(ui, ru, &mut asks),
                    Section::Answers => self.answers(ui, ru),
                    Section::Models => self.models(ui, ru),
                    Section::Speech => self.speech(ui, ru),
                    Section::Keys => keys(ui, ru, hotkeys, &mut asks),
                    Section::History => self.history(ui, ru),
                    Section::Setup => self.setup(ui, ru),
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
        let mut save = cfg.session.save;
        if ui
            .checkbox(
                &mut save,
                t(
                    "Сохранять историю созвонов (раздел «История»)",
                    "Keep a record of each meeting (History)",
                ),
            )
            .changed()
        {
            self.settings.save_sessions = Some(save);
            self.touch();
        }
        let mut sound = cfg.session.sound;
        if ui
            .add_enabled(
                save,
                egui::Checkbox::new(&mut sound, t("…и записывать звук", "…and record the sound")),
            )
            .changed()
        {
            self.settings.record_sound = Some(sound);
            self.touch();
        }
        if save && sound {
            ui.label(
                RichText::new(t(
                    "~115 МБ в час на канал. Запись звонка во многих странах требует согласия собеседника.",
                    "~115 MB an hour a channel. Recording a call needs the other side's consent in many countries.",
                ))
                .weak(),
            );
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
        self.profiles(ui, ru);
        ui.add_space(8.0);
        let mut preset = cfg.llm.preset.clone();
        let name = |p: &crate::presets::Preset| if ru { p.ru } else { p.en };
        ui.label(t("Тип звонка", "Kind of call"));
        egui::ComboBox::from_id_salt("preset")
            .selected_text(name(crate::presets::get(&preset)))
            .width(320.0)
            .show_ui(ui, |ui| {
                for p in crate::presets::PRESETS {
                    ui.selectable_value(&mut preset, p.id.to_owned(), name(p));
                }
            });
        if preset != cfg.llm.preset {
            self.settings.answers_mut().preset = Some(preset.clone());
            self.touch();
        }
        let chosen = crate::presets::get(&preset);
        ui.label(RichText::new(if ru { chosen.about_ru } else { chosen.about_en }).weak());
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
            self.settings.answers_mut().answer_language = Some(al);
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
            self.settings.answers_mut().answer_format = Some(af);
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
            self.settings.answers_mut().code_language = Some(code);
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
            self.settings.answers().about.is_some(),
        ) {
            self.settings.answers_mut().about = v;
            self.touch();
        }
        ui.add_space(12.0);
        self.documents(ui, ru);
        ui.add_space(12.0);
        if let Some(v) = text_area(
            ui,
            ru,
            t("Что делает «Решить»", "What Solve asks for"),
            cfg.llm.solve_task(),
            "",
            self.settings.answers().solve_task.is_some(),
        ) {
            self.settings.answers_mut().solve_task = v;
            self.touch();
        }
    }

    /// The profile in use, a new one, or deleting the one in use.
    fn profiles(&mut self, ui: &mut egui::Ui, ru: bool) {
        let t = |r: &'static str, e: &'static str| if ru { r } else { e };
        let current = self.settings.profile.clone();
        let names: Vec<String> = self.settings.profiles.keys().cloned().collect();
        let shown = current.clone().unwrap_or_else(|| t("Основной", "Default").to_owned());
        let mut chosen = current.clone();
        let mut delete = false;
        ui.label(t("Профиль", "Profile"));
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("profile").selected_text(shown).width(240.0).show_ui(
                ui,
                |ui| {
                    ui.selectable_value(&mut chosen, None, t("Основной", "Default"));
                    for n in &names {
                        ui.selectable_value(&mut chosen, Some(n.clone()), n);
                    }
                },
            );
            if ui.button(t("Новый…", "New…")).clicked() {
                self.new_profile = Some(String::new());
            }
            if current.is_some() && ui.small_button(t("удалить", "delete")).clicked() {
                delete = true;
            }
        });
        if delete && let Some(name) = &current {
            // Its documents are copies LMA made; the files they came from stay where they were.
            // Never the store itself, which holds the default profile's and every other one's.
            let dir = crate::context::dir_for(name);
            if dir != crate::context::dir() {
                let _ = std::fs::remove_dir_all(dir);
            }
            self.settings.remove_profile();
            self.doc_status = None;
            self.touch();
        } else if chosen != current {
            self.settings.profile = chosen;
            self.doc_status = None;
            self.touch();
        }
        if let Some(name) = self.new_profile.as_mut() {
            let (mut create, mut cancel) = (false, false);
            ui.horizontal(|ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(name)
                        .hint_text(t("Например: Яндекс, backend", "For example: Acme, backend"))
                        .char_limit(crate::settings::PROFILE_NAME_CHARS)
                        .desired_width(240.0),
                );
                create = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                create |= ui.button(t("Создать", "Create")).clicked();
                cancel = ui.small_button(t("отмена", "cancel")).clicked();
            });
            if create {
                let name = name.clone();
                if self.settings.add_profile(&name).is_some() {
                    self.new_profile = None;
                    self.doc_status = None;
                    self.touch();
                } else {
                    self.error = Some(
                        t(
                            "Имя профиля пустое, длиннее 40 символов или уже занято",
                            "The profile name is empty, longer than 40 characters or taken",
                        )
                        .to_owned(),
                    );
                }
            }
            if cancel {
                self.new_profile = None;
            }
        }
        ui.label(
            RichText::new(t(
                "У профиля свои тип звонка, «О себе», языки и документы; что в нём не задано, берётся из основного.",
                "A profile has its own kind of call, About, languages and documents; what it leaves unset comes from the default one.",
            ))
            .weak(),
        );
    }

    fn documents(&mut self, ui: &mut egui::Ui, ru: bool) {
        use crate::context::Doc;
        let t = |r: &'static str, e: &'static str| if ru { r } else { e };
        ui.label(RichText::new(t("Документы для подсказок", "Documents for hints")).strong());
        ui.label(
            RichText::new(t(
                "PDF, Markdown или текст. LMA берёт из файла текст и хранит его у себя: файл потом можно переместить или удалить.",
                "PDF, Markdown or text. LMA keeps the text of the file, so the file itself can move or go.",
            ))
            .weak(),
        );
        let profile = self.settings.profile.clone().unwrap_or_default();
        let dir = crate::context::dir_for(&profile);
        let base = crate::context::dir();
        let busy = self.importer.busy.load(std::sync::atomic::Ordering::SeqCst);
        let redraw = {
            let window = Arc::downgrade(&self.window);
            move || {
                if let Some(w) = window.upgrade() {
                    w.request_redraw();
                }
            }
        };
        let local = crate::app::Budget::local(crate::local::DEFAULT_WINDOW).docs;
        let mut cut = false;
        egui::Grid::new("documents").num_columns(3).spacing([12.0, 6.0]).show(ui, |ui| {
            for doc in Doc::ALL {
                let (name, title) = match doc {
                    Doc::Cv => (t("CV, резюме", "CV"), t("CV для LMA", "CV for LMA")),
                    Doc::Client => (
                        t("Клиент и продукт", "Client and product"),
                        t("О клиенте и продукте для LMA", "Client and product for LMA"),
                    ),
                };
                ui.label(name);
                let status = self.doc_status.get_or_insert_with(|| {
                    Doc::ALL.iter().map(|&d| crate::context::status(&dir, d)).collect()
                })[Doc::ALL.iter().position(|&d| d == doc).unwrap_or(0)]
                .clone();
                match &status {
                    Some((file, chars)) => {
                        let file =
                            if file.is_empty() { t("загружен", "loaded") } else { file };
                        ui.label(format!("{file} · {chars} {}", t("симв.", "chars")));
                        cut |= *chars > local;
                    }
                    // A profile without its own document uses the default profile's.
                    None => {
                        match crate::context::status(&base, doc).filter(|_| !profile.is_empty()) {
                            Some((file, chars)) => {
                                ui.label(
                                    RichText::new(format!(
                                        "{} {file} · {chars} {}",
                                        t("из основного:", "from the default:"),
                                        t("симв.", "chars")
                                    ))
                                    .weak(),
                                );
                                cut |= chars > local;
                            }
                            None => {
                                ui.label(RichText::new(t("нет", "none")).weak());
                            }
                        }
                    }
                }
                ui.horizontal(|ui| {
                    let pick = if !self.doc_path.trim().is_empty() {
                        t("Загрузить по пути", "Load from the path")
                    } else if status.is_some() {
                        t("Заменить…", "Replace…")
                    } else {
                        t("Выбрать файл…", "Choose a file…")
                    };
                    if ui.add_enabled(!busy, egui::Button::new(pick)).clicked() {
                        let typed = self.doc_path.trim();
                        let path = match (typed.strip_prefix("~/"), std::env::var_os("HOME")) {
                            _ if typed.is_empty() => None,
                            (Some(rest), Some(home)) => Some(PathBuf::from(home).join(rest)),
                            _ => Some(PathBuf::from(typed)),
                        };
                        // Used once: the next button should not take it for its own document.
                        self.doc_path.clear();
                        self.importer.import(
                            dir.clone(),
                            doc,
                            path,
                            title.to_owned(),
                            redraw.clone(),
                        );
                    }
                    let remove = egui::Button::new(t("убрать", "remove")).small();
                    if status.is_some() && ui.add_enabled(!busy, remove).clicked() {
                        let outcome = crate::context::remove(&dir, doc)
                            .map(|()| None)
                            .map_err(|e| format!("{e:#}"));
                        self.doc_note = Some((doc, outcome));
                        self.doc_status = None;
                        let _ = self.tx.try_send(self.settings.clone());
                    }
                });
                ui.end_row();
            }
        });
        let failed = matches!(&self.doc_note, Some((_, Err(_))));
        match &self.doc_note {
            Some((_, Err(e))) => {
                ui.colored_label(Color32::from_rgb(255, 138, 128), e);
            }
            Some((_, Ok(Some(chars)))) => {
                ui.colored_label(
                    Color32::from_rgb(121, 199, 132),
                    format!("{} {chars} {}", t("Загружено:", "Imported:"), t("симв.", "chars")),
                );
            }
            _ => {}
        }
        // Without a file chooser, or after it failed, a path can be typed instead.
        if failed || !self.doc_path.is_empty() {
            ui.horizontal(|ui| {
                ui.label(t("Путь к файлу", "File path"));
                ui.add(
                    egui::TextEdit::singleline(&mut self.doc_path)
                        .hint_text("~/Documents/cv.pdf")
                        .desired_width(320.0),
                );
            });
        }
        if cut && crate::app::local_model(&self.effective()).is_some() {
            ui.label(
                RichText::new(format!(
                    "{} {} {}",
                    t("Локальной модели уходят первые ~", "A local model gets the first ~"),
                    local,
                    t(
                        "символов каждого документа: иначе не влезет разговор.",
                        "characters of each document, or the meeting would not fit.",
                    )
                ))
                .weak(),
            );
        }
    }

    pub fn show_setup(&mut self) {
        self.section = Section::Setup;
        self.window.request_redraw();
    }

    fn setup(&mut self, ui: &mut egui::Ui, ru: bool) {
        use crate::setup::{MODELS, Need};
        let t = |r: &'static str, e: &'static str| if ru { r } else { e };
        ui.heading(t("Установка", "Setup"));
        ui.label(
            RichText::new(t(
                "Модели распознавания речи и то, на что LMA опирается. Чего-то нет — LMA работает с тем, что есть.",
                "Speech models and what LMA leans on. With something missing, LMA works with what is there.",
            ))
            .weak(),
        );
        ui.add_space(8.0);
        let dir = crate::setup::models_dir();
        let state = self.downloader.state.lock().expect("setup lock").clone();
        let green = Color32::from_rgb(121, 199, 132);
        egui::Grid::new("models").num_columns(3).spacing([12.0, 6.0]).show(ui, |ui| {
            for m in MODELS {
                if crate::setup::installed(&dir, m) {
                    ui.colored_label(green, t("есть", "here"));
                } else {
                    ui.label(RichText::new(t("нет", "missing")).weak());
                }
                ui.label(if ru { m.what_ru } else { m.what_en });
                let mut note = if m.bytes >= 1 << 20 {
                    format!("{} {}", m.bytes >> 20, t("МБ", "MB"))
                } else {
                    format!("{} {}", m.bytes.div_ceil(1024), t("КБ", "KB"))
                };
                if m.need == Need::Required {
                    note.push_str(t(", нужна", ", needed"));
                }
                match state.now {
                    Some((name, done, total)) if name == m.name => {
                        ui.add(
                            egui::ProgressBar::new(done as f32 / total.max(1) as f32)
                                .desired_width(160.0)
                                .show_percentage(),
                        );
                    }
                    _ => {
                        ui.label(RichText::new(note).weak());
                    }
                }
                ui.end_row();
            }
        });
        ui.add_space(6.0);
        let missing = MODELS.iter().filter(|m| !crate::setup::installed(&dir, m)).count();
        let redraw = {
            let window = Arc::downgrade(&self.window);
            move || {
                if let Some(w) = window.upgrade() {
                    w.request_redraw();
                }
            }
        };
        if state.running {
            ui.label(RichText::new(t("Скачиваю…", "Downloading…")).weak());
        } else if missing > 0 {
            if ui.button(t("Скачать недостающее", "Download what is missing")).clicked()
            {
                let commands = self.commands.clone();
                self.downloader.start(redraw.clone(), move || {
                    let _ = commands.try_send(crate::control::Command::ReloadSpeech);
                });
            }
            ui.label(
                RichText::new(t(
                    "Оборванная загрузка продолжится с того же места.",
                    "A broken download goes on from where it stopped.",
                ))
                .weak(),
            );
        } else {
            ui.colored_label(green, t("Все модели на месте.", "Every model is in place."));
        }
        for e in &state.failed {
            ui.colored_label(Color32::from_rgb(255, 138, 128), e);
        }
        ui.add_space(12.0);
        ui.label(RichText::new(t("Система", "System")).strong());
        // Made once per window, off this thread: one of them waits for a child process.
        if !self.checks_asked {
            self.checks_asked = true;
            let (checks, redraw) = (self.checks.clone(), redraw.clone());
            let _ = std::thread::Builder::new().name("lma-checks".into()).spawn(move || {
                *checks.lock().expect("checks lock") = Some(crate::setup::checks());
                redraw();
            });
        }
        let checks = self.checks.lock().expect("checks lock").clone();
        if checks.is_none() {
            ui.label(RichText::new(t("Проверяю…", "Checking…")).weak());
        }
        for c in checks.unwrap_or_default() {
            ui.horizontal(|ui| {
                if c.ok {
                    ui.colored_label(green, t("есть", "here"));
                } else {
                    ui.colored_label(Color32::from_rgb(240, 179, 91), t("нет", "missing"));
                }
                ui.label(if ru { c.ru } else { c.en });
            });
            if !c.ok {
                ui.label(RichText::new(c.fix).weak());
            }
        }
        ui.add_space(12.0);
        if ui.button(t("Разрешить LMA скриншоты", "Allow LMA screenshots")).clicked()
        {
            let note = self.shot_note.clone();
            let redraw = redraw.clone();
            let _ = std::thread::Builder::new().name("lma-grant".into()).spawn(move || {
                let got = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(anyhow::Error::from)
                    .and_then(|rt| rt.block_on(crate::portal::grant_screenshot()));
                *note.lock().expect("grant lock") = Some(got.map_err(|e| format!("{e:#}")));
                redraw();
            });
        }
        ui.label(
            RichText::new(t(
                "Иначе «Решить» спрашивает разрешение на каждый скриншот.",
                "Otherwise Solve asks for each screenshot.",
            ))
            .weak(),
        );
        match self.shot_note.lock().expect("grant lock").as_ref() {
            Some(Ok(())) => {
                ui.colored_label(green, t("Скриншоты разрешены.", "Screenshots allowed."));
            }
            Some(Err(e)) => {
                ui.colored_label(Color32::from_rgb(255, 138, 128), e);
            }
            None => {}
        }
    }

    fn history(&mut self, ui: &mut egui::Ui, ru: bool) {
        let t = |r: &'static str, e: &'static str| if ru { r } else { e };
        ui.heading(t("История", "History"));
        // The re-transcription ended since the last frame.
        if let Some((_, child)) = &mut self.retranscribing
            && matches!(child.try_wait(), Ok(Some(_)))
        {
            self.retranscribing = None;
            self.past = None;
        }
        ui.add_space(4.0);
        ui.label(
            RichText::new(t(
                "Каждый созвон — папка: transcript.md, hints.md, summary.md после `lma summary`. Новый созвон начинается с «Нового разговора».",
                "Each meeting is a folder: transcript.md, hints.md, summary.md after `lma summary`. New conversation starts the next one.",
            ))
            .weak(),
        );
        ui.horizontal(|ui| {
            if ui.button(t("Обновить", "Refresh")).clicked() {
                self.past = None;
            }
            if ui.button(t("Открыть папку историй", "Open the folder")).clicked()
            {
                open_dir(&crate::session::root());
            }
        });
        ui.add_space(8.0);
        let past =
            self.past.get_or_insert_with(|| crate::session::list(&crate::session::root())).clone();
        if past.is_empty() {
            ui.label(RichText::new(t("Пока ни одного созвона.", "No meetings yet.")).weak());
            return;
        }
        let mut gone = false;
        for p in &past {
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(RichText::new(&p.name).strong());
                let size = if p.bytes >= 1 << 20 {
                    format!("{:.0} {}", p.bytes as f64 / f64::from(1 << 20), t("МБ", "MB"))
                } else {
                    format!("{} {}", p.bytes.div_ceil(1024), t("КБ", "KB"))
                };
                ui.label(RichText::new(size).weak());
                if p.summary {
                    ui.label(RichText::new(t("итог", "summary")).weak());
                }
                if p.sound {
                    ui.label(RichText::new(t("звук", "sound")).weak());
                }
                if ui.small_button(t("открыть", "open")).clicked() {
                    open_dir(&p.dir);
                }
                let redoing = self.retranscribing.as_ref().map(|(n, _)| n.as_str());
                if redoing == Some(p.name.as_str()) {
                    ui.label(RichText::new(t("перераспознаю…", "re-transcribing…")).weak());
                } else if p.sound
                    && !p.live
                    && redoing.is_none()
                    && ui.small_button(t("перераспознать", "re-transcribe")).clicked()
                {
                    match std::env::current_exe().map_err(anyhow::Error::from).and_then(|exe| {
                        Ok(std::process::Command::new(exe)
                            .arg("retranscribe")
                            .arg(&p.dir)
                            .stdin(std::process::Stdio::null())
                            .spawn()?)
                    }) {
                        Ok(child) => self.retranscribing = Some((p.name.clone(), child)),
                        Err(e) => self.error = Some(format!("{e:#}")),
                    }
                }
                if p.live {
                    ui.label(RichText::new(t("идёт запись", "being recorded")).weak());
                } else if self.confirm_delete.as_deref() == Some(p.name.as_str()) {
                    if ui.small_button(t("точно удалить", "really delete")).clicked() {
                        if let Err(e) = std::fs::remove_dir_all(&p.dir) {
                            self.error = Some(format!("{e}"));
                        }
                        self.confirm_delete = None;
                        gone = true;
                    }
                } else if ui.small_button(t("удалить", "delete")).clicked() {
                    self.confirm_delete = Some(p.name.clone());
                }
            });
            if !p.first.is_empty() {
                let first: String = p.first.chars().take(120).collect();
                ui.label(RichText::new(first.replace("**", "")).weak());
            }
        }
        if gone {
            self.past = None;
        }
    }

    fn models(&mut self, ui: &mut egui::Ui, ru: bool) {
        let t = |r: &'static str, e: &'static str| if ru { r } else { e };
        let cfg = self.effective();
        ui.heading(t("Модели", "Models"));
        ui.label(RichText::new(t("Пробуются сверху вниз: без ключа или при сбое до первого слова берётся следующая. Ключ хранится в связке ключей GNOME; переменная окружения с тем же именем главнее.", "Tried top to bottom: one without a key, or failing before its first word, hands over to the next. A key is kept in the GNOME keyring; an environment variable of the same name wins.")).weak());
        if let Some(outcome) = self.saver.last.lock().expect("keys outcome lock").take() {
            self.key_note = Some(outcome);
            // The provider that answers may have changed; Core looks again.
            let _ = self.tx.try_send(self.settings.clone());
        }
        match &self.key_note {
            Some(Ok(var)) => {
                ui.colored_label(
                    Color32::from_rgb(121, 199, 132),
                    format!("{var}: {}", t("сохранено", "saved")),
                );
            }
            Some(Err(e)) => {
                ui.colored_label(
                    Color32::from_rgb(240, 120, 110),
                    format!("{}: {e}", t("Связка ключей", "Keyring")),
                );
            }
            None => {}
        }
        ui.add_space(8.0);
        let mut order: Vec<String> = match cfg.ordered_providers() {
            Ok(p) => p.into_iter().map(|p| p.name).collect(),
            Err(_) => cfg.llm.providers.iter().map(|p| p.name.clone()).collect(),
        };
        let mut moved = None;
        let mut local_row = None;
        egui::Grid::new("providers").num_columns(5).spacing([10.0, 8.0]).show(ui, |ui| {
            for (i, name) in order.iter().enumerate() {
                let Some(p) = cfg.llm.providers.iter().find(|p| &p.name == name) else { continue };
                ui.label(format!("{}", i + 1));
                ui.label(&p.name);
                if crate::local::is_ollama(p) {
                    local_row = Some(p.clone());
                    if let Some(model) = self.local_choice(ui, ru, p) {
                        self.choose_local(&p.name, &model);
                    }
                } else {
                    let mut model = p.model.clone();
                    if ui.add(egui::TextEdit::singleline(&mut model).desired_width(220.0)).changed()
                    {
                        self.settings.models.insert(p.name.clone(), model);
                        self.touch();
                    }
                }
                self.key_cell(ui, ru, p);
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
        if let Some(p) = local_row {
            ui.add_space(12.0);
            self.local_panel(ui, ru, &p);
        }
    }

    /// The key's state and, when it is not set in the environment, a field to save one.
    fn key_cell(&mut self, ui: &mut egui::Ui, ru: bool, p: &crate::llm::ProviderConfig) {
        let t = |r: &'static str, e: &'static str| if ru { r } else { e };
        let green = Color32::from_rgb(121, 199, 132);
        let Some(var) = p.api_key_env.clone() else {
            ui.colored_label(green, t("ключ не нужен", "no key needed"));
            return;
        };
        let redraw = {
            let window = Arc::downgrade(&self.window);
            move || {
                if let Some(w) = window.upgrade() {
                    w.request_redraw();
                }
            }
        };
        match crate::keys::source(&var) {
            crate::keys::Source::Environment => {
                ui.colored_label(green, format!("{} ${var}", t("ключ из", "key from")));
            }
            crate::keys::Source::Keyring => {
                ui.horizontal(|ui| {
                    ui.colored_label(green, t("ключ сохранён", "key saved"));
                    if ui.small_button(t("удалить", "remove")).clicked() {
                        self.key_round += 1;
                        self.saver.save(var.clone(), None, redraw);
                    }
                });
            }
            crate::keys::Source::None => {
                ui.horizontal(|ui| {
                    let round = self.key_round;
                    let typed = self.key_input.entry(var.clone()).or_default();
                    ui.add(
                        egui::TextEdit::singleline(typed)
                            .id_salt(("key", &var, round))
                            .password(true)
                            .hint_text(t("вставьте ключ", "paste the key"))
                            .desired_width(150.0),
                    );
                    let key = typed.trim().to_owned();
                    if ui
                        .add_enabled(!key.is_empty(), egui::Button::new(t("сохранить", "save")))
                        .clicked()
                    {
                        self.key_input.remove(&var);
                        self.key_round += 1;
                        self.saver.save(var.clone(), Some(key), redraw);
                    }
                });
            }
        }
    }

    /// Starts asking the local server once, with the window redrawn on every answer.
    fn ollama(&mut self, p: &crate::llm::ProviderConfig) -> Option<crate::local::Ollama> {
        if self.ollama.is_none() {
            let ollama = crate::local::Ollama::shared(&crate::local::api_root(p)?);
            // Weak: a download going on must not keep a closed window alive.
            let window = Arc::downgrade(&self.window);
            ollama.on_change(move || {
                if let Some(w) = window.upgrade() {
                    w.request_redraw();
                }
            });
            self.ollama = Some(ollama);
        }
        self.ollama.clone()
    }

    /// The local model list: measured time and quality, and whether it is downloaded.
    fn local_choice(
        &mut self,
        ui: &mut egui::Ui,
        ru: bool,
        p: &crate::llm::ProviderConfig,
    ) -> Option<String> {
        let status = self.ollama(p).map(|o| o.status.lock().expect("ollama lock").clone());
        let installed = status.map(|s| s.installed).unwrap_or_default();
        let mut names: Vec<String> =
            crate::local::CATALOG.iter().map(|k| k.name.to_owned()).collect();
        names.extend(installed.iter().filter(|n| crate::local::known(n).is_none()).cloned());
        if !names.contains(&p.model) {
            names.push(p.model.clone());
        }
        let label = |n: &str| local_label(n, installed.iter().any(|i| i == n), ru);
        let mut chosen = p.model.clone();
        egui::ComboBox::from_id_salt(("local", &p.name))
            .selected_text(label(&p.model))
            .width(380.0)
            .show_ui(ui, |ui| {
                for n in &names {
                    ui.selectable_value(&mut chosen, n.clone(), label(n));
                }
            });
        (chosen != p.model).then_some(chosen)
    }

    fn choose_local(&mut self, provider: &str, model: &str) {
        let sees = self
            .ollama
            .as_ref()
            .is_some_and(|o| o.status.lock().expect("ollama lock").sees.iter().any(|s| s == model));
        let images = crate::local::known(model).map_or(sees, |k| k.images);
        self.settings.models.insert(provider.to_owned(), model.to_owned());
        self.settings.images.insert(provider.to_owned(), images);
        self.touch();
    }

    /// Download, own models and the server's state, under the provider list.
    fn local_panel(&mut self, ui: &mut egui::Ui, ru: bool, p: &crate::llm::ProviderConfig) {
        let t = |r: &'static str, e: &'static str| if ru { r } else { e };
        let Some(ollama) = self.ollama(p) else { return };
        let st = ollama.status.lock().expect("ollama lock").clone();
        if st.pulling.is_none()
            && let Some(name) = self.pending_model.take()
        {
            if st.installed.iter().any(|n| n == &name) {
                self.choose_local(&p.name, &name);
            } else if st.error.is_none() {
                self.pending_model = Some(name);
            }
        }
        ui.label(RichText::new(t("Локальная модель (Ollama)", "Local model (Ollama)")).strong());
        ui.label(
            RichText::new(t(
                "Время — весь ответ рядом с Whisper на GTX 1060; качество — доля верных ответов на 8 вопросов собеседования.",
                "Time is the whole answer beside Whisper on a GTX 1060; quality is the share of 8 interview questions answered right.",
            ))
            .weak(),
        );
        match st.up {
            Some(false) => {
                ui.colored_label(
                    Color32::from_rgb(240, 179, 91),
                    t(
                        "Ollama не отвечает: запустите `ollama serve`.",
                        "Ollama does not answer: run `ollama serve`.",
                    ),
                );
                if ui.button(t("Проверить ещё раз", "Check again")).clicked() {
                    ollama.refresh();
                }
                return;
            }
            None => {
                ui.label(t("Проверяю Ollama…", "Checking Ollama…"));
                return;
            }
            Some(true) => {}
        }
        if let Some((name, done)) = &st.pulling {
            ui.add(egui::ProgressBar::new(*done).text(format!("{name}: {:.0}%", done * 100.0)));
        } else if !st.installed.iter().any(|n| n == &p.model) {
            let size = crate::local::known(&p.model).map(|k| format!(" ({:.1} GB)", k.size_gb));
            let text =
                format!("{} {}{}", t("Скачать", "Download"), p.model, size.unwrap_or_default());
            if ui.button(text).clicked() {
                ollama.pull(&p.model);
            }
        }
        if let Some(e) = &st.error {
            ui.colored_label(Color32::from_rgb(240, 120, 110), e);
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(t("Своя модель", "Own model"));
            ui.add(
                egui::TextEdit::singleline(&mut self.custom_model)
                    .hint_text("qwen2.5:7b")
                    .desired_width(200.0),
            );
            let name = self.custom_model.trim().to_owned();
            if ui
                .add_enabled(
                    !name.is_empty() && st.pulling.is_none(),
                    egui::Button::new(t("Скачать и выбрать", "Download and use")),
                )
                .clicked()
            {
                ollama.pull(&name);
                self.pending_model = Some(name);
                self.custom_model.clear();
            }
        });
        ui.label(
            RichText::new(t(
                "Любое имя из ollama.com/library. Модели больше 4B рядом с Whisper в 6 ГБ видеопамяти не помещаются и отвечают медленно.",
                "Any name from ollama.com/library. Models above 4B do not fit beside Whisper in 6 GB of video memory and answer slowly.",
            ))
            .weak(),
        );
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

/// "gemma3:4b — ~2 с, ~75%, видит экран", and whether it is downloaded.
fn local_label(name: &str, installed: bool, ru: bool) -> String {
    let t = |r: &'static str, e: &'static str| if ru { r } else { e };
    let mut out = name.to_owned();
    match crate::local::known(name) {
        Some(k) => {
            let speed = if ru { format!("~{} с", k.secs) } else { format!("~{} s", k.secs) };
            out.push_str(&format!(" — {speed}, ~{}%", k.quality));
            if k.images {
                out.push_str(t(", видит экран", ", sees the screen"));
            }
        }
        None => out.push_str(t(" — своя", " — own")),
    }
    if !installed {
        out.push_str(t(" (не скачана)", " (not downloaded)"));
    }
    out
}

/// A multi-line field with a character count and a "default" link; returns the new override
/// (`None` back to the config) when something changed.
/// Opens a folder in the desktop's file manager.
fn open_dir(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let opened = std::process::Command::new("xdg-open")
        .arg(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Err(e) = opened {
        tracing::warn!("xdg-open {}: {e}", dir.display());
    }
}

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
        ("question", t("Вопрос модели текстом", "Type a question to the model")),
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

#[cfg(test)]
mod tests {
    #[test]
    fn a_local_model_says_how_fast_and_how_good_it_is() {
        assert_eq!(
            super::local_label("gemma3:4b", true, true),
            "gemma3:4b — ~3 с, ~75%, видит экран"
        );
        assert_eq!(
            super::local_label("qwen2.5:3b", false, false),
            "qwen2.5:3b — ~1.5 s, ~60% (not downloaded)"
        );
        assert_eq!(super::local_label("mistral:7b", true, true), "mistral:7b — своя");
    }
}
