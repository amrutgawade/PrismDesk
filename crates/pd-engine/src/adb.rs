//! Everything we ask of `adb`: running it with a deadline, watching for
//! devices, parsing its output, and turning its errors into advice.

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Keeps console children (adb) from flashing a window.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn command(serial: Option<&str>) -> Command {
    let mut c = Command::new(crate::paths::adb());
    c.creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null());
    if let Some(s) = serial {
        c.args(["-s", s]);
    }
    c
}

/// End `child` when we end, however we end. Without this a crash (or just
/// closing the dashboard) strands an adb process. Only the process itself is
/// tied: "silent breakaway" lets the adb server it may have started live on, as
/// other tools and open mirrors share it.
pub fn tether(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
    };
    // Kept open on purpose: Windows closes it when this process is gone.
    static JOB: OnceLock<Option<isize>> = OnceLock::new();
    let job = JOB.get_or_init(|| unsafe {
        let job = CreateJobObjectW(None, None).ok()?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
        let size = size_of_val(&info) as u32;
        SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const info).cast(), size)
            .ok()?;
        Some(job.0 as isize)
    });
    if let Some(job) = job {
        let result =
            unsafe { AssignProcessToJobObject(HANDLE(*job as *mut _), HANDLE(child.as_raw_handle())) };
        if let Err(e) = result {
            crate::log!("[adb] tether: {e}");
        }
    }
}

/// Run adb and return stdout, or a readable error. Kills it at the deadline: a
/// half-dead USB link can otherwise hang adb forever.
pub fn run(serial: Option<&str>, args: &[&str], deadline: Duration) -> Result<String, String> {
    let mut child =
        command(serial).args(args).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|_| {
            "adb is missing. Reinstall PrismDesk, or install Android platform-tools.".to_string()
        })?;
    let drain = |mut r: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = r.read_to_end(&mut b);
            String::from_utf8_lossy(&b).into_owned()
        })
    };
    let out = drain(Box::new(child.stdout.take().unwrap()));
    let err = drain(Box::new(child.stderr.take().unwrap()));
    let end = Instant::now() + deadline;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let Some(status) = status else { return Err("The phone stopped responding.".into()) };
    let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    // `adb connect` / `pair` report failure on stdout with exit code 0.
    let lower = out.to_ascii_lowercase();
    let soft_fail = ["failed", "cannot", "unable", "error"].iter().any(|w| lower.starts_with(w));
    if status.success() && !soft_fail {
        Ok(out)
    } else {
        Err(explain(if err.trim().is_empty() { &out } else { &err }))
    }
}

pub const TAP_ALLOW: &str =
    "Unlock the phone and tap Allow. Tick \u{201c}Always allow from this computer\u{201d} so it only asks once.";

/// adb's wording -> what to do about it.
pub fn explain(raw: &str) -> String {
    let l = raw.to_ascii_lowercase();
    let has = |w: &str| l.contains(w);
    if has("unauthorized") {
        TAP_ALLOW.into()
    } else if has("authorizing") {
        "The phone is still connecting.".into()
    } else if has("offline") {
        "The phone is offline. Unlock it, or reconnect the cable.".into()
    } else if has("not found") || has("no devices") {
        "The phone is disconnected.".into()
    } else if has("wrong password") || has("pairing code") {
        "That pairing code didn't work. Codes expire quickly, so check the one on the phone.".into()
    } else if has("10061") || has("refused") {
        "The phone refused the connection. Check that Wireless debugging is on and the port matches.".into()
    } else if has("10060") || has("timed out") || has("10065") || has("no route") {
        "Can't reach that address. Is the phone on the same Wi-Fi network?".into()
    } else if has("install_failed_update_incompatible") {
        "A version signed by someone else is already installed. Uninstall it first.".into()
    } else if has("install_failed_version_downgrade") {
        "A newer version is already installed.".into()
    } else if has("install_failed_user_restricted") {
        "The phone blocked the install. Allow \u{201c}Install via USB\u{201d} in Developer options.".into()
    } else if has("insufficient_storage") || has("no space") {
        "The phone is out of storage.".into()
    } else {
        let line = raw.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("adb failed");
        line.trim_start_matches("adb: ").trim_start_matches("error: ").to_string()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Ready,
    Unauthorized,
    Offline,
    /// Recovery, sideload, bootloader, permissions...
    Other,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Listed {
    pub serial: String,
    pub state: State,
    pub model: Option<String>,
}

/// Connected over the network rather than a cable?
pub fn is_wireless(serial: &str) -> bool {
    serial.contains("._adb-tls") || serial.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok())
}

/// Parse the body of `adb devices -l`.
pub fn parse_devices(text: &str) -> Vec<Listed> {
    text.lines()
        .filter(|l| !l.starts_with("List of") && !l.starts_with('*'))
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let serial = words.next()?.to_string();
            let state = match words.next()? {
                "device" => State::Ready,
                "unauthorized" | "authorizing" => State::Unauthorized,
                "offline" | "connecting" => State::Offline,
                _ => State::Other,
            };
            let model = words.find_map(|w| w.strip_prefix("model:")).map(|m| m.replace('_', " "));
            Some(Listed { serial, state, model })
        })
        .collect()
}

/// Watch for devices forever, calling `on_change` with the full list each time
/// it changes; it returns false to stop. Uses adb's push feed, so plugging in a
/// phone shows up at once and an idle app costs nothing. `Err` means adb itself
/// couldn't run; it keeps retrying.
pub fn watch(mut on_change: impl FnMut(Result<Vec<Listed>, String>) -> bool) {
    loop {
        let child =
            command(None).args(["track-devices", "-l"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
        match child {
            Ok(mut child) => {
                tether(&child);
                let mut out = child.stdout.take().unwrap();
                let mut go_on = true;
                while let Some(body) = read_block(&mut out) {
                    go_on = on_change(Ok(parse_devices(&body)));
                    if !go_on {
                        break;
                    }
                }
                let _ = child.kill();
                let _ = child.wait();
                if !go_on {
                    return;
                }
            }
            Err(e) => {
                crate::log!("[adb] {e}");
                let why = match e.kind() {
                    std::io::ErrorKind::NotFound => {
                        "adb.exe is missing. Reinstall PrismDesk, or put Android's platform-tools folder next to it.".into()
                    }
                    _ => e.to_string(),
                };
                if !on_change(Err(why)) {
                    return;
                }
            }
        }
        std::thread::sleep(Duration::from_secs(2)); // server restarted or missing
    }
}

/// One `track-devices` message: four hex digits of length, then that much text.
fn read_block(r: &mut impl Read) -> Option<String> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).ok()?;
    let n = usize::from_str_radix(std::str::from_utf8(&len).ok()?, 16).ok()?;
    let mut body = vec![0u8; n];
    r.read_exact(&mut body).ok()?;
    Some(String::from_utf8_lossy(&body).into_owned())
}

/// What a phone tells us about itself.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Info {
    pub name: String,
    pub tablet: bool,
    pub android: String,
    pub sdk: u32,
    pub battery: Option<u8>,
    pub charging: bool,
    /// The serial it has over USB, however it is connected now.
    pub hardware: String,
}

const NAME_PROPS: [&str; 7] = [
    "ro.product.marketname",
    "ro.vendor.oplus.market.name",
    "ro.product.realme.marketname",
    "ro.oppo.market.name",
    "ro.config.marketing_name",
    "ro.product.vendor.marketname",
    "ro.product.odm.marketname",
];
const OTHER_PROPS: [&str; 5] = [
    "ro.product.manufacturer",
    "ro.build.characteristics",
    "ro.build.version.release",
    "ro.build.version.sdk",
    "ro.serialno",
];

/// Read name, version and battery in a single round trip.
pub fn info(serial: &str, model: Option<&str>) -> Result<Info, String> {
    let props = NAME_PROPS.iter().chain(&OTHER_PROPS).map(|p| format!("getprop {p}"));
    let script = props.chain(["dumpsys battery".into()]).collect::<Vec<_>>().join("; ");
    let text = run(Some(serial), &["shell", &script], Duration::from_secs(6))?;
    Ok(parse_info(&text, model))
}

fn parse_info(text: &str, model: Option<&str>) -> Info {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let at = |i: usize| lines.get(i).copied().unwrap_or("");
    let n = NAME_PROPS.len();
    let name = (0..n).map(at).find(|l| !l.is_empty()).map(str::to_string).unwrap_or_else(|| {
        let (maker, model) = (at(n), model.unwrap_or("Android phone"));
        let redundant = maker.is_empty() || maker.eq_ignore_ascii_case("unknown");
        if redundant || model.to_ascii_lowercase().starts_with(&maker.to_ascii_lowercase()) {
            model.to_string()
        } else {
            let mut c = maker.chars();
            let first = c.next().map(|f| f.to_uppercase().to_string()).unwrap_or_default();
            format!("{first}{} {model}", c.as_str())
        }
    });
    let rest = lines.get(n + OTHER_PROPS.len()..).unwrap_or_default();
    let field = |key: &str| rest.iter().find_map(|l| l.strip_prefix(key)).map(str::trim);
    Info {
        name,
        tablet: at(n + 1).contains("tablet"),
        android: at(n + 2).to_string(),
        sdk: at(n + 3).parse().unwrap_or(0),
        battery: field("level:").and_then(|v| v.parse().ok()),
        charging: ["AC powered:", "USB powered:", "Wireless powered:"]
            .iter()
            .any(|k| field(k) == Some("true")),
        hardware: at(n + 4).to_string(),
    }
}

/// Move a USB phone onto Wi-Fi: find its address, open adb's TCP port, connect.
/// Returns the new wireless serial.
pub fn go_wireless(serial: &str) -> Result<String, String> {
    let quick = Duration::from_secs(6);
    let route = run(Some(serial), &["shell", "ip route"], quick)?;
    let ip = parse_wifi_ip(&route)
        .ok_or("The phone isn't on Wi-Fi. Connect it to the same network as this PC.")?;
    run(Some(serial), &["tcpip", "5555"], quick)?;
    let target = format!("{ip}:5555");
    // adbd restarts to open the port, which takes a moment.
    let mut last = Err("Couldn't connect.".to_string());
    for _ in 0..6 {
        std::thread::sleep(Duration::from_millis(700));
        last = run(None, &["connect", &target], quick);
        if last.is_ok() {
            break;
        }
    }
    last.map(|_| target)
}

/// adb forgets a network phone whose link broke, so call it again. `None` for
/// phones adb finds by itself: over USB, or announced on the network.
pub fn redial(serial: &str) -> Option<Result<(), String>> {
    if !is_address(serial) {
        return None;
    }
    // A half-dead link counts as "already connected" until it's hung up.
    let _ = run(None, &["disconnect", serial], Duration::from_secs(3));
    Some(run(None, &["connect", serial], Duration::from_secs(5)).map(drop))
}

fn is_address(serial: &str) -> bool {
    serial.rsplit_once(':').is_some_and(|(host, port)| !host.is_empty() && port.parse::<u16>().is_ok())
}

/// Whether `d` is an unusable cable link to a phone that already works another
/// way. Switching to Wi-Fi makes the phone ask about USB all over again.
pub fn is_spare_link(d: &Listed, all: &[Listed], hardware: impl Fn(&str) -> Option<String>) -> bool {
    let twin = |o: &Listed| o.state == State::Ready && hardware(&o.serial).as_deref() == Some(&d.serial);
    d.state != State::Ready && all.iter().any(twin)
}

/// The phone's own address out of `ip route`, preferring the Wi-Fi interface.
fn parse_wifi_ip(route: &str) -> Option<String> {
    let src = |l: &str| l.split_whitespace().skip_while(|w| *w != "src").nth(1).map(str::to_string);
    let wlan = route.lines().filter(|l| l.contains("wlan"));
    wlan.chain(route.lines().filter(|l| !l.contains("rmnet"))).find_map(src)
}

/// Connect to `ip:port` (5555 unless given). Returns the serial it gets.
pub fn connect(address: &str) -> Result<String, String> {
    let target = with_port(address)?;
    run(None, &["connect", &target], Duration::from_secs(12))?;
    Ok(target)
}

/// "192.168.1.42" -> "192.168.1.42:5555"; rejects what can't be an address.
fn with_port(address: &str) -> Result<String, String> {
    let a = address.trim();
    let (host, port) = a.rsplit_once(':').unwrap_or((a, "5555"));
    let host_ok = !host.is_empty()
        && !host.starts_with('-')
        && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    match port.parse::<u16>() {
        Ok(p) if p > 0 && host_ok => Ok(format!("{host}:{p}")),
        _ => Err("Enter an address like 192.168.1.42:5555.".into()),
    }
}

/// Pair with a phone showing a code (or QR), then connect to it. Pairing and
/// connecting use different ports, so the second is looked up over mDNS.
/// Returns the new serial.
pub fn pair(address: &str, secret: &str) -> Result<String, String> {
    if !address.contains(':') {
        return Err("Include the port shown on the phone, like 192.168.1.42:37129.".into());
    }
    let target = with_port(address)?;
    run(None, &["pair", &target, secret], Duration::from_secs(15))?;
    let ip = target.rsplit_once(':').map_or(target.as_str(), |(ip, _)| ip);
    for _ in 0..8 {
        let found = discover().into_iter().find(|(_, service, addr)| {
            service.starts_with("_adb-tls-connect") && addr.rsplit_once(':').is_some_and(|(a, _)| a == ip)
        });
        if let Some((name, service, addr)) = found {
            // adb usually connects by itself; asking again would list it twice.
            let auto = format!("{name}.{service}");
            let listed = run(None, &["devices", "-l"], Duration::from_secs(5)).unwrap_or_default();
            if parse_devices(&listed).iter().any(|d| d.serial.starts_with(&auto)) {
                return Ok(auto);
            }
            if let Ok(serial) = connect(&addr) {
                return Ok(serial);
            }
        }
        std::thread::sleep(Duration::from_millis(800));
    }
    Err("Paired. To finish, open the IP address tab and enter the address shown on the phone's Wireless debugging screen.".into())
}

/// Phones currently advertising over mDNS: (instance name, service, address).
pub fn discover() -> Vec<(String, String, String)> {
    let text = run(None, &["mdns", "services"], Duration::from_secs(4)).unwrap_or_default();
    parse_mdns(&text)
}

fn parse_mdns(text: &str) -> Vec<(String, String, String)> {
    text.lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            let (name, service, addr) = (w.next()?, w.next()?, w.next()?);
            service
                .starts_with("_adb")
                .then(|| (name.into(), service.trim_end_matches('.').into(), addr.into()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tethered_child_is_in_a_job() {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{
            Foundation::{BOOL, HANDLE},
            System::JobObjects::IsProcessInJob,
        };
        let mut child = Command::new("cmd")
            .args(["/c", "pause"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        tether(&child);
        let mut inside = BOOL(0);
        unsafe { IsProcessInJob(HANDLE(child.as_raw_handle()), None, &mut inside).unwrap() };
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(inside.as_bool());
    }

    #[test]
    fn addresses_get_a_port_and_a_sanity_check() {
        assert_eq!(with_port(" 192.168.1.42 ").unwrap(), "192.168.1.42:5555");
        assert_eq!(with_port("pixel.local:37000").unwrap(), "pixel.local:37000");
        for bad in ["", ":5555", "1.2.3.4:", "1.2.3.4:99999", "1.2.3.4:0", "-s evil", "a b"] {
            assert!(with_port(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn parses_a_mixed_device_list() {
        let text = "List of devices attached\n\
            NVJ7SGNBQGBARSSS       device product:duchamp model:2311DRK48I device:duchamp transport_id:4\n\
            R5CT                   unauthorized transport_id:5\n\
            192.168.1.42:5555      offline\n\
            * daemon started successfully\n\n";
        let d = parse_devices(text);
        assert_eq!(d.len(), 3);
        assert_eq!(d[0].model.as_deref(), Some("2311DRK48I"));
        assert_eq!(
            d.iter().map(|d| d.state).collect::<Vec<_>>(),
            [State::Ready, State::Unauthorized, State::Offline]
        );
        assert!(parse_devices("").is_empty());
    }

    #[test]
    fn reads_track_devices_blocks() {
        let mut r: &[u8] = b"0005hello0000zz";
        assert_eq!(read_block(&mut r).as_deref(), Some("hello"));
        assert_eq!(read_block(&mut r).as_deref(), Some(""));
        assert_eq!(read_block(&mut r), None);
    }

    #[test]
    fn tells_cable_from_network() {
        assert!(is_wireless("192.168.1.42:5555"));
        assert!(is_wireless("adb-NVJ7-x1y2z3._adb-tls-connect._tcp"));
        assert!(!is_wireless("NVJ7SGNBQGBARSSS"));
        assert!(!is_wireless("emulator-5554"));
        assert!(is_address("192.168.1.42:5555"));
        assert!(!is_address("adb-NVJ7-x1y2z3._adb-tls-connect._tcp") && !is_address("NVJ7SGNBQGBARSSS"));
    }

    #[test]
    fn info_prefers_the_marketing_name() {
        let text = "\n\n\n\n\nPOCO X6 Pro 5G\n\nXiaomi\nnosdcard\n16\n36\nNVJ7\n\
            Current Battery Service state:\n  AC powered: false\n  USB powered: true\n  level: 87\n";
        let i = parse_info(text, Some("2311DRK48I"));
        assert_eq!((i.name.as_str(), i.android.as_str(), i.sdk), ("POCO X6 Pro 5G", "16", 36));
        assert_eq!((i.battery, i.charging, i.tablet), (Some(87), true, false));
        assert_eq!(i.hardware, "NVJ7");
    }

    #[test]
    fn a_phone_on_wifi_hides_its_dead_cable_link() {
        let all = parse_devices("NVJ7 unauthorized\n10.0.0.5:5555 device\nOTHER unauthorized\n");
        let hw = |s: &str| (s == "10.0.0.5:5555").then(|| "NVJ7".to_string());
        let spare: Vec<bool> = all.iter().map(|d| is_spare_link(d, &all, hw)).collect();
        assert_eq!(spare, [true, false, false]);
        let both = parse_devices("NVJ7 device\n10.0.0.5:5555 device\n");
        assert!(!is_spare_link(&both[0], &both, hw), "a working cable stays on offer");
    }

    #[test]
    fn info_falls_back_to_maker_and_model() {
        let blank = "\n".repeat(7);
        assert_eq!(parse_info(&format!("{blank}samsung\ntablet\n"), Some("SM X710")).name, "Samsung SM X710");
        assert_eq!(parse_info(&format!("{blank}Google\n"), Some("google Pixel")).name, "google Pixel");
        assert_eq!(parse_info("", None).name, "Android phone");
    }

    #[test]
    fn finds_the_wifi_address() {
        let r = "10.9.0.0/16 dev rmnet0 proto kernel scope link src 10.9.1.1\n\
                 192.168.1.0/24 dev wlan0 proto kernel scope link src 192.168.1.42\n";
        assert_eq!(parse_wifi_ip(r).as_deref(), Some("192.168.1.42"));
        assert_eq!(parse_wifi_ip("10.9.0.0/16 dev rmnet0 src 10.9.1.1"), None);
    }

    #[test]
    fn parses_mdns_listings() {
        let t = "List of discovered mdns services\n\
                 prismdesk-ab12\t_adb-tls-pairing._tcp.\t192.168.1.42:37123\nbroken line\n";
        assert_eq!(
            parse_mdns(t),
            [("prismdesk-ab12".into(), "_adb-tls-pairing._tcp".into(), "192.168.1.42:37123".into())]
        );
    }

    #[test]
    fn errors_become_advice() {
        assert_eq!(explain("error: device unauthorized."), TAP_ALLOW);
        assert!(!explain("error: device still authorizing").contains("Allow"), "no prompt yet");
        assert!(explain("cannot connect to 1.2.3.4:5555: ... (10061)").contains("refused"));
        assert_eq!(explain("adb: something odd\n"), "something odd");
        assert_eq!(explain(""), "adb failed");
    }
}
