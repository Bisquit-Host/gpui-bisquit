//! Costs outside the headless frame timer: list resets in the update step
//! and direct CoreText layout on macOS. Run with
//! `cargo run -p gpui_perf --release --example scale_probe`.

use gpui_fast::{ListAlignment, ListState, px};
use std::{hint::black_box, time::Instant};

/// Median wall time per operation over seven batches after warming up.
fn time<T>(name: &str, iters: usize, mut run: impl FnMut() -> T) {
    black_box(run());
    let mut samples = [0.; 7];
    for sample in &mut samples {
        let start = Instant::now();
        for _ in 0..iters {
            black_box(run());
        }
        *sample = start.elapsed().as_secs_f64() * 1e6 / iters as f64;
    }
    samples.sort_by(f64::total_cmp);
    println!("{name:32} {:10.3} us", samples[3]);
}

#[cfg(target_os = "macos")]
fn text_costs() {
    use gpui_fast::{FontRun, font};
    let fonts = gpui_platform_fast::current_platform(true).text_system();
    for (family, unit) in [
        ("Helvetica", "test "),
        ("Arial Hebrew", "שלום "),
        ("Geeza Pro", "سلام "),
    ] {
        let font_id = fonts.font_id(&font(family)).unwrap();
        for n in [10, 200, 1000, 2000] {
            let text = unit.repeat(n);
            let runs = [FontRun {
                font_id,
                len: text.len(),
            }];
            let shape = || fonts.layout_line(black_box(&text), px(16.), &runs);
            let chars = text.chars().count();
            time(
                &format!("layout {family} {chars}"),
                (3000 / n).max(3),
                shape,
            );
            if family == "Helvetica" {
                let layout = shape();
                time(&format!("1024 x_for_index {chars}"), 10, || {
                    for ix in 0..1024 {
                        black_box(layout.x_for_index(black_box((ix * 257) % text.len())));
                    }
                });
            }
        }
    }
}

fn main() {
    #[cfg(target_os = "macos")]
    text_costs();

    for count in [500, 5000, 100_000, 1_000_000] {
        let state = ListState::new(count, ListAlignment::Top, px(100.));
        time(&format!("reset {count}"), (200000 / count).max(2), || {
            state.reset(black_box(count));
            black_box(state.item_count())
        });
        time(
            &format!("reset with height {count}"),
            (200000 / count).max(2),
            || {
                state.reset_with_uniform_height(black_box(count), px(24.));
                black_box(state.max_offset_for_scrollbar())
            },
        );
    }
}
