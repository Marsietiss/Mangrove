use super::*;

fn matched_waits(by: &[CopyWrites], list: &HostList, own: Option<&Taken>) -> Vec<Refreshed> {
    let mut reads = Vec::new();
    fill_copy::collect_steps(
        &list.deferred().copies,
        |i| own.is_some_and(|o| o.takes(list, i)),
        |_, at, len| fill_is_titles(at, len),
        &mut reads,
    );
    fill_copy::Snapshot::new(by, true).matching_reads(reads)
}

#[test]
fn fill_on_card_only_broadens_eligible_sources() {
    let wide = [(0x10000, 0x20000)];
    let narrow = [(0x18000, 0x19000)];
    let off = PlanningWrites::new(&narrow, &wide, false, 1, 1);
    let on = PlanningWrites::new(&narrow, &wide, true, 1, 1);
    let (cold, hot) = (0x12000, 0x18000);
    assert!(!off.fill_asked(true, cold, 16));
    assert!(off.fill_asked(true, hot, 16));
    assert!(on.fill_asked(true, cold, 16));
    assert!(!on.fill_asked(false, cold, 16), "root scratch still uses narrow writes");
    assert!(on.fill_asked(false, hot, 16));
    assert!(on.copy_asked(2, 0x30000, cold, 16));
    assert!(!on.copy_asked(1, 0x30000, cold, 16));
    assert!(!on.copy_asked(2, cold, 0x30000, 16), "destination still uses narrow writes");
}

#[test]
fn fill_on_card_queued_writer_supplies_bytes_and_refused_reads_still_wait() {
    const CHILD: &str = "VICTORY_TEST_FILL_ON_CARD_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let name = concat!(module_path!(), "::fill_on_card_queued_writer_supplies_bytes_and_refused_reads_still_wait");
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name.trim_start_matches("victory_gpu::"), "--nocapture"])
            .env(CHILD, "1")
            .env_remove("VICTORY_FILL_ON_CARD")
            .env_remove("VICTORY_GPU_TIMING")
            .env("VICTORY_LATE_WAIT", "3")
            .env("VICTORY_RELAY", "2")
            .env("VICTORY_REFRESH_FROM_WRITERS", "1")
            .env("VICTORY_CARD_FILL_COPY", "1")
            .env("VICTORY_CARD_STEPS", "2")
            .env("VICTORY_LAZY_NARROW", "1")
            .env("VICTORY_LAZY_COMPARE_MB", "1")
            .env("VICTORY_FILL_TITLE", "0")
            .env("VICTORY_CARD_FILLS_ON_CPU", "0")
            .env("VICTORY_CARD_FILL_CHECK", "0")
            .output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && stdout.contains("1 passed;"), "{stdout}{}", String::from_utf8_lossy(&out.stderr));
        return;
    }

    let flip = |value| modmenu::apply(modmenu::parse_change("fill_on_card", value).unwrap()).unwrap();
    let host = host().expect("D3D12 host");
    let mut tail = host.submitted.lock().unwrap();
    let title = vec![0x11u8; 0x10000];
    let heap = title.as_ptr() as usize;
    let src = heap + 0x200;
    let shadow = crate::shadow::hazard_test_shadow(host, heap as u64, title.len() as u64);
    let by = [CopyWrites { copy: shadow.id(), span: (heap as u64, title.len() as u64), ranges: vec![(heap, heap + title.len())] }];
    let (upload, data) = host.upload_buffer(512).unwrap();
    let target = host.uav_buffer(512).unwrap();
    let target2 = host.uav_buffer(512).unwrap();
    let readback = host.read_back_buffer(1024).unwrap();
    let writer = host.new_list().unwrap();
    let list = host.new_list().unwrap();
    let src2 = heap + 0x800;
    list.deferred().copies.push(Step::Fill(0, src, 480, Some(FillTo::Buffer(target.clone()))));
    list.deferred().copies.push(Step::Fill(0, src2, 480, Some(FillTo::Buffer(target2.clone()))));
    // Two steps reading the same range: taking the first must not drop the
    // CPU-only fill's wait. Its bytes may actually have been changed.
    list.deferred().copies.push(Step::Fill(0, src, 480, None));
    {
        let mut flight = line();
        flight.written = by[0].ranges.clone();
        flight.by_copy = by.to_vec();
        flight.landing.push(Writer { shadow: Some(shadow.clone()), from: heap, to: heap + title.len(), copy: false });
        flight.target = *tail + 1;
        assert!(flight.narrow.is_empty());
    }
    #[cfg(feature = "diagnostics")]
    let mut reason = None;
    let mut prepare = |queue_tail| {
        let runs = [&list];
        let on = fill_copy::offer_on_card();
        host.card_steps(
            &runs, None, on.then(|| Candidates::capture(&runs)).flatten(), on, queue_tail,
            #[cfg(feature = "diagnostics")]
            &mut None,
            #[cfg(feature = "diagnostics")]
            &mut reason,
        )
    };
    assert!(!fill_copy::offer_on_card(), "launch default must be off");
    assert!(prepare(*tail).is_none());
    let legacy = matched_waits(&by, &list, None);
    let root_wait = (u64::MAX, (0, 0), src, src + 480);
    assert_eq!(legacy, vec![root_wait, (u64::MAX, (0, 0), src2, src2 + 480), root_wait]);
    flip("1");
    assert!(fill_copy::offer_on_card());
    assert!(prepare(*tail).is_none(), "do not take the fill before its writer is queued");
    assert_eq!(matched_waits(&by, &list, None), legacy);

    // Queue a real writer, held at a GPU fence while the card plan is made.
    let gate: ID3D12Fence = unsafe { host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
    // SAFETY: live upload mapping and open graphics commands, in range.
    unsafe {
        std::ptr::write_bytes(data, 0x7b, 480);
        writer.list.CopyBufferRegion(&shadow.buffer, 0x200, &upload, 0, 480);
        writer.list.CopyBufferRegion(&shadow.buffer, 0x800, &upload, 0, 480);
        list.list.CopyBufferRegion(&readback, 0, &target, 0, 480);
        list.list.CopyBufferRegion(&readback, 512, &target2, 0, 480);
    }
    writer.close();
    list.close();
    *tail += 1;
    // SAFETY: closed list and live fences on the direct queue.
    unsafe {
        host.queue.Wait(&gate, 1).unwrap();
        host.queue.ExecuteCommandLists(&[Some(writer.list.cast().unwrap())]);
        host.queue.Signal(&host.fence, *tail).unwrap();
    }
    let own = prepare(*tail);
    let pending = unsafe { host.fence.GetCompletedValue() } < *tail;
    // SAFETY: release the queue even if an ensuing assertion fails.
    unsafe { gate.Signal(1) }.unwrap();
    assert!(pending, "the source writer must still have been in flight");
    let own = own.expect("the queued writer and eligible fill should be taken");
    assert!(own.takes(&list, 0));
    assert!(own.takes(&list, 1));
    assert!(!own.takes(&list, 2));
    assert_eq!(matched_waits(&by, &list, Some(&own)), [root_wait]);
    {
        let deferred = own.list().deferred();
        assert!(deferred.card_refresh_exact);
        let ranges: Vec<_> = deferred.copies.iter().filter_map(|step| match step {
            Step::Refresh(_, at, len) => Some((*at, *len)),
            _ => None,
        }).collect();
        assert_eq!(ranges, [(src, 480), (src2, 480)], "do not refresh the gap between fills");
    }
    #[cfg(feature = "diagnostics")]
    {
        let mut counts = fill_copy::OfferCounts::new(None);
        counts.collect(&list, Some(&own));
        assert_eq!(counts.matched(fill_copy::Snapshot::new(&by, true)), [root_wait]);
    }
    list.deferred().copies.pop();
    assert!(!host.fill_copy_wait::<false>(
        &mut tail, &[&list], Some(&own), true,
        #[cfg(feature = "diagnostics")]
        None,
    ), "the taken fill does not wait");

    // Turn off before running/landing the already-recorded GPU work. It must
    // still go on the same queue after the writer, ahead of the consumer.
    flip("0");
    assert!(!fill_copy::offer_on_card());
    *tail += 1;
    // SAFETY: closed, live commands and readback; wait for completion before reading.
    let data = unsafe {
        host.queue.ExecuteCommandLists(&[Some(own.list().list.cast().unwrap()), Some(list.list.cast().unwrap())]);
        host.queue.Signal(&host.fence, *tail).unwrap();
        host.fence.SetEventOnCompletion(*tail, host.event).unwrap();
        assert_eq!(WaitForSingleObject(host.event, 5000).0, 0);
        let mut data = std::ptr::null_mut();
        readback.Map(0, None, Some(&mut data)).unwrap();
        data.cast::<u8>()
    };
    assert_eq!(unsafe { std::slice::from_raw_parts(data, 480) }, &[0x7b; 480]);
    assert_eq!(unsafe { std::slice::from_raw_parts(data.add(512), 480) }, &[0x7b; 480]);
    assert_eq!(title[0x200], 0x11, "title memory never supplied the writer's new byte");
    own.landed();
    let mut flight = line();
    flight.landing.clear();
    flight.by_copy.clear();
    flight.written.clear();
}

#[test]
fn fill_on_card_cpu_fill_remakes_a_slot_after_an_off_flip() {
    let ours = AtomicU8::new(2);
    // A pending slot knows it needs remaking even when the live switch and
    // the older launch-only CARD_FILL_REMAKE flag are both off.
    assert_eq!(on_cpu(&ours, false), (true, true));
    assert_eq!(on_cpu(&ours, false), (false, false));
}
