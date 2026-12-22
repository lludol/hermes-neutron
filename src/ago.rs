//! How long ago something happened, in a few characters.

use std::time::{SystemTime, UNIX_EPOCH};

/// The current time in seconds since the Unix epoch, as the gateway counts it.
pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0., |it| it.as_secs_f64())
}

/// Whole minutes, hours or days, such as `5m`, `3h` or `12d`.
pub fn ago(then: f64, now: f64) -> String {
    // The gateway's clock can be a little ahead of ours.
    let minutes = ((now - then).max(0.) / 60.) as u64;
    match minutes {
        0 => "now".into(),
        1..60 => format!("{minutes}m"),
        60..1440 => format!("{}h", minutes / 60),
        _ => format!("{}d", minutes / 1440),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_largest_unit() {
        let after = |seconds: f64| ago(1_000_000., 1_000_000. + seconds);
        assert_eq!(after(-5.), "now");
        assert_eq!(after(59.), "now");
        assert_eq!(after(60.), "1m");
        assert_eq!(after(3599.), "59m");
        assert_eq!(after(3600.), "1h");
        assert_eq!(after(86399.), "23h");
        assert_eq!(after(86400.), "1d");
        assert_eq!(after(400. * 86400.), "400d");
    }
}
