//! Word and character error rates for the speech recognition bench.

/// Lower case, `ё` as `е`, punctuation dropped; hyphens and apostrophes inside words split
/// them, so "pull-request" and "pull request" count the same.
pub fn normalize(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace('ё', "е")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Edits (substitutions, insertions, deletions) needed to turn `hyp` into `reference`.
fn distance<T: PartialEq>(reference: &[T], hyp: &[T]) -> usize {
    let mut row: Vec<usize> = (0..=hyp.len()).collect();
    for (i, r) in reference.iter().enumerate() {
        let mut diag = row[0];
        row[0] = i + 1;
        for (j, h) in hyp.iter().enumerate() {
            let sub = diag + usize::from(r != h);
            diag = row[j + 1];
            row[j + 1] = sub.min(row[j] + 1).min(diag + 1);
        }
    }
    row[hyp.len()]
}

/// Word error rate: edits over the number of reference words.
pub fn wer(reference: &str, hyp: &str) -> f64 {
    let (r, h) = (normalize(reference), normalize(hyp));
    rate(distance(&r, &h), r.len())
}

/// Character error rate over the normalized words joined by single spaces.
pub fn cer(reference: &str, hyp: &str) -> f64 {
    let r: Vec<char> = normalize(reference).join(" ").chars().collect();
    let h: Vec<char> = normalize(hyp).join(" ").chars().collect();
    rate(distance(&r, &h), r.len())
}

fn rate(edits: usize, n: usize) -> f64 {
    if n == 0 {
        return if edits == 0 { 0.0 } else { 1.0 };
    }
    edits as f64 / n as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_ignores_case_punctuation_and_yo() {
        assert_eq!(normalize("Ещё раз, Pull-Request!"), ["еще", "раз", "pull", "request"]);
        assert_eq!(normalize("  «Kubernetes» — да?.. "), ["kubernetes", "да"]);
        assert_eq!(normalize(""), Vec::<String>::new());
        assert_eq!(normalize("don't"), ["don", "t"]);
    }

    #[test]
    fn word_error_rate_counts_each_kind_of_edit() {
        assert_eq!(wer("a b c d", "a b c d"), 0.0);
        assert_eq!(wer("a b c d", "a x c d"), 0.25, "one substitution");
        assert_eq!(wer("a b c d", "a b d"), 0.25, "one deletion");
        assert_eq!(wer("a b c d", "a b c c d"), 0.25, "one insertion");
        assert_eq!(wer("a b", "x y z w"), 2.0, "more edits than words");
        assert_eq!(wer("Задеплоили на стейдж.", "задеплоили на стейж"), 1.0 / 3.0);
        assert_eq!(wer("", ""), 0.0);
        assert_eq!(wer("", "noise"), 1.0);
    }

    #[test]
    fn character_error_rate_is_finer_than_words() {
        assert_eq!(cer("стейдж", "стейж"), 1.0 / 6.0);
        assert_eq!(cer("abc", "abc"), 0.0);
    }
}
