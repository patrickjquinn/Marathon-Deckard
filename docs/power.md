# Power hints

Android's power hints reach the host, and the host decides what they're worth.
Android asks for a boost when you touch the screen and when an app starts, and
ADPF sessions (games, HWUI's render threads) report how long their work took.
The phone's scheduler is the host's: Android never writes a cpufreq or cgroup
file.

## Shape

```
PowerManagerService, ActivityManager, SurfaceFlinger, HintManagerService
  └▶ IPower "default" V6                                    (AIDL, vendor, uid system)
       android.hardware.power-service.deckard
       ├ boosts, modes ───▶ /data/deckard/power.sock ──▶ deckard-containerd (power.rs)
       │                     SOCK_SEQPACKET, one line each   └ container cpu.uclamp.min
       └ ADPF sessions: their threads' uclamp.min ◀── "ceiling N" from the host
```

## Host: `deckard-containerd`

`power.rs` binds `<Android data>/deckard/power.sock` (Android's
`/data/deckard/power.sock`, mode 0666) while Android runs, and only takes
Android's `system` UID (1000). It understands:

| Message | Meaning |
|---|---|
| `boost interaction MS`, `boost display_update_imminent MS`, `hint load_up`/`load_reset`/`load_resume` | the interaction level, for `MS` or the level's longest |
| `boost launch MS`, `mode launch 1` / `mode launch 0` | the launch level, until it ends or its longest |
| `mode low_power 0|1`, `mode sustained_performance 0|1` | no boosts while on |

A boost raises the container's `cpu.uclamp.min` above the front boost only
while Android is in front. Each boost is held at most its level's longest,
and a budget bounds the boosted time in any window, so an app that never
stops asking can't hold the CPUs up. The host doesn't write frequency floors.

It sends the HAL `ceiling N` on connecting and whenever it changes: the most
`uclamp.min` an ADPF session may give its threads. In front that's the
interaction level; in low-power or sustained-performance mode, the front boost
alone; behind, 0. The socket thread sleeps until Android writes, a boost
expires or the ceiling changes, so an idle phone sees no wakeups from it.

### Tuning

Defaults come from the CPU's capacities (`cpu_capacity` in sysfs). The front
boost is the shell's: 10 points above the little cores, or 30 on a CPU whose
cores are all alike. The interaction level is halfway from there to 100,
held at most 1.5 s. The launch level is 100, held at most 3 s. The budget is
10 s of boost in any 20 s.

A device package can override these in `/etc/deckard/power.conf`:

```
interaction = 69 1500   # percent, longest ms
launch = 100 3000
budget = 10000 20000    # boosted ms per window ms
```

Lines that don't parse are skipped and logged.

## Android: `android.hardware.power-service.deckard`

`hardware/deckard/power`, which replaces AOSP's example HAL (whited out in the
overlay). It runs as `system` with `CAP_SYS_NICE`.

- **Boosts and modes:** `INTERACTION` and `DISPLAY_UPDATE_IMMINENT` boosts,
  and the `LAUNCH`, `LOW_POWER` and `SUSTAINED_PERFORMANCE` modes, go to the
  host as one line each. The HAL reports every other boost and mode as
  unsupported.
- **ADPF sessions:** each session's controller raises its threads'
  `uclamp.min` quickly while their work runs over the target duration, and
  lets it down slowly while under. It's capped at the host's ceiling. The
  `CPU_LOAD_UP`, `DOWN`, `RESET` and `RESUME` hints move it at once; the load
  hints also go to the host. Pausing or closing a session puts its threads
  back to 0.
- **Without the host** (an older `deckard-containerd`) the ceiling is 0, so
  sessions change nothing. The HAL tries the socket again at most every 5 s,
  and only when it has something to send.
- **On a kernel without per-thread uclamp** (no `CONFIG_UCLAMP_TASK`), the
  HAL reports ADPF as unsupported, and Android doesn't create sessions.

Build it outside Soong with `image/build/scripts/power-hal/build.sh <tree>
<work>`, as for the sensors HAL; the binary ships in
`image/overlay/vendor/bin/hw`.
