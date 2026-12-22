//! 可扩展日历源接口（`CalendarSource`）与内置实现（公历 + 中国农历 1900–2100）。
//!
//! 后续如需接入其他国家/地区法定节假日或 `.ics` 订阅源，只需实现 `CalendarSource`
//! 并注册到 `CalendarRegistry` 即可。

use std::collections::HashSet;

use chrono::{Datelike, Duration, NaiveDate};

/// 某一天由单个日历源给出的标注信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayAnnotation {
    /// 显示在月历单元格内的短标签（如「冬至」「初一」「元旦」）。
    pub short_label: String,
    /// 显示在选中日期详情区域的完整描述（如「二十四节气 · 冬至」）。
    pub detail: Option<String>,
    /// 是否使用主题强调色高亮（节气、节日、初一月名）。
    pub is_highlight: bool,
}

/// 日历源元信息（用于 UI 展示开关与说明）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalendarSourceInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub always_enabled: bool,
}

/// 统一日历源接口。
pub trait CalendarSource {
    fn info(&self) -> CalendarSourceInfo;
    fn annotate(&self, date: NaiveDate) -> Option<DayAnnotation>;
}

/// 内置公历日历源。
pub struct GregorianSource;

impl CalendarSource for GregorianSource {
    fn info(&self) -> CalendarSourceInfo {
        CalendarSourceInfo {
            id: "gregorian",
            name: "公历",
            description: "内置核心 · 始终开启",
            always_enabled: true,
        }
    }

    fn annotate(&self, date: NaiveDate) -> Option<DayAnnotation> {
        let (label, detail) = match (date.month(), date.day()) {
            (1, 1) => ("元旦", "公历节日 · 元旦"),
            (5, 1) => ("劳动节", "公历节日 · 国际劳动节"),
            (10, 1) => ("国庆节", "公历节日 · 国庆节"),
            _ => return None,
        };
        Some(DayAnnotation {
            short_label: label.to_string(),
            detail: Some(detail.to_string()),
            is_highlight: true,
        })
    }
}

/// 中国农历日期结构。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LunarDate {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub is_leap: bool,
}

/// 内置中国农历日历源（含农历月日、二十四节气、传统节日）。
pub struct ChineseLunarSource;

impl CalendarSource for ChineseLunarSource {
    fn info(&self) -> CalendarSourceInfo {
        CalendarSourceInfo {
            id: "chinese_lunar",
            name: "中国农历",
            description: "农历 · 二十四节气 · 传统节日",
            always_enabled: false,
        }
    }

    fn annotate(&self, date: NaiveDate) -> Option<DayAnnotation> {
        let lunar = solar_to_lunar(date)?;
        // 1. 传统节日优先
        if let Some((short, detail)) = traditional_festival(date, lunar) {
            return Some(DayAnnotation {
                short_label: short.to_string(),
                detail: Some(detail.to_string()),
                is_highlight: true,
            });
        }
        // 2. 二十四节气次之
        if let Some(term) = solar_term(date) {
            return Some(DayAnnotation {
                short_label: term.to_string(),
                detail: Some(format!("二十四节气 · {term}")),
                is_highlight: true,
            });
        }
        // 3. 普通农历日期（初一显示月名并高亮）
        if lunar.day == 1 {
            let month_name = format!(
                "{}{}",
                if lunar.is_leap { "闰" } else { "" },
                LUNAR_MONTHS[(lunar.month - 1) as usize]
            );
            return Some(DayAnnotation {
                short_label: month_name,
                detail: None,
                is_highlight: true,
            });
        }
        Some(DayAnnotation {
            short_label: LUNAR_DAYS[(lunar.day - 1) as usize].to_string(),
            detail: None,
            is_highlight: false,
        })
    }
}

/// 日历源注册表，统一管理启停状态并汇总日期标注。
pub struct CalendarRegistry {
    sources: Vec<Box<dyn CalendarSource>>,
    disabled: HashSet<&'static str>,
}

impl Default for CalendarRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl CalendarRegistry {
    pub fn new() -> Self {
        let sources: Vec<Box<dyn CalendarSource>> =
            vec![Box::new(GregorianSource), Box::new(ChineseLunarSource)];
        Self {
            sources,
            disabled: HashSet::new(),
        }
    }

    pub fn sources(&self) -> Vec<CalendarSourceInfo> {
        self.sources.iter().map(|s| s.info()).collect()
    }

    pub fn is_enabled(&self, id: &str) -> bool {
        if let Some(src) = self.sources.iter().find(|s| s.info().id == id) {
            if src.info().always_enabled {
                return true;
            }
            return !self.disabled.contains(src.info().id);
        }
        false
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) {
        if let Some(src) = self.sources.iter().find(|s| s.info().id == id) {
            let info = src.info();
            if info.always_enabled {
                return;
            }
            if enabled {
                self.disabled.remove(info.id);
            } else {
                self.disabled.insert(info.id);
            }
        }
    }

    /// 返回月历单元格中应显示的主标注。
    /// 优先级：公历节日 > 农历传统节日/节气 > 农历普通日期。
    pub fn primary_annotation(&self, date: NaiveDate) -> Option<DayAnnotation> {
        let mut fallback: Option<DayAnnotation> = None;
        for src in &self.sources {
            let info = src.info();
            if !info.always_enabled && self.disabled.contains(info.id) {
                continue;
            }
            if let Some(ann) = src.annotate(date) {
                if ann.detail.is_some() {
                    return Some(ann);
                }
                if fallback.is_none() {
                    fallback = Some(ann);
                }
            }
        }
        fallback
    }

    /// 返回选中日期的全部详情标签（节气、节日等）。
    pub fn detail_tags(&self, date: NaiveDate) -> Vec<String> {
        let mut tags = Vec::new();
        for src in &self.sources {
            let info = src.info();
            if !info.always_enabled && self.disabled.contains(info.id) {
                continue;
            }
            if let Some(ann) = src.annotate(date)
                && let Some(detail) = ann.detail
                && !tags.contains(&detail)
            {
                tags.push(detail);
            }
        }
        tags
    }

    /// 返回选中日期的辅助日期行（启用农历时返回「农历冬月十四」，否则返回 ISO 周数）。
    pub fn subtitle_line(&self, date: NaiveDate) -> String {
        if self.is_enabled("chinese_lunar")
            && let Some(text) = lunar_full_string(date)
        {
            return text;
        }
        format!("第 {} 周", date.iso_week().week())
    }
}

/// 返回指定年月的周一为首日完整月历格子（35 或 42 天）。
pub fn month_grid_dates(year: i32, month: u32) -> Vec<NaiveDate> {
    let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else {
        return Vec::new();
    };
    let start_offset = first.weekday().num_days_from_monday() as i64;
    let start = first - Duration::days(start_offset);

    let days_in_month = days_in_solar_month(year, month) as i64;
    let needed = start_offset + days_in_month;
    let total = if needed <= 35 { 35 } else { 42 };

    (0..total).map(|i| start + Duration::days(i)).collect()
}

pub fn days_in_solar_month(year: i32, month: u32) -> u32 {
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let first = NaiveDate::from_ymd_opt(year, month, 1).expect("valid date");
    let next = NaiveDate::from_ymd_opt(ny, nm, 1).expect("valid date");
    (next - first).num_days() as u32
}

pub fn weekday_cn(date: NaiveDate) -> &'static str {
    const NAMES: [&str; 7] = [
        "星期一",
        "星期二",
        "星期三",
        "星期四",
        "星期五",
        "星期六",
        "星期日",
    ];
    NAMES[date.weekday().num_days_from_monday() as usize]
}

/// 返回完整农历文本（如「农历冬月十四」）。
pub fn lunar_full_string(date: NaiveDate) -> Option<String> {
    let lunar = solar_to_lunar(date)?;
    let prefix = if lunar.is_leap { "闰" } else { "" };
    let m_name = LUNAR_MONTHS[(lunar.month - 1) as usize];
    let d_name = LUNAR_DAYS[(lunar.day - 1) as usize];
    Some(format!("农历{prefix}{m_name}{d_name}"))
}

fn traditional_festival(date: NaiveDate, lunar: LunarDate) -> Option<(&'static str, &'static str)> {
    if lunar.is_leap {
        return None;
    }
    match (lunar.month, lunar.day) {
        (1, 1) => return Some(("春节", "传统节日 · 春节")),
        (1, 15) => return Some(("元宵", "传统节日 · 元宵节")),
        (5, 5) => return Some(("端午", "传统节日 · 端午节")),
        (7, 7) => return Some(("七夕", "传统节日 · 七夕节")),
        (8, 15) => return Some(("中秋", "传统节日 · 中秋节")),
        (9, 9) => return Some(("重阳", "传统节日 · 重阳节")),
        (12, 8) => return Some(("腊八", "传统节日 · 腊八节")),
        _ => {}
    }
    // 判断除夕（次日为农历正月初一）
    let next = date + Duration::days(1);
    if let Some(next_lunar) = solar_to_lunar(next)
        && !next_lunar.is_leap
        && next_lunar.month == 1
        && next_lunar.day == 1
    {
        return Some(("除夕", "传统节日 · 除夕"));
    }
    None
}

// ── 农历转换（1900–2100 标准位图算法） ──────────────────────────────────────

const LUNAR_MONTHS: [&str; 12] = [
    "正月", "二月", "三月", "四月", "五月", "六月", "七月", "八月", "九月", "十月", "冬月", "腊月",
];

const LUNAR_DAYS: [&str; 30] = [
    "初一", "初二", "初三", "初四", "初五", "初六", "初七", "初八", "初九", "初十", "十一", "十二",
    "十三", "十四", "十五", "十六", "十七", "十八", "十九", "二十", "廿一", "廿二", "廿三", "廿四",
    "廿五", "廿六", "廿七", "廿八", "廿九", "三十",
];

#[rustfmt::skip]
const LUNAR_INFO: [u32; 201] = [
    0x04bd8, 0x04ae0, 0x0a570, 0x054d5, 0x0d260, 0x0d950, 0x16554, 0x056a0, 0x09ad0, 0x055d2, // 1900-1909
    0x04ae0, 0x0a5b6, 0x0a4d0, 0x0d250, 0x1d255, 0x0b540, 0x0d6a0, 0x0ada2, 0x095b0, 0x14977, // 1910-1919
    0x04970, 0x0a4b0, 0x0b4b5, 0x06a50, 0x06d40, 0x1ab54, 0x02b60, 0x09570, 0x052f2, 0x04970, // 1920-1929
    0x06566, 0x0d4a0, 0x0ea50, 0x06e95, 0x05ad0, 0x02b60, 0x186e3, 0x092e0, 0x1c8d7, 0x0c950, // 1930-1939
    0x0d4a0, 0x1d8a6, 0x0b550, 0x056a0, 0x1a5b4, 0x025d0, 0x092d0, 0x0d2b2, 0x0a950, 0x0b557, // 1940-1949
    0x06ca0, 0x0b550, 0x15355, 0x04da0, 0x0a5d0, 0x14573, 0x052d0, 0x0a9a8, 0x0e950, 0x06aa0, // 1950-1959
    0x0aea6, 0x0ab50, 0x04b60, 0x0aae4, 0x0a570, 0x05260, 0x0f263, 0x0d950, 0x05b57, 0x056a0, // 1960-1969
    0x096d0, 0x04dd5, 0x04ad0, 0x0a4d0, 0x0d4d4, 0x0d250, 0x0d558, 0x0b540, 0x0b5a0, 0x195a6, // 1970-1979
    0x095b0, 0x049b0, 0x0a974, 0x0a4b0, 0x0b27a, 0x06a50, 0x06d40, 0x0af46, 0x0ab60, 0x09570, // 1980-1989
    0x04af5, 0x04970, 0x064b0, 0x074a3, 0x0ea50, 0x06b58, 0x055c0, 0x0ab60, 0x096d5, 0x092e0, // 1990-1999
    0x0c960, 0x0d954, 0x0d4a0, 0x0da50, 0x07552, 0x056a0, 0x0abb7, 0x025d0, 0x092d0, 0x0cab5, // 2000-2009
    0x0a950, 0x0b4a0, 0x0baa4, 0x0ad50, 0x055d9, 0x04ba0, 0x0a5b0, 0x15176, 0x052b0, 0x0a930, // 2010-2019
    0x07954, 0x06aa0, 0x0ad50, 0x05b52, 0x04b60, 0x0a6e6, 0x0a4e0, 0x0d260, 0x0ea65, 0x0d530, // 2020-2029
    0x05aa0, 0x076a3, 0x096d0, 0x04afb, 0x04ad0, 0x0a4d0, 0x1d0b6, 0x0d250, 0x0d520, 0x0dd45, // 2030-2039
    0x0b5a0, 0x056d0, 0x055b2, 0x049b0, 0x0a577, 0x0a4b0, 0x0aa50, 0x1b255, 0x06d20, 0x0ada0, // 2040-2049
    0x14b63, 0x09370, 0x049f8, 0x04970, 0x064b0, 0x168a6, 0x0ea50, 0x06b20, 0x1a6c4, 0x0aae0, // 2050-2059
    0x0a2e0, 0x0d2e3, 0x0c960, 0x0d557, 0x0d4a0, 0x0da50, 0x05d55, 0x056a0, 0x0a6d0, 0x055d4, // 2060-2069
    0x052d0, 0x0a9b8, 0x0a950, 0x0b4a0, 0x0b6a6, 0x0ad50, 0x055a0, 0x0aba4, 0x0a5b0, 0x052b0, // 2070-2079
    0x0b273, 0x06930, 0x07337, 0x06aa0, 0x0ad50, 0x14b55, 0x04b60, 0x0a570, 0x054e4, 0x0d160, // 2080-2089
    0x0e968, 0x0d520, 0x0daa0, 0x16aa6, 0x056d0, 0x04ae0, 0x0a9d4, 0x0a2d0, 0x0d150, 0x0f252, // 2090-2099
    0x0d520,                                                                                 // 2100
];

fn leap_month(year: i32) -> u8 {
    (LUNAR_INFO[(year - 1900) as usize] & 0xf) as u8
}

fn leap_days(year: i32) -> i64 {
    if leap_month(year) != 0 {
        if (LUNAR_INFO[(year - 1900) as usize] & 0x10000) != 0 {
            30
        } else {
            29
        }
    } else {
        0
    }
}

fn lunar_month_days(year: i32, month: u8) -> i64 {
    if (LUNAR_INFO[(year - 1900) as usize] & (0x10000 >> month)) != 0 {
        30
    } else {
        29
    }
}

fn lunar_year_days(year: i32) -> i64 {
    let info = LUNAR_INFO[(year - 1900) as usize];
    let mut sum = 348i64;
    let mut mask = 0x8000u32;
    while mask > 0x8 {
        if (info & mask) != 0 {
            sum += 1;
        }
        mask >>= 1;
    }
    sum + leap_days(year)
}

pub fn solar_to_lunar(date: NaiveDate) -> Option<LunarDate> {
    if !(1900..=2100).contains(&date.year()) {
        return None;
    }
    let base = NaiveDate::from_ymd_opt(1900, 1, 31)?;
    let mut offset = (date - base).num_days();
    if offset < 0 {
        return None;
    }

    let mut year = 1900i32;
    while year <= 2100 {
        let days = lunar_year_days(year);
        if offset < days {
            break;
        }
        offset -= days;
        year += 1;
    }

    let leap = leap_month(year);
    let mut is_leap = false;
    let mut month = 1u8;
    while month <= 12 {
        let mdays = if is_leap {
            leap_days(year)
        } else {
            lunar_month_days(year, month)
        };
        if offset < mdays {
            break;
        }
        offset -= mdays;

        if leap > 0 && month == leap && !is_leap {
            is_leap = true;
            continue;
        }
        if is_leap {
            is_leap = false;
        }
        month += 1;
    }

    Some(LunarDate {
        year,
        month,
        day: (offset + 1) as u8,
        is_leap,
    })
}

// ── 二十四节气（1900–2100 天文分钟偏移表） ──────────────────────────────────

const SOLAR_TERM_NAMES: [&str; 24] = [
    "小寒", "大寒", "立春", "雨水", "惊蛰", "春分", "清明", "谷雨", "立夏", "小满", "芒种", "夏至",
    "小暑", "大暑", "立秋", "处暑", "白露", "秋分", "寒露", "霜降", "立冬", "小雪", "大雪", "冬至",
];

#[rustfmt::skip]
const SOLAR_TERM_INFO: [u32; 24] = [
    0, 21208, 42467, 63836, 85337, 107014, 128867, 150921,
    173149, 195551, 218072, 240693, 263343, 285989, 308563, 331033,
    353350, 375494, 397447, 419210, 440795, 462224, 483532, 504758,
];

/// 返回给定公历日期对应的二十四节气名称。
pub fn solar_term(date: NaiveDate) -> Option<&'static str> {
    let year = date.year();
    if !(1900..=2100).contains(&year) {
        return None;
    }
    let m = date.month() as usize; // 1..=12
    let first_idx = (m - 1) * 2;
    let second_idx = first_idx + 1;
    let base_ms = 31_556_925_974.7_f64; // 1900-01-06 02:05 UTC 基准回归年毫秒数
    let anchor = NaiveDate::from_ymd_opt(1900, 1, 6)?
        .and_hms_opt(2, 5, 0)?
        .and_utc();

    for idx in [first_idx, second_idx] {
        let offset_ms = base_ms * (year - 1900) as f64 + (SOLAR_TERM_INFO[idx] as f64) * 60_000.0;
        let utc_ts = anchor + Duration::milliseconds(offset_ms.round() as i64);
        // 换算至东八区（UTC+8）日期
        let cst_date = (utc_ts + Duration::hours(8)).date_naive();
        if cst_date == date {
            return Some(SOLAR_TERM_NAMES[idx]);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn known_lunar_dates_match() {
        assert_eq!(lunar_full_string(d(2026, 12, 22)).as_deref(), Some("农历冬月十四"));
        // 2026年冬至：北京时间 2026-12-22 04:50
        assert_eq!(solar_term(d(2026, 12, 22)), Some("冬至"));
        // 2027年小寒：北京时间 2027-01-06 04:18
        assert_eq!(solar_term(d(2027, 1, 6)), Some("小寒"));

        let cny_2026 = solar_to_lunar(d(2026, 2, 17)).unwrap();
        assert_eq!((cny_2026.month, cny_2026.day, cny_2026.is_leap), (1, 1, false));

        let cny_2027 = solar_to_lunar(d(2027, 2, 6)).unwrap();
        assert_eq!((cny_2027.month, cny_2027.day, cny_2027.is_leap), (1, 1, false));
    }

    #[test]
    fn registry_annotations_and_toggle() {
        let mut reg = CalendarRegistry::new();
        assert_eq!(
            reg.primary_annotation(d(2027, 1, 1)).map(|a| a.short_label),
            Some("元旦".into())
        );
        assert_eq!(
            reg.primary_annotation(d(2026, 12, 22)).map(|a| a.short_label),
            Some("冬至".into())
        );
        assert!(reg.subtitle_line(d(2026, 12, 22)).contains("冬月十四"));

        reg.set_enabled("chinese_lunar", false);
        assert!(reg.primary_annotation(d(2026, 12, 22)).is_none());
        assert!(reg.subtitle_line(d(2026, 12, 22)).contains("周"));
        // 公历常驻不可关闭
        reg.set_enabled("gregorian", false);
        assert!(reg.is_enabled("gregorian"));
        assert_eq!(
            reg.primary_annotation(d(2027, 1, 1)).map(|a| a.short_label),
            Some("元旦".into())
        );
    }

    #[test]
    fn month_grid_starts_on_monday() {
        let cells = month_grid_dates(2026, 12);
        assert!(cells.len() == 35 || cells.len() == 42);
        assert_eq!(cells[0].weekday().num_days_from_monday(), 0);
        assert!(cells.contains(&d(2026, 12, 1)));
        assert!(cells.contains(&d(2026, 12, 31)));
    }
}
