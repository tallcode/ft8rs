//! Short-path pointing from the operator to the DX station, for display only.
use crate::app::decode_log::is_grid4;
use geographiclib_rs::{Geodesic, InverseGeodesic};
use serde::Serialize;

/// Latitude and east-positive longitude at the center of a Maidenhead square.
fn center(grid: &str) -> Option<(f64, f64)> {
    if !is_grid4(grid) || grid == "RR73" {
        return None;
    }
    let b = grid.as_bytes();
    let lat = -90.0 + 10.0 * f64::from(b[1] - b'A') + f64::from(b[3] - b'0') + 0.5;
    let lon = -180.0 + 20.0 * f64::from(b[0] - b'A') + 2.0 * f64::from(b[2] - b'0') + 1.0;
    Some((lat, lon))
}

fn inverse(from: &str, to: &str) -> Option<(f64, Option<f64>)> {
    let (lat1, lon1) = center(from)?;
    let (lat2, lon2) = center(to)?;
    // GeographicLib returns metres, initial azimuth, final azimuth and arc.
    // Point the antenna at the initial azimuth, clockwise from true north.
    let (meters, initial, _, _): (f64, f64, f64, f64) =
        Geodesic::wgs84().inverse(lat1, lon1, lat2, lon2);
    // Four-character centers lie on exact half-degree coordinates. Coincident
    // and antipodal centers do not identify a unique departure direction.
    let antipodes = lat1 == -lat2 && (lon1 - lon2).abs() == 180.0;
    let azimuth = (from != to && !antipodes).then(|| initial.rem_euclid(360.0));
    Some((meters / 1000.0, azimuth))
}

#[derive(Serialize)]
pub(in crate::app) struct GridPath {
    from: String,
    to: String,
    km: u16,
    azimuth: Option<u16>,
}

impl GridPath {
    /// The GUI polls the table even without a decode. Solve once per grid pair.
    pub(in crate::app) fn update(cache: &mut Option<Self>, from: &str, to: &str) {
        if cache.as_ref().is_some_and(|p| p.from == from && p.to == to) {
            return;
        }
        *cache = inverse(from, to).map(|(km, azimuth)| Self {
            from: from.into(),
            to: to.into(),
            km: km.round() as u16,
            azimuth: azimuth.map(|a| a.round() as u16 % 360),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_centers_and_invalid_inputs() {
        assert_eq!(center("AA00"), Some((-89.5, -179.0)));
        assert_eq!(center("RR99"), Some((89.5, 179.0)));
        assert_eq!(center("PM00"), Some((30.5, 121.0)));
        assert_eq!(center("LG89"), Some((-20.5, 57.0)));
        for bad in [
            "", "P", "PM0", "PMOO", "SA00", "AZ99", "RR73", "PM00aa", "台1",
        ] {
            assert!(inverse(bad, "PM00").is_none());
            assert!(inverse("PM00", bad).is_none());
        }
    }

    #[test]
    fn short_path_uses_the_local_initial_azimuth() {
        // Independent WGS84 surface integration, including the dateline,
        // high latitudes, a polar crossing and a near-antipodal path.
        for (from, to, km, bearing) in [
            ("PM00", "LG89", 8869.488204, 238.964846),
            ("LG89", "PM00", 8869.488204, 52.051114),
            ("OM91", "FN31", 11828.620948, 9.315016),
            ("RL90", "AL00", 208.624105, 89.649761),
            ("AL00", "RL90", 208.624105, 270.350239),
            ("RR99", "JR09", 111.676939, 358.999962),
            ("PM00", "GG00", 19893.079002, 0.0),
            ("PM00", "GF19", 19836.902635, 269.624488),
            ("PM01", "PM00", 110.869478, 180.0),
        ] {
            let (distance, azimuth) = inverse(from, to).unwrap();
            assert!((distance - km).abs() < 1e-6, "{from} to {to}");
            assert!((azimuth.unwrap() - bearing).abs() < 1e-6, "{from} to {to}");
        }
    }

    #[test]
    fn wrap_north_and_withhold_ambiguous_headings() {
        let mut cache = None;
        GridPath::update(&mut cache, "PM00", "OR99");
        assert_eq!(cache.as_ref().unwrap().azimuth, Some(0));
        GridPath::update(&mut cache, "PM00", "GF09");
        assert_eq!(cache.as_ref().unwrap().km, 20004);
        assert_eq!(cache.as_ref().unwrap().azimuth, None);
        GridPath::update(&mut cache, "PM00", "PM00");
        assert_eq!(cache.as_ref().unwrap().km, 0);
        assert_eq!(cache.as_ref().unwrap().azimuth, None);
        GridPath::update(&mut cache, "", "PM00");
        assert!(cache.is_none());
    }
}
