//! How the page of the usage writes its numbers: short in the page, and exact in the tooltips.

/// A number of tokens in a few characters, such as `2.7B`, `16M` or `950`.
pub fn short(number: u64) -> String {
    for (unit, size) in [("B", 1_000_000_000), ("M", 1_000_000), ("K", 1_000)] {
        // What would be rounded up to a whole unit has that unit.
        let rounds_up = size - size / 2_000;
        if number < rounds_up {
            continue;
        }
        let tenths = (number as f64 / (size as f64 / 10.)).round() as u64;
        return match tenths % 10 {
            tenth if tenth > 0 && tenths < 100 => format!("{}.{tenth}{unit}", tenths / 10),
            _ => format!("{}{unit}", grouped((number as f64 / size as f64).round() as u64)),
        };
    }
    number.to_string()
}

/// All digits, such as `2,712,345,678`.
pub fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// How many there are of something. A few thousand fit whole.
pub fn count(number: u64) -> String {
    if number < 10_000 { grouped(number) } else { short(number) }
}

/// An amount of money, without cents if it is large.
pub fn dollars(amount: f64) -> String {
    match amount {
        0.005..99.995 => format!("${amount:.2}"),
        ..0.005 => "<$0.01".into(),
        _ => format!("${}", grouped(amount.round() as u64)),
    }
}

/// The same with its cents.
pub fn cents(amount: f64) -> String {
    let cents = (amount * 100.).round() as u64;
    if cents == 0 { dollars(amount) } else { money(cents) }
}

/// An amount in cents that is exact, so that 0 is nothing.
pub fn money(cents: u64) -> String {
    format!("${}.{:02}", grouped(cents / 100), cents % 100)
}

/// What part of the whole something is.
pub fn share(part: f64, whole: f64) -> String {
    match (part / whole * 100.).round() as u64 {
        0 => "<1%".into(),
        // It isn't all.
        100 if part < whole => ">99%".into(),
        percent => format!("{percent}%"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_stay_short() {
        let numbers = [0, 950, 999, 1_000, 1_240, 12_345, 16_020_000, 2_712_345_678, 41_000_000_000];
        assert_eq!(numbers.map(short), ["0", "950", "999", "1K", "1.2K", "12K", "16M", "2.7B", "41B"]);
        // The next unit begins where the number would be rounded up to it.
        assert_eq!([999_499, 999_500, 999_999, 9_960_000].map(short), ["999K", "1M", "1M", "10M"]);
        assert_eq!([999_499_999, 999_500_000, 1_234_000_000_000].map(short), ["999M", "1B", "1,234B"]);
        assert_eq!([2_214, 9_999, 48_310].map(count), ["2,214", "9,999", "48K"]);
        assert_eq!([7, 1_000, 2_712_345_678].map(grouped), ["7", "1,000", "2,712,345,678"]);
    }

    #[test]
    fn money_is_never_nothing_if_there_is_some() {
        let amounts = [0.0004, 0.005, 1.5, 99.99, 99.996, 1795.23];
        assert_eq!(amounts.map(dollars), ["<$0.01", "$0.01", "$1.50", "$99.99", "$100", "$1,795"]);
        assert_eq!([0.0004, 1.5, 1795.234].map(cents), ["<$0.01", "$1.50", "$1,795.23"]);
        assert_eq!([0, 7, 164, 123_456].map(money), ["$0.00", "$0.07", "$1.64", "$1,234.56"]);
        assert_eq!(
            [0.1, 0.5, 33.4, 99.9, 100.].map(|part| share(part, 100.)),
            ["<1%", "1%", "33%", ">99%", "100%"]
        );
    }
}
