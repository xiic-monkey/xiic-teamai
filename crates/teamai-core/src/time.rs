//! 时间只有一个表示：Unix 毫秒（i64）。core 不引 chrono，格式化交给 UI。

/// 当前时间戳（毫秒）。
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 毫秒 → 「刚刚 / 3 分钟前 / 2 小时前 / 3 天前 / 2025-12-09」。
pub fn humanize(at: i64, now: i64) -> String {
    if at <= 0 {
        return "—".into();
    }
    let delta = now.saturating_sub(at);
    match delta {
        d if d < 60_000 => "刚刚".into(),
        d if d < 3_600_000 => format!("{} 分钟前", d / 60_000),
        d if d < 86_400_000 => format!("{} 小时前", d / 3_600_000),
        d if d < 30 * 86_400_000 => format!("{} 天前", d / 86_400_000),
        _ => format_date(at),
    }
}

/// 毫秒 → `YYYY-MM-DD`。用朴素算法，避免为格式化拉一个日期库。
pub fn format_date(ms: i64) -> String {
    let (y, m, d) = ymd(ms);
    format!("{y:04}-{m:02}-{d:02}")
}

/// 毫秒 → (年, 月, 日)，按 UTC 计算。cron 判断用。
pub fn ymd(ms: i64) -> (i64, u32, u32) {
    civil_from_days(ms.div_euclid(86_400_000))
}

/// 解析 `YYYY-MM-DD` 为当天 00:00 UTC 的毫秒时间戳。
/// 用于截止日期这类只关心日期的输入；非法日期返回 None。
pub fn parse_date_ms(text: &str) -> Option<i64> {
    let parts: Vec<&str> = text.trim().split('-').collect();
    if parts.len() != 3 {
        return None;
    }
    let y: i64 = parts[0].parse().ok()?;
    let m: u32 = parts[1].parse().ok()?;
    let d: u32 = parts[2].parse().ok()?;
    if parts[0].len() != 4 || parts[1].len() != 2 || parts[2].len() != 2 {
        return None;
    }
    if !(1..=12).contains(&m) || d == 0 || d > 31 {
        return None;
    }
    let ms = days_from_civil(y, m, d) * 86_400_000;
    (ymd(ms) == (y, m, d)).then_some(ms)
}

/// `days_from_civil`：`civil_from_days` 的逆运算。
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m as i64 - 3 } else { m as i64 + 9 };
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// 毫秒 → `YYYY-MM-DD HH:MM`（本地时区偏移由调用方决定，这里用 UTC+8 换算）。
pub fn format_datetime(ms: i64) -> String {
    let shifted = ms + 8 * 3_600_000;
    let days = shifted.div_euclid(86_400_000);
    let rest = shifted.rem_euclid(86_400_000);
    let (y, m, d) = civil_from_days(days);
    let hh = rest / 3_600_000;
    let mm = (rest % 3_600_000) / 60_000;
    format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}")
}

/// Howard Hinnant 的 days → (y, m, d)，无查表、无依赖。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn humanize_buckets() {
        let now = 1_700_000_000_000;
        assert_eq!(humanize(now - 5_000, now), "刚刚");
        assert_eq!(humanize(now - 120_000, now), "2 分钟前");
        assert_eq!(humanize(now - 7_200_000, now), "2 小时前");
        assert_eq!(humanize(now - 2 * 86_400_000, now), "2 天前");
    }

    #[test]
    fn date_formatting() {
        // 2023-11-14T22:13:20Z
        assert_eq!(format_date(1_700_000_000_000), "2023-11-14");
        assert_eq!(format_datetime(1_700_000_000_000), "2023-11-15 06:13");
    }

    #[test]
    fn parse_date_roundtrip_and_rejects_invalid() {
        let ms = parse_date_ms("2026-12-31").unwrap();
        assert_eq!(format_date(ms), "2026-12-31");
        assert_eq!(parse_date_ms("2024-02-29").map(format_date).as_deref(), Some("2024-02-29"));
        assert!(parse_date_ms("2025-02-29").is_none());
        assert!(parse_date_ms("2026-13-01").is_none());
        assert!(parse_date_ms("2026-1-1").is_none());
        assert!(parse_date_ms("abc").is_none());
    }
}
