impl Host {
    /// Whether the host runs mesh shaders at shader model 6.6 (translated
    /// mesh shaders need both); logged once.
    pub(crate) fn mesh_shaders(&self) -> bool {
        static MESH: OnceLock<bool> = OnceLock::new();
        *MESH.get_or_init(|| {
            let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS7::default();
            let mut model = D3D12_FEATURE_DATA_SHADER_MODEL {
                HighestShaderModel: D3D_SHADER_MODEL_6_6,
            };
            // SAFETY: each query writes its own structure of the given size.
            let ok = unsafe {
                self.device
                    .CheckFeatureSupport(
                        D3D12_FEATURE_D3D12_OPTIONS7,
                        (&raw mut options).cast(),
                        size_of_val(&options) as u32,
                    )
                    .is_ok()
                    && self
                        .device
                        .CheckFeatureSupport(
                            D3D12_FEATURE_SHADER_MODEL,
                            (&raw mut model).cast(),
                            size_of_val(&model) as u32,
                        )
                        .is_ok()
            };
            let mesh = ok
                && options.MeshShaderTier != D3D12_MESH_SHADER_TIER_NOT_SUPPORTED
                && model.HighestShaderModel.0 >= D3D_SHADER_MODEL_6_6.0;
            tracing::info!(mesh, "host mesh shader support");
            mesh
        })
    }

    /// Whether the host GPU supports the depth bounds test; logged once.
    pub(crate) fn depth_bounds(&self) -> bool {
        static BOUNDS: OnceLock<bool> = OnceLock::new();
        *BOUNDS.get_or_init(|| {
            let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS2::default();
            // SAFETY: writes `options` of the given size.
            let ok = unsafe {
                self.device
                    .CheckFeatureSupport(
                        D3D12_FEATURE_D3D12_OPTIONS2,
                        (&raw mut options).cast(),
                        size_of_val(&options) as u32,
                    )
                    .is_ok()
            };
            let supported = ok && options.DepthBoundsTestSupported.as_bool();
            tracing::info!(supported, "host depth bounds support");
            supported
        })
    }

    /// A new list, open for recording.
    pub(crate) fn new_list(&self) -> windows::core::Result<HostList> {
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        let before = private_bytes();
        let list = self.make_list();
        LISTS[0].fetch_add(1, Ordering::Relaxed);
        // (May shrink while a list is made, on another thread's account:
        // added as it is, the sum is what counts.)
        #[cfg(feature = "diagnostics")]
        LISTS[2].fetch_add(private_bytes().wrapping_sub(before), Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        {
            use crate::copystat::{C, add};
            add(C::HostLists, 1);
            add(C::HostListNs, started.elapsed().as_nanos() as u64);
        }
        list
    }

    /// An allocator and a closed list for a prelude.
    fn make_prelude(&self) -> Option<Prelude> {
        // SAFETY: plain object creation.
        let made: windows::core::Result<Prelude> = unsafe {
            (|| {
                let allocator: ID3D12CommandAllocator =
                    self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
                let list: ID3D12GraphicsCommandList =
                    self.device
                        .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
                list.Close()?;
                Ok((allocator, list))
            })()
        };
        LISTS[1].fetch_add(1, Ordering::Relaxed);
        match made {
            Ok(prelude) => Some(prelude),
            Err(e) => {
                tracing::warn!(error = %e, "no host list for a prelude");
                None
            }
        }
    }

    fn make_list(&self) -> windows::core::Result<HostList> {
        // SAFETY: plain object creation.
        unsafe {
            let allocator: ID3D12CommandAllocator = self
                .device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList = self.device.CreateCommandList(
                0,
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                &allocator,
                None,
            )?;
            let prelude = prelude_pool::Slot::new(self);
            #[cfg(feature = "diagnostics")]
            let notes = std::sync::Arc::<Mutex<Vec<Note>>>::default();
            let pipelines = std::sync::Arc::<Mutex<std::collections::BTreeSet<String>>>::default();
            #[cfg(feature = "diagnostics")]
            let indirects = indirects::Shared::default();
            #[cfg(feature = "diagnostics")]
            if dred_on() || dred_light() {
                static NUMBER: AtomicU32 = AtomicU32::new(0);
                let number = NUMBER.fetch_add(1, Ordering::Relaxed);
                name(&list, || format!("victory host list {number}"));
                let mut all = LIST_NOTES.lock().unwrap_or_else(|e| e.into_inner());
                if number.is_multiple_of(256) {
                    all.retain(|_, l| l.0.strong_count() > 0);
                }
                all.insert(
                    number,
                    (
                        std::sync::Arc::downgrade(&notes),
                        std::sync::Arc::downgrade(&pipelines),
                        std::sync::Arc::downgrade(&indirects),
                    ),
                );
            }
            Ok(HostList {
                sr_choice_generation:0.into(),
                sr_mark: Default::default(),
                allocator,
                list,
                deferred: Mutex::default(),
                scratch: Mutex::default(),
                states: Mutex::default(),
                twins: Mutex::default(),
                twins_writing: std::sync::atomic::AtomicBool::new(false),
                prelude,
                pipelines,
                #[cfg(feature = "diagnostics")]
                indirects,
                budget: OnceLock::new(),
                card_budget: OnceLock::new(),
                indirect_args: Mutex::default(),
                batch_args: Mutex::default(),
                coming: Mutex::default(),
                pass_note: crate::passframe::Note::default(),
                epoch: std::sync::atomic::AtomicU64::new(next_epoch()),
                upscale: std::sync::atomic::AtomicU64::new(0),
                hudless: std::sync::atomic::AtomicU64::new(0),
                _alive: Counted::new(),
                #[cfg(feature = "diagnostics")]
                notes,
                #[cfg(feature = "diagnostics")]
                stamps: OnceLock::new(),
            })
        }
    }

    /// The card's clock ([`CARD_CLOCK_US`]), made at the first send.
    fn card_clock(&self) -> Option<&'static CardClock> {
        static CLOCK: OnceLock<Option<CardClock>> = OnceLock::new();
        static WATCH: std::sync::Once = std::sync::Once::new();
        let clock = CLOCK
            .get_or_init(|| {
                // SAFETY: a plain fence on our device.
                let fence = unsafe { self.device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) }.ok()?;
                Some(CardClock {
                    fence,
                    state: Mutex::new((0, None)),
                    sent: std::sync::Condvar::new(),
                })
            })
            .as_ref()?;
        WATCH.call_once(|| {
            if let Err(e) = std::thread::Builder::new().name("victory-card-clock".into()).spawn(move || card_clock_watch(clock)) {
                tracing::warn!(error = %e, "no thread for the card's clock: the frame line's idle times stay 0");
            }
        });
        Some(clock)
    }

    /// Lists of ours just went to the queue: the clock's signal goes
    /// behind them, and an idle stretch of the card, if one was under way,
    /// ends here ([`CARD_CLOCK_US`]).
    fn card_sent(&self) {
        let Some(clock) = self.card_clock() else {
            return;
        };
        let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
        state.0 += 1;
        // SAFETY: our queue and the clock's fence.
        let _ = unsafe { self.queue.Signal(&clock.fence, state.0) };
        if let Some((since, worked_then)) = state.1.take() {
            CARD_CLOCK_US[0].fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
            CARD_CLOCK_US[1].fetch_add(worked().saturating_sub(worked_then), Ordering::Relaxed);
        }
        drop(state);
        clock.sent.notify_one();
    }

    /// Whether the host has what copies in the card's memory need (three
    /// lists and the compare); made at the first ask. A copy goes to the
    /// card's memory only if it has.
    pub(crate) fn card_ready(&self) -> bool {
        static READY: OnceLock<bool> = OnceLock::new();
        *READY.get_or_init(|| match self.make_card_work() {
            Ok(work) => {
                *CARD_WORK.lock().unwrap_or_else(|e| e.into_inner()) = Some(work);
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "no host copies in the card's memory: the compare could not be made");
                false
            }
        })
    }

    fn make_card_pipeline(&self, batch: bool) -> windows::core::Result<CardPipeline> {
        use windows::Win32::Graphics::Direct3D::D3D_SHADER_MACRO;
        use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
        use windows::Win32::Graphics::Direct3D::ID3DBlob;
        // Built narrow and wide ([`compare_wide`]).
        let compile = |wide: bool| -> windows::core::Result<ID3DBlob> {
            let bit = |on| if on { windows::core::s!("1") } else { windows::core::s!("0") };
            let defines = [
                D3D_SHADER_MACRO { Name: windows::core::s!("WIDE"), Definition: bit(wide) },
                D3D_SHADER_MACRO { Name: windows::core::s!("BATCH"), Definition: bit(batch) },
                D3D_SHADER_MACRO::default(),
            ];
            let mut code: Option<ID3DBlob> = None;
            // SAFETY: the source, names and defines live through the call;
            // the out pointer is ours.
            unsafe {
                D3DCompile(
                    CARD_COMPARE.as_ptr().cast(),
                    CARD_COMPARE.len(),
                    windows::core::s!("card compare"),
                    Some(defines.as_ptr()),
                    None,
                    windows::core::s!("main"),
                    windows::core::s!("cs_5_1"),
                    0,
                    0,
                    &mut code,
                    None,
                )?;
            }
            code.ok_or_else(windows::core::Error::empty)
        };
        let code = compile(false)?;
        let wide_code = compile(true)?;
        // SAFETY: the blobs' own bytes; the root signature is inside the
        // shader (the same in both builds).
        unsafe {
            let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
            let wide_bytes = std::slice::from_raw_parts(wide_code.GetBufferPointer().cast::<u8>(), wide_code.GetBufferSize());
            let root: ID3D12RootSignature = crate::pipeline::create_root_signature(&self.device, bytes, "card compare")?;
            let pso: ID3D12PipelineState = self.device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: bytes.as_ptr().cast(),
                    BytecodeLength: bytes.len(),
                },
                ..Default::default()
            })?;
            let pso_wide: ID3D12PipelineState = self.device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: wide_bytes.as_ptr().cast(),
                    BytecodeLength: wide_bytes.len(),
                },
                ..Default::default()
            })?;
            name(&pso_wide, || if batch { "card compare, batched wide" } else { "card compare, wide" }.into());
            #[cfg(feature = "diagnostics")]
            name(&pso, || if batch { "card compare, batched" } else { crate::replay::play::COMPARE }.into());
            Ok(CardPipeline { root, pso, pso_wide })
        }
    }

    fn make_card_work(&self) -> windows::core::Result<CardWork> {
        let pipeline = self.make_card_pipeline(false)?;
        let list = || self.make_prelude().ok_or_else(windows::core::Error::empty);
        // One dword per piece, with room for 16 GB of declared ranges.
        const RESULTS: u64 = 1 << 20;
        let (differs, data) = self.shared_buffer(RESULTS).ok_or_else(windows::core::Error::empty)?;
        name(&differs, || "card compare results".into());
        Ok(CardWork {
            sync: vec![list()?],
            check: vec![list()?],
            fetch: list()?,
            pipeline,
            batched: OnceLock::new(),
            differs: (differs, data as usize, RESULTS),
            fetched: None,
            taken: 0,
            out: 0,
            capture: None,
            capture_failed: false,
        })
    }

    /// Before a submission's lists run, for copies in the card's memory
    /// ([`crate::shadow::cards`]): what changed on their CPU side since
    /// the last submission goes to their card side (a list of ours, run
    /// now; the submission's lists follow it on the queue), and the ranges
    /// this submission's shaders may write get a compare to run after its
    /// lists. `None` if there is nothing to do.
    ///
    /// `flown`: the submission is sent ahead with [`relay`]. Its compare
    /// then stores the hashes it makes (see [`flagged_pieces`] and
    /// `relay`).
    /// `picked`: ranges that may be written too, and ranges to look at
    /// (`crate::picked`).
    fn card_before(&self, declared: &[Declared], picked: &crate::picked::Ranges, flown: bool) -> Option<CardPlan> {
        // `prep_split`: the gathering and the recording, each.
        let gathering = crate::prepsplit::sub(crate::prepsplit::sub::CARD_GATHER);
        let (take, order) = self.card_gather(declared, picked)?;
        drop(gathering);
        let _recording = crate::prepsplit::sub(crate::prepsplit::sub::CARD_RECORD);
        self.card_record(take, order, flown)
    }

    /// [`Host::card_before`]'s first part: the copies' ranges declared and
    /// looked at, and what changed on their CPU sides, numbered (with the
    /// relay the order of the queue is held from here, and comes back with
    /// it, until what is taken is on the queue). `None` if there is nothing
    /// to do.
    fn card_gather(
        &self,
        declared: &[Declared],
        picked: &crate::picked::Ranges,
    ) -> Option<(CardTake, Option<std::sync::MutexGuard<'static, u64>>)> {
        use std::sync::Arc;
        if !crate::shadow::cards() {
            return None;
        }
        // The ranges this submission's shaders may write, per copy.
        let declared: Vec<Declared> = declared.iter().filter(|(shadow, _)| shadow.carded()).cloned().collect();
        let declared = if crate::picked::lands() { crate::picked::with(declared, &picked.written) } else { declared };
        // (Of a copy with a declared range here, that says it.)
        let looked: Vec<crate::picked::Range> =
            picked.looked.iter().filter(|l| !declared.iter().any(|(s, _)| Arc::ptr_eq(s, &l.0))).cloned().collect();
        // With the relay: the order of the queue is held from here until
        // what is taken is on the queue, and the taking is numbered.
        let mut order = relay().then(|| QUEUE_ORDER.lock().unwrap_or_else(|e| e.into_inner()));
        let sent_as = match order.as_mut() {
            Some(order) => {
                **order += 1;
                **order
            }
            None => 0,
        };
        let gathering = crate::timeline::span("copies in the card's memory: what changed");
        let dirty = crate::shadow::card_dirty(sent_as);
        gathering.end();
        if declared.is_empty() && dirty.is_empty() && looked.is_empty() {
            return None;
        }
        Some((CardTake { declared, looked, sent_as, dirty, whole: None, own: None }, order))
    }

    /// With [`split_send`]: [`Host::card_gather`], and then on this thread,
    /// before the submission is published, the copies declared for the first
    /// time get their hashes' buffers and the bytes going up are taken as
    /// they are now ([`send::take`]): the next submission's refreshes of the
    /// CPU sides do not reach them. The order of the queue is let go here;
    /// the numbers are given in publishing order, which is the sender's.
    fn card_take(&self, declared: &[Declared], picked: &crate::picked::Ranges) -> Option<CardTake> {
        // `prep_split`: gathered and taken, together.
        let _taking = crate::prepsplit::sub(crate::prepsplit::sub::CARD_TAKE);
        let (mut take, order) = self.card_gather(declared, picked)?;
        // (Not under CARD_WORK's lock, which the thread that sends holds while
        // it records: the work is made once, before any copy is the card's.)
        if !self.card_ready() {
            return None;
        }
        take.whole = Some(self.card_whole(&take.declared, &take.looked, &mut take.dirty));
        let taking = crate::timeline::span("copies in the card's memory: taken");
        take.own = Some(if send::own() { send::take(self, &take.dirty) } else { None });
        taking.end();
        drop(order);
        Some(take)
    }

    /// A copy whose shader writes are declared (or looked at) for the first
    /// time gets its bytes from before, whole: those copies, each also in
    /// `dirty`.
    fn card_whole(
        &self,
        declared: &[Declared],
        looked: &[crate::picked::Range],
        dirty: &mut Vec<(std::sync::Arc<crate::shadow::Shadow>, crate::shadow::DirtyRanges)>,
    ) -> Vec<std::sync::Arc<crate::shadow::Shadow>> {
        use std::sync::Arc;
        let mut whole: Vec<Arc<crate::shadow::Shadow>> = Vec::new();
        for shadow in declared.iter().map(|d| &d.0).chain(looked.iter().map(|l| &l.0)) {
            if shadow.card_make_before(|bytes| {
                // (Stale or not: every hash is made below, in this prelude;
                // a slice of a shared hash buffer is too.)
                let (before, _) = self.title_card_buffer(bytes)?;
                name(&before, || "title buffers on the card, hashes of their pieces".into());
                Some(before)
            }) {
                whole.push(shadow.clone());
                if !dirty.iter().any(|(s, _)| Arc::ptr_eq(s, shadow)) {
                    dirty.push((shadow.clone(), Default::default()));
                }
            }
        }
        whole
    }

    /// [`Host::card_before`]'s second part: the list that sends what was
    /// taken goes to the queue (`order`, if held, is let go once it is
    /// there), and the compare of the declared ranges is recorded. With
    /// [`split_send`] the thread that sends does it, `take` made by
    /// [`Host::card_take`] (its bytes taken already, `order` `None`).
    fn card_record(
        &self,
        take: CardTake,
        order: Option<std::sync::MutexGuard<'static, u64>>,
        flown: bool,
    ) -> Option<CardPlan> {
        use std::sync::Arc;
        let CardTake { declared, looked, sent_as, mut dirty, whole: taken_whole, own: taken_own } = take;
        let mut work = CARD_WORK.lock().unwrap_or_else(|e| e.into_inner());
        let work = work.as_mut()?;
        let batched = crate::perf::CARD_PASS_BATCH.on()
            && work.batched.get_or_init(|| match self.make_card_pipeline(true) {
                Ok(pipeline) => Some(pipeline),
                Err(error) => {
                    tracing::warn!(%error, "could not make the batched card passes; using single-range passes");
                    None
                }
            }).is_some();
        let pipeline = if batched { work.batched.get().and_then(Option::as_ref).unwrap() } else { &work.pipeline };
        // A copy whose shader writes are declared for the first time gets
        // its bytes from before, whole.
        let whole = match taken_whole {
            Some(whole) => whole,
            None => self.card_whole(&declared, &looked, &mut dirty),
        };
        let mut used: Vec<(bool, Prelude)> = Vec::new();
        let mut looks = None;
        // Each byte once, as the copy-back joins the declared ranges. The
        // results go behind those of plans still in the air.
        let mut ranges: Vec<CardRange> = Vec::new();
        let mut at = work.taken;
        // `VICTORY_FLIGHT_CAPTURE`: only for flights whose pieces the copy
        // queue fetches.
        let capturing = flown && flight::on() && !work.capture_failed;
        let capture_now = coarse_ms();
        // `VICTORY_LAZY_HOLDBACK`: of the copies the send up below brings up
        // to date, a piece still pending since its last compare is forced
        // into this submission's compare — here, before the plan below takes
        // the forced pieces — and left out of that send's hash passes, which
        // would write the CPU's bytes over what shaders wrote as the hashes
        // see them.
        let send_own = taken_own.is_some() || send::own();
        let mut held_back: Vec<(usize, Vec<crate::shadow::CardSpan>)> = Vec::new();
        if lazy::holdback() {
            for (shadow, sent) in &dirty {
                if whole.iter().any(|s| Arc::ptr_eq(s, shadow))
                    || !lazy::on(shadow)
                    || !shadow.card_sides().is_some_and(|(_, before, _)| before.is_some())
                {
                    continue;
                }
                let joins = rehash_runs() || send_own;
                let runs = send_hash_runs(shadow, sent.as_slice(), false, joins);
                let runs = if joins { crate::shadow::joined_piece_runs(runs) } else { runs };
                held_back.push((Arc::as_ptr(shadow) as usize, lazy::after_send(shadow, runs, false)));
            }
        }
        for (shadow, decl_ranges) in &declared {
            let mut sorted = decl_ranges.clone();
            sorted.sort_unstable();
            let mut spans: Vec<(usize, usize)> = Vec::new();
            for (from, to) in sorted {
                match spans.last_mut() {
                    Some(last) if from <= last.1 => last.1 = last.1.max(to),
                    _ => spans.push((from, to)),
                }
            }
            let twin = shadow.card_sides().is_some_and(|(_, before, _)| before.is_some());
            // In `flight`'s class: every declared piece is compared (no lazy
            // pick), so that none is fetched unhashed.
            let capture_copy = capturing && twin && shadow.capture_wanted(capture_now);
            let lazy_copy = twin && lazy::on(shadow) && !capture_copy;
            let start = shadow.span().0 as usize;
            for (from, to) in spans {
                let Some(span) = shadow.card_span(from, to) else {
                    continue;
                };
                if lazy_copy {
                    // Only what `lazy` picks; the rest is left pending.
                    for (i0, i1) in lazy::select(shadow, &span) {
                        let (lo, hi) = (shadow.card_piece(&span, i0).0, shadow.card_piece(&span, i1 - 1).1);
                        if lo >= hi {
                            continue;
                        }
                        let span = shadow.card_run(lo, hi);
                        let compared = u64::from(at + span.pieces) * 4 <= work.differs.2;
                        ranges.push(CardRange {
                            shadow: shadow.clone(),
                            declared: (start + lo, start + hi),
                            span,
                            at,
                            compared,
                            picked: false,
                            lazy: true,
                            capture: false,
                        });
                        if compared {
                            at += span.pieces;
                        }
                    }
                    continue;
                }
                let compared = twin && u64::from(at + span.pieces) * 4 <= work.differs.2;
                ranges.push(CardRange {
                    shadow: shadow.clone(),
                    declared: (from, to),
                    span,
                    at,
                    compared,
                    picked: false,
                    lazy: false,
                    capture: capture_copy && compared,
                });
                if compared {
                    at += span.pieces;
                }
            }
        }
        // `lazy`: the pieces forced by a send and the sweep's next ones, of
        // the copies declared or sent up here.
        if lazy::min().is_some() {
            let mut copies: Vec<&Arc<crate::shadow::Shadow>> = Vec::new();
            for shadow in declared.iter().map(|d| &d.0).chain(dirty.iter().map(|d| &d.0)) {
                if lazy::on(shadow)
                    && shadow.card_sides().is_some_and(|(_, before, _)| before.is_some())
                    && !copies.iter().any(|s| Arc::ptr_eq(s, shadow))
                {
                    copies.push(shadow);
                }
            }
            for shadow in copies {
                let start = shadow.span().0 as usize;
                for span in lazy::sweep(shadow) {
                    let compared = u64::from(at + span.pieces) * 4 <= work.differs.2;
                    ranges.push(CardRange {
                        shadow: shadow.clone(),
                        declared: (start + span.from as usize, start + span.to as usize),
                        span,
                        at,
                        compared,
                        picked: false,
                        lazy: true,
                        capture: false,
                    });
                    if compared {
                        at += span.pieces;
                    }
                }
            }
        }
        for (shadow, from, len) in &looked {
            let twin = shadow.card_sides().is_some_and(|(_, before, _)| before.is_some());
            if let Some(span) = shadow.card_span(*from, from + len)
                && twin
                && u64::from(at + span.pieces) * 4 <= work.differs.2
            {
                ranges.push(CardRange {
                    shadow: shadow.clone(),
                    declared: (*from, from + len),
                    span,
                    at,
                    compared: true,
                    picked: true,
                    lazy: false,
                    capture: false,
                });
                at += span.pieces;
            }
        }
        work.taken = at;
        // The plan's room for what its compare captures: as many slots as
        // it compares pieces of the class, or what is left.
        let want: u32 = ranges.iter().filter(|r| r.capture).map(|r| r.span.pieces).sum();
        let capture = if want == 0 {
            None
        } else {
            if work.capture.is_none() {
                work.capture = self.make_capture_gear(work.differs.2);
                work.capture_failed = work.capture.is_none();
            }
            let taken = work.capture.as_mut().and_then(|gear| gear.alloc.reserve(want));
            match taken {
                Some(_) => flight::STATS[flight::PLANS].fetch_add(1, Ordering::Relaxed),
                None => flight::STATS[flight::NO_ROOM].fetch_add(1, Ordering::Relaxed),
            };
            taken
        };
        let gear = capture.and(work.capture.as_ref());
        let sync_prelude = if !dirty.is_empty() {
            let Some(sync) = work.sync.pop().or_else(|| self.make_prelude()) else {
                fail(format_args!("no host list to bring host copies in the card's memory up to date"));
            };
            Some(sync)
        } else {
            None
        };
        let check_prelude = if ranges.iter().any(|r| r.compared) {
            let Some(check) = work.check.pop().or_else(|| self.make_prelude()) else {
                fail(format_args!("no host list for the compare of host copies in the card's memory"));
            };
            Some(check)
        } else {
            None
        };

        let record_sync = |sync: &Prelude, own: Option<&send::Own>, with_upcheck: bool| -> windows::core::Result<(ID3D12CommandList, Option<upcheck::Looks>)> {
            let (allocator, list) = sync;
            // SAFETY: the list's last run finished; live buffers, and the ranges lie in them.
            unsafe {
                allocator.Reset()?;
                list.Reset(allocator, None)?;
                let looks = with_upcheck.then(|| upcheck::record(self, list, &dirty)).flatten();
                // Every copy first, then one barrier call, then every
                // pass: a wait between each copy and its pass had the
                // card do them one after the other.
                let mut sent = Vec::new();
                let mut transitioned = Vec::new();
                if let Some(own) = own {
                    own.record(self, list, &dirty, |shadow| looks.as_ref().is_some_and(|l| l.hold(shadow)));
                }
                for (shadow, ranges) in &dirty {
                    let Some((staging, before, _)) = shadow.card_sides() else {
                        continue;
                    };
                    if own.is_none() {
                        for &(a, b) in ranges.iter() {
                            list.CopyBufferRegion(&shadow.buffer, a as u64, staging, a as u64, (b - a) as u64);
                            #[cfg(feature="diagnostics")]crate::instance_writer::gpu(&shadow.buffer,a as u64,staging,a as u64,(b-a) as u64,list.as_raw()as usize,"upcheck_card_mirror_copy");
                        }
                    }
                    let bytes: u64 = ranges.iter().map(|&(a, b)| (b - a) as u64).sum();
                    crate::shadow::CARD_STATS[0].fetch_add(bytes, Ordering::Relaxed);
                    crate::shadow::CARD_STATS[1].fetch_add(ranges.len() as u64, Ordering::Relaxed);
                    #[cfg(feature = "diagnostics")]
                    traffic::moved(traffic::UP, shadow.span(), ranges.iter().copied());
                    if own.is_none() && before.is_some() && !ranges.is_empty() {
                        let raw = shadow.buffer.as_raw();
                        if !transitioned.contains(&raw) {
                            transitioned.push(raw);
                            sent.push(transition(
                                &shadow.buffer,
                                D3D12_RESOURCE_STATE_COPY_DEST,
                                D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                            ));
                        }
                    }
                }
                if !sent.is_empty() {
                    list.ResourceBarrier(&sent);
                }
                pipeline.bind(list, &work.differs.0);
                for (shadow, ranges) in &dirty {
                    let (Some((_, Some(before), _)), size) = (shadow.card_sides(), shadow.card_hash_size()) else {
                        continue;
                    };
                    list.SetComputeRootShaderResourceView(1, shadow.buffer.GetGPUVirtualAddress());
                    list.SetComputeRootUnorderedAccessView(2, shadow.card_before_gpu().unwrap_or_else(|| before.GetGPUVirtualAddress()));
                    // (`VICTORY_LAZY_HOLDBACK`: a copy in `held_back` had its
                    // runs made before the plan was built, so its forced
                    // pieces are this submission's compare's.)
                    let runs = match held_back.iter().find(|(s, _)| *s == Arc::as_ptr(shadow) as usize) {
                        Some((_, runs)) => runs.clone(),
                        None => {
                            let joins = rehash_runs() || own.is_some();
                            let whole_copy = whole.iter().any(|s| Arc::ptr_eq(s, shadow));
                            let runs = send_hash_runs(shadow, ranges.as_slice(), whole_copy, joins);
                            if joins { crate::shadow::joined_piece_runs(runs) } else { runs }
                        }
                    };
                    CARD_PASSES[0].fetch_add(runs.len() as u64, Ordering::Relaxed);
                    CARD_PASSES[1].fetch_add(runs.iter().map(|r| u64::from(r.pieces)).sum::<u64>(), Ordering::Relaxed);
                    for run in runs {
                        card_pass(list, &run, size as u32, 0, 0);
                    }
                }
                list.Close()?;
                Ok((list.cast()?, looks))
            }
        };

        let record_check = |check: &Prelude| -> windows::core::Result<ID3D12CommandList> {
            let (allocator, list) = check;
            // SAFETY: the list's last run finished (its submission was
            // waited for, and it came back after that); live buffers; the
            // compare's own root signature.
            unsafe {
                allocator.Reset()?;
                list.Reset(allocator, None)?;
                // `flight`: the plan's counter cleared, ordered ahead of its
                // passes by the barrier.
                let capture = capture.as_ref().zip(gear);
                if let Some((taken, gear)) = capture {
                    flight::capture_bind(list, gear, &work.differs.0);
                    flight::capture_clear(list, taken);
                }
                // What the submission's shaders wrote, first.
                list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                    Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                    Anonymous: D3D12_RESOURCE_BARRIER_0 {
                        UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                            pResource: std::mem::ManuallyDrop::new(None),
                        }),
                    },
                }]);
                pipeline.bind(list, &work.differs.0);
                let mut capture_bound = false;
                for group in ranges.chunk_by(|a, b| {
                    batched
                        && std::sync::Arc::ptr_eq(&a.shadow, &b.shadow)
                        && a.picked == b.picked
                        && a.lazy == b.lazy
                        && a.capture == b.capture
                }) {
                    let mut compared = group.iter().filter(|r| r.compared).peekable();
                    let Some(first) = compared.peek() else {
                        continue;
                    };
                    let shadow = &first.shadow;
                    let Some((_, Some(before), _)) = shadow.card_sides() else {
                        continue;
                    };
                    // A copy in `flight`'s class, with room: compared and
                    // captured, a pass per range (not batched).
                    if let Some((taken, gear)) = capture.filter(|_| first.capture) {
                        if !capture_bound {
                            flight::capture_bind(list, gear, &work.differs.0);
                            capture_bound = true;
                        }
                        list.SetComputeRootShaderResourceView(1, shadow.buffer.GetGPUVirtualAddress());
                        list.SetComputeRootUnorderedAccessView(2, before.GetGPUVirtualAddress());
                        let size = shadow.card_hash_size() as u32;
                        for r in compared {
                            flight::capture_pass(list, &r.span, size, r.at, 2, taken);
                            CARD_PASSES[2].fetch_add(u64::from(r.span.pieces.div_ceil(D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION)), Ordering::Relaxed);
                        }
                        continue;
                    }
                    if capture_bound {
                        pipeline.bind(list, &work.differs.0);
                        capture_bound = false;
                    }
                    list.SetComputeRootShaderResourceView(1, shadow.buffer.GetGPUVirtualAddress());
                    list.SetComputeRootUnorderedAccessView(2, shadow.card_before_gpu().unwrap_or_else(|| before.GetGPUVirtualAddress()));
                    // Looked-at ranges keep their hashes for the next declared write.
                    let mode = if first.lazy || flown && !first.picked { 2 } else { 1 };
                    let passes = record_card_passes(
                        list, compared.map(|r| (&r.span, r.at)), shadow.card_hash_size() as u32, mode, batched,
                    );
                    CARD_PASSES[2].fetch_add(passes, Ordering::Relaxed);
                }
                list.Close()?;
                list.cast()
            }
        };
        let (own, check_cmd) = if taken_own.is_some() || upcheck::on() || !crate::perf::send_overlap() {
            // Diagnostics path: keep `upcheck::record` before `own.record` on the submitting thread.
            // (With [`split_send`] the bytes were taken before publishing.)
            let own = match taken_own {
                Some(own) => own,
                None => {
                    let taking = crate::timeline::span("copies in the card's memory: taken");
                    let own = if send::own() { send::take(self, &dirty) } else { None };
                    taking.end();
                    own
                }
            };
            if let Some(sync) = sync_prelude {
                let _recording = crate::timeline::span("copies in the card's memory: the list");
                match record_sync(&sync, own.as_ref(), upcheck::on()) {
                    // SAFETY: closed list; live queue.
                    Ok((cmd, recorded_looks)) => {
                        looks = recorded_looks;
                        unsafe { self.queue.ExecuteCommandLists(&[Some(cmd)]) };
                    }
                    Err(e) => fail(format_args!("host copies in the card's memory could not be brought up to date ({e})")),
                }
                used.push((false, sync));
            }
            drop(order);
            let check_cmd = check_prelude.map(|check| {
                let cmd = match record_check(&check) {
                    Ok(list) => list,
                    Err(e) => fail(format_args!("the compare of host copies in the card's memory could not be recorded ({e})")),
                };
                used.push((true, check));
                cmd
            });
            (own, check_cmd)
        } else {
            // Prepare upload buffer layout, then overlap upload copies/scatters
            // with D3D12 recording of both `sync` and `check` command lists.
            let taking = crate::timeline::span("copies in the card's memory: taken");
            let prepared = if send::own() { send::prepare(self, &dirty, true) } else { None };
            let send_jobs = prepared.as_ref().map_or(0, send::Prepared::job_count);
            let sync_idx = sync_prelude.is_some().then_some(0usize);
            let check_idx = check_prelude.is_some().then_some(usize::from(sync_prelude.is_some()));
            let send_base = usize::from(sync_prelude.is_some()) + usize::from(check_prelude.is_some());
            let total_jobs = send_base + send_jobs;
            let sync_res: Mutex<Option<windows::core::Result<ID3D12CommandList>>> = Mutex::new(None);
            let check_res: Mutex<Option<windows::core::Result<ID3D12CommandList>>> = Mutex::new(None);
            let send_end_us = std::sync::atomic::AtomicU64::new(0);
            struct CardJobs<'a, FS, FC> {
                sync: &'a Option<Prelude>,
                check: &'a Option<Prelude>,
                prepared: &'a Option<send::Prepared<'a>>,
                record_sync: FS,
                record_check: FC,
                sync_res: &'a Mutex<Option<windows::core::Result<ID3D12CommandList>>>,
                check_res: &'a Mutex<Option<windows::core::Result<ID3D12CommandList>>>,
                send_end_us: &'a std::sync::atomic::AtomicU64,
                sync_idx: Option<usize>,
                check_idx: Option<usize>,
                send_base: usize,
            }
            // SAFETY: `sync` and `check` are distinct free-threaded D3D12 lists
            // executed by unique job indices; `prepared` fills disjoint upload
            // memory ranges while `record_sync` only reads `memory.buffer` COM handle.
            unsafe impl<FS, FC> Sync for CardJobs<'_, FS, FC> {}
            impl<FS, FC> CardJobs<'_, FS, FC>
            where
                FS: Fn(&Prelude, Option<&send::Own>, bool) -> windows::core::Result<(ID3D12CommandList, Option<upcheck::Looks>)>,
                FC: Fn(&Prelude) -> windows::core::Result<ID3D12CommandList>,
            {
                fn run(&self, i: usize) {
                    if Some(i) == self.sync_idx {
                        if let Some(sync) = self.sync {
                            let res = (self.record_sync)(sync, self.prepared.as_ref().map(send::Prepared::own), false)
                                .map(|(cmd, _)| cmd);
                            *self.sync_res.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
                        }
                    } else if Some(i) == self.check_idx {
                        if let Some(check) = self.check {
                            let res = (self.record_check)(check);
                            *self.check_res.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
                        }
                    } else if let Some(prepared) = self.prepared {
                        prepared.run_job(i - self.send_base);
                        self.send_end_us.fetch_max(prepared.elapsed_us(), Ordering::Relaxed);
                    }
                }
            }
            let jobs = CardJobs {
                sync: &sync_prelude,
                check: &check_prelude,
                prepared: &prepared,
                record_sync,
                record_check,
                sync_res: &sync_res,
                check_res: &check_res,
                send_end_us: &send_end_us,
                sync_idx,
                check_idx,
                send_base,
            };
            if total_jobs > 1 {
                crate::land::each_under(total_jobs, &|i| jobs.run(i));
            } else if total_jobs == 1 {
                jobs.run(0);
            }
            taking.end();
            let recorded_us = send_end_us.into_inner();
            let own = prepared.map(|p| {
                let elapsed = if send_jobs > 0 { recorded_us } else { p.elapsed_us() };
                p.finish(elapsed)
            });
            if let Some(sync) = sync_prelude {
                match sync_res.into_inner().unwrap_or_else(|e| e.into_inner()) {
                    // SAFETY: closed list and all upload bytes flushed before `each_under` returned.
                    Some(Ok(cmd)) => unsafe { self.queue.ExecuteCommandLists(&[Some(cmd)]) },
                    Some(Err(e)) => fail(format_args!("host copies in the card's memory could not be brought up to date ({e})")),
                    None => fail(format_args!("host copies in the card's memory sync list did not run")),
                }
                used.push((false, sync));
            }
            drop(order);
            let check_cmd = check_prelude.map(|check| {
                let cmd = match check_res.into_inner().unwrap_or_else(|e| e.into_inner()) {
                    Some(Ok(list)) => list,
                    Some(Err(e)) => fail(format_args!("the compare of host copies in the card's memory could not be recorded ({e})")),
                    None => fail(format_args!("the compare of host copies in the card's memory did not run")),
                };
                used.push((true, check));
                cmd
            });
            (own, check_cmd)
        };
        #[cfg(feature="diagnostics")]
        let transfer=own.as_ref().and_then(|o|used.iter().find(|(check,_)|!*check).and_then(|(_,sync)|o.transfer_batch(sync.1.as_raw()as usize,&dirty)));
        let plan = CardPlan {
            #[cfg(feature="diagnostics")] transfer,
            ranges,
            check: check_cmd,
            _synced: dirty.into_iter().map(|(shadow, _)| shadow).collect(),
            lists: used,
            sent_as,
            looks,
            sends: own.map(send::Own::memory),
            capture,
        };
        work.out += 1;
        Some(plan)
    }

    /// With [`relay`]: whether the compare's result area is half taken by
    /// plans in the air. It starts from the beginning only when no plan is
    /// out, so the caller lets the flights land first.
    fn card_results_low(&self) -> bool {
        CARD_WORK
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|work| u64::from(work.taken) * 8 > work.differs.2)
    }

    /// The plan's submission has run and its results were read
    /// ([`Host::card_back`]): its lists are free for the next plan. Called
    /// when nothing of ours is on the card, so the compare's results start
    /// from the beginning again.
    fn card_done(&self, plan: CardPlan) {
        if let Some(looks) = plan.looks {
            looks.read();
        }
        if let Some(memory) = plan.sends {
            send::give_back(memory);
        }
        let mut work = CARD_WORK.lock().unwrap_or_else(|e| e.into_inner());
        let Some(work) = work.as_mut() else {
            return;
        };
        for (check, list) in plan.lists {
            if check { work.check.push(list) } else { work.sync.push(list) }
        }
        // `flight`: the landing has merged, its slots are free.
        if let (Some(taken), Some(gear)) = (plan.capture, work.capture.as_mut()) {
            gear.alloc.release(taken.id);
        }
        work.out = work.out.saturating_sub(1);
        // With the relay other plans may be on the card, their results
        // not read yet: the area starts again only when none is out.
        if !relay() || work.out == 0 {
            work.taken = 0;
        }
    }

    /// The relay's own list, fence, event for [`Host::relay_card_back`].
    fn make_relay_fetch(&self) -> Option<RelayFetch> {
        // SAFETY: plain object creation.
        let copying = relay_copy().then(|| unsafe {
            (|| -> windows::core::Result<(Prelude, ID3D12CommandQueue)> {
                let allocator: ID3D12CommandAllocator = self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)?;
                let list: ID3D12GraphicsCommandList =
                    self.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None)?;
                list.Close()?;
                let queue: ID3D12CommandQueue = self.device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_COPY,
                    Priority: D3D12_COMMAND_QUEUE_PRIORITY_HIGH.0,
                    ..Default::default()
                })?;
                Ok(((allocator, list), queue))
            })()
        });
        let (list, queue) = match copying {
            Some(Ok((list, queue))) => (list, Some(queue)),
            Some(Err(e)) => {
                tracing::warn!(error = %e, "no copy queue: what shaders wrote to the card's memory is fetched on the drawing queue");
                (self.make_prelude()?, None)
            }
            None => (self.make_prelude()?, None),
        };
        // (For [`split_send`]: set once, before the first submission could be
        // published; never back.)
        RELAY_FETCH_COPY.store(if queue.is_some() { 1 } else { 2 }, Ordering::Release);
        // SAFETY: plain objects of our own.
        unsafe {
            let fence: ID3D12Fence = self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
            let event = CreateEventW(None, false, false, None).ok()?;
            Some(RelayFetch {
                list,
                queue,
                fence,
                event,
                sent: 0,
                buffer: None,
                suspects: torn::Suspects::default(),
                had: crate::land::Had::default(),
            })
        }
    }

    /// [`relay`], on the thread that lands flights: for the plans of the
    /// flights being landed (the card has run them), the pieces their
    /// compares flagged are fetched, once each, with a list and a wait of
    /// this thread's own, and what shaders wrote in them goes into title
    /// memory (`Shadow::card_merge_relay`). As [`Host::card_back`], but:
    /// no submission lock; a piece flagged under one range of a plan is
    /// fetched under all ([`flagged_pieces`]); the fetch runs behind
    /// whatever was sent meanwhile, so it may bring a later flight's
    /// bytes, which that flight's landing then finds merged already; and
    /// nothing is sent back up. `plans` come with the value signalled behind
    /// their flight. `meanwhile` is called while the fetch is on its way, if
    /// there is one.
    fn relay_card_back(&self, plans: &[(&CardPlan, u64)], fetch: &mut Option<RelayFetch>, meanwhile: &mut dyn FnMut()) {
        use crate::land;
        let gathering = std::time::Instant::now();
        let (differs, gear) = {
            let work = CARD_WORK.lock().unwrap_or_else(|e| e.into_inner());
            let gear = work.as_ref().and_then(|w| w.capture.as_ref());
            (
                work.as_ref().map(|work| (work.differs.1, (work.differs.2 / 4) as usize)),
                gear.map(|g| (g.captured.1, (g.captured.2 / 4) as usize, g.arena.clone())),
            )
        };
        // `flight`: of each piece, the capture to fetch it from.
        let capturing = gear.is_some() && plans.iter().any(|p| p.0.capture.is_some());
        let mut sources = flight::Sources::default();
        let mut class: std::collections::HashSet<torn::Piece> = std::collections::HashSet::new();
        let mut shrinks: Vec<(u64, u32)> = Vec::new();
        let mut pieces: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize, u64)> = Vec::new();
        let mut total = 0u64;
        if let (Some(fetch), Some(first)) = (fetch.as_mut(), plans.iter().map(|p| p.1).min()) {
            fetch.had.landing(first);
        }
        // SAFETY: the mapping of the results. The compares of these plans
        // have run, and their dwords are given to no other plan before these
        // are done with (`card_done`).
        let differs = differs.map(|(differs, dwords)| unsafe { std::slice::from_raw_parts(differs as *const u32, dwords) });
        if let Some(differs) = differs {
            // Pieces caught while a later flight was at them (`torn`).
            let suspects = fetch.as_ref().map(|f| &f.suspects);
            let mut seen = std::collections::HashSet::new();
            for &(plan, behind) in plans {
                plan.picked_found(differs);
                plan.lazy_found(differs);
                let flags: Vec<(usize, u32, bool)> = plan
                    .ranges
                    .iter()
                    .filter(|r| !r.picked)
                    .flat_map(|r| {
                        (0..r.span.pieces).map(move |p| {
                            let flagged = !r.compared || differs.get((r.at + p) as usize).is_none_or(|&d| torn::flagged(d));
                            let wanted = suspects.map_or(flagged, |s| s.wanted((r.shadow.id(), r.span.first + p), flagged));
                            (std::sync::Arc::as_ptr(&r.shadow) as usize, r.span.first + p, wanted)
                        })
                    })
                    .collect();
                let fetched = flagged_pieces(&flags);
                if let Some((captured, dwords, _)) = gear.as_ref().filter(|_| capturing) {
                    // SAFETY: the mapping of the capture's results, as
                    // `differs` (the same dwords, given out with them).
                    let captured = unsafe { std::slice::from_raw_parts(*captured as *const u32, *dwords) };
                    let mut used = 0u32;
                    for r in plan.ranges.iter().filter(|r| !r.picked) {
                        for p in 0..r.span.pieces {
                            let piece = (r.shadow.id(), r.span.first + p);
                            let flagged = !r.compared || differs.get((r.at + p) as usize).is_none_or(|&d| torn::flagged(d));
                            let seen = match plan.capture.filter(|_| r.capture && r.compared) {
                                Some(taken) => match captured.get((r.at + p) as usize).copied().unwrap_or(0) {
                                    0 if flagged => {
                                        flight::STATS[flight::OVERFLOW].fetch_add(1, Ordering::Relaxed);
                                        flight::Seen::Changed
                                    }
                                    0 => flight::Seen::Same,
                                    slot => {
                                        used = used.max(slot.saturating_sub(taken.base));
                                        flight::Seen::Captured(slot - 1)
                                    }
                                },
                                None if flagged => flight::Seen::Changed,
                                None => flight::Seen::Same,
                            };
                            if r.capture {
                                class.insert(piece);
                            }
                            sources.see(piece, plan.sent_as, seen);
                        }
                    }
                    if let Some(taken) = plan.capture {
                        shrinks.push((taken.id, used));
                    }
                }
                for r in plan.ranges.iter().filter(|r| !r.picked) {
                    let copy = std::sync::Arc::as_ptr(&r.shadow) as usize;
                    if upcheck::on() {
                        upcheck::declared(r.shadow.id(), r.span.from as usize, r.span.to as usize);
                    }
                    for p in 0..r.span.pieces {
                        if fetched.binary_search(&(copy, r.span.first + p)).is_err() {
                            continue;
                        }
                        let (lo, hi) = r.shadow.card_piece(&r.span, p);
                        if land_never(&r.shadow, lo, hi) || attr_skipped(&r.shadow, lo, hi) {
                            continue;
                        }
                        if lo < hi && !seen.contains(&(copy, lo, hi)) {
                            let key = (r.shadow.id(), r.shadow.span().0 as usize + lo, hi - lo);
                            if fetch.as_ref().is_some_and(|f| f.had.holds(behind, key)) {
                                land::count(land::stat::HAD, 1);
                                land::count(land::stat::HAD_BYTES, (hi - lo) as u64);
                                if land::skip_on() {
                                    continue;
                                }
                            }
                            if upcheck::on() {
                                upcheck::fetched(r.shadow.id(), lo);
                            }
                            seen.insert((copy, lo, hi));
                            pieces.push((r.shadow.clone(), lo, hi, total));
                            total += (hi - lo) as u64;
                        }
                    }
                    crate::shadow::CARD_STATS[2].fetch_add(u64::from(r.span.pieces), Ordering::Relaxed);
                }
            }
        }
        if land::on() {
            // In the order they are landed, each byte of a copy once.
            let keys: Vec<land::Piece> =
                pieces.iter().map(|(shadow, lo, hi, _)| (shadow.id(), shadow.span().0 as usize + lo, hi - lo)).collect();
            total = 0;
            pieces = land::ordered(&keys)
                .into_iter()
                .map(|(i, title, len)| {
                    let shadow = &pieces[i].0;
                    let lo = title - shadow.span().0 as usize;
                    let at = total;
                    total += len as u64;
                    (shadow.clone(), lo, lo + len, at)
                })
                .collect();
        }
        land::spent(land::stat::GATHER, gathering);
        if fetch.is_none() {
            *fetch = self.make_relay_fetch();
        }
        // On the copy queue a later flight may be at a piece while it is
        // fetched: the pieces come down whole, to be hashed.
        let check = (torn::on() && fetch.as_ref().is_some_and(|f| f.queue.is_some()))
            .then(|| torn::Check::new(plans.iter().map(|p| p.0), differs.unwrap_or_default(), &mut pieces));
        if let Some(check) = &check {
            total = check.total;
        }
        #[cfg(feature = "diagnostics")]
        for (shadow, lo, hi, _) in &pieces {
            traffic::moved(traffic::FETCHED, shadow.span(), std::iter::once((*lo, *hi)));
        }
        // The sends these flights ran behind, all a fetch on the copy queue
        // is known to have run behind.
        let behind = plans.iter().map(|p| p.0.sent_as).max().unwrap_or(0);
        // `flight`: the compares have run; what they did not take of their
        // room is free. Of what is copied down, where each comes from; of
        // what is merged, the sends it ran behind.
        if !shrinks.is_empty()
            && let Some(gear) = CARD_WORK.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|w| w.capture.as_mut())
        {
            for (id, used) in shrinks {
                gear.alloc.shrink(id, used);
            }
        }
        let (copied_from, merged_after): (Vec<(Option<u64>, u64)>, Vec<u64>) = if capturing && !sources.is_empty() {
            let copies = check.as_ref().map_or(&pieces, |c| &c.copies);
            // Of each part copied down: its piece, the piece's hashed start, the part's.
            let parts: Vec<(u64, u32, usize, usize)> = copies
                .iter()
                .enumerate()
                .map(|(i, (shadow, lo, _, _))| {
                    let piece = check.as_ref().map_or_else(|| (shadow.id(), shadow.card_piece_of(*lo)), |c| c.piece(i));
                    (piece.0, piece.1, shadow.card_hashed(piece.1).0, *lo)
                })
                .collect();
            let from = flight::sourced(parts.iter().copied(), &sources, behind);
            for (i, (((_, lo, hi, _), (arena, _)), part)) in copies.iter().zip(&from).zip(&parts).enumerate() {
                if arena.is_some() {
                    flight::STATS[flight::PIECES].fetch_add(1, Ordering::Relaxed);
                    flight::STATS[flight::BYTES].fetch_add((hi - lo) as u64, Ordering::Relaxed);
                    if let Some(check) = &check {
                        check.exact(i);
                    }
                } else if class.contains(&(part.0, part.1)) {
                    flight::STATS[flight::LIVE].fetch_add(1, Ordering::Relaxed);
                }
            }
            let after = pieces
                .iter()
                .map(|(shadow, lo, _, _)| sources.of((shadow.id(), shadow.card_piece_of(*lo))).map_or(behind, |(_, sent_as)| sent_as))
                .collect();
            (from, after)
        } else {
            if capturing {
                flight::STATS[flight::LIVE].fetch_add(
                    pieces.iter().filter(|(shadow, lo, _, _)| class.contains(&(shadow.id(), shadow.card_piece_of(*lo)))).count() as u64,
                    Ordering::Relaxed,
                );
            }
            (Vec::new(), Vec::new())
        };
        let arena = gear.map(|g| g.2);
        if pieces.is_empty() {
            // Nothing to fetch: every send so far is older than the next
            // fetch, if that goes to the queue the sends went to.
            let after = match fetch.as_ref().is_some_and(|f| f.queue.is_some()) {
                true => behind,
                false => *QUEUE_ORDER.lock().unwrap_or_else(|e| e.into_inner()),
            };
            crate::shadow::relay_fetched(after);
            return;
        }
        let Some(f) = fetch.as_mut() else {
            fail(format_args!("no list, fence or event to fetch what shaders wrote to the card's memory (VICTORY_RELAY=1)"));
        };
        if f.buffer.as_ref().is_none_or(|b| b.2 < total) {
            // The old one, too small, is let go first: its memory may be
            // what the new one needs (the last fetch on it was waited for).
            f.buffer = None;
            f.buffer = self.fetch_buffer(total);
        }
        let Some((buffer, data, _)) = f.buffer.clone() else {
            if !crate::fetchmem::on() {
                fail(format_args!("no memory to fetch what shaders wrote to the card's memory ({total} bytes, VICTORY_RELAY=1)"));
            }
            // Not fatal: the pieces stay as they were in title memory until
            // a later fetch of them, and the sends so far are older than that
            // fetch, as when there is nothing to fetch.
            crate::fetchmem::skipped("relay", total, pieces.len());
            let after = match f.queue.is_some() {
                true => behind,
                false => *QUEUE_ORDER.lock().unwrap_or_else(|e| e.into_inner()),
            };
            crate::shadow::relay_fetched(after);
            return;
        };
        f.sent += 1;
        let ((allocator, list), fence, event, sent) = (f.list.clone(), f.fence.clone(), f.event, f.sent);
        let copy_queue = f.queue.clone();
        let waiting = std::time::Instant::now();
        // The flights the fetch runs behind: those in the line by now have
        // been given to the queue. On the copy queue, those landed here.
        let ahead = match copy_queue {
            Some(_) => 0,
            None => line().target,
        };
        // SAFETY: the list's last run was waited for by this thread; live
        // buffers (the copies are held by the plans); the fence and the
        // event are this thread's.
        let ran = unsafe {
            (|| -> windows::core::Result<u64> {
                allocator.Reset()?;
                list.Reset(&allocator, None)?;
                for (i, (shadow, lo, hi, at)) in check.as_ref().map_or(&pieces, |c| &c.copies).iter().enumerate() {
                    // `flight`: from the slot the piece was captured into at
                    // its flight's end, else from the live side.
                    if let (Some((Some(offset), _)), Some(arena)) = (copied_from.get(i), arena.as_ref()) {
                        list.CopyBufferRegion(&buffer, *at, arena, *offset, (*hi - *lo) as u64);
                        continue;
                    }
                    list.CopyBufferRegion(&buffer, *at, &shadow.buffer, *lo as u64, (*hi - *lo) as u64);
                }
                list.Close()?;
                let lists = [Some(list.cast::<ID3D12CommandList>()?)];
                let _fetching = crate::timeline::span("landing: fetching pieces");
                if let Some(queue) = &copy_queue {
                    queue.ExecuteCommandLists(&lists);
                    queue.Signal(&fence, sent)?;
                    meanwhile();
                    fence.SetEventOnCompletion(sent, event)?;
                    #[cfg(feature = "diagnostics")]
                    let _card = crate::timeline::card_wait(None);
                    WaitForSingleObject(event, INFINITE);
                    return Ok(behind);
                }
                // In the order of the queue: the sends of title bytes so
                // far are ahead of this fetch, every later one behind it.
                let order = QUEUE_ORDER.lock().unwrap_or_else(|e| e.into_inner());
                self.queue.ExecuteCommandLists(&lists);
                let after = *order;
                drop(order);
                self.card_sent();
                self.queue.Signal(&fence, sent)?;
                meanwhile();
                fence.SetEventOnCompletion(sent, event)?;
                #[cfg(feature = "diagnostics")]
                let _card = crate::timeline::card_wait(None);
                WaitForSingleObject(event, INFINITE);
                Ok(after)
            })()
        };
        let after = match ran {
            Ok(after) => after,
            Err(e) => fail(format_args!("what shaders wrote to the card's memory could not be fetched ({e}, VICTORY_RELAY=1)")),
        };
        let us = waiting.elapsed().as_micros() as u64;
        RELAY_STATS[3].fetch_add(us, Ordering::Relaxed);
        {
            use crate::shadow::CARD_STATS;
            CARD_STATS[3].fetch_add(pieces.len() as u64, Ordering::Relaxed);
            CARD_STATS[4].fetch_add(total, Ordering::Relaxed);
            CARD_STATS[5].fetch_add(1, Ordering::Relaxed);
            CARD_STATS[6].fetch_add(us, Ordering::Relaxed);
        }
        COPY_BACK_WAIT[0].fetch_add(us, Ordering::Relaxed);
        COPY_BACK_WAIT[1].fetch_add(total, Ordering::Relaxed);
        if crate::allocclass::verifying() {
            // SAFETY: the mapping of the fetched bytes, `total` of them; the
            // copy into it has run.
            attr_verify(pieces.iter().map(|(shadow, lo, hi, at)| {
                (&**shadow, *lo, *hi, unsafe { std::slice::from_raw_parts((data + *at as usize) as *const u8, hi - lo) })
            }));
        }
        let merging = std::time::Instant::now();
        let _merging = crate::timeline::span("landing: merging fetched pieces");
        let mut written = 0;
        if land::on() {
            let titles: Vec<(usize, usize)> =
                pieces.iter().map(|(shadow, lo, hi, _)| (shadow.span().0 as usize + lo, hi - lo)).collect();
            let jobs = land::jobs(&titles);
            let put = std::sync::atomic::AtomicU64::new(0);
            land::each(jobs.len(), &|j| {
                let working = std::time::Instant::now();
                if let Some(check) = &check {
                    for i in jobs[j].clone() {
                        // SAFETY: as below.
                        unsafe { check.look(i, data) };
                    }
                }
                let mut notes = land::Notes::default();
                if merged_after.is_empty() {
                    for run in pieces[jobs[j].clone()].chunk_by(|a, b| std::sync::Arc::ptr_eq(&a.0, &b.0)) {
                        let addressed: Vec<(usize, usize, usize)> =
                            run.iter().map(|(_, lo, hi, at)| (*lo, *hi, data + *at as usize)).collect();
                        // SAFETY: the mapping of the fetched bytes, `total` of
                        // them; the copy into it has run, and the next waits
                        // for this call.
                        put.fetch_add(unsafe { run[0].0.land_card(&addressed, after, &mut notes) }, Ordering::Relaxed);
                    }
                } else {
                    // `flight`: a run per copy and per sends merged behind.
                    let job: Vec<usize> = jobs[j].clone().collect();
                    for run in job.chunk_by(|&a, &b| std::sync::Arc::ptr_eq(&pieces[a].0, &pieces[b].0) && merged_after[a] == merged_after[b]) {
                        let addressed: Vec<(usize, usize, usize)> =
                            run.iter().map(|&i| (pieces[i].1, pieces[i].2, data + pieces[i].3 as usize)).collect();
                        // SAFETY: as above.
                        put.fetch_add(unsafe { pieces[run[0]].0.land_card(&addressed, merged_after[run[0]], &mut notes) }, Ordering::Relaxed);
                    }
                }
                notes.flush();
                land::spent(land::stat::CARD_ALL, working);
            });
            land::count(land::stat::JOBS, jobs.len() as u64);
            written = put.into_inner();
        } else {
            let mut title = Vec::new();
            for (i, (shadow, lo, hi, at)) in pieces.iter().enumerate() {
                if let Some(check) = &check {
                    // SAFETY: as below.
                    unsafe { check.look(i, data) };
                }
                // SAFETY: the mapping of the fetched bytes, `total` of them;
                // the copy into it has run.
                let gpu = unsafe { std::slice::from_raw_parts((data + *at as usize) as *const u8, hi - lo) };
                let after = merged_after.get(i).copied().unwrap_or(after);
                let merged = shadow.card_merge_relay(*lo, gpu, after, &mut title);
                shadow.walls_merged(gpu.len(), merged);
                written += merged as u64;
            }
        }
        land::spent(land::stat::CARD, merging);
        COPY_BACK[1].fetch_add(written, Ordering::Relaxed);
        if let Some(f) = fetch.as_mut() {
            if let Some(check) = &check {
                check.done(&mut f.suspects);
            }
            f.had.fetched(
                ahead,
                pieces.iter().map(|(shadow, lo, hi, _)| (shadow.id(), shadow.span().0 as usize + lo, hi - lo)),
            );
        }
        // Sends up to `after` are of no use to any later merge.
        crate::shadow::relay_fetched(after);
    }

    /// [`relay`], on the thread that lands flights: `items` are the first
    /// things of the line, flights the card has run and what follows them.
    /// What their shaders wrote goes into title memory (copies in the
    /// card's memory first, then the others, each byte once whichever
    /// flights declared it); then every flight's ranges are done with;
    /// then, in the line's order, each flight's read-backs, its
    /// bottom-of-pipe writes and the fence signals behind it. Title memory
    /// is complete before the title is told anything.
    fn relay_land(&self, items: Vec<Late>, fetch: &mut Option<RelayFetch>) {
        let landing = std::time::Instant::now();
        let mut stage = crate::timeline::span("landing: what is to be looked through");
        {
            let flights: Vec<&Flight> = items
                .iter()
                .filter_map(|l| match l {
                    Late::Run(flight) => Some(flight),
                    _ => None,
                })
                .collect();
            if !flights.is_empty() {
                // `stretch_route` L: per copy, the oldest flight of this
                // landing that declared it (switch off: not looked at).
                let _route = crate::stretchroute::Landing::begin(|| {
                    flights.iter().flat_map(|f| f.back.iter().map(move |(shadow, _)| (shadow.id(), f.number))).collect::<Vec<_>>()
                });
                // SAFETY: a plain query.
                if unsafe { self.device.GetDeviceRemovedReason() }.is_err() {
                    let runs: Vec<&HostList> = flights.iter().flat_map(|f| f.order.iter().map(|&i| f.lists[i].host())).collect();
                    fail(format_args!(
                        "host GPU device removed after {} submissions sent ahead (VICTORY_RELAY=1) of {} lists{}{}",
                        flights.len(),
                        runs.len(),
                        self.removal_data(&runs),
                        last_notes(&runs)
                    ));
                }
                let plans: Vec<(&CardPlan, u64)> = flights.iter().filter_map(|f| Some((f.card.as_ref()?, f.fence))).collect();
                // (Each byte once: the ranges are joined.)
                let mut back: Vec<Declared> = Vec::new();
                for flight in &flights {
                    for (shadow, ranges) in flight.back.iter().filter(|(shadow, _)| !shadow.carded()) {
                        match back.iter_mut().find(|(s, _)| std::sync::Arc::ptr_eq(s, shadow)) {
                            Some((_, all)) => all.extend_from_slice(ranges),
                            None => back.push((shadow.clone(), ranges.clone())),
                        }
                    }
                }
                let mut hand_back = relay_hand_back(&back);
                stage.next("landing: copies in the card's memory");
                self.relay_card_back(&plans, fetch, &mut || {
                    if crate::land::on() {
                        let _looking = crate::timeline::span("landing: looking through copies, beside the fetch");
                        hand_back.look(crate::land::stat::SCAN_BESIDE);
                    }
                });
                stage.next("landing: copies in the PC's memory");
                hand_back.merge();
                stage.next("landing: ranges done with");
                let finishing = std::time::Instant::now();
                // Only now, and flight by flight: a range another flight
                // in the air declared too stays closed to refreshes.
                for flight in &flights {
                    for (shadow, ranges) in &flight.back {
                        shadow.copy_back_done(ranges);
                    }
                }
                crate::land::spent(crate::land::stat::DONE, finishing);
                COPY_BACK[0].fetch_add(landing.elapsed().as_micros() as u64, Ordering::Relaxed);
                RELAY_STATS[0].fetch_add(1, Ordering::Relaxed);
                RELAY_STATS[1].fetch_add(flights.len() as u64, Ordering::Relaxed);
            }
        }
        // In the order given: what tells the title the card is done.
        stage.next("landing: read-backs, telling the title");
        let mut last = 0;
        let mut landed = Vec::new();
        let mut telling = std::time::Instant::now();
        for item in items {
            telling = match item {
                Late::Run(mut flight) => {
                    last = flight.number;
                    read_backs_flight(&flight.lists, &flight.order);
                    if let Some(card) = flight.card {
                        self.card_done(card);
                    }
                    if let Some(own) = flight.own {
                        own.landed();
                    }
                    let giving_back = burial::tables_began();
                    for detached in &mut flight.lists {
                        detached.release_tables();
                        detached.release_scratch();
                    }
                    burial::tables_spent(flight.lists.len(), giving_back);
                    landed.push((flight.lists, flight.order));
                    crate::land::spent(crate::land::stat::READ_BACKS, telling)
                }
                Late::Write(at, what, bytes) => {
                    what.write(at as *mut u8, bytes);
                    crate::land::spent(crate::land::stat::TOLD, telling)
                }
                Late::Signal(fence, value) => {
                    crate::fence::set(fence as crate::object::This, value);
                    crate::land::spent(crate::land::stat::TOLD, telling)
                }
            };
        }
        if last > 0 {
            FINISHED.store(last, Ordering::Release);
            bury(last, burial::RELAY);
        }
        stage.next("landing: the rest");
        self.log_messages();
        crate::land::spent(crate::land::stat::REST, telling);
        RELAY_STATS[4].fetch_add(landing.elapsed().as_micros() as u64, Ordering::Relaxed);
        {
            let mut line = line();
            let Line {
                line: items,
                written,
                narrow,
                lists,
                settling,
                poke,
                landed: kept,
                in_hand,
                landing,
                by_copy,
                landed_items,
                taking,
                ..
            } = &mut *line;
            kept.extend(landed);
            *landed_items += std::mem::take(taking);
            crate::throttle::probe::landed(*landed_items);
            in_hand.clear();
            landing.clear();
            // What is still in the air, from the flights that are.
            written.clear();
            by_copy.clear();
            line_moved(crate::replan::Bump::Rebuild);
            landing_done();
            narrow.clear();
            *lists = 0;
            let mut ranges = Vec::new();
            let mut narrowed = Vec::new();
            for item in items.iter() {
                if let Late::Run(flight) = item {
                    *lists += flight.order.len().max(1);
                    ranges.extend(flight.back.iter().flat_map(|(_, r)| r.iter().copied()));
                    ranges.extend(flight.texture_back_ranges.iter().copied());
                    add_copy_writes(by_copy, &flight.back, &flight.texture_back_ranges);
                    if lazy::narrow() {
                        narrowed.extend(flight.texture_back_ranges.iter().copied());
                        for (shadow, r) in &flight.back {
                            if lazy::on(shadow) {
                                for &(from, to) in r {
                                    lazy::hot_within(shadow, from, to, &mut narrowed);
                                }
                            } else {
                                narrowed.extend(r.iter().copied());
                            }
                        }
                    }
                }
            }
            join_ranges(written, ranges);
            join_ranges(narrow, narrowed);
            *settling = false;
            // The landed lists are reset, and what queues hold looked at,
            // by the helper thread (they take locks a waiter may hold).
            *poke = true;
        }
        LINE_MOVED.notify_all();
        LINE_LANDED.notify_all();
    }

    /// After a submission ran, for copies in the card's memory: the pieces
    /// of the declared ranges that the compare found differing (all of a
    /// range it did not compare) are fetched, with one more wait for the
    /// card, and what shaders wrote in them goes into title memory.
    /// `submitted` is the last value signalled on the fence. `seen` holds
    /// the pieces fetched already since the card was last waited for
    /// (several submissions settled together name the same ones).
    fn card_back(
        &self,
        plan: &CardPlan,
        submitted: &mut u64,
        seen: &mut std::collections::HashSet<(usize, usize, usize)>,
    ) {
        if plan.ranges.is_empty() {
            return;
        }
        let mut work = CARD_WORK.lock().unwrap_or_else(|e| e.into_inner());
        let Some(work) = work.as_mut() else {
            return;
        };
        // SAFETY: the mapping of the results, which the compare (it has
        // run) wrote.
        let differs = unsafe { std::slice::from_raw_parts(work.differs.1 as *const u32, (work.differs.2 / 4) as usize) };
        // The pieces to fetch: the range, the offsets in its copy, and
        // where the bytes come down.
        let mut pieces: Vec<(usize, usize, usize, u64)> = Vec::new();
        let mut total = 0u64;
        plan.picked_found(differs);
        plan.lazy_found(differs);
        for (i, r) in plan.ranges.iter().enumerate().filter(|(_, r)| !r.picked) {
            for p in 0..r.span.pieces {
                if r.compared && !torn::flagged(differs[(r.at + p) as usize]) {
                    continue;
                }
                let (lo, hi) = r.shadow.card_piece(&r.span, p);
                if land_never(&r.shadow, lo, hi) || attr_skipped(&r.shadow, lo, hi) {
                    continue;
                }
                if lo < hi && seen.insert((std::sync::Arc::as_ptr(&r.shadow) as usize, lo, hi)) {
                    pieces.push((i, lo, hi, total));
                    total += (hi - lo) as u64;
                }
            }
            crate::shadow::CARD_STATS[2].fetch_add(u64::from(r.span.pieces), Ordering::Relaxed);
        }
        let mut written = vec![0usize; plan.ranges.len()];
        if !pieces.is_empty() {
            if work.fetched.as_ref().is_none_or(|f| f.2 < total) {
                work.fetched = None;
                work.fetched = self.fetch_buffer(total);
            }
            let Some((fetched, data, _)) = &work.fetched else {
                if !crate::fetchmem::on() {
                    fail(format_args!("no memory to fetch what shaders wrote to the card's memory ({total} bytes)"));
                }
                // Not fatal: nothing is merged, and the pieces stay as they
                // were in title memory until a later fetch of them.
                crate::fetchmem::skipped("card back", total, pieces.len());
                return;
            };
            let waiting = std::time::Instant::now();
            let (allocator, list) = &work.fetch;
            // SAFETY: the list's last run was waited for; live buffers; the
            // fence and event are ours, under the submission lock.
            let ran = unsafe {
                (|| -> windows::core::Result<()> {
                    allocator.Reset()?;
                    list.Reset(allocator, None)?;
                    for &(i, lo, hi, at) in &pieces {
                        list.CopyBufferRegion(fetched, at, &plan.ranges[i].shadow.buffer, lo as u64, (hi - lo) as u64);
                    }
                    list.Close()?;
                    self.queue.ExecuteCommandLists(&[Some(list.cast()?)]);
                    self.card_sent();
                    *submitted += 1;
                    self.queue.Signal(&self.fence, *submitted)?;
                    self.fence.SetEventOnCompletion(*submitted, self.event)?;
                    let was_working = working(false);
                    WaitForSingleObject(self.event, INFINITE);
                    stood(waiting);
                    working(was_working);
                    Ok(())
                })()
            };
            if let Err(e) = ran {
                fail(format_args!("what shaders wrote to the card's memory could not be fetched ({e})"));
            }
            {
                use crate::shadow::CARD_STATS;
                CARD_STATS[3].fetch_add(pieces.len() as u64, Ordering::Relaxed);
                CARD_STATS[4].fetch_add(total, Ordering::Relaxed);
                CARD_STATS[5].fetch_add(1, Ordering::Relaxed);
                CARD_STATS[6].fetch_add(waiting.elapsed().as_micros() as u64, Ordering::Relaxed);
            }
            COPY_BACK_WAIT[0].fetch_add(waiting.elapsed().as_micros() as u64, Ordering::Relaxed);
            COPY_BACK_WAIT[1].fetch_add(total, Ordering::Relaxed);
            if crate::allocclass::verifying() {
                // SAFETY: the mapping of the fetched bytes; the copy into it has run.
                attr_verify(pieces.iter().map(|&(i, lo, hi, at)| {
                    (&*plan.ranges[i].shadow, lo, hi, unsafe { std::slice::from_raw_parts((*data + at as usize) as *const u8, hi - lo) })
                }));
            }
            if wide_merge() && pieces.len() >= 8 {
                // The pieces are apart from one another (each its own bytes
                // of its copy and of title memory): several at a time.
                let fetched = *data;
                let counts: std::sync::Arc<Vec<std::sync::atomic::AtomicUsize>> =
                    std::sync::Arc::new((0..plan.ranges.len()).map(|_| std::sync::atomic::AtomicUsize::new(0)).collect());
                let each = pieces.len().div_ceil(8);
                let jobs: Vec<Box<dyn FnOnce() + Send>> = pieces
                    .chunks(each)
                    .map(|chunk| {
                        let chunk: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize, usize, u64)> =
                            chunk.iter().map(|&(i, lo, hi, at)| (plan.ranges[i].shadow.clone(), i, lo, hi, at)).collect();
                        let counts = counts.clone();
                        Box::new(move || {
                            let mut title = Vec::new();
                            for (shadow, i, lo, hi, at) in chunk {
                                // SAFETY: the mapping of the fetched bytes;
                                // the copy into it has run, and the caller
                                // waits for this job.
                                let gpu = unsafe { std::slice::from_raw_parts((fetched + at as usize) as *const u8, hi - lo) };
                                let merged = shadow.card_merge(lo, gpu, &mut title);
                                shadow.walls_merged(gpu.len(), merged);
                                counts[i].fetch_add(merged, Ordering::Relaxed);
                            }
                        }) as Box<dyn FnOnce() + Send>
                    })
                    .collect();
                crate::shadow::wide_run(jobs);
                for (written, count) in written.iter_mut().zip(counts.iter()) {
                    *written += count.load(Ordering::Relaxed);
                }
            } else {
                let mut title = Vec::new();
                for &(i, lo, hi, at) in &pieces {
                    // SAFETY: the mapping of the fetched bytes, `total` of
                    // them; the copy into it has run.
                    let gpu = unsafe { std::slice::from_raw_parts((*data + at as usize) as *const u8, hi - lo) };
                    let merged = plan.ranges[i].shadow.card_merge(lo, gpu, &mut title);
                    plan.ranges[i].shadow.walls_merged(gpu.len(), merged);
                    written[i] += merged;
                }
            }
        }
        for (r, written) in plan.ranges.iter().zip(written) {
            COPY_BACK[1].fetch_add(written as u64, Ordering::Relaxed);
            let (from, to) = r.declared;
            #[cfg(feature = "diagnostics")]
            crate::copystat::compared(from, to - from, written);
            let _ = (from, to);
        }
    }

    /// Runs closed lists and waits for them, and with [`late`] for
    /// everything sent to the card before them, which is settled first.
    pub(crate) fn execute(&self, runs: &[&HostList]) {
        // `VICTORY_GUARD_SUBMIT_WAIT`: this thread submits.
        let _submitting = crate::watch::submitwait::submitting();
        // Behind what the title's queues were given before it.
        crate::queue::before_sync();
        let _ = self.submit(runs, &[], false, None, false);
    }

    /// Synchronous copy of the actual source to the swap-chain back buffer (including PNG readback).
    /// Return only this closed list's actual queue signal; never use the current queue counter.
    fn execute_sync_present_copy(&self,list:&HostList)->u64{
        let _submitting=crate::watch::submitwait::submitting();crate::queue::before_sync();
        let target=list.list.cast::<ID3D12CommandList>().ok();let mut mark=present_sync::Mark::default();
        let proof=target.as_ref().map(|v|(v,&mut mark));
        let _=self.submit_inner(&[list],&[],false,None,false,proof);
        mark.value()
    }

    /// Runs a closed internal upload-only host list synchronously without
    /// draining title queues (`queue::before_sync`), so it is deadlock-safe
    /// when invoked from `VICTORY_THIN=1` worker threads. Settles in-flight
    /// GPU work and waits for the upload list's fence before returning.
    pub(crate) fn execute_sync_internal(&self, list: &HostList) {
        let _ = self.submit(&[list], &[], false, None, false);
    }

    /// A queue's submission with [`late`]: the host lists `lists`, taken
    /// from the title's, go to the card in `order` and are not waited for.
    /// They join the line of flights and are settled, with the others in
    /// the air, at the next point where what they do can be observed
    /// ([`late`] lists those points); their host lists are reset and kept
    /// for reuse then, as a queue does for the lists it ran.
    pub(crate) fn execute_late(&self, lists: Vec<crate::list::Detached>, order: Vec<usize>) {
        self.execute_parts(lists, order, &[]);
    }

    /// [`Host::execute_late`] of parts of submissions in one: another begins
    /// at each place of `order` in `parts` ([`joins`]).
    pub(crate) fn execute_parts(&self, lists: Vec<crate::list::Detached>, order: Vec<usize>, parts: &[usize]) {
        if order.is_empty() {
            crate::list::recycle(lists, &order);
            return;
        }
        let _submitting = crate::watch::submitwait::submitting();
        late_threads();
        let mut free = None;
        let preplan = {
            let runs: Vec<&HostList> = order.iter().map(|&i| lists[i].host()).collect();
            if crate::streamline::strict_router::requested() && runs.iter().any(|l|l.sr_mark.has()) {
                use crate::streamline::strict_router as sr;
                let why=if split_send(){"separate_send"}else if !late(){"synchronous send"}
                    else if free_cut(&runs).is_some(){"free cut"}
                    else if !matches!(card_steps::cut_or_plan(&runs),card_steps::CutOrPlan::None){"planned or cropped send"}
                    else{return self.send_late(lists,order,parts,None)};
                if !sr::two::Batch::staged_native_runs(&runs,sr::director::staged::Edge::host_submission_not_ordinary,why){
                    sr::fatal("protected run needs uncropped direct CPU preparation")
                }
                // All tentative sides are closed empty; fall through to unchanged native planning.
            }
            match card_steps::cut_or_plan(&runs) {
                card_steps::CutOrPlan::Cut(decision) => {
                    let cut = decision.at;
                    match split(lists, order, cut) {
                        Ok([(lists, order), (more, behind)]) => {
                            #[cfg(feature = "diagnostics")]
                            decision.applied();
                            let first: Vec<usize> = parts.iter().copied().filter(|&p| p < cut).collect();
                            let second: Vec<usize> = parts.iter().filter(|&&p| p > cut).map(|p| p - cut).collect();
                            self.execute_parts(lists, order, &first);
                            self.execute_parts(more, behind, &second);
                        }
                        Err((lists, order)) => self.send_late(lists, order, parts, None),
                    }
                    return;
                }
                card_steps::CutOrPlan::Plan(plan) => Some(plan),
                card_steps::CutOrPlan::None => {
                    free = free_cut(&runs);
                    None
                }
            }
        };
        if let Some(cut) = free {
            match split(lists, order, cut) {
                Ok([(lists, order), (more, behind)]) => {
                    let first: Vec<usize> = parts.iter().copied().filter(|&p| p < cut).collect();
                    let second: Vec<usize> = parts.iter().filter(|&&p| p > cut).map(|p| p - cut).collect();
                    self.execute_parts(lists, order, &first);
                    self.execute_parts(more, behind, &second);
                }
                Err((lists, order)) => self.send_late(lists, order, parts, None),
            }
            return;
        }
        self.send_late(lists, order, parts, preplan);
    }

    fn send_late(
        &self,
        lists: Vec<crate::list::Detached>,
        order: Vec<usize>,
        parts: &[usize],
        preplan: Option<card_steps::Preplan>,
    ) {
        // Asked once for the submission ([`split_send`], live).
        let apart = split_send();
        let sent = {
            let runs: Vec<&HostList> = order.iter().map(|&i| lists[i].host()).collect();
            self.submit(&runs, parts, true, preplan, apart)
        };
        let Some((mut submitted, sent)) = sent else {
            // (Not reached: a submission sent ahead always comes back.)
            crate::list::recycle(lists, &order);
            return;
        };
        // `prep_split`: the flight noted and what follows, beside the
        // preparing.
        let after = crate::prepsplit::since();
        let told = !sent.writes.is_empty();
        let sizes = crate::memory::asked_sizes(order.iter().map(|&i| lists[i].host()));
        // `frame_throttle`: whether it lands anything in title memory (the
        // `writer` throttle), and with the probe what it read when prepared.
        let (writer, prepared) = {
            let runs: Vec<&HostList> = order.iter().map(|&i| lists[i].host()).collect();
            (writes_title(&sent, &runs), crate::throttle::probe::on().then(|| prepared_ranges(&runs)))
        };
        crate::throttle::writer_kinds(writer);
        let most = {
            let mut line = line();
            let first = line.line.len();
            line.joined(&sent.back, &sent.texture_back_ranges);
            let Line { line: items, lists: flying, target, by_copy, .. } = &mut *line;
            add_copy_writes(by_copy, &sent.back, &sent.texture_back_ranges);
            *flying += order.len();
            drain::in_air(*flying);
            *target = *submitted;
            items.push(Late::Run(Flight {
                number: sent.number,
                fence: *target,
                lists,
                order,
                card: sent.card,
                back: sent.back,
                own: sent.own,
                texture_back_ranges: sent.texture_back_ranges,
            }));
            items.extend(sent.writes.into_iter().map(|(at, what, bytes)| Late::Write(at, what, bytes)));
            let most = *flying >= late_most();
            // Of the frame the title gave it in, landed at this mark
            // (`crate::throttle`), and whether it writes
            // title memory.
            let mark = line.landed_items + line.taking + line.line.len() as u64;
            crate::throttle::flight(crate::passframe::entry_frame(), mark, writer != 0);
            if let Some(prepared) = prepared {
                let writes: Vec<(usize, usize)> = card_steps::writers(&line.line[first..]).iter().map(card_steps::Writer::span).collect();
                crate::throttle::probe::flight(crate::passframe::entry_frame(), mark, prepared, writes);
            }
            most
        };
        // Published: in the air from here on; the sender sends it.
        if let Some(handoff) = sent.handoff {
            publish(handoff);
        }
        LATE_STATS[0].fetch_add(1, Ordering::Relaxed);
        RELAY_MOVED.notify_one();
        if told && !late_writes() {
            self.settle(&mut submitted, WHY_WRITES);
        } else if sizes {
            self.settle(&mut submitted, WHY_READ);
        } else if most && relay_exact() {
            // Until there are fewer, not until there are none.
            relay_wait(WHY_MOST, |line| line.lists < late_most());
        } else if most {
            self.settle(&mut submitted, WHY_MOST);
        } else {
            LINE_MOVED.notify_one();
        }
        drop(submitted);
        // With `land_on_helper` (TaynanGT/Vice-Tay#284 fc5c64bd) the thread
        // that settles flights resets them, woken once more have landed
        // than the bury lag keeps; without that thread, here as before.
        if crate::perf::land_on_helper() && LATE_HELPER_LIVE.load(Ordering::Acquire) {
            let wake = {
                let mut line = line();
                let many = line.landed.len() > bury_lag() as usize;
                if many {
                    line.poke = true;
                }
                many
            };
            if wake {
                LINE_MOVED.notify_one();
            }
        } else {
            let _landing = crate::timeline::span("landed lists reset and given back");
            land();
        }
        after.beside(crate::prepsplit::beside::AFTER);
    }

    /// [`sender`]: the rest of [`Host::submit`] for a published submission
    /// ([`split_send`]), without the submission lock, in the order the old
    /// path puts them on the queue: the copies in the card's memory brought
    /// up to date, the copies of other flights' bytes, the lists, the
    /// compare, the fence's signal.
    fn send_published(&self, mut h: Handoff) {
        // Tests: a slow sender, so that the order is the waits' doing.
        #[cfg(test)]
        std::thread::sleep(std::time::Duration::from_millis(SENDER_SLOW_MS.load(Ordering::Relaxed)));
        let began = std::time::Instant::now();
        let mut stage = crate::timeline::span("sending: copies in the card's memory");
        // The compare's results start from the beginning only when no plan
        // is out: until every flight ahead of this one has landed (those
        // published behind it have no plan yet, and only this thread sends
        // them). Ahead of it is every flight with a lower fence value, each
        // on the queue by now: the values are given under the submission
        // lock in publishing order, this thread sends the published ones in
        // that order, and one sent under the lock (the present's copy, one
        // from before the switch) was on the queue before the lock was let
        // go, which is before this one was published.
        if h.flown && self.card_results_low() {
            let waiting = std::time::Instant::now();
            sender_wait(|line| !line.settling && !line.line.iter().any(|l| matches!(l, Late::Run(f) if f.fence < h.fence)));
            SEND_STATS[2].fetch_add(waiting.elapsed().as_micros() as u64, Ordering::Relaxed);
        }
        let card = h.take.take().and_then(|take| self.card_record(take, None, h.flown));
        #[cfg(feature="diagnostics")]
        let transfer=card.as_ref().and_then(|c|c.transfer.clone());
        let check = card.as_ref().and_then(|c| c.check.clone()).map(|list| [Some(list)]);
        // The plan goes with its flight before the card can reach it.
        if let Some(card) = card {
            let mut line = line();
            match line.line.iter_mut().find_map(|l| match l {
                Late::Run(f) if f.number == h.number => Some(f),
                _ => None,
            }) {
                Some(flight) => flight.card = Some(card),
                None => fail(format_args!("a published submission is not in the line (VICTORY_SUBMIT_SPLIT)")),
            }
        }
        if let Some(recorded) = h.from_writers.take() {
            // SAFETY: a closed list of ours; its buffers are held until this
            // submission's fence value ([`FROM_WRITERS_LISTS`]).
            unsafe { self.queue.ExecuteCommandLists(&[Some(recorded)]) };
        }
        stage.next("sending: waiting for the heaps' records");
        drop(h.heaps);
        // The slots that waited for a texture's host copy, before the
        // lists that may read them run.
        crate::descriptor::make_waiting();
        stage.next("sending: the lists");
        // When it runs on the card, for the timeline.
        #[cfg(feature = "diagnostics")]
        let stamp = stamps::take();
        #[cfg(feature = "diagnostics")]
        if let Some((ahead, behind)) = stamp.and_then(stamps::lists) {
            h.lists.insert(0, Some(ahead));
            h.lists.push(Some(behind));
            h.firsts.iter_mut().for_each(|first| *first += 1);
        }
        #[cfg(feature = "diagnostics")]
        let sending = crate::timeline::ticks();
        #[cfg(feature = "diagnostics")]
        if let Some([front, behind]) = self.span_lists() {
            h.lists.insert(0, Some(front));
            h.lists.push(Some(behind));
            h.firsts.iter_mut().for_each(|first| *first += 1);
        }
        let cuts: Vec<usize> = h.parts.iter().filter_map(|&n| h.firsts.get(n).copied()).collect();
        // SAFETY: closed lists; the fence is ours, and its value was given
        // under the submission lock, in the order of this thread's sends.
        let signalled = unsafe {
            let mut from = 0;
            for to in cuts.into_iter().chain([h.lists.len()]) {
                #[cfg(feature="diagnostics")]
                if crate::draw::native_trace::photo::active(){crate::draw::native_trace::photo::before_execute(self.queue.as_raw() as usize,h.fence,&h.lists[from..to]);}
                self.queue.ExecuteCommandLists(&h.lists[from..to]);
                #[cfg(feature="diagnostics")]
                crate::instance_writer::transfer::bind(transfer.as_deref(),self.queue.as_raw()as usize,h.fence,&h.lists[from..to]);
                if crate::draw::native_camera_frame::active(){crate::draw::native_camera_frame::sent(&self.queue,&h.lists[from..to]);}
                crate::streamline::strict_router::director::sent(&self.queue,h.fence,&h.lists[from..to],from);
                #[cfg(feature = "diagnostics")]
                crate::draw::native_trace::sent(self.queue.as_raw() as usize,h.fence,&h.lists[from..to],from);
                #[cfg(feature="diagnostics")]
                if crate::draw::native_trace::motion::active(){crate::draw::native_trace::motion::queue(&self.fence,self.queue.as_raw() as usize,h.fence,&h.lists[from..to]);}
                crate::draw::native_sr_encoder::sent(self.queue.as_raw() as usize,h.fence,&h.lists[from..to],from);
                crate::draw::native_sr_encoder::fenced(&self.fence,self.queue.as_raw() as usize,h.fence,&h.lists[from..to]);
                #[cfg(feature="diagnostics")]
                if crate::draw::native_trace::photo::active(){crate::draw::native_trace::photo::queue(&self.fence,self.queue.as_raw() as usize,h.fence,&h.lists[from..to]);}
                from = to;
            }
            if let Some(check) = &check {
                self.queue.ExecuteCommandLists(check);
            }
            self.queue.Signal(&self.fence, h.fence)
        };
        awake::sent(&self.device);
        #[cfg(feature = "diagnostics")]
        crate::timeline::sent(sending, h.fence, stamp);
        self.card_sent();
        if let Err(e) = signalled {
            fail(format_args!("a submission sent ahead could not be followed by a signal ({e})"));
        }
        SEND_STATS[0].fetch_add(1, Ordering::Relaxed);
        SEND_STATS[1].fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
    }

    /// Sends `list`, a closed list of ours (the present's copy), as a
    /// flight ([`late_free_present`]): not waited for, settled with the
    /// others. The caller keeps the list and does not reset it before the
    /// submission whose number comes back has finished ([`FINISHED`]); 0 if
    /// it ran and was waited for after all.
    #[cfg(test)]
    fn execute_own(&self, list: &HostList) -> u64 {
        self.execute_own_marked(list).0
    }

    /// Sends a closed list of ours as a flight and returns its landing mark
    /// (with [`relay`]: `Line::landed_items`, for `drain::gate`).
    fn execute_own_marked(&self, list: &HostList) -> (u64, u64, u64) {
        late_threads();
        let Some((submitted, sent)) = self.submit(&[list], &[], true, None, false) else {
            return (0, 0, 0);
        };
        // This non-publishing submit returned only after Execute + successful Signal.
        // Do not equate STARTED's flight number with the host fence value.
        let copy_signal=sent.signalled_value.unwrap_or(0);
        let number = sent.number;
        let writer = writes_title(&sent, &[list]);
        crate::throttle::writer_kinds(writer);
        let prepared = crate::throttle::probe::on().then(|| prepared_ranges(&[list]));
        let mark = {
            let mut line = line();
            let first = line.line.len();
            line.joined(&sent.back, &sent.texture_back_ranges);
            let Line { line: items, lists: flying, target, by_copy, .. } = &mut *line;
            add_copy_writes(by_copy, &sent.back, &sent.texture_back_ranges);
            *flying += 1;
            drain::in_air(*flying);
            *target = *submitted;
            items.push(Late::Run(Flight {
                number,
                fence: *target,
                lists: Vec::new(),
                order: Vec::new(),
                card: sent.card,
                back: sent.back,
                own: sent.own,
                texture_back_ranges: sent.texture_back_ranges,
            }));
            items.extend(sent.writes.into_iter().map(|(at, what, bytes)| Late::Write(at, what, bytes)));
            let mark = line.landed_items + line.taking + line.line.len() as u64;
            // (The present's copy writes no title memory; anything of ours
            // that does is a writer of the frame.)
            if writer != 0 {
                crate::throttle::flight(crate::passframe::entry_frame(), mark, true);
            }
            if let Some(prepared) = prepared {
                let writes: Vec<(usize, usize)> = card_steps::writers(&line.line[first..]).iter().map(card_steps::Writer::span).collect();
                crate::throttle::probe::flight(crate::passframe::entry_frame(), mark, prepared, writes);
            }
            mark
        };
        LATE_STATS[0].fetch_add(1, Ordering::Relaxed);
        LINE_MOVED.notify_one();
        RELAY_MOVED.notify_one();
        drop(submitted);
        (number, mark, copy_signal)
    }

    /// Waits for the card to run every flight in the air ([`late`]) and
    /// does what they left to do, as [`Host::execute`] does for one
    /// submission after its wait: the pieces their shaders wrote in copies
    /// in the card's memory are fetched and merged (each once), the ranges
    /// they declared in the other copies are compared and copied back
    /// (each byte once, whichever flights declared it), and then, in the
    /// order they were given: their bottom-of-pipe writes and the fence
    /// signals behind them. `submitted` is the submission lock's value;
    /// `why` one of the `WHY_` places. Nothing happens if nothing flies.
    ///
    /// Everything in the air is settled, never the first flights alone:
    /// the merge writes the copies' CPU side, which a flight still on the
    /// card may be writing too.
    fn settle(&self, submitted: &mut u64, why: usize) {
        if !late() {
            return;
        }
        if relay() {
            // Nothing is settled here: the thread that lands flights does
            // it, in order, and this waits until nothing is in the air and
            // nothing is being landed. Every point that settled before
            // comes here, so each still sees title memory, fences and
            // bottom-of-pipe values as after a settle.
            relay_wait(why, |line| line.line.is_empty() && !line.settling);
            return;
        }
        let was_working = working(true);
        let _settling = crate::timeline::span("settling flights");
        let mut counted = false;
        loop {
            let items = {
                let mut line = line();
                if line.line.is_empty() {
                    line.settling = false;
                    landing_done();
                    break;
                }
                line.settling = true;
                line.written.clear();
                line.by_copy.clear();
                line_moved(crate::replan::Bump::Settle);
                line.narrow.clear();
                line.lists = 0;
                let items = std::mem::take(&mut line.line);
                landing_from(&items);
                items
            };
            let flights = items.iter().filter(|i| matches!(i, Late::Run(_))).count();
            if !counted {
                counted = true;
                LATE_STATS[1].fetch_add(1, Ordering::Relaxed);
                LATE_STATS[why].fetch_add(1, Ordering::Relaxed);
            }
            LATE_STATS[11].fetch_add(flights as u64, Ordering::Relaxed);
            if flights > 0 {
                submitting(2, flights);
                let waiting = std::time::Instant::now();
                // SAFETY: the fence and event are ours, under the
                // submission lock; `submitted` is the last value signalled.
                unsafe {
                    match self.fence.SetEventOnCompletion(*submitted, self.event) {
                        Ok(()) => {
                            working(false);
                            #[cfg(feature = "diagnostics")]
                            let _card = crate::timeline::card_wait(Some(*submitted));
                            WaitForSingleObject(self.event, INFINITE);
                            stood(waiting);
                            working(true);
                        }
                        Err(e) => tracing::warn!(error = %e, "submissions sent ahead not waited for"),
                    }
                }
                let gpu = waiting.elapsed();
                drain::settled(gpu.as_micros() as u64);
                LATE_STATS[12].fetch_add(gpu.as_micros() as u64, Ordering::Relaxed);
                LATE_WAITED[why.min(10)].fetch_add(gpu.as_micros() as u64, Ordering::Relaxed);
                SUBMISSION_US[1].fetch_add(gpu.as_micros() as u64, Ordering::Relaxed);
                #[cfg(feature = "diagnostics")]
                crate::copystat::card_waited(gpu.as_micros() as u64, || {
                    format!("{flights} submissions sent ahead, settled together")
                });
                // SAFETY: a plain query.
                if unsafe { self.device.GetDeviceRemovedReason() }.is_err() {
                    let runs: Vec<&HostList> = items
                        .iter()
                        .filter_map(|i| match i {
                            Late::Run(f) => Some(f),
                            _ => None,
                        })
                        .flat_map(|f| f.order.iter().map(|&i| f.lists[i].host()))
                        .collect();
                    fail(format_args!(
                        "host GPU device removed after {flights} submissions sent ahead (VICTORY_LATE_WAIT=1) of {} lists{}{}",
                        runs.len(),
                        self.removal_data(&runs),
                        last_notes(&runs)
                    ));
                }
                submitting(3, flights);
                let copying = std::time::Instant::now();
                let mut seen = std::collections::HashSet::new();
                let mut back: Vec<Declared> = Vec::new();
                for item in &items {
                    let Late::Run(flight) = item else {
                        continue;
                    };
                    if let Some(card) = &flight.card {
                        self.card_back(card, submitted, &mut seen);
                    }
                    for (shadow, ranges) in &flight.back {
                        match back.iter_mut().find(|(s, _)| std::sync::Arc::ptr_eq(s, shadow)) {
                            Some((_, all)) => {
                                for range in ranges {
                                    if !all.contains(range) {
                                        all.push(*range);
                                    }
                                }
                            }
                            None => back.push((shadow.clone(), ranges.clone())),
                        }
                    }
                }
                hand_back(&back);
                COPY_BACK[0].fetch_add(copying.elapsed().as_micros() as u64, Ordering::Relaxed);
            }
            // In the order given: what tells the title the card is done.
            let mut last = 0;
            let mut landed = Vec::new();
            for item in items {
                match item {
                    Late::Run(mut flight) => {
                        last = flight.number;
                        read_backs_flight(&flight.lists, &flight.order);
                        if let Some(card) = flight.card {
                            self.card_done(card);
                        }
                        for detached in &mut flight.lists {
                            detached.release_tables();
                            detached.release_scratch();
                        }
                        landed.push((flight.lists, flight.order));
                    }
                    Late::Write(at, what, bytes) => what.write(at as *mut u8, bytes),
                    Late::Signal(fence, value) => crate::fence::set(fence as crate::object::This, value),
                }
            }
            if last > 0 {
                FINISHED.store(last, Ordering::Release);
                bury(last, burial::SETTLE);
            }
            line().landed.extend(landed);
        }
        if counted {
            self.log_messages();
            submitting(0, 0);
            // What was settled may be what a queue stands at, and the
            // caller may not be one that looks (a read-back, a present).
            if why != WHY_CARD_DONE {
                line().poke = true;
                LINE_MOVED.notify_one();
            }
        }
        working(was_working);
    }

    /// For a submission of `runs` that refreshes the ranges `stale` of host
    /// copies, which flights may be writing and the title wrote too
    /// ([`stale_under_flights`]): the flights land first. `ranges` are
    /// those of the submission's one asking, which is made again.
    ///
    /// With [`card_steps`] only the flights that declared them: a range of
    /// a copy nobody declared any more is refreshed like any other. What
    /// they landed is title memory written, so everything is asked and
    /// looked at again; what is left after three times waits as before.
    fn settle_stale(
        &self,
        submitted: &mut u64,
        runs: &[&HostList],
        mut stale: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)>,
        ranges: &[(usize, usize)],
    ) {
        if relay_exact() && card_steps::stage() > 0 {
            for _ in 0..3 {
                #[cfg(feature = "diagnostics")]
                blame_stale(&stale);
                relay_wait(WHY_STALE, |_| stale.iter().all(|(shadow, from, to)| !shadow.writes_pending_in(*from, *to)));
                crate::watch::ask_once(ranges);
                stale = stale_under_flights(runs);
                if stale.is_empty() {
                    return;
                }
            }
        }
        #[cfg(feature = "diagnostics")]
        blame_stale(&stale);
        self.settle(submitted, WHY_STALE);
        crate::watch::ask_once(ranges);
    }

    /// With [`refresh_waits_writers`]: `refreshes` (the submission's) wait
    /// until no flight in the air or being landed writes their title bytes
    /// through another host copy ([`refreshes_under_others`], looked at again
    /// each time flights have landed): with the relay's second stage only
    /// for the flights that do, as a read of title memory waits
    /// ([`late_blocked`]); else everything is settled. Counted as a wait for
    /// title memory read.
    fn wait_for_other_writers(&self, submitted: &mut u64, refreshes: &[Refreshed]) {
        // For the frame line: the flights in the line, and how many of them
        // the wait needs landed (the last writer's place).
        let flights: Vec<Vec<CopyWrites>> = line()
            .line
            .iter()
            .filter_map(|l| match l {
                Late::Run(flight) => Some(flight_writes(&flight.back, &flight.texture_back_ranges)),
                _ => None,
            })
            .collect();
        let needed = flights_to_land(&flights, refreshes);
        let waiting = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        {
            let line = line();
            let found = refreshes_under_others(&line.by_copy, &line.written, refreshes.iter().copied(), true);
            if let Some((from, to)) = found.first {
                let written = line.written.clone();
                drop(line);
                blame("a refresh of another host copy", &written, from, to - from);
            }
        }
        if relay_exact() {
            relay_wait(WHY_READ, |line| writers_landed(&line.by_copy, &line.written, refreshes));
        } else {
            self.settle(submitted, WHY_READ);
        }
        UNDER_OTHERS[5].fetch_add(1, Ordering::Relaxed);
        UNDER_OTHERS[6].fetch_add(waiting.elapsed().as_micros() as u64, Ordering::Relaxed);
        // No flight joins the line meanwhile: this thread holds the
        // submission lock.
        let left = line().line.iter().filter(|l| matches!(l, Late::Run(_))).count();
        UNDER_OTHERS[7].fetch_add(flights.len() as u64, Ordering::Relaxed);
        UNDER_OTHERS[8].fetch_add(needed as u64, Ordering::Relaxed);
        UNDER_OTHERS[9].fetch_add(flights.len().saturating_sub(left) as u64, Ordering::Relaxed);
        UNDER_OTHERS[10].fetch_add(left as u64, Ordering::Relaxed);
        UNDER_OTHERS[11].fetch_add(u64::from(needed == 0), Ordering::Relaxed);
    }

    /// With [`refresh_from_writers`]: the copies on the card that give the
    /// refreshes of `runs` the bytes flights in the air write through other
    /// host copies ([`card_refs`]), joined per pair of copies, and the list
    /// of ours that will do them; or why the submission waits instead.
    /// Nothing (and no list) if none is under such writes any more.
    fn plan_from_writers(&self, runs: &[&HostList], parts: &[usize]) -> Result<Option<FromWriters>, NotOnCard> {
        use std::sync::Arc;
        // Whether the title wrote a writer's bytes is told by the
        // submission's one asking of the write watch.
        if !crate::watch::once() {
            return Err(NotOnCard::TitleWrote);
        }
        let refreshed = effective_refreshes_with(runs, parts, refresh_from_writers_mode(), refresh_front());
        let (by, written, writers, moves) = {
            let line = line();
            if line.by_copy.is_empty() {
                return Ok(None);
            }
            // (Under the lock that changes it.)
            let moves = line_moves();
            if crate::replan::counting() {
                crate::replan::GLOBAL.plan_made();
            }
            let mut writers: Vec<Arc<crate::shadow::Shadow>> = Vec::new();
            for item in &line.line {
                if let Late::Run(flight) = item {
                    for (shadow, _) in &flight.back {
                        if !writers.iter().any(|w| w.id() == shadow.id()) {
                            writers.push(shadow.clone());
                        }
                    }
                }
            }
            (line.by_copy.clone(), line.written.clone(), writers, moves)
        };
        // Per (refreshed, writer): the copies and the title ranges, joined.
        let mut pairs: Vec<(Arc<crate::shadow::Shadow>, Arc<crate::shadow::Shadow>, Vec<(usize, usize)>)> = Vec::new();
        let mut served = 0u64;
        for (shadow, from, to) in refreshed {
            if !touches(&written, from, to) || under_others(&by, shadow.id(), from, to).0 == 0 {
                continue;
            }
            let refs = card_refs(&by, shadow.id(), shadow.span(), from, to)?;
            if refs.is_empty() {
                return Err(NotOnCard::Outside);
            }
            if let Some(why) = refreshed_refused(crate::picked::on(), shadow.written()) {
                return Err(why);
            }
            served += 1;
            for r in refs {
                let writer = match writers.iter().find(|w| w.id() == r.writer) {
                    Some(w) => w.clone(),
                    None => {
                        // (Being landed: out of the line, still in `by`.) A
                        // copy that is there, never a new one.
                        let span = by.iter().find(|w| w.copy == r.writer).map(|w| w.span).ok_or(NotOnCard::NoWriter)?;
                        crate::shadow::peek(span.0, span.1).filter(|s| s.id() == r.writer).ok_or(NotOnCard::NoWriter)?
                    }
                };
                if writer.in_place() || writer.buffer.as_raw() == shadow.buffer.as_raw() {
                    return Err(NotOnCard::SameBuffer);
                }
                match pairs.iter_mut().find(|p| Arc::ptr_eq(&p.0, &shadow) && Arc::ptr_eq(&p.1, &writer)) {
                    Some(p) => join_ranges(&mut p.2, [(r.at, r.at + r.len)]),
                    None => pairs.push((shadow.clone(), writer, vec![(r.at, r.at + r.len)])),
                }
            }
        }
        if pairs.is_empty() {
            return Ok(None);
        }
        // A buffer read by one copy and written by another: refused.
        if pairs.iter().any(|(_, w, _)| pairs.iter().any(|(s, ..)| s.buffer.as_raw() == w.buffer.as_raw())) {
            return Err(NotOnCard::SameBuffer);
        }
        let planned: Vec<FromWriter> = pairs
            .into_iter()
            .flat_map(|(s, w, ranges)| ranges.into_iter().map(move |(a, e)| (s.clone(), w.clone(), a, e - a)))
            .collect();
        let pooled = {
            // SAFETY: our fence.
            let completed = unsafe { self.fence.GetCompletedValue() };
            let mut lists = FROM_WRITERS_LISTS.lock().unwrap_or_else(|e| e.into_inner());
            release_done(&mut lists, completed);
            lists.iter().position(|l| l.0 <= completed).map(|i| lists.swap_remove(i).1)
        };
        let list = pooled.or_else(|| self.make_prelude()).ok_or(NotOnCard::NoList)?;
        Ok(Some((planned, list, served, moves)))
    }

    /// Whether the title wrote the bytes of a writer of `planned` since its
    /// copy took them (`Shadow::title_wrote_in`, after the submission's
    /// asking, whether or not its flight is still declared): that copy holds
    /// older title bytes where its shaders did not write.
    fn from_writers_stale(planned: &[FromWriter]) -> bool {
        use crate::shadow::TitleWrote;
        let mut stale = false;
        for (_, writer, at, len) in planned {
            let found = writer.title_wrote_in(*at, *len);
            let i = match found {
                TitleWrote::Untouched => 0,
                TitleWrote::PageNotBytes => 1,
                TitleWrote::Bytes => 2,
                TitleWrote::Unknown => 3,
            };
            TITLE_WROTE[i].fetch_add(1, Ordering::Relaxed);
            if matches!(found, TitleWrote::PageNotBytes | TitleWrote::Bytes | TitleWrote::Unknown) {
                TITLE_WROTE[4].fetch_add(*len as u64, Ordering::Relaxed);
            }
            stale |= !found.holds();
        }
        stale
    }

    /// After the submission's asking, before its refreshes: whether the plan
    /// still holds ([`plan_holds`]); if the line moved, decided again once
    /// from what is in the air now (nothing under others any more: neither
    /// copies nor a wait). Waits where it does not hold.
    fn from_writers_checked(
        &self,
        submitted: &mut u64,
        runs: &[&HostList],
        parts: &[usize],
        ranges: &[(usize, usize)],
        plan: FromWriters,
    ) -> Option<FromWriters> {
        use std::cell::{Cell, RefCell};
        // `VICTORY_REPLAN_COUNT`: the first plan's pieces when it is made
        // again, and what the line had moved by when it was made.
        let counting = crate::replan::counting();
        let seen_at_plan = crate::replan::GLOBAL.plan_seen();
        let first: RefCell<Option<Vec<crate::replan::Piece>>> = RefCell::new(None);
        // (With the count: the first plan's readers, for the compare of
        // bytes after the last refreshes, [`compare_stale_pieces`].)
        let first_readers: RefCell<Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)>> = RefCell::new(Vec::new());
        let made_again = Cell::new(false);
        let flow = checked_flow(
            plan,
            |plan| {
                let _timed = crate::replan::CheckTimer::begin();
                plan_holds(plan.3, line_moves, || Self::from_writers_stale(&plan.0))
            },
            || self.plan_from_writers(runs, parts),
            |plan| {
                if counting && first.borrow().is_none() {
                    *first.borrow_mut() = Some(plan.0.iter().map(|(to, _, at, len)| (to.id(), *at, *len)).collect());
                    *first_readers.borrow_mut() = plan.0.iter().map(|(to, _, at, len)| (to.clone(), *at, *len)).collect();
                }
                from_writers_unused(plan)
            },
            || {
                made_again.set(true);
                FROM_WRITERS[4 + NotOnCard::ALL.len()].fetch_add(1, Ordering::Relaxed);
            },
            reask_after_again(crate::replan::ask(), ranges),
            line_moves,
            |plan| plan.3,
            // (`stale_under_flights` again, after an asking made again: only
            // with the switch, as the asking is.)
            || crate::replan::ask() && !stale_under_flights(runs).is_empty(),
        );
        if counting && made_again.get() {
            use crate::replan::Again;
            let before = first.take().unwrap_or_default();
            let (end, after) = match &flow {
                Checked::Send(p) => (Again::Send, p.0.iter().map(|(to, _, at, len)| (to.id(), *at, *len)).collect()),
                Checked::Nothing => (Again::Nothing, Vec::new()),
                Checked::Wait(_) => (Again::Wait, Vec::new()),
            };
            crate::replan::GLOBAL.again_ended(end, seen_at_plan, &before, &after);
            if end == Again::Send {
                let readers = first_readers.take();
                let left = crate::replan::GLOBAL.dropped_ranges(&before, &after);
                let mut todo = CHECK_STALE.lock().unwrap_or_else(|e| e.into_inner());
                for (copy, at, len, exposed) in left {
                    if let Some((reader, _, _)) = readers.iter().find(|(r, _, _)| r.id() == copy) {
                        todo.push((reader.clone(), at, len, exposed));
                    }
                }
            }
        }
        match flow {
            Checked::Send(plan) => return Some(plan),
            Checked::Nothing => {
                FROM_WRITERS[5 + NotOnCard::ALL.len()].fetch_add(1, Ordering::Relaxed);
                return None;
            }
            Checked::Wait(why) => from_writers_refused(why),
        }
        self.wait_for_other_writers(submitted, &refreshes_for_submit(runs, parts));
        None
    }

    /// Records `planned` into `list` and sends it in a call of its own: after
    /// the copies in the card's memory were brought up to date
    /// ([`Host::card_before`]), ahead of the submission's lists. `done`: the
    /// value of the host fence behind the submission.
    fn send_from_writers(&self, plan: FromWriters, done: u64, number: u64) {
        if let Some(recorded) = self.record_from_writers(plan, done, number, false) {
            // SAFETY: a closed list of ours; live buffers, held until `done`.
            unsafe { self.queue.ExecuteCommandLists(&[Some(recorded)]) };
        }
    }

    /// [`Host::send_from_writers`]'s list recorded and its notes made; with
    /// `keep` ([`split_send`]) it comes back, closed, for the sender to put on
    /// the queue in the submission's place; else it goes to the queue here.
    fn record_from_writers(
        &self,
        (planned, list, served, _): FromWriters,
        done: u64,
        number: u64,
        keep: bool,
    ) -> Option<ID3D12CommandList> {
        let mut kept = None;
        let (sources, dests) = {
            let (mut sources, mut dests): (Vec<&ID3D12Resource>, Vec<&ID3D12Resource>) = (Vec::new(), Vec::new());
            for (to, from, ..) in &planned {
                if !sources.iter().any(|b| b.as_raw() == from.buffer.as_raw()) {
                    sources.push(&from.buffer);
                }
                if !dests.iter().any(|b| b.as_raw() == to.buffer.as_raw()) {
                    dests.push(&to.buffer);
                }
            }
            (sources, dests)
        };
        let mut after: Vec<D3D12_RESOURCE_BARRIER> =
            sources.iter().map(|b| transition(b, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON)).collect();
        after.extend(dests.iter().map(|b| transition(b, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON)));
        let (allocator, gl) = &list;
        // SAFETY: the list's last run is done (its fence value was reached,
        // or it is new); live buffers, held until this one is done, and the
        // ranges lie in both copies ([`card_refs`]). Each buffer is in the
        // common state at the call's start and promoted by its first use; no
        // buffer is both read and written ([`Host::plan_from_writers`]).
        let recorded = unsafe {
            (|| -> windows::core::Result<()> {
                allocator.Reset()?;
                gl.Reset(allocator, None)?;
                // What earlier lists' shaders wrote, first.
                gl.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                    Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                    Anonymous: D3D12_RESOURCE_BARRIER_0 {
                        UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                            pResource: std::mem::ManuallyDrop::new(None),
                        }),
                    },
                }]);
                for (to, from, at, len) in &planned {
                    gl.CopyBufferRegion(&to.buffer, to.offset(*at as u64), &from.buffer, from.offset(*at as u64), *len as u64);
                }
                gl.ResourceBarrier(&after);
                gl.Close()?;
                if keep {
                    kept = Some(gl.cast()?);
                } else {
                    self.queue.ExecuteCommandLists(&[Some(gl.cast()?)]);
                }
                Ok(())
            })()
        };
        if let Err(e) = recorded {
            fail(format_args!("the bytes of other copies' flights could not be copied on the card ({e})"));
        }
        #[cfg(feature="diagnostics")]
        if crate::instance_writer::transfer::watching(){for(to,_,at,len)in &planned{
            crate::instance_writer::transfer::overlay(self.queue.as_raw()as usize,done,to.buffer.as_raw()as usize,to.offset(*at as u64),*len as u64);
        }}
        FROM_WRITERS[0].fetch_add(served, Ordering::Relaxed);
        FROM_WRITERS[1].fetch_add(planned.iter().map(|p| p.3 as u64).sum(), Ordering::Relaxed);
        FROM_WRITERS[2].fetch_add(planned.len() as u64, Ordering::Relaxed);
        FROM_WRITERS[3].fetch_add(1, Ordering::Relaxed);
        // Its CPU side does not hold them: sent whole at the next refresh;
        // in the PC's memory left alone until this copy and the flights ahead
        // of it that write them are done (`Shadow::card_ahead`).
        for (to, _, at, len) in &planned {
            to.card_ahead(*at, *len, done, number);
        }
        // `stretch_route` L: what serves the refreshed copies.
        if crate::stretchroute::on() {
            for (to, from, at, len) in &planned {
                crate::stretchroute::served(to.id(), from.id(), *at, *at + *len);
            }
        }
        let held = planned.into_iter().flat_map(|(to, from, ..)| [to, from]).collect();
        FROM_WRITERS_LISTS.lock().unwrap_or_else(|e| e.into_inner()).push((done, list, held));
        kept
    }

    /// [`Host::execute`], or with `late` the first half of
    /// [`Host::execute_late`]: the lists are prepared and sent, and what is
    /// to be done once they have run comes back with the submission lock
    /// still held.
    ///
    /// `parts`: the lists of `runs` at which another part begins
    /// ([`joins`]): those go to the queue in calls of their own, one after the
    /// other, as they would have.
    fn submit<'a>(
        &'a self,
        runs: &[&HostList],
        parts: &[usize],
        late: bool,
        preplan: Option<card_steps::Preplan>,
        publish: bool,
    ) -> Option<(std::sync::MutexGuard<'a, u64>, Sent)> {
        self.submit_inner(runs,parts,late,preplan,publish,None)
    }
    fn submit_inner<'a>(&'a self,runs:&[&HostList],parts:&[usize],late:bool,
        preplan:Option<card_steps::Preplan>,publish:bool,
        mut copy:Option<(&ID3D12CommandList,&mut present_sync::Mark)>
    ) -> Option<(std::sync::MutexGuard<'a, u64>, Sent)> {
        let _submitting = crate::watch::submitwait::submitting();
        // `prep_split`: this submission's time cut at each stage
        // (`prep_split`; at 0 no clock is read).
        let mut lap = crate::prepsplit::Lap::begin();
        #[cfg(feature = "diagnostics")]
        let called = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        crate::copystat::submission_begins();
        // One submission at a time from preparation to copy-back: snapshots
        // and the ranges shaders write are per host copy, not per submission.
        let mut stage = crate::timeline::span("submit: the submission lock");
        let mut submitted = self.submitted.lock().unwrap_or_else(|e| e.into_inner());
        use crate::streamline::strict_router as sr;
        #[cfg(feature = "diagnostics")]
        sr::director::admission_timing::probe(runs,late,publish,&self.queue);
        let mut strict_span=sr::must(sr::two::Batch::inspect(runs,late,publish,&self.queue,&self.fence));
        // What goes to the queue from here goes behind what was published
        // ([`split_send`]; unset, nothing ever is and this returns at once).
        if !publish {
            wait_sent();
        }
        // `stretch_route`: this submission's number and what the line's
        // flights declare, for what its preparing gives copies (switch off:
        // not looked at). Flights join the line only under this lock.
        let _route = crate::stretchroute::Submission::begin(|| (STARTED.load(Ordering::Acquire) + 1, line().written.clone()));
        // Upscalings these lists recorded, in submission order: the next
        // present tags the latest (frame generation).
        for run in runs {
            let id = run.take_upscale();
            if id != 0 {
                crate::streamline::submitted(id);
            }
            let id = run.take_hudless();
            if id != 0 {
                crate::streamline::hudless_submitted(id);
            }
        }
        let was_working = working(true);
        submitting(1, runs.len());
        lap.beside(crate::prepsplit::beside::LOCK);
        #[cfg(feature = "diagnostics")]
        let ahead = Split::begin();
        #[cfg(feature = "diagnostics")]
        SPLIT[11].fetch_add(called.elapsed().as_nanos() as u64, Ordering::Relaxed);
        // The submission's one asking, by a thread of its own meanwhile
        // (`crate::watch::ask_beside`); `redo`: it is made again where it
        // was, for what flights landed since.
        let ask_first = crate::perf::ASK_FIRST.on() && !upcheck::on();
        let mut beside = if late && crate::watch::once() && (ask_first || crate::watch::ask_beside()) {
            let early = asked_spans(runs);
            crate::watch::AskBeside::start(early.clone()).map(|asking| (asking, early))
        } else {
            None
        };
        let mut redo = false;
        stage.next("submit: steps given to the card");
        // Flights in the air ([`late`]): a submission that is waited for
        // settles them first, one sent ahead only if preparing it reads
        // what they write.
        // Or the reads are done on the card, behind the flights.
        #[cfg(feature = "diagnostics")]
        let mut redirect_wait = None;
        let own = if late {
            self.card_steps(
                runs, preplan,
                #[cfg(feature = "diagnostics")]
                &mut redirect_wait,
            )
        } else {
            None
        };
        lap.beside(crate::prepsplit::beside::CARD_PLAN);
        #[cfg(feature = "diagnostics")]
        ahead.part(12);
        stage.next("submit: waiting for flights it reads from");
        if !late {
            self.settle(&mut submitted, WHY_SYNC);
        } else if own.is_none()
            && let Some(why) = late_blocked(runs)
        {
            redo = true;
            #[cfg(feature = "diagnostics")]
            let timer = redirect_wait.map(|wait| (wait, std::time::Instant::now()));
            if relay_exact() && why == WHY_READ {
                // Only until the flights that may write what is read have
                // landed: their copy-back's end, not the card's other work.
                relay_wait(why, |line| {
                    blocked_by(line.blocking(), runs, false).is_none() && !card_steps::copied_read(&card_steps::copies(line), runs)
                });
            } else {
                self.settle(&mut submitted, why);
            }
            #[cfg(feature = "diagnostics")]
            if let Some((wait, began)) = timer {
                wait.finished(began.elapsed());
            }
        }
        lap.beside(crate::prepsplit::beside::WAITS);
        #[cfg(feature = "diagnostics")]
        ahead.part(13);
        // Descriptors the title copied into placed heaps directly, before
        // command lists that index those slots are submitted.
        let heaps_synced = crate::descriptor::begin_sync_heaps();
        // That list runs first, and is one of the submission's from here on.
        let with: Vec<&HostList>;
        let runs = match &own {
            Some(own) => {
                with = std::iter::once(own.list()).chain(runs.iter().copied()).collect();
                &with[..]
            }
            None => runs,
        };
        let parts: Vec<usize> = parts.iter().map(|&n| n + usize::from(own.is_some())).collect();
        stage.next("submit: the sweep");
        let behind = late && flying();
        // Before this submission counts as started: what the sweep lets go
        // of is named by no list, and nothing runs now (behind flights the
        // sweep waits for a submission that finds none in the air: there is
        // one at every present).
        static SWEPT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if !behind {
            if upcheck::on() {
                upcheck::at_rest(self);
            }
            sweep();
            SWEPT.store(now_ms(), Ordering::Relaxed);
        } else if late_free_present()
            && now_ms() > SWEPT.load(Ordering::Relaxed) + Self::sweep_every_ms(crate::residency::pressured())
        {
            // With the present sent ahead nothing else brings a moment
            // with nothing in the air: one is made for the sweep.
            redo = true;
            self.settle(&mut submitted, WHY_SYNC);
            if upcheck::on() {
                upcheck::at_rest(self);
            }
            sweep();
            SWEPT.store(now_ms(), Ordering::Relaxed);
        }
        let behind = late && flying();
        // Refreshes over title bytes that flights write through other host
        // copies: counted (the frame line's "refreshes under other copies'
        // writes in the air") when they are waited for, or with
        // VICTORY_UNDER_OTHERS_COUNT=1; else not looked for.
        // With VICTORY_REFRESH_FROM_WRITERS=1 the writers' bytes are copied
        // on the card instead where that can be done ([`card_refs`]), and
        // waited for where not.
        let mut from_writers: Option<FromWriters> = None;
        if refresh_from_writers() || crate::shadow::any_ahead() {
            // SAFETY: our fence.
            let completed = unsafe { self.fence.GetCompletedValue() };
            FENCE_FIRST.store(completed, Ordering::Release);
            FENCE_SEEN.store(completed, Ordering::Release);
        }
        if behind && looks_under_others(refresh_waits_writers() || refresh_from_writers(), under_others_counted()) {
            let refreshes = refreshes_for_submit(runs, &parts);
            let found = count_under_others(&refreshes);
            match under_others_do(found, refresh_waits_writers(), refresh_from_writers(), || self.plan_from_writers(runs, &parts)) {
                UnderOthersDo::Nothing => {
                    // (Counted: what is sent from title memory under them.)
                    if found && under_others_counted() {
                        let (by, flights) = {
                            let line = line();
                            (line.by_copy.clone(), line_writes(&line))
                        };
                        note_sent_under(&by, &flights, &refreshes);
                    }
                }
                UnderOthersDo::Card(plan) => from_writers = plan,
                UnderOthersDo::Wait(why) => {
                    if let Some(why) = why {
                        from_writers_refused(why);
                    }
                    self.wait_for_other_writers(&mut submitted, &refreshes);
                    // The landings wrote title memory: the asking is made again.
                    redo = true;
                }
            }
        }
        stage.next("submit: gathering what to ask about");
        let this_submission = STARTED.fetch_add(1, Ordering::AcqRel) + 1;
        // The ranges shaders write are counted for it (with the relay).
        crate::shadow::preparing(this_submission);
        let started = std::time::Instant::now();
        // (The frame line's preparing is from here.)
        lap.beside(crate::prepsplit::beside::SWEEP);
        lap.preparing();
        #[cfg(feature = "diagnostics")]
        ahead.part(14);
        #[cfg(feature = "diagnostics")]
        let lock = (started - called).as_micros() as u64;
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::Submissions, 1);
        let mut lists: Vec<Option<ID3D12CommandList>> = Vec::with_capacity(2 * runs.len());
        // Where each run's lists start in `lists`.
        let mut firsts = Vec::with_capacity(runs.len());
        let mut batch = Batch::default();
        // (`VICTORY_CHEAP_PREP`: read once, for the whole submission.)
        if crate::perf::CHEAP_PREP.on() {
            batch.keyed = Some(Box::default());
        }
        #[cfg(feature = "diagnostics")]
        let split = Split::begin();
        // The time a settle of flights takes inside this preparing: the
        // wait for the card and the copy-back have their own places on the
        // frame line (run 92 showed them twice, "preparing" 250 ms for 135).
        let mut settled = std::time::Duration::ZERO;
        // One write-watch asking for everything the submission refreshes
        // (`VICTORY_ASK_ONCE`): per copy, the span of its refreshed ranges.
        if crate::watch::once() {
            // (Asked beside: what the list of steps on the card refreshes
            // is the rest.)
            let (ranges, also) = match &beside {
                Some((_, early)) => {
                    let also = own.as_ref().map(|own| asked_spans(&[own.list()])).unwrap_or_default();
                    (early.iter().chain(&also).copied().collect(), also)
                }
                None => (asked_spans(runs), Vec::new()),
            };
            #[cfg(feature = "diagnostics")]
            SPLIT[8].fetch_add(split.so_far(), Ordering::Relaxed);
            lap.stage(crate::prepsplit::stage::GATHER);
            stage.next("submit: asking the write watch");
            match beside.take().map(|(asking, _)| asking.end() && !redo) {
                Some(true) => {
                    BESIDE_USED.fetch_add(1, Ordering::Relaxed);
                    if ask_first {
                        crate::watch::ask_uncovered(&ranges);
                    } else {
                        crate::watch::ask_also(&also);
                    }
                }
                Some(false) => {
                    BESIDE_USED.fetch_add(1 << 32, Ordering::Relaxed);
                    crate::watch::ask_once(&ranges);
                }
                None => crate::watch::ask_once(&ranges),
            }
            lap.stage(crate::prepsplit::stage::ASK);
            #[cfg(feature = "diagnostics")]
            split.part(0);
            stage.next("submit: title bytes under flights' writes");
            // Behind flights: the title wrote memory that a flight's shaders
            // may write too, and this submission refreshes it. The flights
            // are settled, and the asking made again: the copy-back wrote
            // title memory, which other copies of it must see.
            if upcheck::on() {
                upcheck::order(runs);
                if behind {
                    upcheck::reads(runs);
                }
            }
            let stale = if behind { stale_under_flights(runs) } else { Vec::new() };
            if !stale.is_empty() {
                lap.stage(crate::prepsplit::stage::UNDER);
                let settling = std::time::Instant::now();
                self.settle_stale(&mut submitted, runs, stale, &ranges);
                settled += settling.elapsed();
                lap.beside(crate::prepsplit::beside::SETTLES);
            }
            // The plan holds only for the line it was made against, and
            // for writers the title did not write since: else decided
            // again, or the wait after all and the asking again (as for
            // `stale`).
            if let Some(plan) = from_writers.take() {
                lap.stage(crate::prepsplit::stage::UNDER);
                let settling = std::time::Instant::now();
                from_writers = self.from_writers_checked(&mut submitted, runs, &parts, &ranges, plan);
                // (Flights may have landed: title memory written.)
                if from_writers.is_none() {
                    crate::watch::ask_once(&ranges);
                }
                settled += settling.elapsed();
                lap.beside(crate::prepsplit::beside::SETTLES);
            }
        } else if behind && !stale_under_flights(runs).is_empty() {
            lap.stage(crate::prepsplit::stage::UNDER);
            let settling = std::time::Instant::now();
            self.settle(&mut submitted, WHY_STALE);
            settled += settling.elapsed();
            lap.beside(crate::prepsplit::beside::SETTLES);
        }
        lap.stage(crate::prepsplit::stage::UNDER);
        #[cfg(feature = "diagnostics")]
        split.part(1);
        // What flights in the air may write.
        let air = line().written.clone();
        stage.next("submit: refreshes ahead of writes");
        // After every wait of this submission (for writers, stale ranges, a
        // settle): what the refreshes leave alone is decided by the fence as
        // it is now, not as it was before those waits.
        if refresh_from_writers() || crate::shadow::any_ahead() {
            // SAFETY: our fence.
            fence_before_refreshes(unsafe { self.fence.GetCompletedValue() });
        }
        if under_others_counted() {
            hash_sent_under();
        }
        let mut _planned_ahead = PlannedAheadGuard::new(
            refresh_from_writers_mode() == 2,
            from_writers.as_ref().map(|p| p.0.as_slice()).unwrap_or(&[]),
        );
        lap.stage(crate::prepsplit::stage::AIR);
        if refresh_front() {
            batch.refresh_front(runs, &parts);
        } else if ahead_of_writes() {
            batch.refresh_ahead(runs, |list, i| own.as_ref().is_some_and(|own| own.takes(list, i)));
        }
        lap.stage(crate::prepsplit::stage::FRONT);
        stage.next("submit: the lists' steps");
        for (slot,list) in runs.iter().enumerate() {
            list.run_deferred(&mut batch, &air, |i| own.as_ref().is_some_and(|own| own.takes(list, i)));
            sr::director::warm_after_fills(list,runs,slot);
            if let Some(span)=strict_span.as_mut(){sr::must(span.after_deferred_before_prelude(list,&self.queue));}
            firsts.push(lists.len());
            if let Some(prelude) = list.prelude() {
                lists.push(Some(prelude));
            }
            lists.push(list.list.cast().ok());
        }
        lap.stage(crate::prepsplit::stage::STEPS);
        batch.fill();
        stage.next("submit: the last refreshes");
        batch.flush();
        if crate::replan::counting() {
            compare_stale_pieces();
        }
        crate::watch::ask_once_end();
        lap.stage(crate::prepsplit::stage::FLUSH);
        #[cfg(feature = "diagnostics")]
        split.part(2);
        stage.next("submit: snapshots");
        // The snapshots of the ranges shaders may write, if they were left
        // for now (`crate::shadow::wide_back`): the refreshes are done, the
        // lists have not gone to the card.
        {
            #[cfg(feature = "diagnostics")]
            let snapshots = std::time::Instant::now();
            crate::shadow::take_snapshots();
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::SnapshotUs, snapshots.elapsed().as_micros() as u64);
        }
        lap.stage(crate::prepsplit::stage::SNAPSHOTS);
        #[cfg(feature = "diagnostics")]
        split.part(3);
        stage.next("submit: copies in the card's memory");
        // Copies in the card's memory: what changed on their CPU side goes
        // up ahead of the lists, and a compare of what the shaders may
        // write follows them in the same submission.
        let flown = late && relay();
        // (Published: the thread that sends it waits, for the flights ahead.)
        if flown && !publish && self.card_results_low() {
            lap.stage(crate::prepsplit::stage::DECLARE);
            let settling = std::time::Instant::now();
            self.settle(&mut submitted, WHY_MOST);
            settled += settling.elapsed();
            lap.beside(crate::prepsplit::beside::SETTLES);
        }
        // What shaders may write through views they pick: last, so that no
        // refresh of this submission leaves it alone.
        crate::passframe::prepared(runs.iter().map(|l| &l.pass_note));
        let picked = crate::picked::declare(runs);
        for (shadow, at, len) in &picked.written {
            shadow.writing(*at, *len);
        }
        let declared = declared_writes(runs);
        lap.stage(crate::prepsplit::stage::DECLARE);
        // Published: what goes up is taken here, before the next
        // submission's steps and refreshes write the CPU sides; the list that
        // sends it is recorded by the thread that sends ([`split_send`]).
        let (card, take) = if publish {
            (None, self.card_take(&declared, &picked))
        } else {
            (self.card_before(&declared, &picked, flown), None)
        };
        lap.stage(crate::prepsplit::stage::CARD);
        // Behind the copies in the card's memory brought up to date, ahead
        // of the lists: the writers' bytes over what the refreshes sent.
        _planned_ahead.clear();
        let mut from_writers_list = None;
        if let Some(plan) = from_writers.take() {
            if publish {
                from_writers_list = self.record_from_writers(plan, *submitted + 1, this_submission, true);
            } else {
                self.send_from_writers(plan, *submitted + 1, this_submission);
            }
            if refresh_from_writers_mode() == 2 && late {
                let key = crate::passframe::key(crate::passframe::Kind::Ahead);
                crate::passframe::fired(crate::passframe::Kind::Ahead, crate::frame::current(), crate::passframe::line_frame());
                crate::shadow::record_ahead_frame(key, this_submission);
            }
        }
        lap.stage(crate::prepsplit::stage::WRITERS);
        // The sends are taken: from here on the references hold what the
        // copies in the lists put.
        for (shadow, at, bytes) in batch.placed.drain(..) {
            shadow.placed_copy(at, &bytes);
        }
        // A title list can leave a buffer promoted to COPY_DEST. Buffers
        // decay to COMMON between ExecuteCommandLists calls, so submit
        // the compare separately before signalling this submission's fence.
        #[cfg(feature="diagnostics")]
        let transfer=card.as_ref().and_then(|c|c.transfer.clone());
        let check = card.as_ref().and_then(|c| c.check.clone()).map(|list| [Some(list)]);
        lap.stage(crate::prepsplit::stage::PLACED);
        #[cfg(feature = "diagnostics")]
        split.part(4);
        if publish {
            // Its fence value now, under the lock: what is sent later, by
            // any thread, signals a higher one. The rest is the sender's
            // ([`Host::send_published`]).
            *submitted += 1;
            if refresh_from_writers_mode() == 2 && crate::shadow::any_ahead() {
                crate::shadow::extend_ahead_for_frame(crate::passframe::key(crate::passframe::Kind::Ahead), *submitted);
            }
            let back = crate::picked::with(declared, &picked.written);
            let mut texture_back_ranges = Vec::new();
            let backs = crate::perf::READBACK_PENDING.on();
            for list in runs {
                texture_back_ranges.extend(list.deferred().readback_ranges(backs));
            }
            let writes = runs.iter().flat_map(|l| l.deferred().writes.clone()).collect();
            SUBMISSION_US[0].fetch_add(started.elapsed().saturating_sub(settled).as_micros() as u64, Ordering::Relaxed);
            lap.stage(crate::prepsplit::stage::TAIL);
            lap.prepared();
            submitting(0, 0);
            #[cfg(feature = "diagnostics")]
            crate::copystat::submission_ends(lock);
            let handoff = Handoff {
                number: this_submission,
                fence: *submitted,
                lists,
                firsts,
                parts,
                take,
                from_writers: from_writers_list,
                flown,
                heaps: heaps_synced,
            };
            let sent = Sent {
                signalled_value: None,
                number: this_submission,
                card: None,
                back,
                own,
                texture_back_ranges,
                writes,
                handoff: Some(Box::new(handoff)),
            };
            working(was_working);
            lap.beside(crate::prepsplit::beside::SENDING);
            return Some((submitted, sent));
        }
        stage.next("submit: waiting for the heaps' records");
        {
            let _heaps = crate::prepsplit::sub(crate::prepsplit::sub::HEAPS_WAIT);
            drop(heaps_synced);
        }
        // The slots that waited for a texture's host copy, before the
        // lists that may read them run.
        {
            let _waiting = crate::prepsplit::sub(crate::prepsplit::sub::MAKE_WAITING);
            crate::descriptor::make_waiting();
        }
        #[cfg(feature = "diagnostics")]
        split.part(15);
        let prepared = std::time::Instant::now();
        lap.stage(crate::prepsplit::stage::TAIL);
        lap.prepared();
        stage.next("submit: sending");
        // When it runs on the card, for the timeline.
        #[cfg(feature = "diagnostics")]
        let stamp = stamps::take();
        #[cfg(feature = "diagnostics")]
        if let Some((ahead, behind)) = stamp.and_then(stamps::lists) {
            lists.insert(0, Some(ahead));
            lists.push(Some(behind));
            firsts.iter_mut().for_each(|first| *first += 1);
        }
        #[cfg(feature = "diagnostics")]
        let sending = crate::timeline::ticks();
        if late {
            *submitted += 1;
            #[cfg(feature = "diagnostics")]
            if let Some([front, behind]) = self.span_lists() {
                lists.insert(0, Some(front));
                lists.push(Some(behind));
                firsts.iter_mut().for_each(|first| *first += 1);
            }
            let cuts: Vec<usize> = parts.iter().filter_map(|&n| firsts.get(n).copied()).collect();
            // SAFETY: closed lists; the fence is ours.
            if let Some(span)=strict_span.as_mut(){sr::must(span.before_first_execute(&lists,*submitted));}
            let signalled = unsafe {
                let mut from = 0;
                for to in cuts.into_iter().chain([lists.len()]) {
                    #[cfg(feature="diagnostics")]
                    if crate::draw::native_trace::photo::active(){crate::draw::native_trace::photo::before_execute(self.queue.as_raw() as usize,*submitted,&lists[from..to]);}
                    self.queue.ExecuteCommandLists(&lists[from..to]);
                #[cfg(feature="diagnostics")]
                crate::instance_writer::transfer::bind(transfer.as_deref(),self.queue.as_raw()as usize,*submitted,&lists[from..to]);
                if crate::draw::native_camera_frame::active(){crate::draw::native_camera_frame::sent(&self.queue,&lists[from..to]);}
                crate::streamline::strict_router::director::sent(&self.queue,*submitted,&lists[from..to],from);
                    #[cfg(feature = "diagnostics")]
                    crate::draw::native_trace::sent(self.queue.as_raw() as usize,*submitted,&lists[from..to],from);
                    #[cfg(feature="diagnostics")]
                    if crate::draw::native_trace::motion::active(){crate::draw::native_trace::motion::queue(&self.fence,self.queue.as_raw() as usize,*submitted,&lists[from..to]);}
                    crate::draw::native_sr_encoder::sent(self.queue.as_raw() as usize,*submitted,&lists[from..to],from);
                    crate::draw::native_sr_encoder::fenced(&self.fence,self.queue.as_raw() as usize,*submitted,&lists[from..to]);
                    #[cfg(feature="diagnostics")]
                    if crate::draw::native_trace::photo::active(){crate::draw::native_trace::photo::queue(&self.fence,self.queue.as_raw() as usize,*submitted,&lists[from..to]);}
                    from = to;
                }
                if let Some(check) = &check {
                    self.queue.ExecuteCommandLists(check);
                }
                self.queue.Signal(&self.fence, *submitted)
            };
            if signalled.is_ok() && let Some(span) = strict_span.as_mut() {
                span.sent(&self.queue, *submitted);
            }
            awake::sent(&self.device);
            #[cfg(feature = "diagnostics")]
            crate::timeline::sent(sending, *submitted, stamp);
            self.card_sent();
            stage.next("submit: noting what is in the air");
            if let Err(e) = signalled {
                fail(format_args!("a submission sent ahead could not be followed by a signal ({e})"));
            }
            if refresh_from_writers_mode() == 2 && crate::shadow::any_ahead() {
                crate::shadow::extend_ahead_for_frame(crate::passframe::key(crate::passframe::Kind::Ahead), *submitted);
            }
            #[cfg(feature = "diagnostics")]
            split.part(5);
            let back = crate::picked::with(declared, &picked.written);
            let mut texture_back_ranges = Vec::new();
            let backs = crate::perf::READBACK_PENDING.on();
            for list in runs {
                texture_back_ranges.extend(list.deferred().readback_ranges(backs));
            }
            let writes = runs.iter().flat_map(|l| l.deferred().writes.clone()).collect();
            SUBMISSION_US[0].fetch_add((prepared - started).saturating_sub(settled).as_micros() as u64, Ordering::Relaxed);
            submitting(0, 0);
            #[cfg(feature = "diagnostics")]
            crate::copystat::submission_ends(lock);
            let sent = Sent {
                signalled_value: Some(*submitted),
                number: this_submission,
                card,
                back,
                own,
                texture_back_ranges,
                writes,
                handoff: None,
            };
            working(was_working);
            lap.beside(crate::prepsplit::beside::SENDING);
            return Some((submitted, sent));
        }
        // Diagnostics: each list on its own, timed (`VICTORY_GPU_TIMING`).
        #[cfg(feature = "diagnostics")]
        let groups: Vec<&[Option<ID3D12CommandList>]> = if timing() {
            firsts
                .iter()
                .zip(firsts.iter().skip(1).chain([&lists.len()]))
                .map(|(&a, &b)| &lists[a..b])
                .collect()
        } else {
            vec![&lists[..]]
        };
        #[cfg(not(feature = "diagnostics"))]
        let groups = [&lists[..]];
        submitting(2, runs.len());
        for (i, group) in groups.iter().enumerate() {
            *submitted += 1;
            let started = std::time::Instant::now();
            // SAFETY: closed lists; the fence and event are ours.
            unsafe {
                #[cfg(feature="diagnostics")]
                if crate::draw::native_trace::photo::active(){crate::draw::native_trace::photo::before_execute(self.queue.as_raw() as usize,*submitted,group);}
                self.queue.ExecuteCommandLists(group);
                #[cfg(feature="diagnostics")]
                crate::instance_writer::transfer::bind(transfer.as_deref(),self.queue.as_raw()as usize,*submitted,group);
                if crate::draw::native_camera_frame::active(){crate::draw::native_camera_frame::sent(&self.queue,group);}
                crate::streamline::strict_router::director::sent(&self.queue,*submitted,group,0);
                #[cfg(feature = "diagnostics")]
                crate::draw::native_trace::sent(self.queue.as_raw() as usize,*submitted,group,0);
                #[cfg(feature="diagnostics")]
                if crate::draw::native_trace::motion::active(){crate::draw::native_trace::motion::queue(&self.fence,self.queue.as_raw() as usize,*submitted,group);}
                crate::draw::native_sr_encoder::sent(self.queue.as_raw() as usize,*submitted,group,0);
                crate::draw::native_sr_encoder::fenced(&self.fence,self.queue.as_raw() as usize,*submitted,group);
                #[cfg(feature="diagnostics")]
                if crate::draw::native_trace::photo::active(){crate::draw::native_trace::photo::queue(&self.fence,self.queue.as_raw() as usize,*submitted,group);}
                if i + 1 == groups.len() && let Some(check) = &check {
                    self.queue.ExecuteCommandLists(check);
                }
                self.card_sent();
                let waited = self
                    .queue
                    .Signal(&self.fence, *submitted)
                    .and_then(|()| self.fence.SetEventOnCompletion(*submitted, self.event));
                #[cfg(feature = "diagnostics")]
                crate::timeline::sent(sending, *submitted, stamp);
                let mut wait_ok=false;
                match waited {
                    Ok(()) => {
                        working(false);
                        #[cfg(feature = "diagnostics")]
                        let _card = crate::timeline::card_wait(Some(*submitted));
                        wait_ok=WaitForSingleObject(self.event, INFINITE)==windows::Win32::Foundation::WAIT_OBJECT_0;
                        stood(started);
                        working(true);
                    }
                    Err(e) => tracing::warn!(error = %e, "host submission not waited for"),
                }
                if let Some((wanted,mark))=copy.as_mut(){
                    let count=group.iter().flatten().filter(|v|*v==*wanted).count();
                    // The actual Signal, wait-registration, and wait must all have succeeded.
                    // GetCompletedValue only corroborates that already-executed group's own fence.
                    mark.group(count,*submitted,wait_ok.then(||self.fence.GetCompletedValue()));
                }
            }
            // With timing on each group is one of `runs`: every
            // command's time on the card goes to the sums by pipeline.
            #[cfg(feature = "diagnostics")]
            if timing() {
                // SAFETY: a plain query.
                let frequency = unsafe { self.queue.GetTimestampFrequency() }.unwrap_or(1);
                for (ms, op) in runs[i].slowest(frequency, usize::MAX) {
                    crate::copystat::command_took(&op, ms);
                }
            }
            // A submission of one list was never named here (`groups.len()
            // > 1` was the test): the two 50 ms lists of the gameplay
            // frame, each a submission of its own, printed nothing.
            #[cfg(feature = "diagnostics")]
            if timing() && started.elapsed() > std::time::Duration::from_millis(50) {
                // SAFETY: a plain query.
                let frequency = unsafe { self.queue.GetTimestampFrequency() }.unwrap_or(1);
                let commands = runs[i].notes.lock().unwrap_or_else(|e| e.into_inner()).len();
                tracing::warn!(ms = started.elapsed().as_millis(), commands, "slow host list");
                for (ms, op) in runs[i].slowest(frequency, 6) {
                    tracing::warn!("slow list command, {ms:.1} ms: {op}");
                }
            }
            let _ = (i, started);
        }
        // (A synchronous submission: its wait for the card with it.)
        lap.beside(crate::prepsplit::beside::SENDING);
        let _ = &firsts;
        FINISHED.store(this_submission, Ordering::Release);
        bury(this_submission, burial::SUBMIT);
        let gpu = prepared.elapsed();
        SUBMISSION_US[0].fetch_add((prepared - started).as_micros() as u64, Ordering::Relaxed);
        SUBMISSION_US[1].fetch_add(gpu.as_micros() as u64, Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        crate::copystat::card_waited(gpu.as_micros() as u64, || {
            let pipelines: std::collections::BTreeSet<String> = runs
                .iter()
                .flat_map(|l| l.pipelines.lock().unwrap_or_else(|e| e.into_inner()).clone())
                .collect();
            let text = format!("{} lists, pipelines {pipelines:?}", runs.len());
            text.chars().take(1200).collect()
        });
        // The host resets a device whose submission runs for about 2 s.
        if gpu > std::time::Duration::from_millis(250) {
            let pipelines: std::collections::BTreeSet<String> = runs
                .iter()
                .flat_map(|l| l.pipelines.lock().unwrap_or_else(|e| e.into_inner()).clone())
                .collect();
            tracing::warn!(ms = gpu.as_millis(), lists = runs.len(), ?pipelines, "slow host submission");
        }
        // SAFETY: a plain query.
        if unsafe { self.device.GetDeviceRemovedReason() }.is_err() {
            fail(format_args!(
                "host GPU device removed after a submission of {} lists{}{}",
                runs.len(),
                self.removal_data(runs),
                last_notes(runs)
            ));
        }
        submitting(3, runs.len());
        stage.next("submit: copying back");
        // What shaders wrote goes back before the bottom-of-pipe writes,
        // which tell the title the GPU is done; each range once per
        // submission, however many dispatches declared it (the world's
        // passes declare the same big ranges dozens of times).
        let copying = std::time::Instant::now();
        // For copies in the card's memory the compare has run there: the
        // pieces that differ are fetched and merged.
        if let Some(card) = &card {
            self.card_back(card, &mut submitted, &mut std::collections::HashSet::new());
        }
        let back = crate::picked::with(declared, &picked.written);
        hand_back(&back);
        if let Some(card) = card {
            self.card_done(card);
        }
        #[cfg(feature = "diagnostics")]
        if !back.is_empty() {
            crate::copystat::add(crate::copystat::C::BackSubmissions, 1);
        }
        // Nothing of this submission goes back to the title: no range of
        // shader writes, no value written when it is done. The wait for
        // such a one is only for order and for what the card still holds.
        #[cfg(feature = "diagnostics")]
        if back.is_empty() && runs.iter().all(|l| l.deferred().writes.is_empty()) {
            use crate::copystat::{C, add};
            add(C::NothingBack, 1);
            add(C::NothingBackUs, gpu.as_micros() as u64);
        }
        COPY_BACK[0].fetch_add(copying.elapsed().as_micros() as u64, Ordering::Relaxed);
        // (`texback_dedupe`: not across a list whose values are written.)
        let plan = texback_plan(runs, |list| !list.deferred().writes.is_empty());
        for (n, list) in runs.iter().enumerate() {
            // Read backs first: a value written at the bottom of the pipe
            // may be what tells the title that they are there.
            read_backs_but(list, plan.as_ref().map_or(&[][..], |p| &p[n][..]));
            for &(at, what, bytes) in &list.deferred().writes {
                what.write(at as *mut u8, bytes);
            }
        }
        self.log_messages();
        submitting(0, 0);
        #[cfg(feature = "diagnostics")]
        crate::copystat::submission_ends(lock);
        // With the relay: nothing is in the air now, so no fetch still to
        // be merged is older than the sends to card copies so far, and
        // their notes can go.
        if relay() {
            crate::shadow::relay_fetched(*QUEUE_ORDER.lock().unwrap_or_else(|e| e.into_inner()));
        }
        working(was_working);
        None
    }

    /// With `VICTORY_D3D12_DRED`: the faulting address and the allocations
    /// it lies in (by the names we give them) or the title memory copy just
    /// below it; for each list that did not finish, the command it stopped
    /// at and what the draws and dispatches in flight there run (or, in
    /// lists that never started, the pipelines they bind).
    fn removal_data(&self, runs: &[&HostList]) -> String {
        let Ok(dred) = self.device.cast::<ID3D12DeviceRemovedExtendedData1>() else {
            return String::new();
        };
        let mut text = String::new();
        let mut fault_va = None;
        // SAFETY: the outputs are the runtime's, valid while the device
        // lives; nodes are walked as linked, histories have their counts.
        unsafe {
            if let Ok(fault) = dred.GetPageFaultAllocationOutput1()
                && fault.PageFaultVA != 0
            {
                let va = fault.PageFaultVA;
                fault_va = Some(va);
                text.push_str(&format!("; page fault at {va:#x}"));
                for (what, head) in [
                    ("inside", fault.pHeadExistingAllocationNode),
                    ("inside freed", fault.pHeadRecentFreedAllocationNode),
                ] {
                    let mut names = Vec::new();
                    let mut node = head;
                    while let Some(n) = node.as_ref()
                        && names.len() < 8
                    {
                        let name = if n.ObjectNameW.is_null() {
                            "unnamed".to_owned()
                        } else {
                            n.ObjectNameW.to_string().unwrap_or_default()
                        };
                        names.push(format!("{name} (type {})", n.AllocationType.0));
                        node = n.pNext;
                    }
                    if !names.is_empty() {
                        text.push_str(&format!("; {what} {names:?}"));
                    }
                }
                text.push_str(&crate::shadow::near(va));
                text.push_str(&crate::descriptor::host::near_heaps(va));
                #[cfg(feature = "diagnostics")]
                text.push_str(&crate::book::at_loss(va));
            }
            // The plain output: the extended one (with marker texts) came
            // back without stopped lists on this host.
            if dred_faults() {
                return text;
            }
            let crumbs = match dred.GetAutoBreadcrumbsOutput() {
                Ok(crumbs) => crumbs,
                Err(e) => {
                    text.push_str(&format!("; no breadcrumbs ({e})"));
                    return text;
                }
            };
            // Every list's progress (done/count), in the runtime's order.
            let mut progress = Vec::new();
            let mut node = crumbs.pHeadAutoBreadcrumbNode;
            while let Some(p) = node.as_ref() {
                let done = p.pLastBreadcrumbValue.as_ref().copied().unwrap_or(0);
                let ours = p.pCommandList.as_ref().map(|l| l.as_raw());
                let index = runs.iter().position(|r| Some(r.list.as_raw()) == ours);
                progress.push(format!("{done}/{} {index:?}", p.BreadcrumbCount));
                node = p.pNext;
            }
            text.push_str(&format!("; breadcrumbs (done/count, list) {progress:?}"));
            let mut plain = crumbs.pHeadAutoBreadcrumbNode;
            while let Some(p) = plain.as_ref() {
                let done = p.pLastBreadcrumbValue.as_ref().copied().unwrap_or(0);
                if done < p.BreadcrumbCount && !p.pCommandHistory.is_null() {
                    let history =
                        std::slice::from_raw_parts(p.pCommandHistory, p.BreadcrumbCount as usize);
                    text.push_str(&format!(
                        "; a list stopped at command {done} of {} (op {})",
                        p.BreadcrumbCount, history[done as usize].0
                    ));
                    let list = p.pCommandList.as_ref().map(|l| l.as_raw());
                    let run = runs.iter().find(|r| Some(r.list.as_raw()) == list);
                    let named = [
                        (!p.pCommandListDebugNameW.is_null()).then(|| p.pCommandListDebugNameW.to_string().unwrap_or_default()),
                        (!p.pCommandListDebugNameA.is_null()).then(|| {
                            std::ffi::CStr::from_ptr(p.pCommandListDebugNameA.cast()).to_string_lossy().into_owned()
                        }),
                    ]
                    .into_iter()
                    .flatten()
                    .next()
                    .unwrap_or_default();
                    text.push_str(&format!(" of \"{named}\""));
                    // Not one of the caller's: by the name.
                    #[cfg(feature = "diagnostics")]
                    let by_name = list_number(&named).and_then(|n| {
                        let all = LIST_NOTES.lock().unwrap_or_else(|e| e.into_inner());
                        all.get(&n).map(|(notes, pipelines, _)| (notes.upgrade(), pipelines.upgrade()))
                    });
                    #[cfg(feature = "diagnostics")]
                    let indirects = run.map(|r| r.indirects.clone()).or_else(|| {
                        let n = list_number(&named)?;
                        LIST_NOTES.lock().unwrap_or_else(|e| e.into_inner()).get(&n)?.2.upgrade()
                    });
                    #[cfg(not(feature = "diagnostics"))]
                    #[allow(clippy::type_complexity)]
                    let by_name: Option<(Option<()>, Option<std::sync::Arc<Mutex<std::collections::BTreeSet<String>>>>)> = None;
                    #[cfg(feature = "diagnostics")]
                    let noted = run.map(|r| r.notes.clone()).or_else(|| by_name.as_ref().and_then(|b| b.0.clone()));
                    let bound = run.map(|r| r.pipelines.clone()).or_else(|| by_name.as_ref().and_then(|b| b.1.clone()));
                    // The k-th marker command is the k-th note.
                    #[cfg(feature = "diagnostics")]
                    let markers: Vec<(u32, String)> = noted.map_or_else(Vec::new, |notes| {
                        let notes = notes.lock().unwrap_or_else(|e| e.into_inner());
                        history
                            .iter()
                            .enumerate()
                            .filter(|(_, op)| **op == D3D12_AUTO_BREADCRUMB_OP_SETMARKER)
                            .zip(notes.iter())
                            .map(|((at, _), (note, range))| {
                                let place = fault_va.zip(*range).map(|(va, r)| fault_in(va, r));
                                (at as u32, format!("{note}{}", place.unwrap_or_default()))
                            })
                            .collect()
                    });
                    #[cfg(not(feature = "diagnostics"))]
                    let markers: Vec<(u32, String)> = Vec::new();
                    #[cfg(not(feature = "diagnostics"))]
                    let _ = fault_va;
                    if done > 0 {
                        text.push_str(&in_flight(history, &markers, done as usize));
                    }
                    #[cfg(feature = "diagnostics")]
                    if let Some(indirects) = indirects {
                        text.push_str(&indirects_around(history, done as usize, &indirects));
                    }
                    // (Without markers a list that stopped midway says what
                    // it may have been at only by what it binds.)
                    if (done == 0 || markers.is_empty())
                        && let Some(bound) = bound
                    {
                        let pipelines = bound.lock().unwrap_or_else(|e| e.into_inner());
                        text.push_str(&format!(", its pipelines {pipelines:?}"));
                    }
                }
                plain = p.pNext;
            }
        }
        text
    }

    /// Moves the debug layer's messages into our log; returns the first
    /// error among them.
    pub(crate) fn log_messages(&self) -> Option<String> {
        let Some(queue) = &self.messages else {
            return None;
        };
        let mut first_error = None;
        // SAFETY: each message is read into a buffer of the size the queue
        // reports, then the queue is emptied.
        unsafe {
            for i in 0..queue.GetNumStoredMessages() {
                let mut size = 0;
                if queue.GetMessage(i, None, &mut size).is_err() || size == 0 {
                    continue;
                }
                let mut buffer = vec![0u64; size.div_ceil(8)];
                let message = buffer.as_mut_ptr().cast::<D3D12_MESSAGE>();
                if queue.GetMessage(i, Some(message), &mut size).is_ok() {
                    let m = &*message;
                    let text = std::slice::from_raw_parts(m.pDescription, m.DescriptionByteLength);
                    let text = String::from_utf8_lossy(text);
                    let text = text.trim_end_matches('\0');
                    tracing::warn!(id = m.ID.0, severity = m.Severity.0, "D3D12: {text}");
                    if m.Severity.0 <= D3D12_MESSAGE_SEVERITY_ERROR.0 && first_error.is_none() {
                        first_error = Some(text.to_owned());
                    }
                }
            }
            queue.ClearStoredMessages();
        }
        first_error
    }

    /// Interval (ms) before [`Host::present`] drains all flights for [`sweep`]
    /// when `late_free_present()` is active (`PR #340`: 15 s when unpressured,
    /// 1.5 s under memory pressure, or `VICTORY_SWEEP_EVERY_MS`).
    pub(crate) fn sweep_every_ms(pressured: bool) -> u64 {
        static OVERRIDE: OnceLock<Option<u64>> = OnceLock::new();
        let configured = *OVERRIDE.get_or_init(|| {
            std::env::var("VICTORY_SWEEP_EVERY_MS")
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|&v| v > 0)
        });
        configured.unwrap_or(if pressured { 1_500 } else { 15_000 })
    }

    /// A host render target view of `resource`, valid until it is recorded.
    pub(crate) fn rtv(
        &self,
        resource: Option<&ID3D12Resource>,
        desc: Option<&D3D12_RENDER_TARGET_VIEW_DESC>,
    ) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        let slot = self.next_rtv.fetch_add(1, Ordering::Relaxed) % RTV_RING;
        let handle = D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: self.rtv_cpu + (slot * self.rtv_size) as usize,
        };
        // SAFETY: a slot of our heap and a live resource, or none with a
        // description (a typed null view).
        unsafe {
            self.device
                .CreateRenderTargetView(resource, desc.map(|d| d as *const _), handle);
        }
        handle
    }

    /// A host depth view of `resource`, valid until it is recorded.
    pub(crate) fn dsv(
        &self,
        resource: &ID3D12Resource,
        desc: Option<&D3D12_DEPTH_STENCIL_VIEW_DESC>,
    ) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        let slot = self.next_dsv.fetch_add(1, Ordering::Relaxed) % RTV_RING;
        let handle = D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: self.dsv_cpu + (slot * self.dsv_size) as usize,
        };
        // SAFETY: a slot of our heap and a live resource.
        unsafe {
            self.device
                .CreateDepthStencilView(resource, desc.map(|d| d as *const _), handle);
        }
        handle
    }

    /// 1-descriptor shader-visible CBV/SRV/UAV fallback heap for directly-indexed root signatures.
    pub(crate) fn fallback_view_heap(&self) -> Option<&ID3D12DescriptorHeap> {
        self.fallback_view
            .get_or_init(|| {
                // SAFETY: plain 1-descriptor shader-visible heap + null SRV initialization.
                unsafe {
                    let heap: ID3D12DescriptorHeap = self
                        .device
                        .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                            NumDescriptors: 1,
                            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                            NodeMask: 0,
                        })
                        .ok()?;
                    let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                        Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT,
                        ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                            Buffer: D3D12_BUFFER_SRV::default(),
                        },
                    };
                    self.device.CreateShaderResourceView(
                        None,
                        Some(&desc),
                        heap.GetCPUDescriptorHandleForHeapStart(),
                    );
                    Some(heap)
                }
            })
            .as_ref()
    }

    /// 1-descriptor shader-visible Sampler fallback heap for directly-indexed root signatures.
    pub(crate) fn fallback_sampler_heap(&self) -> Option<&ID3D12DescriptorHeap> {
        self.fallback_sampler
            .get_or_init(|| {
                // SAFETY: plain 1-descriptor shader-visible sampler heap initialization.
                unsafe {
                    let heap: ID3D12DescriptorHeap = self
                        .device
                        .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                            Type: D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER,
                            NumDescriptors: 1,
                            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                            NodeMask: 0,
                        })
                        .ok()?;
                    let desc = D3D12_SAMPLER_DESC {
                        Filter: D3D12_FILTER_MIN_MAG_MIP_POINT,
                        AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                        AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                        MaxLOD: f32::MAX,
                        ..Default::default()
                    };
                    crate::pipeline::create_sampler(&self.device, &desc, heap.GetCPUDescriptorHandleForHeapStart());
                    Some(heap)
                }
            })
            .as_ref()
    }
}

impl HostList {
    /// The timestamp heap and its read-back buffer (diagnostics, timing on).
    #[cfg(feature = "diagnostics")]
    fn stamps(&self) -> Option<&(ID3D12QueryHeap, ID3D12Resource)> {
        if !timing() {
            return None;
        }
        self.stamps
            .get_or_init(|| {
                let device = &host()?.device;
                let mut heap: Option<ID3D12QueryHeap> = None;
                let mut back: Option<ID3D12Resource> = None;
                let readback = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: u64::from(STAMPS) * 8,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                };
                // SAFETY: plain object creation.
                unsafe {
                    device
                        .CreateQueryHeap(
                            &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: STAMPS, NodeMask: 0 },
                            &mut heap,
                        )
                        .ok()?;
                    device
                        .CreateCommittedResource(
                            &readback,
                            D3D12_HEAP_FLAG_NONE,
                            &desc,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            None,
                            &mut back,
                        )
                        .ok()?;
                }
                Some((heap?, back?))
            })
            .as_ref()
    }

    /// The noted commands that took longest on the GPU, longest first, as
    /// (milliseconds, text) (diagnostics, timing on, after the list ran).
    #[cfg(feature = "diagnostics")]
    fn slowest(&self, frequency: u64, n: usize) -> Vec<(f64, String)> {
        let notes = self.notes.lock().unwrap_or_else(|e| e.into_inner());
        let (Some((_, back)), count) = (self.stamps(), notes.len().min(STAMPS as usize - 1)) else {
            return Vec::new();
        };
        let mut data = std::ptr::null_mut();
        let range = D3D12_RANGE { Begin: 0, End: (count + 1) * 8 };
        // SAFETY: a read-back buffer the finished list resolved into.
        let stamps: Vec<u64> = unsafe {
            if back.Map(0, Some(&range), Some(&mut data)).is_err() {
                return Vec::new();
            }
            let s = std::slice::from_raw_parts(data.cast::<u64>(), count + 1).to_vec();
            back.Unmap(0, None);
            s
        };
        let mut times: Vec<(f64, String)> = (0..count)
            .map(|i| {
                let ticks = stamps[i + 1].saturating_sub(stamps[i]);
                (ticks as f64 * 1e3 / frequency.max(1) as f64, notes[i].0.chars().take(300).collect())
            })
            .collect();
        times.sort_by(|a, b| b.0.total_cmp(&a.0));
        times.truncate(n);
        times
    }

    pub(crate) fn close(&self) {
        let _closing = crate::timeline::span("closing a host list");
        self.twins_to_depth();
        self.textures_back();
        let scratch = self.indirect_args.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some((scratch, _)) = scratch {
            self.indirect_common(&scratch);
        }
        self.batches_common();
        self.card_budget_out();
        self.take_coming();
        self.close_constant_snapshots();
        #[cfg(feature = "diagnostics")]
        if let Some((heap, back)) = self.stamps() {
            let count = (self.notes.lock().unwrap_or_else(|e| e.into_inner()).len() as u32).min(STAMPS - 1);
            // SAFETY: an open list, our heap and read-back buffer.
            unsafe {
                self.list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, count);
                self.list.ResolveQueryData(heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, count + 1, back, 0);
            }
        }
        // SAFETY: our list.
        if let Err(e) = unsafe { self.list.Close() } {
            if let Some(h) = host() {
                crate::oomrec::state(h, crate::oomrec::StateKind::CloseFailed, Some(e.code().0));
            }
            fail(format_args!("{}", crate::oomrec::close_failed_text(e.code().0)));
        }
    }

    /// `work` finds, on a thread of ours, refreshes that belong at this
    /// place among the list's steps; they are there when the list is closed.
    pub(crate) fn refreshes_coming(&self, work: impl FnOnce() -> Vec<aside::Refresh> + Send + 'static) {
        self.take_coming();
        let at = self.deferred().copies.len();
        let coming = aside::begin(work);
        *self.coming.lock().unwrap_or_else(|e| e.into_inner()) = Some((at, coming));
    }

    /// The refreshes that were still to come are put among the steps.
    fn take_coming(&self) {
        let Some((at, coming)) = self.coming.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return;
        };
        let found = coming.wait();
        let mut deferred = self.deferred();
        let at = at.min(deferred.copies.len());
        deferred
            .copies
            .splice(at..at, found.into_iter().map(|(shadow, from, to)| Step::Refresh(shadow, from as usize, (to - from) as usize)));
    }

    /// Its submission has landed: the card read its scratch chunks for the last time, so
    /// the next lists may take them now ([`spare_what_fits`]) rather than at its reset,
    /// after the bury lag (a list held 4 MiB chunks all that time, 546 MB for 170 landed
    /// lists in avatarmanz's memory bench at only 8 lists a frame). Only with shared
    /// chunks ([`scratch_pool`]); `VICTORY_SCRATCH_AT_LANDING=0`: at the reset, as before.
    pub(crate) fn release_scratch(&self) {
        if !scratch_pool() || !scratch_at_landing() {
            return;
        }
        let mut scratch = self.scratch.lock().unwrap_or_else(|e| e.into_inner());
        (scratch.current, scratch.used) = (0, 0);
        let chunks = std::mem::take(&mut scratch.chunks);
        scratch.chunks = spare_what_fits(chunks);
    }

    /// Only after the list's last submission finished (every one is waited
    /// for).
    pub(crate) fn reset(&self) {
        self.sr_choice_generation.store(0,std::sync::atomic::Ordering::Release);
        if crate::streamline::strict_router::requested(){self.sr_mark.reset();}
        if crate::draw::native_camera_frame::active(){crate::draw::native_camera_frame::reset(self);}
        crate::draw::native_sr_encoder::reset(self);
        #[cfg(feature = "diagnostics")]
        crate::draw::native_trace::reset(self);
        self.changed_something();
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        let _resetting = crate::timeline::span("resetting a host list");
        self._alive.used();
        self.upscale.store(0, Ordering::Relaxed);
        self.hudless.store(0, Ordering::Relaxed);
        *self.coming.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.pass_note.clear();
        {
            self.deferred().clear_keep_capacity();
        }
        self.states.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.twins.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.twins_writing.store(false, Ordering::Relaxed);
        self.pipelines.lock().unwrap_or_else(|e| e.into_inner()).clear();
        #[cfg(feature = "diagnostics")]
        self.indirects.lock().unwrap_or_else(|e| e.into_inner()).clear();
        #[cfg(feature = "diagnostics")]
        self.notes.lock().unwrap_or_else(|e| e.into_inner()).clear();
        {
            let mut scratch = self.scratch.lock().unwrap_or_else(|e| e.into_inner());
            (scratch.current, scratch.used) = (0, 0);
            // Every submission of the list has run: nothing reads its
            // scratch memory any more, and the next list to ask takes it.
            if scratch_pool() {
                give_chunks(std::mem::take(&mut scratch.chunks).into_iter());
            }
        }
        // SAFETY: the list is not executing.
        let reset = unsafe {
            self.allocator
                .Reset()
                .and_then(|()| self.list.Reset(&self.allocator, None))
        };
        if let Err(e) = reset {
            fail(format_args!("a host command list did not reset ({e})"));
        }
        // Its prelude ran with that submission: idle, for any list
        // (`VICTORY_PRELUDE_POOL=1`; otherwise the list keeps its own).
        self.prelude.recycle(&prelude_pool::IDLE);
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::ResetNs, started.elapsed().as_nanos() as u64);
    }

    /// Something changed in this list that bringing a draw's textures and
    /// buffers up to date depends on: a texture's state, a twin, what was
    /// refreshed.
    pub(crate) fn changed_something(&self) {
        self.epoch.store(next_epoch(), Ordering::Relaxed);
    }

    /// See [`HostList::changed_something`].
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Relaxed)
    }

    /// Whether any deferred steps or texture state transitions have been
    /// recorded into this list since creation or its last [`HostList::reset`].
    pub(crate) fn has_recorded_work(&self) -> bool {
        !self.deferred().copies.is_empty()
            || !self.states.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// Moves a title texture's host copy to `wanted` (a host state) in this
    /// list: the host texture, the state it leaves and the (legal) state it
    /// takes, if that is a change: callers need not ask the driver for the
    /// texture's flags again (`legal_state`; after upstream PR #3258).
    /// The list's first use of a texture records nothing: its prelude brings
    /// the texture there at submission.
    pub(crate) fn transition(
        &self,
        resource: crate::object::This,
        wanted: u32,
    ) -> Option<(&'static ID3D12Resource, u32, u32)> {
        let copy = crate::resource::host_copy(resource)?;
        // SAFETY: as in `crate::resource::host_resource`; the list's states
        // hold the copy from here on.
        let texture: &'static ID3D12Resource = unsafe { &*std::ptr::from_ref(&copy.texture) };
        let wanted = legal_for(copy.flags(), wanted);
        let mut states = self.states.lock().unwrap_or_else(|e| e.into_inner());
        match states.entry(std::sync::Arc::as_ptr(&copy) as usize) {
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert((wanted, wanted, copy));
                self.changed_something();
                None
            }
            std::collections::hash_map::Entry::Occupied(mut o) => {
                let before = std::mem::replace(&mut o.get_mut().1, wanted);
                if before != wanted {
                    self.changed_something();
                }
                (before != wanted).then_some((texture, before, wanted))
            }
        }
    }

    #[cfg(feature="diagnostics")]
    pub(crate) fn t146_tracked_owner(&self,r:&ID3D12Resource)->Option<(std::sync::Arc<crate::resource::HostTexture>,D3D12_RESOURCE_STATES)>{
        let states=self.states.lock().ok()?;
        let mut rows=states.values().filter(|(_,_,copy)|&copy.texture==r);
        let (_,end,c)=rows.next()?;if rows.next().is_some() || c.tiled.is_some() || c.serial==0{return None}
        Some((c.clone(),D3D12_RESOURCE_STATES(*end as i32)))
    }
    #[cfg(feature="diagnostics")]
    pub(crate) fn motion_observer_state(&self,r:&ID3D12Resource)->Option<D3D12_RESOURCE_STATES>{
        let states=self.states.lock().ok()?;
        let mut matched=states.values().filter(|(_,_,c)|c.texture.as_raw()==r.as_raw());
        let (_,end,c)=matched.next()?;
        if matched.next().is_some() || !c.sr_dedicated() || c.base!=0 || c.tiled.is_some(){return None}
        Some(D3D12_RESOURCE_STATES(*end as i32))
    }
    /// No pointer conversion or made_copy lookup: the Arc came from a materialized
    /// physical descriptor, and its state must be tracked on this exact recording.
    pub(crate) fn native_sr_copy_state(&self, copy: &std::sync::Arc<crate::resource::HostTexture>)
        -> Option<D3D12_RESOURCE_STATES>
    {
        let states = self.states.lock().unwrap_or_else(|e| e.into_inner());
        let (_,end,retained) = states.get(&(std::sync::Arc::as_ptr(copy) as usize))?;
        std::sync::Arc::ptr_eq(retained,copy).then_some(D3D12_RESOURCE_STATES(*end as i32))
    }

    /// The state this list has title texture `resource`'s host copy in by
    /// now, if the list has used it; records and changes nothing.
    pub(crate) fn tracked_state(&self, resource: crate::object::This) -> Option<u32> {
        let copy = crate::resource::made_copy(resource)?;
        let states = self.states.lock().unwrap_or_else(|e| e.into_inner());
        states.get(&(std::sync::Arc::as_ptr(&copy) as usize)).map(|s| s.1)
    }

    /// Moves host texture `copy` to `wanted` (a host state) in this list,
    /// as [`HostList::transition`] does a title resource's host copy, and
    /// records the barrier: for textures that are not a title resource's
    /// host copy (colour twins) and for the copies between the two.
    pub(crate) fn settle(&self, copy: &std::sync::Arc<crate::resource::HostTexture>, wanted: u32) {
        let wanted = legal_for(copy.flags(), wanted);
        self.changed_something();
        let mut states = self.states.lock().unwrap_or_else(|e| e.into_inner());
        let before = match states.entry(std::sync::Arc::as_ptr(copy) as usize) {
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert((wanted, wanted, copy.clone()));
                None
            }
            std::collections::hash_map::Entry::Occupied(mut o) => {
                let before = std::mem::replace(&mut o.get_mut().1, wanted);
                (before != wanted).then_some(before)
            }
        };
        drop(states);
        if let Some(before) = before {
            let barrier = transition(
                &copy.texture,
                D3D12_RESOURCE_STATES(before as i32),
                D3D12_RESOURCE_STATES(wanted as i32),
            );
            // SAFETY: an open list and a live texture.
            unsafe { self.list.ResourceBarrier(&[barrier]) };
        }
    }

    /// A use of title texture `resource` about to be recorded, if it is a
    /// depth texture with a colour twin (false if it is not): of the twin
    /// (`colour`: unordered access) or of the depth texture (depth target,
    /// clear, shader read, copy, resolve), writing it or only reading. The
    /// side used is first brought up to date: by a copy recorded here if
    /// this list wrote the other side since, by the list's prelude if the
    /// list uses the side as it finds it. The twin is left in the
    /// unordered access state; the caller moves the depth texture to the
    /// state its use needs, as for any texture. A twin still ahead when the
    /// list closes is copied then (`twins_to_depth`).
    /// shortcut: every depth target bound for a draw counts as written
    /// (also when the draw only tests), and every unordered access view a
    /// shader names as written; views a shader picks from the heap by a
    /// computed index are not seen here at all.
    pub(crate) fn twin_use(
        &self,
        resource: crate::object::This,
        colour: bool,
        write: bool,
    ) -> bool {
        const UNORDERED_ACCESS: u32 = 0x8;
        // Asked for every texture a draw reads: most have no twin.
        let Some(twin) = crate::resource::twin(resource) else {
            return false;
        };
        let Some(depth) = crate::resource::host_copy(resource) else {
            return false;
        };
        let side = usize::from(colour);
        let mut twins = self.twins.lock().unwrap_or_else(|e| e.into_inner());
        let u = twins
            .entry(std::sync::Arc::as_ptr(&twin) as usize)
            .or_insert_with(|| TwinUse {
                depth: depth.clone(),
                twin: twin.clone(),
                needs: [false; 2],
                behind: [None; 2],
                writing: false,
                late: false,
            });
        let was = (u.needs, u.behind, u.writing);
        let copy = match u.behind[side] {
            Some(behind) => behind,
            None => {
                u.needs[side] = true;
                false
            }
        };
        u.behind[side] = Some(false);
        match (write, colour) {
            // Shaders write the twin when the draw or dispatch runs: what
            // the same one reads of the depth texture is prepared before
            // (`twins_written`).
            (true, true) => {
                u.writing = true;
                self.twins_writing.store(true, Ordering::Relaxed);
            }
            (true, false) => u.behind[1] = Some(true),
            (false, _) => {}
        }
        if was != (u.needs, u.behind, u.writing) || copy || colour {
            self.changed_something();
        }
        // shortcut: the depth plane's twin is not drawn into the plane
        // here: the pass sets a pipeline and a target of ours, which a list
        // still recording the title's commands cannot take. This use sees
        // the plane as it was; the pass runs when the list closes
        // (`twins_to_depth`). Counted.
        if copy && !colour && twin.plane.is_some() {
            u.late = true;
            crate::resource::PLANES[2].fetch_add(1, Ordering::Relaxed);
        }
        drop(twins);
        if copy {
            self.twin_copy(&depth, &twin, colour);
        } else if colour {
            self.settle(&twin.colour, UNORDERED_ACCESS);
        }
        // The depth plane's twin is written through unordered access too.
        if colour && let Some(plane) = &twin.plane {
            self.settle(plane, UNORDERED_ACCESS);
        }
        true
    }

    /// Records the pass that draws the twin of the depth plane of `depth`
    /// into the plane, if `twin` has one, with the moves to the states the
    /// pass needs; the twin is left in the unordered access state. Only
    /// for a list that records nothing of the title's afterwards
    /// (`record_plane_pass`).
    fn pass_plane(
        &self,
        depth: &std::sync::Arc<crate::resource::HostTexture>,
        twin: &crate::resource::Twin,
    ) {
        const UNORDERED_ACCESS: u32 = 0x8;
        const DEPTH_WRITE: u32 = 0x10;
        const PIXEL_SHADER_RESOURCE: u32 = 0x80;
        let Some(plane) = &twin.plane else { return };
        self.settle(depth, DEPTH_WRITE);
        self.settle(plane, PIXEL_SHADER_RESOURCE);
        record_plane_pass(&self.list, &depth.texture, &plane.texture);
        self.settle(plane, UNORDERED_ACCESS);
    }

    /// Records the copy of a depth texture into its colour twin (`colour`)
    /// or of the twin into the depth texture, with the moves to the copy
    /// states. The twin is left in the unordered access state.
    fn twin_copy(
        &self,
        depth: &std::sync::Arc<crate::resource::HostTexture>,
        twin: &crate::resource::Twin,
        colour: bool,
    ) {
        const UNORDERED_ACCESS: u32 = 0x8;
        const COPY_DEST: u32 = 0x400;
        const COPY_SOURCE: u32 = 0x800;
        let (from, to) = if colour {
            (depth, &twin.colour)
        } else {
            (&twin.colour, depth)
        };
        self.settle(from, COPY_SOURCE);
        self.settle(to, COPY_DEST);
        record_twin_copy(&self.list, &depth.texture, twin, colour);
        self.settle(&twin.colour, UNORDERED_ACCESS);
    }

    /// Before the list closes: the depth textures whose twins it wrote last
    /// are given what was written, and left readable by shaders. Shaders
    /// that pick a view from the heap by a computed index are not seen by
    /// `twin_use` and read the depth texture in lists that never name it
    /// (in a captured frame of the title no table names a shadow
    /// map for reading but the pass that fills the next one).
    fn twins_to_depth(&self) {
        const SHADER_RESOURCE: u32 = 0x40 | 0x80;
        let mut twins = self.twins.lock().unwrap_or_else(|e| e.into_inner());
        let written: Vec<_> = twins
            .values_mut()
            .filter(|u| u.behind[0] == Some(true) || u.late)
            .map(|u| {
                // Not copied again if the list copied since the last write
                // and only the depth plane's pass is left.
                let copy = u.behind[0] == Some(true);
                u.behind[0] = Some(false);
                u.late = false;
                (u.depth.clone(), u.twin.clone(), copy)
            })
            .collect();
        drop(twins);
        for (depth, twin, copy) in &written {
            if *copy {
                self.twin_copy(depth, twin, false);
            }
            // Nothing of the title's is recorded after this: the pass may
            // leave its own pipeline and target set.
            self.pass_plane(depth, twin);
            self.settle(depth, SHADER_RESOURCE);
        }
    }

    /// A draw or dispatch being prepared writes title texture `resource`
    /// through unordered access: if it is of a kind copied back
    /// ([`crate::texback`]), the list copies what the view with description
    /// `view` (none: the default view) exposes of it when it closes.
    pub(crate) fn texture_written(&self, resource: crate::object::This, view: Option<&[u32; 10]>) {
        if !crate::texback::wanted(resource) {
            return;
        }
        let mut deferred = self.deferred();
        if let Some(target) = deferred.back_wanted.iter_mut().find(|target| target.owner() == resource as usize) {
            target.include(view);
        } else if let Some(target) = crate::texback::Target::new(resource, view) {
            deferred.back_wanted.push(target);
        }
    }

    /// Before the list closes: the textures its shaders wrote that are copied
    /// back go into read-back buffers ([`crate::texback::record`]). Each
    /// texture is then put back in the state the list left it in, so the
    /// copy does not leave it in COPY_SOURCE for a later list that uses it
    /// without naming it (fxceless/victory-fork #1170).
    fn textures_back(&self) {
        const COPY_SOURCE: u32 = 0x800;
        let wanted = std::mem::take(&mut self.deferred().back_wanted)
            .into_iter()
            .filter(crate::texback::Target::can_tile);
        for target in wanted {
            let copy = target.copy.clone();
            // The state this list leaves, title barriers after the write
            // included.
            let last = self
                .states
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&(std::sync::Arc::as_ptr(&copy) as usize))
                .map(|(_, last, _)| *last);
            // A read state that includes COPY_SOURCE needs no barrier; on the
            // list's first use the prelude brings it there.
            let barrier = last.is_none_or(|state| state & COPY_SOURCE == 0);
            if barrier {
                self.settle(&copy, COPY_SOURCE);
            }
            let back = crate::texback::record(&self.list, target);
            if barrier && let Some(last) = last {
                self.settle(&copy, last);
            }
            if let Some(back) = back {
                self.deferred().texture_backs.push(back);
            }
        }
    }

    /// The draw or dispatch just prepared is recorded: the twins it writes
    /// now hold what their depth textures lack.
    pub(crate) fn twins_written(&self) {
        if !self.twins_writing.swap(false, Ordering::Relaxed) {
            return;
        }
        let mut twins = self.twins.lock().unwrap_or_else(|e| e.into_inner());
        for u in twins.values_mut().filter(|u| u.writing) {
            u.writing = false;
            u.behind[0] = Some(true);
            self.changed_something();
        }
    }

    /// At submission: the list that moves each texture this list uses from
    /// its real state to the one the list starts with; the textures' real
    /// states become those the list ends with. For depth textures with a
    /// colour twin it first copies the side the list uses as it finds it
    /// from the other, if a list submitted earlier left it behind.
    fn prelude(&self) -> Option<ID3D12CommandList> {
        const COPY_DEST: u32 = 0x400;
        const COPY_SOURCE: u32 = 0x800;
        let host_state = |state: u32| D3D12_RESOURCE_STATES(state as i32);
        let states = self.states.lock().unwrap_or_else(|e| e.into_inner());
        // The copies (depth texture, twin, whether into the twin); the
        // sides are then as this list leaves them.
        let mut syncs = Vec::new();
        let twins = self.twins.lock().unwrap_or_else(|e| e.into_inner());
        for u in twins.values() {
            let real = u.twin.behind.load(Ordering::Relaxed);
            let mut behind = [real & 1 != 0, real & 2 != 0];
            for side in [0, 1] {
                if u.needs[side] && behind[side] {
                    syncs.push((u.depth.clone(), u.twin.clone(), side == 1));
                    behind = [false; 2];
                }
            }
            let left = [0, 1].map(|side| u.behind[side].unwrap_or(behind[side]));
            let left = u32::from(left[0]) | (u32::from(left[1]) << 1);
            u.twin.behind.store(left, Ordering::Relaxed);
        }
        drop(twins);
        // A copy runs with its textures in the copy states: each moves
        // there from its real state, and from there to the state the list
        // starts with (back to its real state if the list does not use it).
        let mut to_copy = Vec::new();
        let mut barriers = Vec::new();
        let mut copying = std::collections::HashMap::new();
        for (depth, twin, colour) in &syncs {
            let (from, to) = if *colour {
                (depth, &twin.colour)
            } else {
                (&twin.colour, depth)
            };
            for (texture, state) in [(from, COPY_SOURCE), (to, COPY_DEST)] {
                let key = std::sync::Arc::as_ptr(texture) as usize;
                let real = texture.state.load(Ordering::Relaxed);
                copying.insert(key, state);
                if real != state {
                    to_copy.push(transition(
                        &texture.texture,
                        host_state(real),
                        host_state(state),
                    ));
                    if !states.contains_key(&key) {
                        barriers.push(transition(
                            &texture.texture,
                            host_state(state),
                            host_state(real),
                        ));
                    }
                }
            }
        }
        barriers.extend(states.iter().filter_map(|(key, (first, last, copy))| {
            let real = copy.state.swap(*last, Ordering::Relaxed);
            let real = copying.get(key).copied().unwrap_or(real);
            (real != *first)
                .then(|| transition(&copy.texture, host_state(real), host_state(*first)))
        }));
        if barriers.is_empty() && syncs.is_empty() {
            return None;
        }
        let record = |(allocator, list): &Prelude| -> windows::core::Result<Option<ID3D12CommandList>> {
            // SAFETY: the prelude is not executing (every submission is
            // waited for); the textures are live.
            unsafe {
                allocator.Reset().and_then(|()| {
                    list.Reset(allocator, None)?;
                    if !to_copy.is_empty() {
                        list.ResourceBarrier(&to_copy);
                    }
                    for (depth, twin, colour) in &syncs {
                        record_twin_copy(list, &depth.texture, twin, *colour);
                    }
                    if !barriers.is_empty() {
                        list.ResourceBarrier(&barriers);
                    }
                    list.Close()
                })?;
            }
            Ok(list.cast().ok())
        };
        // Out of memory for it (a 16 GB PC's spike: LOWRAM-3): what is idle
        // is given back and what landed freed, and it is tried again, at
        // most PRELUDE_TRIES times 16 ms apart; then this list runs without
        // it (its textures not moved to the states it starts with: a frame
        // that may look wrong, not the end of the run). The list itself
        // still runs: its steps were taken already (read-backs into title
        // memory among them).
        const PRELUDE_TRIES: u32 = 8;
        let mut last: Option<windows::core::Error> = None;
        for tries in 0..=PRELUDE_TRIES {
            match self.prelude.record(&prelude_pool::IDLE, record) {
                Some(Ok(list)) => {
                    if tries > 0 {
                        tracing::warn!(tries, frame = crate::frame::current(), "a state prelude made after a memory shortage");
                    }
                    return list;
                }
                Some(Err(e)) => last = Some(e),
                None => {}
            }
            let Some(h) = host() else { break };
            if tries == 0 {
                crate::oomrec::state(
                    h,
                    crate::oomrec::StateKind::PreludeFailed,
                    last.as_ref().map(|e| e.code().0).or(Some(crate::oomrec::E_OUTOFMEMORY)),
                );
            }
            if tries == PRELUDE_TRIES {
                break;
            }
            h.trim_shared(u64::MAX, None);
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        let dropped = crate::residency::LOW_RAM_COUNTS[4].fetch_add(1, Ordering::Relaxed) + 1;
        if dropped <= 20 || dropped.is_multiple_of(100) {
            let (physical, commit) = crate::residency::memory_status()
                .map_or((0, 0), |m| (m.ullAvailPhys >> 20, m.ullAvailPageFile >> 20));
            tracing::error!(
                dropped,
                frame = crate::frame::current(),
                physical_free_mb = physical,
                commit_left_mb = commit,
                error = %last.map_or_else(|| "no host list for a state prelude".to_string(), |e| e.to_string()),
                "state prelude dropped after {PRELUDE_TRIES} tries: the list runs without it (was the end of the run)"
            );
        }
        None
    }

    /// Notes what the command about to be recorded does, as a marker
    /// command whose text the list keeps (diagnostics, with device-removed
    /// data on): the report pairs the breadcrumbs' marker commands with the
    /// texts in order and names the commands a fault stopped among.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn note_op(&self, what: impl FnOnce() -> String) {
        self.note(what, None);
    }

    /// As [`HostList::note_op`], for a copy that reads the host GPU range
    /// `(address, bytes)`: the report places the faulting address in it.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn note_read(&self, what: impl FnOnce() -> String, range: (u64, u64)) {
        self.note(what, Some(range));
    }

    #[cfg(feature = "diagnostics")]
    fn note(&self, what: impl FnOnce() -> String, range: Option<(u64, u64)>) {
        if !dred_on() {
            crate::capture::op(std::ptr::from_ref(self) as usize, what);
            return;
        }
        {
            let started = std::time::Instant::now();
            let at = self.notes.lock().unwrap_or_else(|e| e.into_inner()).len() as u32;
            if let Some((heap, _)) = self.stamps() && at < STAMPS - 1 {
                // SAFETY: an open list and our query heap.
                unsafe { self.list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, at) };
            }
            let what = what();
            crate::capture::op(std::ptr::from_ref(self) as usize, || what.clone());
            let text: Vec<u16> = what.encode_utf16().chain([0]).collect();
            const UNICODE: u32 = 0;
            // SAFETY: an open list; the marker is copied when recorded.
            unsafe {
                self.list.SetMarker(UNICODE, Some(text.as_ptr().cast()), 2 * text.len() as u32)
            };
            self.notes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((what, range));
            crate::copystat::add(crate::copystat::C::NoteNs, started.elapsed().as_nanos() as u64);
        }
    }

    /// Whether nothing recorded since the list was opened does any work:
    /// no draw or dispatch (the first keeps its pipeline), no copy, clear,
    /// upload or resolve (they defer a step or move a texture's state), no
    /// bottom-of-pipe write. State set on the list does not count.
    pub(crate) fn sr_choice_id(&self)->u64{
      use std::sync::atomic::{Ordering,AtomicU64};
      static NEXT:AtomicU64=AtomicU64::new(1);
      let current=self.sr_choice_generation.load(Ordering::Acquire);if current!=0{return current}
      let n=NEXT.fetch_update(Ordering::AcqRel,Ordering::Acquire,|v|v.checked_add(1)).unwrap_or_else(|_|crate::streamline::strict_router::fatal("staged recording generation overflow"));
      self.sr_choice_generation.compare_exchange(0,n,Ordering::AcqRel,Ordering::Acquire).map_or_else(|old|old,|_|n)
    }
    // This closed SDK-only slot has no title commands. Reserve only the one shared
    // read needed by the built-in exposure routes. Its normal prelude may transition
    // the scene into read state; both choices leave that exact state for the suffix.
    pub(crate) fn plan_unsent_sr_scene(&self,copy:&std::sync::Arc<crate::resource::HostTexture>)->bool{
        if !self.untouched(){return false}
        let wanted=D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0 as u32;
        if legal_for(copy.flags(),wanted)!=wanted{return false}
        let mut s=self.states.lock().unwrap_or_else(|e|e.into_inner());
        if !s.is_empty(){return false}
        s.insert(std::sync::Arc::as_ptr(copy) as usize,(wanted,wanted,copy.clone()));
        self.changed_something();true
    }
    pub(crate) fn planned_sr_scene(&self,copy:&std::sync::Arc<crate::resource::HostTexture>)->bool{
        let wanted=D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0 as u32;
        let s=self.states.lock().unwrap_or_else(|e|e.into_inner());
        s.len()==1 && s.get(&(std::sync::Arc::as_ptr(copy) as usize)).is_some_and(|(first,last,owner)|
            *first==wanted && *last==wanted && std::sync::Arc::ptr_eq(owner,copy))
    }
    // Same list/allocator, before its sole Execute. Reopening does not reset the
    // allocator or discard the separate ordinary prelude already recorded for it.
    pub(crate) fn reopen_planned_sr_side(&self,copy:&std::sync::Arc<crate::resource::HostTexture>)->Result<(),String>{
        if !self.planned_sr_scene(copy){return Err("private side prelude changed".into())}
        unsafe{self.list.Reset(&self.allocator,None)}.map_err(|e|format!("planned side reset: {e}"))
    }
    pub(crate) fn untouched(&self) -> bool {
        {
            let deferred = self.deferred();
            if !(deferred.copies.is_empty()
                && deferred.uploads.is_empty()
                && deferred.kept.is_empty()
                && deferred.textures.is_empty()
                && deferred.writes.is_empty()
                && deferred.backs.is_empty()
                && deferred.texture_backs.is_empty())
            {
                return false;
            }
        }
        self.states.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
            && self.twins.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// Notes an indirect execution, while device-removed data is kept
    /// ([`indirects`]).
    #[cfg(feature = "diagnostics")]
    pub(crate) fn ran_indirect(&self, pipeline: usize, name: &str, kind: u32, count: u32, user: &[u32]) {
        if dred_on() || dred_light() {
            self.indirects.lock().unwrap_or_else(|e| e.into_inner()).note(pipeline, name, kind, count, user);
        }
    }

    /// Notes a pipeline the list binds.
    pub(crate) fn used_pipeline(&self, name: &str) {
        let mut pipelines = self.pipelines.lock().unwrap_or_else(|e| e.into_inner());
        if !pipelines.contains(name) {
            pipelines.insert(name.to_owned());
        }
    }

    /// The list binds a pipeline: it and its root signature are kept until
    /// the list is reset, and its name noted, the first time only (a kept
    /// pipeline's address names no other).
    pub(crate) fn bind_pipeline(&self, name: &str, pso: &ID3D12PipelineState, root: &ID3D12RootSignature) {
        {
            let mut deferred = self.deferred();
            if !deferred.bound.insert(pso.as_raw() as usize) {
                return;
            }
            deferred.kept.push(pso.clone().into());
            deferred.kept.push(root.clone().into());
        }
        self.used_pipeline(name);
    }

    fn deferred(&self) -> std::sync::MutexGuard<'_, Deferred> {
        self.deferred.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Copies `len` bytes from `src` to `dst` when the list is submitted.
    pub(crate) fn defer_copy(&self, dst: *mut u8, src: *const u8, len: usize) {
        let mut deferred = self.deferred();
        COPIES_JOINED[0].fetch_add(1, Ordering::Relaxed);
        // A copy that goes on where the one recorded just before it ended,
        // source and destination both: with `join_copies` the two are one
        // step.
        if let Some(Step::Copy(d, s, n)) = deferred.copies.last_mut()
            && continues((*d, *s, *n), (dst as usize, src as usize, len))
        {
            COPIES_JOINED[1].fetch_add(1, Ordering::Relaxed);
            if join_copies() {
                *n += len;
                return;
            }
        }
        deferred
            .copies
            .push(Step::Copy(dst as usize, src as usize, len));
        deferred.title_written(None);
        self.changed_something();
    }

    /// Copies `len` bytes of title memory at `src` into the list's upload
    /// memory at `dst` when the list is submitted.
    pub(crate) fn defer_fill(&self, dst: *mut u8, src: *const u8, len: usize) {
        self.deferred()
            .copies
            .push(Step::Fill(dst as usize, src as usize, len, None));
    }

    /// The host address of `len` bytes of scratch memory that hold the title
    /// memory at `src` as of the list's submission: one fill for every ask
    /// until the list next writes title memory.
    pub(crate) fn fill_scratch(&self, src: *const u8, len: u64) -> Option<u64> {
        let key = (src as usize, len as usize);
        let known = self.deferred().filled.get(&key).copied();
        if known.is_some() {
            return known;
        }
        let (gpu, to) = self.scratch(len)?;
        self.defer_fill(to, src, len as usize);
        self.deferred().filled.insert(key, gpu);
        Some(gpu)
    }

    pub(crate) fn native_frame_cpu_lane(&self)->bool{
        #[cfg(feature="diagnostics")]
        if crate::copystat::mode()!=0{return false}
        card_steps::stage()==0 && !wide_fills() && crate::safecopy::on()
    }
    #[cfg(feature="diagnostics")]
    pub(crate) fn camera_cpu_lane(&self)->bool{
        card_steps::stage()==0 && !wide_fills() && crate::copystat::mode()==0 && crate::safecopy::on()
    }

    /// As [`HostList::defer_fill`], for upload memory that only `slot` (a
    /// title heap's address, and the slot) shows.
    /// `scratch` and `gpu`: the upload memory's buffer and address, which the
    /// slot shows.
    pub(crate) fn defer_constants(
        &self,
        dst: *mut u8,
        src: *const u8,
        len: usize,
        slot: (usize, u32),
        scratch: &ID3D12Resource,
        gpu: u64,
    ) {
        let to = card_steps::FillTo::Slot(card_steps::SlotFill::new(slot.0, slot.1, scratch, gpu, len as u32));
        self.deferred().copies.push(Step::Fill(dst as usize, src as usize, len, Some(to)));
    }

    /// As [`HostList::defer_fill`], for the beginning of a buffer
    /// [`HostList::upload`] made.
    pub(crate) fn defer_fill_buffer(&self, buffer: &ID3D12Resource, dst: *mut u8, src: *const u8, len: usize) {
        let to = (card_steps::stage() > 1).then(|| card_steps::FillTo::Buffer(buffer.clone()));
        self.deferred().copies.push(Step::Fill(dst as usize, src as usize, len, to));
    }

    /// Brings `[address, address + len)` of a buffer's host copy up to date
    /// when the list is submitted (once per range until a title copy
    /// intervenes), keeping the copy alive until the list is reset.
    pub(crate) fn defer_refresh(
        &self,
        shadow: &std::sync::Arc<crate::shadow::Shadow>,
        address: usize,
        len: usize,
    ) {
        let mut deferred = self.deferred();
        let key = (std::sync::Arc::as_ptr(shadow) as usize, address, len);
        if deferred.refreshed.insert(key) {
            deferred
                .copies
                .push(Step::Refresh(shadow.clone(), address, len));
        }
    }

    /// Shaders of the list write `[address, address + len)` of a buffer's
    /// host copy: copied back into title memory once the list has run.
    /// Declared once until the list next writes title memory (but with
    /// `VICTORY_DECLARE_ONCE=0`): the dispatches of a frame declared the
    /// same ranges thousands of times, each a step of its own.
    pub(crate) fn defer_gpu_write(
        &self,
        shadow: &std::sync::Arc<crate::shadow::Shadow>,
        address: usize,
        len: usize,
    ) {
        let mut deferred = self.deferred();
        deferred.forget_placed_constants(address, len);
        let key = (std::sync::Arc::as_ptr(shadow) as usize, address, len);
        if deferred.gpu_written.insert(key) || !declare_once() {
            deferred.copies.push(Step::GpuWrite(shadow.clone(), address, len));
        }
    }

    /// A read back: once the list has run, `rows` rows of `row` bytes go
    /// from `buffer` (rows 256-byte pitched, see `PlacedFootprint::host_rows`)
    /// to title memory at `dst`, pitched `pitch`. The buffer lives until
    /// the list is reset.
    pub(crate) fn defer_read_back(&self, buffer: ID3D12Resource, dst: *mut u8, [row, rows, pitch]: [usize; 3]) {
        self.deferred().backs.push((buffer, dst as usize, [row, rows, pitch]));
    }

    /// Stores `what` (`bytes` of it) at `dst` once the list has run.
    pub(crate) fn defer_write(&self, dst: *mut u8, what: crate::queue::Written, bytes: usize) {
        self.deferred().writes.push((dst as usize, what, bytes));
    }

    /// A mapped upload buffer of `size` bytes, alive until the list is
    /// reset (reused from [`UPLOAD_POOL`] when `VICTORY_UPLOAD_POOL=1`).
    pub(crate) fn upload(&self, host: &Host, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
        // With [`card_steps`] the card may be the one that fills it.
        let shared = card_steps::stage() > 1;
        let (buffer, data, alloc) = take_upload(host, size, shared)?;
        self.deferred().hold_pooled_upload(buffer.clone(), data, alloc, shared);
        Some((buffer, data))
    }

    /// `len` bytes of upload memory (256-byte aligned) until the list is
    /// reset: the host GPU address and the CPU pointer.
    pub(crate) fn scratch(&self, len: u64) -> Option<(u64, *mut u8)> {
        let (buffer, at, data) = self.scratch_at(len)?;
        // SAFETY: a live buffer.
        Some((unsafe { buffer.GetGPUVirtualAddress() } + at, data))
    }

    /// [`HostList::scratch`] and the buffer it lies in, for a descriptor
    /// slot to hold: the slot outlives the list's use of it.
    pub(crate) fn scratch_held(&self, len: u64) -> Option<(ID3D12Resource, u64, *mut u8)> {
        let (buffer, at, data) = self.scratch_at(len)?;
        // SAFETY: a live buffer.
        let gpu = unsafe { buffer.GetGPUVirtualAddress() } + at;
        Some((buffer, gpu, data))
    }

    /// [`HostList::scratch`]: the buffer, the offset in it and the CPU
    /// pointer.
    fn scratch_at(&self, len: u64) -> Option<(ID3D12Resource, u64, *mut u8)> {
        let host = host()?;
        let mut s = self.scratch.lock().unwrap_or_else(|e| e.into_inner());
        let len = len.max(1).next_multiple_of(256);
        if len > SCRATCH_CHUNK {
            let (buffer, data) = host.upload_buffer(len)?;
            name(&buffer, || format!("list scratch {len:#x}"));
            self.deferred().hold_upload(buffer.clone(), len);
            return Some((buffer, 0, data));
        }
        // The chunk in use while `len` fits in what is left of it, else the
        // next one (a list's first chunk may be a small one).
        while s.current < s.chunks.len() && s.used + len > s.chunks[s.current].1 {
            (s.current, s.used) = (s.current + 1, 0);
        }
        if s.current == s.chunks.len() {
            let size = if scratch_pool() && s.chunks.is_empty() && len <= SCRATCH_FIRST {
                SCRATCH_FIRST
            } else {
                SCRATCH_CHUNK
            };
            let chunk = take_chunk(host, size)?;
            s.chunks.push((chunk, size));
            s.used = 0;
        }
        let (data, buffer) = (s.chunks[s.current].0.data, s.chunks[s.current].0.buffer.clone());
        let at = s.used;
        s.used += len;
        Some((buffer, at, (data + at as usize) as *mut u8))
    }

    /// The bytes of scratch chunks the list holds now (after a reset:
    /// none while lists share their chunks).
    pub(crate) fn scratch_kept(&self) -> u64 {
        let scratch = self.scratch.lock().unwrap_or_else(|e| e.into_inner());
        scratch.chunks.iter().map(|c| c.1).sum()
    }

    /// The host address of the list's indirect-work budget, zeroed at each
    /// submission of the list from the first use after a reset on.
    pub(crate) fn budget(&self) -> Option<u64> {
        let (buffer, data) = self
            .budget
            .get_or_init(|| {
                let (b, d) = host()?.shared_buffer(256)?;
                Some((b, d as usize))
            })
            .as_ref()?;
        let card = self.card_budget.get_or_init(|| self.make_card_budget()).as_ref();
        let mut deferred = self.deferred();
        if !deferred.budget_zeroed {
            deferred.budget_zeroed = true;
            // A0-RIGHT: the counts of the run before are those of its
            // slots; this recording counts (and zeroes its count words)
            // only if `a0_count` is on now.
            let a0_before = std::mem::take(&mut deferred.a0_slots);
            let a0 = crate::perf::a0_counting();
            deferred.a0_zeroed = a0;
            let at = *data;
            // SAFETY: the list's own mapped words, written before it runs.
            // The words after the budget hold what the clamp noted about the
            // list's last run (mesh dispatches: the largest group count
            // asked for, the groups asked in all; the records refused, the
            // largest cost; with the card's copy, as
            // the list's end copied them here): taken, then zeroed.
            let notes = Box::new(move || unsafe {
                let words = at as *mut u32;
                let (largest, all) = (words.add(1).read_volatile(), words.add(2).read_volatile());
                MESH_GROUPS[0].fetch_max(u64::from(largest), Ordering::Relaxed);
                MESH_GROUPS[1].fetch_add(u64::from(all), Ordering::Relaxed);
                let (refused, biggest) = (words.add(3).read_volatile(), words.add(4).read_volatile());
                BUDGET_NOTES[0].fetch_add(u64::from(refused), Ordering::Relaxed);
                BUDGET_NOTES[1].fetch_max(u64::from(biggest), Ordering::Relaxed);
                for k in 0..5 {
                    words.add(k).write_volatile(0);
                }
                if !a0_before.is_empty() || a0 {
                    let first = (crate::indirect::A0_ADDED / 4) as usize;
                    let end = (crate::indirect::A0_END / 4) as usize;
                    let counts: Vec<u32> = (0..end).map(|k| if k < first { 0 } else { words.add(k).read_volatile() }).collect();
                    crate::indirect::a0_note(&a0_before, &counts);
                    for k in first..end {
                        words.add(k).write_volatile(0);
                    }
                }
            });
            deferred.copies.push(Step::Host(notes, (0, 0)));
            drop(deferred);
            if let Some(card) = card {
                self.zero_card_budget(card, a0);
            }
        }
        // SAFETY: a live buffer.
        Some(unsafe { card.unwrap_or(buffer).GetGPUVirtualAddress() })
    }

    /// The budget's words in the card's own memory ([`card_budget`]), if
    /// the list can zero them itself (`WriteBufferImmediate`).
    fn make_card_budget(&self) -> Option<ID3D12Resource> {
        if !card_budget() {
            return None;
        }
        self.list.cast::<ID3D12GraphicsCommandList2>().ok()?;
        let buffer = host()?.uav_buffer(256)?;
        name(&buffer, || "indirect budget".to_owned());
        Some(buffer)
    }

    /// Records, before the list's first clamp, the zeroing of the card's
    /// copy of the budget: common, written as a copy, then left for
    /// unordered access until the list closes ([`HostList::card_budget_out`]).
    fn zero_card_budget(&self, card: &ID3D12Resource, a0: bool) {
        let Ok(list2) = self.list.cast::<ID3D12GraphicsCommandList2>() else {
            return;
        };
        // SAFETY: a live buffer.
        let at = unsafe { card.GetGPUVirtualAddress() };
        let mut zeros: Vec<D3D12_WRITEBUFFERIMMEDIATE_PARAMETER> = [0u64, 4, 8, 12, 16]
            .map(|offset| D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: at + offset, Value: 0 })
            .to_vec();
        // A0-RIGHT: the count words too, while `a0_count` counts.
        if a0 {
            zeros.extend(
                (crate::indirect::A0_ADDED..crate::indirect::A0_END)
                    .step_by(4)
                    .map(|offset| D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: at + u64::from(offset), Value: 0 }),
            );
        }
        // SAFETY: an open list; the buffer is the list's own and in the
        // common state at the start of every recording.
        unsafe {
            self.list.ResourceBarrier(&[transition(
                card,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )]);
            list2.WriteBufferImmediate(zeros.len() as u32, zeros.as_ptr(), None);
            self.list.ResourceBarrier(&[transition(
                card,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )]);
        }
    }

    /// Before the list closes, if this recording charged the card's copy
    /// of the budget: its notes on mesh records go to the mapped words
    /// (read at the next submission), and it goes back to common.
    fn card_budget_out(&self) {
        let (zeroed, a0) = {
            let d = self.deferred();
            (d.budget_zeroed, d.a0_zeroed)
        };
        if !zeroed {
            return;
        }
        // A0-RIGHT: with the counts of `a0_count` when this recording counted.
        let bytes = if a0 { u64::from(crate::indirect::A0_END) - 4 } else { 16 };
        let (Some(Some(card)), Some(Some((mapped, _)))) =
            (self.card_budget.get(), self.budget.get())
        else {
            return;
        };
        // SAFETY: an open list; both buffers are the list's own. The
        // mapped one is promoted from common to the copy destination.
        unsafe {
            self.list.ResourceBarrier(&[transition(
                card,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            self.list.CopyBufferRegion(mapped, 4, card, 4, bytes);
            self.list.ResourceBarrier(&[transition(
                card,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                D3D12_RESOURCE_STATE_COMMON,
            )]);
        }
    }

    /// A0-RIGHT: the count slot of the mesh pipeline `key` in this
    /// recording (`crate::indirect::mesh_flags`), 0 if the recording does
    /// not count (`a0_count` was off when it zeroed its budget) or has no
    /// budget. The budget is zeroed first, so the slots of the run before
    /// are taken before this one's are given out.
    pub(crate) fn a0_slot(&self, key: (u64, u64)) -> u32 {
        if self.budget().is_none() {
            return 0;
        }
        let mut d = self.deferred();
        if !d.a0_zeroed {
            return 0;
        }
        crate::indirect::a0_slot_in(&mut d.a0_slots, key)
    }

    /// A device-local unordered-access buffer of at least `size` bytes for
    /// clamped indirect arguments, reused across executions and resets of the
    /// list. Smaller buffers replaced mid-list stay alive until
    /// [`HostList::reset`].
    pub(crate) fn indirect_scratch(&self, size: u64) -> Option<ID3D12Resource> {
        let needed = size.max(64 << 10);
        let mut slot = self.indirect_args.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((buffer, cap)) = &*slot
            && *cap >= needed
        {
            return Some(buffer.clone());
        }
        let prev = slot.as_ref().map_or(0, |(_, cap)| *cap);
        let alloc = prev
            .saturating_mul(2)
            .max(needed)
            .next_multiple_of(64 << 10);
        let buffer = host()?.uav_buffer(alloc)?;
        name(&buffer, || format!("indirect arguments {alloc:#x}"));
        let old = slot.replace((buffer.clone(), alloc));
        drop(slot);
        if let Some((old_buf, _)) = old {
            // It ends the list common, as every scratch buffer does.
            self.indirect_common(&old_buf);
            self.keep(&old_buf);
        }
        Some(buffer)
    }

    /// Where the next batch of clamped records goes: a device-local buffer
    /// the list keeps from recording to recording, the batch's place in it
    /// and the state the buffer is in. Every batch of a recording has a place
    /// of its own: the executions before it may still read theirs.
    pub(crate) fn batch_place(&self) -> Option<(ID3D12Resource, u32, D3D12_RESOURCE_STATES)> {
        use crate::indirect::batch::{JOBS, SLOT};
        let mut args = self.batch_args.lock().unwrap_or_else(|e| e.into_inner());
        let (buffer, i) = ((args.1 / BATCHES) as usize, args.1 % BATCHES);
        if buffer == args.0.len() {
            let size = u64::from(BATCHES * JOBS * SLOT);
            let made = host()?.uav_buffer(size)?;
            name(&made, || format!("indirect batches {size:#x}"));
            args.0.push(made);
        }
        args.1 += 1;
        // (Its first batch finds it as the recording before left it:
        // `batches_common`.)
        let state = if i == 0 { D3D12_RESOURCE_STATE_COMMON } else { D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT };
        Some((args.0[buffer].clone(), i * JOBS * SLOT, state))
    }

    /// Before the list closes: the scratch buffers of the batched clamps go
    /// back to the common state, where the next recording expects them.
    fn batches_common(&self) {
        let mut args = self.batch_args.lock().unwrap_or_else(|e| e.into_inner());
        let used = std::mem::take(&mut args.1).div_ceil(BATCHES) as usize;
        let barriers: Vec<D3D12_RESOURCE_BARRIER> = args.0[..used]
            .iter()
            .map(|b| transition(b, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT, D3D12_RESOURCE_STATE_COMMON))
            .collect();
        if !barriers.is_empty() {
            // SAFETY: an open list and live buffers this recording left in
            // `INDIRECT_ARGUMENT`.
            unsafe { self.list.ResourceBarrier(&barriers) };
        }
    }

    /// Moves `scratch` back to the common state if a clamp left it readable
    /// as indirect arguments ([`HostList::indirect_readable`]): where the
    /// list's first clamp expects it. Done before the list closes and before
    /// a bigger scratch buffer replaces it: one barrier per list (where
    /// there was one per indirect execution), and the list ends as it
    /// begins however it is submitted.
    fn indirect_common(&self, scratch: &ID3D12Resource) {
        {
            let mut deferred = self.deferred();
            if deferred.indirect_readable != scratch.as_raw() as usize {
                return;
            }
            deferred.indirect_readable = 0;
        }
        let barrier = transition(
            scratch,
            D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT,
            D3D12_RESOURCE_STATE_COMMON,
        );
        // SAFETY: an open list and a live buffer this recording left in
        // `INDIRECT_ARGUMENT`.
        unsafe { self.list.ResourceBarrier(&[barrier]) };
    }

    /// The state the list's indirect scratch buffer `scratch` is in at this
    /// point of the recording: indirect arguments if a clamp in this
    /// recording left it so ([`HostList::indirect_readable`]), otherwise
    /// common: the state a buffer is made in, and the one a recording
    /// leaves it in when it closes or replaces it ([`HostList::indirect_common`]).
    pub(crate) fn indirect_state(&self, scratch: &ID3D12Resource) -> D3D12_RESOURCE_STATES {
        if self.deferred().indirect_readable == scratch.as_raw() as usize {
            D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT
        } else {
            D3D12_RESOURCE_STATE_COMMON
        }
    }

    /// A clamp recorded in this list left `scratch` readable as indirect
    /// arguments. It stays so for every execution that reads it, until the
    /// next clamp moves it back to unordered access.
    pub(crate) fn indirect_readable(&self, scratch: &ID3D12Resource) {
        self.deferred().indirect_readable = scratch.as_raw() as usize;
    }

    /// Keeps `object` alive until the list is reset.
    ///
    /// Once per object until the reset (UP PR #3379, 9e13b518): per-draw
    /// binds of the same descriptor heaps took a QueryInterface, an AddRef,
    /// a slot of `kept` and a Release at the reset each. The object lives as
    /// long either way. `VICTORY_CPU2_KEEP_ONCE=0` keeps it every time, as
    /// before.
    pub(crate) fn keep(&self, object: &impl Interface) {
        static ONCE: OnceLock<bool> = OnceLock::new();
        self.keep_as(object, *ONCE.get_or_init(|| std::env::var("VICTORY_CPU2_KEEP_ONCE").map_or(true, |v| v.trim() != "0")));
    }

    /// [`HostList::keep`], once per object (`once`) or every time.
    fn keep_as(&self, object: &impl Interface, once: bool) {
        let raw = object.as_raw() as usize;
        let mut deferred = self.deferred();
        if once && deferred.kept_once.contains(&raw) {
            return;
        }
        if let Ok(object) = object.cast::<windows::core::IUnknown>() {
            deferred.kept.push(object);
            if once {
                deferred.kept_once.insert(raw);
            }
        }
    }

    /// Whether this is the first time since the reset that the list asks
    /// about `key` (a texture to bring up to date).
    pub(crate) fn first_use(&self, key: usize) -> bool {
        self.deferred().textures.insert(key)
    }

    /// Whether `key` was asked about ([`HostList::first_use`]) since the
    /// reset.
    pub(crate) fn used(&self, key: usize) -> bool {
        self.deferred().textures.contains(&key)
    }

    /// The list recorded upscaling `id` (`crate::streamline`).
    pub(crate) fn mark_upscale(&self, id: u64) {
        self.upscale.store(id, Ordering::Relaxed);
    }

    /// The upscaling the list recorded, taken (0 for none).
    pub(crate) fn take_upscale(&self) -> u64 {
        self.upscale.swap(0, Ordering::Relaxed)
    }

    /// The list recorded copy `id` of the colour without the interface
    /// (`crate::streamline`, frame generation).
    pub(crate) fn mark_hudless(&self, id: u64) {
        self.hudless.store(id, Ordering::Relaxed);
    }

    /// The copy the list recorded (0 for none).
    pub(crate) fn hudless(&self) -> u64 {
        self.hudless.load(Ordering::Relaxed)
    }

    /// As [`HostList::hudless`], taken.
    pub(crate) fn take_hudless(&self) -> u64 {
        self.hudless.swap(0, Ordering::Relaxed)
    }

    /// Runs `work` when the list is submitted, in order with its copies.
    /// `work` may write title memory (refreshes after it copy again).
    pub(crate) fn defer(&self, work: impl Fn() + Send + 'static) {
        let mut deferred = self.deferred();
        deferred.copies.push(Step::Run(Box::new(work)));
        deferred.title_written(None);
        drop(deferred);
        self.changed_something();
    }

    /// As [`HostList::defer`], for work that writes only host memory.
    pub(crate) fn defer_host(&self, work: impl Fn() + Send + 'static) {
        self.deferred().copies.push(Step::Host(Box::new(work), (0, 0)));
    }

    /// As [`HostList::defer_host`], for work that reads `len` bytes of title
    /// memory at `from`.
    pub(crate) fn defer_host_read(&self, from: usize, len: usize, work: impl Fn() + Send + 'static) {
        self.deferred().copies.push(Step::Host(Box::new(work), (from, from + len)));
    }

    /// Brings a texture's staging buffer up to date when the list is
    /// submitted, keeping it alive until the list is reset.
    pub(crate) fn defer_texture(&self, staging: std::sync::Arc<crate::texture::Staging>) {
        self.deferred().copies.push(Step::Texture(staging));
    }

    /// A copy source owned exclusively by this list until reset after its
    /// last execution. A different list can prepare its movie plane concurrently.
    pub(crate) fn plane_upload(
        &self,
        size: u64,
        read: (usize, usize),
        fill: impl Fn(usize) + Send + 'static,
    ) -> Option<ID3D12Resource> {
        let chunk = take_chunk(host()?, size)?;
        let source = chunk.buffer.clone();
        let destination = chunk.data;
        let mut deferred = self.deferred();
        deferred.plane_uploads.push((chunk, size));
        deferred.copies.push(Step::Plane(read, Box::new(move || fill(destination))));
        Some(source)
    }

    /// Runs the list's submission-time steps; refreshes go into `batch`
    /// (the title's big buffers, a 174 MB one among them, are read by most
    /// lists of a submission, through many ranges). Copies and fills that
    /// `taken` names (by their place) are left out: they are done on the
    /// card ([`card_steps`]).
    fn run_deferred(&self, batch: &mut Batch, air: &[(usize, usize)], taken: impl Fn(usize) -> bool) {
        #[cfg(feature = "diagnostics")]
        use crate::copystat::{C, add};
        // The time and the bytes of the copies and fills, some 13,000 a
        // frame between 20,000 refreshes: summed here and added once.
        let (mut us, mut bytes) = (std::time::Duration::ZERO, 0u64);
        #[cfg(feature = "diagnostics")]
        let (mut copies, mut refreshes, mut refreshed) = (0u64, 0u64, 0u64);
        // `prep_split`: the steps counted by kind (timed at 2).
        let mut kinds = crate::prepsplit::Steps::begin();
        // `stretch_route` L: the submission's, while the switch is on.
        let route = if crate::stretchroute::on() { crate::stretchroute::snapshot() } else { None };
        let gave = |kind: u8, reader: u64, from: usize, len: usize| {
            if let Some(snap) = &route {
                crate::stretchroute::gave_in(snap, kind, reader, from, from.saturating_add(len), 0, crate::stretchroute::Src::Title);
            }
        };
        for (i, step) in self.deferred().copies.iter().enumerate() {
            if matches!(step, Step::Copy(..) | Step::Fill(..)) && taken(i) {
                continue;
            }
            kinds.step(step.kind());
            let (started, copied) = match step {
                &Step::Copy(dst, src, len) => {
                    gave(crate::stretchroute::COPY, 0, src, len);
                    let started = std::time::Instant::now();
                    #[cfg(feature = "diagnostics")]
                    {
                        copies += 1;
                    }
                    {
                        let _flushed = crate::prepsplit::sub(crate::prepsplit::sub::WRITTEN_AT);
                        if crate::perf::WRITTEN_AT.on() {
                            batch.title_written_at(dst, len);
                        } else {
                            batch.fill();
                            batch.title_wrote(dst, len, crate::perf::KEEP_AHEAD.on());
                        }
                    }
                    copy_mapped(dst as *mut u8, src as *const u8, len, true);
                    // With the submission's one asking: the journal learns it.
                    crate::watch::wrote(dst, len);
                    // What the card holds there may be another value although
                    // ours did not change.
                    if send::own() {
                        crate::shadow::send_copied(dst, len);
                    }
                    (started, len)
                }
                Step::Fill(dst, src, len, to) => {
                    let (dst, src, len) = (*dst, *src, *len);
                    gave(crate::stretchroute::CPU_FILL, 0, src, len);
                    #[cfg(feature = "diagnostics")]
                    {
                        copies += 1;
                    }
                    // A slot that a fill done on the card made show a buffer
                    // of ours, for this list run again.
                    if let Some(card_steps::FillTo::Slot(slot)) = to {
                        slot.on_cpu();
                    }
                    if wide_fills() {
                        batch.push_fill(dst, src, len);
                        bytes += len as u64;
                        continue;
                    }
                    let started = std::time::Instant::now();
                    let _whole=copy_mapped_receipt(dst as *mut u8, src as *const u8, len, false);
                    #[cfg(feature="diagnostics")]
                    if len==208 && crate::draw::native_trace::motion::active() && self.camera_cpu_lane() && let Some(card_steps::FillTo::Slot(slot))=to{slot.motion_fill(self,dst,len,_whole);}
                    if crate::draw::native_sr_encoder::on() && (84..=65536).contains(&len) && self.native_frame_cpu_lane() && let Some(card_steps::FillTo::Slot(slot))=to{slot.lux_fill(self,dst,len,_whole);}
                    if matches!(len,480|208) && crate::draw::native_camera_frame::active() && self.native_frame_cpu_lane() && let Some(card_steps::FillTo::Slot(slot))=to{slot.frame_fill(self,dst,len,_whole);}
                    #[cfg(feature="diagnostics")]
                    if len==480 && crate::draw::native_trace::camera::active() && self.camera_cpu_lane() && let Some(card_steps::FillTo::Slot(slot))=to {
                        slot.camera_fill(self,dst,len,_whole);
                    }
                    (started, len)
                }
                Step::Placed(p) => {
                    let started = std::time::Instant::now();
                    let free = !touches(air, p.src, p.src + p.len) && !touches(air, p.dst, p.dst + p.len);
                    // (Its source is read out of title memory below.)
                    if free || p.reads_upload() {
                        gave(crate::stretchroute::PLACED, p.shadow.id(), p.src, p.len);
                    }
                    // (Not free: title memory is not written, and what the
                    // fills read stays; only the old path does them here.)
                    {
                        let _flushed = crate::prepsplit::sub(crate::prepsplit::sub::WRITTEN_AT);
                        if crate::perf::WRITTEN_AT.on() {
                            if free {
                                batch.title_written_at(p.dst, p.len);
                            }
                        } else {
                            batch.fill();
                            if free {
                                batch.title_wrote(p.dst, p.len, crate::perf::KEEP_AHEAD.on());
                            }
                        }
                    }
                    if let Some(bytes) = p.prepare(free) {
                        batch.placed.push((p.shadow.clone(), p.dst, bytes));
                    }
                    (started, p.len)
                }
                Step::Refresh(shadow, address, len) => {
                    #[cfg(feature = "diagnostics")]
                    {
                        refreshes += 1;
                        refreshed += *len as u64;
                    }
                    if let Some(snap) = &route {
                        shadow.stretch_refresh(snap, *address, *len);
                    }
                    batch.add(shadow, *address, *len);
                    continue;
                }
                Step::Run(work) | Step::Host(work, _) => {
                    // (A step that writes title memory: what is pending is
                    // done first, as for our copies.)
                    let flushed = matches!(step, Step::Run(_)).then(|| crate::prepsplit::sub(crate::prepsplit::sub::WRITTEN_AT));
                    batch.fill();
                    #[cfg(feature = "diagnostics")]
                    let started = std::time::Instant::now();
                    if matches!(step, Step::Run(_)) {
                        batch.title_written();
                        drop(flushed);
                    } else if !batch.due.is_empty() && checks_before_host() {
                        // Host callbacks can use a check's result: levels on
                        // demand read the levels it detiled, `note_held` what
                        // the buffer holds ([`checks_before_host`]).
                        batch.refresh_textures();
                    }
                    let _step = crate::timeline::span("a step of ours");
                    work();
                    // It wrote title memory, where is not known here: the
                    // submission's one asking ends, later refreshes ask anew.
                    if matches!(step, Step::Run(_)) {
                        crate::watch::ask_once_end();
                    }
                    #[cfg(feature = "diagnostics")]
                    {
                        add(C::Runs, 1);
                        add(C::RunUs, started.elapsed().as_micros() as u64);
                    }
                    continue;
                }
                Step::GpuWrite(shadow, address, len) => {
                    // The shaders start from the title's data: this copy's
                    // pending refresh first. The other copies' wait for
                    // the next flush of all (flushing all of them at every
                    // range a dispatch writes made thousands of write-watch
                    // askings a frame).
                    batch.flush_one(shadow);
                    if crate::shadow::batch_dedup()
                        && !batch.gpu_writes_seen.insert((std::sync::Arc::as_ptr(shadow) as usize, *address, *len))
                    {
                        continue;
                    }
                    #[cfg(feature = "diagnostics")]
                    let snapshot = std::time::Instant::now();
                    shadow.writing(*address, *len);
                    #[cfg(feature = "diagnostics")]
                    {
                        add(C::GpuWrites, 1);
                        add(C::SnapshotUs, snapshot.elapsed().as_micros() as u64);
                    }
                    continue;
                }
                Step::Texture(staging) => {
                    if batch.texture_due_at(staging, staging.memory()) {
                        batch.push_due(staging.clone());
                        if !wide_textures() {
                            batch.refresh_textures();
                        }
                    }
                    continue;
                }
                Step::Plane((_, len), fill) => {
                    let started = std::time::Instant::now();
                    fill();
                    PREPARING[2].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
                    PREPARING[3].fetch_add(*len as u64, Ordering::Relaxed);
                    continue;
                }
            };
            us += started.elapsed();
            bytes += copied as u64;
        }
        PREPARING[0].fetch_add(us.as_micros() as u64, Ordering::Relaxed);
        PREPARING[1].fetch_add(bytes, Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        {
            add(C::Copies, copies);
            add(C::CopyBytes, bytes);
            add(C::Refreshes, refreshes);
            add(C::RefreshBytes, refreshed);
            SPLIT[7].fetch_add(us.as_nanos() as u64, Ordering::Relaxed);
        }
    }
}
