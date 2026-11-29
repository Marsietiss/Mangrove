//! `VICTORY_RENDERER_TEMPORAL=1`: the title's own temporal pass (renderer 6)
//! in place of its FidelityFX upscaler path, which the console check picks
//! on Series S (renderer 7). The scene stays at the title's own size and its
//! temporal pass scales it up. The retail image's renderer selection is
//! patched before it is mapped; the bytes are checked against the stock ones
//! first, another build is refused, not patched.
//!
//! Idea from trustno1-coder/VIctory-NVIDIA #1299 (mrp1no), GPL-3.0.

use anyhow::{Context, Result, ensure};
use victory_loader::PreparedImage;

const RETAIL_BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
/// The title's renderer selection: `mov eax, 6; cmovne eax, ecx`.
const RENDERER_SELECTION: u32 = 0x007e_9421;
const STOCK_RENDERER_SELECTION: [u8; 8] = [0xb8, 6, 0, 0, 0, 0x0f, 0x45, 0xc1];

/// Renderer 6 every time (`mov eax, 6; nop; nop; nop`).
pub(super) fn prepare_temporal(image: &mut PreparedImage) -> Result<()> {
    ensure!(
        image.original_hash.to_hex().as_str() == RETAIL_BUILD,
        "the renderer selection is only known for the retail build {RETAIL_BUILD}"
    );
    let selection = field::<8>(image, RENDERER_SELECTION)?;
    ensure!(*selection == STOCK_RENDERER_SELECTION, "unexpected renderer selection");
    *selection = [0xb8, 6, 0, 0, 0, 0x90, 0x90, 0x90];
    Ok(())
}

fn field<const N: usize>(image: &mut PreparedImage, rva: u32) -> Result<&mut [u8; N]> {
    let offset = image.info.rva_to_file_offset(rva).context("renderer field missing")? as usize;
    image
        .bytes
        .get_mut(offset..offset + N)
        .context("incomplete renderer field")?
        .try_into()
        .context("invalid renderer field length")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With the retail executable named by `VICTORY_DISPLAY_PROFILE_TEST_IMAGE`
    /// (not part of the repository): renderer 6 written, a second patch
    /// refused; without it, nothing is checked.
    #[test]
    fn patches_the_renderer_to_its_temporal_pass() {
        let Some(path) = std::env::var_os("VICTORY_DISPLAY_PROFILE_TEST_IMAGE") else {
            return;
        };
        let bytes = std::fs::read(path).unwrap();
        let mut image = victory_loader::prepare(&bytes).unwrap();
        prepare_temporal(&mut image).unwrap();
        assert_eq!(*field::<8>(&mut image, RENDERER_SELECTION).unwrap(), [0xb8, 6, 0, 0, 0, 0x90, 0x90, 0x90]);
        assert!(prepare_temporal(&mut image).is_err());
    }
}
