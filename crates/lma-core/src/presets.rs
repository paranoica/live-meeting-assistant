//! Kinds of call LMA helps with: what a Hint and Solve ask the model for in each. A task written
//! in the config or the settings window wins over the preset's.

use crate::config::{DEFAULT_SOLVE_TASK, DEFAULT_TASK};

pub struct Preset {
    pub id: &'static str,
    pub ru: &'static str,
    pub en: &'static str,
    /// One line on when to pick it, for the settings window.
    pub about_ru: &'static str,
    pub about_en: &'static str,
    pub hint: &'static str,
    pub solve: &'static str,
    /// The Hint answers what was just asked; when nothing was, it gives way to notes.
    pub replies: bool,
}

pub const DEFAULT: &str = "interview";

// Measured on bench/hints.toml: asked about a conflict, models made up a whole story; asked about
// pay, they named sums out of nowhere (from 80 thousand to 900 thousand roubles a month).
const BEHAVIOURAL: &str = "The other side (Them) interviews the participant (Me) about \
experience, motivation, conflicts, strengths and weaknesses or pay. Write what Me can say right \
now, first person, in the language of the question: a short story shaped situation, task, \
action, result, built only from what Me's CV and Me's own words say. Never make up events, \
companies, people or numbers; when nothing there fits, say how Me would act instead of telling \
a story. On pay: name a sum only if Me's documents or the meeting give one; otherwise say what it \
depends on and ask for their range. Only the reply itself: no \"Me:\" label, no summary.";

const SYSTEM_DESIGN: &str = "The other side (Them) asked the participant (Me) to design a \
system, or is questioning the design. Write what Me says next, first person, as short points Me \
can speak from: first the requirements and scale to agree on (users, requests per second, data \
size), then the main parts and how data flows, storage with a reason, how it grows and what \
happens when a part fails, one trade-off said out loud. To a remark on the design, answer the \
remark. No \"Me:\" label.";

const LIVE_CODING: &str = "The participant (Me) is solving a coding task in front of the other \
side (Them). Give Me the next thing to say and do: the approach in one or two lines, its time and \
memory cost, the edge cases worth naming, and code only when Them asked for it or Me is plainly \
stuck. When Them asked a question about the solution, answer it first. No \"Me:\" label.";

const ENGLISH: &str = "The interview is in English. Write what the participant (Me) can say \
right now in reply to the other side (Them): plain short sentences that are easy to say out \
loud, correct and concrete, facts about Me only from the CV and what Me said. Always English, \
whatever language the notes around are in. No \"Me:\" label, no summary.";

const MEETING: &str = "This is a work meeting. If someone just asked the participant (Me) a \
question, answer it first in a line or two. Then, as short points: what was decided, what is \
still open, and who does what next with any dates said. Only what was said in the meeting.";

// Asked for a price the document does not give, a model named one; it must not.
const SALES: &str = "The participant (Me) talks to a client (Them) about a product or service. \
If Them just asked something or raised an objection, write what Me says now, first person: the \
answer from the client and product document, honest about what the product does not do, and one \
question back that moves the talk on. Never make up prices, numbers, features or rivals; when \
the documents do not say, Me says they will find out and come back. No \"Me:\" label.";

pub const PRESETS: &[Preset] = &[
    Preset {
        id: "interview",
        ru: "Техническое собеседование",
        en: "Technical interview",
        about_ru: "Вопросы по стеку и опыту: ответ от первого лица по CV.",
        about_en: "Questions on the stack and experience, answered in your own words from the CV.",
        hint: DEFAULT_TASK,
        solve: DEFAULT_SOLVE_TASK,
        replies: true,
    },
    Preset {
        id: "behavioural",
        ru: "Поведенческое и HR",
        en: "Behavioural and HR",
        about_ru: "Истории по STAR из CV, мотивация, конфликты, зарплата.",
        about_en: "STAR stories from the CV, motivation, conflicts, pay.",
        hint: BEHAVIOURAL,
        solve: DEFAULT_SOLVE_TASK,
        replies: true,
    },
    Preset {
        id: "system-design",
        ru: "Системный дизайн",
        en: "System design",
        about_ru: "Требования и нагрузка, компоненты, хранилище, отказы, компромиссы.",
        about_en: "Requirements and scale, parts, storage, failures, trade-offs.",
        hint: SYSTEM_DESIGN,
        solve: DEFAULT_SOLVE_TASK,
        replies: true,
    },
    Preset {
        id: "live-coding",
        ru: "Лайвкодинг",
        en: "Live coding",
        about_ru: "Подход, сложность, крайние случаи; «Решить» — решение по скриншоту.",
        about_en: "Approach, cost, edge cases; Solve gives the solution from the screenshot.",
        hint: LIVE_CODING,
        solve: DEFAULT_SOLVE_TASK,
        replies: true,
    },
    Preset {
        id: "english",
        ru: "Собеседование на английском",
        en: "Interview in English",
        about_ru: "Простые короткие фразы на английском, которые легко произнести.",
        about_en: "Plain short English sentences that are easy to say.",
        hint: ENGLISH,
        solve: DEFAULT_SOLVE_TASK,
        replies: true,
    },
    Preset {
        id: "meeting",
        ru: "Рабочий созвон",
        en: "Work meeting",
        about_ru: "Решения, открытые вопросы, кто что делает дальше.",
        about_en: "Decisions, open questions, who does what next.",
        hint: MEETING,
        solve: DEFAULT_SOLVE_TASK,
        replies: false,
    },
    Preset {
        id: "sales",
        ru: "Клиент и продажи",
        en: "Client and sales",
        about_ru: "Ответы по документу о продукте, возражения, следующий шаг.",
        about_en: "Answers from the product document, objections, the next step.",
        hint: SALES,
        solve: DEFAULT_SOLVE_TASK,
        replies: true,
    },
];

/// The preset `id`, or the default one for an id no longer known.
pub fn get(id: &str) -> &'static Preset {
    PRESETS.iter().find(|p| p.id == id).unwrap_or(&PRESETS[0])
}

pub fn known(id: &str) -> bool {
    PRESETS.iter().any(|p| p.id == id)
}

/// Whether `task` is one of the built-in Hints.
pub fn builtin(task: &str) -> bool {
    PRESETS.iter().any(|p| p.hint == task)
}

/// Whether `task` is a built-in Hint that answers the question just asked.
pub fn replies(task: &str) -> bool {
    PRESETS.iter().any(|p| p.replies && p.hint == task)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_have_distinct_ids_and_the_first_is_the_default() {
        assert_eq!(PRESETS[0].id, DEFAULT);
        assert_eq!(get(DEFAULT).hint, DEFAULT_TASK);
        let mut ids: Vec<_> = PRESETS.iter().map(|p| p.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), PRESETS.len());
        assert_eq!(get("gone").id, DEFAULT, "an old id falls back");
        assert!(known("meeting") && !known("gone"));
    }

    #[test]
    fn only_the_meeting_notes_do_not_answer_a_question_first_and_foremost() {
        assert!(replies(DEFAULT_TASK) && replies(get("sales").hint));
        assert!(!replies(get("meeting").hint));
        assert!(!replies("a task of the user's own"));
    }

    #[test]
    fn reply_presets_keep_facts_to_the_cv_or_documents_and_drop_the_me_label() {
        for p in PRESETS.iter().filter(|p| p.replies && p.id != "live-coding") {
            assert!(p.hint.contains("Me"), "{}", p.id);
            assert!(
                p.hint.contains("CV") || p.hint.contains("document") || p.id == "system-design",
                "{}",
                p.id
            );
        }
        for p in PRESETS.iter().filter(|p| p.replies) {
            assert!(
                p.hint.contains("No \"Me:\" label") || p.hint.contains("no \"Me:\" label"),
                "{}",
                p.id
            );
        }
    }
}
