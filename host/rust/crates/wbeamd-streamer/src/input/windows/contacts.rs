use std::time::{Duration, Instant};

use super::super::wire::{Contact, MAX_CONTACTS};

const HOLD_LIMIT: Duration = Duration::from_secs(1);
const KEEPALIVE: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Bounds {
    left: i32,
    top: i32,
    width: u32,
    height: u32,
}

impl Bounds {
    pub(super) fn from_edges(left: i32, top: i32, right: i32, bottom: i32) -> Option<Self> {
        let width = right.checked_sub(left)?;
        let height = bottom.checked_sub(top)?;
        (width > 0 && height > 0).then_some(Self {
            left,
            top,
            width: width as u32,
            height: height as u32,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy)]
pub(super) struct View {
    monitor: Bounds,
    output: (u32, u32),
    content: (u32, u32),
}

impl View {
    pub(super) fn new(monitor: Bounds, scaled_to: Option<(u32, u32)>) -> Option<Self> {
        let output = scaled_to.unwrap_or((monitor.width, monitor.height));
        let (width, height) = (u64::from(monitor.width), u64::from(monitor.height));
        // videoscale fits the source into the square-pixel output and centers it.
        let fitted_height = u64::from(output.0) * height / width;
        let content = if fitted_height <= u64::from(output.1) {
            (output.0, fitted_height as u32)
        } else {
            ((u64::from(output.1) * width / height) as u32, output.1)
        };
        (content.0 > 0 && content.1 > 0).then_some(Self {
            monitor,
            output,
            content,
        })
    }

    pub(super) fn locate(self, contact: Contact) -> (Point, bool) {
        let (x, inside_x) = map_axis(contact.x, self.output.0, self.content.0, self.monitor.width);
        let (y, inside_y) = map_axis(
            contact.y,
            self.output.1,
            self.content.1,
            self.monitor.height,
        );
        (
            Point {
                x: self.monitor.left + x,
                y: self.monitor.top + y,
            },
            inside_x && inside_y,
        )
    }
}

fn map_axis(position: u16, output: u32, content: u32, physical: u32) -> (i32, bool) {
    let (output, content, physical) = (u64::from(output), u64::from(content), u64::from(physical));
    let pixel = (u64::from(position) * (output - 1) + 32_767) / 65_535;
    let first = (output - content) / 2;
    let last = first + content - 1;
    let content_pixel = pixel.clamp(first, last) - first;
    let mapped = if content == 1 {
        physical / 2
    } else {
        (content_pixel * (physical - 1) + (content - 1) / 2) / (content - 1)
    };
    (mapped as i32, (first..=last).contains(&pixel))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Down,
    Update,
    Up,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Pointer {
    pub id: u8,
    pub point: Point,
    pub phase: Phase,
}

#[derive(Default)]
pub(super) struct Contacts {
    active: Vec<Pointer>,
    outside: Vec<u8>,
    blocked: bool,
    last_snapshot: Option<Instant>,
    last_frame: Option<Instant>,
}

impl Contacts {
    pub(super) fn update(
        &mut self,
        view: View,
        snapshot: &[Contact],
        now: Instant,
        send: &mut impl FnMut(&[Pointer]) -> bool,
    ) {
        if self.blocked {
            if snapshot.is_empty() {
                self.cancel(send);
            } else {
                self.release(send);
            }
            return;
        }

        self.outside
            .retain(|id| snapshot.iter().any(|contact| contact.id == *id));
        let mut frame = Vec::with_capacity(MAX_CONTACTS * 2);
        for pointer in &self.active {
            if !snapshot.iter().any(|contact| contact.id == pointer.id) {
                // A native UP is delivered at the last injected point.
                frame.push(Pointer {
                    phase: Phase::Up,
                    ..*pointer
                });
            }
        }
        let mut active = Vec::with_capacity(snapshot.len());
        for contact in snapshot
            .iter()
            .filter(|contact| !self.outside.contains(&contact.id))
        {
            let (point, inside) = view.locate(*contact);
            if self.active.iter().any(|pointer| pointer.id == contact.id) {
                active.push(Pointer {
                    id: contact.id,
                    point,
                    phase: Phase::Update,
                });
            } else if inside {
                active.push(Pointer {
                    id: contact.id,
                    point,
                    phase: Phase::Down,
                });
            }
        }
        // A finger that starts in a border must lift before it can touch the desktop.
        for contact in snapshot {
            if !active.iter().any(|pointer| pointer.id == contact.id)
                && !self.outside.contains(&contact.id)
            {
                self.outside.push(contact.id);
            }
        }
        frame.extend_from_slice(&active);
        if !frame.is_empty() && !send(&frame) {
            self.blocked = true;
            self.pause(send);
            return;
        }
        self.active = active;
        self.last_snapshot = (!self.active.is_empty()).then_some(now);
        self.last_frame = self.last_snapshot;
    }

    pub(super) fn check_timeout(
        &mut self,
        now: Instant,
        send: &mut impl FnMut(&[Pointer]) -> bool,
    ) {
        if self
            .last_snapshot
            .is_some_and(|last| now.duration_since(last) >= HOLD_LIMIT)
        {
            self.pause(send);
        }
    }

    pub(super) fn keepalive(&mut self, now: Instant, send: &mut impl FnMut(&[Pointer]) -> bool) {
        if self.blocked {
            self.release(send);
        } else if self
            .last_frame
            .is_some_and(|last| now.duration_since(last) >= KEEPALIVE)
        {
            let frame: Vec<_> = self
                .active
                .iter()
                .map(|p| Pointer {
                    phase: Phase::Update,
                    ..*p
                })
                .collect();
            if send(&frame) {
                self.last_frame = Some(now);
            } else {
                self.pause(send);
            }
        }
    }

    pub(super) fn cancel(&mut self, send: &mut impl FnMut(&[Pointer]) -> bool) {
        self.release(send);
        self.blocked = !self.active.is_empty();
    }

    pub(super) fn pause(&mut self, send: &mut impl FnMut(&[Pointer]) -> bool) {
        self.blocked |= !self.active.is_empty() || !self.outside.is_empty();
        self.release(send);
    }

    pub(super) fn refuse(
        &mut self,
        snapshot: &[Contact],
        send: &mut impl FnMut(&[Pointer]) -> bool,
    ) {
        self.release(send);
        self.blocked = !snapshot.is_empty() || !self.active.is_empty();
    }

    fn release(&mut self, send: &mut impl FnMut(&[Pointer]) -> bool) {
        self.last_snapshot = None;
        self.last_frame = None;
        self.outside.clear();
        if self.active.is_empty() {
            return;
        }
        let frame: Vec<_> = self
            .active
            .iter()
            .map(|p| Pointer {
                phase: Phase::Cancel,
                ..*p
            })
            .collect();
        if send(&frame) {
            self.active.clear();
        }
    }
}
