//! Days and times as the person's machine sees them: the local day, the
//! UTC offset every call passes, `YYYY-MM-DD` and the words around them.

use chrono::{DateTime, Datelike as _, Local, NaiveDate, Utc};

use crate::i18n::Messages;

/// The local day on this machine.
pub fn today() -> NaiveDate {
    Local::now().date_naive()
}

/// This machine's current offset from UTC, in minutes (`utc_offset`).
pub fn utc_offset_minutes() -> i32 {
    Local::now().offset().local_minus_utc() / 60
}

/// A day typed on the command line: `today`, `tomorrow` (or the same word
/// in the person's language) or `YYYY-MM-DD`.
pub fn parse_day(text: &str, today: NaiveDate) -> Option<NaiveDate> {
    let word = text.trim().to_lowercase().replace('\u{2019}', "'");
    match word.as_str() {
        "today" | "hoje" | "hoy" | "aujourd'hui" => Some(today),
        "tomorrow" | "amanhã" | "amanha" | "mañana" | "manana" | "demain" => today.succ_opt(),
        _ => NaiveDate::parse_from_str(&word, "%Y-%m-%d").ok(),
    }
}

/// `2026-12-01` as the API writes a day.
pub fn iso(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

/// A day the API sent (`YYYY-MM-DD`).
pub fn parse_iso(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

/// "Tuesday 1 December", in each language's order.
pub fn long(m: &Messages, day: NaiveDate) -> String {
    m.t(
        "date.long",
        &[
            ("weekday", &weekday(m, day, false)),
            ("day", &day.day().to_string()),
            ("month", &month(m, day, false)),
        ],
    )
}

/// "30 Oct".
pub fn short(m: &Messages, day: NaiveDate) -> String {
    m.t(
        "date.short",
        &[
            ("day", &day.day().to_string()),
            ("month", &month(m, day, true)),
        ],
    )
}

fn weekday(m: &Messages, day: NaiveDate, abbreviated: bool) -> String {
    let group = if abbreviated {
        "weekday_short"
    } else {
        "weekday"
    };
    m.t(
        &format!("date.{group}.{}", day.weekday().num_days_from_sunday()),
        &[],
    )
}

fn month(m: &Messages, day: NaiveDate, abbreviated: bool) -> String {
    let group = if abbreviated { "month_short" } else { "month" };
    m.t(&format!("date.{group}.{}", day.month()), &[])
}

/// A day as a reason names it, as Home does: the short weekday within a
/// week either way ("Wed"), else the day and month ("30 Oct").
pub fn reason_day(m: &Messages, day: NaiveDate, today: NaiveDate) -> String {
    if (day - today).num_days().abs() < 7 {
        weekday(m, day, true)
    } else {
        short(m, day)
    }
}

/// A day relative to today: "today", "tomorrow", else as a reason names it.
pub fn relative_day(m: &Messages, day: NaiveDate, today: NaiveDate) -> String {
    match (day - today).num_days() {
        0 => m.t("date.today", &[]),
        1 => m.t("date.tomorrow", &[]),
        _ => reason_day(m, day, today),
    }
}

/// "09:30" in this machine's zone, from an RFC 3339 time.
pub fn clock(time: &str) -> Option<String> {
    DateTime::parse_from_rfc3339(time)
        .ok()
        .map(|time| time.with_timezone(&Local).format("%H:%M").to_string())
}

/// When an RFC 3339 time is, for ordering; `None` for anything else.
pub fn instant(time: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(time)
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

/// How long ago `then` was: "now", "5 min", "3 h", "2 d", else the day.
pub fn age(m: &Messages, then: &str, now: DateTime<Utc>) -> String {
    let Some(then) = instant(then) else {
        return String::new();
    };
    let minutes = (now - then).num_minutes().max(0);
    let count = |key: &str, n: i64| m.t(key, &[("count", &n.to_string())]);
    if minutes < 1 {
        m.t("age.now", &[])
    } else if minutes < 60 {
        count("age.minutes", minutes)
    } else if minutes < 60 * 24 {
        count("age.hours", minutes / 60)
    } else if minutes < 60 * 24 * 30 {
        count("age.days", minutes / (60 * 24))
    } else {
        short(m, then.with_timezone(&Local).date_naive())
    }
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;
    use crate::i18n::Locale;

    const ALL: [Locale; 4] = [Locale::En, Locale::PtPt, Locale::EsEs, Locale::Fr];

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    #[test]
    fn days_are_read_as_words_or_dates() {
        let today = day(2026, 11, 30);
        assert_eq!(parse_day("today", today), Some(today));
        assert_eq!(parse_day(" Tomorrow ", today), Some(day(2026, 12, 1)));
        assert_eq!(parse_day("amanhã", today), Some(day(2026, 12, 1)));
        assert_eq!(parse_day("aujourd\u{2019}hui", today), Some(today));
        assert_eq!(parse_day("2026-12-24", today), Some(day(2026, 12, 24)));
        assert_eq!(parse_day("24/12/2026", today), None);
        assert_eq!(parse_day("2026-02-30", today), None);
        assert_eq!(parse_day("", today), None);
        assert_eq!(iso(day(2026, 1, 5)), "2026-01-05");
    }

    #[test]
    fn long_dates_follow_each_language() {
        let tuesday = day(2026, 12, 1);
        let want = [
            "Tuesday 1 December",
            "terça-feira, 1 de dezembro",
            "martes, 1 de diciembre",
            "mardi 1 décembre",
        ];
        for (locale, want) in ALL.into_iter().zip(want) {
            assert_eq!(long(&Messages::new(locale), tuesday), want);
        }
    }

    #[test]
    fn every_weekday_and_month_has_a_name_in_every_language() {
        for locale in ALL {
            let m = Messages::new(locale);
            for n in 0..7 {
                for group in ["weekday", "weekday_short"] {
                    let key = format!("date.{group}.{n}");
                    assert_ne!(m.t(&key, &[]), key, "{} {key}", locale.tag());
                }
            }
            for n in 1..=12 {
                for group in ["month", "month_short"] {
                    let key = format!("date.{group}.{n}");
                    assert_ne!(m.t(&key, &[]), key, "{} {key}", locale.tag());
                }
            }
        }
    }

    #[test]
    fn relative_days_say_today_tomorrow_a_weekday_or_a_date() {
        let m = Messages::new(Locale::En);
        let today = day(2026, 11, 30);
        assert_eq!(relative_day(&m, today, today), "today");
        assert_eq!(relative_day(&m, day(2026, 12, 1), today), "tomorrow");
        assert_eq!(relative_day(&m, day(2026, 12, 3), today), "Thu");
        assert_eq!(relative_day(&m, day(2026, 11, 27), today), "Fri");
        assert_eq!(relative_day(&m, day(2026, 12, 24), today), "24 Dec");
    }

    #[test]
    fn ages_are_short_and_end_in_a_date() {
        let m = Messages::new(Locale::En);
        let now = Utc::now();
        let ago = |d: Duration| (now - d).to_rfc3339();
        assert_eq!(age(&m, &ago(Duration::seconds(5)), now), "now");
        assert_eq!(age(&m, &ago(Duration::minutes(5)), now), "5 min");
        assert_eq!(age(&m, &ago(Duration::hours(3)), now), "3 h");
        assert_eq!(age(&m, &ago(Duration::days(2)), now), "2 d");
        assert!(!age(&m, &ago(Duration::days(90)), now).contains(" d"));
        assert_eq!(age(&m, "not a time", now), "");
    }
}
