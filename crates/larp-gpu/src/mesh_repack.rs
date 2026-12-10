//! `LARP_MESH_REPACK` (MESH-ALLOC-2): the runtime side of the meshlet repack — the data
//! transform that lets each mesh group declare 64 vertices / 64 primitives instead of
//! 128/128, cutting the dominant VERTEX term of the per-group output reservation
//! (DC-ARCH-1 sec 5c; the split halves only the primitive term).
//!
//! The shader side (`larp_shader::emit::mesh_repack` + the declaration site in `lower.rs`)
//! lowers the declaration to 64/64 for an admitted mesh program. This module repacks the
//! title's meshlet RECORDS into sub-meshlets of <=64v/<=64p (indices remapped into the
//! sub-meshlet's local 0..63, shared vertices duplicated across sub-meshlets), so the
//! program at 64/64 draws exactly the geometry it drew at 128/128. The dispatch runs the
//! repacked sub-meshlet count instead of the meshlet count.
//!
//! Data lifetime (pieces.rs): the title's meshlet descriptor buffers are placed buffers
//! whose bytes the title CPU writes once at load and never changes, so the repack is a
//! ONE-TIME pass cached by the buffer's piece, not per-frame work.
//!
//! The per-program meshlet LAYOUT (record stride, the header's vertex/primitive count and
//! offset fields, the unique-vertex-index list and the primitive-index list, and the
//! descriptor that names the buffer) is program-specific: the console program reads it
//! through its own scalar-descriptor loads (e.g. 89a62261 loads the counts at meshlet+12
//! from the descriptor its user data 0xc0 names). Recovering it per program is the
//! connectivity census's job (`LARP_MESH_REPACK=census` prints what it observes); a
//! program whose layout is not recovered is KEPT at its declaration (never lowered, so it
//! can never clip). This is the U_Lim part: the recovery + the real-title census numbers
//! need the census run; the infrastructure here is built and the transform is unit- and
//! device-tested on controlled meshlet data.
//!
//! Default off: nothing here runs.

use std::collections::HashMap;
use std::sync::Mutex;

use larp_shader::emit::mesh_repack::{self as algo, Meshlet, MeshletCensus};

/// The per-program meshlet record layout the repack parses and rewrites. All offsets are
/// in dwords from the start of a meshlet record; `stride` is the record stride in dwords
/// (the console's MeshGroup input is `groupId * stride`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct MeshletLayout {
    /// Record stride in dwords (the MeshGroup multiplier).
    pub stride: u32,
    /// Dword offset of the vertex count within the record.
    pub vert_count: u32,
    /// Dword offset of the primitive count within the record.
    pub prim_count: u32,
    /// Dword offset of the unique-vertex-index list (global vertex ids, `vert_count` of
    /// them) within the record, or `u32::MAX` when the list lives in a separate buffer
    /// named by a header offset field (then `vertex_refs_offset_field` names that field).
    pub vertex_refs: u32,
    /// Dword offset of the primitive-index list (3 local ids per primitive) within the
    /// record, or `u32::MAX` when it lives in a separate buffer.
    pub indices: u32,
}

/// A repacked meshlet buffer: the sub-meshlet records laid out at the same stride, the
/// total sub-meshlet count (the dispatch's new group count), and the connectivity census.
pub(crate) struct Repacked {
    /// The repacked records, `sub_count * stride` dwords (each sub-meshlet padded to the
    /// stride so the program's `groupId * stride` addressing reads it unchanged).
    pub dwords: Vec<u32>,
    /// The dispatch's group count after the repack (sum of sub-meshlets).
    pub sub_count: u32,
    /// Per-meshlet census, in order.
    pub census: Vec<MeshletCensus>,
}

/// Parse one meshlet record from the buffer at `record_at` (dword index) under `layout`.
fn parse_meshlet(buf: &[u32], record_at: usize, layout: &MeshletLayout) -> Meshlet {
    let get = |off: u32| -> u32 { buf.get(record_at + off as usize).copied().unwrap_or(0) };
    let vertex_count = get(layout.vert_count).min(algo::REPACK_MAX * 2);
    let primitive_count = get(layout.prim_count).min(algo::REPACK_MAX * 2);
    let mut vertex_refs = Vec::with_capacity(vertex_count as usize);
    for v in 0..vertex_count {
        vertex_refs.push(get(layout.vertex_refs + v));
    }
    let mut indices = Vec::with_capacity(3 * primitive_count as usize);
    for p in 0..primitive_count {
        for k in 0..3 {
            indices.push(get(layout.indices + 3 * p + k));
        }
    }
    Meshlet { vertex_count, primitive_count, vertex_refs, indices }
}

/// Serialize a sub-meshlet into a record at `record_at` (dword index), padded to the stride.
/// The counts drop to the sub-meshlet's; the unique-vertex list and the remapped indices
/// are written at the layout's offsets. The rest of the record (bounds, cone, offsets the
/// program reads for vertex data) is copied from the original record so the program's
/// other loads are unchanged.
fn write_sub(buf: &mut [u32], record_at: usize, layout: &MeshletLayout, original: &[u32], sub: &algo::SubMeshlet) {
    let stride = layout.stride as usize;
    // Copy the original record's bytes (bounds, vertex-data offsets, etc.).
    for k in 0..stride {
        buf[record_at + k] = original.get(k).copied().unwrap_or(0);
    }
    let put = |buf: &mut [u32], off: u32, v: u32| {
        if let Some(slot) = buf.get_mut(record_at + off as usize) {
            *slot = v;
        }
    };
    put(buf, layout.vert_count, sub.vertex_count());
    put(buf, layout.prim_count, sub.primitive_count());
    for (v, &g) in sub.vertex_refs.iter().enumerate() {
        put(buf, layout.vertex_refs + v as u32, g);
    }
    for (i, &local) in sub.indices.iter().enumerate() {
        put(buf, layout.indices + i as u32, local);
    }
}

/// Repack `meshlet_count` meshlet records of `buf` (starting at dword `base`) under
/// `layout` into sub-meshlets of <=64v/<=64p, laid out at the same stride. Returns the
/// repacked records, the new dispatch count and the per-meshlet census. The transform
/// preserves every primitive's global vertex triple (`algo::preserves_geometry`).
pub(crate) fn repack_buffer(buf: &[u32], base: usize, meshlet_count: u32, layout: &MeshletLayout) -> Repacked {
    let stride = layout.stride as usize;
    let mut out: Vec<u32> = Vec::new();
    let mut census = Vec::new();
    let mut sub_count = 0u32;
    for m in 0..meshlet_count as usize {
        let record_at = base + m * stride;
        let meshlet = parse_meshlet(buf, record_at, layout);
        let c = algo::census(&meshlet, algo::REPACK_MAX);
        census.push(c);
        let subs = algo::repack(&meshlet, algo::REPACK_MAX, algo::REPACK_MAX);
        let original = &buf[record_at..(record_at + stride).min(buf.len())];
        if subs.is_empty() {
            // An empty meshlet still occupies one record (counts 0) so the dispatch's
            // group indexing stays aligned; it draws nothing.
            let at = out.len();
            out.resize(at + stride, 0);
            for k in 0..stride {
                out[at + k] = original.get(k).copied().unwrap_or(0);
            }
            if let Some(s) = out.get_mut(at + layout.vert_count as usize) { *s = 0; }
            if let Some(s) = out.get_mut(at + layout.prim_count as usize) { *s = 0; }
            sub_count += 1;
            continue;
        }
        for sub in &subs {
            let at = out.len();
            out.resize(at + stride, 0);
            write_sub(&mut out, at, layout, original, sub);
            sub_count += 1;
        }
    }
    Repacked { dwords: out, sub_count, census }
}

/// The connectivity census of a meshlet buffer under a layout (the `census` switch form):
/// per-meshlet vertex/primitive counts, cross-half primitives, shared vertices, bins and
/// the duplication a 64-vertex re-split adds. Printed per hot program by the census run.
pub(crate) fn census_buffer(buf: &[u32], base: usize, meshlet_count: u32, layout: &MeshletLayout) -> Vec<MeshletCensus> {
    let stride = layout.stride as usize;
    (0..meshlet_count as usize)
        .map(|m| algo::census(&parse_meshlet(buf, base + m * stride, layout), algo::REPACK_MAX))
        .collect()
}

/// Aggregate census over many meshlets (the per-program line the census run prints).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CensusTotals {
    pub meshlets: u32,
    pub vertices: u64,
    pub primitives: u64,
    pub cross_half_primitives: u64,
    pub shared_across_halves: u64,
    pub bins: u64,
    pub duplicated_vertices: u64,
}

impl CensusTotals {
    pub fn add(&mut self, c: &MeshletCensus) {
        self.meshlets += 1;
        self.vertices += u64::from(c.vertex_count);
        self.primitives += u64::from(c.primitive_count);
        self.cross_half_primitives += u64::from(c.cross_half_primitives);
        self.shared_across_halves += u64::from(c.shared_across_halves);
        self.bins += u64::from(c.bins);
        self.duplicated_vertices += u64::from(c.duplicated_vertices);
    }
}

/// The repack cache: a buffer piece's repacked records, keyed by its system address and
/// the layout. The title's meshlet bytes are static after load (pieces.rs), so the repack
/// is one-time; a piece released and remade is repacked again under its new address.
static CACHE: Mutex<Option<HashMap<(u64, MeshletLayout), std::sync::Arc<Repacked>>>> = Mutex::new(None);

/// Whether `LARP_MESH_REPACK` lowers the declaration / repacks the data (the `1` form).
pub(crate) fn on() -> bool {
    larp_shader::emit::xcost::repack_lowers()
}

/// Whether the census form is asked (`census`): observe and print, do not lower.
pub(crate) fn census_mode() -> bool {
    larp_shader::emit::xcost::repack() == larp_shader::emit::xcost::REPACK_CENSUS
}

/// The mesh dispatch's group count under the repack: the repacked sub-meshlet count when the
/// one-time repack pass has run for the bound meshlet buffer, else the title's count `x`
/// unchanged. The pass feeds [`CACHE`] keyed by the buffer's piece; until the per-program
/// layout is recovered (U_Lim, the census run) no entry exists and the dispatch is the
/// title's — which is safe because the declaration is then not lowered either (the same
/// `layout_recovered` gate). When the repack fires, `sub_count >= x` (every meshlet becomes
/// >=1 sub-meshlet), so the dispatch draws every primitive across the sub-meshlets.
pub(crate) fn dispatch_groups(x: u32, buffer_address: u64, layout: Option<MeshletLayout>) -> u32 {
    if !on() {
        return x;
    }
    let Some(layout) = layout else { return x };
    let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = cache.as_ref() {
        if let Some(r) = map.get(&(buffer_address, layout)) {
            return r.sub_count.min(65_535);
        }
    }
    x
}

/// The RAW runtime facts the census records at a mesh draw, WITHOUT needing the layout
/// (MAX 19:1x): the user-data dwords the program reads (incl. 0xc0 and the one feeding
/// s21/s28), the buffer descriptors those resolve to (base GPU VA, size, stride, format),
/// the dispatch/group count, and a bounded CPU-readable copy of the first meshlet records
/// plus the bytes the vertex-index loads hit. The layout is recovered FROM these lines
/// after the run. Every mesh draw of a census-target program emits a line, so ZERO lines
/// for a program means it was not observed (never a silent "no data").
pub(crate) struct BufferFact {
    pub title_param: u8,
    pub slot: u32,
    pub address: u64,
    pub size: u64,
    /// `resource::describe_at`: base VA, size, stride, format.
    pub desc: String,
    /// The first dwords of the buffer's system copy (bounded; the candidate meshlet records
    /// and the bytes the vertex-index loads hit). Empty if not readable.
    pub first_dwords: Vec<u32>,
}

pub(crate) struct CensusFacts {
    pub hash: String,
    pub groups: u32,
    pub hot: bool,
    /// The mesh stage's root-constant dwords (its user data).
    pub user_data: Vec<u32>,
    pub buffers: Vec<BufferFact>,
    /// A planted synthetic draw (the positive control): MUST show up in the census lines.
    pub planted: bool,
}

/// The hot mesh programs the census always records (DC-ARCH-1 / LARP-RQ-CARD-1 m1135); any
/// other mesh program is recorded too (bounded), flagged not-hot.
const HOT: &[&str] = &["89a62261", "adc5c689", "c89489af", "df4b2c77", "b7a81f5b", "fe660f2d", "ff2afa5e", "5bd95fde", "a657e35d", "9b330a4c", "903776ba", "cf43bdbf", "0a2ea81c", "56a84ca7", "ba8d52f4", "cf7742eb", "a6a6702e", "377b1b52"];

pub(crate) fn is_hot(hash: &str) -> bool {
    HOT.iter().any(|h| hash.starts_with(h))
}

/// The bounded byte copy: 64 records x 64 B = 1024 dwords, per program per minute.
const CENSUS_DWORDS: usize = 1024;
static LAST_COPY: Mutex<Option<HashMap<String, std::time::Instant>>> = Mutex::new(None);

/// Whether a census record is due for this program (rate-limited to one a minute, bounding
/// the line + the byte copy). Always true the first time, so every census-target program
/// that draws emits at least one line — zero lines means it was not observed.
pub(crate) fn record_due(hash: &str) -> bool {
    let mut g = LAST_COPY.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    let now = std::time::Instant::now();
    match map.get(hash) {
        Some(&t) if now.duration_since(t).as_secs() < 60 => false,
        _ => { map.insert(hash.to_owned(), now); true }
    }
}

/// Format one census line (the positive control tests this directly).
pub(crate) fn format_census(f: &CensusFacts) -> String {
    let mut s = format!(
        "mesh_repack census {}{} groups={} hot={} user_data[{}]={:?}",
        f.hash,
        if f.planted { " PLANTED-CONTROL" } else { "" },
        f.groups,
        f.hot,
        f.user_data.len(),
        f.user_data,
    );
    for b in &f.buffers {
        s.push_str(&format!(
            " | srv(param={},slot={}) va={:#x} size={} {} first{}={:?}",
            b.title_param, b.slot, b.address, b.size, b.desc,
            b.first_dwords.len(), b.first_dwords,
        ));
    }
    s
}

/// Record one mesh draw's raw facts (the `census` form). Emits a line every draw; the byte
/// copy is rate-limited per program. Zero lines for a program = not observed.
pub(crate) fn record_census(f: &CensusFacts) {
    tracing::info!(target: "larp_gpu::mesh_repack", "{}", format_census(f));
}

/// Read up to `CENSUS_DWORDS` dwords of a buffer's system copy at `address` (bounded,
/// counted as a census read). Empty if the address is not a readable piece.
pub(crate) fn first_dwords(address: u64, size: u64) -> Vec<u32> {
    let n = ((size / 4) as usize).min(CENSUS_DWORDS);
    if n == 0 || address == 0 {
        return Vec::new();
    }
    let ptr = crate::pieces::readable(address, (n * 4) as u64, crate::pieces::Reader::Map);
    if ptr == 0 || ptr == address {
        // `readable` returns `at` when it holds no piece: not a layer-readable copy.
        return Vec::new();
    }
    // SAFETY: `readable` gave the piece's system copy for [address, address+n*4); it is
    // valid CPU memory of at least that many bytes (the piece spans the request).
    unsafe { std::slice::from_raw_parts(ptr as *const u32, n).to_vec() }
}

/// The first indirect mesh record's group count (x), read from the title's argument buffer
/// at `arguments` if it is a layer-readable piece; 0 when it is GPU-written (cull-fed) and
/// not CPU-readable. The census records the count where it can; the hash/user-data/buffers
/// are recorded regardless.
pub(crate) fn indirect_group_count(arguments: u64) -> u32 {
    if arguments == 0 {
        return 0;
    }
    let ptr = crate::pieces::readable(arguments, 4, crate::pieces::Reader::Map);
    if ptr == 0 || ptr == arguments {
        return 0;
    }
    // SAFETY: `readable` gave the piece's system copy for [arguments, arguments+4).
    unsafe { *(ptr as *const u32) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A layout with the counts at +0/+1, the unique-vertex list at +2 (128 entries: 2..129)
    /// and the primitive indices at +130 (3*128=384 entries: 130..513), stride 576 dwords
    /// (large enough to hold both lists in one record for the test).
    fn layout() -> MeshletLayout {
        MeshletLayout { stride: 576, vert_count: 0, prim_count: 1, vertex_refs: 2, indices: 2 + 128 }
    }

    /// Build a buffer of `n` meshlet records, each a fan over its 128 local vertices with
    /// cross-half primitives (so the repack fires), identity unique-vertex list.
    fn buffer(n: usize) -> Vec<u32> {
        let l = layout();
        let mut buf = vec![0u32; n * l.stride as usize];
        for m in 0..n {
            let at = m * l.stride as usize;
            buf[at + l.vert_count as usize] = 128;
            buf[at + l.prim_count as usize] = 128;
            for v in 0..128 {
                buf[at + l.vertex_refs as usize + v] = (m * 128 + v) as u32; // global ids
            }
            for p in 0..128 {
                let tri = [p as u32, ((p + 1) % 128) as u32, ((p + 64) % 128) as u32];
                for k in 0..3 {
                    buf[at + l.indices as usize + 3 * p + k] = tri[k];
                }
            }
        }
        buf
    }

    #[test]
    fn repack_preserves_every_global_triangle_and_expands_the_count() {
        let buf = buffer(4);
        let r = repack_buffer(&buf, 0, 4, &layout());
        assert!(r.sub_count > 4, "cross-half meshlets repack into >1 sub-meshlet each");
        assert_eq!(r.dwords.len(), r.sub_count as usize * layout().stride as usize);
        // Reconstruct the drawn triangles from the repacked records and compare to the
        // original buffer's: every global triple preserved, exactly once.
        let l = layout();
        let mut got: Vec<[u32; 3]> = Vec::new();
        for s in 0..r.sub_count as usize {
            let at = s * l.stride as usize;
            let vc = r.dwords[at + l.vert_count as usize] as usize;
            let pc = r.dwords[at + l.prim_count as usize] as usize;
            assert!(vc <= 64 && pc <= 64, "sub-meshlet ceiling");
            let refs = &r.dwords[at + l.vertex_refs as usize..at + l.vertex_refs as usize + vc];
            for p in 0..pc {
                let b = at + l.indices as usize + 3 * p;
                let tri = [
                    refs[r.dwords[b] as usize],
                    refs[r.dwords[b + 1] as usize],
                    refs[r.dwords[b + 2] as usize],
                ];
                assert!(r.dwords[b] < vc as u32 && r.dwords[b + 1] < vc as u32 && r.dwords[b + 2] < vc as u32);
                got.push(tri);
            }
        }
        let mut want: Vec<[u32; 3]> = Vec::new();
        for m in 0..4 {
            let at = m * l.stride as usize;
            let refs = &buf[at + l.vertex_refs as usize..at + l.vertex_refs as usize + 128];
            for p in 0..128 {
                let b = at + l.indices as usize + 3 * p;
                want.push([refs[buf[b] as usize], refs[buf[b + 1] as usize], refs[buf[b + 2] as usize]]);
            }
        }
        got.sort_unstable();
        want.sort_unstable();
        assert_eq!(got, want, "the repack draws exactly the original geometry");
    }

    #[test]
    fn census_counts_cross_half_and_duplication() {
        let buf = buffer(2);
        let c = census_buffer(&buf, 0, 2, &layout());
        assert_eq!(c.len(), 2);
        for m in &c {
            assert_eq!(m.vertex_count, 128);
            assert_eq!(m.primitive_count, 128);
            assert_eq!(m.cross_half_primitives, 128, "every primitive spans both halves");
            assert!(m.bins >= 2);
            assert!(m.duplicated_vertices > 0);
        }
        let mut t = CensusTotals::default();
        for m in &c { t.add(m); }
        assert_eq!(t.meshlets, 2);
        assert_eq!(t.cross_half_primitives, 256);
    }

    #[test]
    fn a_planted_wrong_remap_one_index_off_breaks_the_buffer_equivalence() {
        let buf = buffer(1);
        let mut r = repack_buffer(&buf, 0, 1, &layout());
        let l = layout();
        // Plant: corrupt one remapped index in the first non-empty sub-meshlet record.
        for s in 0..r.sub_count as usize {
            let at = s * l.stride as usize;
            let pc = r.dwords[at + l.prim_count as usize] as usize;
            if pc > 0 {
                let b = at + l.indices as usize;
                r.dwords[b] = (r.dwords[b] + 1) % 64;
                break;
            }
        }
        // The corrupted record no longer draws the original triple multiset.
        let mut got: Vec<[u32; 3]> = Vec::new();
        for s in 0..r.sub_count as usize {
            let at = s * l.stride as usize;
            let vc = r.dwords[at + l.vert_count as usize] as usize;
            let pc = r.dwords[at + l.prim_count as usize] as usize;
            let refs = &r.dwords[at + l.vertex_refs as usize..at + l.vertex_refs as usize + vc];
            for p in 0..pc {
                let b = at + l.indices as usize + 3 * p;
                if (r.dwords[b] as usize) < vc && (r.dwords[b+1] as usize) < vc && (r.dwords[b+2] as usize) < vc {
                    got.push([refs[r.dwords[b] as usize], refs[r.dwords[b+1] as usize], refs[r.dwords[b+2] as usize]]);
                }
            }
        }
        let mut want: Vec<[u32; 3]> = Vec::new();
        let at = 0;
        let refs = &buf[at + l.vertex_refs as usize..at + l.vertex_refs as usize + 128];
        for p in 0..128 {
            let b = at + l.indices as usize + 3 * p;
            want.push([refs[buf[b] as usize], refs[buf[b+1] as usize], refs[buf[b+2] as usize]]);
        }
        got.sort_unstable();
        want.sort_unstable();
        assert_ne!(got, want, "a one-index-off remap MUST break the drawn geometry");
    }

    #[test]
    fn an_empty_meshlet_keeps_one_zero_count_record() {
        let l = layout();
        let mut buf = vec![0u32; l.stride as usize];
        buf[l.vert_count as usize] = 0;
        buf[l.prim_count as usize] = 0;
        let r = repack_buffer(&buf, 0, 1, &l);
        assert_eq!(r.sub_count, 1);
        assert_eq!(r.dwords[l.vert_count as usize], 0);
        assert_eq!(r.dwords[l.prim_count as usize], 0);
    }

    /// POSITIVE CONTROL (MAX 19:1x): a planted synthetic draw MUST show up in the census
    /// line. If the recorder/format ever drops a draw, this fails — zero lines is "not
    /// observed", never a silent "no data".
    #[test]
    fn a_planted_synthetic_draw_shows_up_in_the_census_line() {
        let f = CensusFacts {
            hash: "deadbeef00000000".to_owned(),
            groups: 7,
            hot: false,
            user_data: vec![0x1234_5678, 0x9abc_def0],
            buffers: vec![BufferFact {
                title_param: 3,
                slot: 5,
                address: 0x2fb30000,
                size: 4096,
                desc: "buffer stride=128 format=raw".to_owned(),
                first_dwords: vec![128, 128, 0, 1],
            }],
            planted: true,
        };
        let line = format_census(&f);
        assert!(line.contains("PLANTED-CONTROL"), "the planted control must be marked: {line}");
        assert!(line.contains("deadbeef00000000"), "the program hash must appear: {line}");
        assert!(line.contains("groups=7"), "the dispatch count must appear: {line}");
        assert!(line.contains("0x12345678") || line.contains("305419896"), "the user-data dwords must appear: {line}");
        assert!(line.contains("va=0x2fb30000"), "the buffer GPU VA must appear: {line}");
        assert!(line.contains("stride=128"), "the descriptor must appear: {line}");
        // record_census must not panic on the planted draw (it logs the same line).
        record_census(&f);
    }

    #[test]
    fn the_hot_program_list_matches_the_measured_mesh_rows() {
        assert!(is_hot("89a62261aaaaaaaa"));
        assert!(is_hot("adc5c689bbbbbbbb"));
        assert!(is_hot("df4b2c77cccccccc"));
        assert!(!is_hot("0000000000000000"));
    }
}