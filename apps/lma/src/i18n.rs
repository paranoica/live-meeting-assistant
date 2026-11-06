//! Overlay labels in Russian and English.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    Ru,
    En,
}

impl Lang {
    /// `auto` follows the locale: the first of `LC_ALL`, `LC_MESSAGES`, `LANG` that is set.
    pub fn resolve(setting: &str) -> Self {
        match setting {
            "ru" => Self::Ru,
            "en" => Self::En,
            _ => {
                let var = |k| std::env::var(k).ok();
                Self::from_locale([var("LC_ALL"), var("LC_MESSAGES"), var("LANG")])
            }
        }
    }

    fn from_locale(vars: [Option<String>; 3]) -> Self {
        let locale = vars.into_iter().flatten().find(|v| !v.is_empty()).unwrap_or_default();
        if locale.starts_with("ru") { Self::Ru } else { Self::En }
    }

    pub fn other(self) -> Self {
        match self {
            Self::Ru => Self::En,
            Self::En => Self::Ru,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Ru => "RU",
            Self::En => "EN",
        }
    }

    pub fn text(self) -> &'static Text {
        match self {
            Self::Ru => &RU,
            Self::En => &EN,
        }
    }
}

pub struct Text {
    pub show_hide: &'static str,
    pub scale: &'static str,
    pub focus: &'static str,
    pub opacity: &'static str,
    pub reset: &'static str,
    pub recording: &'static str,
    pub paused: &'static str,
    pub hint: &'static str,
    pub auto: &'static str,
    pub solve: &'static str,
    pub hint_card: &'static str,
    pub solve_card: &'static str,
    pub task_on_screen: &'static str,
    pub empty: &'static str,
    pub auto_needs_stt: &'static str,
    pub listening: &'static str,
    pub asking: &'static str,
}

static RU: Text = Text {
    show_hide: "Показать/Скрыть",
    scale: "Масштаб",
    focus: "Фокус",
    opacity: "Прозрачность",
    reset: "Сбросить",
    recording: "Запись",
    paused: "Пауза",
    hint: "Подсказать",
    auto: "Авто",
    solve: "Решить",
    hint_card: "Подсказка",
    solve_card: "Решение",
    task_on_screen: "Задача на экране",
    empty: "Подсказка или решение появятся здесь",
    auto_needs_stt: "Авто нужно распознавание речи",
    listening: "слушаю",
    asking: "думаю",
};

static EN: Text = Text {
    show_hide: "Show/Hide",
    scale: "Scale",
    focus: "Focus",
    opacity: "Opacity",
    reset: "Reset",
    recording: "Recording",
    paused: "Paused",
    hint: "Hint",
    auto: "Auto",
    solve: "Solve",
    hint_card: "Hint",
    solve_card: "Solution",
    task_on_screen: "Task on screen",
    empty: "A hint or a solution will show up here",
    auto_needs_stt: "Auto needs speech recognition",
    listening: "listening",
    asking: "thinking",
};

/// GTK accelerator (`<Control><Alt>space`) as people write it (`Ctrl+Alt+Space`); anything
/// else is returned as is.
pub fn accel_label(accel: &str) -> String {
    if !accel.contains('<') {
        return accel.trim().to_owned();
    }
    let mut parts = Vec::new();
    let mut rest = accel.trim();
    while let Some(after) = rest.strip_prefix('<') {
        let Some(end) = after.find('>') else { break };
        parts.push(match after[..end].to_ascii_lowercase().as_str() {
            "control" | "ctrl" | "primary" => "Ctrl".to_owned(),
            "alt" | "mod1" => "Alt".to_owned(),
            "shift" => "Shift".to_owned(),
            "super" | "mod4" | "meta" => "Super".to_owned(),
            other => other.to_owned(),
        });
        rest = &after[end + 1..];
    }
    let symbol = match rest {
        "equal" => Some("="),
        "minus" => Some("-"),
        "plus" => Some("+"),
        "bracketleft" => Some("["),
        "bracketright" => Some("]"),
        "comma" => Some(","),
        "period" => Some("."),
        "slash" => Some("/"),
        "semicolon" => Some(";"),
        _ => None,
    };
    if let Some(sym) = symbol {
        parts.push(sym.to_owned());
    } else if !rest.is_empty() {
        let mut key = rest.chars();
        let first = key.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
        parts.push(first + key.as_str());
    }
    parts.join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> Option<String> {
        Some(v.to_owned())
    }

    #[test]
    fn locale_order_and_fallback() {
        assert_eq!(Lang::from_locale([None, None, s("ru_RU.UTF-8")]), Lang::Ru);
        assert_eq!(Lang::from_locale([s("en_US.UTF-8"), None, s("ru_RU.UTF-8")]), Lang::En);
        assert_eq!(Lang::from_locale([s(""), s("ru_UA.UTF-8"), s("en_GB")]), Lang::Ru);
        assert_eq!(Lang::from_locale([None, None, None]), Lang::En);
        assert_eq!(Lang::from_locale([None, None, s("C")]), Lang::En);
    }

    #[test]
    fn explicit_setting_wins_and_other_flips() {
        assert_eq!(Lang::resolve("ru"), Lang::Ru);
        assert_eq!(Lang::resolve("en"), Lang::En);
        assert_eq!(Lang::Ru.other(), Lang::En);
        assert_eq!(Lang::En.other(), Lang::Ru);
    }

    #[test]
    fn accelerators_read_like_people_write_them() {
        assert_eq!(accel_label("<Control><Alt>space"), "Ctrl+Alt+Space");
        assert_eq!(accel_label("<Shift><Super>h"), "Shift+Super+H");
        assert_eq!(accel_label("Press Ctrl+H"), "Press Ctrl+H");
        assert_eq!(accel_label("<Control><Alt>"), "Ctrl+Alt");
        assert_eq!(accel_label(""), "");
        assert_eq!(accel_label("<Control><Alt>equal"), "Ctrl+Alt+=");
        assert_eq!(accel_label("<Control><Alt>minus"), "Ctrl+Alt+-");
        assert_eq!(accel_label("<Control><Alt>bracketleft"), "Ctrl+Alt+[");
        assert_eq!(accel_label("<Control><Alt>bracketright"), "Ctrl+Alt+]");
        assert_eq!(accel_label("<Control><Alt>comma"), "Ctrl+Alt+,");
        assert_eq!(accel_label("<Control><Alt>Left"), "Ctrl+Alt+Left");
    }
}
