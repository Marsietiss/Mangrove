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
use super::{ACCENT, build_label, BACKGROUND, CELL, DUSK, EDGE, Item, Layout, Rgba, STRIP, View, layout, quads};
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
        build: "0a6ff4275".into(),
    }
}

/// The target's pixels as RGB rows, after the menu was (or was not) drawn.
fn render(device: &ID3D12Device, painter: &mut Painter, size: (u32, u32), l: &Layout, draw: bool) -> Vec<[u8; 3]> {
    render_on(device, painter, size, l, draw, CLEAR)
}

/// The same over a scene of one flat colour `clear`.
fn render_on(device: &ID3D12Device, painter: &mut Painter, size: (u32, u32), l: &Layout, draw: bool, clear: [f32; 4]) -> Vec<[u8; 3]> {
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
                Some(&D3D12_CLEAR_VALUE { Format: format, Anonymous: D3D12_CLEAR_VALUE_0 { Color: clear } }),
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
        list.ClearRenderTargetView(rtv, &clear, None);
        list.ResourceBarrier(&[transition(&target, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PRESENT)]);
        if draw {
            let generation = 1 + painter.records;
            painter.record(&list, 0, &target, size, l.scale, &quads(l), generation, (0, 0)).unwrap();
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

/// A colour of the picture over the title's flat colour, as the blend gives it.
fn over(c: Rgba) -> [u8; 3] {
    let a = f32::from(c.3) / 255.0;
    let mix = |t: u8, b: u8| (f32::from(t) * a + f32::from(b) * (1.0 - a)).round() as u8;
    [mix(c.0, 10), mix(c.1, 20), mix(c.2, 31)]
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
    let rect = |color: Rgba, nth: usize| {
        l.items
            .iter()
            .filter_map(|i| match i {
                Item::Rect { x, y, w, h, color: c } if *c == color => Some((*x, *y, *w, *h)),
                _ => None,
            })
            .nth(nth)
            .unwrap()
    };
    // The title's picture is untouched outside the panel.
    check("outside the panel", near(at(1, 1), [10, 20, 31]) && near(at(size.0 - 2, size.1 - 2), [10, 20, 31]));
    // The header strip is the strip colour over the scene, not opaque (it lets the scene through).
    let (x, y, w, _) = rect(STRIP, 0);
    check("header", near(at((x + w - 5) * s, (y + 3) * s), over(STRIP)) && over(STRIP) != [STRIP.0, STRIP.1, STRIP.2]);
    // The list's background is the panel colour at alpha 0.90 over the scene.
    let (x, y, w, h) = rect(BACKGROUND, 0);
    check("list background", near(at((x + w - 5) * s, (y + h - 3) * s), over(BACKGROUND)));
    let (x, y, w, h) = rect(ACCENT, 0);
    check("selected row", near(at((x + w - 5) * s, (y + h / 2) * s), [ACCENT.0, ACCENT.1, ACCENT.2]));
    // The dusk strip's top band, opaque.
    let (x, y, w, _) = rect(DUSK[0], 0);
    check("dusk strip", near(at((x + w / 2) * s, y * s), [DUSK[0].0, DUSK[0].1, DUSK[0].2]));
    // The edge: a line of its own colour at the panel's left.
    let (x, y, _, h) = rect(EDGE, 2);
    check("edge", near(at(x * s, (y + h / 2) * s), [EDGE.0, EDGE.1, EDGE.2]));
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
    assert!(changed > 50_000, "{changed} pixels changed");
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
    assert_eq!(failures(&none, size, &l), vec!["header", "list background", "selected row", "dusk strip", "edge", "text pixels"]);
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

fn over_scene(c: Rgba, scene: [u8; 4]) -> [u8; 3] {
    let a = f32::from(c.3) / 255.0;
    let mix = |t: u8, b: u8| (f32::from(t) * a + f32::from(b) * (1.0 - a)).round() as u8;
    [mix(c.0, scene[0]), mix(c.1, scene[1]), mix(c.2, scene[2])]
}

/// The panel and 24 px round it, as a PNG.
fn crop_png(pixels: &[[u8; 3]], size: (u32, u32), l: &Layout) -> Vec<u8> {
    let [px, py, pw, ph] = l.panel;
    let (left, top) = ((px * l.scale).saturating_sub(24), (py * l.scale).saturating_sub(24));
    let (right, bottom) = (((px + pw) * l.scale + 24).min(size.0), ((py + ph) * l.scale + 24).min(size.1));
    let mut rgba = Vec::new();
    for y in top..bottom {
        for x in left..right {
            let q = pixels[(y * size.0 + x) as usize];
            rgba.extend_from_slice(&[q[0], q[1], q[2], 255]);
        }
    }
    super::pngout::rgba(right - left, bottom - top, &rgba)
}

/// The panel as the painter draws it, for the eye: with `VICTORY_FRAME_PNG_DIR` set, pictures of
/// it (cropped to the panel and its margin) are written there; otherwise nothing is written.
/// Always checks that the scene shows through the panel (it is not opaque).
#[test]
fn the_panel_as_pictures_for_the_eye() {
    let Some(device) = warp() else {
        eprintln!("skipping the pictures: no software adapter");
        return;
    };
    let rows: Vec<String> = [
        "Frame cap  \u{b7}  As launched",
        "Frame generation  \u{b7}  2x",
        "DLSS mode  \u{b7}  Quality",
        "Upscaler sharpness  \u{b7}  0.50",
        "Resolution scale  \u{b7}  100%",
        "Frame generation status  \u{b7}  not ready (the swap chain is not Streamline's)",
        "Texture streaming budget (testing only)  \u{b7}  Auto",
        "Time of day  \u{b7}  21:30",
        "Teleport  \u{203a}",
        "Vehicles  \u{203a}",
        "World  \u{203a}",
        "Drive timer  \u{203a}",
    ]
    .map(str::to_owned)
    .to_vec();
    let mut view = View {
        title: "MOD8  /  PERFORMANCE".into(),
        stats: vec![
            "118 fps shown / 59 rendered".into(),
            "preparing 2.1 ms   waiting for the GPU 0.3 ms".into(),
            "412 draws a frame   frame 18211".into(),
            "VRAM 6100 / 14000 MB budget, 120 MB shared".into(),
            "RAM 9100 MB in use, 14200 MB committed".into(),
        ],
        rows,
        selected: 3,
        status: "Setting updated.".into(),
        editor: None,
        build: build_label(),
    };
    let dir = std::env::var_os("VICTORY_FRAME_PNG_DIR").map(std::path::PathBuf::from);
    if let Some(dir) = &dir {
        std::fs::create_dir_all(dir).unwrap();
    }
    let mid = [0.35, 0.43, 0.52, 1.0];
    let jobs: [(&str, (u32, u32), [f32; 4], bool); 7] = [
        ("720p", (1280, 720), mid, true),
        ("1080p", (1920, 1080), mid, true),
        ("1440p", (2560, 1440), mid, true),
        ("3440x1440", (3440, 1440), mid, true),
        ("1080p-on-white", (1920, 1080), [1.0; 4], true),
        ("1080p-on-black", (1920, 1080), [0.0, 0.0, 0.0, 1.0], true),
        ("1080p-passive", (1920, 1080), mid, false),
    ];
    let mut draw = |name: &str, view: &View, size: (u32, u32), clear: [f32; 4], interactive: bool| {
        let l = layout(view, interactive, size);
        let mut painter = Painter::new(&device, DXGI_FORMAT_R8G8B8A8_UNORM, 0).unwrap();
        let pixels = render_on(&device, &mut painter, size, &l, true, clear);
        // The scene shows through: in the list area the pixel is the panel colour at its alpha over the scene.
        let (x, y, w, h) = l
            .items
            .iter()
            .find_map(|i| match i {
                Item::Rect { x, y, w, h, color } if *color == BACKGROUND => Some((*x, *y, *w, *h)),
                _ => None,
            })
            .unwrap();
        let p = pixels[((y + h - 3) * l.scale * size.0 + (x + w - 5) * l.scale) as usize];
        let scene = clear.map(|c| (c * 255.0).round() as u8);
        assert!(near(p, over_scene(BACKGROUND, scene)), "{name}: {p:?}");
        if let Some(dir) = &dir {
            std::fs::write(dir.join(format!("3b-{name}.png")), crop_png(&pixels, size, &l)).unwrap();
        }
    };
    for (name, size, clear, interactive) in jobs {
        draw(name, &view, size, clear, interactive);
    }
    // Frame generation off: the one number.
    view.stats[0] = "60 fps".into();
    draw("1080p-fg-off", &view, (1920, 1080), mid, true);
}
