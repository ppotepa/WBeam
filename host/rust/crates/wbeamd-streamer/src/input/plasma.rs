//! Plasma puts a tablet on a screen through KWin's object for that input device.

use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use ashpd::zbus::zvariant::{OwnedValue, Value};
use ashpd::zbus::{Connection, Proxy};

use super::uinput::Uinput;

const SERVICE: &str = "org.kde.KWin";
const DEVICES: &str = "/org/kde/KWin/InputDevice";
const MANAGER: &str = "org.kde.KWin.InputDeviceManager";
const DEVICE: &str = "org.kde.KWin.InputDevice";
/// How long KWin may take to notice a new device.
const APPEARS_WITHIN: Duration = Duration::from_secs(3);

/// A pen tablet of our own on the screen that KWin calls `output`. It is only
/// given out once it is there: before that KWin would use it on any screen.
pub(super) fn tablet(product: u16, size: (u32, u32), output: &str) -> Result<Uinput> {
    let tablet = Uinput::tablet(product, size)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(map(u32::from(product), output))?;
    Ok(tablet)
}

async fn map(product: u32, output: &str) -> Result<()> {
    let bus = Connection::session().await.context("cannot reach the desktop's services")?;
    let manager = properties(&bus, DEVICES).await?;
    let until = Instant::now() + APPEARS_WITHIN;
    loop {
        let names = get(&manager, MANAGER, "devicesSysNames")
            .await
            .context("KWin does not list its input devices")?;
        for name in Vec::<String>::try_from(names)? {
            let device = properties(&bus, &format!("{DEVICES}/{name}")).await?;
            // A device that has just left is no error.
            let Ok(called) = get(&device, DEVICE, "name").await else {
                continue;
            };
            let Ok(number) = get(&device, DEVICE, "product").await else {
                continue;
            };
            // Every streamer's pen has its own number.
            if String::try_from(called)? == "WayBeam pen" && u32::try_from(number)? == product {
                return device
                    .call::<_, _, ()>("Set", &(DEVICE, "outputName", Value::from(output)))
                    .await
                    .context("KWin does not move the pen to the display");
            }
        }
        ensure!(Instant::now() < until, "KWin does not show the pen's tablet");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Without a cache: KWin does not say when these change.
async fn properties<'a>(bus: &Connection, path: &str) -> Result<Proxy<'a>> {
    let path = path.to_string();
    Ok(Proxy::new(bus, SERVICE, path, "org.freedesktop.DBus.Properties").await?)
}

async fn get(object: &Proxy<'_>, interface: &str, name: &str) -> Result<OwnedValue> {
    Ok(object.call("Get", &(interface, name)).await?)
}
