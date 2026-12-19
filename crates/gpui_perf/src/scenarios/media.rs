//! Screens drawn mostly from icons and images: a server list whose rows each
//! show an avatar image and two tinted SVG icons, and a still screen with a
//! few small animations running in it, as a loading spinner, a progress bar
//! and a pulsing status icon do.
//!
//! - `media-icon-rows`: 200 rows in a scrolled list, one row's status (its
//!   icon's path and tint) changing every frame, the list's view drawn again;
//! - `media-icon-rows-virtual`: the same updates with a uniform list and a
//!   view per server, notifying only the server whose status changed;
//! - `media-icon-rows-visible` and `media-icon-rows-visible-virtual`: both
//!   versions updating only rows visible in the default window;
//! - `media-animations`: the same rows, still, in a view of their own, beside
//!   a header with three spinners, a progress bar and a pulsing icon running
//!   with `with_animation`.

use std::{f32::consts::TAU, time::Duration};

use gpui::{
    Animation, AnimationExt as _, AnyElement, AnyView, App, AppContext as _, Context, Entity, Hsla,
    IntoElement, ObjectFit, Render, SharedString, Window, div, hsla, img, prelude::*, px, svg,
    uniform_list,
};

pub fn scenarios() -> Vec<Box<dyn crate::Scenario>> {
    vec![
        Box::new(IconRows(Updates::All)),
        Box::new(VirtualIconRows(Updates::All)),
        Box::new(IconRows(Updates::Visible)),
        Box::new(VirtualIconRows(Updates::Visible)),
        Box::new(Animations),
    ]
}

const ROWS: usize = 200;
const AVATARS: usize = 8;
/// Side of an avatar's source image, in pixels.
const AVATAR_SIDE: u32 = 64;

const STATUS_ICONS: [&str; 3] = ["icons/check.svg", "icons/circle.svg", "icons/square.svg"];
const STATUS_COLORS: [Hsla; 3] = [
    hsla(0.38, 0.6, 0.45, 1.),
    hsla(0.12, 0.85, 0.5, 1.),
    hsla(0., 0.7, 0.55, 1.),
];
const TEXT: Hsla = hsla(0.6, 0.2, 0.15, 1.);
const MUTED: Hsla = hsla(0.6, 0.1, 0.45, 1.);
const BORDER: Hsla = hsla(0.6, 0.13, 0.88, 1.);
const ACCENT: Hsla = hsla(0.6, 0.8, 0.52, 1.);

/// The bytes of avatar `path` (`avatars/<n>.bmp`): a 64 × 64 BMP whose
/// colors depend on `n`, served by the harness's asset source.
pub fn avatar(path: &str) -> Option<Vec<u8>> {
    let seed: u32 = path
        .strip_prefix("avatars/")?
        .strip_suffix(".bmp")?
        .parse()
        .ok()?;
    let side = AVATAR_SIDE;
    let pixel_bytes = side * side * 3;
    let mut bytes = Vec::with_capacity(54 + pixel_bytes as usize);
    let header: [u32; 3] = [54 + pixel_bytes, 0, 54];
    bytes.extend_from_slice(b"BM");
    for field in header {
        bytes.extend_from_slice(&field.to_le_bytes());
    }
    bytes.extend_from_slice(&40u32.to_le_bytes());
    bytes.extend_from_slice(&side.to_le_bytes());
    bytes.extend_from_slice(&side.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&24u16.to_le_bytes());
    for field in [0, pixel_bytes, 2835, 2835, 0, 0] {
        bytes.extend_from_slice(&field.to_le_bytes());
    }
    for y in 0..side {
        for x in 0..side {
            let ring = (x as i32 - 32).pow(2) + (y as i32 - 24).pow(2) < 160;
            let [b, g, r] = if ring {
                [230, 230, 240]
            } else {
                [
                    (seed * 37 + y) as u8,
                    (seed * 71 + x) as u8,
                    (seed * 113) as u8,
                ]
            };
            bytes.extend_from_slice(&[b, g, r]);
        }
    }
    Some(bytes)
}

/// A server, as a row of the list shows it.
struct Server {
    name: SharedString,
    detail: SharedString,
    avatar: SharedString,
    status: usize,
}

fn servers() -> Vec<Server> {
    (0..ROWS)
        .map(|ix| Server {
            name: format!("Server {}", ix + 1).into(),
            detail: format!(
                "10.0.{}.{} · Paper 1.21 · {} players",
                ix / 40,
                ix % 40,
                ix % 17
            )
            .into(),
            avatar: format!("avatars/{}.bmp", ix % AVATARS).into(),
            status: ix % STATUS_ICONS.len(),
        })
        .collect()
}

/// A row: an avatar, a name over a line of detail, a status icon tinted by
/// the status, and a button with an icon.
fn row(ix: usize, server: &Server) -> gpui::Stateful<gpui::Div> {
    div()
        .id(("server", ix))
        .flex()
        .items_center()
        .gap_3()
        .h(px(44.))
        .px_4()
        .border_b_1()
        .border_color(BORDER)
        .hover(|style| style.bg(BORDER))
        .child(
            img(server.avatar.clone())
                .size(px(28.))
                .rounded_full()
                .object_fit(ObjectFit::Cover),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .child(div().text_sm().text_color(TEXT).child(server.name.clone()))
                .child(
                    div()
                        .text_xs()
                        .text_color(MUTED)
                        .child(server.detail.clone()),
                ),
        )
        .child(
            svg()
                .path(STATUS_ICONS[server.status])
                .size(px(14.))
                .text_color(STATUS_COLORS[server.status]),
        )
        .child(
            div()
                .id(("more", ix))
                .p_1()
                .rounded_md()
                .hover(|style| style.bg(BORDER))
                .child(
                    svg()
                        .path("icons/arrow.svg")
                        .size(px(16.))
                        .text_color(MUTED),
                ),
        )
}

struct ServerList {
    servers: Vec<Server>,
}

impl Render for ServerList {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("servers")
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .overflow_y_scroll()
            .bg(gpui::white())
            .children(
                self.servers
                    .iter()
                    .enumerate()
                    .map(|(ix, server)| row(ix, server)),
            )
    }
}

enum Updates {
    All,
    Visible,
}

impl Updates {
    fn row(&self, frame: usize) -> usize {
        let count = match self {
            Self::All => ROWS,
            Self::Visible => 20,
        };
        frame * 7 % count
    }
}

struct IconRows(Updates);

impl crate::Scenario for IconRows {
    fn name(&self) -> &'static str {
        match self.0 {
            Updates::All => "media-icon-rows",
            Updates::Visible => "media-icon-rows-visible",
        }
    }

    fn description(&self) -> &'static str {
        "200 rows with an avatar image and two tinted SVG icons each, one row's status icon and tint changing every frame."
    }

    fn build(&self, _: &mut Window, cx: &mut App) -> AnyView {
        cx.new(|_| ServerList { servers: servers() }).into()
    }

    fn step(&self, root: &AnyView, frame: usize, _: &mut Window, cx: &mut App) {
        let list: Entity<ServerList> = root.clone().downcast().unwrap();
        list.update(cx, |list, cx| {
            let server = &mut list.servers[self.0.row(frame)];
            server.status = (server.status + 1) % STATUS_ICONS.len();
            cx.notify();
        });
    }
}

struct ServerRow {
    ix: usize,
    server: Server,
}

impl Render for ServerRow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // The flex column in IconRows shrinks each 44px row down to 43px.
        row(self.ix, &self.server).w_full().h(px(43.))
    }
}

struct VirtualServers {
    rows: std::rc::Rc<[Entity<ServerRow>]>,
}

impl Render for VirtualServers {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows.clone();
        uniform_list("servers", rows.len(), move |range, _, _| {
            rows[range].to_vec()
        })
        .size_full()
        .bg(gpui::white())
    }
}

struct VirtualIconRows(Updates);

impl crate::Scenario for VirtualIconRows {
    fn name(&self) -> &'static str {
        match self.0 {
            Updates::All => "media-icon-rows-virtual",
            Updates::Visible => "media-icon-rows-visible-virtual",
        }
    }

    fn description(&self) -> &'static str {
        match self.0 {
            Updates::All => {
                "The same status changes as media-icon-rows, with a uniform_list and a view per server."
            }
            Updates::Visible => {
                "A uniform_list of 200 servers with a view per row, updating one of the first 20 each frame."
            }
        }
    }

    fn build(&self, _: &mut Window, cx: &mut App) -> AnyView {
        let rows = servers()
            .into_iter()
            .enumerate()
            .map(|(ix, server)| cx.new(|_| ServerRow { ix, server }))
            .collect();
        cx.new(|_| VirtualServers { rows }).into()
    }

    fn step(&self, root: &AnyView, frame: usize, _: &mut Window, cx: &mut App) {
        let list = root.clone().downcast::<VirtualServers>().unwrap();
        let row = list.read(cx).rows[self.0.row(frame)].clone();
        row.update(cx, |row, cx| {
            row.server.status = (row.server.status + 1) % STATUS_ICONS.len();
            cx.notify();
        });
    }
}

/// A ring of eight dots fading in turn, as a loading spinner draws one.
fn spinner(id: usize, size: f32) -> AnyElement {
    let dot = (size * 0.2).max(2.);
    let radius = (size - dot) / 2.;
    let center = size / 2.;
    div()
        .relative()
        .size(px(size))
        .with_animation(
            ("spinner", id),
            Animation::new(Duration::from_millis(900)).repeat(),
            move |container, delta| {
                container.children((0..8).map(move |i| {
                    let angle = i as f32 / 8. * TAU;
                    let phase = (delta - i as f32 / 8.).rem_euclid(1.);
                    div()
                        .absolute()
                        .left(px(center + radius * angle.cos() - dot / 2.))
                        .top(px(center + radius * angle.sin() - dot / 2.))
                        .size(px(dot))
                        .rounded_full()
                        .bg(ACCENT)
                        .opacity(0.15 + 0.85 * (1. - phase))
                }))
            },
        )
        .into_any_element()
}

/// The header above the list: a title, three spinners, a progress bar
/// filling over three seconds and a status icon pulsing.
struct Screen {
    list: Entity<ServerList>,
}

impl Render for Screen {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .h(px(48.))
                    .px_4()
                    .border_b_1()
                    .border_color(BORDER)
                    .child(
                        svg()
                            .path("icons/star.svg")
                            .size(px(16.))
                            .text_color(ACCENT),
                    )
                    .child(div().text_color(TEXT).child("Servers"))
                    .children((0..3).map(|ix| spinner(ix, 18.)))
                    .child(div().w(px(160.)).h(px(6.)).rounded_full().bg(BORDER).child(
                        div().h_full().rounded_full().bg(ACCENT).with_animation(
                            "progress",
                            Animation::new(Duration::from_secs(3)).repeat(),
                            |bar, delta| bar.w(px(160. * delta)),
                        ),
                    ))
                    .child(
                        svg()
                            .path("icons/circle.svg")
                            .size(px(12.))
                            .text_color(STATUS_COLORS[0])
                            .with_animation(
                                "pulse",
                                Animation::new(Duration::from_millis(1200)).repeat(),
                                |icon, delta| {
                                    icon.text_color(
                                        STATUS_COLORS[0]
                                            .opacity(0.4 + 0.6 * (delta * TAU).cos().abs()),
                                    )
                                },
                            ),
                    ),
            )
            .child(self.list.clone())
    }
}

struct Animations;

impl crate::Scenario for Animations {
    fn name(&self) -> &'static str {
        "media-animations"
    }

    fn description(&self) -> &'static str {
        "The 200 icon rows still, in a view of their own, under a header running three spinners, a progress bar and a pulsing icon."
    }

    fn build(&self, _: &mut Window, cx: &mut App) -> AnyView {
        let list = cx.new(|_| ServerList { servers: servers() });
        cx.new(|_| Screen { list }).into()
    }

    fn step(&self, _: &AnyView, _: usize, window: &mut Window, cx: &mut App) {
        // The test platform draws a dirty window without running what was
        // scheduled for the next frame: the animation frames the header asked
        // for notify it here, as a platform's frame callback does first.
        window.simulate_next_frame(cx);
    }
}
