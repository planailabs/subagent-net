//! (0027) The Chinese and Korean (Dangi) lunisolar calendars as node's ICU 78
//! computes them: ICU4C's `ChineseCalendar` and `CalendarAstronomer`
//! (`chnsecal.cpp`, `dangical.cpp`, `astro.cpp`), ported. ICU4X follows
//! Reingold's astronomy and Beijing's mean solar time before 1929, so its
//! dates differ from node's by a day in many years before 1900 (and a few
//! after); this gives node's.

use std::cell::RefCell;
use std::collections::HashMap;
use std::f64::consts::PI;

const DAY_MS: f64 = 86_400_000.0;
const HOUR_MS: f64 = 3_600_000.0;
const MINUTE_MS: f64 = 60_000.0;
const SYNODIC_MONTH: f64 = 29.530588853;
const TROPICAL_YEAR: f64 = 365.242191;
const JULIAN_EPOCH_MS: f64 = -210866760000000.0;
const JD_EPOCH: f64 = 2447891.5;
const SUN_ETA_G: f64 = 279.403303 * PI / 180.0;
const SUN_OMEGA_G: f64 = 282.768422 * PI / 180.0;
const SUN_E: f64 = 0.016713;
const MOON_L0: f64 = 318.351648 * PI / 180.0;
const MOON_P0: f64 = 36.340410 * PI / 180.0;
const MOON_N0: f64 = 318.510107 * PI / 180.0;
const MOON_I: f64 = 5.145366 * PI / 180.0;
const SYNODIC_GAP: i64 = 25;
const CYCLE_EPOCH: i64 = -2636;

fn normalize(v: f64, range: f64) -> f64 {
    v - range * (v / range).floor()
}

fn norm2pi(a: f64) -> f64 {
    normalize(a, PI * 2.0)
}

fn normpi(a: f64) -> f64 {
    normalize(a + PI, PI * 2.0) - PI
}

fn true_anomaly(mean: f64, e: f64) -> f64 {
    let mut ea = mean;
    loop {
        let delta = ea - e * ea.sin() - mean;
        ea -= delta / (1.0 - e * ea.cos());
        if delta.abs() <= 1e-5 {
            break;
        }
    }
    2.0 * ((ea / 2.0).tan() * ((1.0 + e) / (1.0 - e)).sqrt()).atan()
}

/// ICU's `CalendarAstronomer` at one time (its caches cleared on each move).
struct Astro {
    time: f64,
}

impl Astro {
    fn julian_day(&self) -> f64 {
        (self.time - JULIAN_EPOCH_MS) / DAY_MS
    }

    /// (longitude, mean anomaly) of the sun.
    fn sun(&self) -> (f64, f64) {
        let day = self.julian_day() - JD_EPOCH;
        let epoch_angle = norm2pi(PI * 2.0 / TROPICAL_YEAR * day);
        let mean = norm2pi(epoch_angle + SUN_ETA_G - SUN_OMEGA_G);
        (norm2pi(true_anomaly(mean, SUN_E) + SUN_OMEGA_G), mean)
    }

    fn moon_age(&self) -> f64 {
        let (sun_long, mean_sun) = self.sun();
        let day = self.julian_day() - JD_EPOCH;
        let mean_long = norm2pi(13.1763966 * PI / 180.0 * day + MOON_L0);
        let mut mean_anom = norm2pi(mean_long - 0.1114041 * PI / 180.0 * day - MOON_P0);
        let evection = 1.2739 * PI / 180.0 * (2.0 * (mean_long - sun_long) - mean_anom).sin();
        let annual = 0.1858 * PI / 180.0 * mean_sun.sin();
        let a3 = 0.3700 * PI / 180.0 * mean_sun.sin();
        mean_anom += evection - annual - a3;
        let center = 6.2886 * PI / 180.0 * mean_anom.sin();
        let a4 = 0.2140 * PI / 180.0 * (2.0 * mean_anom).sin();
        let mut moon_long = mean_long + evection + center - annual + a4;
        let variation = 0.6583 * PI / 180.0 * (2.0 * (moon_long - sun_long)).sin();
        moon_long += variation;
        let mut node = norm2pi(MOON_N0 - 0.0529539 * PI / 180.0 * day);
        node -= 0.16 * PI / 180.0 * mean_sun.sin();
        let y = (moon_long - node).sin();
        let x = (moon_long - node).cos();
        let eclip_long = (y * MOON_I.cos()).atan2(x) + node;
        norm2pi(eclip_long - sun_long)
    }

    fn time_of_angle(&mut self, func: fn(&Astro) -> f64, desired: f64, period: f64, epsilon: f64, next: bool) -> f64 {
        let mut last_angle = func(self);
        let delta_angle = norm2pi(desired - last_angle);
        let mut delta_t = (delta_angle + if next { 0.0 } else { -PI * 2.0 }) * (period * DAY_MS) / (PI * 2.0);
        let mut last_delta_t = delta_t;
        let start = self.time;
        self.time += delta_t.ceil();
        loop {
            let angle = func(self);
            let factor = (delta_t / normpi(angle - last_angle)).abs();
            delta_t = normpi(desired - angle) * factor;
            if delta_t.abs() > last_delta_t.abs() {
                let d = (period * DAY_MS / 8.0).ceil();
                self.time = start + if next { d } else { -d };
                return self.time_of_angle(func, desired, period, epsilon, next);
            }
            last_delta_t = delta_t;
            last_angle = angle;
            self.time += delta_t.ceil();
            if delta_t.abs() <= epsilon {
                break;
            }
        }
        self.time
    }
}

/// The zone the calendar's astronomy is reckoned in: China's +8; Korea's
/// as ICU has it (+8, +7 from 1897, +8 from 1898, +9 from 1912, its
/// transitions where ICU puts them).
fn offset(dangi: bool, utc_ms: f64) -> f64 {
    if !dangi {
        return 8.0 * HOUR_MS;
    }
    let t1897 = (1897.0 - 1970.0) * 365.0 * DAY_MS - 8.0 * HOUR_MS;
    let t1898 = (1898.0 - 1970.0) * 365.0 * DAY_MS - 7.0 * HOUR_MS;
    let t1912 = (1912.0 - 1970.0) * 365.0 * DAY_MS - 8.0 * HOUR_MS;
    if utc_ms < t1897 {
        8.0 * HOUR_MS
    } else if utc_ms < t1898 {
        7.0 * HOUR_MS
    } else if utc_ms < t1912 {
        8.0 * HOUR_MS
    } else {
        9.0 * HOUR_MS
    }
}

fn days_to_millis(dangi: bool, days: f64) -> f64 {
    let ms = days * DAY_MS;
    ms - offset(dangi, ms)
}

fn millis_to_days(dangi: bool, ms: f64) -> i64 {
    ((ms + offset(dangi, ms)) / DAY_MS).floor() as i64
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

struct Calc {
    dangi: bool,
    solstices: HashMap<i64, i64>,
}

impl Calc {
    fn winter_solstice(&mut self, gyear: i64) -> i64 {
        if let Some(v) = self.solstices.get(&gyear) {
            return *v;
        }
        let ms = days_to_millis(self.dangi, days_from_civil(gyear, 12, 1) as f64);
        let mut a = Astro { time: ms };
        let t = a.time_of_angle(|a| a.sun().0, PI * 3.0 / 2.0, TROPICAL_YEAR, MINUTE_MS, true);
        let v = millis_to_days(self.dangi, t);
        self.solstices.insert(gyear, v);
        v
    }

    fn new_moon_near(&self, days: i64, after: bool) -> i64 {
        let ms = days_to_millis(self.dangi, days as f64);
        let mut a = Astro { time: ms };
        let t = a.time_of_angle(Astro::moon_age, 0.0, SYNODIC_MONTH, MINUTE_MS, after);
        millis_to_days(self.dangi, t)
    }

    fn major_solar_term(&self, days: i64) -> i64 {
        let ms = days_to_millis(self.dangi, days as f64);
        let term = ((6.0 * Astro { time: ms }.sun().0 / PI) as i64 + 2) % 12;
        if term < 1 {
            term + 12
        } else {
            term
        }
    }

    fn has_no_major_solar_term(&self, new_moon: i64) -> bool {
        self.major_solar_term(new_moon) == self.major_solar_term(self.new_moon_near(new_moon + SYNODIC_GAP, true))
    }

    fn is_leap_month_between(&self, m1: i64, mut m2: i64) -> bool {
        while m2 >= m1 {
            if self.has_no_major_solar_term(m2) {
                return true;
            }
            m2 = self.new_moon_near(m2 - SYNODIC_GAP, false);
        }
        false
    }
}

fn synodic_months_between(d1: i64, d2: i64) -> i64 {
    let r = (d2 - d1) as f64 / SYNODIC_MONTH;
    (r + if r >= 0.0 { 0.5 } else { -0.5 }) as i64
}

/// A day's Chinese (or Dangi) date.
pub(crate) struct LunarDate {
    /// The 60-year cycle's year (1–60).
    pub year_of_cycle: i64,
    /// The Gregorian year its year began in.
    pub related_year: i64,
    /// 0-based.
    pub month: u32,
    pub leap: bool,
    pub day: u32,
}

thread_local! {
    static CALC: RefCell<[Option<Calc>; 2]> = const { RefCell::new([None, None]) };
}

/// The date of `days` (local days since 1970-01-01; `y`, `m` its Gregorian
/// year and month, 1-based) in the Chinese calendar, or Dangi's.
pub(crate) fn lunar_date(dangi: bool, days: i64, gyear: i64, gmonth: u32) -> LunarDate {
    CALC.with(|c| {
        let mut c = c.borrow_mut();
        let slot = &mut c[dangi as usize];
        if slot.as_ref().is_none_or(|x| x.solstices.len() > 4096) {
            *slot = Some(Calc { dangi, solstices: HashMap::new() });
        }
        let calc = slot.as_mut().expect("a calculator");
        compute(calc, days, gyear, gmonth)
    })
}

fn compute(c: &mut Calc, days: i64, gyear: i64, gmonth: u32) -> LunarDate {
    let mut after = c.winter_solstice(gyear);
    let before = if days < after {
        c.winter_solstice(gyear - 1)
    } else {
        let b = after;
        after = c.winter_solstice(gyear + 1);
        b
    };
    let first_moon = c.new_moon_near(before + 1, true);
    let last_moon = c.new_moon_near(after + 1, false);
    let this_moon = c.new_moon_near(days + 1, false);
    let leap_between = synodic_months_between(first_moon, last_moon) == 12;
    let mut month = synodic_months_between(first_moon, this_moon);
    if leap_between && c.is_leap_month_between(first_moon, this_moon) {
        month -= 1;
    }
    if month < 1 {
        month += 12;
    }
    let leap = leap_between && c.has_no_major_solar_term(this_moon) && !c.is_leap_month_between(first_moon, c.new_moon_near(this_moon - SYNODIC_GAP, false));
    let mut related = gyear - 1;
    let mut cycle_year = gyear - CYCLE_EPOCH;
    // (ICU's UCAL_JULY is 6, its months 0-based.)
    if month < 11 || gmonth >= 7 {
        related += 1;
        cycle_year += 1;
    }
    LunarDate { year_of_cycle: (cycle_year - 1).rem_euclid(60) + 1, related_year: related, month: (month - 1) as u32, leap, day: (days - this_moon + 1) as u32 }
}
