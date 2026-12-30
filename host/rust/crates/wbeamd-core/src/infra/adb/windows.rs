//! Windows ADB reverse ownership. A port in an ADB listing is not proof that
//! we created it. Only a successful --no-rebind grants removal rights.

use super::{
    adb_command, adb_query, mdns_instance, ready_serials, run_quiet, same_transport,
    windows_listed_name, REVERSE_PAUSE,
};
use crate::infra::windows_profile::WindowsProfile;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::future::Future;
use std::io::{self, Seek, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::Instant;
use tokio::sync::{watch, Mutex};
use tracing::warn;

#[derive(Default)]
pub(crate) struct WindowsReverse {
    lease: Mutex<Option<Lease>>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
struct Route {
    serial: String,
    device: u16,
    host: u16,
}

/// Keep ownership through a daemon restart. An old, empty, unreadable or
/// ambiguous marker always quarantines the port.
#[derive(Serialize, Deserialize)]
struct Ownership {
    serial: String,
    port: u16,
    routes: BTreeSet<Route>,
    uncertain: bool,
}

struct Lease {
    ticket: u64,
    marker: File,
    owner: Ownership,
    last: Option<Instant>,
}

fn marker_path(port: u16) -> PathBuf {
    crate::windows_user_data_dir()
        .join("reverse-ports")
        .join(format!("{port}.lease"))
}

pub fn windows_reverse_port_available(port: u16) -> bool {
    std::fs::symlink_metadata(marker_path(port))
        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

/// Fail before creating any Android mapping to a service already using this
/// host port. Only the streamer's subsequent bind can settle a later race.
fn preflight_preview_port(port: u16) -> io::Result<()> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .map(drop)
        .map_err(|error| {
            let message = format!(
                "preview listener 127.0.0.1:{port} unavailable, no ADB changes made. {error}"
            );
            io::Error::new(error.kind(), message)
        })
}

fn read_owner(file: &File, port: u16, serial: &str) -> io::Result<Ownership> {
    let mut owner: Ownership = serde_json::from_reader(file)?;
    let profile = WindowsProfile::Preview;
    let valid_routes = owner.routes.iter().all(|route| {
        same_transport(&route.serial, serial)
            && ((route.device == profile.android_stream_port() && route.host == port)
                || (route.device == profile.android_control_port()
                    && route.host == profile.control_port()))
    });
    if owner.uncertain
        || !same_transport(&owner.serial, serial)
        || owner.port != port
        || !profile.accepts_session_port(port)
        || !valid_routes
    {
        return Err(io::Error::other("reserved for a previous ADB session"));
    }
    // The session can follow a renamed mDNS instance. Removal rights in
    // owner.routes deliberately stay bound to the exact original ADB name.
    owner.serial = serial.to_owned();
    Ok(owner)
}

/// A stopped or crashed daemon can leave a reverse mapping on the device.
/// Only resume the same preview device on exactly its recorded host port.
pub fn windows_recover_port(serial: &str) -> Option<u16> {
    if WindowsProfile::current() != WindowsProfile::Preview {
        return None;
    }
    let markers = std::fs::read_dir(marker_path(0).parent()?).ok()?;
    let mut candidates = markers.flatten().filter_map(|entry| {
        let name = entry.file_name();
        let port = name.to_str()?.strip_suffix(".lease")?.parse().ok()?;
        if !WindowsProfile::Preview.accepts_session_port(port) {
            return None;
        }
        let file = File::open(marker_path(port)).ok()?;
        read_owner(&file, port, serial).ok().map(|_| port)
    });
    let port = candidates.next()?;
    if candidates.next().is_some() {
        warn!(%serial, "multiple stale ADB leases match, leaving all reserved");
        return None;
    }
    Some(port)
}

#[derive(Debug, PartialEq, Eq)]
enum Cleanup {
    Released,
    Offline,
    Uncertain,
}

impl Lease {
    fn ensure_trusted(&self) -> io::Result<()> {
        if self.owner.uncertain {
            return Err(io::Error::other(
                "previous ADB operation was not confirmed, port quarantined",
            ));
        }
        Ok(())
    }

    async fn release_routes<F: Future<Output = Cleanup> + Send>(
        &mut self,
        mut revoke: impl FnMut(Route) -> F,
    ) -> io::Result<bool> {
        // A crash during --remove must never authorize a later daemon to
        // remove a route that another process recreated in the meantime.
        let mut uncertain = self.owner.uncertain;
        self.owner.uncertain = true;
        self.save()?;
        for route in self.owner.routes.clone() {
            match revoke(route.clone()).await {
                Cleanup::Released => {
                    self.owner.routes.remove(&route);
                }
                Cleanup::Offline => {}
                Cleanup::Uncertain => uncertain = true,
            }
        }
        self.owner.uncertain = uncertain;
        self.save()?;
        Ok(!self.owner.uncertain && self.owner.routes.is_empty())
    }

    fn reconcile(
        &mut self,
        serial: &str,
        listing: &str,
        profile: WindowsProfile,
    ) -> io::Result<()> {
        let previous_count = self.owner.routes.len();
        self.owner.routes.retain(|route| {
            // reverse_name verified a unique live alias. A changed or missing
            // endpoint invalidates every older Preview alias of this transport.
            // Surviving routes still retain their exact original removal name.
            let observed = route.serial == serial
                || (profile == WindowsProfile::Preview && same_transport(&route.serial, serial));
            !observed || route.is_present(listing).unwrap_or(true)
        });
        if self.owner.routes.len() != previous_count {
            // Losing a route also loses the right to remove it. In particular
            // another process can win --no-rebind after this snapshot.
            self.save()?;
        }
        Ok(())
    }

    fn save(&mut self) -> io::Result<()> {
        let bytes = serde_json::to_vec(&self.owner)?;
        self.marker.rewind()?;
        self.marker.set_len(0)?;
        self.marker.write_all(&bytes)?;
        self.marker.sync_all()
    }

    fn open(port: u16, ticket: u64, serial: &str) -> io::Result<Self> {
        let path = marker_path(port);
        std::fs::create_dir_all(path.parent().expect("reverse marker directory"))?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).share_mode(0);
        let (marker, owner) = match options.create_new(true).open(&path) {
            Ok(file) => (
                file,
                Ownership {
                    serial: serial.to_string(),
                    port,
                    routes: BTreeSet::new(),
                    uncertain: false,
                },
            ),
            Err(error)
                if error.kind() == io::ErrorKind::AlreadyExists
                    && WindowsProfile::current() == WindowsProfile::Preview =>
            {
                let file = options.create_new(false).open(&path)?;
                let owner = read_owner(&file, port, serial)?;
                (file, owner)
            }
            Err(error) => return Err(error),
        };
        let mut lease = Self {
            ticket,
            marker,
            owner,
            last: None,
        };
        lease.save()?;
        Ok(lease)
    }
}

impl WindowsReverse {
    pub async fn reserve(&self, port: u16, ticket: u64, serial: &str) -> io::Result<()> {
        let mut lease = self.lease.lock().await;
        if let Some(active) = lease.as_ref() {
            active.ensure_trusted()?;
            return if active.ticket == ticket
                && active.owner.port == port
                && active.owner.serial == serial
            {
                Ok(())
            } else {
                Err(io::Error::other(
                    "a different ADB session still holds this lease",
                ))
            };
        }
        // A live lease can already have a streamer listening on this port.
        // Only preflight a new reservation or a recovery after server exit.
        if WindowsProfile::current() == WindowsProfile::Preview {
            preflight_preview_port(port)?;
        }
        *lease = Some(Lease::open(port, ticket, serial)?);
        Ok(())
    }

    pub async fn refresh(
        &self,
        ticket: u64,
        stop_requests: &watch::Sender<u64>,
        serial: &str,
        control_port: u16,
        reason: &str,
    ) -> io::Result<()> {
        let mut guard = self.lease.lock().await;
        let Some(lease) = guard.as_mut().filter(|lease| lease.ticket == ticket) else {
            return Ok(());
        };
        lease.ensure_trusted()?;
        if *stop_requests.borrow() != ticket
            || (reason != "start" && lease.last.is_some_and(|at| at.elapsed() < REVERSE_PAUSE))
        {
            return Ok(());
        }
        lease.last = Some(Instant::now());
        let profile = WindowsProfile::current();
        if serial != lease.owner.serial {
            return Err(io::Error::other("ADB session owner changed"));
        }
        let name = reverse_name(serial, profile).await?;
        let mut retry = reason == "start";
        let missing = loop {
            let listing = list(&name).await?;
            lease.reconcile(&name, &listing, profile)?;
            match missing_routes(&listing, &name, &lease.owner, profile, control_port) {
                Ok(missing) => break missing,
                Err(_) if retry && *stop_requests.borrow() == ticket => {
                    // A previous connection may still be closing. Only retry
                    // the read. A persistent collision always fails closed.
                    retry = false;
                    tokio::time::sleep(REVERSE_PAUSE).await;
                }
                Err(error) => return Err(error),
            }
        };
        for route in missing {
            if *stop_requests.borrow() != ticket {
                return Ok(());
            }
            let mut command = adb_command();
            command.args([
                "-s",
                &name,
                "reverse",
                "--no-rebind",
                &format!("tcp:{}", route.device),
                &format!("tcp:{}", route.host),
            ]);
            match run_quiet(&mut command).await {
                Ok(status) if status.success() => {
                    // Legacy Android needs the control port even after Stop.
                    if profile == WindowsProfile::Preview || route.host != control_port {
                        lease.owner.routes.insert(route);
                        lease.save()?;
                    }
                }
                Ok(_) => {
                    return Err(io::Error::other(format!(
                        "ADB refused reverse tcp:{} for {name}; existing mappings were preserved",
                        route.device
                    )))
                }
                Err(error) => {
                    // The ADB server can finish after the client times out.
                    lease.owner.uncertain = true;
                    lease.save()?;
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    pub async fn revoke(&self) {
        // A queued refresh must see an empty lease when it acquires the lock.
        let mut guard = self.lease.lock().await;
        let Some(mut lease) = guard.take() else {
            return;
        };
        let port = lease.owner.port;
        let confirmed = lease
            .release_routes(revoke_route)
            .await
            .unwrap_or_else(|error| {
                warn!(%error, stream_port = port, "could not record ADB cleanup");
                false
            });
        drop(lease);
        if confirmed {
            if let Err(error) = std::fs::remove_file(marker_path(port)) {
                warn!(%error, stream_port = port, "could not release Windows video port reservation");
            }
        } else {
            warn!(
                stream_port = port,
                "Windows video port reserved because ADB reverse removal was not confirmed"
            );
        }
    }
}

/// An mDNS rename may be temporary. Do not select one of several equivalent
/// advertisements or guess the old alias when ADB itself did not respond.
async fn reverse_name(serial: &str, profile: WindowsProfile) -> io::Result<String> {
    if mdns_instance(serial).is_none() {
        return Ok(serial.to_owned());
    }
    let mut ready = ready_serials()
        .await
        .ok_or_else(|| io::Error::other("ADB did not report the available transports"))?;
    let index = windows_listed_name(&ready, serial, profile).ok_or_else(|| {
        io::Error::other(format!(
            "ADB transport for {serial} is offline or ambiguous"
        ))
    })?;
    Ok(ready.swap_remove(index))
}

async fn list(serial: &str) -> io::Result<String> {
    let mut command = adb_command();
    command.args(["-s", serial, "reverse", "--list"]);
    adb_query(command).await.ok_or_else(|| {
        io::Error::other(format!(
            "could not verify ADB reverse mappings for {serial}"
        ))
    })
}

fn destination(listing: &str, device: u16) -> io::Result<Option<&str>> {
    let key = format!("tcp:{device}");
    let mut result = None;
    for line in listing.lines() {
        let mut fields = line.split_whitespace().rev();
        let host = fields.next();
        if fields.next() == Some(&key) {
            if result.is_some() {
                return Err(io::Error::other(format!(
                    "ambiguous ADB reverse mapping for {key}"
                )));
            }
            result = host;
        }
    }
    Ok(result)
}

/// Validate the whole group before installing any of it. The atomic ADB
/// --no-rebind option also protects against a race after this snapshot.
fn missing_routes(
    listing: &str,
    serial: &str,
    owner: &Ownership,
    profile: WindowsProfile,
    control_port: u16,
) -> io::Result<Vec<Route>> {
    let mut endpoints = vec![
        (profile.android_stream_port(), owner.port),
        (profile.android_control_port(), control_port),
    ];
    if profile == WindowsProfile::Standard && owner.port != profile.android_stream_port() {
        endpoints.push((owner.port, owner.port));
    }
    let mut missing = Vec::new();
    for (device, host) in endpoints {
        let route = Route {
            serial: serial.to_string(),
            device,
            host,
        };
        // A unique numeric mDNS alias can use a surviving route read-only.
        // Do not insert this new name in the ledger without --no-rebind.
        let known = owner.routes.contains(&route)
            || (profile == WindowsProfile::Preview
                && owner.routes.iter().any(|entry| {
                    same_transport(&entry.serial, serial)
                        && entry.device == device
                        && entry.host == host
                }));
        match destination(listing, device)? {
            None => missing.push(route),
            Some(target) if target == format!("tcp:{host}")
                && (host == control_port || known) => {}
            Some(target) => return Err(io::Error::other(format!(
                "ADB reverse tcp:{device} -> {target} on {serial} is already in use; leaving it unchanged"
            ))),
        }
    }
    Ok(missing)
}

impl Route {
    fn is_present(&self, listing: &str) -> io::Result<bool> {
        destination(listing, self.device)
            .map(|host| host == Some(format!("tcp:{}", self.host).as_str()))
    }
}

async fn revoke_route(route: Route) -> Cleanup {
    let active = reverse_name(&route.serial, WindowsProfile::current()).await;
    revoke_checked(
        &route,
        active.as_deref().ok(),
        || list(&route.serial),
        || async {
            let mut command = adb_command();
            command.args([
                "-s",
                &route.serial,
                "reverse",
                "--remove",
                &format!("tcp:{}", route.device),
            ]);
            run_quiet(&mut command)
                .await
                .is_ok_and(|status| status.success())
        },
    )
    .await
}

async fn revoke_checked<L, R>(
    route: &Route,
    active: Option<&str>,
    mut listing: impl FnMut() -> L,
    remove: impl FnOnce() -> R,
) -> Cleanup
where
    L: Future<Output = io::Result<String>> + Send,
    R: Future<Output = bool> + Send,
{
    // A surviving alias can receive video, but is never evidence that this
    // daemon created a mapping under that name. Keep the reservation offline.
    if active != Some(route.serial.as_str()) {
        return Cleanup::Offline;
    }
    let Ok(initial) = listing().await else {
        return Cleanup::Offline;
    };
    match route.is_present(&initial) {
        Ok(false) => return Cleanup::Released,
        Err(_) => return Cleanup::Uncertain,
        Ok(true) => {}
    }
    if remove().await
        && listing()
            .await
            .is_ok_and(|listing| matches!(route.is_present(&listing), Ok(false)))
    {
        Cleanup::Released
    } else {
        Cleanup::Uncertain
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use WindowsProfile::{Preview, Standard};

    const WIFI: &str = "adb-TESTPAD-key (2)._adb-tls-connect._tcp";
    const ORIGINAL: &str = "adb-TESTPAD-key._adb-tls-connect._tcp";
    const CONNECTED: &str = "UsbFfs tcp:15000 tcp:25002\nUsbFfs tcp:15001 tcp:25001\n";
    const EXISTING: &str =
        "UsbFfs tcp:5000 tcp:5002\r\nUsbFfs tcp:5001 tcp:9170\r\nUsbFfs tcp:5002 tcp:5002\r\n";

    fn owner(port: u16) -> Ownership {
        Ownership {
            serial: WIFI.to_owned(),
            port,
            routes: BTreeSet::new(),
            uncertain: false,
        }
    }

    fn original_owner() -> Ownership {
        let mut owner = owner(25002);
        owner.serial = ORIGINAL.to_string();
        let routes = missing_routes(EXISTING, ORIGINAL, &owner, Preview, 25001).unwrap();
        owner.routes.extend(routes);
        owner
    }

    #[tokio::test]
    async fn preview_rejects_an_occupied_listener_before_reserving_or_mapping() {
        let held = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = held.local_addr().unwrap().port();
        let error = preflight_preview_port(port).unwrap_err();
        assert!(error.to_string().contains(&format!("127.0.0.1:{port}")));
        if WindowsProfile::current() == Preview {
            let reverse = WindowsReverse::default();
            let error = reverse.reserve(port, 0, WIFI).await.unwrap_err();
            assert!(error.to_string().contains("no ADB changes made"));
            assert!(reverse.lease.lock().await.is_none());
        }
        assert_eq!(held.local_addr().unwrap().port(), port);
        drop(held);
        preflight_preview_port(port).unwrap();
    }

    #[test]
    fn numeric_alias_can_reuse_or_restore_routes_before_and_after_restart() {
        let path =
            std::env::temp_dir().join(format!("wbeam-adb-alias-{}.lease", std::process::id()));
        let original = original_owner();
        std::fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
        let read = |serial: &str| read_owner(&File::open(&path).unwrap(), 25002, serial);
        assert!(read("TESTPAD").is_err());
        assert!(read("adb-TESTPAD-other (2)._adb-tls-connect._tcp").is_err());
        let restored = read(WIFI).unwrap();
        assert_eq!(restored.serial, WIFI);
        for owner in [original, restored] {
            let missing = |listing| missing_routes(listing, WIFI, &owner, Preview, 25001);
            assert!(missing(CONNECTED).unwrap().is_empty());
            assert!(owner.routes.iter().all(|route| route.serial == ORIGINAL));
            let renew = missing(EXISTING).unwrap();
            assert_eq!(renew.len(), 2);
            assert!(renew.iter().all(|route| route.serial == WIFI));
            let partial = missing("tcp:15000 tcp:25002").unwrap();
            assert_eq!(partial.len(), 1);
            assert_eq!(partial[0].device, 15001);
            assert!(missing("tcp:15000 tcp:25009").is_err());
            assert!(missing("tcp:15001 tcp:5001").is_err());
            assert!(missing_routes(
                CONNECTED,
                "adb-TESTPAD-other._adb-tls-connect._tcp",
                &owner,
                Preview,
                25001
            )
            .is_err());
        }
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn offline_or_renamed_transport_never_grants_removal_rights() {
        let owner = original_owner();
        let route = owner.routes.first().unwrap();
        for alias in [None, Some(WIFI), Some("TESTPAD")] {
            assert_eq!(
                revoke_checked(
                    route,
                    alias,
                    || async { panic!("must not inspect another alias") },
                    || async { panic!("must not remove on another alias") },
                )
                .await,
                Cleanup::Offline
            );
        }
        for (listing, confirmed) in [
            (None, Cleanup::Offline),
            (
                Some("tcp:15000 tcp:25002\ntcp:15000 tcp:25003"),
                Cleanup::Uncertain,
            ),
            (Some("tcp:15000 tcp:25003"), Cleanup::Released),
            (Some(EXISTING), Cleanup::Released),
        ] {
            let released = revoke_checked(
                route,
                Some(ORIGINAL),
                || async {
                    listing
                        .map(str::to_string)
                        .ok_or_else(|| io::Error::other("offline"))
                },
                || async { panic!("must not remove a changed or ambiguous mapping") },
            )
            .await;
            assert_eq!(released, confirmed);
        }
    }

    #[tokio::test]
    async fn removal_requires_both_success_and_a_verified_second_read() {
        let owner = original_owner();
        let route = owner.routes.first().unwrap();
        for (removed, after, expected) in [
            (false, Some(EXISTING), Cleanup::Uncertain),
            (true, None, Cleanup::Uncertain),
            (true, Some(CONNECTED), Cleanup::Uncertain),
            (true, Some(EXISTING), Cleanup::Released),
        ] {
            let mut replies = [Some(CONNECTED), after].into_iter();
            let mut attempts = 0;
            let confirmed = revoke_checked(
                route,
                Some(ORIGINAL),
                || {
                    std::future::ready(
                        replies
                            .next()
                            .unwrap()
                            .map(str::to_string)
                            .ok_or_else(|| io::Error::other("offline")),
                    )
                },
                || async {
                    attempts += 1;
                    removed
                },
            )
            .await;
            assert_eq!(attempts, 1);
            assert_eq!(confirmed, expected);
        }
    }

    #[tokio::test]
    async fn partial_cleanup_retains_only_unconfirmed_routes_across_restart() {
        let path =
            std::env::temp_dir().join(format!("wbeam-adb-partial-{}.lease", std::process::id()));
        let mut lease = Lease {
            ticket: 1,
            marker: File::create(&path).unwrap(),
            owner: original_owner(),
            last: None,
        };
        lease.save().unwrap();
        assert!(!lease
            .release_routes(|route| std::future::ready(if route.device == 15000 {
                Cleanup::Released
            } else {
                Cleanup::Offline
            }))
            .await
            .unwrap());
        drop(lease);
        let restored = read_owner(&File::open(&path).unwrap(), 25002, WIFI).unwrap();
        assert_eq!(restored.routes.len(), 1);
        assert_eq!(restored.routes.first().unwrap().device, 15001);
        assert!(missing_routes(CONNECTED, WIFI, &restored, Preview, 25001).is_err());
        let mut lease = Lease {
            ticket: 2,
            marker: File::create(&path).unwrap(),
            owner: restored,
            last: None,
        };
        assert!(!lease
            .release_routes(|_| std::future::ready(Cleanup::Uncertain))
            .await
            .unwrap());
        drop(lease);
        assert!(read_owner(&File::open(&path).unwrap(), 25002, WIFI).is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn preview_touches_only_two_ports_even_with_three_existing_routes() {
        let mut owner = owner(25002);
        let missing = missing_routes(EXISTING, WIFI, &owner, Preview, 25001).unwrap();
        assert_eq!(
            missing
                .iter()
                .map(|r| (r.device, r.host))
                .collect::<Vec<_>>(),
            [(15000, 25002), (15001, 25001)]
        );
        owner.routes.extend(missing);
        let connected = format!("{EXISTING}UsbFfs tcp:15000 tcp:25002\ntcp:15001 tcp:25001\n");
        assert!(missing_routes(&connected, WIFI, &owner, Preview, 25001)
            .unwrap()
            .is_empty());
        let lost = connected.replace("UsbFfs tcp:15000 tcp:25002", "");
        let renew = missing_routes(&lost, WIFI, &owner, Preview, 25001).unwrap();
        assert_eq!(renew.len(), 1);
        assert_eq!(renew[0].device, 15000);
        assert_eq!(renew[0].serial, WIFI);
    }

    #[test]
    fn any_foreign_mapping_blocks_the_group_before_video_is_installed() {
        for conflict in [
            "UsbFfs tcp:15001 tcp:7777",
            "UsbFfs tcp:15000 tcp:7777",
            "UsbFfs tcp:15000 tcp:25002",
            "UsbFfs tcp:15000 localabstract:other",
            "tcp:15001 tcp:25001\ntcp:15001 tcp:25001",
        ] {
            assert!(
                missing_routes(conflict, WIFI, &owner(25002), Preview, 25001).is_err(),
                "{conflict}"
            );
        }
        assert!(missing_routes(EXISTING, WIFI, &owner(5002), Standard, 9170).is_err());
    }

    #[test]
    fn standard_keeps_the_compatibility_alias_and_borrows_existing_control() {
        let routes =
            missing_routes("tcp:5001 tcp:9170", WIFI, &owner(5002), Standard, 9170).unwrap();
        assert_eq!(
            routes
                .iter()
                .map(|r| (r.device, r.host))
                .collect::<Vec<_>>(),
            [(5000, 5002), (5002, 5002)]
        );
        assert_eq!(
            missing_routes("", WIFI, &owner(5000), Standard, 5001)
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn renamed_alias_invalidates_lost_and_replaced_routes_even_after_restart() {
        let path =
            std::env::temp_dir().join(format!("wbeam-adb-renamed-{}.lease", std::process::id()));
        for listing in [
            "tcp:15001 tcp:25001",
            "tcp:15000 tcp:25999\ntcp:15001 tcp:25001",
        ] {
            let mut lease = Lease {
                ticket: 1,
                marker: File::create(&path).unwrap(),
                owner: original_owner(),
                last: None,
            };
            lease.save().unwrap();
            lease.reconcile(WIFI, listing, Preview).unwrap();
            assert_eq!(lease.owner.routes.len(), 1);
            assert_eq!(lease.owner.routes.first().unwrap().device, 15001);
            drop(lease);
            for serial in [WIFI, ORIGINAL] {
                let owner = read_owner(&File::open(&path).unwrap(), 25002, serial).unwrap();
                assert!(missing_routes(CONNECTED, serial, &owner, Preview, 25001).is_err());
            }
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn alias_round_trip_never_duplicates_removal_rights() {
        let path =
            std::env::temp_dir().join(format!("wbeam-adb-roundtrip-{}.lease", std::process::id()));
        let mut lease = Lease {
            ticket: 1,
            marker: File::create(&path).unwrap(),
            owner: original_owner(),
            last: None,
        };
        for (next, previous) in [(WIFI, ORIGINAL), (ORIGINAL, WIFI)] {
            lease.reconcile(next, CONNECTED, Preview).unwrap();
            assert!(lease
                .owner
                .routes
                .iter()
                .all(|route| route.serial == previous));
            lease.reconcile(next, EXISTING, Preview).unwrap();
            assert!(lease.owner.routes.is_empty());
            let fresh = missing_routes(EXISTING, next, &lease.owner, Preview, 25001).unwrap();
            lease.owner.routes.extend(fresh);
            assert_eq!(lease.owner.routes.len(), 2);
            assert!(lease.owner.routes.iter().all(|route| route.serial == next));
        }
        drop(lease);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn lost_route_is_not_owned_if_another_process_recreates_it() {
        let path =
            std::env::temp_dir().join(format!("wbeam-adb-lost-{}.lease", std::process::id()));
        let mut lease = Lease {
            ticket: 1,
            marker: File::create(&path).unwrap(),
            owner: owner(25002),
            last: None,
        };
        let ours = missing_routes("", WIFI, &lease.owner, Preview, 25001).unwrap();
        lease.owner.routes.extend(ours);
        lease
            .reconcile(WIFI, "tcp:15001 tcp:25001", Preview)
            .unwrap();
        assert_eq!(lease.owner.routes.len(), 1);
        assert_eq!(lease.owner.routes.first().unwrap().device, 15001);
        let reclaimed = "tcp:15000 tcp:25002\ntcp:15001 tcp:25001";
        assert!(missing_routes(reclaimed, WIFI, &lease.owner, Preview, 25001).is_err());
        drop(lease);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn stale_markers_are_reusable_only_by_the_original_serial_and_port() {
        let path = std::env::temp_dir().join(format!("wbeam-adb-{}.lease", std::process::id()));
        let mut owner = owner(25002);
        let read = |port, serial: &str| read_owner(&File::open(&path).unwrap(), port, serial);
        std::fs::write(&path, "").unwrap();
        assert!(read(25002, WIFI).is_err());
        std::fs::write(&path, serde_json::to_vec(&owner).unwrap()).unwrap();
        assert!(read(25002, WIFI).is_ok());
        assert!(read(25003, WIFI).is_err());
        assert!(read(25002, "OTHER").is_err());
        owner.uncertain = true;
        std::fs::write(&path, serde_json::to_vec(&owner).unwrap()).unwrap();
        assert!(read(25002, WIFI).is_err());
        owner.uncertain = false;
        owner.routes.insert(Route {
            serial: WIFI.to_owned(),
            device: 5000,
            host: 25002,
        });
        std::fs::write(&path, serde_json::to_vec(&owner).unwrap()).unwrap();
        assert!(read(25002, WIFI).is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn uncertain_lease_blocks_same_ticket_reserve_and_refresh_without_adb() {
        let path =
            std::env::temp_dir().join(format!("wbeam-adb-uncertain-{}.lease", std::process::id()));
        let mut owner = owner(25002);
        owner.uncertain = true;
        let reverse = WindowsReverse {
            lease: Mutex::new(Some(Lease {
                ticket: 1,
                marker: File::create(&path).unwrap(),
                owner,
                last: None,
            })),
        };
        let (stops, _) = watch::channel(1);
        assert!(reverse.reserve(25002, 1, WIFI).await.is_err());
        assert!(reverse
            .refresh(1, &stops, WIFI, 25001, "start")
            .await
            .unwrap_err()
            .to_string()
            .contains("quarantined"));
        let mut lease = reverse.lease.lock().await.take().unwrap();
        assert!(lease.last.is_none());
        assert!(!lease
            .release_routes(|_| std::future::ready(Cleanup::Released))
            .await
            .unwrap());
        drop(lease);
        assert!(read_owner(&File::open(&path).unwrap(), 25002, WIFI).is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn stale_tickets_and_empty_leases_never_attempt_adb() {
        let path =
            std::env::temp_dir().join(format!("wbeam-adb-stale-{}.lease", std::process::id()));
        let reverse = WindowsReverse {
            lease: Mutex::new(Some(Lease {
                ticket: 1,
                marker: File::create(&path).unwrap(),
                owner: owner(5002),
                last: None,
            })),
        };
        let (stops, _) = watch::channel(2);
        assert!(reverse.reserve(5002, 1, WIFI).await.is_ok());
        assert!(reverse.reserve(5002, 2, WIFI).await.is_err());
        assert!(reverse.reserve(5003, 1, WIFI).await.is_err());
        assert!(reverse.reserve(5002, 1, "OTHER").await.is_err());
        reverse
            .refresh(1, &stops, "fixture", 5001, "test")
            .await
            .unwrap();
        let mut lease = reverse.lease.lock().await;
        assert!(lease.take().unwrap().last.is_none());
        drop(lease);
        reverse
            .refresh(2, &stops, "fixture", 5001, "test")
            .await
            .unwrap();
        assert!(reverse.lease.lock().await.is_none());
        std::fs::remove_file(path).unwrap();
    }
}
