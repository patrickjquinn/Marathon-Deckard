//! The container's bridge, NAT rules and dnsmasq (upstream
//! `data/scripts/waydroid-net.sh`).

use std::fs;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use deckard_host_tools::files;

use crate::Result;
use crate::command::{self, Command};

const SUBNET: &str = "192.168.240.0/24";
pub const BRIDGE_ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 168, 240, 1);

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

    fn dnsmasq(&self) -> Command {
        let passwd = fs::read_to_string("/etc/passwd").unwrap_or_default();
        let (bridge, pidfile) = (&self.bridge, self.pidfile());
        let user = dnsmasq_account(&passwd);
        Command::line(&format!(
            "dnsmasq --conf-file=/dev/null --strict-order --bind-interfaces \
             --pid-file={} --user={user} --listen-address=192.168.240.1 \
             --dhcp-range=192.168.240.2,192.168.240.254 --dhcp-lease-max=253 \
             --dhcp-no-override --except-interface=lo --interface={bridge} \
             --dhcp-leasefile=/var/lib/misc/dnsmasq.{bridge}.leases --dhcp-authoritative",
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
        if let Err(error) = command::run(self.dnsmasq()) {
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
}
