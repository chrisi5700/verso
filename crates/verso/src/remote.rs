//! Remote control: whether phones can reach the chats, and the page to pair
//! them.

use crate::agent::framed;
use crate::theme::{self, rgb, ui};
use crate::window::{icon, muted, segment, segments};
use crate::{markdown, math, settings};
use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    App, Bounds, Context, FontWeight, Global, SharedString, Subscription, Task, Window, canvas,
    div, fill, point, prelude::*, px, size,
};
use qrcodegen::{QrCode, QrCodeEcc};
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use verso_remote::{Call, Devices, Math, PORT, Picture, Server, Unreachable};

/// Somewhat less than a code can be used.
const SHOW_CODE: Duration = Duration::from_secs(9 * 60);
/// In hours. None means until Verso is closed.
const LASTS: [Option<u64>; 3] = [Some(8), Some(24), None];
/// How often to try whether the port is free.
const TRIES: usize = 8;
const BETWEEN_TRIES: Duration = Duration::from_millis(250);
/// How often the page looks which devices are connected.
const LOOK: Duration = Duration::from_secs(5);

/// Formulas look the same on the phone as here.
const MATH: Math = Math {
    prepare: |text| markdown::prepare(text).into_owned(),
    draw: |source, display| {
        let formula = math::typeset(source, display)?;
        let svg = String::from_utf8(formula.svg.to_vec()).ok()?;
        Some(Picture {
            // What has no colour of its own is like the text around it.
            svg: svg.replace("rgba(0,0,0,1)", "currentColor"),
            width: formula.width,
            height: formula.height,
            depth: formula.height - formula.baseline,
        })
    },
};

struct Remote {
    devices: Arc<Devices>,
    server: Option<Server>,
    starting: bool,
    problem: Option<SharedString>,
    lasts: Option<u64>,
    /// The link that pairs the next device.
    link: Option<String>,
    /// What phones want, for the only listener.
    calls: mpsc::UnboundedSender<Call>,
    listener: Option<mpsc::UnboundedReceiver<Call>>,
    _start: Task<()>,
    _end: Task<()>,
    _hide: Task<()>,
}

impl Global for Remote {}

pub fn init(cx: &mut App) {
    // Tests keep nothing.
    let directory = settings::path(cx).and(dirs::data_local_dir());
    let file = directory.map(|directory| directory.join("verso").join("devices.json"));
    let (calls, listener) = mpsc::unbounded();
    cx.set_global(Remote {
        devices: Arc::new(Devices::open(file)),
        server: None,
        starting: false,
        problem: None,
        lasts: LASTS[0],
        link: None,
        calls,
        listener: Some(listener),
        _start: Task::ready(()),
        _end: Task::ready(()),
        _hide: Task::ready(()),
    });
}

/// Calls `called` with everything that phones want.
pub fn follow<T: 'static>(
    window: &Window,
    cx: &mut Context<T>,
    called: impl Fn(&mut T, Call, &mut Window, &mut Context<T>) + 'static,
) -> Task<()> {
    let listener = cx.global_mut::<Remote>().listener.take();
    cx.spawn_in(window, async move |this, cx| {
        let Some(mut calls) = listener else {
            return;
        };
        while let Some(call) = calls.next().await {
            let done = this.update_in(cx, |this, window, cx| {
                // It may have been turned off while this was on the way.
                if is_on(cx) {
                    called(this, call, window, cx);
                }
            });
            if done.is_err() {
                return;
            }
        }
    })
}

/// Tells phones that something in the chats is different.
pub fn changed(cx: &App) {
    if let Some(server) = &cx.global::<Remote>().server {
        server.changed();
    }
}

pub fn is_on(cx: &App) -> bool {
    cx.global::<Remote>().server.is_some()
}

pub fn turn(on: bool, cx: &mut App) {
    if !on {
        turn_off(cx);
        return;
    }
    let remote = cx.global_mut::<Remote>();
    if remote.server.is_some() || remote.starting {
        return;
    }
    remote.starting = true;
    remote.problem = None;
    let address = cx
        .background_executor()
        .spawn(async { verso_remote::address() });
    let start = cx.spawn(async move |cx| {
        let address = address.await.map_err(unreachable);
        let mut tries = TRIES;
        while !cx.update(|cx| start(&address, tries == 0, cx)) {
            tries -= 1;
            cx.background_executor().timer(BETWEEN_TRIES).await;
        }
    });
    cx.global_mut::<Remote>()._start = start;
}

/// Returns whether that is settled, or worth another try. The port can still be
/// taken for a moment after remote control was turned off.
fn start(address: &Result<Ipv4Addr, String>, last: bool, cx: &mut App) -> bool {
    let remote = cx.global_mut::<Remote>();
    let calls = remote.calls.clone();
    // Fails only while Verso is closing.
    let call = move |call| drop(calls.unbounded_send(call));
    let server = address.clone().and_then(|address| {
        let address = SocketAddr::from((address, PORT));
        match Server::start(address, remote.devices.clone(), MATH, call) {
            Ok(server) => Ok(Some(server)),
            Err(error) => match error.kind() {
                ErrorKind::AddrInUse if !last => Ok(None),
                ErrorKind::AddrInUse => Err("Another Verso has remote control on".into()),
                ErrorKind::AddrNotAvailable => Err(unreachable(Unreachable::NotConnected)),
                _ => Err(format!("Remote control could not start: {error}")),
            },
        }
    });
    remote.starting = matches!(server, Ok(None));
    match server {
        Ok(None) => return false,
        Ok(Some(server)) => {
            remote.server = Some(server);
            if remote.devices.all().is_empty() {
                show_code(cx);
            }
            end_later(cx);
        }
        Err(problem) => remote.problem = Some(problem.into()),
    }
    true
}

fn unreachable(why: Unreachable) -> String {
    match why {
        Unreachable::NotInstalled => {
            "Tailscale was not found. It connects your phone to this computer from everywhere, \
             and has to be installed on both."
        }
        Unreachable::NotConnected => {
            "Tailscale is not connected. Turn it on and sign in on this computer."
        }
    }
    .into()
}

fn turn_off(cx: &mut App) {
    let remote = cx.global_mut::<Remote>();
    remote.server = None;
    remote.starting = false;
    remote.link = None;
    remote.devices.forget_code();
    remote._start = Task::ready(());
}

/// It is easily forgotten that it is on.
fn end_later(cx: &mut App) {
    let end = match cx.global::<Remote>().lasts {
        Some(hours) => cx.spawn(async move |cx| {
            let time = Duration::from_secs(hours * 60 * 60);
            cx.background_executor().timer(time).await;
            cx.update(turn_off);
        }),
        None => Task::ready(()),
    };
    cx.global_mut::<Remote>()._end = end;
}

/// Shows a code that pairs one device.
fn show_code(cx: &mut App) {
    let hide = cx.spawn(async move |cx| {
        cx.background_executor().timer(SHOW_CODE).await;
        cx.update(|cx| cx.global_mut::<Remote>().link = None);
    });
    let remote = cx.global_mut::<Remote>();
    let Some(server) = &remote.server else {
        return;
    };
    match remote.devices.new_code() {
        Ok(code) => {
            remote.link = Some(server.link(&code));
            remote._hide = hide;
        }
        Err(error) => remote.problem = Some(error.to_string().into()),
    }
}

/// The code was used.
pub fn paired(cx: &mut App) {
    cx.global_mut::<Remote>().link = None;
}

pub struct RemotePage {
    _follows: Subscription,
    _looks: Task<()>,
}

impl RemotePage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            _follows: cx.observe_global::<Remote>(|_, cx| cx.notify()),
            _looks: cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(LOOK).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        return;
                    }
                }
            }),
        }
    }

    fn pairing(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let remote = cx.global::<Remote>();
        let Some(link) = &remote.link else {
            let pair = framed(segment("Pair a phone", true));
            let pair = pair.on_click(cx.listener(|_, _, _, cx| show_code(cx)));
            return div().flex().child(pair).into_any_element();
        };
        let steps = [
            "1.  Install Tailscale on the phone, and sign in with the same account as here.",
            "2.  Scan this code with the camera of the phone.",
            "3.  Open the link in the browser. Add the page to the home screen to find it again.",
        ];
        div()
            .flex()
            .flex_wrap()
            .gap_5()
            .children(code(link))
            .child(
                div()
                    .flex_1()
                    .min_w(ui(240.))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(steps)
                    .child(muted_text("The code works once, and for a few minutes.")),
            )
            .into_any_element()
    }

    fn devices(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let remote = cx.global::<Remote>();
        let on = remote.server.is_some();
        let devices = remote.devices.all();
        let none = devices.is_empty();
        let rows = devices.into_iter().enumerate().map(|(index, device)| {
            let connected = on && device.is_connected();
            let since = jiff::Timestamp::from_second(device.since as i64).unwrap_or_default();
            let since = since.to_zoned_datetime(jiff::tz::TimeZone::system());
            let state = match connected {
                true => "Connected".to_owned(),
                false => format!("Paired on {}", since.strftime("%-d %B %Y")),
            };
            let colour = if connected {
                theme::ADDED
            } else {
                theme::MUTED
            };
            let name = device.name.clone();
            let remove = framed(segment("Remove", false));
            let remove = remove.on_click(cx.listener(move |_, _, _, cx| {
                let remote = cx.global_mut::<Remote>();
                if let Err(error) = remote.devices.remove(&device) {
                    let problem = format!("The device may come back after a restart: {error}");
                    remote.problem = Some(problem.into());
                }
            }));
            div()
                .flex()
                .items_center()
                .gap_3()
                .py(ui(8.))
                .border_t_1()
                .border_color(rgb(theme::ROW_LINE))
                .child(icon("smartphone", 16., colour))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .child(muted(state))
                .child(div().id(("remove-device", index)).child(remove))
        });
        div()
            .flex()
            .flex_col()
            .child(heading("Paired devices").pb(ui(8.)))
            .children(rows)
            .children(none.then(|| muted("None yet")))
    }
}

fn heading(text: &'static str) -> gpui::Div {
    div().font_weight(FontWeight::SEMIBOLD).child(text)
}

/// Text that can take several lines.
fn muted_text(text: &'static str) -> gpui::Div {
    div().text_color(rgb(theme::MUTED)).child(text)
}

/// A link as a picture for cameras. It is black on white in every theme, as
/// not all of them read it otherwise.
fn code(link: &str) -> Option<impl IntoElement + use<>> {
    const MODULE: f32 = 5.;
    /// The space around it that cameras need.
    const QUIET: i32 = 4;
    // Fails only for a text that is much longer.
    let code = QrCode::encode_text(link, QrCodeEcc::Medium).ok()?;
    let side = px((code.size() + 2 * QUIET) as f32 * MODULE);
    let modules = canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            for y in 0..code.size() {
                let mut x = 0;
                while x < code.size() {
                    let start = x;
                    while x < code.size() && code.get_module(x, y) {
                        x += 1;
                    }
                    if x > start {
                        let at = |of: i32| px((of + QUIET) as f32 * MODULE);
                        let corner = bounds.origin + point(at(start), at(y));
                        let size = size(px((x - start) as f32 * MODULE), px(MODULE));
                        window.paint_quad(fill(Bounds::new(corner, size), gpui::black()));
                    }
                    x += 1;
                }
            }
        },
    );
    let modules = modules.size_full();
    let frame = div().flex_none().size(side).rounded(px(6.));
    Some(frame.bg(gpui::white()).child(modules))
}

impl Render for RemotePage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let remote = cx.global::<Remote>();
        let on = remote.server.is_some();
        let starting = remote.starting;
        let lasts = remote.lasts;
        let address = remote.server.as_ref().map(|server| server.address());
        let problem = remote.problem.clone();
        let switch = [("Off", false), ("On", true)].map(|(name, turned)| {
            let chosen = turned == (on || starting);
            segment(name, chosen).on_click(cx.listener(move |_, _, _, cx| turn(turned, cx)))
        });
        let ends = LASTS.map(|hours| {
            let name = match hours {
                Some(hours) => format!("{hours} hours"),
                None => "Not by itself".into(),
            };
            segment(name, hours == lasts).on_click(cx.listener(move |_, _, _, cx| {
                cx.global_mut::<Remote>().lasts = hours;
                if is_on(cx) {
                    end_later(cx);
                }
            }))
        });
        let row = |name: &'static str| {
            let name = div().w(ui(160.)).flex_none().child(name);
            div().flex().items_center().gap_3().child(name)
        };
        let page = div()
            .w_full()
            .max_w(ui(760.))
            .flex_none()
            .flex()
            .flex_col()
            .gap_4()
            .child(heading("Remote control").text_size(ui(16.)))
            .child(muted_text(
                "Follow the chats on your phone, write to the agents and answer them, while they \
                 work on this computer. It has to stay awake, with Verso open.",
            ))
            .child(
                row("Remote control")
                    .child(segments().children(switch))
                    .children(starting.then(|| muted("Starting"))),
            )
            .child(row("Turns off after").child(segments().children(ends)))
            .children(problem.map(|why| div().text_color(rgb(theme::REMOVED)).child(why)))
            .when(on, |page| page.child(self.pairing(cx)))
            .children(address.map(|address| muted(format!("http://{address}"))))
            .child(self.devices(cx))
            .child(muted_text(
                "Phones reach this computer through your Tailscale network, which encrypts \
                 everything. A paired phone can have agents run commands here, so remove one that \
                 you lose. What an agent may always do can only be allowed on this computer.",
            ));
        div()
            .id("remote")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(ui(20.))
            .flex()
            .flex_col()
            .items_center()
            .child(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formulas_have_the_colour_of_the_text() {
        let picture = (MATH.draw)(r"\textcolor{red}{x} + \frac{1}{2}", false).unwrap();
        assert!(picture.svg.contains("currentColor") && picture.svg.contains("rgba(255,0,0,1)"));
        assert!(!picture.svg.contains("rgba(0,0,0"));
        assert!(picture.depth > 0. && picture.depth < picture.height);
        assert_eq!((MATH.prepare)(r"\(a\) for $5"), "$a$ for $5");
    }
}
