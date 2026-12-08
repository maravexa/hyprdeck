//! Low-precision airless position of the Moon's centre, not an optical visibility forecast.
//! Orbital elements and lunar perturbation series: Paul Schlyter, sections 3–12,
//! https://stjarnhimlen.se/comp/ppcomp.html . Validated against JPL Horizons
//! DE441 observer azimuth/elevation, quantity 4, APPARENT=AIRLESS (tests below).
//! All angles inside the orbital series are degrees; all distances are Earth equatorial radii.

pub(super) const LAT: f64 = 43.1566;
pub(super) const LON: f64 = -77.6088;

#[derive(Clone, Copy, Debug)]
pub(super) struct Position {
    pub az: f64,
    pub alt: f64,
}

fn s(d: f64) -> f64 {
    d.to_radians().sin()
}

fn c(d: f64) -> f64 {
    d.to_radians().cos()
}

/// UTC instant, WGS84 geodetic latitude and east-positive longitude, sea-level observer.
/// No refraction, terrain, clouds, buildings, or location lookup. North=0°, east=90°.
pub(super) fn position(utc: i64, lat: f64, lon: f64) -> Position {
    let d = utc as f64 / 86400.0 - 10956.0; // days since 1999-12-31 00:00 UTC
    let node = 125.1228 - 0.0529538083 * d;
    let peri = 318.0634 + 0.1643573223 * d;
    let m = (115.3654 + 13.0649929509 * d).rem_euclid(360.);
    let ecc = 0.054900;
    let mut e = m.to_radians();
    for _ in 0..4 {
        e -= (e - ecc * e.sin() - m.to_radians()) / (1. - ecc * e.cos());
    }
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

    let obliquity = 23.4393 - 3.563e-7 * d;
    let x = r * c(latitude) * c(longitude);
    let y = r * c(latitude) * s(longitude);
    let z = r * s(latitude);
    let (y, z) = (
        y * c(obliquity) - z * s(obliquity),
        y * s(obliquity) + z * c(obliquity),
    );

    let lst = (280.46061837 + 360.98564736629 * (d - 1.5) + lon).rem_euclid(360.);
    let e2 = 0.0066943799901413165; // WGS84 eccentricity squared
    let n = 1. / (1. - e2 * s(lat).powi(2)).sqrt();
    // Rotate to the observer's meridian, translate from geocentre, rotate to east/north/up.
    let east = -s(lst) * x + c(lst) * y;
    let radial = c(lst) * x + s(lst) * y - n * c(lat);
    let axial = z - n * (1. - e2) * s(lat);
    let north = -s(lat) * radial + c(lat) * axial;
    let up = c(lat) * radial + s(lat) * axial;
    Position {
        az: east.atan2(north).to_degrees().rem_euclid(360.),
        alt: up.atan2(north.hypot(east)).to_degrees(),
    }
}

pub(super) fn bearing(az: f64) -> &'static str {
    const WIND: [&str; 16] = [
        "N", "NNE", "NE", "ENE", "E", "ESE", "SE", "SSE", "S", "SSW", "SW", "WSW", "W", "WNW",
        "NW", "NNW",
    ];
    WIND[(az.rem_euclid(360.) / 22.5).round() as usize % 16]
}

pub(super) const STEPS: usize = 97;
pub(super) const NOW: usize = 24;
pub(super) struct Track {
    pub minute: i64,
    pub points: [Position; STEPS],
}

impl Track {
    pub fn new(utc: i64, lat: f64, lon: f64) -> Self {
        let minute = utc.div_euclid(60);
        Self {
            minute,
            points: std::array::from_fn(|i| {
                position(minute * 60 + (i as i64 - NOW as i64) * 900, lat, lon)
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
            let p = position(t, LAT, LON);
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
    fn observer_and_minute_track() {
        let t = 1817110800;
        let track = Track::new(t, LAT, LON);
        assert_eq!(track.points[NOW].alt, position(t, LAT, LON).alt);
        assert!((track.points[NOW].alt - position(t, -LAT, LON + 180.).alt) > 1.);
        assert_eq!(bearing(359.), "N");
        assert_eq!(bearing(90.), "E");
        for lat in [-90., 0., 90.] {
            let a = position(t, lat, 0.);
            assert!((0.0..360.0).contains(&a.az) && (-90.0..=90.0).contains(&a.alt));
        }
    }
}
