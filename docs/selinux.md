# SELinux

Android under Deckard runs without SELinux today. The phones' kernels don't
run it, and the image's libselinux and init are Waydroid's, which ignore it.
This is the path to an enforcing Android. The plan and the reasons are in
Marathon-Shell's `docs/roadmap/ANDROID_ATTESTATION.md`.

SELinux has one policy for the whole kernel, so Android's policy and the
host share it. `image/sepolicy/sepolicy` is that combined policy:

- Android's policy, compiled the way Android's init compiles it: platform,
  system_ext, mapping and vendor CIL.
- `marathon_host.cil`. Everything on the host runs in the `kernel` domain,
  because it started before the policy was loaded, and the host's files carry
  no labels. This module allows the `kernel` domain every permission on every
  class, so the host stays unconfined.
- `handle_unknown` is allow, so kernel classes that Android's policy doesn't
  define are not denied.

## Loading it

deckard-containerd loads the policy just before Android starts, and only when
`deckard.cfg` has `selinux = permissive`. It then sets SELinux permissive.

- Nothing loads a policy at boot, so a bad policy can't stop a phone from
  booting.
- A failure is logged, and Android starts as before.
- Once a policy is loaded it stays until reboot. Rebooting is how you undo it.

The kernel must list `selinux` in `CONFIG_LSM`. If it doesn't, the loader does
nothing (`NotInKernel`).

## Rebuilding the policy

```sh
image/sepolicy/gen-host.sh <system/etc/selinux/plat_sepolicy.cil> > image/sepolicy/marathon_host.cil
image/sepolicy/build.sh <image root> image/sepolicy/sepolicy
```

The committed policy matches image BP4A.251205.006 (28 October 2026). It was
compiled with the image's own `/system/bin/secilc` inside the container.
`checkpolicy -M -b` reads it back: 2361 types, 107 classes, handle_unknown
allow.

## Next

1. Boot a kernel with `selinux` in `CONFIG_LSM` on the Q25 phone 2, set
   `selinux = permissive`, and collect Android's `avc: denied` lines.
2. Build an image without Waydroid's libselinux "ignore selinux" patch, with
   init taking its context from the loaded policy. Add Deckard policy for the
   composer, bridge sockets, camera and sensor services, and overlays.
3. Enforce once Android boots with no denials and every HAL works.

## Dry run

`tools/sepolicy-dryrun/run.sh <kernel Image>` boots a throwaway arm64 VM with
a static init. The init loads the policy, then runs host-like operations in
the kernel domain three times: with no policy, permissive, and enforcing.
Those operations are files, proc and sysfs, Unix and inet sockets, exec,
setuid and /dev/null. It finishes by counting `avc:` lines in the kernel log.

Run on 7 December 2026 against Fedora Asahi 7.1.13 under KVM (LSM list
`lockdown,capability,yama,selinux,bpf,landlock,ipe,ima,evm`):

- the 800,868-byte policy loaded, with 107 classes;
- the context changed from `kernel` to `u:r:kernel:s0`;
- all 14 operations passed in each mode, enforcing included;
- 0 AVC lines.
