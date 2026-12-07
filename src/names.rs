//! Sample name tables.
//!
//! Neither SDT nor RAW contains names; in GTA2 they live in the game's own
//! tables. What we embed here are human-readable sample descriptions for the
//! stock banks. Sample ids are just positions (0..N).
//!
//! `names/samples.txt` holds one name per line:
//! * first 320 lines — shared `bil` / `ste` / `wil` samples;
//! * last 18 lines  — `fstyle` menu sounds (L/R stereo pairs).
//!
//! * `bil`, `ste`, `wil` (GTA2 district banks) share one 320-name list.
//! * `fstyle` (GTA2 menu sounds) has an 18-name list.
//! * Any other bank gets generic `Sample N` labels.

use std::sync::OnceLock;

/// Number of samples in each GTA2 district bank (`bil` / `ste` / `wil`).
pub const DISTRICT_SAMPLES: usize = 320;
/// Number of samples in GTA2 `fstyle`.
pub const FSTYLE_SAMPLES: usize = 18;

static NAMES: OnceLock<Vec<&'static str>> = OnceLock::new();

fn name_list() -> &'static [&'static str] {
    NAMES
        .get_or_init(|| {
            include_str!("../names/samples.txt")
                .lines()
                .map(str::trim_end)
                .filter(|l| !l.is_empty())
                .collect()
        })
        .as_slice()
}

fn samples_320() -> &'static [&'static str] {
    let list = name_list();
    let end = DISTRICT_SAMPLES.min(list.len());
    &list[..end]
}

fn fstyle_18() -> &'static [&'static str] {
    let list = name_list();
    if list.len() < DISTRICT_SAMPLES + FSTYLE_SAMPLES {
        return &[];
    }
    &list[DISTRICT_SAMPLES..DISTRICT_SAMPLES + FSTYLE_SAMPLES]
}

/// Look up a sample name for `bank_stem` (file stem, any case), sample
/// `index`, in a bank of `total` samples. Returns `None` if no name table
/// applies; callers fall back to `Sample {index}`.
pub fn name_for_bank(bank_stem: &str, index: usize, total: usize) -> Option<String> {
    let stem = bank_stem.to_ascii_lowercase();
    let table: Option<&[&'static str]> = match stem.as_str() {
        "bil" | "ste" | "wil" => Some(samples_320()),
        "fstyle" => Some(fstyle_18()),
        _ => None,
    };
    let table = match table {
        Some(t) if t.len() == total => t,
        _ => return None,
    };
    table.get(index).map(|s| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_tables_have_expected_lengths() {
        assert_eq!(name_list().len(), DISTRICT_SAMPLES + FSTYLE_SAMPLES);
        assert_eq!(samples_320().len(), 320);
        assert_eq!(fstyle_18().len(), 18);
    }

    #[test]
    fn gta2_names_match_known_listing() {
        assert_eq!(
            name_for_bank("bil", 0, 320).as_deref(),
            Some("SFX_NEAR_CAR_NOISE_1")
        );
        assert_eq!(
            name_for_bank("BIL", 3, 320).as_deref(),
            Some("SFX_STANDARD_SALOON_ENGINE")
        );
        assert_eq!(
            name_for_bank("ste", 69, 320).as_deref(),
            Some("COP_RAD_WEVE_GOT")
        );
        assert_eq!(
            name_for_bank("wil", 99, 320).as_deref(),
            Some("COP_RADIO_IS")
        );
        assert_eq!(
            name_for_bank("wil", 120, 320).as_deref(),
            Some("COP_RADIO_SPACER_A")
        );
        assert_eq!(
            name_for_bank("wil", 136, 320).as_deref(),
            Some("COP_RADIO_AREA_15")
        );
        assert_eq!(
            name_for_bank("fstyle", 0, 18).as_deref(),
            Some("SFX_FE_UP_L")
        );
        assert_eq!(
            name_for_bank("fstyle", 17, 18).as_deref(),
            Some("SFX_FE_CHEAT_R")
        );
    }

    #[test]
    fn unknown_banks_get_no_names() {
        assert_eq!(name_for_bank("mystery", 0, 320), None);
        assert_eq!(name_for_bank("bil", 0, 18), None); // wrong total
        assert_eq!(name_for_bank("bil", 320, 320), None); // out of range id
    }
}
