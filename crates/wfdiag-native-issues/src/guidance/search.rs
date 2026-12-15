//! Offline matching against the same closed symptom catalog used for scans.
//! No user input becomes a task ID, provider prompt or saved case field.
use super::{GUIDES, Guide};

/// The text box and palette share a small, transient input budget.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct SymptomQuery(String);

impl SymptomQuery {
    #[must_use]
    pub fn new(text: &str) -> Self {
        Self(text.chars().take(160).collect())
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }

    /// Empty input shows all guides in their normal order. For searches,
    /// preserve catalog order on a tie and show each guide at most once.
    #[must_use]
    pub fn matches(&self) -> Vec<&'static Guide> {
        if self.is_empty() {
            return GUIDES.iter().collect();
        }
        let query = normalize(&self.0);
        let words: Vec<_> = query
            .split_ascii_whitespace()
            .filter(|word| {
                word.len() >= 2
                    && !matches!(
                        *word,
                        "the"
                            | "my"
                            | "is"
                            | "it"
                            | "to"
                            | "of"
                            | "at"
                            | "on"
                            | "up"
                            | "or"
                            | "and"
                            | "in"
                            | "for"
                            | "with"
                            | "keeps"
                            | "keep"
                            | "pc"
                            | "computer"
                            | "no"
                            | "not"
                            | "cannot"
                            | "why"
                            | "does"
                            | "can"
                            | "will"
                            | "get"
                            | "by"
                    )
            })
            .collect();
        let mut ranked: Vec<_> = GUIDES
            .iter()
            .filter_map(|guide| {
                let label = normalize(guide.label);
                let score = if label == query {
                    1_000
                } else {
                    std::iter::once(label.as_str())
                        .chain(guide.aliases.iter().copied())
                        .map(|phrase| strength(&query, &words, phrase))
                        .max()
                        .unwrap_or(0)
                };
                (score > 0).then_some((score, guide))
            })
            .collect();
        ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        ranked.into_iter().map(|(_, guide)| guide).collect()
    }
}

fn normalize(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let words = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    words
        .replace("wi fi", "wifi")
        .replace("blue screen", "bluescreen")
}

fn strength(query: &str, words: &[&str], phrase: &str) -> usize {
    if query == phrase {
        return 900;
    }
    let mut exact = 0;
    let mut prefix = 0;
    for word in words {
        if phrase.split_ascii_whitespace().any(|token| token == *word) {
            exact += 1;
        } else if word.len() >= 3
            && phrase
                .split_ascii_whitespace()
                .any(|token| token.starts_with(word))
        {
            prefix += 1;
        }
    }
    if exact + prefix == 0 {
        return 0;
    }
    // Specific phrases take precedence over one shared word ("slow startup").
    let matched = exact + prefix;
    let all = matched == words.len();
    usize::from(all) * 100
        + exact * 12
        + prefix * 4
        + usize::from(query.len() >= 3 && phrase.starts_with(query)) * 20
}

impl Guide {
    /// Only the fixed guide label is carried through the native command palette.
    #[must_use]
    pub fn palette_tag(&self) -> String {
        format!("guide:{}", self.label)
    }
}

#[must_use]
pub fn guide_from_tag(tag: &str) -> Option<&'static Guide> {
    let label = tag.strip_prefix("guide:")?;
    GUIDES.iter().find(|guide| guide.label == label)
}

#[cfg(test)]
mod tests {
    use super::super::Symptom;
    use super::*;

    #[test]
    fn typical_phrases_find_the_right_problem_first() {
        for (query, expected) in [
            ("my pc is SLOW", Symptom::Slow),
            ("Blue screen of death", Symptom::Crash),
            ("I am getting a BSOD", Symptom::Crash),
            ("Wi-Fi keeps dropping", Symptom::Internet),
            ("my Wi‑Fi keeps disconnecting!", Symptom::Internet),
            ("wifi", Symptom::Internet),
            ("Windows updates failing", Symptom::Update),
            ("C: drive full", Symptom::Space),
            ("battery dies", Symptom::Battery),
            ("games stuttering", Symptom::Gaming),
            ("my headset has no sound", Symptom::Audio),
            ("printer offline", Symptom::Printer),
            ("Defender", Symptom::Security),
            ("why does it wake up?", Symptom::Sleep),
            ("wakes at night", Symptom::Sleep),
            ("slow startup", Symptom::Startup),
            ("boot time", Symptom::Startup),
        ] {
            let matches = SymptomQuery::new(query).matches();
            assert_eq!(
                matches.first().map(|g| g.symptom),
                Some(expected),
                "{query}"
            );
            assert_eq!(
                matches
                    .iter()
                    .map(|g| g.symptom)
                    .collect::<std::collections::HashSet<_>>()
                    .len(),
                matches.len()
            );
        }
    }

    #[test]
    fn selection_is_bounded_to_the_closed_catalog() {
        for guide in GUIDES {
            assert_eq!(
                guide_from_tag(&guide.palette_tag()).unwrap().symptom,
                guide.symptom
            );
            assert_eq!(
                SymptomQuery::new(guide.label).matches()[0].symptom,
                guide.symptom
            );
        }
        for q in [
            "blue screen",
            "run:network_path",
            "guide:network_path",
            "guide:",
        ] {
            assert!(guide_from_tag(q).is_none());
        }
        assert_eq!(SymptomQuery::new("   ").matches().len(), GUIDES.len());
        assert_eq!(
            SymptomQuery::new("🖥".repeat(512).as_str())
                .text()
                .chars()
                .count(),
            160
        );
        for q in ["...", "???", "xyzzy", "my pc", "👩‍💻"] {
            assert!(SymptomQuery::new(q).matches().is_empty(), "{q}");
        }
    }
}
