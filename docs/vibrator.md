# Vibration

An Android app's vibrations play on the phone's own motor, through Marathon.

```
VibratorManagerService (system_server)
  └▶ IVibrator "default" V3                                 (AIDL, vendor, uid system)
       android.hardware.vibrator-service.deckard            image/deckard-vibrator
       └ "play 20:255" ──▶ /data/deckard/vibrator.sock ──▶ deckard-bridge (vibrator.rs)
                                                            └ Haptic1.Play ──▶ the shell's motor
```

## The HAL

A static Rust binary over rsbinder, like the host's Binder services, so it
needs no Android build. It offers:

- **on, off, strength** (`CAP_AMPLITUDE_CONTROL`). `setAmplitude` during a
  vibration plays what is left of it at the new strength. One `on` lasts at
  most a minute.
- **The common effects**: click, double click, tick, thud, pop, heavy click,
  texture tick.
- Nothing else. Without `CAP_ON_CALLBACK` Android times vibrations itself,
  and it builds compositions and the effects not listed from waveforms.

`system_server` waits for a declared vibrator without end
(`AServiceManager_waitForService`), so the HAL registers before anything else,
tries again until it is registered, and never waits for the host: without
deckard-bridge a vibration is lost. A HAL that cannot start would keep Android
from booting; to take it out, remove its `.rc` and its manifest.

`image/build/scripts/vibrator-hal/build.sh` builds it into the overlay.

## Marathon decides

- Nothing vibrates while Marathon's Vibration setting is off, which the silent
  profile does too. The device's `HAPTICS_STRENGTH` applies.
- Under the silent and vibrate profiles and Do Not Disturb, Android itself is
  in alarms-only Do Not Disturb (docs/bridge.md) and holds back vibrations
  for rings and notifications.
- A notification's vibration is the Hub's, so Android's is off
  (`notification_vibration_intensity`), or the phone would buzz twice.

## Tests

- `host/deckard-bridge/tests/vibrator.rs`: the socket, and the shell's D-Bus.
- `image/deckard-vibrator/tests/binder.rs`: the HAL on a real Binder device,
  called with Android's transaction codes, which come from
  `android.hardware.vibrator-V3-ndk.so` in the image. It wants a binderfs, and
  SELinux on a desktop keeps it from being the service manager, so run it in a
  virtual machine: a kernel with binderfs, and an initramfs with the static
  test, the HAL at the path cargo built it at, and an init that mounts
  binderfs and sets `DECKARD_BINDERFS`.
