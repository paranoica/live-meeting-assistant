use std::collections::HashSet;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Speaker {
    Me,
    Them,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceSpan {
    pub start: f32,
    pub end: f32,
    pub voice: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub enum VoiceTag {
    Whole(u8),
    Turns(Vec<VoiceSpan>),
}

impl VoiceTag {
    fn dominant(&self) -> u8 {
        match self {
            VoiceTag::Whole(v) => *v,
            VoiceTag::Turns(spans) => dominant_voice(spans),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub id: u64,
    pub at: Duration,

    pub who: Option<Speaker>,
    pub text: String,

    pub draft: bool,

    pub end: Duration,

    pub voice: Option<u8>,
}

#[derive(Debug, Default)]
pub struct Transcript {
    segments: Vec<Segment>,

    kept: HashSet<u64>,

    echoes: HashSet<u64>,

    early: std::collections::HashMap<u64, VoiceTag>,

    words: std::collections::HashMap<u64, Vec<(f32, String)>>,
}

const KEPT_MAX: usize = 64;

pub(crate) const SUB_BITS: u32 = 6;

const KEPT_SPAN: u64 = (KEPT_MAX as u64) << SUB_BITS;

impl Transcript {
    pub fn draft(
        &mut self,
        id: u64,
        at: Duration,
        who: Option<Speaker>,
        text: &str,
    ) -> Option<Segment> {
        let text = text.trim();
        if text.is_empty() || self.echoes.contains(&id) {
            return None;
        }
        if let Some(i) = self.find(id) {
            if !self.segments[i].draft {
                return None;
            }
            self.segments[i].text = text.to_owned();
            return Some(self.segments[i].clone());
        }
        let draft = !self.kept.remove(&id);

        self.kept.retain(|k| *k > id);
        let seg = Segment { id, at, who, text: text.to_owned(), draft, end: at, voice: None };
        Some(self.insert(seg))
    }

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

    pub fn set_words(&mut self, id: u64, words: Vec<(f32, String)>) {
        if words.is_empty() {
            return;
        }
        if self.words.len() >= KEPT_MAX {
            self.words.retain(|k, _| *k + KEPT_SPAN > id);
        }
        self.words.insert(id, words);
    }

    pub fn voices(&mut self, id: u64, tag: VoiceTag) {
        if self.early.len() >= KEPT_MAX {
            self.early.retain(|k, _| *k + KEPT_SPAN > id);
        }
        if let Some(i) = self.find(id) {
            self.segments[i].voice = Some(tag.dominant());
        }
        self.early.insert(id, tag);
    }

    pub fn resolve(&mut self, id: u64) -> Vec<Segment> {
        let Some(i) = self.find(id) else { return Vec::new() };
        let seg = self.segments[i].clone();
        if !seg.draft
            && let Some(VoiceTag::Turns(spans)) = self.early.get(&id)
            && let Some(words) = self.words.get(&id)
        {
            let kids = carve(&seg, words, spans);
            if kids.len() > 1 {
                self.early.remove(&id);
                self.words.remove(&id);
                self.segments.remove(i);
                return kids.into_iter().map(|k| self.insert(k)).collect();
            }
        }
        vec![seg]
    }

    pub fn ended(&mut self, id: u64, end: Duration) {
        if let Some(i) = self.find(id) {
            self.segments[i].end = end;
        }
    }

    pub fn take_echo(&mut self, id: u64) -> Option<u64> {
        let i = self.find(id)?;
        let seg = &self.segments[i];
        if seg.text.starts_with("[speech ") {
            return None;
        }
        let echo = match seg.who {
            Some(Speaker::Me) => self.echoes_call(seg).then_some(id),
            Some(Speaker::Them) => {
                let mine: Vec<Segment> = self
                    .segments
                    .iter()
                    .filter(|m| m.who == Some(Speaker::Me) && overlaps(m, seg))
                    .cloned()
                    .collect();
                mine.iter().find(|m| self.echoes_call(m)).map(|m| m.id)
            }
            None => None,
        }?;
        self.segments.retain(|s| s.id != echo);
        self.echoes.retain(|e| e + KEPT_SPAN > echo);
        self.echoes.insert(echo);
        Some(echo)
    }

    fn echoes_call(&self, me: &Segment) -> bool {
        if me.who != Some(Speaker::Me) {
            return false;
        }
        let them: Vec<&Segment> = self
            .segments
            .iter()
            .filter(|s| s.who == Some(Speaker::Them) && overlaps(me, s))
            .collect();
        them.iter().any(|t| echo_match(me, std::slice::from_ref(t))) || echo_match(me, &them)
    }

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

    fn insert(&mut self, mut seg: Segment) -> Segment {
        seg.voice = seg.voice.or_else(|| self.early.get(&seg.id).map(VoiceTag::dominant));
        let at = self.segments.iter().rposition(|s| s.id < seg.id).map_or(0, |i| i + 1);
        self.segments.insert(at, seg.clone());
        seg
    }

    fn find(&self, id: u64) -> Option<usize> {
        self.segments.iter().rposition(|s| s.id == id)
    }

    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.segments.len()
    }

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

    pub fn last_question_windowed(&self, secs: u64, min_segs: usize) -> Option<&str> {
        let anchor = self.segments.last()?.end;
        let cutoff = anchor.saturating_sub(Duration::from_secs(secs));
        let min_start = self.segments.len().saturating_sub(min_segs);
        self.segments
            .iter()
            .enumerate()
            .rev()
            .filter(|(i, s)| *i >= min_start || s.end >= cutoff)
            .filter(|(_, s)| s.who != Some(Speaker::Me))
            .map(|(_, s)| s.text.as_str())
            .find(|t| looks_like_question(t))
    }

    pub fn them_went_on_after(&self, question: &str) -> bool {
        let Some(at) =
            self.segments.iter().rposition(|s| s.who != Some(Speaker::Me) && s.text == question)
        else {
            return false;
        };
        let words: usize = self.segments[at + 1..]
            .iter()
            .filter(|s| s.who != Some(Speaker::Me) && !s.draft)
            .map(|s| s.text.split_whitespace().count())
            .sum();
        words >= WENT_ON_WORDS
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn render(&self, max_chars: usize) -> String {
        self.render_since(max_chars, Duration::ZERO)
    }

    pub fn render_since(&self, max_chars: usize, from: Duration) -> String {
        self.render_window(max_chars, from, false)
    }

    pub fn render_finals_since(&self, max_chars: usize, from: Duration) -> String {
        self.render_window(max_chars, from, true)
    }

    fn render_window(&self, max_chars: usize, from: Duration, finals_only: bool) -> String {
        let several = self.segments.iter().any(|s| s.voice.is_some_and(|v| v > 1));
        let mut lines: Vec<String> = Vec::new();
        let mut used = 0;
        let mut omitted = false;

        for seg in self.segments.iter().rev().filter(|s| s.at >= from && !(finals_only && s.draft))
        {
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

const MIN_RUN: usize = 2;

fn carve(seg: &Segment, words: &[(f32, String)], spans: &[VoiceSpan]) -> Vec<Segment> {
    let text: Vec<&str> = seg.text.split_whitespace().collect();
    let whole = || vec![Segment { voice: Some(dominant_voice(spans)), ..seg.clone() }];
    if spans.is_empty() || words.is_empty() || words.len() != text.len() {
        return whole();
    }
    let mut voices: Vec<u8> = words.iter().map(|(t, _)| nearest_voice(spans, *t)).collect();
    smooth(&mut voices);
    let runs = runs_of(&voices);
    if runs.iter().map(|&(v, _, _)| v).collect::<HashSet<_>>().len() < 2
        || runs.len() > (1 << SUB_BITS)
    {
        return whole();
    }
    runs.iter()
        .enumerate()
        .map(|(k, &(voice, s, e))| Segment {
            id: seg.id + k as u64,
            at: seg.at,
            who: seg.who,
            text: text[s..e].join(" "),
            draft: false,
            end: seg.end,
            voice: Some(voice),
        })
        .collect()
}

fn dominant_voice(spans: &[VoiceSpan]) -> u8 {
    let mut held: std::collections::BTreeMap<u8, f32> = std::collections::BTreeMap::new();
    for s in spans {
        *held.entry(s.voice).or_default() += s.end - s.start;
    }
    held.into_iter().max_by(|a, b| a.1.total_cmp(&b.1)).map_or(1, |(v, _)| v)
}

fn nearest_voice(spans: &[VoiceSpan], t: f32) -> u8 {
    if let Some(s) = spans.iter().find(|s| t >= s.start && t < s.end) {
        return s.voice;
    }
    let gap = |s: &VoiceSpan| if t < s.start { s.start - t } else { t - s.end };
    spans.iter().min_by(|a, b| gap(a).total_cmp(&gap(b))).map_or(1, |s| s.voice)
}

fn smooth(voices: &mut [u8]) {
    loop {
        let runs = runs_of(voices);
        if runs.len() < 2 {
            return;
        }
        let Some(&(_, s, e)) = runs.iter().find(|&&(_, s, e)| e - s < MIN_RUN) else {
            return;
        };
        let into = if s > 0 { voices[s - 1] } else { voices[e] };
        voices[s..e].fill(into);
    }
}

fn runs_of(voices: &[u8]) -> Vec<(u8, usize, usize)> {
    let mut runs: Vec<(u8, usize, usize)> = Vec::new();
    for (i, &voice) in voices.iter().enumerate() {
        match runs.last_mut() {
            Some((v, _, end)) if *v == voice => *end = i + 1,
            _ => runs.push((voice, i, i + 1)),
        }
    }
    runs
}

const ECHO_LEAD: Duration = Duration::from_millis(200);
const ECHO_SLACK: Duration = Duration::from_millis(700);

fn overlaps(me: &Segment, them: &Segment) -> bool {
    let from = me.at.max(them.at.saturating_sub(ECHO_LEAD));
    let to = me.end.min(them.end + ECHO_SLACK);
    to > from
}

fn echo_match(me: &Segment, them: &[&Segment]) -> bool {
    let (Some(span_at), Some(span_end)) =
        (them.iter().map(|t| t.at).min(), them.iter().map(|t| t.end).max())
    else {
        return false;
    };
    let from = me.at.max(span_at.saturating_sub(ECHO_LEAD));
    let to = me.end.min(span_end + ECHO_SLACK);
    let long = me.end.saturating_sub(me.at).max(Duration::from_millis(100));
    if to.saturating_sub(from) * 5 < long * 3 {
        return false;
    }
    let union = them.iter().map(|t| t.text.as_str()).collect::<Vec<_>>().join(" ");
    repeats(&me.text, &union)
}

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

pub fn changes_meaning(draft: &str, accurate: &str) -> bool {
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

pub const OMITTED: &str = "[earlier part of the meeting omitted for length]";

const WENT_ON_WORDS: usize = 3;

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
        "do",
        "does",
        "did",
        "is",
        "are",
        "was",
        "were",
        "have",
        "has",
        "had",
        "would",
        "should",
        "will",
        "shall",
        "may",
        "might",
        "am",
    ];
    const LEADINS: &[&str] = &[
        "so",
        "and",
        "but",
        "ok",
        "okay",
        "well",
        "now",
        "yeah",
        "yep",
        "right",
        "um",
        "uh",
        "hmm",
        "like",
        "actually",
        "basically",
        "так",
        "ну",
        "вот",
        "слушай",
        "слушайте",
        "а",
        "и",
    ];
    const REQUESTS: &[&str] = &[
        "tell",
        "explain",
        "describe",
        "walk",
        "расскажите",
        "расскажи",
        "объясните",
        "объясни",
        "опишите",
        "опиши",
        "приведите",
    ];
    const SOFTENERS: &[&str] = &["please", "пожалуйста", "теперь", "давайте", "next", "then"];
    let starts_with = |t: &str, words: &[&str]| {
        let first = t
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .find(|w| !LEADINS.contains(&w.as_str()));
        matches!(first, Some(word) if words.contains(&word.as_str()))
    };
    let opens = |t: &str| starts_with(t, OPENERS);
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    let pleads = words.windows(2).any(|p| {
        ["please", "пожалуйста"].contains(&p[0].as_str()) && REQUESTS.contains(&p[1].as_str())
    });
    let requests = |s: &str| {
        let first = s
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .find(|w| !LEADINS.contains(&w.as_str()) && !SOFTENERS.contains(&w.as_str()));
        matches!(first, Some(word) if REQUESTS.contains(&word.as_str()))
    };
    let t = text.trim();
    if t.ends_with('?') && t.chars().any(char::is_alphanumeric) {
        return true;
    }
    let led_in = |before: &str| {
        let sentence = before.rsplit(['.', '!', '?', '…']).next().unwrap_or_default();
        sentence
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .all(|w| LEADINS.contains(&w.to_lowercase().as_str()))
    };
    opens(t)
        || announced(t).any(|(before, tail)| led_in(before) && opens(tail))
        || pleads
        || t.split(['.', '!', '…']).skip(1).any(requests)
}

fn announced(t: &str) -> impl Iterator<Item = (&str, &str)> {
    t.char_indices().filter_map(move |(at, _)| {
        if t[..at].chars().next_back().is_some_and(char::is_alphanumeric) {
            return None;
        }
        ["вопрос", "question"].iter().find_map(|word| {
            let n = word.chars().count();
            let head: String = t[at..].chars().take(n).flat_map(char::to_lowercase).collect();
            if head != *word {
                return None;
            }
            let end = at + t[at..].chars().take(n).map(char::len_utf8).sum::<usize>();
            let rest = t[end..].trim_start();
            let mark = rest.chars().next().filter(|c| [',', ':', '—', '–', '-'].contains(c))?;
            Some((&t[..at], &rest[mark.len_utf8()..]))
        })
    })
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
    fn a_long_mic_echo_spanning_two_call_segments_is_dropped() {
        let mut tr = Transcript::default();
        heard(&mut tr, 1, Speaker::Them, 10, 13, "Я знаю сколько я туда принёс");
        heard(&mut tr, 2, Speaker::Them, 13, 17, "вот туда я занёс пятьсот тысяч");
        heard(
            &mut tr,
            3,
            Speaker::Me,
            10,
            17,
            "я знаю сколько я туда принёс вот туда я занёс полторы тысячи",
        );
        assert_eq!(tr.take_echo(3), Some(3), "the mic copy spanning both system pieces is echo");
        assert_eq!(tr.len(), 2, "both real system pieces stay");

        let mut tr = Transcript::default();
        heard(&mut tr, 1, Speaker::Them, 10, 13, "Я знаю сколько я туда принёс");
        heard(
            &mut tr,
            2,
            Speaker::Me,
            10,
            17,
            "я знаю сколько я туда принёс вот туда я занёс полторы тысячи",
        );
        assert_eq!(tr.take_echo(2), None, "not yet: only the first piece is in");
        heard(&mut tr, 3, Speaker::Them, 13, 17, "вот туда я занёс пятьсот тысяч");
        assert_eq!(tr.take_echo(3), Some(2), "the second piece completes the union, the copy goes");
    }

    #[test]
    fn a_mic_echo_of_only_the_first_call_piece_is_still_dropped() {
        let mut tr = Transcript::default();
        heard(&mut tr, 1, Speaker::Them, 10, 13, "как бы вы спроектировали сокращатель ссылок");
        heard(
            &mut tr,
            2,
            Speaker::Them,
            13,
            17,
            "расскажите про кеширование базу данных индексы шардинг",
        );
        heard(&mut tr, 3, Speaker::Me, 10, 14, "как бы вы спроектировали сокращатель ссылок");
        assert_eq!(tr.take_echo(3), Some(3), "the mic copy of the first piece is echo");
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

        let start = Duration::from_millis(33_500);
        tr.confirm(5, start, Some(Speaker::Me), Some("Процесс отличается от потока тем, что"));
        tr.ended(5, t(37));
        assert_eq!(tr.take_echo(5), None, "an answer that starts by repeating the question");
        assert_eq!(tr.len(), 5);
    }

    #[test]
    fn old_echo_marks_go_but_recent_ones_stay() {
        let mut tr = Transcript::default();
        for n in 1..=200u64 {
            let them = (2 * n - 1) << SUB_BITS;
            let mine = (2 * n) << SUB_BITS;
            let at = n * 10;
            heard(&mut tr, them, Speaker::Them, at, at + 2, "Есть ли у вас вопросы");
            heard(&mut tr, mine, Speaker::Me, at, at + 2, "есть ли у вас вопросы");
            assert_eq!(tr.take_echo(mine), Some(mine));
            if n > 1 {
                let prev = (2 * (n - 1)) << SUB_BITS;
                assert!(tr.echoes.contains(&prev), "the echo just before {mine} is still known");
            }
        }
        assert!(tr.echoes.len() <= KEPT_MAX, "the set stays bounded");
        assert!(
            tr.echoes.contains(&(400 << SUB_BITS)) && tr.echoes.contains(&(398 << SUB_BITS)),
            "the newest stay"
        );
        assert!(!tr.echoes.contains(&(2 << SUB_BITS)), "a very old mark has aged out");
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
    fn a_live_partial_grows_the_draft_text_in_place() {
        let mut tr = Transcript::default();
        let them = Some(Speaker::Them);
        assert!(tr.draft(64, t(1), them, "как").unwrap().draft);
        let grown = tr.draft(64, t(1), them, "как бы вы").expect("the same draft keeps growing");
        assert_eq!((grown.text.as_str(), grown.draft), ("как бы вы", true));
        assert_eq!(texts(&tr), [(64, "как бы вы", true)], "one line, newest text");
        tr.confirm(64, t(1), them, Some("Как бы вы спроектировали?")).unwrap();
        assert_eq!(tr.draft(64, t(1), them, "как бы"), None, "a partial never rewrites the final");
        assert_eq!(texts(&tr), [(64, "Как бы вы спроектировали?", false)]);
    }

    #[test]
    fn a_final_only_render_leaves_out_unsettled_drafts() {
        let mut tr = Transcript::default();
        tr.confirm(64, t(1), Some(Speaker::Them), Some("готовый вопрос")).unwrap();
        tr.draft(128, t(2), Some(Speaker::Them), "ещё не договор");
        let all = tr.render_since(10_000, Duration::ZERO);
        assert!(all.contains("готовый вопрос") && all.contains("ещё не договор"), "{all}");
        let finals = tr.render_finals_since(10_000, Duration::ZERO);
        assert!(finals.contains("готовый вопрос"), "{finals}");
        assert!(
            !finals.contains("ещё не договор"),
            "a live draft must not reach the answer: {finals}"
        );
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
        tr.voices(1, VoiceTag::Whole(2));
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
        tr.voices(1, VoiceTag::Whole(1));
        tr.confirm(2, t(2), Some(Speaker::Me), Some("mine"));
        assert_eq!(tr.render(1000), "[00:00:01] Them: first\n[00:00:02] Me: mine", "one voice");
        tr.confirm(3, t(3), Some(Speaker::Them), Some("second"));
        tr.voices(3, VoiceTag::Whole(2));
        tr.confirm(4, t(4), Some(Speaker::Them), Some("unknown"));
        assert_eq!(
            tr.render(1000),
            "[00:00:01] Them 1: first\n[00:00:02] Me: mine\n[00:00:03] Them 2: second\n\
             [00:00:04] Them: unknown"
        );
        tr.voices(9, VoiceTag::Whole(1));
    }

    fn them(id: u64, text: &str) -> Segment {
        Segment {
            id,
            at: t(1),
            who: Some(Speaker::Them),
            text: text.to_owned(),
            draft: false,
            end: t(5),
            voice: None,
        }
    }

    fn timed(words: &[(f32, &str)]) -> Vec<(f32, String)> {
        words.iter().map(|&(t, w)| (t, w.to_owned())).collect()
    }

    #[test]
    fn a_line_with_two_voices_splits_into_a_segment_per_speaker() {
        let seg = them(64, "hello there how are you");
        let words =
            timed(&[(0.0, "hello"), (0.5, "there"), (1.0, "how"), (1.5, "are"), (2.0, "you")]);
        let spans = [
            VoiceSpan { start: 0.0, end: 1.0, voice: 1 },
            VoiceSpan { start: 1.0, end: 3.0, voice: 2 },
        ];
        let out = carve(&seg, &words, &spans);
        assert_eq!(out.len(), 2, "two voices, two lines");
        assert_eq!((out[0].id, out[0].text.as_str(), out[0].voice), (64, "hello there", Some(1)));
        assert_eq!((out[1].id, out[1].text.as_str(), out[1].voice), (65, "how are you", Some(2)));
        assert!(out.iter().all(|s| s.who == Some(Speaker::Them) && !s.draft && s.end == t(5)));
    }

    #[test]
    fn a_single_voice_stays_one_line() {
        let seg = them(64, "all mine to say");
        let words = timed(&[(0.0, "all"), (0.5, "mine"), (1.0, "to"), (1.5, "say")]);
        let spans = [VoiceSpan { start: 0.0, end: 3.0, voice: 3 }];
        let out = carve(&seg, &words, &spans);
        assert_eq!(out.len(), 1);
        assert_eq!(
            (out[0].id, out[0].text.as_str(), out[0].voice),
            (64, "all mine to say", Some(3))
        );
    }

    #[test]
    fn a_word_count_that_does_not_match_the_timings_keeps_the_line_whole() {
        let seg = them(64, "a b c");
        let words = timed(&[(0.0, "a"), (1.5, "b")]);
        let spans = [
            VoiceSpan { start: 0.0, end: 1.0, voice: 1 },
            VoiceSpan { start: 1.0, end: 3.0, voice: 2 },
        ];
        let out = carve(&seg, &words, &spans);
        assert_eq!(out.len(), 1, "mismatch falls back to whole");
        assert_eq!((out[0].text.as_str(), out[0].voice), ("a b c", Some(2)));
    }

    #[test]
    fn a_lone_misattributed_word_folds_into_its_neighbour() {
        let seg = them(64, "one two three four");
        let words = timed(&[(0.0, "one"), (0.5, "two"), (1.0, "three"), (1.5, "four")]);
        let spans = [
            VoiceSpan { start: 0.0, end: 0.9, voice: 1 },
            VoiceSpan { start: 0.9, end: 1.1, voice: 2 },
            VoiceSpan { start: 1.1, end: 2.0, voice: 1 },
        ];
        let out = carve(&seg, &words, &spans);
        assert_eq!(out.len(), 1, "a lone word does not earn its own line");
        assert_eq!((out[0].text.as_str(), out[0].voice), ("one two three four", Some(1)));
    }

    #[test]
    fn a_final_with_timings_and_a_turns_tag_splits_when_resolved() {
        let mut tr = Transcript::default();
        tr.confirm(64, t(1), Some(Speaker::Them), Some("hello there how are you"));
        tr.set_words(
            64,
            timed(&[(0.0, "hello"), (0.5, "there"), (1.0, "how"), (1.5, "are"), (2.0, "you")]),
        );
        let tag = VoiceTag::Turns(vec![
            VoiceSpan { start: 0.0, end: 1.0, voice: 1 },
            VoiceSpan { start: 1.0, end: 3.0, voice: 2 },
        ]);
        tr.voices(64, tag);
        let out = tr.resolve(64);
        assert_eq!(out.len(), 2, "two speakers, two lines");
        assert_eq!((out[0].id, out[0].text.as_str(), out[0].voice), (64, "hello there", Some(1)));
        assert_eq!((out[1].id, out[1].text.as_str(), out[1].voice), (65, "how are you", Some(2)));
        assert_eq!(
            tr.render(1000),
            "[00:00:01] Them 1: hello there\n[00:00:01] Them 2: how are you",
            "both lines are in the transcript"
        );
    }

    #[test]
    fn a_turns_tag_before_the_text_still_splits_once_the_final_lands() {
        let mut tr = Transcript::default();
        let tag = VoiceTag::Turns(vec![
            VoiceSpan { start: 0.0, end: 1.0, voice: 1 },
            VoiceSpan { start: 1.0, end: 3.0, voice: 2 },
        ]);
        tr.voices(64, tag);
        assert!(tr.resolve(64).is_empty(), "nothing to show before the text");
        tr.confirm(64, t(1), Some(Speaker::Them), Some("hello there how are you"));
        tr.set_words(
            64,
            timed(&[(0.0, "hello"), (0.5, "there"), (1.0, "how"), (1.5, "are"), (2.0, "you")]),
        );
        let out = tr.resolve(64);
        assert_eq!(out.len(), 2, "the late text splits against the waiting tag");
        assert_eq!(out[1].text, "how are you");
    }

    #[test]
    fn a_word_in_a_gap_takes_the_nearest_voice() {
        let spans = [
            VoiceSpan { start: 0.0, end: 1.0, voice: 1 },
            VoiceSpan { start: 2.0, end: 3.0, voice: 2 },
        ];
        assert_eq!(nearest_voice(&spans, 0.5), 1, "inside the first span");
        assert_eq!(nearest_voice(&spans, 1.4), 1, "in the gap, closer to the first");
        assert_eq!(nearest_voice(&spans, 1.7), 2, "in the gap, closer to the second");
        assert_eq!(nearest_voice(&spans, 5.0), 2, "past the last span, clamps to it");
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
            "So have you actually self-hosted an LLM in production and would it even be cheaper \
             for us at 30000 reviews a month",
            "Do you have production experience with Kubernetes",
            "Are you comfortable being on call",
            "Would it be cheaper to self-host",
            "Did you own the service end to end",
            "Well, so what trade-offs did you hit",
            "ну расскажите про архитектуру",
            "Так вот вопрос, как бы ты сделал так, чтобы сервис выдерживал в десять раз больше нагрузки.",
            "Команда маленькая, три человека. Так вот, вопрос: как бы ты это масштабировал.",
            "Ну вопрос — почему упал прод.",
            "Okay, question: how would you shard it.",
            "Ты уверен...?",
            "Вопрос, конечно, непростой. Вопрос: как бы ты это сделал.",
            "İstanbul team asked. Вопрос: как бы ты это сделал.",
            "So let's start. Please tell me a little about yourself.",
            "Please tell me about yourself",
            "Хорошо, начнём. Пожалуйста, расскажите о себе.",
            "Thanks for joining. Walk me through your last project.",
            "So let's start, please tell me a little about yourself.",
            "Отлично. Теперь расскажите о себе.",
            "Great. Next, tell me about yourself.",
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
            "So we shipped it on Friday",
            "Now it scales to a million users",
            "Well that was a tough one",
            "?",
            "Вопрос закрыт, идём дальше.",
            "Вопрос как раз в бюджете.",
            "Допрос, как обычно, затянулся.",
            "Значит, как договорились, выкатываем в пятницу.",
            "Сделали. Что-то упало.",
            "Shipped it. Had no choice.",
            "We used Redis, i.e. what everyone uses.",
            "The question was settled last week.",
            "Вопросы, как бы, остались.",
            "Не вопрос, как скажешь.",
            "No question, what you built is impressive.",
            "So let's start. We have forty five minutes.",
            "Please hold on a second.",
            "Please give me a second.",
            "Please do mute yourself when you're not speaking.",
            "Okay, great. Please share your screen.",
            "Спасибо. Пожалуйста, поделитесь экраном.",
            "Пожалуйста, можете не торопиться.",
            "Хорошо, начнём. Сначала о планах.",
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

    #[test]
    fn the_window_reaches_a_question_by_time_beyond_the_recent_segments() {
        let mut tr = Transcript::default();
        tr.push(t(100), Some(Speaker::Them), "Как устроен ваш деплой?");
        for i in 0..6 {
            tr.push(t(120 + i * 5), Some(Speaker::Them), "ага, и ещё момент");
        }
        assert_eq!(
            tr.last_question_windowed(60, 3),
            Some("Как устроен ваш деплой?"),
            "a 60s window (cutoff 85s) reaches the question at 100s"
        );
        assert_eq!(
            tr.last_question_windowed(15, 3),
            None,
            "a 15s window and the last 3 segments miss the older question"
        );
    }

    #[test]
    fn the_window_takes_the_newest_question_in_a_ladder() {
        let mut tr = Transcript::default();
        tr.push(t(5), Some(Speaker::Them), "Расскажите про архитектуру?");
        tr.push(t(8), Some(Speaker::Them), "И почему именно так?");
        tr.push(t(10), Some(Speaker::Them), "ну, в общем");
        assert_eq!(tr.last_question_windowed(60, 3), Some("И почему именно так?"));
    }

    #[test]
    fn the_minimum_segments_floor_catches_a_lone_recent_question() {
        let mut tr = Transcript::default();
        tr.push(t(2), Some(Speaker::Them), "Зачем?");
        assert_eq!(
            tr.last_question_windowed(0, 1),
            Some("Зачем?"),
            "the segment floor keeps the only segment"
        );
        let mut tr2 = Transcript::default();
        tr2.push(t(5), Some(Speaker::Them), "Почему так?");
        tr2.push(t(300), Some(Speaker::Them), "ладно");
        assert_eq!(
            tr2.last_question_windowed(10, 2),
            Some("Почему так?"),
            "the last two segments include the question even 295s later"
        );
        assert_eq!(
            tr2.last_question_windowed(10, 1),
            None,
            "only the last segment, which is not a question"
        );
    }

    #[test]
    fn the_window_keeps_a_question_when_a_later_line_ends_earlier() {
        let mut tr = Transcript::default();
        heard(&mut tr, 1, Speaker::Them, 5, 8, "старое");
        heard(&mut tr, 2, Speaker::Them, 40, 90, "Расскажите про архитектуру?");
        heard(&mut tr, 3, Speaker::Them, 42, 45, "ну");
        heard(&mut tr, 4, Speaker::Them, 100, 102, "ладно");
        heard(&mut tr, 5, Speaker::Them, 103, 105, "хорошо");
        heard(&mut tr, 6, Speaker::Them, 106, 108, "дальше");
        assert_eq!(
            tr.last_question_windowed(60, 3),
            Some("Расскажите про архитектуру?"),
            "a long question inside the time window survives a shorter later line"
        );
    }

    #[test]
    fn them_going_on_after_a_question_takes_a_few_words_of_theirs() {
        let mut tr = Transcript::default();
        assert!(!tr.them_went_on_after("Kubernetes?"), "no such question");
        tr.push(t(1), Some(Speaker::Them), "Do you have experience with Kubernetes?");
        assert!(!tr.them_went_on_after("Do you have experience with Kubernetes?"));
        tr.push(t(3), Some(Speaker::Them), "Mm.");
        tr.push(
            t(5),
            Some(Speaker::Me),
            "Some, our services ran on EKS and I scaled the workers by queue length.",
        );
        assert!(
            !tr.them_went_on_after("Do you have experience with Kubernetes?"),
            "a filler and my words are not theirs"
        );
        tr.push(t(20), Some(Speaker::Them), "Okay, great.");
        assert!(
            tr.them_went_on_after("Do you have experience with Kubernetes?"),
            "three words of theirs"
        );
        tr.push(t(25), Some(Speaker::Them), "Do you have experience with Kubernetes?");
        assert!(
            !tr.them_went_on_after("Do you have experience with Kubernetes?"),
            "asked again, the newest counts"
        );
    }

    #[test]
    fn an_old_question_behind_only_the_participant_is_not_taken() {
        let mut tr = Transcript::default();
        tr.push(t(1), Some(Speaker::Them), "Почему Rust?");
        for i in 0..8 {
            tr.push(t(30 + i * 20), Some(Speaker::Me), "я думаю так");
        }
        assert_eq!(tr.last_question_windowed(60, 3), None, "only the participant spoke recently");
    }
}
