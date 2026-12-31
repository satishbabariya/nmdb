//! Times as the C library has them: `util::gmtime` (`realm/util/time.cpp`) and `platform_timegm`
//! (`realm/utilities.cpp`), and a clock to measure how long something takes.

#![cfg_attr(not(test), forbid(unsafe_code))]

use std::sync::OnceLock;

const SECONDS_PER_DAY: i64 = 86400;

/// The day number of a date, where 1970-01-01 is 0. The months start at 1.
///
/// Years start in March here, so that the leap day is the last one. 400 years always have the same number of days.
fn days_since_epoch(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let (era, year_of_era) = (year.div_euclid(400), year.rem_euclid(400));
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year - 719_468
}

/// The year, month and day of a day number: the opposite of [`days_since_epoch`].
fn date_of(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let (era, day_of_era) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let month = (shifted_month + 2) % 12 + 1;
    let year = era * 400 + year_of_era + i64::from(month <= 2);
    (year, month, day_of_year - (153 * shifted_month + 2) / 5 + 1)
}

/// The time as `%c` of `strftime` in the locale "C". `None` if the year does not fit in the `tm` of C.
pub(crate) fn time_text(time: i64) -> Option<Vec<u8>> {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (days, seconds) = (time.div_euclid(SECONDS_PER_DAY), time.rem_euclid(SECONDS_PER_DAY));
    let (year, month, day) = date_of(days);
    i32::try_from(year - 1900).ok()?;
    let (weekday, month) = (DAYS[days.rem_euclid(7) as usize], MONTHS[month as usize - 1]);
    let (hour, minute, second) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    Some(format!("{weekday} {month} {day:2} {hour:02}:{minute:02}:{second:02} {year}").into_bytes())
}

/// `platform_timegm(tm)` for a UTC time. The months start at 0, and the years at 1900. Values that are too large count on.
///
/// As in C++, the result is cut to 32 bits, and is -1 if the year does not fit in the `tm` of C.
pub(crate) fn seconds_since_epoch(fields: [i32; 6]) -> i64 {
    let [year, month, day, hour, minute, second] = fields.map(i64::from);
    let days = days_since_epoch(year + 1900 + month.div_euclid(12), month.rem_euclid(12) + 1, day);
    let seconds = days * SECONDS_PER_DAY + hour * 3600 + minute * 60 + second;
    let (year, _, _) = date_of(seconds.div_euclid(SECONDS_PER_DAY));
    if i32::try_from(year - 1900).is_ok() { i64::from(seconds as i32) } else { -1 }
}

/// The nanoseconds since the first call, of a clock that never goes back.
pub(crate) fn monotonic_nanos() -> i64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_nanos() as i64
}

/// Other C libraries have another text for years before 1000, and another limit for the year.
#[cfg(all(test, target_os = "linux", target_env = "gnu"))]
mod tests {
    use super::*;

    /// Compares with the C library.
    #[test]
    fn dates_are_as_in_c() {
        let times = (-400_000..400_000).map(|n: i64| n * 7_919_317).chain([
            0,
            -1,
            951_782_400,
            4_107_542_399,
            i64::from(i32::MAX),
        ]);
        for time in times {
            // SAFETY: a `tm` with only zeros is valid, and the functions only use the arguments.
            let (text, tm) = unsafe {
                let mut tm: libc::tm = core::mem::zeroed();
                assert!(!libc::gmtime_r(&time, &mut tm).is_null());
                let mut text = [0u8; 100];
                let len = libc::strftime(text.as_mut_ptr().cast(), text.len(), c"%c".as_ptr(), &tm);
                (text[..len].to_vec(), tm)
            };
            assert_eq!(time_text(time).unwrap(), text, "{time}");
            let fields = [tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec];
            assert_eq!(seconds_since_epoch(fields), i64::from(time as i32), "{time}");
        }
    }

    #[test]
    fn values_that_are_too_large_count_on() {
        let odd = [
            [70, 13, 0, 0, 0, 0],
            [101, 1, 31, 25, 61, 61],
            [70, -1, -40, -5, -70, 99],
            [100, 24, 366, 0, 0, 0],
            [i32::MAX, 11, 31, 23, 59, 59],
            [i32::MAX, 11, 31, 23, 59, 60],
            [i32::MAX, 12, 1, 0, 0, 0],
            [i32::MAX, 12, 0, 0, 0, 0],
        ];
        for fields in odd {
            // SAFETY: as above.
            let expected = unsafe {
                let mut tm: libc::tm = core::mem::zeroed();
                [tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec] = fields;
                libc::timegm(&mut tm)
            };
            assert_eq!(seconds_since_epoch(fields), i64::from(expected as i32), "{fields:?}");
        }
    }
}
