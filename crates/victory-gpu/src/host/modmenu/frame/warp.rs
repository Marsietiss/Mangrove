//! The test of the drawing on the software adapter (WARP): one page drawn
//! into an offscreen target that stands for the back buffer, a few pixels
//! compared, and the same with the drawing left out as the control that
//! must fail.

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::Interface;

use super::paint::{Painter, heap_of, mapped_buffer};
use super::{CELL, Item, Layout, View, layout, quads};
use crate::host::transition;

const CLEAR: [f32; 4] = [10.0 / 255.0, 20.0 / 255.0, 31.0 / 255.0, 1.0];

fn warp() -> Option<ID3D12Device> {
    // SAFETY: plain creation of the software adapter's device.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory1().ok()?;
        let adapter: IDXGIAdapter = factory.EnumWarpAdapter().ok()?;
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).ok()?;
        device
    }
}

fn view() -> View {
    View {
        title: "VICTORY  /  MOD8".into(),
        stats: vec!["60.0 fps   16.7 ms/frame".into(), "VRAM 6100 / 14000 MB budget".into()],
        rows: ["Game  \u{203a}", "Graphics  \u{203a}", "Performance  \u{203a}", "Dev  \u{203a}", "Teleport  \u{203a}", "Controls  \u{203a}"]
            .map(str::to_owned)
            .to_vec(),
        selected: 2,
        status: "Setting updated.".into(),
        editor: None,
    }
}

/// The target's pixels as RGB rows, after the menu was (or was not) drawn.
fn render(device: &ID3D12Device, painter: &mut Painter, size: (u32, u32), l: &Layout, draw: bool) -> Vec<[u8; 3]> {
    let (w, h) = size;
    let format = painter.format;
    // SAFETY: plain objects of the test's own, all alive until the fence has passed.
    unsafe {
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap();
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
        let mut target: Option<ID3D12Resource> = None;
        device
            .CreateCommittedResource(
                &heap_of(D3D12_HEAP_TYPE_DEFAULT),
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: u64::from(w),
                    Height: h,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_PRESENT,
                Some(&D3D12_CLEAR_VALUE { Format: format, Anonymous: D3D12_CLEAR_VALUE_0 { Color: CLEAR } }),
                &mut target,
            )
            .unwrap();
        let target = target.unwrap();
        let pitch = (w * 4).next_multiple_of(256);
        let (readback, ptr) = mapped_buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, u64::from(pitch) * u64::from(h)).unwrap();
        let rtvs: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default() })
            .unwrap();
        let rtv = rtvs.GetCPUDescriptorHandleForHeapStart();
        device.CreateRenderTargetView(&target, None, rtv);
        // The title's picture, here a flat colour; left in the PRESENT state.
        list.ResourceBarrier(&[transition(&target, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
        list.ClearRenderTargetView(rtv, &CLEAR, None);
        list.ResourceBarrier(&[transition(&target, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PRESENT)]);
        if draw {
            let generation = 1 + painter.records;
            painter.record(&list, 0, &target, size, l.scale, &quads(l), generation).unwrap();
        }
        list.ResourceBarrier(&[transition(&target, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        let to = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&readback),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: w, Height: h, Depth: 1, RowPitch: pitch },
                },
            },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&target),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let event: HANDLE = CreateEventW(None, false, false, None).unwrap();
        queue.Signal(&fence, 1).unwrap();
        fence.SetEventOnCompletion(1, event).unwrap();
        WaitForSingleObject(event, INFINITE);
        device.GetDeviceRemovedReason().unwrap();
        let bgra = format == DXGI_FORMAT_B8G8R8A8_UNORM;
        (0..h as usize)
            .flat_map(|y| (0..w as usize).map(move |x| (x, y)))
            .map(|(x, y)| {
                let p = std::slice::from_raw_parts(ptr.add(y * pitch as usize + x * 4), 4);
                if bgra { [p[2], p[1], p[0]] } else { [p[0], p[1], p[2]] }
            })
            .collect()
    }
}

fn near(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 2)
}

/// The checks, each by name when it fails.
fn failures(pixels: &[[u8; 3]], size: (u32, u32), l: &Layout) -> Vec<&'static str> {
    let s = l.scale;
    let at = |x: u32, y: u32| pixels[(y * size.0 + x) as usize];
    let mut failed = Vec::new();
    let mut check = |name, ok: bool| {
        if !ok {
            failed.push(name);
        }
    };
    let rect = |color: [u8; 3], nth: usize| {
        l.items
            .iter()
            .filter_map(|i| match i {
                Item::Rect { x, y, w, h, color: c } if [c.0, c.1, c.2] == color => Some((*x, *y, *w, *h)),
                _ => None,
            })
            .nth(nth)
            .unwrap()
    };
    let [bg, accent, panel] = [[0x18, 0x18, 0x21], [0x2c, 0x50, 0x75], [0x25, 0x1f, 0x30]];
    // The title's picture is untouched outside the panel.
    check("outside the panel", near(at(1, 1), [10, 20, 31]) && near(at(size.0 - 2, size.1 - 2), [10, 20, 31]));
    let (x, y, w, h) = rect(bg, 0);
    check("panel background", near(at((x + w - 2) * s, (y + h - 2) * s), bg));
    let (x, y, w, _) = rect(accent, 0);
    check("title bar", near(at((x + w - 3) * s, (y + 3) * s), accent));
    let (x, y, w, _) = rect(panel, 0);
    check("list background", near(at((x + w - 3) * s, (y + 3) * s), panel));
    let (x, y, w, h) = rect(accent, 1);
    check("selected row", near(at((x + w - 3) * s, (y + h / 2) * s), accent));
    // A row's text: some pixels of it are bright (the text colour), more than a few.
    let (tx, ty, text) = l
        .items
        .iter()
        .find_map(|i| match i {
            Item::Text { x, y, text, .. } if text.starts_with("Graphics") => Some((*x, *y, text.clone())),
            _ => None,
        })
        .unwrap();
    let mut lit = 0;
    for py in ty * s..(ty + CELL.1) * s {
        for px in tx * s..(tx + text.chars().count() as u32 * CELL.0) * s {
            if at(px, py)[0] >= 0xc0 {
                lit += 1;
            }
        }
    }
    check("text pixels", lit >= 20);
    failed
}

#[test]
fn a_page_is_drawn_into_an_offscreen_target_and_not_without_the_draw() {
    let Some(device) = warp() else {
        eprintln!("skipping the WARP render test: no software adapter");
        return;
    };
    let size = (1280, 720);
    let l = layout(&view(), true, size);
    let mut painter = Painter::new(&device, DXGI_FORMAT_R8G8B8A8_UNORM, 0).unwrap();
    assert_eq!(painter.resources(), 0, "nothing is made before the first draw");
    let drawn = render(&device, &mut painter, size, &l, true);
    assert_eq!(failures(&drawn, size, &l), Vec::<&str>::new());
    let changed = drawn.iter().filter(|p| !near(**p, [10, 20, 31])).count();
    assert!(changed > 100_000, "{changed} pixels changed");
    // Inside the panel only: nothing past it.
    let [px, py, pw, ph] = l.panel;
    for (i, p) in drawn.iter().enumerate() {
        let (x, y) = (i as u32 % size.0, i as u32 / size.0);
        let inside = x >= px * l.scale && x < (px + pw) * l.scale && y >= py * l.scale && y < (py + ph) * l.scale;
        assert!(inside || near(*p, [10, 20, 31]), "({x}, {y}) {p:?} outside the panel");
    }

    // The control that must fail: the draw left out, no pixel changed, and every check on the panel fails.
    let mut idle = Painter::new(&device, DXGI_FORMAT_R8G8B8A8_UNORM, 0).unwrap();
    let none = render(&device, &mut idle, size, &l, false);
    assert_eq!(none.iter().filter(|p| !near(**p, [10, 20, 31])).count(), 0);
    assert_eq!(failures(&none, size, &l), vec!["panel background", "title bar", "list background", "selected row", "text pixels"]);
    assert_eq!(idle.resources(), 0, "a painter that is not asked to draw holds nothing");
}

#[test]
fn a_new_size_and_a_new_format_make_new_resources_and_still_draw() {
    let Some(device) = warp() else {
        eprintln!("skipping the WARP rebuild test: no software adapter");
        return;
    };
    let mut painter = Painter::new(&device, DXGI_FORMAT_R8G8B8A8_UNORM, 0).unwrap();
    let mut seen = Vec::new();
    for size in [(1280, 720), (3840, 2160), (1280, 720)] {
        let l = layout(&view(), true, size);
        let pixels = render(&device, &mut painter, size, &l, true);
        assert_eq!(failures(&pixels, size, &l), Vec::<&str>::new(), "{size:?}");
        seen.push((l.scale, painter.atlases));
    }
    // The atlas follows the scale: one for each change of it, none while it stays.
    assert!(seen[1].0 > seen[0].0 && seen[1].1 == 2 && seen[2].1 == 3, "{seen:?}");
    // Another swap chain format: a painter of that format (the drawer makes it), red and blue in their places.
    let mut bgra = Painter::new(&device, DXGI_FORMAT_B8G8R8A8_UNORM, 0).unwrap();
    let size = (640, 360);
    let l = layout(&view(), true, size);
    let pixels = render(&device, &mut bgra, size, &l, true);
    assert_eq!(failures(&pixels, size, &l), Vec::<&str>::new());
}
