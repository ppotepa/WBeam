//! Local test double. No ADB daemon or Android device is contacted.
use std::{
    collections::BTreeMap,
    env,
    fs::{read_to_string, OpenOptions},
    io::Write,
};

fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    let path = env::var_os("WAYBEAM_TEST_LOG").expect("test log");
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .unwrap();
    let command = args.join(" ");
    if command.starts_with("pair ") {
        writeln!(log, "pair").unwrap();
        println!("Successfully paired to 127.0.0.1:39101");
        return;
    }
    let first_offline = std::path::Path::new(&path)
        .with_extension("offline")
        .exists();
    if first_offline
        && args.first().is_some_and(|s| s == "-s")
        && args.get(1).is_some_and(|s| s == "TEST01")
    {
        eprintln!("device TEST01 not found");
        std::process::exit(1);
    }
    // Replay successful operations only. A failed --no-rebind must leave
    // the old endpoint intact, even when the destination happens to match.
    let mut routes = BTreeMap::new();
    let recorded = read_to_string(&path).unwrap();
    if args.get(2).is_some_and(|s| s == "reverse") {
        for line in recorded.lines() {
            let fields: Vec<_> = line.split_whitespace().collect();
            match fields.as_slice() {
                ["-s", serial, "reverse", "--remove", device] if *serial == args[1] => {
                    routes.remove(*device);
                }
                ["-s", serial, "reverse", "--no-rebind", device, host]
                | ["-s", serial, "reverse", device, host]
                    if *serial == args[1] =>
                {
                    routes.insert(*device, *host);
                }
                _ => {}
            }
        }
        if args.get(3).is_some_and(|s| s == "--no-rebind") && routes.contains_key(args[4].as_str())
        {
            eprintln!("cannot rebind existing socket");
            std::process::exit(1);
        }
    }
    writeln!(log, "{command}").unwrap();
    if command == "devices" || command == "devices -l" {
        let detailed = command == "devices -l";
        println!("List of devices attached");
        if !first_offline {
            let details = if detailed {
                " model:WayBeam_Test transport_id:5"
            } else {
                ""
            };
            println!("TEST01\tdevice{details}");
        }
        let details = if detailed {
            " model:Second_Test transport_id:6"
        } else {
            ""
        };
        println!("TEST02\tdevice{details}");
    } else if command.ends_with("reverse --list") {
        for (device, host) in routes {
            println!("UsbFfs {device} {host}");
        }
    } else if command.ends_with("get-state") {
        println!("device");
    } else if command.starts_with("connect ") {
        println!("connected to 127.0.0.1:39102");
    } else if command.contains(" install ") {
        println!("Success");
    } else if command.contains("wm size") {
        println!("Physical size: 1280x720");
    } else if command.contains("wm density") {
        println!("Physical density: 240");
    } else if command.contains("pm path") {
        println!("package:/data/app/com.wbeam/base.apk");
    } else if command.contains("am start") {
        println!("Starting: Intent {{ cmp=com.wbeam/.MainActivity }}");
    } else if !command.contains(" reverse ") {
        std::process::exit(1);
    }
}
