use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    Ru,
    En,
}

impl Lang {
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

    pub fn text(self) -> &'static Text {
        match self {
            Self::Ru => &RU,
            Self::En => &EN,
        }
    }
}

pub struct Text {
    pub hint: &'static str,
    pub solve: &'static str,
    pub focus: &'static str,
    pub focus_on: &'static str,
    pub settings: &'static str,
    pub scale: &'static str,
    pub opacity: &'static str,
    pub clear: &'static str,
    pub new_conversation: &'static str,
    pub remembers: &'static str,
    pub expand: &'static str,
    pub collapse: &'static str,
    pub to_new: &'static str,
    pub they: &'static str,
    pub me: &'static str,
    pub task_on_screen: &'static str,
    pub on_conversation: &'static str,
    pub hint_card: &'static str,
    pub solve_card: &'static str,
    pub asking: &'static str,
}

static RU: Text = Text {
    hint: "Подсказка",
    solve: "Решить",
    focus: "Фокус",
    focus_on: "Фокус вкл",
    settings: "Настройки",
    scale: "Масштаб",
    opacity: "Прозрачность",
    clear: "Очистить",
    new_conversation: "Новый разговор",
    remembers: "модель помнит разговор",
    expand: "развернуть",
    collapse: "свернуть",
    to_new: "↓ к новому ответу",
    they: "Собеседник",
    me: "Я",
    task_on_screen: "Задача на экране",
    on_conversation: "Подсказка по разговору",
    hint_card: "Подсказка",
    solve_card: "Решение",
    asking: "думаю…",
};

static EN: Text = Text {
    hint: "Hint",
    solve: "Solve",
    focus: "Focus",
    focus_on: "Focus on",
    settings: "Settings",
    scale: "Scale",
    opacity: "Opacity",
    clear: "Clear",
    new_conversation: "New conversation",
    remembers: "the model remembers it",
    expand: "expand",
    collapse: "collapse",
    to_new: "↓ to the new answer",
    they: "They",
    me: "Me",
    task_on_screen: "Task on screen",
    on_conversation: "Hint on the conversation",
    hint_card: "Hint",
    solve_card: "Solution",
    asking: "thinking…",
};

impl Lang {
    pub fn questions(self, n: usize) -> String {
        let word = match self {
            Self::En if n == 1 => "question",
            Self::En => "questions",
            Self::Ru if (11..=14).contains(&(n % 100)) => "вопросов",
            Self::Ru => match n % 10 {
                1 => "вопрос",
                2..=4 => "вопроса",
                _ => "вопросов",
            },
        };
        format!("{n} {word}")
    }
}

pub fn accel_label(accel: &str) -> String {
    let trimmed = accel.trim();
    let body = trimmed
        .strip_prefix("Press")
        .or_else(|| trimmed.strip_prefix("press"))
        .map(str::trim_start)
        .filter(|r| r.starts_with('<'))
        .unwrap_or(trimmed);
    if !body.contains('<') {
        return trimmed.to_owned();
    }
    let mut parts = Vec::new();
    let mut rest = body;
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
    fn question_counts_agree_in_number() {
        let ru = |n| Lang::Ru.questions(n);
        assert_eq!(ru(0), "0 вопросов");
        assert_eq!(ru(1), "1 вопрос");
        assert_eq!(ru(2), "2 вопроса");
        assert_eq!(ru(4), "4 вопроса");
        assert_eq!(ru(5), "5 вопросов");
        assert_eq!(ru(11), "11 вопросов");
        assert_eq!(ru(14), "14 вопросов");
        assert_eq!(ru(21), "21 вопрос");
        assert_eq!(ru(22), "22 вопроса");
        assert_eq!(ru(111), "111 вопросов");
        assert_eq!(Lang::En.questions(1), "1 question");
        assert_eq!(Lang::En.questions(0), "0 questions");
        assert_eq!(Lang::En.questions(2), "2 questions");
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
    fn explicit_setting_wins() {
        assert_eq!(Lang::resolve("ru"), Lang::Ru);
        assert_eq!(Lang::resolve("en"), Lang::En);
    }

    #[test]
    fn accelerators_read_like_people_write_them() {
        assert_eq!(accel_label("<Control><Alt>space"), "Ctrl+Alt+Space");
        assert_eq!(accel_label("<Shift><Super>h"), "Shift+Super+H");
        assert_eq!(accel_label("Press Ctrl+H"), "Press Ctrl+H");
        assert_eq!(accel_label("Press<Control><Alt>space"), "Ctrl+Alt+Space");
        assert_eq!(accel_label("Press <Shift><Super>h"), "Shift+Super+H");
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
