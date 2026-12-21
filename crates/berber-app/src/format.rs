/// `~/Videos/Berber` rather than the whole home path.
pub fn short_path(path: &std::path::Path) -> String {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => path.display().to_string(),
    }
}

/// `1:02:05`, as stream times are shown.
pub fn clock(at: f64) -> String {
    let total = at.max(0.0) as u64;
    format!("{}:{:02}:{:02}", total / 3600, total / 60 % 60, total % 60)
}

/// `1:12`, or `1:02:05` past an hour.
pub fn seconds(length: f64) -> String {
    let total = length.max(0.0).round() as u64;
    if total >= 3600 {
        return clock(total as f64);
    }
    format!("{}:{:02}", total / 60, total % 60)
}

/// `1:31.0`: minutes, seconds and tenths, as times inside a short are shown.
pub fn tenths(at: f64) -> String {
    let tenths = (at.max(0.0) * 10.0).round() as u64;
    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

/// `8` or `8.5`.
pub fn score(score: f64) -> String {
    if (score - score.round()).abs() < 0.05 {
        format!("{score:.0}")
    } else {
        format!("{score:.1}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_scores() {
        assert_eq!(clock(2465.4), "0:41:05");
        assert_eq!(seconds(72.4), "1:12");
        assert_eq!(seconds(3725.0), "1:02:05");
        assert_eq!(tenths(91.04), "1:31.0");
        assert_eq!(tenths(7.96), "0:08.0");
        assert_eq!(score(8.0), "8");
        assert_eq!(score(8.7), "8.7");
    }
}
