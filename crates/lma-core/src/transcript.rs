//! The meeting transcript, kept in memory only.

use std::collections::HashSet;
use std::time::Duration;

/// Who said it: the microphone is the participant, the call's sound is everyone else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Speaker {
    Me,
    Them,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    /// The utterance this is the text of; its draft and its final text share it.
    pub id: u64,
    pub at: Duration,
    /// `None` when one mixed stream is captured and the voices cannot be told apart.
    pub who: Option<Speaker>,
    pub text: String,
    /// Quick text that the accurate recogniser has not confirmed or corrected yet.
    pub draft: bool,
    /// When the utterance ended; `at` until it is known.
    pub end: Duration,
    /// Which of the call's voices, from 1, when they are told apart.
    pub voice: Option<u8>,
}

#[derive(Debug, Default)]
pub struct Transcript {
    segments: Vec<Segment>,
    /// Utterances whose final pass kept the draft before the draft itself came in.
    kept: HashSet<u64>,
    /// "Me" utterances that were the call's sound coming back through the microphone.
    echoes: HashSet<u64>,
    /// Voices told before their utterance had text.
    early_voices: std::collections::HashMap<u64, u8>,
}

/// Enough for drafts held up behind a busy recogniser; older entries are not worth keeping.
const KEPT_MAX: usize = 64;

impl Transcript {
    /// Adds the quick text of utterance `id`. Nothing changes when the utterance already has
    /// text, since a draft must not undo a correction. Returns the segment as it now stands.
    pub fn draft(
        &mut self,
        id: u64,
        at: Duration,
        who: Option<Speaker>,
        text: &str,
    ) -> Option<Segment> {
        let text = text.trim();
        if text.is_empty() || self.find(id).is_some() || self.echoes.contains(&id) {
            return None;
        }
        let draft = !self.kept.remove(&id);
        // Drafts come in utterance order, so a kept mark below this one has lost its draft.
        self.kept.retain(|k| *k > id);
        let seg = Segment { id, at, who, text: text.to_owned(), draft, end: at, voice: None };
        Some(self.insert(seg))
    }

    /// The final text of utterance `id`. `None` or blank keeps the draft as the final text,
    /// including a draft still to come. Returns the segment as it now stands.
    pub fn confirm(
        &mut self,
        id: u64,
        at: Duration,
        who: Option<Speaker>,
        text: Option<&str>,
    ) -> Option<Segment> {
        let text = text.map(str::trim).filter(|t| !t.is_empty());
        if self.echoes.contains(&id) {
            return None;
        }
        let i = self.find(id);
        match (i, text) {
            (Some(i), Some(t)) => {
                self.segments[i].text = t.to_owned();
                self.segments[i].draft = false;
                Some(self.segments[i].clone())
            }
            (Some(i), None) => {
                self.segments[i].draft = false;
                Some(self.segments[i].clone())
            }
            (None, Some(t)) => {
                let seg =
                    Segment { id, at, who, text: t.to_owned(), draft: false, end: at, voice: None };
                Some(self.insert(seg))
            }
            (None, None) => {
                if self.kept.len() >= KEPT_MAX {
                    self.kept.clear();
                }
                self.kept.insert(id);
                None
            }
        }
    }

    /// Records which voice said utterance `id`; returns the segment when it already has text,
    /// and otherwise gives the voice to the text when it comes.
    pub fn voice(&mut self, id: u64, voice: u8) -> Option<Segment> {
        let Some(i) = self.find(id) else {
            if self.early_voices.len() >= KEPT_MAX {
                self.early_voices.retain(|k, _| *k + KEPT_MAX as u64 > id);
            }
            self.early_voices.insert(id, voice);
            return None;
        };
        self.segments[i].voice = Some(voice);
        Some(self.segments[i].clone())
    }

    /// Records when utterance `id` ended.
    pub fn ended(&mut self, id: u64, end: Duration) {
        if let Some(i) = self.find(id) {
            self.segments[i].end = end;
        }
    }

    /// Without headphones the microphone hears the call too, and the participant seems to
    /// say what the other side just said. Finds such a "Me" utterance next to utterance `id`:
    /// one that overlaps a "Them" utterance in time and mostly repeats its words. It is taken
    /// out of the transcript and kept out; its id is returned so its subtitle goes too.
    pub fn take_echo(&mut self, id: u64) -> Option<u64> {
        // The microphone hears the speakers a little later than the call plays them.
        const SLACK: Duration = Duration::from_millis(700);
        let seg = &self.segments[self.find(id)?];
        // The placeholder recogniser's "[speech 1.5s, ...]" marks are alike for anyone.
        if seg.text.starts_with("[speech ") {
            return None;
        }
        // An echo is heard while the call plays it: most of it lies inside their phrase.
        let inside = |me: &Segment, them: &Segment| {
            let from = me.at.max(them.at.saturating_sub(Duration::from_millis(200)));
            let to = me.end.min(them.end + SLACK);
            let long = me.end.saturating_sub(me.at).max(Duration::from_millis(100));
            to.saturating_sub(from) * 5 >= long * 3
        };
        let echo_of = |me: &Segment, them: &Segment| {
            me.who == Some(Speaker::Me)
                && them.who == Some(Speaker::Them)
                && inside(me, them)
                && repeats(&me.text, &them.text)
        };
        let echo = match seg.who {
            Some(Speaker::Me) => self.segments.iter().any(|t| echo_of(seg, t)).then_some(seg.id),
            Some(Speaker::Them) => self.segments.iter().find(|m| echo_of(m, seg)).map(|m| m.id),
            None => None,
        }?;
        self.segments.retain(|s| s.id != echo);
        self.echoes.retain(|e| e + KEPT_MAX as u64 > echo);
        self.echoes.insert(echo);
        Some(echo)
    }

    /// Utterances up to `upto` that still have only their draft, with that text.
    pub fn drafts(&self, upto: u64) -> Vec<(u64, String)> {
        self.segments
            .iter()
            .filter(|s| s.draft && s.id <= upto)
            .map(|s| (s.id, s.text.clone()))
            .collect()
    }

    pub fn text_of(&self, id: u64) -> Option<&str> {
        self.find(id).map(|i| self.segments[i].text.as_str())
    }

    /// In utterance order: an utterance with no draft gets its text after later ones did.
    fn insert(&mut self, mut seg: Segment) -> Segment {
        seg.voice = seg.voice.or_else(|| self.early_voices.remove(&seg.id));
        let at = self.segments.iter().rposition(|s| s.id < seg.id).map_or(0, |i| i + 1);
        self.segments.insert(at, seg.clone());
        seg
    }

    /// Recent utterances are the ones being corrected, so the search starts at the end.
    fn find(&self, id: u64) -> Option<usize> {
        self.segments.iter().rposition(|s| s.id == id)
    }

    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.segments.len()
    }

    /// The newest of the last `n` segments that reads as a question someone else asked.
    /// The words of the last `n` segments, newest last, for telling their language.
    pub fn last_words(&self, n: usize) -> String {
        let start = self.segments.len().saturating_sub(n);
        let texts: Vec<&str> = self.segments[start..].iter().map(|s| s.text.as_str()).collect();
        texts.join(" ")
    }

    pub fn last_question(&self, n: usize) -> Option<&str> {
        let start = self.segments.len().saturating_sub(n);
        self.segments[start..]
            .iter()
            .rev()
            .filter(|s| s.who != Some(Speaker::Me))
            .map(|s| s.text.as_str())
            .find(|t| looks_like_question(t))
    }

    /// Timestamped text for the model, newest last. When the whole meeting does not fit in
    /// `max_chars`, the oldest segments are left out and the text says so.
    #[cfg(any(test, feature = "test-util"))]
    pub fn render(&self, max_chars: usize) -> String {
        self.render_since(max_chars, Duration::ZERO)
    }

    /// Like `render`, only for segments at or after `from` on the meeting clock.
    pub fn render_since(&self, max_chars: usize, from: Duration) -> String {
        // Numbers only once a second voice has spoken: "Them" alone is clear enough.
        let several = self.segments.iter().any(|s| s.voice.is_some_and(|v| v > 1));
        let mut lines: Vec<String> = Vec::new();
        let mut used = 0;
        let mut omitted = false;
        // Lines arrive as they are recognised, so a long one can come after a newer short one.
        for seg in self.segments.iter().rev().filter(|s| s.at >= from) {
            let secs = seg.at.as_secs();
            let who = match (seg.who, seg.voice) {
                (Some(Speaker::Me), _) => "Me: ".to_owned(),
                (Some(Speaker::Them), Some(v)) if several => format!("Them {v}: "),
                (Some(Speaker::Them), _) => "Them: ".to_owned(),
                (None, _) => String::new(),
            };
            let (h, m, sec) = (secs / 3600, secs / 60 % 60, secs % 60);
            let line = format!("[{h:02}:{m:02}:{sec:02}] {who}{}", seg.text);
            let cost = line.chars().count() + 1;
            if used + cost > max_chars {
                omitted = true;
                break;
            }
            used += cost;
            lines.push(line);
        }
        lines.reverse();
        let mut out = String::new();
        if omitted {
            out.push_str(OMITTED);
            out.push('\n');
        }
        out.push_str(&lines.join("\n"));
        out
    }
}

/// Whether `mine` is `theirs` heard again: three in five of my words are theirs and half of
/// theirs are mine, in any order. A phrase of one or two words must match a short one whole.
fn repeats(mine: &str, theirs: &str) -> bool {
    let words = |t: &str| -> Vec<String> {
        t.split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| w.to_lowercase().replace('ё', "е"))
            .collect()
    };
    let (mine, mut theirs) = (words(mine), words(theirs));
    let their_count = theirs.len();
    if mine.is_empty() {
        return false;
    }
    let found = mine
        .iter()
        .filter(|w| match theirs.iter().position(|t| t == *w) {
            Some(i) => {
                theirs.swap_remove(i);
                true
            }
            None => false,
        })
        .count();
    if mine.len() <= 2 {
        found == mine.len() && their_count <= 3
    } else {
        found * 5 >= mine.len() * 3 && found * 2 >= their_count
    }
}

/// Whether the accurate text of an utterance says something the draft did not, enough to be
/// worth a second paid request: a word that differs is a term (Latin letters, digits, an
/// abbreviation), or more than a fifth of the words differ. Case, punctuation and ё do not
/// count.
pub fn changes_meaning(draft: &str, accurate: &str) -> bool {
    /// Words, each with whether it opens a sentence.
    fn words(t: &str) -> Vec<(&str, bool)> {
        let mut out = Vec::new();
        let mut opens = true;
        let mut start = None;
        for (i, c) in t.char_indices().chain(std::iter::once((t.len(), ' '))) {
            if c.is_alphanumeric() {
                start.get_or_insert(i);
                continue;
            }
            if let Some(s) = start.take() {
                out.push((&t[s..i], opens));
                opens = false;
            }
            if matches!(c, '.' | '!' | '?' | '…') {
                opens = true;
            }
        }
        out
    }
    fn norm(w: &str) -> String {
        match w.to_lowercase().replace('ё', "е") {
            w if w == "okay" => "ok".to_owned(),
            w => w,
        }
    }
    // In Russian speech a Latin word is a term; in English, a name or an abbreviation is.
    let cyrillic = |t: &str| t.chars().any(|c| matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё'));
    let english = !cyrillic(draft) && !cyrillic(accurate);
    let term = |(w, opens): (&str, bool)| {
        w.chars().any(|c| c.is_ascii_digit())
            || (w.chars().count() >= 2 && w.chars().all(char::is_uppercase))
            || if english {
                !opens && w.chars().next().is_some_and(char::is_uppercase)
            } else {
                w.chars().any(|c| c.is_ascii_alphabetic())
            }
    };
    let (a, b) = (words(draft), words(accurate));
    let (na, nb): (Vec<_>, Vec<_>) =
        (a.iter().map(|w| norm(w.0)).collect(), b.iter().map(|w| norm(w.0)).collect());

    // Longest common subsequence of words; whatever is outside it changed.
    let mut len = vec![vec![0usize; nb.len() + 1]; na.len() + 1];
    for i in (0..na.len()).rev() {
        for j in (0..nb.len()).rev() {
            len[i][j] = if na[i] == nb[j] {
                len[i + 1][j + 1] + 1
            } else {
                len[i + 1][j].max(len[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let (mut kept_a, mut kept_b) = (vec![false; na.len()], vec![false; nb.len()]);
    while i < na.len() && j < nb.len() {
        if na[i] == nb[j] {
            (kept_a[i], kept_b[j]) = (true, true);
            (i, j) = (i + 1, j + 1);
        } else if len[i + 1][j] >= len[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    let changed_a = a.iter().zip(&kept_a).filter(|(_, k)| !**k).map(|(w, _)| *w);
    let changed_b = b.iter().zip(&kept_b).filter(|(_, k)| !**k).map(|(w, _)| *w);
    if changed_a.clone().chain(changed_b.clone()).any(term) {
        return true;
    }
    let changed = changed_a.count().max(changed_b.count());
    changed >= 2 && changed * 5 > nb.len()
}

/// Whether a transcribed line reads as a question to answer. Speech recognition usually adds
/// the question mark; the opening words catch the lines where it did not.
/// The first line of a transcript too long for its budget.
pub const OMITTED: &str = "[earlier part of the meeting omitted for length]";

pub fn looks_like_question(text: &str) -> bool {
    const OPENERS: &[&str] = &[
        "что",
        "как",
        "почему",
        "зачем",
        "когда",
        "где",
        "куда",
        "кто",
        "какой",
        "какая",
        "какое",
        "какие",
        "каким",
        "сколько",
        "чем",
        "расскажите",
        "расскажи",
        "объясните",
        "объясни",
        "можете",
        "можешь",
        // Tasks set at an interview come as orders rather than questions.
        "спроектируйте",
        "спроектируй",
        "напишите",
        "напиши",
        "найдите",
        "найди",
        "реализуйте",
        "реализуй",
        "приведите",
        "предложите",
        "оцените",
        "сравните",
        "опишите",
        "опиши",
        "назовите",
        "решите",
        "реши",
        "представьте",
        "поделитесь",
        "what",
        "why",
        "how",
        "when",
        "where",
        "who",
        "which",
        "tell",
        "explain",
        "describe",
        "could",
        "can",
        "design",
        "write",
        "implement",
        "find",
        "compare",
        "walk",
        "name",
        "solve",
        "imagine",
        "give",
    ];
    let t = text.trim();
    let first =
        t.split(|c: char| !c.is_alphanumeric()).find(|w| !w.is_empty()).map(str::to_lowercase);
    match first {
        None => false,
        Some(word) => t.ends_with('?') || OPENERS.contains(&word.as_str()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    trait Push {
        fn push(&mut self, at: Duration, who: Option<Speaker>, text: &str) -> bool;
    }

    impl Push for Transcript {
        /// A final segment with an id of its own.
        fn push(&mut self, at: Duration, who: Option<Speaker>, text: &str) -> bool {
            let id = self.segments.len() as u64 + 1000;
            self.confirm(id, at, who, Some(text)).is_some()
        }
    }

    fn texts(tr: &Transcript) -> Vec<(u64, &str, bool)> {
        tr.segments.iter().map(|s| (s.id, s.text.as_str(), s.draft)).collect()
    }

    #[test]
    fn a_term_or_a_good_part_of_the_words_is_worth_asking_again() {
        // Pairs from our recordings: Parakeet's draft, then Whisper's text.
        for (draft, accurate) in [
            (
                "Похоже, отвалился Рейдис, и сессии не читается.",
                "Похоже, отвалился Redis и сессии не читается.",
            ),
            ("Откатили релиз через Аргу Сиди.", "Откатили релиз через Argo CD."),
            ("Там 500 от API.", "Там пятисотки от API."),
            ("Если у вас вопросы к нам.", "Есть ли у вас вопросы к нам?"),
            ("Yeah, Slowton Clear. Let's go start.", "Yes, loud and clear. Let's get started."),
            ("we will catch up on Wednesda morning", "we will catch up on Wednesday morning"),
            ("We ship luck to lucky", "We ship logs to Loki"),
            ("the pod was killed", "the pod was OOMKilled"),
        ] {
            assert!(changes_meaning(draft, accurate), "{draft} -> {accurate}");
        }
        for (draft, accurate) in [
            (
                "Думаю, если завтра закроем все вопросы, то успеваем.",
                "Думаю, если завтра закрываем все вопросы, то успеваем.",
            ),
            (
                "Слушай, а по срокам мы вообще успеваем к пятнице.",
                "Слушай, а по срокам мы вообще успеваем к пятнице?",
            ),
            ("Сейчас все зеленое", "Сейчас всё зелёное."),
            ("Redis упал", "redis упал"),
            ("", ""),
            (
                "I think so. As long as we sort out the open question tomorrow.",
                "I think so, as long as we sort out the open questions tomorrow.",
            ),
            (
                "We went to the lake with the case and the weather was goate.",
                "We went to the lake with the kids and the weather was great.",
            ),
        ] {
            assert!(!changes_meaning(draft, accurate), "{draft} -> {accurate}");
        }
        assert!(changes_meaning("упал", "Redis упал"), "a term only the accurate pass heard");
        assert!(!changes_meaning("Redis", "redis"));
        assert!(!changes_meaning("ок", "ок да"), "a single plain word is not worth a request");
        assert!(!changes_meaning("Угу", "Ага."));
        assert!(!changes_meaning("Okay, sure", "OK, sure"));
    }

    #[test]
    fn text_with_no_draft_lands_in_utterance_order() {
        let mut tr = Transcript::default();
        tr.draft(2, t(5), Some(Speaker::Me), "ну");
        tr.draft(3, t(6), Some(Speaker::Me), "да");
        tr.confirm(1, t(3), Some(Speaker::Them), Some("Kubernetes или Nomad?"));
        let ids: Vec<u64> = tr.segments.iter().map(|s| s.id).collect();
        assert_eq!(ids, [1, 2, 3]);
        assert_eq!(tr.last_question(3), Some("Kubernetes или Nomad?"));
        tr.confirm(4, t(8), None, Some("последнее"));
        assert_eq!(tr.segments.last().unwrap().id, 4);
    }

    fn heard(tr: &mut Transcript, id: u64, who: Speaker, from: u64, to: u64, text: &str) {
        tr.confirm(id, t(from), Some(who), Some(text));
        tr.ended(id, t(to));
    }

    #[test]
    fn the_call_heard_again_through_the_microphone_is_dropped() {
        let mut tr = Transcript::default();
        heard(&mut tr, 1, Speaker::Them, 10, 14, "Как бы вы спроектировали сокращатель ссылок?");
        heard(&mut tr, 2, Speaker::Me, 10, 15, "как бы вы спроектировали сокращатель");
        assert_eq!(tr.take_echo(2), Some(2));
        assert_eq!(tr.len(), 1);
        assert_eq!(tr.draft(2, t(10), Some(Speaker::Me), "как бы вы"), None, "kept out");
        assert_eq!(tr.confirm(2, t(10), Some(Speaker::Me), Some("как бы вы")), None);
        // The other way round: the microphone's copy came first.
        let mut tr = Transcript::default();
        heard(&mut tr, 1, Speaker::Me, 20, 22, "Есть ли у вас вопросы к нам");
        heard(&mut tr, 2, Speaker::Them, 20, 22, "Есть ли у вас вопросы к нам?");
        assert_eq!(tr.take_echo(2), Some(1));
        assert_eq!(texts(&tr), [(2, "Есть ли у вас вопросы к нам?", false)]);
    }

    #[test]
    fn my_own_words_stay_even_when_they_echo_the_question() {
        let mut tr = Transcript::default();
        heard(&mut tr, 1, Speaker::Them, 10, 13, "Чем процесс отличается от потока?");
        heard(&mut tr, 2, Speaker::Me, 20, 24, "чем процесс отличается от потока");
        assert_eq!(tr.take_echo(2), None, "said later, after the question: a real answer");
        heard(&mut tr, 3, Speaker::Me, 12, 16, "у процесса своя память, а потоки делят её");
        assert_eq!(tr.take_echo(3), None, "at the same time but other words");
        heard(&mut tr, 4, Speaker::Them, 30, 31, "Да.");
        heard(&mut tr, 5, Speaker::Me, 30, 31, "Нет.");
        assert_eq!(tr.take_echo(5), None);
        assert_eq!(tr.len(), 5);
        heard(&mut tr, 6, Speaker::Me, 30, 31, "Да");
        assert_eq!(tr.take_echo(6), Some(6), "a short phrase repeated whole");
    }

    #[test]
    fn agreeing_during_a_long_phrase_or_answering_right_after_it_is_mine() {
        let mut tr = Transcript::default();
        let long = "Хорошо, да, я не знаю, используете ли вы Kafka, но это важно для нас";
        heard(&mut tr, 1, Speaker::Them, 10, 20, long);
        heard(&mut tr, 2, Speaker::Me, 14, 15, "Да");
        assert_eq!(tr.take_echo(2), None, "a yes in the middle of their long phrase");
        heard(&mut tr, 3, Speaker::Me, 16, 17, "я не знаю");
        assert_eq!(tr.take_echo(3), None, "three of their many words");
        heard(&mut tr, 4, Speaker::Them, 30, 33, "Чем процесс отличается от потока?");
        // A word into the answer, half a second after the question.
        let start = Duration::from_millis(33_500);
        tr.confirm(5, start, Some(Speaker::Me), Some("Процесс отличается от потока тем, что"));
        tr.ended(5, t(37));
        assert_eq!(tr.take_echo(5), None, "an answer that starts by repeating the question");
        assert_eq!(tr.len(), 5);
    }

    #[test]
    fn old_echo_marks_go_but_recent_ones_stay() {
        let mut tr = Transcript::default();
        for id in (0..200u64).step_by(2) {
            let at = id * 10;
            heard(&mut tr, id + 1, Speaker::Them, at, at + 2, "Есть ли у вас вопросы");
            heard(&mut tr, id + 2, Speaker::Me, at, at + 2, "есть ли у вас вопросы");
            assert_eq!(tr.take_echo(id + 2), Some(id + 2));
            if id > 0 {
                assert!(tr.echoes.contains(&id), "the echo before {} is still known", id + 2);
            }
        }
        assert!(tr.echoes.len() <= KEPT_MAX);
        assert!(tr.echoes.contains(&200) && tr.echoes.contains(&198), "the newest stay");
    }

    #[test]
    fn only_utterances_still_in_draft_are_listed() {
        let mut tr = Transcript::default();
        tr.draft(1, t(1), None, "один");
        tr.draft(2, t(2), None, "два");
        tr.draft(3, t(3), None, "три");
        tr.confirm(2, t(2), None, Some("два!"));
        assert_eq!(tr.drafts(2), [(1, "один".to_owned())], "3 came after the ask");
        assert_eq!(tr.text_of(2), Some("два!"));
        assert_eq!(tr.text_of(9), None);
    }

    #[test]
    fn the_final_text_replaces_the_draft_in_place() {
        let mut tr = Transcript::default();
        tr.draft(1, t(1), Some(Speaker::Them), "Рейдис упал").unwrap();
        tr.draft(2, t(3), Some(Speaker::Them), "второй");
        let seg = tr.confirm(1, t(1), Some(Speaker::Them), Some("Redis упал")).unwrap();
        assert_eq!((seg.text.as_str(), seg.draft), ("Redis упал", false));
        assert_eq!(texts(&tr), [(1, "Redis упал", false), (2, "второй", true)]);
        assert_eq!(tr.render(1000), "[00:00:01] Them: Redis упал\n[00:00:03] Them: второй");
    }

    #[test]
    fn a_late_draft_does_not_undo_the_final_text() {
        let mut tr = Transcript::default();
        tr.confirm(1, t(1), None, Some("Argo CD")).unwrap();
        assert_eq!(tr.draft(1, t(1), None, "Аргу Сиди"), None);
        tr.confirm(1, t(1), None, None);
        assert_eq!(texts(&tr), [(1, "Argo CD", false)]);
    }

    #[test]
    fn when_the_final_pass_hears_nothing_the_draft_stands() {
        let mut tr = Transcript::default();
        tr.draft(1, t(1), None, "Да.");
        let seg = tr.confirm(1, t(1), None, Some("  ")).unwrap();
        assert_eq!((seg.text.as_str(), seg.draft), ("Да.", false));
        assert_eq!(tr.confirm(2, t(2), None, None), None, "no draft yet, nothing to show");
        let seg = tr.draft(2, t(2), None, "Нет.").unwrap();
        assert!(!seg.draft, "the final pass already kept it");
        assert!(tr.draft(3, t(3), None, "Ещё.").unwrap().draft, "only that one utterance");
        assert_eq!(tr.draft(4, t(4), None, "  "), None);
        assert_eq!(tr.len(), 3);
    }

    #[test]
    fn kept_marks_do_not_pile_up() {
        let mut tr = Transcript::default();
        for id in 0..(KEPT_MAX as u64 * 3) {
            tr.confirm(id, t(1), None, None);
        }
        assert!(tr.kept.len() <= KEPT_MAX);
        let mut tr = Transcript::default();
        tr.confirm(1, t(1), None, None);
        tr.confirm(5, t(5), None, None);
        tr.draft(3, t(3), None, "три");
        assert_eq!(tr.kept, HashSet::from([5]), "the draft of 1 is never coming");
        assert!(!tr.draft(5, t(5), None, "пять").unwrap().draft);
    }

    #[test]
    fn the_window_keeps_newer_lines_behind_an_older_one() {
        let mut tr = Transcript::default();
        // A long line from them finishes after a short one from me, so it is pushed second
        // with an earlier time.
        tr.push(t(70), Some(Speaker::Me), "short");
        tr.push(t(50), Some(Speaker::Them), "long one");
        tr.push(t(80), Some(Speaker::Me), "newest");
        let out = tr.render_since(10_000, t(60));
        assert!(out.contains("short") && out.contains("newest"), "{out}");
        assert!(!out.contains("long one"), "{out}");
    }

    #[test]
    fn a_voice_told_before_the_text_waits_for_it() {
        let mut tr = Transcript::default();
        assert_eq!(tr.voice(1, 2), None);
        assert_eq!(tr.draft(1, t(1), Some(Speaker::Them), "привет").unwrap().voice, Some(2));
        assert_eq!(
            tr.confirm(1, t(1), Some(Speaker::Them), Some("Привет")).unwrap().voice,
            Some(2)
        );
        assert_eq!(tr.confirm(2, t(2), Some(Speaker::Them), Some("пока")).unwrap().voice, None);
    }

    #[test]
    fn several_voices_on_the_call_are_numbered_for_the_model() {
        let mut tr = Transcript::default();
        tr.confirm(1, t(1), Some(Speaker::Them), Some("first"));
        tr.voice(1, 1);
        tr.confirm(2, t(2), Some(Speaker::Me), Some("mine"));
        assert_eq!(tr.render(1000), "[00:00:01] Them: first\n[00:00:02] Me: mine", "one voice");
        tr.confirm(3, t(3), Some(Speaker::Them), Some("second"));
        tr.voice(3, 2);
        tr.confirm(4, t(4), Some(Speaker::Them), Some("unknown"));
        assert_eq!(
            tr.render(1000),
            "[00:00:01] Them 1: first\n[00:00:02] Me: mine\n[00:00:03] Them 2: second\n\
             [00:00:04] Them: unknown"
        );
        assert_eq!(tr.voice(9, 1), None);
    }

    #[test]
    fn the_model_sees_who_spoke() {
        let mut tr = Transcript::default();
        tr.push(t(1), Some(Speaker::Them), "how do you deploy?");
        tr.push(t(2), Some(Speaker::Me), "with argo");
        tr.push(t(3), None, "mixed stream");
        let out = tr.render(1000);
        assert!(out.contains("[00:00:01] Them: how do you deploy?"), "{out}");
        assert!(out.contains("[00:00:02] Me: with argo"), "{out}");
        assert!(out.contains("[00:00:03] mixed stream"), "{out}");
    }

    #[test]
    fn my_own_questions_are_not_the_question_to_answer() {
        let mut tr = Transcript::default();
        tr.push(t(1), Some(Speaker::Them), "What is a mutex?");
        tr.push(t(2), Some(Speaker::Me), "Can you repeat that?");
        assert_eq!(tr.last_question(3), Some("What is a mutex?"));
        tr.push(t(3), None, "Who owns the release?");
        assert_eq!(tr.last_question(3), Some("Who owns the release?"), "unknown speaker counts");
        let mut mine = Transcript::default();
        mine.push(t(1), Some(Speaker::Me), "Is this the right link?");
        assert_eq!(mine.last_question(3), None);
    }

    #[test]
    fn only_the_recent_window_is_sent() {
        let mut tr = Transcript::default();
        for (at, text) in [(10, "old"), (59, "edge before"), (60, "edge"), (100, "new")] {
            tr.push(t(at), None, text);
        }
        let out = tr.render_since(10_000, t(60));
        assert!(out.contains("edge") && out.contains("new"), "{out}");
        assert!(!out.contains("old") && !out.contains("edge before"), "{out}");
        assert!(!out.contains("omitted"), "a chosen window is not an omission: {out}");
        assert_eq!(tr.render_since(10_000, t(0)), tr.render(10_000));
        assert_eq!(tr.render_since(10_000, t(500)), "", "nothing said in the window");
    }

    #[test]
    fn blank_segments_are_dropped() {
        let mut tr = Transcript::default();
        assert!(!tr.push(t(0), None, "   "));
        assert!(!tr.push(t(0), None, ""));
        assert_eq!(tr.len(), 0);
    }

    #[test]
    fn render_is_chronological_with_timestamps() {
        let mut tr = Transcript::default();
        tr.push(t(5), None, "first");
        tr.push(t(3725), None, "second");
        assert_eq!(tr.render(1000), "[00:00:05] first\n[01:02:05] second");
    }

    #[test]
    fn render_keeps_the_newest_and_marks_the_cut() {
        let mut tr = Transcript::default();
        tr.push(t(1), None, "old old old");
        tr.push(t(2), None, "new");
        let out = tr.render(20);
        assert_eq!(out, "[earlier part of the meeting omitted for length]\n[00:00:02] new");
    }

    #[test]
    fn render_of_empty_transcript_is_empty() {
        assert_eq!(Transcript::default().render(100), "");
    }

    #[test]
    fn render_exact_fit_is_not_marked() {
        let mut tr = Transcript::default();
        tr.push(t(0), None, "ab");
        let line_len = "[00:00:00] ab".len() + 1;
        assert!(!tr.render(line_len).contains("omitted"));
        assert!(tr.render(line_len - 1).contains("omitted"));
    }

    #[test]
    fn questions_are_recognised_in_both_languages() {
        for q in [
            "Чем процесс отличается от потока?",
            "what is a mutex",
            "Расскажите про свой опыт",
            "Почему вы ушли",
            "Спроектируйте сервис сокращения ссылок.",
            "Напишите функцию, которая разворачивает список.",
            "Найдите в массиве два числа с суммой target.",
            "Оцените нагрузку на базу",
            "Design a URL shortener.",
            "Walk me through your last project.",
            "Implement an LRU cache",
            "  How would you scale it  ",
            "ok?",
        ] {
            assert!(looks_like_question(q), "{q}");
        }
        for not in [
            "",
            "[speech 2.0s, -21 dBFS]",
            "I think so.",
            "Хорошо, давайте дальше",
            "Напомню, у нас релиз в пятницу.",
            "whatever works",
            "We will look it up later.",
            "?",
        ] {
            assert!(!looks_like_question(not), "{not}");
        }
    }

    #[test]
    fn the_last_words_are_the_newest_segments_text_alone() {
        let mut tr = Transcript::default();
        assert_eq!(tr.last_words(3), "");
        tr.push(t(1), None, "старое");
        tr.push(t(2), None, &"длинная реплика ".repeat(60));
        tr.push(t(3), None, "Ок");
        let w = tr.last_words(2);
        assert!(w.starts_with("длинная") && w.ends_with(" Ок"), "{w}");
        assert!(!w.contains("старое") && !w.contains("Them") && !w.contains("omitted"));
    }

    #[test]
    fn last_question_takes_the_newest_question_among_the_last_few() {
        let mut tr = Transcript::default();
        assert_eq!(tr.last_question(3), None);
        tr.push(t(1), None, "How old is the code?");
        tr.push(t(2), None, "Why Rust?");
        tr.push(t(3), None, "fine.");
        assert_eq!(tr.last_question(3), Some("Why Rust?"));
        assert_eq!(tr.last_question(1), None, "only the last segment is looked at");
        tr.push(t(4), None, "ok.");
        tr.push(t(5), None, "sure.");
        assert_eq!(tr.last_question(3), None, "an old question is not shown");
        tr.push(t(6), None, "[speech 2.0s, -21 dBFS]");
        assert_eq!(tr.last_question(3), None);
    }
}
