//! Opt-in CPU and Rust allocation baseline for retained inspection.
//! Run with `cargo test -p radiance --test ui_inspection_profile -- --ignored --nocapture`.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    hint::black_box,
    time::Instant,
};

use radiance::ui::{
    ControlKind, UiInspectionCollector, UiInspectionHighlight, UiInspectionTarget, UiInspector,
    UiLayerId, UiNode, UiPointer, UiRect, UiScreenId, UiSprite, UiSurface, UiTree, UiTreeId,
};

thread_local! {
    static TRAFFIC: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

struct MeasuredAllocator;

fn record(size: usize) {
    let _ = TRAFFIC.try_with(|traffic| {
        if let Some((calls, bytes)) = traffic.get() {
            traffic.set(Some((calls + 1, bytes + size)));
        }
    });
}

// SAFETY: Allocation and deallocation are forwarded unchanged to System.
unsafe impl GlobalAlloc for MeasuredAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record(size);
        unsafe { System.realloc(ptr, layout, size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: MeasuredAllocator = MeasuredAllocator;

struct CpuSurface;

impl UiSurface for CpuSurface {
    fn dpi_scale(&self) -> f32 {
        1.
    }

    fn delta_time(&self) -> f32 {
        1. / 60.
    }

    fn draw_sprite(&self, sprite: UiSprite, rect: UiRect) {
        black_box((sprite, rect));
    }

    fn draw_texture(&self, texture: i32, rect: UiRect) {
        black_box((texture, rect));
    }

    fn clip_rect(&self, _: UiRect, body: &mut dyn FnMut()) {
        body();
    }

    fn text_width(&self, size: f32, text: &str) -> f32 {
        size * text.len() as f32 * 0.5
    }

    fn text_height(&self, size: f32, _: f32, _: &str) -> f32 {
        size
    }

    fn draw_text(&self, x: f32, y: f32, size: f32, wrap: f32, color: [f32; 4], text: &str) {
        black_box((x, y, size, wrap, color, text));
    }
}

const ROWS: u32 = 48;
const VIEWPORT: UiRect = UiRect::new(0., 0., 960., 720.);
const SCREEN: UiScreenId = UiScreenId(1);
const LAYER: UiLayerId = UiLayerId(1);
const TREE: UiTreeId = UiTreeId(1);

fn fixture() -> UiTree {
    let mut root = UiNode::new(0, "Panel", VIEWPORT, ControlKind::Panel);
    for id in 1..=ROWS {
        let mut row = UiNode::new(
            id,
            format!("Widget {id}"),
            UiRect::new(
                id.div_ceil(24) as f32 * 220.,
                (id % 24) as f32 * 26.,
                200.,
                24.,
            ),
            ControlKind::Static,
        );
        row.set_caption(Some(format!("Row {id}: 120 / 240")));
        row.set_binding_key(Some(u64::from(id)));
        root.children.push(row);
    }
    UiTree::from_roots(vec![root])
}

fn measure(label: &str, mut operation: impl FnMut(usize)) {
    const ITERATIONS: usize = 512;
    let mut samples = [0; 7];
    for i in 0..128 {
        operation(i);
    }
    // Time and allocation runs are separate; timing still includes the allocator hook.
    for sample in &mut samples {
        let start = Instant::now();
        for i in 0..ITERATIONS {
            operation(i);
        }
        *sample = start.elapsed().as_nanos() / ITERATIONS as u128;
    }
    TRAFFIC.set(Some((0, 0)));
    for i in 0..ITERATIONS {
        operation(i);
    }
    let (calls, bytes) = TRAFFIC.take().unwrap();
    samples.sort_unstable();
    println!(
        "{label},{},{:.2},{:.2}",
        samples[samples.len() / 2],
        calls as f64 / ITERATIONS as f64,
        bytes as f64 / ITERATIONS as f64
    );
}

#[test]
#[ignore = "manual retained UI measurement; timings are not test assertions"]
fn profile_retained_inspection() {
    println!(
        "operation,median_ns_per_iteration,rust_allocation_requests_per_iteration,requested_bytes_per_iteration"
    );
    measure("construct", |_| {
        black_box(fixture());
    });
    let mut tree = fixture();
    measure("clone", |_| {
        black_box(tree.clone());
    });
    let mut dynamic = tree.clone();
    measure("update_48_captions", |i| {
        for id in 1..=ROWS {
            dynamic.set_caption(id, Some(format!("Row {id}: {i} / 512")));
        }
        black_box(&dynamic);
    });

    let surface = CpuSurface;
    let mut prepare = || {
        tree.update_frame(&surface, [0.; 2], [1.; 2], UiPointer::disabled(), None)
            .0
    };
    measure("prepare", |_| {
        black_box(prepare());
    });
    let frame = prepare();
    measure("paint_direct", |_| tree.paint_frame(&surface, &frame));
    measure("paint_off", |_| {
        tree.present_frame(&surface, &frame, None, None)
    });
    let collect = |i| {
        let mut capture = UiInspectionCollector::new(SCREEN, i as u64, VIEWPORT, [1.; 2]);
        capture.layer(LAYER, "Panel", false, |layer| {
            layer.present_tree(TREE, &surface, &tree, &frame, None);
        });
        capture.finish()
    };
    measure("paint_and_collect", |i| {
        black_box(collect(i));
    });
    let snapshot = collect(0);
    let target = UiInspectionTarget {
        screen: SCREEN,
        layer: LAYER,
        tree: TREE,
        node: ROWS,
        binding: Some(u64::from(ROWS)),
    };
    let mut highlight = UiInspectionHighlight::default();
    assert!(highlight.select(&snapshot, target));
    measure("highlight_lookup", |_| {
        black_box(highlight.update(&snapshot));
    });

    let mut imgui = imgui::Context::create();
    imgui.set_ini_filename(None);
    imgui.io_mut().display_size = [960., 720.];
    imgui.fonts().build_rgba32_texture();
    let mut inspector = UiInspector::default();
    measure("imgui_empty_frame", |_| {
        imgui.frame();
        black_box(imgui.render());
    });
    measure("imgui_inspector", |_| {
        inspector.draw(imgui.frame(), Some(&snapshot));
        black_box(imgui.render());
    });
    assert!(inspector.select(&snapshot, target));
    measure("imgui_inspector_with_outline", |_| {
        inspector.draw(imgui.frame(), Some(&snapshot));
        black_box(imgui.render());
    });
}
