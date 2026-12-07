// Test init for a QEMU dry run of Marathon's combined SELinux policy.
use std::ffi::CString;
use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::Command;

fn mount(src: &str, dst: &str, fs: &str) {
    let _ = fs::create_dir_all(dst);
    let c = |s: &str| CString::new(s).unwrap();
    let r = unsafe { libc::mount(c(src).as_ptr(), c(dst).as_ptr(), c(fs).as_ptr(), 0, std::ptr::null()) };
    println!("mount {fs} on {dst}: {}", if r == 0 { "ok".into() } else { std::io::Error::last_os_error().to_string() });
}

fn ops(tag: &str) {
    let mut ok = 0; let mut bad = Vec::new();
    let mut check = |name: &str, r: std::io::Result<()>| match r { Ok(()) => ok += 1, Err(e) => bad.push(format!("{name}: {e}")) };
    check("tmp write", fs::write("/tmp/x", b"hello").map(|_| ()));
    check("tmp read", fs::read("/tmp/x").map(|_| ()));
    check("tmp rename", fs::rename("/tmp/x", "/tmp/y"));
    check("mkdir", fs::create_dir_all("/tmp/d/e"));
    check("proc", fs::read_to_string("/proc/self/status").map(|_| ()));
    check("sysfs", fs::read_to_string("/sys/kernel/security/lsm").map(|_| ()));
    let _ = fs::remove_file("/tmp/s");
    let listener = UnixListener::bind("/tmp/s");
    check("unix bind", listener.as_ref().map(|_| ()).map_err(|e| std::io::Error::new(e.kind(), e.to_string())));
    check("unix connect", UnixStream::connect("/tmp/s").map(|_| ()));
    drop(listener);
    check("tcp bind", std::net::TcpListener::bind("127.0.0.1:0").map(|_| ()));
    check("udp bind", std::net::UdpSocket::bind("0.0.0.0:0").map(|_| ()));
    check("exec", Command::new("/init").arg("child").status().and_then(|s| if s.success() { Ok(()) } else { Err(std::io::Error::other("child failed")) }));
    check("devnull", fs::OpenOptions::new().write(true).open("/dev/null").and_then(|mut f| f.write_all(b"x")));
    check("chmod", fs::set_permissions("/tmp/y", std::os::unix::fs::PermissionsExt::from_mode(0o600)));
    let cap = unsafe { libc::setuid(0) };
    check("setuid", if cap == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) });
    println!("[{tag}] ops ok={ok} failed={}", bad.len());
    for b in bad { println!("[{tag}]   FAIL {b}"); }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("child") { return; }
    mount("proc", "/proc", "proc");
    mount("sysfs", "/sys", "sysfs");
    mount("devtmpfs", "/dev", "devtmpfs");
    mount("tmpfs", "/tmp", "tmpfs");
    mount("securityfs", "/sys/kernel/security", "securityfs");
    println!("lsm: {}", fs::read_to_string("/sys/kernel/security/lsm").unwrap_or_default());
    mount("selinuxfs", "/sys/fs/selinux", "selinuxfs");
    println!("context before: {:?}", fs::read_to_string("/proc/self/attr/current"));
    ops("no policy");
    let policy = fs::read("/sepolicy").expect("policy");
    let r = fs::write("/sys/fs/selinux/load", &policy);
    println!("load ({} bytes): {:?}", policy.len(), r);
    println!("classes: {}", fs::read_dir("/sys/fs/selinux/class").map(|d| d.count()).unwrap_or(0));
    println!("context after: {:?}", fs::read_to_string("/proc/self/attr/current"));
    println!("enforce: {:?}", fs::read_to_string("/sys/fs/selinux/enforce"));
    ops("permissive");
    println!("setenforce 1: {:?}", fs::write("/sys/fs/selinux/enforce", b"1"));
    println!("enforce: {:?}", fs::read_to_string("/sys/fs/selinux/enforce"));
    ops("enforcing");
    let _ = fs::write("/sys/fs/selinux/enforce", b"0");
    let mut kmsg = String::new();
    if let Ok(f) = fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open("/dev/kmsg") {
        use std::io::{BufRead, BufReader};
        for line in BufReader::new(f).lines().map_while(Result::ok) { kmsg.push_str(&line); kmsg.push('\n'); }
    }
    let avc: Vec<&str> = kmsg.lines().filter(|l| l.contains("avc:")).collect();
    println!("avc lines in kmsg: {}", avc.len());
    for l in avc.iter().take(5) { println!("  {l}"); }
    println!("DONE");
    unsafe { libc::sync(); libc::reboot(libc::LINUX_REBOOT_CMD_POWER_OFF); }
}
