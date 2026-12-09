//! Low-precision airless positions of the Moon and Sun, not an optical visibility forecast.
//! Orbital elements and lunar perturbation series: Paul Schlyter, sections 3–12,
//! <https://stjarnhimlen.se/comp/ppcomp.html>. Validated against JPL Horizons
//! DE441 observer azimuth/elevation, quantity 4, APPARENT=AIRLESS (tests below).
//! All angles inside the orbital series are degrees; all distances are Earth equatorial radii.

use chrono::{Days, NaiveDate, TimeZone};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SkyBody {
    Moon,
    Sun,
}

pub(super) const LAT: f64 = 43.1566;
pub(super) const LON: f64 = -77.6088;

#[derive(Clone, Copy, Debug)]
pub(super) struct Position {
    pub az: f64,
    pub alt: f64,
    pub clock_degrees: f64,
    pub crosses_horizon: bool,
    semidiameter: f64,
}

fn s(d: f64) -> f64 {
    d.to_radians().sin()
}

fn c(d: f64) -> f64 {
    d.to_radians().cos()
}

/// Clockwise from upper transit. Where a body crosses the horizon, map its
/// geometric rising/setting hour angles to nine/three o'clock respectively.
fn celestial_clock(hour: f64, horizon_cos: f64) -> (f64, bool) {
    let h = hour.abs();
    if !(-1.0..1.0).contains(&horizon_cos) || horizon_cos == -1.0 {
        return (hour.rem_euclid(360.), false);
    }
    let crossing = horizon_cos.acos().to_degrees();
    let angle = if h <= crossing {
        90. * h / crossing
    } else {
        90. + 90. * (h - crossing) / (180. - crossing)
    };
    ((angle * hour.signum()).rem_euclid(360.), true)
}

/// UTC instant, WGS84 geodetic latitude and east-positive longitude, sea-level observer.
/// No refraction, terrain, clouds, buildings, or location lookup. North=0°, east=90°.
pub(super) fn position(body: SkyBody, utc: i64, lat: f64, lon: f64) -> Position {
    let d = utc as f64 / 86400.0 - 10956.0; // days since 1999-12-31 00:00 UTC
    let (longitude, latitude, distance, radius) = match body {
        SkyBody::Moon => moon_orbit(d),
        SkyBody::Sun => sun_orbit(d),
    };
    let obliquity = 23.4393 - 3.563e-7 * d;
    let x = distance * c(latitude) * c(longitude);
    let ey = distance * c(latitude) * s(longitude);
    let ez = distance * s(latitude);
    let y = ey * c(obliquity) - ez * s(obliquity);
    let z = ey * s(obliquity) + ez * c(obliquity);
    let lst = (280.46061837 + 360.98564736629 * (d - 1.5) + lon).rem_euclid(360.);
    let e2 = 0.0066943799901413165; // WGS84 eccentricity squared
    let n = 1. / (1. - e2 * s(lat).powi(2)).sqrt();
    let east = -s(lst) * x + c(lst) * y;
    let radial = c(lst) * x + s(lst) * y - n * c(lat);
    let axial = z - n * (1. - e2) * s(lat);
    let north = -s(lat) * radial + c(lat) * axial;
    let up = c(lat) * radial + s(lat) * axial;
    let hour = (-east).atan2(radial).to_degrees();
    let declination = axial.atan2(radial.hypot(east));
    let (clock_degrees, crosses_horizon) =
        celestial_clock(hour, -lat.to_radians().tan() * declination.tan());
    Position {
        clock_degrees,
        crosses_horizon,
        az: east.atan2(north).to_degrees().rem_euclid(360.),
        alt: up.atan2(north.hypot(east)).to_degrees(),
        semidiameter: (radius / up.hypot(north.hypot(east))).asin().to_degrees(),
    }
}

fn eccentric_anomaly(m: f64, ecc: f64) -> f64 {
    let m = m.to_radians();
    let mut e = m;
    for _ in 0..4 {
        e -= (e - ecc * e.sin() - m) / (1. - ecc * e.cos());
    }
    e
}

fn sun_orbit(d: f64) -> (f64, f64, f64, f64) {
    let peri = 282.9404 + 4.70935e-5 * d;
    let e = 0.016709 - 1.151e-9 * d;
    let m = (356.0470 + 0.9856002585 * d).rem_euclid(360.);
    let a = eccentric_anomaly(m, e);
    let x = a.cos() - e;
    let y = (1. - e * e).sqrt() * a.sin();
    (
        y.atan2(x).to_degrees() + peri,
        0.,
        x.hypot(y) * 149597870.7 / 6378.137,
        695700. / 6378.137,
    )
}

fn moon_orbit(d: f64) -> (f64, f64, f64, f64) {
    let node = 125.1228 - 0.0529538083 * d;
    let peri = 318.0634 + 0.1643573223 * d;
    let m = (115.3654 + 13.0649929509 * d).rem_euclid(360.);
    let ecc = 0.054900;
    let e = eccentric_anomaly(m, ecc);
    let xv = e.cos() - ecc;
    let yv = (1. - ecc * ecc).sqrt() * e.sin();
    let v = yv.atan2(xv).to_degrees() + peri;
    let x = c(node) * c(v) - s(node) * s(v) * c(5.1454);
    let y = s(node) * c(v) + c(node) * s(v) * c(5.1454);
    let z = s(v) * s(5.1454);
    let solar_m = 356.0470 + 0.9856002585 * d;
    let elong = node + peri + m - (solar_m + 282.9404 + 4.70935e-5 * d);
    let f = peri + m; // argument of latitude
    let longitude = y.atan2(x).to_degrees() - 1.274 * s(m - 2. * elong) + 0.658 * s(2. * elong)
        - 0.186 * s(solar_m)
        - 0.059 * s(2. * m - 2. * elong)
        - 0.057 * s(m - 2. * elong + solar_m)
        + 0.053 * s(m + 2. * elong)
        + 0.046 * s(2. * elong - solar_m)
        + 0.041 * s(m - solar_m)
        - 0.035 * s(elong)
        - 0.031 * s(m + solar_m)
        - 0.015 * s(2. * f - 2. * elong)
        + 0.011 * s(m - 4. * elong);
    let latitude = z.atan2(x.hypot(y)).to_degrees()
        - 0.173 * s(f - 2. * elong)
        - 0.055 * s(m - f - 2. * elong)
        - 0.046 * s(m + f - 2. * elong)
        + 0.033 * s(f + 2. * elong)
        + 0.017 * s(2. * m + f);
    let r = 60.2666 * xv.hypot(yv) - 0.58 * c(m - 2. * elong) - 0.46 * c(2. * elong);

    (longitude, latitude, r, 1737.4 / 6378.137)
}

/// Phase glyph coordinate: 0=new, 0.5=full, waxing in the first half.
/// Derive lit fraction at the lunar centre from the Sun, Moon and Earth
/// vectors, using the same offline ephemeris as the altitude tracks.
pub(super) fn lunar_phase(utc: i64) -> f64 {
    let d = utc as f64 / 86400. - 10956.;
    let (sun, _, sun_r, _) = sun_orbit(d);
    let (moon, moon_lat, moon_r, _) = moon_orbit(d);
    let elongation = (moon - sun).rem_euclid(360.);
    let cosine = c(moon_lat) * c(elongation);
    let moon_to_sun = (sun_r.powi(2) + moon_r.powi(2) - 2. * sun_r * moon_r * cosine).sqrt();
    let phase = ((sun_r * cosine - moon_r) / moon_to_sun)
        .clamp(-1., 1.)
        .acos()
        / std::f64::consts::TAU;
    if elongation <= 180. {
        phase
    } else {
        1. - phase
    }
}

pub(super) fn bearing(az: f64) -> &'static str {
    const WIND: [&str; 16] = [
        "N", "NNE", "NE", "ENE", "E", "ESE", "SE", "SSE", "S", "SSW", "SW", "WSW", "W", "WNW",
        "NW", "NNW",
    ];
    WIND[(az.rem_euclid(360.) / 22.5).round() as usize % 16]
}

pub(super) const STEPS: usize = 121;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CrossingKind {
    Rise,
    Set,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Crossing {
    pub utc: i64,
    pub kind: CrossingKind,
}

/// Instant when the upper limb reaches the horizon, assuming 34 arcmin
/// standard refraction (USNO). In topocentric coordinates parallax has
/// already been applied. Current altitude itself remains airless.
// https://aa.usno.navy.mil/faq/RST_defs
fn horizon(p: Position) -> f64 {
    p.alt + p.semidiameter + 34. / 60.
}

pub(super) fn day_bounds<T: TimeZone>(date: NaiveDate, tz: &T) -> Option<(i64, i64)> {
    // Midnight can be ambiguous or missing during some time-zone changes.
    let start_of = |day: NaiveDate| {
        (0..1440).find_map(|m| {
            tz.from_local_datetime(&day.and_hms_opt(m / 60, m % 60, 0)?)
                .earliest()
                .map(|d| d.timestamp())
        })
    };
    Some((
        start_of(date)?,
        start_of(date.checked_add_days(Days::new(1))?)?,
    ))
}

pub(super) struct Track {
    pub minute: i64,
    pub now: Position,
    pub day: (i64, i64),
    pub points: [Position; STEPS],
    pub crossings: Vec<Crossing>,
    pub daylight_seconds: i64,
    pub noon: i64,
}

impl Track {
    pub(super) fn for_day(
        body: SkyBody,
        utc: i64,
        lat: f64,
        lon: f64,
        start: i64,
        end: i64,
    ) -> Self {
        let minute = utc.div_euclid(60);
        let at = |t| position(body, t, lat, lon);
        let sample = |i: usize| start + (end - start) * i as i64 / (STEPS - 1) as i64;
        let points = std::array::from_fn(|i| at(sample(i)));
        // Bracket on the chart samples and refined local extrema, so a
        // short polar window between two samples still supplies both events.
        let height = |t| horizon(at(t));
        let mut probes: Vec<_> = (0..STEPS)
            .map(|i| (sample(i), horizon(points[i])))
            .collect();
        for i in 1..STEPS - 1 {
            let (a, b, c) = (
                horizon(points[i - 1]),
                horizon(points[i]),
                horizon(points[i + 1]),
            );
            if (b > a && b >= c) || (b < a && b <= c) {
                let maximum = b > a;
                let t = extreme(sample(i - 1), sample(i + 1), |t| {
                    if maximum { height(t) } else { -height(t) }
                });
                probes.push((t, height(t)));
            }
        }
        probes.sort_unstable_by_key(|(t, _)| *t);
        probes.dedup_by_key(|(t, _)| *t);
        let mut crossings = Vec::with_capacity(2);
        let mut daylight_seconds = 0;
        let mut up_since = (horizon(points[0]) >= 0.).then_some(start);
        for pair in probes.windows(2) {
            let (mut lo, before) = (pair[0].0, pair[0].1 >= 0.);
            let (mut hi, after) = (pair[1].0, pair[1].1 >= 0.);
            if before == after {
                continue;
            }
            while hi - lo > 1 {
                let mid = lo + (hi - lo) / 2;
                if (horizon(at(mid)) >= 0.) == before {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            // Midnight belongs to the next civil date, not this one.
            if hi >= end {
                break;
            }
            let kind = if after {
                up_since = Some(hi);
                CrossingKind::Rise
            } else {
                daylight_seconds += hi - up_since.take().unwrap_or(start);
                CrossingKind::Set
            };
            crossings.push(Crossing { utc: hi, kind });
        }
        if let Some(since) = up_since {
            daylight_seconds += end - since;
        }
        let peak = (0..STEPS)
            .max_by(|&i, &j| points[i].alt.total_cmp(&points[j].alt))
            .unwrap_or(0);
        let noon = extreme(
            sample(peak.saturating_sub(1)),
            sample((peak + 1).min(STEPS - 1)),
            |t| at(t).alt,
        );
        Self {
            minute,
            now: at(minute * 60),
            day: (start, end),
            points,
            crossings,
            daylight_seconds,
            noon,
        }
    }

    pub fn event_minute(&self, utc: i64) -> i64 {
        // Use nearest minute, without assigning the last seconds of this day
        // to tomorrow's displayed midnight.
        ((utc + 30).div_euclid(60) * 60).min(self.day.1 - 1)
    }

    pub fn fraction(&self, utc: i64) -> f32 {
        ((utc - self.day.0) as f64 / (self.day.1 - self.day.0) as f64).clamp(0., 1.) as f32
    }
}

fn extreme(mut lo: i64, mut hi: i64, value: impl Fn(i64) -> f64) -> i64 {
    while hi - lo > 3 {
        let a = lo + (hi - lo) / 3;
        let b = hi - (hi - lo) / 3;
        if value(a) < value(b) {
            lo = a;
        } else {
            hi = b;
        }
    }
    (lo..=hi)
        .max_by(|&a, &b| value(a).total_cmp(&value(b)))
        .unwrap_or(lo)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::DateTime;
    #[test]
    fn clock_turns_clockwise_and_keeps_horizon_crossings_at_three_and_nine() {
        let crossing = 63_f64;
        let threshold = c(crossing);
        let stamps = [-180., -100., -63., -30., 0., 30., 63., 100., 180.];
        let degrees = stamps.map(|h| celestial_clock(h, threshold).0);
        assert!(
            degrees
                .into_iter()
                .zip([
                    180., 241.53846, 270., 317.14286, 0., 42.85714, 90., 118.46154, 180.
                ])
                .all(|(a, b)| (a - b).abs() < 0.0001)
        );
        assert_eq!(celestial_clock(90., 1.1), (90., false));
        assert_eq!(celestial_clock(-90., -1.1), (270., false));
    }

    #[test]
    fn independent_jpl_reference() {
        // Independently baked JPL Horizons DE441 Moon/301, site coord@399,
        // geodetic (-77.6088,43.1566,0.153km), AIRLESS quantity 4. Minute samples
        // include new/quarter/full; hourly samples straddle geometric horizon.
        let refs = [
            (1817136780, 166.748061, 67.605966),
            (1817756220, 146.435757, 18.347358),
            (1818476580, 166.967216, 32.161725),
            (1825569060, 268.009928, -16.058846),
            (2114668020, 192.693786, 62.878649),
            (1816927200, 49.37, -2.46),
            (1816930800, 58.92, 6.03),
            (1817110800, 60.64, 1.61),
            (1817164800, 295.84, 1.13),
            (1817200800, 64., -2.02),
            (1817384400, 85.27, 0.74),
        ];
        let (mut maxaz, mut maxalt) = (0_f64, 0_f64);
        for (t, az, alt) in refs {
            let p = position(SkyBody::Moon, t, LAT, LON);
            maxaz = maxaz.max(((p.az - az + 180.).rem_euclid(360.) - 180.).abs());
            maxalt = maxalt.max((p.alt - alt).abs());
            assert_eq!(p.alt.is_sign_positive(), alt.is_sign_positive());
        }
        println!(
            "{} JPL fixtures: max bearing error {maxaz:.3}°, altitude {maxalt:.3}°",
            refs.len()
        );
        assert!(maxaz < 0.5 && maxalt < 0.25, "az {maxaz} alt {maxalt}");
    }

    #[test]
    fn current_moon_illumination_matches_jpl_de441() {
        // Rochester JPL DE441 topocentric illuminated fraction, quantity 10.
        // The painted phase is geocentric (schematic); observer perspective
        // can naturally change the illuminated percentage slightly.
        let times = [
            (1817136780, 0.0083735),
            (1817756220, 0.4693631),
            (1818476580, 0.9998166),
            (1818720000, 0.9326),
            (1825569060, 0.5823415),
            (2114668020, 0.9306758),
        ];
        for (utc, expected) in times {
            let phase = lunar_phase(utc);
            assert!((0.0..1.).contains(&phase));
            let illumination = (1. - c(phase * 360.)) / 2.;
            assert!(
                (expected - illumination).abs() < 0.013,
                "{utc}: {illumination:.4} expected {expected:.4}"
            );
        }
        assert!(lunar_phase(1817756220) < 0.5, "waxing quarter");
        assert!(lunar_phase(1818720000) > 0.5, "waning gibbous");
    }

    #[test]
    fn solar_position_matches_cached_jpl_de441_airless() {
        let refs = [
            (1816905600, 290.81, 5.11),
            (1816927200, 11.52, -27.51),
            (1816945200, 73.55, 9.56),
            (1816963200, 140.71, 60.44),
            (1816981200, 260.25, 37.24),
            (1816992000, 290.65, 4.94),
            (1817175600, 324.93, -21.4),
            (1817528400, 355.46, -29.97),
            (1820185200, 273.3, 6.17),
            (1831975200, 91.87, -28.28),
            (1872147600, 56.96, -11.6),
        ];
        let (mut max_az, mut max_alt) = (0_f64, 0_f64);
        for (t, az, alt) in refs {
            let p = position(SkyBody::Sun, t, LAT, LON);
            max_az = max_az.max(((p.az - az + 180.).rem_euclid(360.) - 180.).abs());
            max_alt = max_alt.max((p.alt - alt).abs());
        }
        println!("Sol DE441: max azimuth error {max_az:.3}°, altitude {max_alt:.3}°");
        assert!(max_az < 0.03 && max_alt < 0.03);
    }

    fn stamp(date: &str, time: &str, offset: &str) -> i64 {
        DateTime::parse_from_rfc3339(&format!("{date}T{time}:00{offset}"))
            .unwrap()
            .timestamp()
    }

    // USNO single-day service for Rochester: https://aa.usno.navy.mil/data/api.html
    // Winter and summer civil clocks, missing moonrise in a 23-hour day,
    // and a moonset belonging to the following local date despite UTC grouping.
    #[test]
    fn official_rochester_rise_set_time_and_local_day_boundaries() {
        use CrossingKind::{Rise, Set};
        let fixtures = [
            (
                "2026-12-08",
                "2026-12-09",
                "-05:00",
                "-05:00",
                SkyBody::Sun,
                vec![(Rise, "07:30"), (Set, "16:35")],
                Some("12:02"),
            ),
            (
                "2026-12-08",
                "2026-12-09",
                "-05:00",
                "-05:00",
                SkyBody::Moon,
                vec![(Rise, "07:29"), (Set, "15:56")],
                None,
            ),
            (
                "2026-07-01",
                "2026-07-02",
                "-04:00",
                "-04:00",
                SkyBody::Sun,
                vec![(Rise, "05:35"), (Set, "20:54")],
                Some("13:14"),
            ),
            (
                "2026-07-01",
                "2026-07-02",
                "-04:00",
                "-04:00",
                SkyBody::Moon,
                vec![(Set, "06:46"), (Rise, "22:23")],
                None,
            ),
            (
                "2026-03-08",
                "2026-03-09",
                "-05:00",
                "-04:00",
                SkyBody::Moon,
                vec![(Set, "09:30")],
                None,
            ),
        ];
        for (date, next, offset, end_off, body, want, noon) in fixtures {
            let start = stamp(date, "00:00", offset);
            let end = stamp(next, "00:00", end_off);
            let t = Track::for_day(body, start + 600, LAT, LON, start, end);
            assert_eq!(
                t.crossings.len(),
                want.len(),
                "{date} {body:?}: {:?}",
                t.crossings
            );
            for (have, (kind, expected)) in t.crossings.iter().zip(want) {
                assert_eq!(have.kind, kind);
                let delta = have.utc - stamp(date, expected, end_off);
                println!("{date} {body:?} {kind:?} USNO difference {delta}s");
                assert!(delta.abs() <= 120);
            }
            if let Some(noon) = noon {
                let delta = t.noon - stamp(date, noon, end_off);
                println!("{date} Sol transit USNO difference {delta}s");
                assert!(delta.abs() <= 120);
                assert_eq!(t.daylight_seconds, t.crossings[1].utc - t.crossings[0].utc);
            }
        }
        let start = stamp("2026-12-16", "00:00", "-05:00");
        let t = Track::for_day(SkyBody::Moon, start + 600, LAT, LON, start, start + 86400);
        assert!(t.crossings.iter().any(|e| e.kind == Rise));
        assert!(t.crossings.iter().all(|e| e.kind != Set));
    }

    #[test]
    fn polar_day_and_night_have_no_spurious_crossings() {
        for (date, expected) in [("2026-06-21", 86400), ("2026-12-21", 0)] {
            let start = stamp(date, "00:00", "+00:00");
            let t = Track::for_day(SkyBody::Sun, start + 600, 89., 0., start, start + 86400);
            assert!(t.crossings.is_empty());
            assert_eq!(t.daylight_seconds, expected);
        }
    }

    #[test]
    fn observer_and_minute_track() {
        let t = 1817110800_i64;
        let start = t.div_euclid(86400) * 86400;
        let track = Track::for_day(SkyBody::Moon, t, LAT, LON, start, start + 86400);
        assert_eq!(track.now.alt, position(SkyBody::Moon, t, LAT, LON).alt);
        assert!((track.now.alt - position(SkyBody::Moon, t, -LAT, LON + 180.).alt) > 1.);
        assert_eq!(bearing(359.), "N");
        assert_eq!(bearing(90.), "E");
        for lat in [-90., 0., 90.] {
            let a = position(SkyBody::Moon, t, lat, 0.);
            assert!((0.0..360.0).contains(&a.az) && (-90.0..=90.0).contains(&a.alt));
        }
    }
}
