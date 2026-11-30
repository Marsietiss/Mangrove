//! The software adapter for `inplace_land`'s tests (and the PC's card for the
//! `#[ignore]`d card gate, [`Rig::on_card`]): a queue, a list, a fence, and
//! buffers as the host makes them.

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;

/// A queue, a list and a fence on the software adapter (or the card), the
/// adapters held for the test (`crate::indirect::tests::warp_turn`).
pub(crate) struct Rig {
    pub(crate) device: ID3D12Device,
    /// The adapter's name.
    pub(crate) name: String,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    done: u64,
    event: HANDLE,
    /// Allocators and lists of [`Rig::run_lists_timed`], made as needed.
    more: Vec<(ID3D12CommandAllocator, ID3D12GraphicsCommandList)>,
    _turn: std::sync::MutexGuard<'static, ()>,
}

impl Rig {
    pub(crate) fn new() -> Option<Rig> {
        Rig::on(true)
    }

    /// The same on the PC's card (its first hardware adapter), for the card
    /// gate (`gate.rs`, run by name); `None` without one.
    pub(crate) fn on_card() -> Option<Rig> {
        Rig::on(false)
    }

    fn on(software: bool) -> Option<Rig> {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Dxgi::*;
        let turn = crate::indirect::tests::warp_turn();
        let is_software = |d: &DXGI_ADAPTER_DESC1| d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0;
        // SAFETY: plain DXGI queries and creation of objects of the test's own
        // on the software adapter, or on the card when asked for.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
            let adapter: IDXGIAdapter1 = if software {
                factory.EnumWarpAdapter().ok()?
            } else {
                (0..).map_while(|i| factory.EnumAdapters1(i).ok()).find(|a| a.GetDesc1().is_ok_and(|d| !is_software(&d)))?
            };
            let desc = adapter.GetDesc1().ok()?;
            if is_software(&desc) != software {
                return None;
            }
            let name = String::from_utf16_lossy(&desc.Description).trim_end_matches('\0').to_owned();
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
            let device = device?;
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).ok()?;
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).ok()?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).ok()?;
            list.Close().ok()?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
            let event = CreateEventW(None, false, false, None).ok()?;
            Some(Rig { device, name, queue, allocator, list, fence, done: 0, event, more: Vec::new(), _turn: turn })
        }
    }

    /// Records with `record` and runs it; the milliseconds from the submit to
    /// the fence seen (the fence watched in a spin, no event's wake-up).
    pub(crate) fn run_timed(&mut self, record: impl FnOnce(&ID3D12GraphicsCommandList)) -> f64 {
        // SAFETY: our own list and queue, one run at a time.
        unsafe {
            self.allocator.Reset().unwrap();
            self.list.Reset(&self.allocator, None).unwrap();
            record(&self.list);
            self.list.Close().unwrap();
            let lists = [Some(self.list.cast().unwrap())];
            self.done += 1;
            let began = std::time::Instant::now();
            self.queue.ExecuteCommandLists(&lists);
            self.queue.Signal(&self.fence, self.done).unwrap();
            while self.fence.GetCompletedValue() < self.done {
                assert!(began.elapsed().as_secs() < 30, "the run ended");
                std::hint::spin_loop();
            }
            let ms = began.elapsed().as_secs_f64() * 1e3;
            self.device.GetDeviceRemovedReason().unwrap();
            ms
        }
    }

    /// Records with `record`, runs it, waits.
    pub(crate) fn run(&mut self, record: impl FnOnce(&ID3D12GraphicsCommandList)) {
        // SAFETY: our own list and queue, one run at a time.
        unsafe {
            self.allocator.Reset().unwrap();
            self.list.Reset(&self.allocator, None).unwrap();
            record(&self.list);
            self.list.Close().unwrap();
            self.queue.ExecuteCommandLists(&[Some(self.list.cast().unwrap())]);
            self.done += 1;
            self.queue.Signal(&self.fence, self.done).unwrap();
            self.fence.SetEventOnCompletion(self.done, self.event).unwrap();
            assert_eq!(WaitForSingleObject(self.event, 30_000).0, 0, "the run ended");
            self.device.GetDeviceRemovedReason().unwrap();
        }
    }

    /// Records `n` lists with `record(i, list)` and runs them with one
    /// ExecuteCommandLists each, back to back (with `fenced`, the fence is
    /// signalled after each); then waits for the fence in a spin. The
    /// milliseconds spent recording, and from the first submit to the fence.
    pub(crate) fn run_lists_timed(&mut self, n: usize, fenced: bool, mut record: impl FnMut(usize, &ID3D12GraphicsCommandList)) -> (f64, f64) {
        // SAFETY: our own lists and queue, one run at a time.
        unsafe {
            while self.more.len() < n {
                let allocator: ID3D12CommandAllocator = self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
                let list: ID3D12GraphicsCommandList = self.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
                list.Close().unwrap();
                self.more.push((allocator, list));
            }
            let began = std::time::Instant::now();
            for (i, (allocator, list)) in self.more[..n].iter().enumerate() {
                allocator.Reset().unwrap();
                list.Reset(allocator, None).unwrap();
                record(i, list);
                list.Close().unwrap();
            }
            let recorded = began.elapsed().as_secs_f64() * 1e3;
            let began = std::time::Instant::now();
            for (_, list) in &self.more[..n] {
                self.queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
                if fenced {
                    self.done += 1;
                    self.queue.Signal(&self.fence, self.done).unwrap();
                }
            }
            self.done += 1;
            self.queue.Signal(&self.fence, self.done).unwrap();
            while self.fence.GetCompletedValue() < self.done {
                assert!(began.elapsed().as_secs() < 60, "the run ended");
                std::hint::spin_loop();
            }
            let ms = began.elapsed().as_secs_f64() * 1e3;
            self.device.GetDeviceRemovedReason().unwrap();
            (recorded, ms)
        }
    }

    /// [`Rig::run_lists_timed`]; one list unfenced runs as [`Rig::run`].
    pub(crate) fn run_lists(&mut self, n: usize, fenced: bool, mut record: impl FnMut(usize, &ID3D12GraphicsCommandList)) {
        if n == 1 && !fenced {
            self.run(|list| record(0, list));
        } else {
            self.run_lists_timed(n, fenced, record);
        }
    }

    /// The queue's timestamp ticks a second.
    pub(crate) fn frequency(&self) -> Option<u64> {
        // SAFETY: a plain query.
        unsafe { self.queue.GetTimestampFrequency() }.ok()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        // SAFETY: our event.
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.event);
        }
    }
}

fn desc(size: u64) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(4),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    }
}

/// A buffer in the PC's memory the CPU maps (write-back) and shaders write,
/// as `Host::shared_buffer`'s, and where it is mapped.
pub(crate) fn shared(device: &ID3D12Device, size: u64) -> (ID3D12Resource, *mut u8) {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_CUSTOM,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
        MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
        ..Default::default()
    };
    let mut buffer: Option<ID3D12Resource> = None;
    let mut data = std::ptr::null_mut();
    // SAFETY: plain creation and a persistent mapping.
    unsafe {
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc(size), D3D12_RESOURCE_STATE_COMMON, None, &mut buffer).unwrap();
        let buffer = buffer.unwrap();
        buffer.Map(0, None, Some(&mut data)).unwrap();
        std::ptr::write_bytes(data.cast::<u8>(), 0, size as usize);
        (buffer, data.cast())
    }
}

/// A buffer in the card's memory shaders write, as `Host::uav_buffer`'s.
pub(crate) fn card(device: &ID3D12Device, size: u64) -> ID3D12Resource {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut buffer: Option<ID3D12Resource> = None;
    // SAFETY: plain creation.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc(size), D3D12_RESOURCE_STATE_COMMON, None, &mut buffer).unwrap() };
    buffer.unwrap()
}
