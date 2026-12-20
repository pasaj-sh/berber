//! Masks swear words in text shown on screen: titles, descriptions, chat messages, captions.
//! The audio is never touched, and stored text stays as written, so turning the `censor`
//! setting off needs no new run.

/// Stems that start a swear word; Turkish suffixes follow, so a word matches by its start.
/// "sık" (often) and "amın" are left out: too ambiguous in a transcript.
const STEMS: &[&str] = &[
    "amına", "amina", "amcık", "amcik", "amk", "amq", "aq", "orospu", "oç", "piç", "sik", "siktir",
    "sikiş", "sikis", "yarak", "yarrak", "yarra", "yarağ", "yarag", "göt", "taşak", "tasak", "sıç",
    "fuck", "shit", "bitch",
];

/// Innocent words that start like a swear word.
const SAFE: &[&str] = &[
    "götür", "sıçra", "sikke", "siklet", "sicil", "sicim", "picnic", "pick", "aqua",
];

/// `text` with each swear word masked after its first letter: "sikiyorsa" becomes "s*kiyorsa".
pub fn censor(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    for c in text.chars() {
        if is_word_char(c) {
            word.push(c);
            continue;
        }
        flush(&mut word, &mut out);
        out.push(c);
    }
    flush(&mut word, &mut out);
    out
}

/// [`censor`] when `enabled`, the text as it is otherwise.
pub fn shown(text: &str, enabled: bool) -> String {
    if enabled {
        censor(text)
    } else {
        text.to_string()
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '\''
}

fn flush(word: &mut String, out: &mut String) {
    if is_bad(word) {
        out.push_str(&mask(word));
    } else {
        out.push_str(word);
    }
    word.clear();
}

fn is_bad(word: &str) -> bool {
    let lower = lowercase(word);
    let stem = lower.split('\'').next().unwrap_or_default();
    !SAFE.iter().any(|safe| stem.starts_with(safe)) && STEMS.iter().any(|bad| stem.starts_with(bad))
}

/// Turkish-aware: `I` is the capital of `ı`, `İ` of `i`.
fn lowercase(word: &str) -> String {
    word.chars()
        .map(|c| match c {
            'I' => 'ı',
            'İ' => 'i',
            c => c,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

fn mask(word: &str) -> String {
    let mut chars = word.chars();
    let first = chars.next().unwrap_or_default();
    chars.next();
    format!("{first}*{}", chars.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_stems_with_their_suffixes() {
        assert_eq!(censor("sikiyorsa"), "s*kiyorsa");
        assert_eq!(censor("bu ne amk ya"), "bu ne a*k ya");
        assert_eq!(censor("aq"), "a*");
        assert_eq!(censor("göt"), "g*t");
        assert_eq!(censor("taşaklı bir laf"), "t*şaklı bir laf");
        assert_eq!(censor("siktir git"), "s*ktir git");
        assert_eq!(censor("piçlik"), "p*çlik");
        for stem in STEMS {
            let masked = censor(stem);
            assert_ne!(masked, *stem, "{stem}");
            assert_eq!(masked.chars().nth(1), Some('*'), "{stem}");
        }
    }

    #[test]
    fn leaves_safe_words_and_words_that_only_contain_a_stem() {
        for safe in [
            "götürmek",
            "sıçradı",
            "sikke",
            "siklet",
            "sicil",
            "sicim",
            "picnic",
            "pick",
            "aqua",
            "basit",
            "kasık",
            "sık sık",
            "amın",
            "dokuz",
        ] {
            assert_eq!(censor(safe), safe);
        }
        assert_eq!(
            censor("Götürdüm, sonra GÖTÜRDÜM."),
            "Götürdüm, sonra GÖTÜRDÜM."
        );
    }

    #[test]
    fn apostrophes_and_punctuation() {
        assert_eq!(censor("amk'yı yazdı."), "a*k'yı yazdı.");
        assert_eq!(censor("(fuck!)"), "(f*ck!)");
        assert_eq!(censor("Rust'ı seviyorum"), "Rust'ı seviyorum");
        assert_eq!(censor("pick'i aldım"), "pick'i aldım");
    }

    #[test]
    fn turkish_case() {
        assert_eq!(censor("SIÇTIK"), "S*ÇTIK");
        assert_eq!(censor("Sıçtık"), "S*çtık");
        assert_eq!(
            censor("SIK SIK"),
            "SIK SIK",
            "I lowers to ı, so this is \"sık\""
        );
        assert_eq!(censor("SİKTİR"), "S*KTİR");
        assert_eq!(censor("PİÇ"), "P*Ç");
    }

    #[test]
    fn english_words() {
        assert_eq!(
            censor("What the FUCK is this shit"),
            "What the F*CK is this s*it"
        );
        assert_eq!(censor("bitches"), "b*tches");
        assert_eq!(censor("shipping fast"), "shipping fast");
        assert_eq!(shown("shit", false), "shit");
        assert_eq!(shown("shit", true), "s*it");
    }
}
