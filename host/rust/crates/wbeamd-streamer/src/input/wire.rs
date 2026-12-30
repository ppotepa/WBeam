//! Messages from the app: `type u8, length u16, payload, signature`. All numbers
//! are big-endian.
//!
//! The signature is the first half of HMAC-SHA256 over the session id from our
//! HELLO, the number of the message in this connection (both u64) and the message.
//! So the key itself never travels, and somebody between the app and us can
//! neither make up nor repeat a touch.
//!
//! A touch message carries the time on the device (u32, milliseconds) and every
//! finger that is on the glass at that moment. A finger that is missing was
//! lifted, so a merged message can't leave one pressed. An empty message of the
//! other type says that the device took the fingers away, which is no click.
//! Pen, mouse, keys and text have types of their own. Unknown types are ignored.

use gstreamer::glib::{compute_hmac_for_data, ChecksumType};

/// Length of the key as text, 128 bits in hexadecimal.
pub(super) const KEY_LEN: usize = 32;
const HEADER_LEN: usize = 3;
const SIGNATURE_LEN: usize = 16;
const TYPE_AUTH: u8 = 0;
const TYPE_TOUCH: u8 = 1;
const TYPE_CANCEL: u8 = 2;
const TYPE_PEN: u8 = 3;
const TYPE_KEY: u8 = 4;
const TYPE_TEXT: u8 = 5;
const TYPE_MOUSE: u8 = 6;
const TYPE_CLIPBOARD: u8 = 7;
const TYPE_VIEW: u8 = 8;
const TYPE_SHOWN: u8 = 9;
/// The version of the stream that the app proves the key with.
const VERSION: u8 = 3;
/// The longest text that is taken for the clipboard.
const CLIPBOARD_MAX: usize = 60_000;
/// Length of the message that has to come first.
pub(crate) const AUTH_LEN: usize = HEADER_LEN + 1 + SIGNATURE_LEN;
const TIME_LEN: usize = 4;
const CONTACT_LEN: usize = 5;
pub(super) const MAX_CONTACTS: usize = 10;

/// Position on the picture: 0 is the left or top edge, 65535 the other one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Contact {
    pub id: u8,
    pub x: u16,
    pub y: u16,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Event {
    /// The first message had a good signature.
    Accepted,
    /// One had a bad signature; nothing more is taken from this connection.
    Refused,
    Touch(u32, Vec<Contact>),
    Cancel,
    Pen(Pen),
    /// A Linux evdev key code.
    Key(u16, bool),
    Text(String),
    Mouse(Mouse),
    /// The pixels that the app can fill now.
    View(u16, u16),
}

/// The pen's state. No flags: it left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pen {
    pub flags: u8,
    pub x: u16,
    pub y: u16,
    pub pressure: u16,
    /// Degrees, to the right and towards the user positive.
    pub tilt: (i8, i8),
}

#[cfg(target_os = "linux")]
pub(super) mod pen {
    pub const IN_RANGE: u8 = 1;
    pub const TIP: u8 = 2;
    pub const ERASER: u8 = 4;
    pub const FIRST_BUTTON: u8 = 8;
    pub const SECOND_BUTTON: u8 = 16;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Mouse {
    pub x: u16,
    pub y: u16,
    /// 1 left, 2 right, 4 middle.
    pub buttons: u8,
    /// 120 is one step, down and to the right positive.
    pub wheel_y: i16,
    pub wheel_x: i16,
}

pub(crate) struct Decoder {
    /// Told the number of each frame that the app says it showed.
    shown: Option<Box<dyn Fn(u32) + Send>>,
    /// Given what was copied on the device, when the clipboard is shared.
    clipboard: Option<Box<dyn Fn(String) + Send>>,
    key: String,
    session_id: u64,
    accepted: u64,
    refused: bool,
    buffer: Vec<u8>,
}

impl Decoder {
    pub(crate) fn new(key: &str, session_id: u64) -> Self {
        let key = key.to_string();
        let (shown, clipboard) = (None, None);
        Self { shown, clipboard, key, session_id, accepted: 0, refused: false, buffer: Vec::new() }
    }

    /// What shows the client that this computer has the key too.
    pub(crate) fn computer_proof(&self) -> [u8; SIGNATURE_LEN] {
        hmac(&self.key, &[&b"computer"[..], &self.session_id.to_be_bytes()].concat())
    }

    pub(super) fn key(&self) -> &str {
        &self.key
    }

    pub(crate) fn on_shown(&mut self, shown: impl Fn(u32) + Send + 'static) {
        self.shown = Some(Box::new(shown));
    }

    pub(crate) fn on_clipboard(&mut self, copied: impl Fn(String) + Send + 'static) {
        self.clipboard = Some(Box::new(copied));
    }

    /// Whether `message`, the first of the connection, proves the key.
    pub(crate) fn authenticate(&mut self, message: &[u8]) -> bool {
        message.starts_with(&[TYPE_AUTH, 0, 1, VERSION]) && self.push(message) == [Event::Accepted]
    }

    pub(crate) fn push(&mut self, bytes: &[u8]) -> Vec<Event> {
        let mut events = Vec::new();
        if self.refused {
            return events;
        }
        self.buffer.extend_from_slice(bytes);
        while let Some(message) = self.next_message() {
            let (body, given) = message.split_at(message.len() - SIGNATURE_LEN);
            let expected = sign(&self.key, self.session_id, self.accepted, body);
            if !same(given, &expected) {
                self.refused = true;
                self.buffer = Vec::new();
                events.push(Event::Refused);
                break;
            }
            if self.accepted == 0 {
                events.push(Event::Accepted);
            }
            self.accepted += 1;
            let payload = &body[HEADER_LEN..];
            match body[0] {
                TYPE_TOUCH => events.extend(parse_touch(payload)),
                TYPE_CANCEL => events.push(Event::Cancel),
                TYPE_PEN => events.extend(parse_pen(payload)),
                TYPE_KEY => events.extend(parse_key(payload)),
                TYPE_TEXT => {
                    events.extend(std::str::from_utf8(payload).ok().map(|text| Event::Text(text.into())));
                }
                TYPE_MOUSE => events.extend(parse_mouse(payload)),
                TYPE_CLIPBOARD if payload.len() <= CLIPBOARD_MAX => {
                    if let (Some(copied), Ok(text)) =
                        (&self.clipboard, std::str::from_utf8(payload))
                    {
                        copied(text.into());
                    }
                }
                TYPE_VIEW => events.extend(parse_view(payload)),
                TYPE_SHOWN => {
                    if let (Some(shown), Ok(seq)) = (&self.shown, body[HEADER_LEN..].try_into()) {
                        shown(u32::from_be_bytes(seq));
                    }
                }
                _ => {}
            }
        }
        events
    }

    fn next_message(&mut self) -> Option<Vec<u8>> {
        let header = self.buffer.get(..HEADER_LEN)?;
        let payload = usize::from(u16::from_be_bytes([header[1], header[2]]));
        let end = HEADER_LEN + payload + SIGNATURE_LEN;
        (self.buffer.len() >= end).then(|| self.buffer.drain(..end).collect())
    }
}

fn sign(key: &str, session_id: u64, number: u64, body: &[u8]) -> [u8; SIGNATURE_LEN] {
    hmac(key, &[&session_id.to_be_bytes()[..], &number.to_be_bytes(), body].concat())
}

/// HMAC-SHA256, cut to the length of a signature.
fn hmac(key: &str, data: &[u8]) -> [u8; SIGNATURE_LEN] {
    let hex = compute_hmac_for_data(ChecksumType::Sha256, key.as_bytes(), data);
    let mut signature = [0u8; SIGNATURE_LEN];
    for (byte, digits) in signature.iter_mut().zip(hex.as_bytes().chunks_exact(2)) {
        let digit = |d: u8| (d as char).to_digit(16).unwrap_or(0) as u8;
        *byte = digit(digits[0]) << 4 | digit(digits[1]);
    }
    signature
}

/// Takes the same time wherever the first difference is.
fn same(given: &[u8], expected: &[u8]) -> bool {
    given.len() == expected.len()
        && given.iter().zip(expected).fold(0, |diff, (a, b)| diff | (a ^ b)) == 0
}

fn parse_touch(payload: &[u8]) -> Option<Event> {
    let (time, payload) = payload.split_at_checked(TIME_LEN)?;
    if payload.len() % CONTACT_LEN != 0 || payload.len() / CONTACT_LEN > MAX_CONTACTS {
        return None;
    }
    let contacts: Vec<Contact> = payload
        .chunks_exact(CONTACT_LEN)
        .map(|c| Contact {
            id: c[0],
            x: u16::from_be_bytes([c[1], c[2]]),
            y: u16::from_be_bytes([c[3], c[4]]),
        })
        .collect();
    let unique = contacts.iter().enumerate().all(|(i, c)| contacts[..i].iter().all(|p| p.id != c.id));
    let time = u32::from_be_bytes(time.try_into().ok()?);
    unique.then_some(Event::Touch(time, contacts))
}

fn parse_pen(payload: &[u8]) -> Option<Event> {
    let payload: &[u8; 13] = payload.try_into().ok()?;
    // The first four bytes are the time on the device.
    let [_, _, _, _, flags, x0, x1, y0, y1, p0, p1, tilt_x, tilt_y] = *payload;
    Some(Event::Pen(Pen {
        flags,
        x: u16::from_be_bytes([x0, x1]),
        y: u16::from_be_bytes([y0, y1]),
        pressure: u16::from_be_bytes([p0, p1]),
        tilt: (tilt_x as i8, tilt_y as i8),
    }))
}

fn parse_key(payload: &[u8]) -> Option<Event> {
    let [code0, code1, down]: [u8; 3] = payload.try_into().ok()?;
    Some(Event::Key(u16::from_be_bytes([code0, code1]), down != 0))
}

fn parse_mouse(payload: &[u8]) -> Option<Event> {
    let [x0, x1, y0, y1, buttons, v0, v1, h0, h1]: [u8; 9] = payload.try_into().ok()?;
    Some(Event::Mouse(Mouse {
        x: u16::from_be_bytes([x0, x1]),
        y: u16::from_be_bytes([y0, y1]),
        buttons,
        wheel_y: i16::from_be_bytes([v0, v1]),
        wheel_x: i16::from_be_bytes([h0, h1]),
    }))
}

fn parse_view(payload: &[u8]) -> Option<Event> {
    let [w0, w1, h0, h1]: [u8; 4] = payload.try_into().ok()?;
    Some(Event::View(u16::from_be_bytes([w0, w1]), u16::from_be_bytes([h0, h1])))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const KEY: &str = "00112233445566778899aabbccddeeff";
    const SESSION: u64 = 0x0102_0304_0506_0708;

    /// The sending side, as in TouchMessages.java.
    pub(crate) struct Signer {
        key: String,
        session_id: u64,
        sent: u64,
    }

    impl Signer {
        pub(crate) fn new(key: &str, session_id: u64) -> Self {
            Self { key: key.to_string(), session_id, sent: 0 }
        }

        pub(crate) fn seal(&mut self, body: &[u8]) -> Vec<u8> {
            let signature = sign(&self.key, self.session_id, self.sent, body);
            self.sent += 1;
            [body, &signature].concat()
        }
    }

    #[test]
    fn the_computer_proves_the_key_as_the_app_checks_it() {
        // The same numbers as in the app's H264TcpPlayerTest.
        let proof = [
            0xf8, 0x10, 0xdb, 0x51, 0x97, 0x58, 0xef, 0xb7, 0xf6, 0xfb, 0x9a, 0x4a, 0xef, 0x6d,
            0x55, 0x3e,
        ];
        assert_eq!(Decoder::new(KEY, SESSION).computer_proof(), proof);
    }

    pub(in crate::input) const CANCEL: [u8; 3] = [TYPE_CANCEL, 0, 0];

    pub(in crate::input) fn message(kind: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![kind];
        out.extend((payload.len() as u16).to_be_bytes());
        out.extend(payload);
        out
    }

    pub(in crate::input) fn touch(contacts: &[(u8, u16, u16)]) -> Vec<u8> {
        touch_at(0, contacts)
    }

    pub(in crate::input) fn touch_at(time: u32, contacts: &[(u8, u16, u16)]) -> Vec<u8> {
        let mut out = vec![TYPE_TOUCH];
        out.extend(((TIME_LEN + contacts.len() * CONTACT_LEN) as u16).to_be_bytes());
        out.extend(time.to_be_bytes());
        for (id, x, y) in contacts {
            out.push(*id);
            out.extend(x.to_be_bytes());
            out.extend(y.to_be_bytes());
        }
        out
    }

    #[test]
    fn both_ends_agree_on_the_bytes() {
        // TouchMessagesTest.java has the same bytes. The signatures come from
        // an independent HMAC implementation.
        let body = touch_at(0x0a0b_0c0d, &[(0, 0, 65_535), (3, 258, 772)]);
        assert_eq!(body, [1, 0, 14, 10, 11, 12, 13, 0, 0, 0, 255, 255, 3, 1, 2, 3, 4]);
        let hex = |bytes: [u8; SIGNATURE_LEN]| bytes.map(|b| format!("{b:02x}")).concat();
        assert_eq!(hex(sign(KEY, SESSION, 0, &body)), "c2242a1278f298e67529a5b744e55a2d");
        assert_eq!(hex(sign(KEY, SESSION, 1, &body)), "497f9bb53456e47415c0265a8ccbb338");
    }

    #[test]
    fn messages_survive_any_split() {
        let mut signer = Signer::new(KEY, SESSION);
        let bytes = [
            signer.seal(&touch_at(70_000, &[(0, 0, 65_535), (3, 258, 772)])),
            signer.seal(&[9, 0, 2, 7, 7]),
            signer.seal(&CANCEL),
            signer.seal(&touch(&[])),
        ]
        .concat();
        let expected = vec![
            Event::Accepted,
            Event::Touch(
                70_000,
                vec![Contact { id: 0, x: 0, y: 65_535 }, Contact { id: 3, x: 258, y: 772 }],
            ),
            Event::Cancel,
            Event::Touch(0, vec![]),
        ];
        for size in 1..bytes.len() {
            let mut decoder = Decoder::new(KEY, SESSION);
            let events: Vec<Event> = bytes.chunks(size).flat_map(|c| decoder.push(c)).collect();
            assert_eq!(events, expected, "chunks of {size}");
        }
    }

    #[test]
    fn only_the_key_holder_can_make_a_message_and_only_once() {
        let down = touch(&[(0, 1, 1)]);
        let good = Signer::new(KEY, SESSION).seal(&down);
        let mut altered = good.clone();
        altered[5] ^= 1;
        let attempts = [
            Signer::new(&KEY.replace("00", "01"), SESSION).seal(&down),
            // Recorded on another connection.
            Signer::new(KEY, SESSION + 1).seal(&down),
            altered,
            [down.clone(), vec![0; SIGNATURE_LEN]].concat(),
        ];
        for attempt in attempts {
            let mut decoder = Decoder::new(KEY, SESSION);
            assert_eq!(decoder.push(&attempt), [Event::Refused]);
            assert!(decoder.push(&good).is_empty(), "stays refused");
            assert!(decoder.buffer.is_empty());
        }
        let mut decoder = Decoder::new(KEY, SESSION);
        assert_eq!(decoder.push(&good).len(), 2);
        assert_eq!(decoder.push(&good), [Event::Refused], "sent a second time");
    }

    #[test]
    fn pen_keys_text_and_mouse_are_read() {
        let mut signer = Signer::new(KEY, SESSION);
        let pen = [0, 0, 0, 9, 3, 1, 2, 3, 4, 255, 255, 246, 45];
        let bytes = [
            signer.seal(&message(TYPE_PEN, &pen)),
            signer.seal(&message(TYPE_KEY, &[0, 30, 1])),
            signer.seal(&message(TYPE_TEXT, "zaż\n".as_bytes())),
            signer.seal(&message(TYPE_MOUSE, &[1, 2, 3, 4, 5, 0, 120, 255, 136])),
            signer.seal(&message(TYPE_VIEW, &[7, 208, 4, 176])),
            // Cut short, and not text.
            signer.seal(&message(TYPE_PEN, &pen[1..])),
            signer.seal(&message(TYPE_KEY, &[0, 30])),
            signer.seal(&message(TYPE_TEXT, &[0xff])),
        ]
        .concat();
        let events = Decoder::new(KEY, SESSION).push(&bytes);
        assert_eq!(events, [
            Event::Accepted,
            Event::Pen(Pen { flags: 3, x: 258, y: 772, pressure: 65_535, tilt: (-10, 45) }),
            Event::Key(30, true),
            Event::Text("zaż\n".into()),
            Event::Mouse(Mouse { x: 258, y: 772, buttons: 5, wheel_y: 120, wheel_x: -120 }),
            Event::View(2000, 1200),
        ]);
    }

    #[test]
    fn what_the_device_copied_is_taken_only_from_the_key_holder() {
        let (copied, taken) = std::sync::mpsc::channel();
        let mut decoder = Decoder::new(KEY, SESSION);
        decoder.on_clipboard(move |text| copied.send(text).unwrap());
        let mut signer = Signer::new(KEY, SESSION);
        decoder.push(&signer.seal(&message(TYPE_CLIPBOARD, "zaż".as_bytes())));
        decoder.push(&signer.seal(&message(TYPE_CLIPBOARD, &[b'a'; CLIPBOARD_MAX + 1])));
        decoder.push(&message(TYPE_CLIPBOARD, b"forged"));
        assert_eq!(taken.try_iter().collect::<Vec<_>>(), ["zaż"]);
    }

    #[test]
    fn only_a_signed_auth_of_this_version_proves_the_key() {
        let prove = |key: &str, body: &[u8]| {
            let message = Signer::new(key, SESSION).seal(body);
            Decoder::new(KEY, SESSION).authenticate(&message)
        };
        assert!(prove(KEY, &[0, 0, 1, 3]));
        assert!(!prove(&KEY.replace("00", "01"), &[0, 0, 1, 3]));
        assert!(!prove(KEY, &[0, 0, 1, 2]));
        assert!(!prove(KEY, &CANCEL));
    }

    #[test]
    fn malformed_touches_are_ignored() {
        let mut signer = Signer::new(KEY, SESSION);
        let mut decoder = Decoder::new(KEY, SESSION);
        assert_eq!(decoder.push(&signer.seal(&[1, 0, 3, 0, 0, 0])), [Event::Accepted]);
        assert!(decoder.push(&signer.seal(&[1, 0, 6, 0, 0, 0, 0, 0, 0])).is_empty());
        assert!(decoder.push(&signer.seal(&touch(&[(1, 0, 0), (1, 5, 5)]))).is_empty());
        let eleven: Vec<_> = (0..11).map(|id| (id, 0, 0)).collect();
        assert!(decoder.push(&signer.seal(&touch(&eleven))).is_empty());
        assert_eq!(decoder.push(&signer.seal(&touch(&[]))), [Event::Touch(0, vec![])]);
    }
}
