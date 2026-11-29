use chrono::NaiveDate;
use unicode_width::UnicodeWidthStr;

pub fn human(n: u64) -> String {
    let f = n as f64;
    let (v, s) = match n {
        0..1_000 => return n.to_string(),
        1_000..1_000_000 => (f / 1e3, "K"),
        1_000_000..1_000_000_000 => (f / 1e6, "M"),
        _ => (f / 1e9, "B"),
    };
    if v >= 99.95 {
        format!("{v:.0}{s}")
    } else if v >= 9.995 {
        format!("{v:.1}{s}")
    } else {
        format!("{v:.2}{s}")
    }
}

pub fn human_f(n: f64) -> String {
    human(n.max(0.0).round() as u64)
}

pub fn krw(usd: f64, rate: f64) -> String {
    let rounded = format!("{:.1}", (usd * rate).max(0.0));
    let (raw, fraction) = rounded.split_once('.').unwrap();
    let mut result = String::from("₩ ");
    for (i, c) in raw.chars().enumerate() {
        if i > 0 && (raw.len() - i).is_multiple_of(3) {
            result.push(',');
        }
        result.push(c);
    }
    format!("{result}.{fraction}")
}

pub fn dur(secs: i64) -> String {
    if secs <= 0 {
        return "now".into();
    }
    let (d, h, m) = (secs / 86400, secs % 86400 / 3600, secs % 3600 / 60);
    if d > 0 {
        format!("{d}d{h}h")
    } else if h > 0 {
        format!("{h}h{m:02}m")
    } else {
        format!("{}m", m.max(1))
    }
}

pub fn ago(secs: i64) -> String {
    let s = secs.max(0);
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

pub fn nice_ceil(v: u64) -> u64 {
    let v = v.max(1);
    let mut p = 1u64;
    while let Some(next) = p.checked_mul(10).filter(|&next| next <= v) {
        p = next;
    }
    for m in [1.0, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0] {
        let c = (p as f64 * m) as u64;
        if c >= v {
            return c;
        }
    }
    p.saturating_mul(10)
}

pub fn md(d: NaiveDate) -> String {
    d.format("%-m/%-d").to_string()
}

pub fn ellipsize(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    if width == 0 {
        return String::new();
    }
    let mut end = 0;
    for (i, ch) in text.char_indices() {
        let next = i + ch.len_utf8();
        if text[..next].width() > width - 1 {
            break;
        }
        end = next;
    }
    format!("{}…", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn won_uses_grouping_and_one_decimal() {
        for (value, expected) in [
            (0.0, "₩ 0.0"),
            (999.9, "₩ 999.9"),
            (1335.4, "₩ 1,335.4"),
            (1234567.8, "₩ 1,234,567.8"),
            (999.94, "₩ 999.9"),
            (999.96, "₩ 1,000.0"),
            (0.04, "₩ 0.0"),
            (0.06, "₩ 0.1"),
        ] {
            assert_eq!(krw(value, 1.0), expected);
        }
        assert_eq!(krw(1.0, 1335.4), "₩ 1,335.4");
    }

    #[test]
    fn human_keeps_three_significant_digits() {
        assert_eq!(human(950), "950");
        assert_eq!(human(12_345), "12.3K");
        assert_eq!(human(1_234_567), "1.23M");
        assert_eq!(human(2_460_000_000), "2.46B");
        assert_eq!(human(u64::MAX).is_empty(), false);
    }

    #[test]
    fn nice_ceil_rounds_up_to_clean_values() {
        assert_eq!(nice_ceil(350_000_000), 400_000_000);
        assert_eq!(nice_ceil(0), 1);
        assert_eq!(nice_ceil(u64::MAX), u64::MAX);
    }

    #[test]
    fn ellipsize_counts_wide_characters() {
        assert_eq!(ellipsize("tokendex", 20), "tokendex");
        assert_eq!(ellipsize("모델모델모델", 7), "모델모…");
        assert_eq!(ellipsize("abc", 0), "");
    }
}
