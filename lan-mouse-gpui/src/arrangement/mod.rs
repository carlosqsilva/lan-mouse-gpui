//! Shows where the devices are next to the displays of this computer, and
//! moves them by dragging.

mod layout;

use gpui_kit::component::ActiveTheme;
use gpui_kit::{prelude::FluentBuilder, *};
use lan_mouse_ipc::{ClientHandle, DisplayGeometry, FrontendRequest};

use crate::{client_row::device_name, daemon::Daemon};
use layout::{Block, Placement, Rect, View, block, drop_target, natural_size};

const HEIGHT: f32 = 220.;
const MARGIN: f64 = 10.;
/// height of a line of text in a block
const LINE_HEIGHT: f64 = 16.;
/// how close to another end a dragged device is aligned with it, on screen
const SNAP: f64 = 8.;

/// the user wants to see the settings of a device
pub struct DeviceClicked(pub ClientHandle);

impl EventEmitter<DeviceClicked> for Arrangement {}

/// identifies drags that belong to the arrangement
struct DraggedDevice;

struct Drag {
    handle: ClientHandle,
    /// where the device was grabbed, as a fraction of its size
    grabbed: (f64, f64),
    /// unchanged while dragging, otherwise everything would move
    view: View,
    /// where it would be dropped, `None` if it can't be placed there
    target: Option<Placement>,
}

pub struct Arrangement {
    daemon: Entity<Daemon>,
    /// size of the area, known once it was shown
    size: Size<Pixels>,
    drag: Option<Drag>,
    /// dropped, but not yet confirmed by the daemon
    dropped: Option<(ClientHandle, Placement)>,
}

struct Device {
    handle: ClientHandle,
    /// second line, see [`Daemon::given_name`]
    given_name: Option<String>,
    name: String,
    active: bool,
    displays: Vec<DisplayGeometry>,
    placement: Placement,
    block: Block,
}

impl Arrangement {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let daemon = Daemon::global(cx);
        cx.observe(&daemon, |this, daemon, cx| {
            if let Some((handle, placement)) = this.dropped {
                let daemon = daemon.read(cx);
                let pending = daemon.clients.get(&handle).is_some_and(|(config, _)| {
                    (config.pos, config.range) != (placement.pos, placement.range)
                });
                if !pending {
                    this.dropped = None;
                }
            }
            cx.notify();
        })
        .detach();
        // the drag has no focus, so it doesn't receive keys
        let this = cx.weak_entity();
        cx.intercept_keystrokes(move |event, window, cx| {
            let _ = this.update(cx, |this, cx| {
                if event.keystroke.key == "escape" && this.drag.take().is_some() {
                    cx.stop_active_drag(window);
                    cx.stop_propagation();
                    cx.notify();
                }
            });
        })
        .detach();
        Self {
            daemon,
            size: Size::default(),
            drag: None,
            dropped: None,
        }
    }

    /// All devices at their current place, inactive ones first.
    fn devices(&self, cx: &App) -> Vec<Device> {
        let daemon = self.daemon.read(cx);
        let mut devices: Vec<_> = daemon
            .clients
            .iter()
            .filter_map(|(&handle, (config, state))| {
                let placement = match self.dropped {
                    Some((dropped, placement)) if dropped == handle => placement,
                    _ => Placement {
                        pos: config.pos,
                        range: config.range,
                    },
                };
                Some(Device {
                    handle,
                    given_name: daemon
                        .given_name(state)
                        .filter(|name| Some(*name) != config.hostname.as_deref())
                        .map(|name| format!("({name})")),
                    name: device_name(config),
                    active: state.active,
                    displays: state.displays.clone(),
                    placement,
                    block: block(&daemon.displays, &state.displays, placement)?,
                })
            })
            .collect();
        devices.sort_by_key(|device| device.active);
        devices
    }

    fn view(&self, devices: &[Device], cx: &App) -> View {
        if let Some(drag) = &self.drag {
            return drag.view;
        }
        let blocks: Vec<_> = devices.iter().map(|d| d.block.clone()).collect();
        let size = (self.size.width.into(), self.size.height.into());
        View::fit(&self.daemon.read(cx).displays, &blocks, size, MARGIN)
    }

    /// Returns what is shown at the cursor.
    fn start_drag(
        &mut self,
        handle: ClientHandle,
        cursor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<DragImage> {
        let devices = self.devices(cx);
        let view = self.view(&devices, cx);
        let device = devices.into_iter().find(|d| d.handle == handle)?;
        let shown = view.to_view(device.block.bounds);
        let cursor = (f64::from(cursor.x), f64::from(cursor.y));
        let grabbed = (
            (cursor.0 / shown.width).clamp(0., 1.),
            (cursor.1 / shown.height).clamp(0., 1.),
        );
        self.drag = Some(Drag {
            handle,
            grabbed,
            view,
            target: None,
        });
        cx.notify();

        let (width, height) = natural_size(&device.displays);
        let (width, height) = (width * view.scale, height * view.scale);
        Some(DragImage {
            bounds: Rect {
                x: cursor.0 - grabbed.0 * width,
                y: cursor.1 - grabbed.1 * height,
                width,
                height,
            },
        })
    }

    fn drag_to(&mut self, cursor: Point<Pixels>, cx: &mut Context<Self>) {
        let devices = self.devices(cx);
        let Some(drag) = &mut self.drag else {
            return;
        };
        let Some(device) = devices.iter().find(|d| d.handle == drag.handle) else {
            // deleted in the meantime
            self.drag = None;
            return;
        };
        let occupied: Vec<_> = devices
            .iter()
            .filter(|d| d.active && d.handle != drag.handle)
            .map(|d| d.placement)
            .collect();
        let (x, y) = drag.view.to_layout((cursor.x.into(), cursor.y.into()));
        let (width, height) = natural_size(&device.displays);
        drag.target = drop_target(
            &self.daemon.read(cx).displays,
            &occupied,
            &device.displays,
            (x - drag.grabbed.0 * width, y - drag.grabbed.1 * height),
            SNAP / drag.view.scale,
        );
        cx.notify();
    }

    fn drop(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let Some(Drag {
            handle,
            target: Some(target),
            ..
        }) = self.drag.take()
        else {
            return;
        };
        self.daemon.update(cx, |daemon, _| {
            let Some((config, _)) = daemon.clients.get(&handle) else {
                return;
            };
            if (config.pos, config.range) != (target.pos, target.range) {
                self.dropped = Some((handle, target));
                daemon.request(FrontendRequest::UpdatePlacement(
                    handle,
                    target.pos,
                    target.range,
                ));
            }
        });
    }

    fn render_device(&self, device: &Device, view: View, cx: &mut Context<Self>) -> AnyElement {
        let handle = device.handle;
        let dragged = self.drag.as_ref().is_some_and(|d| d.handle == handle);
        let theme = cx.theme();
        let (color, text) = match device.active {
            true => (theme.info, theme.background),
            false => (theme.muted_foreground.opacity(0.4), theme.foreground),
        };
        let border = theme.background;
        let displays = &device.block.displays;
        // the largest one has the most space for the name
        let area = |i: &usize| displays[*i].width * displays[*i].height;
        let named = (0..displays.len())
            .rev()
            .max_by(|a, b| area(a).total_cmp(&area(b)))
            .unwrap_or(0);
        let this = cx.weak_entity();
        let state = if device.active { "" } else { ", off" };
        let label = match &device.given_name {
            Some(given_name) => format!("{} {given_name}", device.name),
            None => device.name.clone(),
        };
        place(div(), view.to_view(device.block.bounds))
            .id(("device", handle))
            .role(Role::Button)
            .aria_label(format!("{label}, {}{state}", device.placement.pos))
            .cursor_grab()
            .children(displays.iter().enumerate().map(|(i, display)| {
                let display = Rect {
                    x: display.x * view.scale,
                    y: display.y * view.scale,
                    width: display.width * view.scale,
                    height: display.height * view.scale,
                };
                let given_name = device
                    .given_name
                    .clone()
                    .filter(|_| display.height >= 2. * LINE_HEIGHT);
                place(div(), display)
                    .bg(color)
                    .border_1()
                    .border_color(border)
                    .rounded_sm()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .px_0p5()
                    .text_xs()
                    .text_color(text)
                    .when(i == named, |display| {
                        let line = |text| {
                            div()
                                .max_w_full()
                                .flex_none()
                                .line_height(px(LINE_HEIGHT as f32))
                                .truncate()
                                .child(text)
                        };
                        display
                            .child(line(device.name.clone()))
                            .children(given_name.map(line))
                    })
            }))
            .when(dragged, |block| block.opacity(0.8))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(DeviceClicked(handle))))
            .on_drag(DraggedDevice, move |_, cursor, _, cx| {
                let image = this
                    .update(cx, |this, cx| this.start_drag(handle, cursor, cx))
                    .ok()
                    .flatten();
                cx.new(|_| image.unwrap_or_default())
            })
            .into_any_element()
    }
}

fn place(element: Div, rect: Rect) -> Div {
    element
        .absolute()
        .left(px(rect.x as f32))
        .top(px(rect.y as f32))
        .w(px(rect.width as f32))
        .h(px(rect.height as f32))
}

impl Render for Arrangement {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // released outside of the area
        if !cx.has_active_drag() {
            self.drag = None;
        }
        let area = div()
            .id("arrangement")
            .relative()
            .flex_none()
            .w_full()
            .h(px(HEIGHT))
            .overflow_hidden()
            .rounded_md()
            .bg(cx.theme().muted);
        let local = self.daemon.read(cx).displays.clone();
        if local.is_empty() {
            return area
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child("Devices can be arranged here once input capture is on.");
        }

        let this = cx.weak_entity();
        let measure = canvas(
            move |bounds, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    if this.size != bounds.size {
                        this.size = bounds.size;
                        cx.notify();
                    }
                });
            },
            |_, _, _, _| {},
        );
        let area = area.child(measure.absolute().size_full());
        if self.size == Size::default() {
            return area;
        }

        let mut devices = self.devices(cx);
        let view = self.view(&devices, cx);
        // show where the dragged device will be, in front of the others
        if let Some(drag) = &self.drag {
            if let Some(index) = devices.iter().position(|d| d.handle == drag.handle) {
                let mut device = devices.remove(index);
                let target = drag.target.and_then(|target| {
                    let block = block(&local, &device.displays, target)?;
                    Some((target, block))
                });
                if let Some(target) = target {
                    (device.placement, device.block) = target;
                }
                devices.push(device);
            }
        }
        let devices: Vec<_> = devices
            .iter()
            .map(|device| self.render_device(device, view, cx))
            .collect();
        let theme = cx.theme();
        area.children(local.iter().map(|display| {
            place(div(), view.to_view(display.into()))
                .bg(theme.background)
                .border_1()
                .border_color(theme.muted_foreground)
                .rounded_sm()
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .text_xs()
                .text_color(theme.muted_foreground)
                .when(local.len() == 1, |display| display.child("This computer"))
        }))
        .children(devices)
        .on_drag_move(
            cx.listener(|this, event: &DragMoveEvent<DraggedDevice>, _, cx| {
                this.drag_to(event.event.position - event.bounds.origin, cx);
            }),
        )
        .on_drop(cx.listener(|this, _: &DraggedDevice, _, cx| this.drop(cx)))
    }
}

/// outline of the dragged device at the cursor
#[derive(Default)]
struct DragImage {
    /// relative to the block that was grabbed
    bounds: Rect,
}

impl Render for DragImage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().child(
            place(div(), self.bounds)
                .border_2()
                .border_color(cx.theme().primary.opacity(0.5))
                .rounded_sm(),
        )
    }
}
