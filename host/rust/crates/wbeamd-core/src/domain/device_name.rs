//! Which device an adb name stands for. Over Wi-Fi adb calls it
//! `adb-<serial>-<suffix>._adb-tls-connect._tcp`, and Android announces it as
//! `... (2)` while the old announcement is still known, so one device has
//! several names. No dependencies: the panel compiles this file too.

/// The device behind `name`. A name such as `IP:port` stands for itself only.
pub fn device_of(name: &str) -> &str {
    let Some((instance, _)) = name
        .strip_prefix("adb-")
        .and_then(|rest| rest.split_once("._adb"))
    else {
        return name;
    };
    instance.rsplit_once('-').map_or(instance, |(device, _)| device)
}

#[cfg(test)]
mod tests {
    use super::device_of;

    #[test]
    fn every_name_of_a_device_leads_to_it() {
        for name in [
            "TESTPAD1",
            "adb-TESTPAD1-aB3dE9._adb-tls-connect._tcp",
            "adb-TESTPAD1-aB3dE9 (2)._adb-tls-connect._tcp",
            "adb-TESTPAD1._adb._tcp",
        ] {
            assert_eq!(device_of(name), "TESTPAD1", "{name}");
        }
        for name in ["TESTPAD", "192.168.1.20:41235", "adb-TESTPAD1"] {
            assert_eq!(device_of(name), name);
        }
    }
}
