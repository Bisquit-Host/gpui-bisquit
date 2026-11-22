//! A terminal emulator's grid drawn with a canvas, as Bisquit's SSH terminal
//! draws it: every frame of output it takes the emulator's snapshot, turns
//! each row into background spans and text runs (rebuilding only the rows
//! whose cells changed), shapes each run of a changed row with `shape_line`,
//! and then paints the whole grid: a quad for the default background, a quad
//! per background span, every run's shaped line, and the cursor, a block
//! cursor reshaping the character under it every frame.
//!
//! The grid fills the window below a toolbar, with a 13 px monospace font:
//! about 184 columns and 51 rows in the default 1440 by 900 window.
//!
//! - `terminal-output`: a build log streams in, three lines a frame, so every
//!   row scrolls up and changes each frame.
//! - `terminal-tui`: a full-screen process monitor redraws in place: meters
//!   and a few process rows change each frame, the rest stays.
//! - `terminal-typing`: a shell prompt under a screen of earlier output, one
//!   character typed a frame, the block cursor moving with it.

use std::{cell::RefCell, rc::Rc, sync::Arc};

use gpui::{
    AnyView, App, AppContext as _, BorderStyle, Bounds, ContentMask, Context, Entity, Font,
    FontStyle, FontWeight, IntoElement, Pixels, Render, ShapedLine, StrikethroughStyle, TextAlign,
    TextRun, UnderlineStyle, Window, canvas, div, fill, font, outline, point, prelude::*, px, rgba,
    size,
};

pub fn scenarios() -> Vec<Box<dyn crate::Scenario>> {
    vec![
        Box::new(Terminal {
            name: "terminal-output",
            description: "A full-window SSH terminal canvas where a colored build log scrolls in three lines a frame, so every row changes.",
            workload: Workload::Output,
            row_views: false,
        }),
        Box::new(Terminal {
            name: "terminal-tui",
            description: "A full-window SSH terminal canvas showing a process monitor whose meters and a few process rows change each frame.",
            workload: Workload::Tui,
            row_views: false,
        }),
        Box::new(Terminal {
            name: "terminal-typing",
            description: "A full-window SSH terminal canvas under a screen of output, one character typed at the prompt a frame.",
            workload: Workload::Typing,
            row_views: false,
        }),
        Box::new(Terminal {
            name: "terminal-tui-row-views",
            description: "terminal-tui with every grid row a cached view of its own, notified only when its cells change, and the cursor a view above them.",
            workload: Workload::Tui,
            row_views: true,
        }),
        Box::new(Terminal {
            name: "terminal-typing-row-views",
            description: "terminal-typing with every grid row a cached view of its own, notified only when its cells change, and the cursor a view above them.",
            workload: Workload::Typing,
            row_views: true,
        }),
    ]
}

const FONT_PX: f32 = 13.;
const TOOLBAR_HEIGHT: f32 = 40.;
const LINES_PER_FRAME: usize = 3;

const DEFAULT_FG: u32 = 0xffd4d4d4;
const DEFAULT_BG: u32 = 0xff101014;
const GREEN: u32 = 0xff4ec96b;
const YELLOW: u32 = 0xffe5c07b;
const BLUE: u32 = 0xff61afef;
const RED: u32 = 0xffe06c75;
const CYAN: u32 = 0xff56b6c2;
const GREY: u32 = 0xff7f848e;
const SELECTED_BG: u32 = 0xff2c4f7c;
const HEADER_BG: u32 = 0xff2e7d32;

const BOLD: u8 = 1;
const ITALIC: u8 = 2;
const UNDERLINE: u8 = 4;

#[derive(Clone, Copy)]
enum Workload {
    Output,
    Tui,
    Typing,
}

struct Terminal {
    name: &'static str,
    description: &'static str,
    workload: Workload,
    row_views: bool,
}

impl crate::Scenario for Terminal {
    fn name(&self) -> &'static str {
        self.name
    }

    fn description(&self) -> &'static str {
        self.description
    }

    fn build(&self, window: &mut Window, cx: &mut App) -> AnyView {
        let workload = self.workload;
        if self.row_views {
            return RowGrid::build(workload, window, cx).into();
        }
        cx.new(|_| TerminalView {
            emulator: Emulator::new(workload),
            cache: Rc::new(RefCell::new(Cache::default())),
            metrics: Metrics::default(),
        })
        .into()
    }

    fn step(&self, root: &AnyView, _: usize, _: &mut Window, cx: &mut App) {
        if self.row_views {
            let grid: Entity<RowGrid> = root.clone().downcast().unwrap();
            grid.update(cx, |grid, cx| grid.advance(cx));
            return;
        }
        let view: Entity<TerminalView> = root.clone().downcast().unwrap();
        view.update(cx, |view, cx| {
            view.emulator.advance();
            cx.notify();
        });
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Cell {
    ch: char,
    fg: u32,
    bg: u32,
    flags: u8,
}

const BLANK: Cell = Cell {
    ch: ' ',
    fg: DEFAULT_FG,
    bg: DEFAULT_BG,
    flags: 0,
};

/// The emulator's copy of the viewport, as the terminal backend hands it out.
#[derive(Clone)]
struct Snapshot {
    cols: usize,
    rows: usize,
    cells: Vec<Cell>,
    cursor: (usize, usize),
}

impl Snapshot {
    fn row(&self, y: usize) -> &[Cell] {
        &self.cells[y * self.cols..(y + 1) * self.cols]
    }
}

/// Writes the workload's output into a grid sized by the canvas.
struct Emulator {
    workload: Workload,
    grid: Snapshot,
    frame: Option<Arc<Snapshot>>,
    lines: usize,
    tick: usize,
}

impl Emulator {
    fn new(workload: Workload) -> Self {
        Self {
            workload,
            grid: Snapshot {
                cols: 0,
                rows: 0,
                cells: Vec::new(),
                cursor: (0, 0),
            },
            frame: None,
            lines: 0,
            tick: 0,
        }
    }

    fn resize(&mut self, cols: usize, rows: usize) {
        if (cols, rows) == (self.grid.cols, self.grid.rows) {
            return;
        }
        self.grid.cols = cols;
        self.grid.rows = rows;
        self.grid.cells = vec![BLANK; cols * rows];
        self.lines = 0;
        match self.workload {
            Workload::Output => {
                for _ in 0..rows {
                    self.output_line();
                }
            }
            Workload::Tui => self.draw_monitor(),
            Workload::Typing => {
                for _ in 0..rows - 1 {
                    self.output_line();
                }
                self.prompt();
            }
        }
        self.frame = None;
    }

    /// The latest snapshot, a new one only when the grid changed since.
    fn snapshot(&mut self) -> Arc<Snapshot> {
        self.frame
            .get_or_insert_with(|| Arc::new(self.grid.clone()))
            .clone()
    }

    fn advance(&mut self) {
        if self.grid.rows == 0 {
            return;
        }
        self.tick += 1;
        match self.workload {
            Workload::Output => {
                for _ in 0..LINES_PER_FRAME {
                    self.output_line();
                }
            }
            Workload::Tui => self.draw_monitor(),
            Workload::Typing => {
                let (x, y) = self.grid.cursor;
                if x + 1 >= self.grid.cols.min(100) {
                    self.output_line();
                    self.prompt();
                } else {
                    let ch = b"cargo build --release -p bisquit-desktop "[self.tick % 41] as char;
                    self.put(x, y, ch, DEFAULT_FG, DEFAULT_BG, 0);
                    self.grid.cursor = (x + 1, y);
                }
            }
        }
        self.frame = None;
    }

    fn put(&mut self, x: usize, y: usize, ch: char, fg: u32, bg: u32, flags: u8) {
        if x < self.grid.cols && y < self.grid.rows {
            self.grid.cells[y * self.grid.cols + x] = Cell { ch, fg, bg, flags };
        }
    }

    fn write(&mut self, x: usize, y: usize, text: &str, fg: u32, bg: u32, flags: u8) -> usize {
        let mut x = x;
        for ch in text.chars() {
            self.put(x, y, ch, fg, bg, flags);
            x += 1;
        }
        x
    }

    /// Scrolls the grid up a line and writes the next build log line at the bottom.
    fn output_line(&mut self) {
        let cols = self.grid.cols;
        self.grid.cells.drain(..cols);
        self.grid.cells.extend(std::iter::repeat_n(BLANK, cols));
        let y = self.grid.rows - 1;
        let n = self.lines;
        self.lines += 1;
        const CRATES: [&str; 12] = [
            "serde",
            "tokio",
            "hyper",
            "rustls",
            "gpui",
            "taffy",
            "cosmic-text",
            "wgpu",
            "lyon",
            "image",
            "reqwest",
            "bisquit-core",
        ];
        let krate = CRATES[n % CRATES.len()];
        match n % 9 {
            0..=4 => {
                let x = self.write(3, y, "Compiling", GREEN, DEFAULT_BG, BOLD);
                self.write(
                    x + 1,
                    y,
                    &format!("{krate} v{}.{}.{}", n % 4, (n * 7) % 30, (n * 3) % 11),
                    DEFAULT_FG,
                    DEFAULT_BG,
                    0,
                );
            }
            5 => {
                let x = self.write(0, y, "warning", YELLOW, DEFAULT_BG, BOLD);
                self.write(
                    x,
                    y,
                    &format!(": unused variable: `frame_{n}` in function `paint_rows` of the renderer, consider prefixing it with an underscore"),
                    DEFAULT_FG,
                    DEFAULT_BG,
                    BOLD,
                );
            }
            6 => {
                let x = self.write(2, y, "-->", BLUE, DEFAULT_BG, BOLD);
                self.write(
                    x + 1,
                    y,
                    &format!("crates/{krate}/src/lib.rs:{}:{}", 100 + n % 900, 5 + n % 40),
                    DEFAULT_FG,
                    DEFAULT_BG,
                    0,
                );
            }
            7 => {
                let x = self.write(
                    0,
                    y,
                    &format!("{:>4} |", 100 + n % 900),
                    BLUE,
                    DEFAULT_BG,
                    BOLD,
                );
                self.write(
                    x + 1,
                    y,
                    "    let frame = window.paint_quad(fill(bounds, color(snapshot.default_background)));",
                    DEFAULT_FG,
                    DEFAULT_BG,
                    0,
                );
            }
            _ => {
                let x = self.write(4, y, "Finished", GREEN, DEFAULT_BG, BOLD);
                self.write(
                    x + 1,
                    y,
                    &format!(
                        "`release` profile [optimized + debuginfo] target(s) in {}.{:02}s",
                        n % 90,
                        n % 100
                    ),
                    DEFAULT_FG,
                    DEFAULT_BG,
                    0,
                );
            }
        }
        self.grid.cursor = (0, y);
    }

    fn prompt(&mut self) {
        let y = self.grid.rows - 1;
        let x = self.write(0, y, "root@bisquit", GREEN, DEFAULT_BG, BOLD);
        let x = self.write(x, y, ":", DEFAULT_FG, DEFAULT_BG, 0);
        let x = self.write(x, y, "~/servers/survival", BLUE, DEFAULT_BG, BOLD);
        let x = self.write(x, y, "$ ", DEFAULT_FG, DEFAULT_BG, 0);
        self.grid.cursor = (x, y);
    }

    /// Redraws the monitor in place: CPU meters and memory every frame, four
    /// process rows a frame, the selected row highlighted.
    fn draw_monitor(&mut self) {
        let cols = self.grid.cols;
        let rows = self.grid.rows;
        let t = self.tick;
        let cpus = 16;
        let meter_width = cols / 2 - 12;
        for cpu in 0..cpus {
            let y = cpu / 2;
            let x0 = (cpu % 2) * (cols / 2);
            let x = self.write(x0 + 1, y, &format!("{cpu:>2}"), CYAN, DEFAULT_BG, 0);
            let x = self.write(x, y, "[", DEFAULT_FG, DEFAULT_BG, BOLD);
            let load = (cpu * 37 + t * (cpu + 3)) % 100;
            let filled = meter_width * load / 100;
            for i in 0..meter_width {
                let (ch, fg) = if i < filled {
                    (
                        '|',
                        if i < meter_width / 2 {
                            GREEN
                        } else if i < meter_width * 3 / 4 {
                            YELLOW
                        } else {
                            RED
                        },
                    )
                } else {
                    (' ', DEFAULT_FG)
                };
                self.put(x + i, y, ch, fg, DEFAULT_BG, 0);
            }
            let x = self.write(
                x + meter_width,
                y,
                &format!("{load:>3}.{}%", t % 10),
                GREY,
                DEFAULT_BG,
                0,
            );
            self.write(x, y, "]", DEFAULT_FG, DEFAULT_BG, BOLD);
        }
        let y = cpus / 2;
        let x = self.write(1, y, "Mem", CYAN, DEFAULT_BG, 0);
        self.write(
            x,
            y,
            &format!(
                "[{:<60}{:>5}M/16.0G]",
                "|".repeat(20 + t % 30),
                6000 + t % 999
            ),
            GREEN,
            DEFAULT_BG,
            0,
        );
        let y = y + 1;
        self.write(1, y, &format!("Tasks: {}, {} thr; 3 running   Load average: 2.{:02} 1.87 1.54   Uptime: 12 days, 04:{:02}:{:02}", 180 + t % 7, 900 + t % 31, t % 100, (t / 60) % 60, t % 60), DEFAULT_FG, DEFAULT_BG, BOLD);
        let header = y + 2;
        let title = format!(
            "{:<cols$}",
            "    PID USER      PRI  NI  VIRT   RES   SHR S CPU% MEM%   TIME+  Command"
        );
        self.write(0, header, &title, 0xff000000, HEADER_BG, 0);
        let first = header + 1;
        let selected = first + 3;
        for (i, y) in (first..rows - 1).enumerate() {
            if self.lines > 0 && (i + t) % 9 > 3 && y != selected {
                continue;
            }
            let bg = if y == selected {
                SELECTED_BG
            } else {
                DEFAULT_BG
            };
            let line = format!(
                "{:>7} {:<9} {:>3} {:>3} {:>5}M {:>4}M {:>4}M {} {:>4.1} {:>4.1} {:>3}:{:02}.{:02} ",
                1000 + i * 17,
                if i % 3 == 0 { "root" } else { "minecraft" },
                20,
                0,
                1000 + (i * 97) % 9000,
                100 + (i * 31 + t) % 900,
                10 + (i * 13) % 90,
                if (i + t) % 11 == 0 { 'R' } else { 'S' },
                ((i * 7 + t * 3) % 1000) as f32 / 10.,
                ((i * 3) % 100) as f32 / 10.,
                i % 60,
                (t + i) % 60,
                t % 100,
            );
            let x = self.write(0, y, &line, DEFAULT_FG, bg, 0);
            let command = if i % 4 == 0 {
                "java -Xms2G -Xmx6G -jar paper-1.21.1.jar --nogui"
            } else {
                "/usr/lib/systemd/systemd-journald"
            };
            let x = self.write(
                x,
                y,
                command,
                if i % 4 == 0 { GREEN } else { DEFAULT_FG },
                bg,
                if i % 4 == 0 { BOLD } else { 0 },
            );
            for x in x..cols {
                self.put(x, y, ' ', DEFAULT_FG, bg, 0);
            }
        }
        let y = rows - 1;
        let mut x = 0;
        for (key, label) in [
            ("F1", "Help  "),
            ("F2", "Setup "),
            ("F3", "Search"),
            ("F4", "Filter"),
            ("F5", "Tree  "),
            ("F6", "SortBy"),
            ("F9", "Kill  "),
            ("F10", "Quit  "),
        ] {
            x = self.write(x, y, key, DEFAULT_FG, DEFAULT_BG, 0);
            x = self.write(x, y, label, 0xff000000, CYAN, 0);
        }
        self.lines += 1;
        self.grid.cursor = (0, rows - 1);
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Background {
    column: usize,
    columns: usize,
    color: u32,
}

#[derive(Clone, PartialEq, Eq)]
struct Text {
    column: usize,
    columns: usize,
    text: String,
    foreground: u32,
    flags: u8,
}

#[derive(Default)]
struct Row {
    backgrounds: Vec<Background>,
    text: Vec<Text>,
}

/// Adjacent equal backgrounds merge independently of text runs; spaces join
/// only an already-started text run, as the terminal's row builder does.
fn build_row(cells: &[Cell]) -> Row {
    let mut row = Row::default();
    let mut current: Option<Text> = None;
    for (x, cell) in cells.iter().enumerate() {
        if let Some(last) = row
            .backgrounds
            .last_mut()
            .filter(|last| last.color == cell.bg)
        {
            last.columns += 1;
        } else {
            row.backgrounds.push(Background {
                column: x,
                columns: 1,
                color: cell.bg,
            });
        }
        let compatible = current.as_ref().is_some_and(|run| {
            run.foreground == cell.fg && run.flags == cell.flags && run.column + run.columns == x
        });
        if !compatible && let Some(run) = current.take() {
            row.text.push(run);
        }
        if cell.ch == ' ' && current.is_none() {
            continue;
        }
        let run = current.get_or_insert_with(|| Text {
            column: x,
            columns: 0,
            text: String::new(),
            foreground: cell.fg,
            flags: cell.flags,
        });
        run.text.push(cell.ch);
        run.columns += 1;
    }
    if let Some(run) = current.take() {
        row.text.push(run);
    }
    row
}

/// Rows kept across snapshots, rebuilt only where their cells changed.
#[derive(Default)]
struct RowCache {
    snapshot: Option<Arc<Snapshot>>,
    rows: Vec<Arc<Row>>,
}

impl RowCache {
    fn update(&mut self, snapshot: &Arc<Snapshot>) -> &[Arc<Row>] {
        if self
            .snapshot
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, snapshot))
        {
            return &self.rows;
        }
        let compatible = self
            .snapshot
            .as_ref()
            .filter(|old| old.cols == snapshot.cols);
        self.rows.truncate(snapshot.rows);
        for y in 0..snapshot.rows {
            let unchanged = compatible.is_some_and(|old| old.row(y) == snapshot.row(y));
            if y == self.rows.len() {
                self.rows.push(Arc::new(build_row(snapshot.row(y))));
            } else if !unchanged {
                self.rows[y] = Arc::new(build_row(snapshot.row(y)));
            }
        }
        self.snapshot = Some(snapshot.clone());
        &self.rows
    }
}

#[derive(Default)]
struct Cache {
    rows: RowCache,
    shaped: Vec<(Arc<Row>, Vec<ShapedLine>)>,
}

#[derive(Clone, Copy, Default)]
struct Metrics {
    width: f32,
    height: f32,
    baseline: f32,
}

impl Metrics {
    /// The cell of the terminal's font, as the terminal measures it.
    fn measure(window: &Window) -> Self {
        let text = window.text_system();
        let font_id = text.resolve_font(&base_font());
        let font_px = px(FONT_PX);
        let width = f32::from(text.layout_width(font_id, font_px, 'M')).max(1.);
        let ascent = f32::from(text.ascent(font_id, font_px)).abs();
        let descent = f32::from(text.descent(font_id, font_px)).abs();
        Metrics {
            width,
            height: (ascent + descent).ceil().max(1.),
            baseline: ascent,
        }
    }

    /// The columns and rows that fit in `size`.
    fn grid(&self, size: gpui::Size<Pixels>) -> (usize, usize) {
        let cols = (f32::from(size.width) / self.width).floor().max(20.) as usize;
        let rows = (f32::from(size.height) / self.height).floor().max(4.) as usize;
        (cols, rows)
    }
}

struct TerminalView {
    emulator: Emulator,
    cache: Rc<RefCell<Cache>>,
    metrics: Metrics,
}

fn color(value: u32) -> gpui::Hsla {
    rgba(value.rotate_left(8)).into()
}

fn base_font() -> Font {
    font("Lilex")
}

fn shape(
    text: &str,
    mut face: Font,
    foreground: u32,
    flags: u8,
    window: &mut Window,
) -> ShapedLine {
    if flags & BOLD != 0 {
        face.weight = FontWeight::BOLD;
    }
    if flags & ITALIC != 0 {
        face.style = FontStyle::Italic;
    }
    let run = TextRun {
        len: text.len(),
        font: face,
        color: color(foreground),
        background_color: None,
        underline: (flags & UNDERLINE != 0).then_some(UnderlineStyle {
            thickness: px(1.),
            color: Some(color(foreground)),
            wavy: false,
        }),
        strikethrough: None::<StrikethroughStyle>,
    };
    window
        .text_system()
        .shape_line(text.to_owned().into(), px(FONT_PX), &[run], None)
}

fn draw(
    line: &ShapedLine,
    origin: gpui::Point<Pixels>,
    metrics: Metrics,
    window: &mut Window,
    cx: &mut App,
) {
    let offset = metrics.baseline
        - f32::from(line.ascent)
        - (metrics.height - f32::from(line.ascent + line.descent)) / 2.;
    let _ = line.paint(
        point(origin.x, origin.y + px(offset)),
        px(metrics.height),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

fn paint(
    snapshot: &Arc<Snapshot>,
    cache: &mut Cache,
    bounds: Bounds<Pixels>,
    metrics: Metrics,
    window: &mut Window,
    cx: &mut App,
) {
    let Metrics { width, height, .. } = metrics;
    window.paint_quad(fill(bounds, color(DEFAULT_BG)));
    let rows = cache.rows.update(snapshot);
    cache.shaped.truncate(rows.len());
    for y in 0..snapshot.rows {
        if y as f32 * height >= f32::from(bounds.size.height) {
            break;
        }
        let row = &rows[y];
        if cache
            .shaped
            .get(y)
            .is_none_or(|(previous, _)| !Arc::ptr_eq(previous, row))
        {
            let lines = row
                .text
                .iter()
                .map(|run| shape(&run.text, base_font(), run.foreground, run.flags, window))
                .collect();
            if y == cache.shaped.len() {
                cache.shaped.push((row.clone(), lines));
            } else {
                cache.shaped[y] = (row.clone(), lines);
            }
        }
        for span in &row.backgrounds {
            window.paint_quad(fill(
                Bounds::new(
                    point(
                        bounds.left() + px(span.column as f32 * width),
                        bounds.top() + px(y as f32 * height),
                    ),
                    size(px(span.columns as f32 * width), px(height)),
                ),
                color(span.color),
            ));
        }
        for (run, line) in row.text.iter().zip(&cache.shaped[y].1) {
            let origin = point(
                bounds.left() + px(run.column as f32 * width),
                bounds.top() + px(y as f32 * height),
            );
            draw(line, origin, metrics, window, cx);
        }
    }
    let (x, y) = snapshot.cursor;
    let Some(cell) = snapshot.cells.get(y * snapshot.cols + x) else {
        return;
    };
    let origin = point(
        bounds.left() + px(x as f32 * width),
        bounds.top() + px(y as f32 * height),
    );
    let full = Bounds::new(origin, size(px(width), px(height)));
    if window.is_window_active() {
        window.paint_quad(fill(full, color(DEFAULT_FG)));
        if cell.ch != ' ' {
            let line = shape(&cell.ch.to_string(), base_font(), cell.bg, 0, window);
            draw(&line, origin, metrics, window, cx);
        }
    } else {
        window.paint_quad(outline(full, color(DEFAULT_FG), BorderStyle::Solid));
    }
}

impl TerminalView {
    fn grid(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let painted = cx.entity();
        canvas(
            move |bounds, window, cx| {
                entity.update(cx, |view, _| {
                    view.metrics = Metrics::measure(window);
                    let (cols, rows) = view.metrics.grid(bounds.size);
                    view.emulator.resize(cols, rows);
                    view.emulator.snapshot()
                })
            },
            move |bounds, snapshot: Arc<Snapshot>, window, cx| {
                let view = painted.read(cx);
                let cache = view.cache.clone();
                let metrics = view.metrics;
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    paint(
                        &snapshot,
                        &mut cache.borrow_mut(),
                        bounds,
                        metrics,
                        window,
                        cx,
                    )
                });
            },
        )
        .size_full()
    }
}

impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(gpui::black())
            .child(toolbar())
            .child(div().flex_1().min_h_0().child(self.grid(cx)))
    }
}

/// The grid of `*-row-views`: each row a cached view repainted only when its
/// cells change, the cursor a view of its own above them.
struct RowGrid {
    emulator: Emulator,
    rows: RowCache,
    row_views: Vec<Entity<RowView>>,
    cursor: Entity<CursorView>,
    metrics: Metrics,
}

struct RowView {
    row: Arc<Row>,
    shaped: Rc<RefCell<Option<Vec<ShapedLine>>>>,
    metrics: Metrics,
}

struct CursorView {
    position: (usize, usize),
    cell: Cell,
    metrics: Metrics,
}

impl RowGrid {
    fn build(workload: Workload, window: &mut Window, cx: &mut App) -> Entity<Self> {
        let metrics = Metrics::measure(window);
        let mut viewport = window.viewport_size();
        viewport.height -= px(TOOLBAR_HEIGHT);
        let (cols, rows) = metrics.grid(viewport);
        let mut emulator = Emulator::new(workload);
        emulator.resize(cols, rows);
        let snapshot = emulator.snapshot();
        let mut cache = RowCache::default();
        let row_views = cache
            .update(&snapshot)
            .iter()
            .map(|row| {
                let row = row.clone();
                cx.new(|_| RowView {
                    row,
                    shaped: Rc::default(),
                    metrics,
                })
            })
            .collect();
        let (x, y) = snapshot.cursor;
        let cursor = cx.new(|_| CursorView {
            position: (x, y),
            cell: snapshot.cells[y * cols + x],
            metrics,
        });
        cx.new(|_| RowGrid {
            emulator,
            rows: cache,
            row_views,
            cursor,
            metrics,
        })
    }

    /// Takes the emulator's next snapshot and notifies the rows that changed.
    fn advance(&mut self, cx: &mut Context<Self>) {
        self.emulator.advance();
        let snapshot = self.emulator.snapshot();
        let rows = self.rows.update(&snapshot);
        for (view, row) in self.row_views.iter().zip(rows) {
            if !Arc::ptr_eq(&view.read(cx).row, row) {
                view.update(cx, |view, cx| {
                    view.row = row.clone();
                    view.shaped = Rc::default();
                    cx.notify();
                });
            }
        }
        let (x, y) = snapshot.cursor;
        let cell = snapshot.cells[y * snapshot.cols + x];
        self.cursor.update(cx, |cursor, cx| {
            if cursor.position != (x, y) || cursor.cell != cell {
                cursor.position = (x, y);
                cursor.cell = cell;
                cx.notify();
            }
        });
    }
}

impl Render for RowGrid {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let height = px(self.metrics.height);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(gpui::black())
            .child(toolbar())
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .bg(color(DEFAULT_BG))
                    .children(self.row_views.iter().map(|view| {
                        AnyView::from(view.clone())
                            .cached(gpui::StyleRefinement::default().w_full().h(height))
                    }))
                    .child(
                        AnyView::from(self.cursor.clone()).cached(
                            gpui::StyleRefinement::default()
                                .absolute()
                                .top_0()
                                .left_0()
                                .size_full(),
                        ),
                    ),
            )
    }
}

impl Render for RowView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let row = self.row.clone();
        let shaped = self.shaped.clone();
        let metrics = self.metrics;
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let Metrics { width, height, .. } = metrics;
                for span in &row.backgrounds {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(bounds.left() + px(span.column as f32 * width), bounds.top()),
                            size(px(span.columns as f32 * width), px(height)),
                        ),
                        color(span.color),
                    ));
                }
                let mut shaped = shaped.borrow_mut();
                let lines = shaped.get_or_insert_with(|| {
                    row.text
                        .iter()
                        .map(|run| shape(&run.text, base_font(), run.foreground, run.flags, window))
                        .collect()
                });
                for (run, line) in row.text.iter().zip(lines.iter()) {
                    let origin = point(bounds.left() + px(run.column as f32 * width), bounds.top());
                    draw(line, origin, metrics, window, cx);
                }
            },
        )
        .size_full()
    }
}

impl Render for CursorView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (x, y) = self.position;
        let cell = self.cell;
        let metrics = self.metrics;
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let origin = point(
                    bounds.left() + px(x as f32 * metrics.width),
                    bounds.top() + px(y as f32 * metrics.height),
                );
                let full = Bounds::new(origin, size(px(metrics.width), px(metrics.height)));
                window.paint_quad(fill(full, color(DEFAULT_FG)));
                if cell.ch != ' ' {
                    let line = shape(&cell.ch.to_string(), base_font(), cell.bg, 0, window);
                    draw(&line, origin, metrics, window, cx);
                }
            },
        )
        .size_full()
    }
}

fn toolbar() -> impl IntoElement {
    div()
        .h(px(TOOLBAR_HEIGHT))
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .text_sm()
        .text_color(gpui::white())
        .child("survival-01")
        .child(div().text_color(color(GREEN)).child("Connected"))
        .child(div().flex_1())
        .child("Reconnect")
        .child("Disconnect")
}
