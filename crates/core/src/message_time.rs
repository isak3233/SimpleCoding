//! Message timestamps in the viewer's local calendar.
use chrono::{DateTime, Datelike, FixedOffset, Utc};

/// Unix seconds. Zero means the sender supplied no timestamp.
pub fn label(at: i64) -> String {
    if at <= 0 {
        return String::new();
    }
    match (local(at), local(crate::now())) {
        (Some(sent), Some(now)) => format_local(sent, now),
        _ => String::new(),
    }
}

#[cfg(not(target_os = "android"))]
pub(crate) fn local(seconds: i64) -> Option<DateTime<FixedOffset>> {
    Some(
        DateTime::<Utc>::from_timestamp_secs(seconds)?
            .with_timezone(&chrono::Local)
            .fixed_offset(),
    )
}

// Android keeps its timezone data in a packed system file. Ask Bionic for
// the offset at each instant so a DST transition doesn't shift older times.
#[cfg(target_os = "android")]
pub(crate) fn local(seconds: i64) -> Option<DateTime<FixedOffset>> {
    let time: libc::time_t = seconds.try_into().ok()?;
    let mut tm = std::mem::MaybeUninit::uninit();
    // SAFETY: localtime_r writes a complete tm on success, using caller storage.
    let tm = unsafe {
        if libc::localtime_r(&time, tm.as_mut_ptr()).is_null() {
            return None;
        }
        tm.assume_init()
    };
    let offset = FixedOffset::east_opt(tm.tm_gmtoff.try_into().ok()?)?;
    Some(DateTime::<Utc>::from_timestamp_secs(seconds)?.with_timezone(&offset))
}

fn format_local(sent: DateTime<FixedOffset>, now: DateTime<FixedOffset>) -> String {
    let date = sent.date_naive();
    let today = now.date_naive();
    let pattern = if date == today {
        "%H:%M"
    } else if Some(date) == today.pred_opt() {
        "Yesterday %H:%M"
    } else if date.year() == today.year() {
        "%-d %b %H:%M"
    } else {
        "%-d %b %Y %H:%M"
    };
    sent.format(pattern).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_calendar_boundaries() {
        let parse = |s| DateTime::parse_from_rfc3339(s).unwrap();
        let now = parse("2026-04-01T00:15:00+02:00");
        for (sent, expected) in [
            ("2026-04-01T00:03:00+02:00", "00:03"),
            ("2026-03-31T23:59:00+02:00", "Yesterday 23:59"),
            ("2026-03-02T09:05:00+01:00", "2 Mar 09:05"),
            ("2025-12-25T18:42:00+01:00", "25 Dec 2025 18:42"),
        ] {
            assert_eq!(format_local(parse(sent), now), expected);
        }
        assert_eq!(
            format_local(
                parse("2025-12-31T23:50:00-05:00"),
                parse("2026-01-01T00:05:00-05:00")
            ),
            "Yesterday 23:50"
        );
        assert_eq!(label(0), "");
    }
}
