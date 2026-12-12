//! Which structure a program traces while micromaps are on (`LARP_RT_OMM`).
//!
//! A micromap says "opaque" (commit without the program) or "transparent" (skip: opaque only
//! in mode 1) for a micro-triangle on the strength of the card's bake, which reproduces ONE
//! decision: the alpha test of the candidate body of `6d7fe774` (`shaders/omm/bake.hlsl`). A
//! program whose walk decides differently, or has no alpha test at all (a loop that culls or
//! forces non-opaque, one that commits every candidate), would meet a changed hit set if it
//! traced a structure that carries micromaps; and every pipeline opts in to micromaps
//! (`omm::pipeline_flags`), so none could even say "not these".
//!
//! So the route is chosen where a program is given its structure (`rt::structure`): every
//! top level built while micromaps are on exists twice, the one whose instances name the
//! twins (the micromap top) and one built from the title's own bottom levels (the plain top,
//! exactly the structure the switch off builds). [`route`] says which a (program, structure
//! view) is given. Only a pair read against the bake, site by site, is on the micromap list;
//! every other program of the layer, replaced or translated, and every other view of the one
//! program, is given the plain top and never meets a micromap. The evidence per program is in
//! `notes/current/LARP-OMM-1.md` (section A).

/// The replacement program whose candidate body the bake reproduces and which runs the bake.
pub(crate) const BAKE_PROGRAM: &str = "6d7fe7745ab9c6d8";

/// Which top level a trace gets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Route {
    /// The top level whose instances name the micromap twins.
    Micromap,
    /// The top level built from the title's bottom levels, as with the switch off.
    Plain,
}

/// The structure views of [`BAKE_PROGRAM`] whose sites were read against the bake (code
/// analysis in the note, section B): view 0 (t248: sites 1, 3, 5, 6) and view 1 (t249: sites
/// 2, 4), whose walks cull back faces and run the alpha-test body. View 2 (t250: site 7) forces
/// non-opaque and has no alpha test: every front face is a candidate that feeds the walk's
/// minimum, which a micromap would change (a transparent micro-triangle is skipped for good).
pub(crate) const MICROMAP_VIEWS: &[u32] = &[0, 1];

/// The route of a trace of program `hash`'s structure view `view` (the program's own number
/// of the structure it traces: `sites::view_slot` for a translated program of the table, the
/// declaration's `k` for a replacement). Everything not on the list is [`Route::Plain`].
pub(crate) fn route(hash: &str, view: u32) -> Route {
    if hash == BAKE_PROGRAM && MICROMAP_VIEWS.contains(&view) {
        Route::Micromap
    } else {
        Route::Plain
    }
}

/// Whether one of `p`'s stages is the program that holds the bake.
pub(crate) fn bakes(p: &crate::pipeline::host::HostPipeline) -> bool {
    p.stages.iter().any(|s| s.shader.hash == BAKE_PROGRAM)
}

/// The (program, view) pairs given each route, each said once in the log, for the count line.
static SEEN: std::sync::Mutex<Vec<(String, u32, Route)>> = std::sync::Mutex::new(Vec::new());

/// A trace was given its route (called at the bind): counted every time, and the first time
/// of each (program, view) pair is kept for the count line.
pub(crate) fn chosen(hash: &str, view: u32, route: Route) {
    super::stats::bind(route);
    let mut s = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if s.iter().any(|(h, v, _)| h == hash && *v == view) {
        return;
    }
    s.push((hash.to_owned(), view, route));
}

/// The pairs seen so far, as `6d7fe774.0:omm` / `1250dc06.0:plain`, for the count line.
pub(crate) fn seen_pairs() -> String {
    let s = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if s.is_empty() {
        return "none yet".to_owned();
    }
    let mut v: Vec<String> = s
        .iter()
        .map(|(h, view, r)| {
            let short = h.get(..8).unwrap_or(h);
            format!("{short}.{view}:{}", if *r == Route::Micromap { "omm" } else { "plain" })
        })
        .collect();
    v.sort();
    v.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_read_views_of_the_baking_program_get_the_micromap_top() {
        assert_eq!(route(BAKE_PROGRAM, 0), Route::Micromap);
        assert_eq!(route(BAKE_PROGRAM, 1), Route::Micromap);
        // Site 7 (view 2) forces non-opaque and has no alpha test: plain.
        assert_eq!(route(BAKE_PROGRAM, 2), Route::Plain);
        // The must-fail control: a program nobody read is never given micromaps.
        assert_eq!(route("0000000000000000", 0), Route::Plain);
        assert_eq!(route("", 0), Route::Plain);
    }

    /// The replacement programs of `shaders/replace` that trace a structure (call `Proceed()`, or
    /// name a `RaytracingAccelerationStructure`: the five shadow-ray programs trace through the
    /// shared include), by hash.
    fn tracing_programs() -> Vec<String> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
        let mut found = Vec::new();
        for e in std::fs::read_dir(&dir).expect("shaders/replace") {
            let path = e.expect("entry").path();
            if path.extension().and_then(|x| x.to_str()) != Some("hlsl") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            if text.contains(".Proceed()") || text.contains("RaytracingAccelerationStructure") {
                let stem = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                found.push(stem.split('.').next().unwrap_or("").to_owned());
            }
        }
        found.sort();
        found
    }

    #[test]
    fn every_replacement_that_traces_is_plain_but_the_one_the_bake_reproduces() {
        let programs = tracing_programs();
        // (the layer's own list: a count that drops to 0 would pass the loop below for nothing)
        assert!(programs.len() >= 64, "found {} programs that trace a structure", programs.len());
        assert!(programs.iter().any(|p| p == BAKE_PROGRAM));
        for p in &programs {
            for view in 0..4 {
                let want = if p == BAKE_PROGRAM && MICROMAP_VIEWS.contains(&view) { Route::Micromap } else { Route::Plain };
                assert_eq!(route(p, view), want, "program {p} view {view}");
            }
        }
        let micromap: Vec<&String> =
            programs.iter().filter(|p| (0..4).any(|v| route(p, v) == Route::Micromap)).collect();
        assert_eq!(micromap.len(), 1, "exactly one program is on the micromap list: {micromap:?}");
    }

    #[test]
    fn the_pairs_seen_are_listed_once_with_their_route() {
        chosen("6d7fe7745ab9c6d8", 0, Route::Micromap);
        chosen("6d7fe7745ab9c6d8", 0, Route::Micromap);
        chosen("1250dc0656b3c091", 0, Route::Plain);
        let s = seen_pairs();
        assert_eq!(s.matches("6d7fe774.0:omm").count(), 1, "{s}");
        assert!(s.contains("1250dc06.0:plain"), "{s}");
    }
}
