//! Native replacement has a required SDK mode, not an arbitrary output size
//! from which to infer a mode. The generic FidelityFX caller still infers it.
use super::plan::{LiveMode, Mode};

pub(super) fn select(
    requested: Mode, live: LiveMode, render: [u32; 2], output: [u32; 2],
    sizes: Option<[[u32; 2]; 3]>, allow_range: bool,
) -> Result<u32, &'static str> {
    if requested != Mode::Quality
        || !matches!(live, LiveMode::Auto | LiveMode::Mode(Mode::Quality))
    {
        return Err("native SR requires launch Quality with no conflicting live override");
    }
    let [best, min, max] = sizes.ok_or("no SDK settings for native Quality")?;
    if (0..2).any(|i| render[i] == 0 || render[i] > output[i] || best[i] == 0 || best[i] > output[i]) {
        return Err("invalid native Quality input/output/optimal extent");
    }
    // An SDK can report only the optimal dimensions. Do not infer an
    // interval from missing bounds or from an unrelated mode's dimensions.
    let no_range = min == [0, 0] && max == [0, 0];
    let coherent = (0..2).all(|i| min[i] != 0 && min[i] <= best[i] && best[i] <= max[i]);
    if !no_range && !coherent {
        return Err("incoherent SDK bounds for native Quality");
    }
    if render != best && !(allow_range && coherent && (0..2).all(|i| min[i] <= render[i] && render[i] <= max[i])) {
        return Err("verified native inputs do not fit the requested Quality mode");
    }
    Ok(requested.sl_mode())
}

#[cfg(test)]
mod tests {
    use super::*;
    const IN: [u32; 2] = [2560, 1440];
    const OUT: [u32; 2] = [3840, 2160];
    #[test]
    fn native_quality_does_not_guess_between_overlapping_driver_modes() {
        let all_answer = [[1920, 1080], [1280, 720], OUT];
        // A driver exposing the same range for every mode makes the legacy
        // generic picker choose the first equal-size candidate (DLAA).
        assert_ne!(super::super::plan::pick_mode(IN, OUT, |_| Some(OUT)), Some(Mode::Quality.sl_mode()));
        assert_eq!(select(Mode::Quality, LiveMode::Auto, IN, OUT, Some(all_answer), true), Ok(Mode::Quality.sl_mode()));
        assert!(select(Mode::Quality, LiveMode::Auto, IN, OUT, Some(all_answer), false).is_err());
    }
    #[test]
    fn missing_ranges_only_accept_the_exact_query_for_quality() {
        let run = |render, sizes| select(Mode::Quality, LiveMode::Auto, render, OUT, sizes, true);
        assert!(run(IN, Some([IN, [0, 0], [0, 0]])).is_ok());
        assert!(run([1920, 1080], Some([IN, [0, 0], [0, 0]])).is_err());
        assert!(run(IN, None).is_err());
        assert!(run(IN, Some([IN, [1, 0], OUT])).is_err());
        assert!(run(IN, Some([[1920, 1080], [1280, 720], [2500, 1600]])).is_err());
    }
    #[test]
    fn live_off_and_other_modes_cannot_be_overridden_by_native() {
        for live in [LiveMode::Off, LiveMode::Mode(Mode::Balanced)] {
            assert!(select(Mode::Quality, live, IN, OUT, Some([IN, IN, IN]), true).is_err());
        }
    }
}
