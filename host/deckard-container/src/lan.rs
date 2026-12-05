//! Android's services on the phone's local networks. Android sits on the
//! bridge, so nothing on Wi-Fi hears its mDNS or can reach it. While Android
//! runs this relays mDNS between the bridge and each local network, with the
//! phone's address there in Android's records, and forwards only the ports
//! of the apps that advertise a service. It also moves Android onto the
//! phone's Wi-Fi or Ethernet, at the phone's address, as the phone moves.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use nix::ifaddrs::getifaddrs;
use nix::net::if_::InterfaceFlags;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use simple_dns::rdata::RData;
use simple_dns::{CLASS, Packet, PacketFlag, ResourceRecord};
use socket2::{Domain, Protocol, SockAddr, Socket, Type};

use crate::Result;
use crate::command::{self, Command};
use crate::network::{BRIDGE_ADDRESS, Network, Uplink};

const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const MDNS: u16 = 5353;
const CHAIN: &str = "DECKARD_LAN";
/// Android's first app UID within a user's range.
const FIRST_APP_UID: u32 = 10_000;
const PER_USER_UIDS: u32 = 100_000;
const RESCAN: Duration = Duration::from_secs(3);

/// The relay's thread; [`Relay::stop`] undoes everything it set up.
pub struct Relay {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Relay {
    /// `pid` is Android's init, whose network namespace names the listeners.
    #[must_use]
    pub fn start(network: Network, pid: u32) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            if let Err(error) = run(&network, pid, &flag) {
                eprintln!("deckard-containerd: local network relay: {error}");
            }
        });
        Self { stop, thread }
    }

    pub fn stop(self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.thread.join();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Proto {
    Tcp,
    Udp,
}

impl Proto {
    const fn name(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Listener {
    proto: Proto,
    port: u16,
    uid: u32,
}

type Forward = (String, Proto, u16, Ipv4Addr);

struct Link {
    address: Ipv4Addr,
    socket: UdpSocket,
}

impl Link {
    fn open(interface: &str, address: Ipv4Addr) -> io::Result<Self> {
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        socket.set_reuse_address(true)?;
        socket.set_reuse_port(true)?;
        socket.bind_device(Some(interface.as_bytes()))?;
        socket.bind(&SockAddr::from(SocketAddrV4::new(
            Ipv4Addr::UNSPECIFIED,
            MDNS,
        )))?;
        socket.join_multicast_v4(&GROUP, &address)?;
        socket.set_multicast_if_v4(&address)?;
        socket.set_multicast_loop_v4(false)?;
        socket.set_multicast_ttl_v4(255)?;
        socket.set_nonblocking(true)?;
        Ok(Self {
            address,
            socket: socket.into(),
        })
    }

    fn send(&self, packet: &[u8]) {
        let _ = self.socket.send_to(packet, (GROUP, MDNS));
    }
}

fn on_bridge(address: Ipv4Addr) -> bool {
    address.octets()[..3] == BRIDGE_ADDRESS.octets()[..3] && address != BRIDGE_ADDRESS
}

/// `packet` as it goes to the other side: questions asked for multicast
/// answers, so they come back through here, and for a local network at
/// `address`, Android's address there in place of the bridge's or the
/// `uplink` one, and none of the records only the bridge can use.
fn relayed(packet: &[u8], address: Option<Ipv4Addr>, uplink: Option<Ipv4Addr>) -> Option<Vec<u8>> {
    let mut packet = Packet::parse(packet).ok()?;
    for question in &mut packet.questions {
        question.unicast_response = false;
    }
    if let Some(address) = address {
        for records in [
            &mut packet.answers,
            &mut packet.name_servers,
            &mut packet.additional_records,
        ] {
            records.retain(|record| !bridge_only(record));
            for record in records.iter_mut() {
                if let RData::A(a) = &mut record.rdata
                    && (on_bridge(Ipv4Addr::from(a.address))
                        || uplink == Some(Ipv4Addr::from(a.address)))
                {
                    a.address = address.into();
                }
            }
        }
    }
    packet.build_bytes_vec_compressed().ok()
}

/// Android's IPv6 is link-local to the bridge, and its reverse names map
/// the bridge's addresses.
fn bridge_only(record: &ResourceRecord<'_>) -> bool {
    let reverse = record
        .name
        .get_labels()
        .iter()
        .rev()
        .nth(1)
        .is_some_and(|label| {
            let label = label.to_string();
            label.eq_ignore_ascii_case("in-addr") || label.eq_ignore_ascii_case("ip6")
        });
    reverse || matches!(record.rdata, RData::AAAA(_))
}

/// The answers' services, with port 0 for those leaving, and pointers.
fn announced(packet: &Packet<'_>) -> (Vec<(String, u16)>, Vec<ResourceRecord<'static>>) {
    let mut services = Vec::new();
    let mut pointers = Vec::new();
    for record in packet.answers.iter().chain(&packet.additional_records) {
        match &record.rdata {
            RData::SRV(srv) => {
                let port = if record.ttl == 0 { 0 } else { srv.port };
                services.push((record.name.to_string(), port));
            }
            RData::PTR(_) => pointers.push(record.clone().into_owned()),
            _ => {}
        }
    }
    (services, pointers)
}

/// The bound sockets in a `/proc/net/{tcp,udp}{,6}` table.
fn listeners(table: &str, proto: Proto) -> Vec<Listener> {
    let bound = match proto {
        Proto::Tcp => "0A",
        Proto::Udp => "07",
    };
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let local = fields.get(1)?;
            if *fields.get(3)? != bound {
                return None;
            }
            Some(Listener {
                proto,
                port: u16::from_str_radix(local.rsplit(':').next()?, 16).ok()?,
                uid: fields.get(7)?.parse().ok()?,
            })
        })
        .collect()
}

/// What to forward to Android: each advertised port, and every other port
/// of the app listening on it. A system service keeps its other ports.
fn exposed(
    services: &HashMap<String, (Ipv4Addr, u16)>,
    listeners: &[Listener],
    uid_base: u32,
) -> BTreeSet<(Proto, u16, Ipv4Addr)> {
    let mut out = BTreeSet::new();
    for &(android, port) in services.values() {
        for owner in listeners.iter().filter(|listener| listener.port == port) {
            let app = owner
                .uid
                .checked_sub(uid_base)
                .is_some_and(|uid| uid % PER_USER_UIDS >= FIRST_APP_UID);
            for listener in listeners {
                let ours = if app {
                    listener.uid == owner.uid
                } else {
                    listener == owner
                };
                if ours && listener.port != MDNS {
                    out.insert((listener.proto, listener.port, android));
                }
            }
        }
    }
    out
}

fn android_listeners(pid: u32) -> (Vec<Listener>, u32) {
    let net = format!("/proc/{pid}/net");
    let mut found = Vec::new();
    for (table, proto) in [
        ("tcp", Proto::Tcp),
        ("tcp6", Proto::Tcp),
        ("udp", Proto::Udp),
        ("udp6", Proto::Udp),
    ] {
        if let Ok(text) = fs::read_to_string(format!("{net}/{table}")) {
            found.extend(listeners(&text, proto));
        }
    }
    let uid_base = fs::read_to_string(format!("/proc/{pid}/uid_map"))
        .ok()
        .and_then(|map| {
            let mut fields = map.split_whitespace();
            (fields.next()? == "0").then_some(())?;
            fields.next()?.parse().ok()
        })
        .unwrap_or(0);
    (found, uid_base)
}

/// Up, multicast-capable IPv4 networks other than the bridge.
fn local_networks(bridge: &str) -> HashMap<String, Ipv4Addr> {
    let wanted =
        InterfaceFlags::IFF_UP | InterfaceFlags::IFF_RUNNING | InterfaceFlags::IFF_MULTICAST;
    let unwanted = InterfaceFlags::IFF_LOOPBACK | InterfaceFlags::IFF_POINTOPOINT;
    let Ok(interfaces) = getifaddrs() else {
        return HashMap::new();
    };
    interfaces
        .filter(|i| i.flags.contains(wanted) && !i.flags.intersects(unwanted))
        .filter(|i| i.interface_name != bridge)
        .filter_map(|i| Some((i.interface_name, i.address?.as_sockaddr_in()?.ip())))
        .collect()
}

fn chain_rule(forward: &Forward, change: &str) -> Command {
    let (network, proto, port, android) = forward;
    let proto = proto.name();
    Command::line(&format!(
        "iptables -w -t nat {change} {CHAIN} -i {network} -m addrtype --dst-type LOCAL \
         -p {proto} --dport {port} -j DNAT --to-destination {android}"
    ))
}

fn chain(add: bool) -> Result<()> {
    let jump = Command::line(&format!("iptables -w -t nat -D PREROUTING -j {CHAIN}"));
    while command::run(jump.clone()).is_ok() {}
    let _ = command::run(Command::line(&format!("iptables -w -t nat -F {CHAIN}")));
    let _ = command::run(Command::line(&format!("iptables -w -t nat -X {CHAIN}")));
    if add {
        command::run(Command::line(&format!("iptables -w -t nat -N {CHAIN}")))?;
        command::run(Command::line(&format!(
            "iptables -w -t nat -I PREROUTING -j {CHAIN}"
        )))?;
    }
    Ok(())
}

struct State {
    networks: HashMap<String, Link>,
    services: HashMap<String, (Ipv4Addr, u16)>,
    pointers: HashSet<ResourceRecord<'static>>,
    forwarded: BTreeSet<Forward>,
    uplink: Option<Uplink>,
}

impl State {
    /// Android follows the phone onto its Wi-Fi or Ethernet and off it.
    fn follow(&mut self, network: &Network, pid: u32) {
        let uplink = Uplink::current();
        if uplink == self.uplink {
            return;
        }
        match network.follow(pid, self.uplink, uplink) {
            Ok(()) => self.uplink = uplink,
            Err(error) => eprintln!("deckard-containerd: Android on the phone's network: {error}"),
        }
    }

    fn rescan(&mut self, bridge: &str) {
        let current = local_networks(bridge);
        self.networks
            .retain(|name, link| current.get(name) == Some(&link.address));
        for (name, address) in current {
            if self.networks.contains_key(&name) {
                continue;
            }
            match Link::open(&name, address) {
                Ok(link) => {
                    self.networks.insert(name, link);
                }
                Err(error) => eprintln!("deckard-containerd: mDNS on {name}: {error}"),
            }
        }
    }

    fn forward(&mut self, pid: u32) {
        let wanted: BTreeSet<Forward> = if self.services.is_empty() {
            BTreeSet::new()
        } else {
            let (listeners, uid_base) = android_listeners(pid);
            let ports = exposed(&self.services, &listeners, uid_base);
            self.networks
                .keys()
                .flat_map(|network| {
                    ports
                        .iter()
                        .map(move |&(proto, port, android)| (network.clone(), proto, port, android))
                })
                .collect()
        };
        for gone in self.forwarded.difference(&wanted) {
            let _ = command::run(chain_rule(gone, "-D"));
        }
        self.forwarded.retain(|forward| wanted.contains(forward));
        for new in wanted {
            if !self.forwarded.contains(&new) && command::run(chain_rule(&new, "-A")).is_ok() {
                self.forwarded.insert(new);
            }
        }
    }

    fn android_sent(&mut self, packet: &[u8], from: Ipv4Addr) {
        let Ok(parsed) = Packet::parse(packet) else {
            return;
        };
        if parsed.has_flags(PacketFlag::RESPONSE) {
            let (services, pointers) = announced(&parsed);
            for (name, port) in services {
                if port == 0 {
                    self.services.remove(&name);
                } else {
                    self.services.insert(name, (from, port));
                }
            }
            for pointer in pointers {
                if pointer.ttl == 0 {
                    self.pointers.remove(&pointer);
                } else {
                    self.pointers.replace(pointer);
                }
            }
        }
        for link in self.networks.values() {
            let uplink = self.uplink.map(|uplink| uplink.address);
            if let Some(out) = relayed(packet, Some(link.address), uplink) {
                link.send(&out);
            }
        }
    }

    /// Browsers on each network drop Android's services now, not when
    /// their records expire.
    fn goodbye(&self) {
        if self.pointers.is_empty() {
            return;
        }
        let mut packet = Packet::new_reply(0);
        packet.set_flags(PacketFlag::AUTHORITATIVE_ANSWER);
        packet.answers = self
            .pointers
            .iter()
            .map(|pointer| {
                let mut pointer = pointer.clone();
                pointer.ttl = 0;
                pointer.class = CLASS::IN;
                pointer
            })
            .collect();
        if let Ok(out) = packet.build_bytes_vec_compressed() {
            for link in self.networks.values() {
                link.send(&out);
            }
        }
    }
}

fn mdns_source(from: SocketAddr) -> Option<Ipv4Addr> {
    match from {
        SocketAddr::V4(from) if from.port() == MDNS => Some(*from.ip()),
        _ => None,
    }
}

fn run(network: &Network, pid: u32, stop: &AtomicBool) -> Result<()> {
    let bridge = network.bridge.as_str();
    let android = Link::open(bridge, BRIDGE_ADDRESS)?;
    chain(true)?;
    let mut state = State {
        networks: HashMap::new(),
        services: HashMap::new(),
        pointers: HashSet::new(),
        forwarded: BTreeSet::new(),
        uplink: None,
    };
    let mut scanned: Option<Instant> = None;
    let mut buffer = vec![0_u8; 9000];
    let timeout = Timespec {
        tv_sec: 1,
        tv_nsec: 0,
    };
    while !stop.load(Ordering::Relaxed) {
        if scanned.is_none_or(|at| at.elapsed() >= RESCAN) {
            state.rescan(bridge);
            state.follow(network, pid);
            state.forward(pid);
            scanned = Some(Instant::now());
        }
        {
            let mut fds: Vec<PollFd<'_>> = std::iter::once(&android)
                .chain(state.networks.values())
                .map(|link| PollFd::new(&link.socket, PollFlags::IN))
                .collect();
            match poll(&mut fds, Some(&timeout)) {
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(error) => {
                    eprintln!("deckard-containerd: local network relay: {error}");
                    break;
                }
            }
        }
        while let Ok((length, from)) = android.socket.recv_from(&mut buffer) {
            if let Some(from) = mdns_source(from).filter(|from| on_bridge(*from)) {
                state.android_sent(&buffer[..length], from);
            }
        }
        for link in state.networks.values() {
            while let Ok((length, from)) = link.socket.recv_from(&mut buffer) {
                let local = matches!(from.ip(), IpAddr::V4(ip) if ip == link.address);
                if mdns_source(from).is_some()
                    && !local
                    && let Some(out) = relayed(&buffer[..length], None, None)
                {
                    android.send(&out);
                }
            }
        }
    }
    state.goodbye();
    for forward in &state.forwarded {
        let _ = command::run(chain_rule(forward, "-D"));
    }
    chain(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use simple_dns::rdata::{A, AAAA, PTR, SRV};
    use simple_dns::{Name, QCLASS, QTYPE, Question, TYPE};

    const PHONE: Ipv4Addr = Ipv4Addr::new(192, 168, 68, 55);
    const ANDROID: Ipv4Addr = Ipv4Addr::new(192, 168, 240, 2);

    fn record(name: &str, ttl: u32, rdata: RData<'static>) -> ResourceRecord<'static> {
        ResourceRecord::new(
            Name::new_unchecked(name).into_owned(),
            CLASS::IN,
            ttl,
            rdata,
        )
    }

    fn announcement(ttl: u32) -> Vec<u8> {
        let mut packet = Packet::new_reply(0);
        packet.answers = vec![
            record(
                "_warpinator._tcp.local",
                ttl,
                RData::PTR(PTR(Name::new_unchecked("phone._warpinator._tcp.local"))),
            ),
            record(
                "phone._warpinator._tcp.local",
                ttl,
                RData::SRV(SRV {
                    priority: 0,
                    weight: 0,
                    port: 42000,
                    target: Name::new_unchecked("Android.local"),
                }),
            ),
            record(
                "Android.local",
                ttl,
                RData::A(A {
                    address: ANDROID.into(),
                }),
            ),
            record(
                "Android.local",
                ttl,
                RData::AAAA(AAAA {
                    address: 0xfe80_u128 << 112 | 2,
                }),
            ),
            record(
                "2.240.168.192.in-addr.arpa",
                ttl,
                RData::PTR(PTR(Name::new_unchecked("Android.local"))),
            ),
        ];
        packet.build_bytes_vec_compressed().unwrap_or_default()
    }

    #[test]
    fn a_network_sees_android_at_the_phones_address_there() -> Result<()> {
        let out = relayed(&announcement(120), Some(PHONE), None).ok_or("not relayed")?;
        let packet = Packet::parse(&out)?;
        let types: Vec<TYPE> = packet.answers.iter().map(|r| r.rdata.type_code()).collect();
        assert_eq!(types, [TYPE::PTR, TYPE::SRV, TYPE::A]);
        assert!(
            packet
                .answers
                .iter()
                .any(|r| matches!(&r.rdata, RData::A(a) if Ipv4Addr::from(a.address) == PHONE))
        );
        Ok(())
    }

    #[test]
    fn another_network_sees_android_at_the_phones_address_there() -> Result<()> {
        let usb = Ipv4Addr::new(172, 16, 42, 1);
        let announced = announcement(120);
        let mut packet = Packet::parse(&announced)?;
        for record in &mut packet.answers {
            if let RData::A(a) = &mut record.rdata {
                a.address = PHONE.into();
            }
        }
        let out = relayed(
            &packet.build_bytes_vec_compressed()?,
            Some(usb),
            Some(PHONE),
        )
        .ok_or("not relayed")?;
        let addresses: Vec<Ipv4Addr> = Packet::parse(&out)?
            .answers
            .iter()
            .filter_map(|r| match &r.rdata {
                RData::A(a) => Some(Ipv4Addr::from(a.address)),
                _ => None,
            })
            .collect();
        assert_eq!(addresses, [usb]);
        Ok(())
    }

    #[test]
    fn a_relayed_question_asks_for_a_multicast_answer() -> Result<()> {
        let mut query = Packet::new_query(0);
        query.questions.push(Question::new(
            Name::new_unchecked("_warpinator._tcp.local"),
            QTYPE::TYPE(TYPE::PTR),
            QCLASS::CLASS(CLASS::IN),
            true,
        ));
        let out = relayed(&query.build_bytes_vec()?, None, None).ok_or("not relayed")?;
        assert!(!Packet::parse(&out)?.questions[0].unicast_response);
        Ok(())
    }

    #[test]
    fn a_service_leaves_with_its_goodbye() -> Result<()> {
        let (services, pointers) = announced(&Packet::parse(&announcement(120))?);
        assert_eq!(
            services,
            [("phone._warpinator._tcp.local".to_string(), 42000)]
        );
        assert_eq!(pointers.len(), 2);
        let (services, _) = announced(&Packet::parse(&announcement(0))?);
        assert_eq!(services, [("phone._warpinator._tcp.local".to_string(), 0)]);
        Ok(())
    }

    #[test]
    fn only_the_advertising_apps_ports_are_forwarded() {
        let tcp = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
            0: 00000000:A410 00000000:0000 0A 00000000:00000000 00:00000000 00000000 110123 0 1\n\
            1: 00000000:A411 00000000:0000 0A 00000000:00000000 00:00000000 00000000 110123 0 2\n\
            2: 00000000:15B3 00000000:0000 0A 00000000:00000000 00:00000000 00000000 101000 0 3\n\
            3: 0100007F:A412 0200007F:1F90 01 00000000:00000000 00:00000000 00000000 110123 0 4\n\
            4: 00000000:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000 110456 0 5\n";
        let udp = "  sl  local_address rem_address   st\n\
            0: 00000000:14E9 00000000:0000 07 00000000:00000000 00:00000000 00000000 110123 0 6\n";
        let mut found = listeners(tcp, Proto::Tcp);
        found.extend(listeners(udp, Proto::Udp));
        let services = HashMap::from([("phone".to_string(), (ANDROID, 42000))]);
        let ports: Vec<(Proto, u16)> = exposed(&services, &found, 100_000)
            .into_iter()
            .map(|(proto, port, _)| (proto, port))
            .collect();
        assert_eq!(ports, [(Proto::Tcp, 42000), (Proto::Tcp, 42001)]);

        let system = HashMap::from([("adb".to_string(), (ANDROID, 5555))]);
        let ports: Vec<u16> = exposed(&system, &found, 100_000)
            .into_iter()
            .map(|(_, port, _)| port)
            .collect();
        assert_eq!(ports, [5555]);
        assert!(exposed(&HashMap::new(), &found, 100_000).is_empty());
    }
}
