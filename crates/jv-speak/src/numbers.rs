//! Numbers in words, the British way ("one hundred and five").

const ONES: [&str; 20] = [
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];
const TENS: [&str; 10] = [
    "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];
const SCALES: [(u64, &str); 5] = [
    (1_000_000_000_000_000, "quadrillion"),
    (1_000_000_000_000, "trillion"),
    (1_000_000_000, "billion"),
    (1_000_000, "million"),
    (1_000, "thousand"),
];

pub fn cardinal(n: u64) -> String {
    if n >= 1_000_000_000_000_000_000 {
        return digits(&n.to_string());
    }
    let mut parts: Vec<String> = vec![];
    let mut rest = n;
    for (scale, name) in SCALES {
        if rest >= scale {
            parts.push(format!("{} {name}", below_thousand(rest / scale)));
            rest %= scale;
        }
    }
    if rest > 0 || parts.is_empty() {
        let and = !parts.is_empty() && rest < 100;
        parts.push(format!(
            "{}{}",
            if and { "and " } else { "" },
            below_thousand(rest)
        ));
    }
    parts.join(" ")
}

fn below_thousand(n: u64) -> String {
    let (h, r) = (n / 100, n % 100);
    match (h, r) {
        (0, _) => below_hundred(r),
        (_, 0) => format!("{} hundred", ONES[h as usize]),
        _ => format!("{} hundred and {}", ONES[h as usize], below_hundred(r)),
    }
}

fn below_hundred(n: u64) -> String {
    if n < 20 {
        return ONES[n as usize].into();
    }
    let (t, o) = (TENS[(n / 10) as usize], (n % 10) as usize);
    if o == 0 {
        t.into()
    } else {
        format!("{t} {}", ONES[o])
    }
}

pub fn ordinal(n: u64) -> String {
    let words = cardinal(n);
    let (head, last) = match words.rfind(' ') {
        Some(i) => (&words[..=i], &words[i + 1..]),
        None => ("", words.as_str()),
    };
    let last = match last {
        "one" => "first".into(),
        "two" => "second".into(),
        "three" => "third".into(),
        "five" => "fifth".into(),
        "eight" => "eighth".into(),
        "nine" => "ninth".into(),
        "twelve" => "twelfth".into(),
        t if t.ends_with('y') => format!("{}ieth", &t[..t.len() - 1]),
        t => format!("{t}th"),
    };
    format!("{head}{last}")
}

/// Digit by digit; anything that is not a digit is skipped.
pub fn digits(s: &str) -> String {
    s.chars()
        .filter_map(|c| c.to_digit(10))
        .map(|d| ONES[d as usize])
        .collect::<Vec<_>>()
        .join(" ")
}

/// "nineteen ninety-nine", "twenty twenty-six", "two thousand and five".
pub fn year(n: u64) -> String {
    let (c, r) = (n / 100, n % 100);
    if !(1100..2100).contains(&n) || (2000..2010).contains(&n) {
        cardinal(n)
    } else if r == 0 {
        format!("{} hundred", below_hundred(c))
    } else if r < 10 {
        format!("{} oh {}", below_hundred(c), ONES[r as usize])
    } else {
        format!("{} {}", below_hundred(c), below_hundred(r))
    }
}

/// A plain number as written: commas, one decimal point, a leading zero kept as digits.
pub fn plain(s: &str) -> String {
    let s: String = s.chars().filter(|c| *c != ',').collect();
    let (whole, part) = match s.split_once('.') {
        Some((w, p)) => (w, Some(p)),
        None => (s.as_str(), None),
    };
    let head = if whole.is_empty() {
        "zero".into()
    } else if (whole.len() > 1 && whole.starts_with('0')) || whole.len() > 18 {
        digits(whole)
    } else {
        whole
            .parse()
            .map(cardinal)
            .unwrap_or_else(|_| digits(whole))
    };
    match part {
        Some(p) if !p.is_empty() => format!("{head} point {}", digits(p)),
        _ => head,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        for (n, w) in [
            (0, "zero"),
            (13, "thirteen"),
            (42, "forty two"),
            (100, "one hundred"),
            (105, "one hundred and five"),
            (1500, "one thousand five hundred"),
            (2026, "two thousand and twenty six"),
            (1_000_001, "one million and one"),
            (
                12_345_678,
                "twelve million three hundred and forty five thousand six hundred and seventy eight",
            ),
        ] {
            assert_eq!(cardinal(n), w);
        }
        for (n, w) in [
            (1, "first"),
            (12, "twelfth"),
            (20, "twentieth"),
            (21, "twenty first"),
            (100, "one hundredth"),
            (3, "third"),
            (9, "ninth"),
        ] {
            assert_eq!(ordinal(n), w);
        }
        for (n, w) in [
            (1999, "nineteen ninety nine"),
            (1900, "nineteen hundred"),
            (1905, "nineteen oh five"),
            (2000, "two thousand"),
            (2007, "two thousand and seven"),
            (2026, "twenty twenty six"),
        ] {
            assert_eq!(year(n), w);
        }
        assert_eq!(
            plain("1,250.05"),
            "one thousand two hundred and fifty point zero five"
        );
        assert_eq!(plain("007"), "zero zero seven");
        assert_eq!(plain("99999999999999999999999"), digits(&"9".repeat(23)));
        assert!(cardinal(u64::MAX).starts_with("one eight four"));
    }
}
