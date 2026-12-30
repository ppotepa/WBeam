//! Android devices on the cable: found by their interfaces, turned into
//! accessories (Android Open Accessory), and opened for the tunnel.

use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use nusb::descriptors::TransferType;
use nusb::io::{EndpointRead, EndpointWrite};
use nusb::transfer::{Bulk, ControlIn, ControlOut, ControlType, Direction, In, Out, Recipient};
use nusb::{DeviceInfo, ErrorKind};
use tokio::io::AsyncWrite;

const GOOGLE: u16 = 0x18d1;
/// An accessory, without and with USB debugging.
const ACCESSORY: [u16; 2] = [0x2d00, 0x2d01];
/// Apple devices show the same picture-transfer interface and are no Android.
const APPLE: u16 = 0x05ac;
/// Where the app is, for a device that does not have it yet.
const RELEASES: &str = "https://github.com/ppotepa/WBeam/releases";
/// Android reads and writes the cable in pieces of this size.
const TRANSFER: usize = 16 * 1024;
/// Room for the largest frame. One frame is then one transfer: the app gives up
/// on a frame that stops half way, as one could when the service is killed.
const FRAME_TRANSFER: usize = 68 * 1024;
const CONTROL_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An Android device without USB debugging, not switched yet.
    Android,
    Accessory,
}

/// One interface as the device describes it: class, subclass, protocol and name.
pub type Interface<'a> = (u8, u8, u8, Option<&'a str>);

/// What the device is for us, if anything. One with USB debugging belongs to adb.
pub fn kind<'a>(vendor: u16, product: u16, interfaces: impl IntoIterator<Item = Interface<'a>>) -> Option<Kind> {
    if vendor == GOOGLE && ACCESSORY.contains(&product) {
        return Some(Kind::Accessory);
    }
    let mut media = false;
    for (class, subclass, protocol, name) in interfaces {
        if (class, subclass, protocol) == (0xff, 0x42, 1) {
            return None;
        }
        // Picture and media transfer, the way Android offers its files.
        media |= (class, subclass, protocol) == (6, 1, 1) || (class == 0xff && name == Some("MTP"));
    }
    (media && vendor != APPLE).then_some(Kind::Android)
}

/// A device that can be used over the cable.
pub struct Plugged {
    /// Where it is plugged in, the same after it switched.
    pub port: String,
    pub serial: Option<String>,
    pub name: String,
    pub kind: Kind,
    /// Whether this user may talk to it.
    pub permitted: bool,
    pub info: Option<DeviceInfo>,
}

pub async fn scan() -> io::Result<Vec<Plugged>> {
    let devices = nusb::list_devices().await.map_err(io::Error::from)?;
    Ok(devices
        .filter_map(|info| {
            let interfaces = info
                .interfaces()
                .map(|it| (it.class(), it.subclass(), it.protocol(), it.interface_string()));
            let kind = kind(info.vendor_id(), info.product_id(), interfaces)?;
            let ports = info.port_chain().iter().map(u8::to_string).collect::<Vec<_>>().join(".");
            let node = PathBuf::from(format!("/dev/bus/usb/{:03}/{:03}", info.busnum(), info.device_address()));
            Some(Plugged {
                port: format!("{}-{ports}", info.busnum()),
                serial: info.serial_number().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
                name: info.product_string().unwrap_or("Android device").trim().to_string(),
                kind,
                permitted: may_open(&node),
                info: Some(info),
            })
        })
        .collect())
}

/// Asked without opening the device, which would wake it.
fn may_open(node: &std::path::Path) -> bool {
    nix::unistd::access(node, nix::unistd::AccessFlags::R_OK | nix::unistd::AccessFlags::W_OK).is_ok()
}

#[derive(Debug)]
pub enum Error {
    /// No right to open the device node.
    NoPermission,
    /// The device does not know the accessory protocol.
    Unsupported,
    /// Read only through `Debug`, for the log.
    Io(#[allow(dead_code)] io::Error),
}

impl From<nusb::Error> for Error {
    fn from(err: nusb::Error) -> Self {
        match err.kind() {
            ErrorKind::PermissionDenied => Self::NoPermission,
            _ => Self::Io(err.into()),
        }
    }
}

impl From<nusb::transfer::TransferError> for Error {
    fn from(err: nusb::transfer::TransferError) -> Self {
        Self::Io(err.into())
    }
}

/// A request to the device that sends something.
fn out(request: u8, index: u16, data: &[u8]) -> ControlOut<'_> {
    ControlOut {
        control_type: ControlType::Vendor,
        recipient: Recipient::Device,
        request,
        value: 0,
        index,
        data,
    }
}

/// Ask the device to become an accessory. It disconnects and comes back.
pub async fn switch_to_accessory(info: &DeviceInfo, serial: &str) -> Result<(), Error> {
    let device = info.open().await?;
    let vendor = |request, value, index, length| ControlIn {
        control_type: ControlType::Vendor,
        recipient: Recipient::Device,
        request,
        value,
        index,
        length,
    };
    let protocol = device.control_in(vendor(51, 0, 0, 2), CONTROL_TIMEOUT).await;
    let protocol = protocol.map_err(|_| Error::Unsupported)?;
    if protocol.len() < 2 || u16::from_le_bytes([protocol[0], protocol[1]]) == 0 {
        return Err(Error::Unsupported);
    }
    // Manufacturer and model pick the app on the device.
    let strings = ["WayBeam", "Extra display", "Your computer's screen", "1", RELEASES, serial];
    for (index, text) in (0u16..).zip(strings) {
        let mut data = text.as_bytes().to_vec();
        data.push(0);
        device.control_out(out(52, index, &data), CONTROL_TIMEOUT).await?;
    }
    device.control_out(out(53, 0, &[]), CONTROL_TIMEOUT).await?;
    Ok(())
}

/// The two byte streams of an accessory.
pub async fn open_accessory(info: &DeviceInfo) -> Result<(EndpointRead<Bulk>, Writer), Error> {
    let device = info.open().await?;
    let interface = device.detach_and_claim_interface(0).await?;
    let missing = || Error::Io(io::Error::other("the accessory has no bulk pair"));
    let address = |direction| {
        interface
            .descriptor()?
            .endpoints()
            .find(|it| it.transfer_type() == TransferType::Bulk && it.direction() == direction)
            .map(|it| it.address())
    };
    let input = address(Direction::In).ok_or_else(missing)?;
    let output = address(Direction::Out).ok_or_else(missing)?;
    let reader = interface.endpoint::<Bulk, In>(input)?.reader(TRANSFER).with_num_transfers(4);
    let endpoint = interface.endpoint::<Bulk, Out>(output)?;
    let packet = endpoint.max_packet_size();
    let writer = Writer { endpoint: endpoint.writer(FRAME_TRANSFER).with_num_transfers(4), packet, unflushed: 0 };
    Ok((reader, writer))
}

/// Writes to the cable. What ends with a full packet gets an empty one after
/// it, or the device would wait for more.
pub struct Writer {
    endpoint: EndpointWrite<Bulk>,
    packet: usize,
    unflushed: usize,
}

impl AsyncWrite for Writer {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.endpoint).poll_write(cx, buf);
        if let Poll::Ready(Ok(count)) = &written {
            self.unflushed += count;
        }
        written
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.unflushed > 0 {
            if self.unflushed.is_multiple_of(self.packet) {
                self.endpoint.submit_end();
            } else {
                self.endpoint.submit();
            }
            self.unflushed = 0;
        }
        Pin::new(&mut self.endpoint).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_flush(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::{kind, Kind};

    #[test]
    fn android_without_debugging_is_offered_and_adb_devices_are_left_to_adb() {
        let mtp = (6, 1, 1, Some("MTP"));
        let vendor_mtp = (0xff, 0xff, 0, Some("MTP"));
        let adb = (0xff, 0x42, 1, None);
        for interfaces in [vec![mtp], vec![vendor_mtp]] {
            assert_eq!(kind(0x04e8, 0x6860, interfaces.clone()), Some(Kind::Android), "{interfaces:?}");
        }
        assert_eq!(kind(0x04e8, 0x6860, [mtp, adb]), None);
        assert_eq!(kind(0x18d1, 0x2d00, [(0xff, 0xff, 0, None)]), Some(Kind::Accessory));
        assert_eq!(kind(0x18d1, 0x2d01, [(0xff, 0xff, 0, None), adb]), Some(Kind::Accessory));
        // A keyboard, a stick, an iPhone.
        assert_eq!(kind(0x046d, 0xc31c, [(3, 1, 1, None)]), None);
        assert_eq!(kind(0x0781, 0x5581, [(8, 6, 80, None)]), None);
        assert_eq!(kind(0x05ac, 0x12a8, [mtp]), None);
    }
}
