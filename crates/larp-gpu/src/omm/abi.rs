//! D3D12's opacity-micromap (DXR 1.2) structures and enumerations, declared here because the
//! `windows` crate of this build (0.62) has none of them. Written from the public DXR
//! functional specification (sections "Opacity micromaps", the geometry, build-input and
//! instance-flag descriptions), with a layout test for each structure.
//!
//! Every structure is C layout with the widths the specification gives. Pointers are held as
//! `u64` host addresses where the specification has a CPU pointer, so a structure is `Copy`
//! and has the same size on every host the tests run on (the layer is x86-64 only).

#![allow(dead_code)] // the whole of the specification's set; the layer uses most of it

/// `D3D12_RAYTRACING_GEOMETRY_TYPE_OMM_TRIANGLES`: triangle geometry with an opacity micromap
/// linkage (TRIANGLES is 0, PROCEDURAL_PRIMITIVE_AABBS 1).
pub(crate) const GEOMETRY_TYPE_OMM_TRIANGLES: i32 = 2;

/// `D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_OPACITY_MICROMAP_ARRAY` (TOP_LEVEL is 0,
/// BOTTOM_LEVEL 1).
pub(crate) const STRUCTURE_TYPE_OMM_ARRAY: i32 = 2;

/// Build flag `ALLOW_OMM_LINKAGE_UPDATE`: an update may change the linkage.
pub(crate) const BUILD_FLAG_ALLOW_OMM_LINKAGE_UPDATE: u32 = 0x40;
/// Build flag `ALLOW_DISABLE_OMMS`: instances of the bottom level may carry
/// [`INSTANCE_FLAG_DISABLE_OMMS`].
pub(crate) const BUILD_FLAG_ALLOW_DISABLE_OMMS: u32 = 0x80;

/// Instance flag `FORCE_OMM_2_STATE`: the unknown states are read as their known neighbours.
pub(crate) const INSTANCE_FLAG_FORCE_OMM_2_STATE: u32 = 0x10;
/// Instance flag `DISABLE_OMMS`: the instance's triangles use the geometry's opaque / non-opaque
/// state, whatever micromap they link.
pub(crate) const INSTANCE_FLAG_DISABLE_OMMS: u32 = 0x20;

/// `D3D12_RAYTRACING_TIER_1_2` as `D3D12_FEATURE_DATA_D3D12_OPTIONS5::RaytracingTier` carries it.
pub(crate) const TIER_1_2: i32 = 12;

/// `D3D12_PIPELINE_STATE_FLAG_RAYQUERY_ALLOW_OPACITY_MICROMAPS_ON_PRE_SM69_SHADERS`: every
/// `RayQuery` of a shader compiled before shader model 6.9 behaves as if it had named
/// `RAYQUERY_FLAG_ALLOW_OPACITY_MICROMAPS`. Valid for compute and graphics pipelines made
/// outside a state object.
pub(crate) const PIPELINE_FLAG_RAYQUERY_ALLOW_OMM_PRE_SM69: i32 = 0x80;

/// The maximum subdivision level of the format (`D3D12_RAYTRACING_OPACITY_MICROMAP_OC1_MAX_SUBDIVISION_LEVEL`).
pub(crate) const MAX_SUBDIVISION_LEVEL: u32 = 12;

/// `D3D12_RAYTRACING_OPACITY_MICROMAP_FORMAT`: two states (transparent, opaque) a micro-triangle.
pub(crate) const FORMAT_OC1_2_STATE: u32 = 1;
/// `D3D12_RAYTRACING_OPACITY_MICROMAP_FORMAT`: four states (the two known ones and two unknown
/// ones) a micro-triangle, two bits each.
pub(crate) const FORMAT_OC1_4_STATE: u32 = 2;

/// `D3D12_RAYTRACING_OPACITY_MICROMAP_STATE`, the value of a micro-triangle's entry.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum State {
    /// A hit here is ignored.
    Transparent = 0,
    /// A hit here is committed (before ray flags and instance flags act).
    Opaque = 1,
    /// A candidate (the shader decides); read as transparent in 2-state interpretation.
    UnknownTransparent = 2,
    /// A candidate (the shader decides); read as opaque in 2-state interpretation.
    UnknownOpaque = 3,
}

impl State {
    pub(crate) fn from_bits(b: u8) -> State {
        match b & 3 {
            0 => State::Transparent,
            1 => State::Opaque,
            2 => State::UnknownTransparent,
            _ => State::UnknownOpaque,
        }
    }

    /// Whether the state hands the shader a candidate.
    pub(crate) fn is_unknown(self) -> bool {
        matches!(self, State::UnknownTransparent | State::UnknownOpaque)
    }
}

/// `D3D12_RAYTRACING_OPACITY_MICROMAP_SPECIAL_INDEX`, the values of an entry of a geometry's
/// micromap index buffer that name a uniform state instead of an entry of the array (the
/// specification's negative values, as the index buffer's format holds them: here 32 bits).
pub(crate) const SPECIAL_FULLY_TRANSPARENT: u32 = 0xFFFF_FFFF;
pub(crate) const SPECIAL_FULLY_OPAQUE: u32 = 0xFFFF_FFFE;
pub(crate) const SPECIAL_FULLY_UNKNOWN_TRANSPARENT: u32 = 0xFFFF_FFFD;
pub(crate) const SPECIAL_FULLY_UNKNOWN_OPAQUE: u32 = 0xFFFF_FFFC;

/// `D3D12_RAYTRACING_OPACITY_MICROMAP_HISTOGRAM_ENTRY`: how many micromaps of one level and
/// format an array holds (12 bytes).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(C)]
pub(crate) struct HistogramEntry {
    pub count: u32,
    pub subdivision_level: u32,
    pub format: u32,
}

/// `D3D12_RAYTRACING_OPACITY_MICROMAP_DESC`: one micromap of an array's input (8 bytes): its
/// byte offset in the input buffer, and its level (low 16 bits) and format (high 16) in one dword.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(C)]
pub(crate) struct MicromapDesc {
    pub byte_offset: u32,
    pub level_and_format: u32,
}

impl MicromapDesc {
    pub(crate) fn new(byte_offset: u32, level: u32, format: u32) -> MicromapDesc {
        MicromapDesc { byte_offset, level_and_format: (level & 0xFFFF) | ((format & 0xFFFF) << 16) }
    }

    pub(crate) fn level(&self) -> u32 {
        self.level_and_format & 0xFFFF
    }

    pub(crate) fn format(&self) -> u32 {
        self.level_and_format >> 16
    }
}

/// `D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE` (16 bytes).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(C)]
pub(crate) struct AddressAndStride {
    pub start: u64,
    pub stride: u64,
}

/// `D3D12_RAYTRACING_OPACITY_MICROMAP_ARRAY_DESC` (40 bytes): the input of an array's build.
/// `histogram` is a host address of `histogram_entries` [`HistogramEntry`] (the specification's
/// CPU pointer).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(C)]
pub(crate) struct ArrayDesc {
    pub histogram_entries: u32,
    pub histogram: u64,
    /// The raw micromap data, on 128 bytes, in non-pixel-shader-resource state.
    pub input_buffer: u64,
    /// One [`MicromapDesc`] an entry, 4-byte aligned.
    pub per_micromap_descs: AddressAndStride,
}

/// `D3D12_RAYTRACING_GEOMETRY_OMM_LINKAGE_DESC` (40 bytes): which micromap each triangle uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(C)]
pub(crate) struct LinkageDesc {
    /// An entry a triangle: an index of the array (plus the base location) or one of the
    /// `SPECIAL_*` values. Read when the geometry is built, in non-pixel-shader-resource state.
    pub index_buffer: AddressAndStride,
    /// `DXGI_FORMAT` of the index buffer: R32_UINT 42, R16_UINT 57, R8_UINT 62, UNKNOWN 0.
    pub index_format: u32,
    /// Added to every non-special index.
    pub base_location: u32,
    /// The array, in the acceleration-structure state, dereferenced while rays trace.
    pub array: u64,
}

/// `D3D12_RAYTRACING_GEOMETRY_OMM_TRIANGLES_DESC` (16 bytes): the union member of a geometry
/// description of type [`GEOMETRY_TYPE_OMM_TRIANGLES`], two host pointers.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(C)]
pub(crate) struct OmmTrianglesDesc {
    /// A `D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC` (48 bytes) of the geometry.
    pub triangles: u64,
    /// A [`LinkageDesc`].
    pub linkage: u64,
}

pub(crate) const DXGI_FORMAT_R32_UINT: u32 = 42;
pub(crate) const DXGI_FORMAT_R16_UINT: u32 = 57;

/// The bytes of one micromap of `level` in `format` (4^level entries of 1 or 2 bits), at least
/// one byte. The layer keeps each on 4 bytes ([`ENTRY_ALIGN`]).
pub(crate) fn micromap_bytes(level: u32, format: u32) -> u32 {
    let bits = if format == FORMAT_OC1_2_STATE { 1u64 } else { 2 };
    let total = (1u64 << (2 * level)) * bits;
    total.div_ceil(8).max(1) as u32
}

/// Each micromap of the input buffer begins on this many bytes.
pub(crate) const ENTRY_ALIGN: u32 = 4;

/// The input buffer's own alignment (the specification: 128 bytes).
pub(crate) const INPUT_ALIGN: u64 = 128;

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, offset_of, size_of};

    #[test]
    fn histogram_entry_is_three_dwords() {
        assert_eq!(size_of::<HistogramEntry>(), 12);
        assert_eq!(offset_of!(HistogramEntry, count), 0);
        assert_eq!(offset_of!(HistogramEntry, subdivision_level), 4);
        assert_eq!(offset_of!(HistogramEntry, format), 8);
    }

    #[test]
    fn micromap_desc_is_two_dwords_with_level_low_and_format_high() {
        assert_eq!(size_of::<MicromapDesc>(), 8);
        let d = MicromapDesc::new(0x40, 3, FORMAT_OC1_4_STATE);
        assert_eq!(d.byte_offset, 0x40);
        // `UINT SubdivisionLevel : 16; Format : 16;` packs the first field low.
        assert_eq!(d.level_and_format, 0x0002_0003);
        assert_eq!((d.level(), d.format()), (3, FORMAT_OC1_4_STATE));
    }

    #[test]
    fn address_and_stride_is_two_qwords() {
        assert_eq!((size_of::<AddressAndStride>(), align_of::<AddressAndStride>()), (16, 8));
    }

    #[test]
    fn array_desc_layout_matches_the_specification() {
        // UINT, (pad), pointer, GPUVA, GPUVA+stride: 4 + 4 + 8 + 8 + 16.
        assert_eq!(size_of::<ArrayDesc>(), 40);
        assert_eq!(offset_of!(ArrayDesc, histogram), 8);
        assert_eq!(offset_of!(ArrayDesc, input_buffer), 16);
        assert_eq!(offset_of!(ArrayDesc, per_micromap_descs), 24);
    }

    #[test]
    fn linkage_desc_layout_matches_the_specification() {
        // AddressAndStride (16), DXGI_FORMAT (4), UINT (4), GPUVA (8).
        assert_eq!(size_of::<LinkageDesc>(), 32);
        assert_eq!(offset_of!(LinkageDesc, index_format), 16);
        assert_eq!(offset_of!(LinkageDesc, base_location), 20);
        assert_eq!(offset_of!(LinkageDesc, array), 24);
    }

    #[test]
    fn omm_triangles_desc_fits_the_geometry_unions_room() {
        // The geometry description's union is as large as the triangles description (48 bytes);
        // the specification gives the micromap one two pointers "to keep it from exceeding" it.
        assert_eq!(size_of::<OmmTrianglesDesc>(), 16);
        assert!(size_of::<OmmTrianglesDesc>() <= 48);
    }

    #[test]
    fn the_geometry_description_of_the_windows_crate_holds_ours_in_its_union() {
        use windows::Win32::Graphics::Direct3D12::D3D12_RAYTRACING_GEOMETRY_DESC;
        // type (4) + flags (4) + the union (48) = 56: the title's own 56-byte description.
        assert_eq!(size_of::<D3D12_RAYTRACING_GEOMETRY_DESC>(), 56);
        assert_eq!(offset_of!(D3D12_RAYTRACING_GEOMETRY_DESC, Anonymous), 8);
    }

    #[test]
    fn the_specification_values_are_the_ones_declared() {
        assert_eq!(GEOMETRY_TYPE_OMM_TRIANGLES, 2);
        assert_eq!(STRUCTURE_TYPE_OMM_ARRAY, 2);
        assert_eq!(BUILD_FLAG_ALLOW_DISABLE_OMMS, 0x80);
        assert_eq!(BUILD_FLAG_ALLOW_OMM_LINKAGE_UPDATE, 0x40);
        assert_eq!(INSTANCE_FLAG_DISABLE_OMMS, 0x20);
        assert_eq!(INSTANCE_FLAG_FORCE_OMM_2_STATE, 0x10);
        assert_eq!(TIER_1_2, 12);
        assert_eq!(PIPELINE_FLAG_RAYQUERY_ALLOW_OMM_PRE_SM69, 0x80);
        assert_eq!(State::Transparent as u8, 0);
        assert_eq!(State::Opaque as u8, 1);
        assert_eq!(State::UnknownTransparent as u8, 2);
        assert_eq!(State::UnknownOpaque as u8, 3);
        // -1, -2, -3, -4 in a 32-bit index buffer.
        assert_eq!(SPECIAL_FULLY_TRANSPARENT as i32, -1);
        assert_eq!(SPECIAL_FULLY_OPAQUE as i32, -2);
        assert_eq!(SPECIAL_FULLY_UNKNOWN_TRANSPARENT as i32, -3);
        assert_eq!(SPECIAL_FULLY_UNKNOWN_OPAQUE as i32, -4);
    }

    #[test]
    fn micromap_bytes_counts_two_bits_a_micro_triangle() {
        // 4^3 micro-triangles x 2 bits = 128 bits = 16 bytes; 4^4: 64; one bit each halves it.
        assert_eq!(micromap_bytes(3, FORMAT_OC1_4_STATE), 16);
        assert_eq!(micromap_bytes(4, FORMAT_OC1_4_STATE), 64);
        assert_eq!(micromap_bytes(3, FORMAT_OC1_2_STATE), 8);
        // Level 0: 1 micro-triangle, 2 bits: one byte (never zero).
        assert_eq!(micromap_bytes(0, FORMAT_OC1_4_STATE), 1);
        assert_eq!(micromap_bytes(1, FORMAT_OC1_4_STATE), 1);
        assert_eq!(micromap_bytes(2, FORMAT_OC1_4_STATE), 4);
    }

    #[test]
    fn state_bits_round_trip() {
        for b in 0..4u8 {
            assert_eq!(State::from_bits(b) as u8, b);
        }
        assert!(State::UnknownOpaque.is_unknown() && State::UnknownTransparent.is_unknown());
        assert!(!State::Opaque.is_unknown() && !State::Transparent.is_unknown());
    }
}
