//! A game server's live console page, as Bisquit's desktop client draws it.
//!
//! The page is a view of its own, notified for every batch of console lines
//! that arrives, so each batch renders the whole page again:
//!
//! - a toolbar: connection state and its buttons;
//! - the console: a `list` of at most [`MAX_LINES`] lines following its end
//!   (`FollowMode::Tail`), each line a row with mouse listeners for text
//!   selection around a `StyledText` of the line's ANSI colored runs, an
//!   `InteractiveText` when the line holds a link, and an overlay canvas that
//!   takes the wheel and scrolls by whole lines;
//! - the command input under it;
//! - a resource panel of three cards, each a chart canvas building a filled
//!   area and a stroked curve from up to 60 samples with cubic Béziers, and
//!   tick labels.
//!
//! Lines are appended to the list with `splice` at its end, and once the
//! console holds [`MAX_LINES`] the oldest are spliced off its start, as the
//! client keeps its buffer. A stats sample arrives every second.
//!
//! - `console-append`: a running server, two lines a frame.
//! - `console-flood`: a server starting up, forty lines a frame.

use std::{cell::RefCell, ops::Range, rc::Rc, sync::Arc};

use gpui::{
    AnyElement, AnyView, App, AppContext as _, Bounds, Context, Entity, FollowMode, Hsla,
    InteractiveText, IntoElement, ListAlignment, ListState, MouseButton, PathBuilder, Pixels,
    Render, SharedString, StyledText, TextRun, UnderlineStyle, Window, canvas, div, fill, font,
    hsla, linear_color_stop, linear_gradient, list, point, prelude::*, px, size,
};

pub fn scenarios() -> Vec<Box<dyn crate::Scenario>> {
    vec![
        Box::new(Console {
            name: "console-append",
            description: "A game server console page with a 500-line list following its end, two ANSI colored log lines appended a frame, beside three live resource charts.",
            lines_per_frame: 2,
        }),
        Box::new(Console {
            name: "console-flood",
            description: "The console page of console-append while the server starts up, forty log lines appended a frame.",
            lines_per_frame: 40,
        }),
    ]
}

/// The client's console buffer.
const MAX_LINES: usize = 500;
/// The client's resource history.
const MAX_SAMPLES: usize = 60;
/// A stats sample a second at 60 frames a second.
const SAMPLE_EVERY_FRAMES: usize = 60;

const CHART_HEIGHT: f32 = 100.0;
const CHART_TOP_PAD: f32 = 8.0;
const CHART_AXIS_WIDTH: f32 = 58.0;
const CHART_SIDE_PAD: f32 = 6.0;
const CHART_BOTTOM_PAD: f32 = 8.0;

fn rgb(hex: u32) -> Hsla {
    gpui::rgb(hex).into()
}

fn text_primary() -> Hsla {
    rgb(0xe8e8ea)
}
fn text_secondary() -> Hsla {
    rgb(0x9a9aa2)
}
fn border() -> Hsla {
    rgb(0x2a2a30)
}
fn bg_primary() -> Hsla {
    rgb(0x111114)
}
fn accent() -> Hsla {
    rgb(0xf0a030)
}

struct Console {
    name: &'static str,
    description: &'static str,
    lines_per_frame: usize,
}

impl crate::Scenario for Console {
    fn name(&self) -> &'static str {
        self.name
    }

    fn description(&self) -> &'static str {
        self.description
    }

    fn build(&self, _: &mut Window, cx: &mut App) -> AnyView {
        let list_state = ListState::new(0, ListAlignment::Top, px(300.0));
        list_state.set_follow_mode(FollowMode::Tail);
        let mut page = ConsolePage {
            lines: Rc::new(RefCell::new(Vec::new())),
            list_state,
            history: Vec::new(),
            selecting: Rc::new(RefCell::new(None)),
            next_line: 0,
        };
        page.append(MAX_LINES);
        for _ in 0..MAX_SAMPLES / 2 {
            page.sample();
        }
        cx.new(|_| page).into()
    }

    fn step(&self, root: &AnyView, frame: usize, _: &mut Window, cx: &mut App) {
        let page: Entity<ConsolePage> = root.clone().downcast().unwrap();
        let lines = self.lines_per_frame;
        page.update(cx, |page, cx| {
            page.append(lines);
            if frame % SAMPLE_EVERY_FRAMES == 0 {
                page.sample();
            }
            cx.notify();
        });
    }
}

/// A parsed console line, its runs worked out once, as the client caches them.
struct Line {
    text: SharedString,
    runs: Arc<[TextRun]>,
    links: Arc<[Range<usize>]>,
}

#[derive(Clone, Copy)]
struct Sample {
    cpu: f64,
    memory: f64,
    disk: f64,
}

struct ConsolePage {
    lines: Rc<RefCell<Vec<Line>>>,
    list_state: ListState,
    history: Vec<Sample>,
    selecting: Rc<RefCell<Option<(usize, usize)>>>,
    next_line: usize,
}

fn mono() -> gpui::Font {
    font("Lilex")
}

fn run(len: usize, color: Hsla, bold: bool, underline: bool) -> TextRun {
    let mut font = mono();
    if bold {
        font.weight = gpui::FontWeight::BOLD;
    }
    TextRun {
        len,
        font,
        color,
        background_color: None,
        underline: underline.then_some(UnderlineStyle {
            thickness: px(1.0),
            color: Some(color),
            wavy: false,
        }),
        strikethrough: None,
    }
}

/// Line `n` of a Paper server's log: a grey time stamp, a colored level, a
/// thread or plugin tag, and the message; now and then a long line that
/// wraps, or one with a link.
fn log_line(n: usize) -> Line {
    let white = rgb(0xffffff);
    let time = format!(
        "[{:02}:{:02}:{:02} ",
        12 + n / 3600 % 12,
        n / 60 % 60,
        n % 60
    );
    let (level, level_color) = match n % 23 {
        7 => ("WARN", rgb(0xe5c07b)),
        19 => ("ERROR", rgb(0xe06c75)),
        _ => ("INFO", rgb(0x56b6c2)),
    };
    let tag = match n % 5 {
        0 => "",
        1 => "[LuckPerms] ",
        2 => "[Essentials] ",
        3 => "[WorldEdit] ",
        _ => "[Server thread] ",
    };
    let message = match n % 11 {
        0 => format!("Player{} joined the game", n % 97),
        1 => format!("Player{} lost connection: Disconnected", n % 89),
        2 => format!(
            "<Player{}> anyone want to trade diamonds for {} emeralds at spawn?",
            n % 53,
            n % 64
        ),
        3 => format!(
            "Saving chunks for level 'ServerLevel[world]'/minecraft:overworld, {} chunks in {} ms",
            1000 + n % 4000,
            n % 300
        ),
        4 => {
            "Can't keep up! Is the server overloaded? Running 2047ms or 40 ticks behind".to_string()
        }
        5 => format!(
            "Download the new build at https://papermc.io/downloads/paper/1.21.{}",
            n % 9
        ),
        6 => format!(
            "Loading {} plugins: LuckPerms, Essentials, EssentialsChat, EssentialsSpawn, WorldEdit, WorldGuard, Vault, CoreProtect, Multiverse-Core, Dynmap, PlaceholderAPI, ProtocolLib, ViaVersion, ViaBackwards, DiscordSRV, Citizens, mcMMO, GriefPrevention, TAB, Chunky",
            20 + n % 5
        ),
        7 => format!(
            "Player{} issued server command: /tp Player{} ~ ~10 ~",
            n % 41,
            n % 37
        ),
        8 => format!("Preparing spawn area: {}%", n % 100),
        9 => format!(
            "\tat net.minecraft.server.MinecraftServer.tickChildren(MinecraftServer.java:{}) ~[paper-1.21.1.jar:1.21.1-{}-ab12cd3]",
            1500 + n % 200,
            100 + n % 30
        ),
        _ => format!(
            "Done ({}.{:03}s)! For help, type \"help\"",
            n % 30,
            n % 1000
        ),
    };
    let mut text = String::new();
    let mut runs = Vec::new();
    text.push_str(&time);
    runs.push(run(time.len(), text_secondary(), false, false));
    text.push_str(level);
    runs.push(run(level.len(), level_color, level != "INFO", false));
    text.push_str("]: ");
    runs.push(run(3, white, false, false));
    if !tag.is_empty() {
        text.push_str(tag);
        runs.push(run(tag.len(), rgb(0xc678dd), false, false));
    }
    let mut links = Vec::new();
    if let Some(at) = message.find("https://") {
        let start = text.len() + at;
        let before = &message[..at];
        let link = &message[at..];
        text.push_str(before);
        runs.push(run(before.len(), white, false, false));
        text.push_str(link);
        runs.push(run(link.len(), white, false, true));
        links.push(start..text.len());
    } else {
        text.push_str(&message);
        runs.push(run(message.len(), white, false, false));
    }
    Line {
        text: text.into(),
        runs: runs.into(),
        links: links.into(),
    }
}

impl ConsolePage {
    /// Appends `count` lines and keeps the list in step: what overflowed the
    /// buffer is spliced off the list's start, what was added onto its end.
    fn append(&mut self, count: usize) {
        let mut lines = self.lines.borrow_mut();
        let previous = lines.len();
        for _ in 0..count {
            lines.push(log_line(self.next_line));
            self.next_line += 1;
        }
        let overflow = lines.len().saturating_sub(MAX_LINES);
        lines.drain(..overflow);
        let new_count = lines.len();
        let dropped = (previous + count).saturating_sub(new_count);
        if dropped > 0 {
            self.list_state.splice(0..dropped.min(previous), 0);
        }
        let after_drop = previous.saturating_sub(dropped);
        let appended = new_count.saturating_sub(after_drop);
        if appended > 0 {
            self.list_state.splice(after_drop..after_drop, appended);
        }
    }

    fn sample(&mut self) {
        let n = self.history.len() + self.next_line;
        self.history.push(Sample {
            cpu: 0.2 + ((n * 37) % 50) as f64 / 100.,
            memory: 0.5 + ((n * 13) % 20) as f64 / 100.,
            disk: 0.3 + (n % 3) as f64 / 1000.,
        });
        let overflow = self.history.len().saturating_sub(MAX_SAMPLES);
        self.history.drain(..overflow);
    }

    fn render_row(
        lines: &Rc<RefCell<Vec<Line>>>,
        selecting: &Rc<RefCell<Option<(usize, usize)>>>,
        ix: usize,
    ) -> AnyElement {
        let lines = lines.borrow();
        let Some(line) = lines.get(ix) else {
            return div().into_any_element();
        };
        let runs = line.runs.to_vec();
        let styled = StyledText::new(line.text.clone()).with_runs(runs);
        let layout_move = styled.layout().clone();
        let layout_down = styled.layout().clone();
        let sel_move = selecting.clone();
        let sel_down = selecting.clone();
        let text = if line.links.is_empty() {
            styled.into_any_element()
        } else {
            let links = line.links.clone();
            InteractiveText::new(("console-text", ix), styled)
                .on_click(links.to_vec(), move |_, _, _| {})
                .into_any_element()
        };
        div()
            .id(("console-line", ix))
            .px_3()
            .on_mouse_move(move |event, _, _| {
                let mut sel = sel_move.borrow_mut();
                if let Some(selection) = sel.as_mut() {
                    selection.1 = layout_move
                        .index_for_position(event.position)
                        .unwrap_or_else(|nearest| nearest);
                }
            })
            .on_mouse_down(MouseButton::Left, move |event, _, _| {
                *sel_down.borrow_mut() = Some((
                    ix,
                    layout_down
                        .index_for_position(event.position)
                        .unwrap_or_else(|nearest| nearest),
                ));
            })
            .child(text)
            .into_any_element()
    }
}

fn toolbar_button(id: &'static str, label: &'static str) -> impl IntoElement {
    div()
        .id(id)
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(border())
        .text_color(text_primary())
        .hover(|style| style.bg(border()))
        .cursor_pointer()
        .child(label)
}

fn toolbar() -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .text_xs()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().size(px(8.0)).rounded_full().bg(rgb(0x4ec96b)))
                .child(div().text_color(text_secondary()).child("Connected")),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(toolbar_button("console-search", "Search"))
                .child(toolbar_button("console-copy", "Copy"))
                .child(toolbar_button("console-clear", "Clear"))
                .child(toolbar_button("console-activity", "Activity"))
                .child(toolbar_button("console-reconnect", "Reconnect")),
        )
}

/// Fritsch–Carlson monotone tangents, as the client's chart uses.
fn monotone_tangents(pts: &[(f32, f32)]) -> Vec<f32> {
    let n = pts.len();
    let mut secants = vec![0.0f32; n - 1];
    for i in 0..n - 1 {
        let dx = pts[i + 1].0 - pts[i].0;
        secants[i] = if dx.abs() < f32::EPSILON {
            0.0
        } else {
            (pts[i + 1].1 - pts[i].1) / dx
        };
    }
    let mut tangents = vec![0.0f32; n];
    tangents[0] = secants[0];
    tangents[n - 1] = secants[n - 2];
    for i in 1..n - 1 {
        tangents[i] = if secants[i - 1] * secants[i] <= 0.0 {
            0.0
        } else {
            (secants[i - 1] + secants[i]) / 2.0
        };
    }
    tangents
}

fn add_smooth_curve(builder: &mut PathBuilder, pts: &[(f32, f32)], tangents: &[f32]) {
    for i in 0..pts.len() - 1 {
        let dx = pts[i + 1].0 - pts[i].0;
        let c1 = point(
            px(pts[i].0 + dx / 3.0),
            px(pts[i].1 + tangents[i] * dx / 3.0),
        );
        let c2 = point(
            px(pts[i + 1].0 - dx / 3.0),
            px(pts[i + 1].1 - tangents[i + 1] * dx / 3.0),
        );
        builder.cubic_bezier_to(point(px(pts[i + 1].0), px(pts[i + 1].1)), c1, c2);
    }
}

fn paint_usage_chart(bounds: Bounds<Pixels>, color: Hsla, samples: &[f64], window: &mut Window) {
    let left = bounds.origin.x.as_f32();
    let top = bounds.origin.y.as_f32();
    let width = bounds.size.width.as_f32();
    let height = bounds.size.height.as_f32();
    if width <= CHART_AXIS_WIDTH + CHART_SIDE_PAD || height <= CHART_TOP_PAD + CHART_BOTTOM_PAD {
        return;
    }
    let plot_left = left + CHART_AXIS_WIDTH;
    let plot_width = width - CHART_AXIS_WIDTH - CHART_SIDE_PAD;
    let plot_bottom = top + height - CHART_BOTTOM_PAD;
    let plot_h = plot_bottom - (top + CHART_TOP_PAD);
    for frac in [0.0f32, 0.5, 1.0] {
        let y = plot_bottom - plot_h * frac;
        window.paint_quad(fill(
            Bounds::new(point(px(plot_left), px(y)), size(px(plot_width), px(1.0))),
            border().opacity(0.35),
        ));
    }
    let step = plot_width / (MAX_SAMPLES - 1) as f32;
    let pts: Vec<(f32, f32)> = samples
        .iter()
        .enumerate()
        .map(|(i, sample)| {
            let x = plot_left + plot_width - (samples.len() - 1 - i) as f32 * step;
            (x, plot_bottom - sample.clamp(0.0, 1.0) as f32 * plot_h)
        })
        .collect();
    let Some(&(last_x, last_y)) = pts.last() else {
        return;
    };
    if pts.len() >= 2 {
        let tangents = monotone_tangents(&pts);
        let mut area = PathBuilder::fill();
        area.move_to(point(px(pts[0].0), px(plot_bottom)));
        area.line_to(point(px(pts[0].0), px(pts[0].1)));
        add_smooth_curve(&mut area, &pts, &tangents);
        area.line_to(point(px(last_x), px(plot_bottom)));
        area.close();
        if let Ok(path) = area.build() {
            window.paint_path(
                path,
                linear_gradient(
                    180.0,
                    linear_color_stop(color.opacity(0.18), 0.0),
                    linear_color_stop(color.opacity(0.01), 1.0),
                ),
            );
        }
        let mut line = PathBuilder::stroke(px(1.75));
        line.move_to(point(px(pts[0].0), px(pts[0].1)));
        add_smooth_curve(&mut line, &pts, &tangents);
        if let Ok(path) = line.build() {
            window.paint_path(path, color);
        }
    }
    let dot = |radius: f32, dot_color: Hsla| {
        fill(
            Bounds::new(
                point(px(last_x - radius), px(last_y - radius)),
                size(px(radius * 2.0), px(radius * 2.0)),
            ),
            dot_color,
        )
        .corner_radii(px(radius))
    };
    window.paint_quad(dot(4.0, bg_primary()));
    window.paint_quad(dot(2.5, color));
}

fn usage_card(
    title: &'static str,
    value: String,
    absolute: String,
    color: Hsla,
    samples: Vec<f64>,
) -> impl IntoElement {
    let plot_bottom = CHART_HEIGHT - CHART_BOTTOM_PAD;
    let plot_h = plot_bottom - CHART_TOP_PAD;
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(
            div()
                .px_1()
                .flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().w(px(12.0)).h(px(2.0)).bg(color))
                        .child(div().text_xs().text_color(text_primary()).child(title)),
                )
                .child(
                    div()
                        .text_size(px(22.0))
                        .line_height(px(28.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(text_primary())
                        .child(value),
                ),
        )
        .child(
            div()
                .px_1()
                .pb_2()
                .text_size(px(11.0))
                .text_right()
                .text_color(text_secondary())
                .child(absolute),
        )
        .child(
            div()
                .w_full()
                .h(px(CHART_HEIGHT))
                .relative()
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            paint_usage_chart(bounds, color, &samples, window)
                        },
                    )
                    .size_full(),
                )
                .children(
                    ["100%", "50%", "0%"]
                        .into_iter()
                        .zip([1.0f32, 0.5, 0.0])
                        .map(|(label, frac)| {
                            div()
                                .absolute()
                                .left_0()
                                .w(px(CHART_AXIS_WIDTH - 10.0))
                                .top(px(plot_bottom - plot_h * frac - 6.0))
                                .text_right()
                                .text_size(px(10.0))
                                .line_height(px(12.0))
                                .text_color(text_secondary().opacity(0.75))
                                .child(label)
                        }),
                ),
        )
}

fn usage_panel(history: &[Sample]) -> impl IntoElement {
    let current = history.last().copied().unwrap_or(Sample {
        cpu: 0.,
        memory: 0.,
        disk: 0.,
    });
    div()
        .pt_3()
        .border_t_1()
        .border_color(border().opacity(0.5))
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_sm()
                        .text_color(text_primary())
                        .child("Resource usage"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child("Uptime 3d 4h 12m"),
                ),
        )
        .child(
            div()
                .flex()
                .gap_4()
                .child(usage_card(
                    "CPU",
                    format!("{:.1}%", current.cpu * 100.),
                    format!("{:.1}% / 400%", current.cpu * 100.),
                    rgb(0x61afef),
                    history.iter().map(|s| s.cpu).collect(),
                ))
                .child(usage_card(
                    "RAM",
                    format!("{:.0}%", current.memory * 100.),
                    format!("{:.2} GiB / 8 GiB", current.memory * 8.),
                    rgb(0x4ec96b),
                    history.iter().map(|s| s.memory).collect(),
                ))
                .child(usage_card(
                    "Disk",
                    format!("{:.0}%", current.disk * 100.),
                    format!("{:.2} GiB / 40 GiB", current.disk * 40.),
                    rgb(0xe5c07b),
                    history.iter().map(|s| s.disk).collect(),
                )),
        )
}

impl Render for ConsolePage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let lines = self.lines.clone();
        let selecting = self.selecting.clone();
        let list_state = self.list_state.clone();
        div()
            .size_full()
            .p_6()
            .bg(rgb(0x0b0b0d))
            .text_color(text_primary())
            .flex()
            .flex_col()
            .gap_4()
            .child(toolbar())
            .child(
                div()
                    .flex_1()
                    .min_h(px(300.0))
                    .flex()
                    .flex_col()
                    .border_1()
                    .border_color(border())
                    .rounded_lg()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .id("console-output")
                            .relative()
                            .flex()
                            .flex_col()
                            .bg(bg_primary())
                            .font_family("Lilex")
                            .text_xs()
                            .text_color(hsla(0., 0., 1., 1.))
                            .overflow_hidden()
                            .cursor_text()
                            .on_mouse_move(|_, _, _| {})
                            .on_mouse_up(MouseButton::Left, |_, _, _| {})
                            .on_mouse_up_out(MouseButton::Left, |_, _, _| {})
                            .child(
                                list(self.list_state.clone(), move |ix, _, _| {
                                    Self::render_row(&lines, &selecting, ix)
                                })
                                .w_full()
                                .flex_1()
                                .min_h_0(),
                            )
                            .child(
                                canvas(
                                    |bounds, window, _| {
                                        window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal)
                                    },
                                    move |_, hitbox, window, _| {
                                        let list_state = list_state.clone();
                                        window.on_mouse_event(
                                            move |event: &gpui::ScrollEvent, phase, window, cx| {
                                                if phase != gpui::DispatchPhase::Capture
                                                    || !hitbox.should_handle_scroll(window)
                                                {
                                                    return;
                                                }
                                                cx.stop_propagation();
                                                list_state
                                                    .scroll_by(-event.delta.pixel_delta(px(18.)).y);
                                            },
                                        );
                                    },
                                )
                                .absolute()
                                .size_full(),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .items_center()
                            .p_2()
                            .bg(bg_primary())
                            .border_t_1()
                            .border_color(border())
                            .child(
                                div()
                                    .id("cmd-input")
                                    .flex_1()
                                    .px_2()
                                    .py_1()
                                    .text_sm()
                                    .text_color(text_secondary())
                                    .child("Type a command..."),
                            )
                            .child(
                                div()
                                    .id("send-cmd")
                                    .px_4()
                                    .py_2()
                                    .bg(accent())
                                    .rounded_md()
                                    .text_sm()
                                    .text_color(bg_primary())
                                    .hover(|s| s.bg(text_primary()))
                                    .cursor_pointer()
                                    .child("Send"),
                            ),
                    ),
            )
            .child(usage_panel(&self.history))
    }
}
