//! Android's power hints as the host allows them. Android's power HAL sends
//! boosts, modes and ADPF load hints over a socket; the host decides how far
//! and for how long the container's `cpu.uclamp.min` rises above the front
//! boost, which caps every boost inside Android. Boosts only count in front,
//! each has a longest duration, and a budget bounds the boosted share of any
//! window, so an app that asks without end cannot hold the CPUs up. The host
//! tells the HAL its `ceiling N`, the most `uclamp.min` the HAL may give the
//! threads of an ADPF session, whenever it changes.

use std::collections::VecDeque;
use std::fs::{self, Permissions};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::net::{
    AddressFamily, RecvFlags, SendFlags, SocketAddrUnix, SocketFlags, SocketType, accept_with,
    bind, listen, recv, send, socket_with, sockopt,
};

/// Device tuning, installed by a device package; built-in defaults without.
pub const CONFIG: &str = "/etc/deckard/power.conf";
/// Android's `AID_SYSTEM`, the power HAL's UID. The container shares the
/// host's UIDs.
const SYSTEM: u32 = 1000;

/// A boost level: `cpu.uclamp.min` in percent, held at most `longest`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Level {
    pub percent: u32,
    pub longest: Duration,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Config {
    /// A touch or other interaction (`Boost::INTERACTION`, ADPF load-up).
    pub interaction: Level,
    /// An app starting (`Boost::LAUNCH`, `Mode::LAUNCH`).
    pub launch: Level,
    /// Boosted time allowed in any `window`.
    pub budget: Duration,
    pub window: Duration,
}

impl Config {
    /// Defaults above the front boost `front`: an interaction halfway to
    /// full, a launch at full.
    #[must_use]
    pub fn defaults(front: u32) -> Self {
        Self {
            interaction: Level {
                percent: front.midpoint(100),
                longest: Duration::from_millis(1500),
            },
            launch: Level {
                percent: 100,
                longest: Duration::from_millis(3000),
            },
            budget: Duration::from_secs(10),
            window: Duration::from_secs(20),
        }
    }

    /// `defaults(front)` with the lines of a `power.conf`: `interaction =
    /// PERCENT MS`, `launch = PERCENT MS`, `budget = MS PER_MS`. `#` starts a
    /// comment; unknown keys and bad values are skipped and reported.
    #[must_use]
    pub fn parse(text: &str, front: u32) -> (Self, Vec<String>) {
        let mut config = Self::defaults(front);
        let mut problems = Vec::new();
        for (number, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                problems.push(format!("line {}: no '='", number + 1));
                continue;
            };
            let numbers: Option<Vec<u64>> =
                value.split_whitespace().map(|v| v.parse().ok()).collect();
            let ok = match (key.trim(), numbers.as_deref()) {
                ("interaction", Some(&[percent, ms])) => {
                    level(&mut config.interaction, percent, ms)
                }
                ("launch", Some(&[percent, ms])) => level(&mut config.launch, percent, ms),
                ("budget", Some(&[ms, per])) if ms <= per && per > 0 => {
                    config.budget = Duration::from_millis(ms);
                    config.window = Duration::from_millis(per);
                    true
                }
                _ => false,
            };
            if !ok {
                problems.push(format!("line {}: ignored: {line}", number + 1));
            }
        }
        (config, problems)
    }
}

fn level(level: &mut Level, percent: u64, ms: u64) -> bool {
    let Ok(percent) = u32::try_from(percent) else {
        return false;
    };
    if percent > 100 || ms > 10_000 {
        return false;
    }
    *level = Level {
        percent,
        longest: Duration::from_millis(ms),
    };
    true
}

/// What Android's power HAL asks for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Request {
    Interaction(Duration),
    Launch(Duration),
    LaunchOver,
    LowPower(bool),
    SustainedPerformance(bool),
}

impl Request {
    /// One message: `boost interaction MS`, `boost launch MS`,
    /// `boost display_update_imminent MS`, `hint load_up`, `mode launch 0|1`,
    /// `mode low_power 0|1`, `mode sustained_performance 0|1`. A duration of
    /// 0 means the level's longest.
    #[must_use]
    pub fn parse(message: &str) -> Option<Self> {
        let words: Vec<&str> = message.split_whitespace().collect();
        let ms = |word: &str| word.parse::<u64>().ok().map(Duration::from_millis);
        let on = |word: &str| match word {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        };
        match words.as_slice() {
            ["boost", "interaction" | "display_update_imminent", d] => ms(d).map(Self::Interaction),
            ["boost", "launch", d] => ms(d).map(Self::Launch),
            ["hint", "load_up" | "load_reset" | "load_resume"] => {
                Some(Self::Interaction(Duration::ZERO))
            }
            ["mode", "launch", o] => on(o).map(|on| {
                if on {
                    Self::Launch(Duration::ZERO)
                } else {
                    Self::LaunchOver
                }
            }),
            ["mode", "low_power", o] => on(o).map(Self::LowPower),
            ["mode", "sustained_performance", o] => on(o).map(Self::SustainedPerformance),
            _ => None,
        }
    }
}

/// The host's decisions. `front` is the container's boost while Android is
/// in front, `None` behind; only `target` is ever written.
#[derive(Debug)]
pub struct Policy {
    config: Config,
    front: Option<u32>,
    low_power: bool,
    sustained: bool,
    boosts: Vec<(Instant, u32)>,
    spent: VecDeque<(Instant, Instant)>,
}

impl Policy {
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self {
            config,
            front: None,
            low_power: false,
            sustained: false,
            boosts: Vec::new(),
            spent: VecDeque::new(),
        }
    }

    /// Android came to the front with boost `front`, or went behind (`None`),
    /// which ends every boost.
    pub fn set_front(&mut self, front: Option<u32>, now: Instant) {
        self.front = front;
        if front.is_none() {
            self.end_boosts(now);
        }
    }

    pub fn request(&mut self, request: Request, now: Instant) {
        self.expire(now);
        let (level, asked) = match request {
            Request::LowPower(on) => {
                self.low_power = on;
                if on {
                    self.end_boosts(now);
                }
                return;
            }
            Request::SustainedPerformance(on) => {
                // Sustained work wants steady clocks, not bursts that heat
                // the phone into throttling.
                self.sustained = on;
                if on {
                    self.end_boosts(now);
                }
                return;
            }
            Request::Interaction(d) => (self.config.interaction, d),
            Request::LaunchOver => {
                let launch = self.config.launch.percent;
                self.boosts.retain(|&(_, percent)| percent != launch);
                return;
            }
            Request::Launch(d) => (self.config.launch, d),
        };
        let Some(front) = self.front else { return };
        if self.low_power || self.sustained || level.percent <= front {
            return;
        }
        let held = if asked.is_zero() {
            level.longest
        } else {
            asked.min(level.longest)
        };
        let left = self.config.budget.saturating_sub(self.spent_in_window(now));
        let held = held.min(left);
        if held.is_zero() {
            return;
        }
        let until = now + held;
        self.boosts.push((until, level.percent));
        self.account(now, until);
    }

    /// `cpu.uclamp.min` for the container now, in percent.
    #[must_use]
    pub fn target(&self, now: Instant) -> u32 {
        let Some(front) = self.front else { return 0 };
        self.boosts
            .iter()
            .filter(|&&(until, _)| until > now)
            .map(|&(_, percent)| percent)
            .fold(front, u32::max)
    }

    /// When `target` next changes on its own.
    #[must_use]
    pub fn next_change(&self, now: Instant) -> Option<Instant> {
        self.boosts
            .iter()
            .map(|&(until, _)| until)
            .filter(|&u| u > now)
            .min()
    }

    /// The most `cpu.uclamp.min` Android may give threads of its own (ADPF
    /// sessions): the interaction level in front, the front boost alone in
    /// low-power or sustained-performance mode, nothing behind.
    #[must_use]
    pub fn ceiling(&self) -> u32 {
        match self.front {
            None => 0,
            Some(front) if self.low_power || self.sustained => front,
            Some(front) => self.config.interaction.percent.max(front),
        }
    }

    fn expire(&mut self, now: Instant) {
        self.boosts.retain(|&(until, _)| until > now);
        while self
            .spent
            .front()
            .is_some_and(|&(_, end)| end + self.config.window <= now)
        {
            self.spent.pop_front();
        }
    }

    fn end_boosts(&mut self, now: Instant) {
        self.boosts.clear();
        for span in &mut self.spent {
            span.1 = span.1.min(now);
        }
    }

    /// Boosted time in the window ending now, overlapping spans counted once.
    fn spent_in_window(&self, now: Instant) -> Duration {
        let start = now.checked_sub(self.config.window).unwrap_or(now);
        let mut total = Duration::ZERO;
        let mut reached = start;
        for &(from, to) in &self.spent {
            let from = from.max(reached);
            let to = to.min(now);
            if to > from {
                total += to - from;
                reached = to;
            }
        }
        total
    }

    /// Records `[from, until)` as boosted, merged with the last span.
    fn account(&mut self, from: Instant, until: Instant) {
        match self.spent.back_mut() {
            Some(last) if last.1 >= from => last.1 = last.1.max(until),
            _ => self.spent.push_back((from, until)),
        }
    }
}

/// The policy and the cgroup it writes, shared by the D-Bus service (front
/// and behind) and the socket thread (Android's requests and expiries).
#[derive(Debug)]
pub struct Power {
    state: Mutex<State>,
}

#[derive(Debug)]
struct State {
    policy: Policy,
    group: Option<PathBuf>,
    written: Option<u32>,
    serving: Option<Arc<Serving>>,
}

/// One socket thread: told to stop, or woken to look at the policy again.
#[derive(Debug)]
struct Serving {
    stop: AtomicBool,
    wake: OwnedFd,
}

impl Serving {
    fn wake(&self) {
        let _ = rustix::io::write(&self.wake, &1u64.to_ne_bytes());
    }
}

impl Power {
    #[must_use]
    pub fn new(config: Config) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                policy: Policy::new(config),
                group: None,
                written: None,
                serving: None,
            }),
        })
    }

    /// The configuration for a CPU whose front boost is `front`: `CONFIG`
    /// over the defaults.
    #[must_use]
    pub fn load(front: u32) -> Arc<Self> {
        let text = fs::read_to_string(CONFIG).unwrap_or_default();
        let (config, problems) = Config::parse(&text, front);
        for problem in problems {
            eprintln!("deckard-containerd: {CONFIG}: {problem}");
        }
        Self::new(config)
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Android is in front of `group` with boost `front`, or behind (`None`).
    pub fn set_front(&self, group: &Path, front: Option<u32>) {
        let mut state = self.state();
        let now = Instant::now();
        state.policy.set_front(front, now);
        state.group = Some(group.to_owned());
        state.written = None;
        state.write(now);
        if let Some(serving) = &state.serving {
            serving.wake();
        }
    }

    fn request(&self, request: Request) {
        let mut state = self.state();
        let now = Instant::now();
        state.policy.request(request, now);
        state.write(now);
    }

    /// Writes expiries due; returns when the next one is, and the ceiling.
    fn tick(&self) -> (Option<Instant>, u32) {
        let mut state = self.state();
        let now = Instant::now();
        state.write(now);
        (state.policy.next_change(now), state.policy.ceiling())
    }

    /// Serves Android's power HAL on `path`, in a thread, until `stop` or
    /// the next `serve`.
    pub fn serve(self: &Arc<Self>, path: PathBuf) -> io::Result<()> {
        let wake = rustix::event::eventfd(
            0,
            rustix::event::EventfdFlags::CLOEXEC | rustix::event::EventfdFlags::NONBLOCK,
        )?;
        let serving = Arc::new(Serving {
            stop: AtomicBool::new(false),
            wake,
        });
        if let Some(old) = self.state().serving.replace(Arc::clone(&serving)) {
            old.stop.store(true, Ordering::Relaxed);
            old.wake();
        }
        let power = Arc::clone(self);
        thread::spawn(move || {
            if let Err(error) = power.listen(&path, &serving) {
                eprintln!(
                    "deckard-containerd: power hints on {}: {error}",
                    path.display()
                );
            }
        });
        Ok(())
    }

    /// Stops serving; Android is stopping.
    pub fn stop(&self) {
        if let Some(serving) = self.state().serving.take() {
            serving.stop.store(true, Ordering::Relaxed);
            serving.wake();
        }
    }

    fn listen(&self, path: &Path, serving: &Serving) -> io::Result<()> {
        if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket()) {
            fs::remove_file(path)?;
        }
        let listener = socket_with(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )?;
        bind(&listener, &SocketAddrUnix::new(path)?)?;
        fs::set_permissions(path, Permissions::from_mode(0o666))?;
        listen(&listener, 2)?;
        let ours = fs::symlink_metadata(path).map(|m| (m.dev(), m.ino()))?;
        let result = self.accept_and_read(&listener, serving);
        // A later session may have bound the path again by now.
        if fs::symlink_metadata(path).is_ok_and(|m| (m.dev(), m.ino()) == ours) {
            let _ = fs::remove_file(path);
        }
        result
    }

    /// Sleeps until Android writes, a boost expires or the policy changes;
    /// no timer runs while nothing is boosted.
    fn accept_and_read(&self, listener: &OwnedFd, serving: &Serving) -> io::Result<()> {
        let mut client: Option<OwnedFd> = None;
        let mut told: Option<u32> = None;
        let mut buffer = [0u8; 128];
        while !serving.stop.load(Ordering::Relaxed) {
            let (next, ceiling) = self.tick();
            if let Some(socket) = &client
                && told != Some(ceiling)
            {
                let message = format!("ceiling {ceiling}");
                if send(
                    socket,
                    message.as_bytes(),
                    SendFlags::DONTWAIT | SendFlags::NOSIGNAL,
                )
                .is_ok()
                {
                    told = Some(ceiling);
                }
            }
            let timeout = next
                .map(|at| Timespec::try_from(at.saturating_duration_since(Instant::now())))
                .transpose()
                .map_err(io::Error::other)?;
            let mut fds = vec![
                PollFd::new(&serving.wake, PollFlags::IN),
                PollFd::new(listener, PollFlags::IN),
            ];
            if let Some(client) = &client {
                fds.push(PollFd::new(client, PollFlags::IN));
            }
            match poll(&mut fds, timeout.as_ref()) {
                Ok(0) | Err(rustix::io::Errno::INTR) => continue,
                Ok(_) => {}
                Err(error) => return Err(error.into()),
            }
            let (waking, accepting, reading) = (
                fds[0].revents(),
                fds[1].revents(),
                fds.get(2).map_or(PollFlags::empty(), PollFd::revents),
            );
            if waking.contains(PollFlags::IN) {
                let mut count = [0u8; 8];
                let _ = rustix::io::read(&serving.wake, &mut count);
            }
            if accepting.contains(PollFlags::IN) {
                let socket = accept_with(listener, SocketFlags::CLOEXEC)?;
                let uid = sockopt::socket_peercred(&socket)?.uid.as_raw();
                if uid == SYSTEM {
                    client = Some(socket);
                    told = None;
                } else {
                    eprintln!("deckard-containerd: power hints: refused UID {uid}");
                }
                continue;
            }
            if reading.intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR) {
                let read = client
                    .as_ref()
                    .map(|c| recv(c, &mut buffer, RecvFlags::DONTWAIT));
                match read {
                    Some(Ok((n, _))) if n > 0 => {
                        let message = String::from_utf8_lossy(&buffer[..n]);
                        if let Some(request) = Request::parse(&message) {
                            self.request(request);
                        }
                    }
                    _ => client = None,
                }
            }
        }
        Ok(())
    }
}

impl State {
    fn write(&mut self, now: Instant) {
        let target = self.policy.target(now);
        let Some(group) = &self.group else { return };
        if self.written == Some(target) {
            return;
        }
        let file = group.join("cpu.uclamp.min");
        if file.exists()
            && let Err(error) = fs::write(&file, target.to_string())
        {
            eprintln!("deckard-containerd: {}: {error}", file.display());
            return;
        }
        self.written = Some(target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRONT: u32 = 38;

    fn policy() -> (Policy, Instant) {
        let now = Instant::now();
        let mut policy = Policy::new(Config::defaults(FRONT));
        policy.set_front(Some(FRONT), now);
        (policy, now)
    }

    #[test]
    fn defaults_sit_between_the_front_boost_and_full() {
        let config = Config::defaults(FRONT);
        assert_eq!(config.interaction.percent, 69);
        assert_eq!(config.launch.percent, 100);
        assert!(config.budget < config.window);
    }

    #[test]
    fn config_lines_override_and_bad_ones_are_reported() {
        let (config, problems) = Config::parse(
            "# Jolla\ninteraction = 60 1000\nlaunch = 90 2000 # app start\n\
             budget = 5000 20000\nlaunch = 200 1000\nturbo = 1\nbudget = 9 2\n",
            FRONT,
        );
        assert_eq!(
            config.interaction,
            Level {
                percent: 60,
                longest: Duration::from_secs(1)
            }
        );
        assert_eq!(
            config.launch,
            Level {
                percent: 90,
                longest: Duration::from_secs(2)
            }
        );
        assert_eq!(
            (config.budget, config.window),
            (Duration::from_secs(5), Duration::from_secs(20))
        );
        assert_eq!(problems.len(), 3);
    }

    #[test]
    fn messages_parse_and_nonsense_is_dropped() {
        assert_eq!(
            Request::parse("boost interaction 80"),
            Some(Request::Interaction(Duration::from_millis(80)))
        );
        assert_eq!(
            Request::parse("hint load_up"),
            Some(Request::Interaction(Duration::ZERO))
        );
        assert_eq!(
            Request::parse("mode low_power 1"),
            Some(Request::LowPower(true))
        );
        assert_eq!(
            Request::parse("mode launch 1"),
            Some(Request::Launch(Duration::ZERO))
        );
        for bad in [
            "",
            "boost",
            "boost interaction -1",
            "mode low_power yes",
            "boost cpu 100",
        ] {
            assert_eq!(Request::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_boost_rises_for_its_time_and_falls_back_to_the_front_boost() {
        let (mut policy, now) = policy();
        assert_eq!(policy.target(now), FRONT);
        policy.request(Request::Interaction(Duration::from_millis(100)), now);
        assert_eq!(policy.target(now), 69);
        assert_eq!(
            policy.next_change(now),
            Some(now + Duration::from_millis(100))
        );
        assert_eq!(policy.target(now + Duration::from_millis(100)), FRONT);
    }

    #[test]
    fn a_boost_is_held_no_longer_than_its_level_allows() {
        let (mut policy, now) = policy();
        policy.request(Request::Launch(Duration::from_secs(60)), now);
        assert_eq!(policy.target(now + Duration::from_millis(2999)), 100);
        assert_eq!(policy.target(now + Duration::from_secs(3)), FRONT);
    }

    #[test]
    fn behind_nothing_boosts_and_going_behind_ends_boosts() {
        let (mut policy, now) = policy();
        policy.request(Request::Launch(Duration::ZERO), now);
        policy.set_front(None, now);
        assert_eq!(policy.target(now), 0);
        policy.request(Request::Interaction(Duration::ZERO), now);
        policy.set_front(Some(FRONT), now);
        assert_eq!(policy.target(now), FRONT);
    }

    #[test]
    fn low_power_and_sustained_performance_refuse_boosts() {
        let (mut policy, now) = policy();
        policy.request(Request::Interaction(Duration::ZERO), now);
        policy.request(Request::LowPower(true), now);
        assert_eq!(policy.target(now), FRONT);
        policy.request(Request::Launch(Duration::ZERO), now);
        assert_eq!(policy.target(now), FRONT);
        policy.request(Request::LowPower(false), now);
        policy.request(Request::SustainedPerformance(true), now);
        policy.request(Request::Launch(Duration::ZERO), now);
        assert_eq!(policy.target(now), FRONT);
    }

    #[test]
    fn mode_launch_off_ends_the_launch_boost_early() {
        let (mut policy, now) = policy();
        policy.request(Request::Launch(Duration::ZERO), now);
        let later = now + Duration::from_millis(500);
        assert_eq!(Request::parse("mode launch 0"), Some(Request::LaunchOver));
        policy.request(Request::LaunchOver, later);
        assert_eq!(policy.target(later), FRONT);
    }

    #[test]
    fn the_cgroup_follows_requests_and_expiries() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("cpu.uclamp.min"), "0.00")?;
        let power = Power::new(Config::defaults(FRONT));
        let read = || fs::read_to_string(dir.path().join("cpu.uclamp.min"));
        power.set_front(dir.path(), Some(FRONT));
        assert_eq!(read()?, "38");
        power.request(Request::Interaction(Duration::from_millis(20)));
        assert_eq!(read()?, "69");
        let next = power
            .tick()
            .0
            .ok_or_else(|| io::Error::other("no expiry due"))?;
        thread::sleep(next.saturating_duration_since(Instant::now()));
        power.tick();
        assert_eq!(read()?, "38");
        power.set_front(dir.path(), None);
        assert_eq!(read()?, "0");
        Ok(())
    }

    #[test]
    fn the_socket_takes_android_system_only_and_serves_requests() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let group = dir.path().join("group");
        fs::create_dir(&group)?;
        fs::write(group.join("cpu.uclamp.min"), "0")?;
        let power = Power::new(Config::defaults(FRONT));
        power.set_front(&group, Some(FRONT));
        let path = dir.path().join("power.sock");
        power.serve(path.clone())?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !path.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let client = socket_with(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )?;
        rustix::net::connect(&client, &SocketAddrUnix::new(&path)?)?;
        rustix::net::send(
            &client,
            b"boost launch 2000",
            rustix::net::SendFlags::empty(),
        )?;
        let mine = rustix::process::getuid().as_raw() == SYSTEM;
        let expected = if mine { "100" } else { "38" };
        let deadline = Instant::now() + Duration::from_secs(5);
        while fs::read_to_string(group.join("cpu.uclamp.min"))? != expected
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(fs::read_to_string(group.join("cpu.uclamp.min"))?, expected);
        if mine {
            // The HAL hears the ceiling on connecting and when it changes.
            let heard = |want: &str| -> io::Result<()> {
                let mut buffer = [0u8; 64];
                let (n, _) = recv(&client, &mut buffer, RecvFlags::empty())?;
                assert_eq!(String::from_utf8_lossy(&buffer[..n]), want);
                Ok(())
            };
            heard("ceiling 69")?;
            power.set_front(&group, None);
            heard("ceiling 0")?;
        }
        power.stop();
        Ok(())
    }

    #[test]
    fn the_ceiling_is_the_interaction_level_in_front_and_nothing_behind() {
        let (mut policy, now) = policy();
        assert_eq!(policy.ceiling(), 69);
        policy.request(Request::LowPower(true), now);
        assert_eq!(policy.ceiling(), FRONT);
        policy.request(Request::LowPower(false), now);
        policy.request(Request::SustainedPerformance(true), now);
        assert_eq!(policy.ceiling(), FRONT);
        policy.set_front(None, now);
        assert_eq!(policy.ceiling(), 0);
    }

    #[test]
    fn endless_asking_is_held_to_the_budget() {
        let (mut policy, start) = policy();
        let mut now = start;
        let mut boosted = Duration::ZERO;
        let step = Duration::from_millis(100);
        // An app asking for a launch boost every 100 ms for a minute.
        for _ in 0..600 {
            policy.request(Request::Launch(Duration::ZERO), now);
            if policy.target(now) > FRONT {
                boosted += step;
            }
            now += step;
        }
        // At most the budget in each 20 s window: 3 windows, 10 s each.
        assert!(boosted <= Duration::from_secs(31), "{boosted:?}");
        assert!(boosted >= Duration::from_secs(20), "{boosted:?}");
    }
}
