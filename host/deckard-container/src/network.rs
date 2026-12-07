//! The container's bridge, NAT rules and dnsmasq (upstream
//! `data/scripts/waydroid-net.sh`), and Android on the phone's own network.

use std::fs;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use deckard_host_tools::files;
use nix::ifaddrs::getifaddrs;

use crate::Result;
use crate::command::{self, Command};

const SUBNET: &str = "192.168.240.0/24";
pub const BRIDGE_ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 168, 240, 1);
/// Android's address on the bridge, as the host sees it, while Android
/// holds the phone's address on an [`Uplink`].
pub const ANDROID_ON_BRIDGE: Ipv4Addr = Ipv4Addr::new(192, 168, 240, 2);
/// Android's side of the veth, named in `lxc/config_3`.
const ANDROID_INTERFACE: &str = "eth0";

/// The phone's Wi-Fi or Ethernet network. Android takes the phone's own
/// address there, so its apps show and advertise it. Mobile data, VPNs and
/// USB keep Android behind NAT.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Uplink {
    pub address: Ipv4Addr,
    pub prefix: u8,
    pub gateway: Ipv4Addr,
}

impl Uplink {
    /// The default route's network, if it is Wi-Fi or Ethernet.
    #[must_use]
    pub fn current() -> Option<Self> {
        let routes = fs::read_to_string("/proc/net/route").ok()?;
        let (interface, gateway) = default_route(&routes)?;
        if !wifi_or_ethernet(&Path::new("/sys/class/net").join(&interface)) {
            return None;
        }
        let uplink = getifaddrs().ok()?.find_map(|i| {
            if i.interface_name != interface {
                return None;
            }
            let netmask = i.netmask?.as_sockaddr_in()?.ip();
            Some(Self {
                address: i.address?.as_sockaddr_in()?.ip(),
                prefix: u8::try_from(u32::from(netmask).count_ones()).ok()?,
                gateway,
            })
        })?;
        uplink.usable().then_some(uplink)
    }

    fn netmask(self) -> Ipv4Addr {
        Ipv4Addr::from(
            u32::MAX
                .checked_shl(32 - u32::from(self.prefix))
                .unwrap_or(0),
        )
    }

    fn usable(self) -> bool {
        let mask = u32::from(self.netmask());
        let same = u32::from(self.address) & mask == u32::from(self.gateway) & mask;
        (8..=30).contains(&self.prefix) && same && self.address != self.gateway
    }

    /// Android's rules, in its own namespace, between this address and
    /// [`ANDROID_ON_BRIDGE`].
    fn android_nat(self, change: &str) -> [String; 2] {
        let address = self.address;
        [
            format!(
                "iptables -w -t nat {change} POSTROUTING -o {ANDROID_INTERFACE} -s {address} \
                 -j SNAT --to-source {ANDROID_ON_BRIDGE}"
            ),
            format!(
                "iptables -w -t nat {change} PREROUTING -i {ANDROID_INTERFACE} \
                 -d {ANDROID_ON_BRIDGE} -j DNAT --to-destination {address}"
            ),
        ]
    }
}

/// The interface and gateway of the lowest-metric IPv4 default route.
fn default_route(table: &str) -> Option<(String, Ipv4Addr)> {
    const UP_GATEWAY: u32 = 0x3;
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let hex = |index: usize| u32::from_str_radix(fields.get(index)?, 16).ok();
            let flags = hex(3)?;
            let default = hex(1)? == 0 && hex(7)? == 0 && flags & UP_GATEWAY == UP_GATEWAY;
            let metric: u32 = fields.get(6)?.parse().ok()?;
            let gateway = Ipv4Addr::from(hex(2)?.to_ne_bytes());
            default.then(|| (metric, (fields[0].to_owned(), gateway)))
        })
        .min_by_key(|(metric, _)| *metric)
        .map(|(_, route)| route)
}

/// A real Ethernet-framed device that is Wi-Fi or wired: not a modem, USB
/// gadget, bridge, tunnel or veth.
fn wifi_or_ethernet(sys: &Path) -> bool {
    let ether = fs::read_to_string(sys.join("type")).is_ok_and(|kind| kind.trim() == "1");
    let uevent = fs::read_to_string(sys.join("uevent")).unwrap_or_default();
    let devtype = uevent
        .lines()
        .find_map(|line| line.strip_prefix("DEVTYPE="));
    ether && sys.join("device").exists() && matches!(devtype, None | Some("wlan"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Change {
    Add,
    Remove,
}

#[derive(Clone, Debug)]
pub struct Network {
    pub bridge: String,
    pub runtime: PathBuf,
}

impl Network {
    /// # Errors
    /// The bridge is not a plain interface name or the runtime path is
    /// relative or holds whitespace.
    pub fn new(bridge: String, runtime: PathBuf) -> Result<Self> {
        let plain = bridge
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        let spaced = runtime.to_string_lossy().contains(char::is_whitespace);
        if bridge.is_empty() || bridge.len() > 15 || !plain || !runtime.is_absolute() || spaced {
            return Err("invalid bridge or runtime directory".into());
        }
        Ok(Self { bridge, runtime })
    }

    #[must_use]
    pub fn marker(&self) -> PathBuf {
        self.runtime.join("network_up")
    }

    fn pidfile(&self) -> PathBuf {
        self.runtime.join("dnsmasq.pid")
    }

    fn firewall(&self, change: Change) -> Vec<Command> {
        let (insert, append) = match change {
            Change::Add => ("-I", "-A"),
            Change::Remove => ("-D", "-D"),
        };
        let bridge = &self.bridge;
        let mut rules = Vec::new();
        for protocol in ["udp", "tcp"] {
            for port in ["67", "53"] {
                rules.push(format!(
                    "-w {insert} INPUT -i {bridge} -p {protocol} --dport {port} -j ACCEPT"
                ));
            }
        }
        for direction in ["-i", "-o"] {
            rules.push(format!(
                "-w {insert} FORWARD {direction} {bridge} -j ACCEPT"
            ));
        }
        rules.push(format!(
            "-w -t nat {append} POSTROUTING -s {SUBNET} ! -d {SUBNET} -j MASQUERADE"
        ));
        rules.push(format!(
            "-w -t mangle {append} POSTROUTING -o {bridge} -p udp -m udp --dport 68 -j CHECKSUM --checksum-fill"
        ));
        let mut commands = Vec::with_capacity(rules.len());
        for rule in rules {
            commands.push(Command::line(&format!("iptables {rule}")));
        }
        commands
    }

    /// Leases Android an address on the bridge or, on `uplink`, the
    /// phone's address there, which the host itself answers to.
    fn dnsmasq(&self, uplink: Option<Uplink>) -> Command {
        let passwd = fs::read_to_string("/etc/passwd").unwrap_or_default();
        let (bridge, pidfile) = (&self.bridge, self.pidfile());
        let user = dnsmasq_account(&passwd);
        // The phone's address goes to whichever MAC Android has now: a lease
        // kept on disk would hold it for a MAC Android no longer uses.
        let leases = match uplink {
            None => format!("--dhcp-leasefile=/var/lib/misc/dnsmasq.{bridge}.leases"),
            Some(_) => "--leasefile-ro".to_owned(),
        };
        let range = match uplink {
            None => "--dhcp-range=192.168.240.2,192.168.240.254".to_owned(),
            Some(uplink) => {
                let (address, netmask, gateway) =
                    (uplink.address, uplink.netmask(), uplink.gateway);
                format!(
                    "--shared-network={bridge},{address} \
                     --dhcp-range={address},{address},{netmask},infinite --no-ping \
                     --dhcp-option=option:router,{gateway} \
                     --dhcp-option=option:dns-server,{BRIDGE_ADDRESS}"
                )
            }
        };
        Command::line(&format!(
            "dnsmasq --conf-file=/dev/null --strict-order --bind-interfaces \
             --pid-file={} --user={user} --listen-address=192.168.240.1 \
             {range} --dhcp-lease-max=253 \
             --dhcp-no-override --except-interface=lo --interface={bridge} \
             {leases} --dhcp-authoritative",
            pidfile.display()
        ))
    }

    fn delete_bridge(&self) -> Command {
        Command::line(&format!("ip link delete {}", self.bridge))
    }

    fn rollback(&self, rules: &[Command]) {
        for rule in rules.iter().rev() {
            let _ = command::run(rule.clone());
        }
        let _ = command::run(self.delete_bridge());
    }

    /// Brings the network up unless our marker says it is; undoes what it
    /// did on failure.
    ///
    /// # Errors
    /// A foreign bridge exists, the runtime directory is unsafe or a command fails.
    pub fn start(&self) -> Result<()> {
        if self.marker().exists() {
            return Ok(());
        }
        if Path::new("/sys/class/net").join(&self.bridge).exists() {
            return Err("bridge already exists without our marker".into());
        }
        if fs::symlink_metadata(&self.runtime).is_ok_and(|metadata| metadata.is_symlink()) {
            return Err("runtime directory is a symlink".into());
        }
        fs::create_dir_all(&self.runtime)?;
        let bridge = &self.bridge;
        let setup = [
            format!("ip link add dev {bridge} type bridge"),
            "sysctl -w net.ipv4.ip_forward=1".into(),
            format!("ip addr add 192.168.240.1/24 dev {bridge}"),
            format!("ip link set dev {bridge} address 00:16:3e:00:00:01"),
            format!("ip link set dev {bridge} up"),
            // On an uplink Android holds the phone's address: the host
            // answers its ARP for that network and takes its packets.
            format!("sysctl -w net.ipv4.conf.{bridge}.proxy_arp=1"),
            format!("sysctl -w net.ipv4.conf.{bridge}.arp_ignore=1"),
            format!("sysctl -w net.ipv4.conf.{bridge}.accept_local=1"),
        ];
        for (index, line) in setup.iter().enumerate() {
            if let Err(error) = command::run(Command::line(line)) {
                if index > 0 {
                    let _ = command::run(self.delete_bridge());
                }
                return Err(error);
            }
        }
        let remove = self.firewall(Change::Remove);
        let add = self.firewall(Change::Add);
        for (installed, rule) in add.into_iter().enumerate() {
            if let Err(error) = command::run(rule) {
                self.rollback(&remove[..installed]);
                return Err(error);
            }
        }
        if let Err(error) = command::run(self.dnsmasq(None)) {
            self.rollback(&remove);
            return Err(error);
        }
        if let Err(error) = fs::write(self.marker(), b"up\n") {
            if let Ok(Some(pid)) = verified_dnsmasq_pid(&self.pidfile()) {
                let _ = command::run(Command::new(["kill".into(), pid.to_string()]));
            }
            self.rollback(&remove);
            return Err(error.into());
        }
        Ok(())
    }

    /// Moves Android, whose init is `pid`, from `from` to `to`, `None`
    /// being NAT on the bridge. Its link drops so that it asks for a lease
    /// again.
    ///
    /// # Errors
    /// The dnsmasq PID file is foreign or a command fails.
    pub fn follow(&self, pid: u32, from: Option<Uplink>, to: Option<Uplink>) -> Result<()> {
        if let Some(old) = verified_dnsmasq_pid(&self.pidfile())? {
            command::run(Command::new(["kill".into(), old.to_string()]))?;
            let deadline = Instant::now() + Duration::from_secs(3);
            while Path::new(&format!("/proc/{old}")).exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(50));
            }
        }
        command::run(self.dnsmasq(to))?;
        let (bridge, netns) = (&self.bridge, format!("nsenter -t {pid} -n"));
        let neighbour = format!("ip neigh del {ANDROID_ON_BRIDGE} dev {bridge}");
        for rule in from
            .into_iter()
            .chain(to)
            .flat_map(|uplink| uplink.android_nat("-D"))
        {
            let _ = command::run(Command::line(&format!("{netns} {rule}")));
        }
        let _ = command::run(Command::line(&neighbour));
        if let Some(to) = to {
            for rule in to.android_nat("-A") {
                command::run(Command::line(&format!("{netns} {rule}")))?;
            }
            let link = command::run(Command::line(&format!(
                "{netns} ip -o link show {ANDROID_INTERFACE}"
            )))?;
            let mac = link
                .split_whitespace()
                .skip_while(|word| *word != "link/ether")
                .nth(1)
                .ok_or("Android's interface has no MAC address")?;
            command::run(Command::line(&format!(
                "ip neigh replace {ANDROID_ON_BRIDGE} lladdr {mac} dev {bridge} nud permanent"
            )))?;
        }
        let ports = Path::new("/sys/class/net").join(bridge).join("brif");
        for port in fs::read_dir(ports)? {
            let port = port?.file_name();
            let port = port.to_string_lossy();
            command::run(Command::line(&format!("ip link set dev {port} down")))?;
            thread::sleep(Duration::from_secs(1));
            command::run(Command::line(&format!("ip link set dev {port} up")))?;
        }
        Ok(())
    }

    /// # Errors
    /// The dnsmasq PID file is foreign or a command fails.
    pub fn stop(&self) -> Result<()> {
        if !self.marker().exists() {
            return Ok(());
        }
        if let Some(pid) = verified_dnsmasq_pid(&self.pidfile())? {
            command::run(Command::new(["kill".into(), pid.to_string()]))?;
        }
        let rules = self.firewall(Change::Remove);
        for rule in rules.into_iter().rev() {
            command::run(rule)?;
        }
        let bridge = &self.bridge;
        command::run(Command::line(&format!("ip addr flush dev {bridge}")))?;
        command::run(Command::line(&format!("ip link set dev {bridge} down")))?;
        command::run(self.delete_bridge())?;
        fs::remove_file(self.marker())?;
        let _ = fs::remove_file(self.pidfile());
        Ok(())
    }
}

fn dnsmasq_account(passwd: &str) -> &'static str {
    let listed = |account: &str| {
        passwd.lines().any(|line| {
            line.strip_prefix(account)
                .is_some_and(|rest| rest.starts_with(':'))
        })
    };
    ["lxc-dnsmasq", "dnsmasq"]
        .into_iter()
        .find(|account| listed(account))
        .unwrap_or("nobody")
}

fn verified_dnsmasq_pid(pidfile: &Path) -> Result<Option<u32>> {
    let Some(contents) = files::found(fs::read_to_string(pidfile))? else {
        return Ok(None);
    };
    let pid: u32 = contents.trim().parse().map_err(|_| "invalid dnsmasq PID")?;
    if pid <= 1 {
        return Err("unsafe dnsmasq PID".into());
    }
    let Some(cmdline) = files::found(fs::read(format!("/proc/{pid}/cmdline")))? else {
        return Ok(None);
    };
    let expected = format!("--pid-file={}", pidfile.display());
    let args: Vec<&[u8]> = cmdline.split(|byte| *byte == 0).collect();
    let program = args
        .first()
        .map(|arg| String::from_utf8_lossy(arg).into_owned());
    let is_dnsmasq = program.is_some_and(|program| {
        Path::new(&program)
            .file_name()
            .is_some_and(|name| name == "dnsmasq")
    });
    if !is_dnsmasq || !args.contains(&expected.as_bytes()) {
        return Err("PID file does not identify our dnsmasq".into());
    }
    Ok(Some(pid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedicated_dnsmasq_account_takes_precedence() {
        let passwd = "nobody:x:65534:65534::/:/sbin/nologin\ndnsmasq:x:107:110::/:/sbin/nologin\n";
        assert_eq!(dnsmasq_account(passwd), "dnsmasq");
        assert_eq!(dnsmasq_account("dnsmasqx:x:1:1::/:/\n"), "nobody");
        assert!(Network::new("bad;name".into(), "/run/deckard".into()).is_err());
    }

    #[test]
    fn the_cheapest_default_route_is_the_uplink() {
        let table = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\n\
            ccmni0\t00000000\t00000000\t0001\t0\t0\t700\t00000000\n\
            wlan0\t00000000\t0144A8C0\t0003\t0\t0\t600\t00000000\n\
            wlan0\t0044A8C0\t00000000\t0001\t0\t0\t600\t00FCFFFF\n\
            eth0\t00000000\t0101A8C0\t0003\t0\t0\t900\t00000000\n";
        let gateway = Ipv4Addr::from(0x0144_A8C0_u32.to_ne_bytes());
        assert_eq!(default_route(table), Some(("wlan0".into(), gateway)));
        assert_eq!(default_route("Iface\n"), None);
    }

    #[test]
    fn android_leases_the_phones_address_on_an_uplink() -> Result<()> {
        let network = Network::new("deckard0".into(), "/run/deckard".into())?;
        let uplink = Uplink {
            address: Ipv4Addr::new(192, 168, 68, 71),
            prefix: 22,
            gateway: Ipv4Addr::new(192, 168, 68, 1),
        };
        assert!(uplink.usable());
        let args = network.dnsmasq(Some(uplink)).args;
        for arg in [
            "--shared-network=deckard0,192.168.68.71",
            "--dhcp-range=192.168.68.71,192.168.68.71,255.255.252.0,infinite",
            "--dhcp-option=option:router,192.168.68.1",
            "--leasefile-ro",
        ] {
            assert!(args.iter().any(|a| a == arg), "{arg} missing");
        }
        assert!(!args.iter().any(|a| a.starts_with("--dhcp-leasefile=")));
        let nat = network.dnsmasq(None).args;
        assert!(
            nat.iter()
                .any(|a| a.starts_with("--dhcp-range=192.168.240.2,"))
        );
        assert!(
            nat.iter()
                .any(|a| a == "--dhcp-leasefile=/var/lib/misc/dnsmasq.deckard0.leases")
        );
        let elsewhere = Uplink {
            gateway: Ipv4Addr::new(10, 0, 0, 1),
            ..uplink
        };
        assert!(!elsewhere.usable());
        Ok(())
    }
}
