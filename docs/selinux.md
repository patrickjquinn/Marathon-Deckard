# SELinux

Android under Deckard runs with SELinux enforcing: Android's own policy, in
its user variant, plus what Deckard adds to Android. The reasons are in
Marathon-Shell's `docs/roadmap/ANDROID_ATTESTATION.md`.

SELinux has one policy for the whole kernel, so Android's policy and the
host share it. `image/sepolicy/sepolicy` is that combined policy:

- Android's policy, compiled the way Android's init compiles it: platform,
  system_ext, mapping and vendor CIL.
- `marathon_host.cil`. Everything on the host runs in the `kernel` domain,
  because it started before the policy was loaded, and the host's files carry
  no labels. This module allows the `kernel` domain every permission on every
  class, so the host stays unconfined.
- `deckard.cil`. What Deckard adds to Android: its services, the composer's
  hardware service, the task service, the scripts in `image/overlay`, Mesa's
  way to the GPU, and the sockets and files the host hands over.
- `handle_unknown` is allow, so kernel classes that Android's policy doesn't
  define are not denied.

## Loading it

deckard-containerd loads the policy just before Android starts, as
`selinux` in `deckard.cfg` says: `enforcing` (also when it says nothing),
`permissive` (denials are only logged) or `off`. It then labels what the host puts into Android and Android
doesn't label itself, from `file_contexts`: the overlay, Android's own changes
over the images, the home of Android's user, and the host's `/dev/null`.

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

`build.sh` also writes `file_contexts` and the overlay's `vendor_*_contexts`.
The committed files match the user build of BP4A.251205.006
(`image/user/repack.py`), whose policy has no permissive domain.

## Finding denials

The kernel keeps 64 audit messages and drops the rest, so a busy start looks
clean when it isn't. Raise the backlog and record `dmesg -w` from before the
start; `audit_lost` in the log must stay away. `secilc -D` leaves out Android's
`dontaudit` rules, which hide denials that matter to Deckard too.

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
