# Widevine: protected media for Android apps

Streaming apps (Apple Music, Netflix, Spotify's downloads, …) open a
Widevine `MediaDrm` session before they play. Deckard's LineageOS build has
only ClearKey, so those apps fail. Deckard adds Google's Widevine as an APEX
in `/vendor/apex`, the way Waydroid add-ons and LineageOS device trees ship
it.

## What is installed

| Where | What |
|---|---|
| `/vendor/apex/com.google.android.widevine.apex` | Google's `com.google.android.widevine` APEX, version 190250226, unchanged: the Widevine L3 (software) DRM HAL `android.hardware.drm-service.widevine`, its `liboemcrypto.so`, its init service and its VINTF fragment (`android.hardware.drm.IDrmFactory/widevine`) |

Nothing else changes: apexd activates the APEX at boot, and init starts
`vendor.drm-widevine-hal` from the APEX's own `.rc`. It is L3, so services
that require hardware-backed L1 (HD on some video services) still refuse HD.

## Where it comes from

Google's generic Android 16 arm64 emulator image. The APEX is not in git; the
`deckard` aport runs `image/widevine/fetch.py`, which reads only the
zip member `arm64-v8a/vendor.img` (38.6 MB compressed) by HTTP range
requests, keeps its vendor partition, copies the APEX out with `debugfs`, and
caches it, then `image/widevine/install.sh` puts it in the overlay. Both check
`image/widevine/SHA256SUMS`.

| | |
|---|---|
| Archive | `https://dl.google.com/android/repository/sys-img/google_apis/arm64-v8a-36_r07.zip` (1,872,691,175 B, SHA-1 `5a99183b6d924da606260e45fd41a3eb8eca6eb7` in Google's `sys-img2-3.xml`) |
| Member | `arm64-v8a/vendor.img`, SHA-256 `a81d9f3bcc9240337d7ec20c8ab9007fd737a38e8a0e739e22126fabc719a1b7` |
| In its vendor partition | `/apex/com.google.android.widevine-13130248.apex` |
| APEX | SHA-256 `4a680a496773eb72bcf4beba906b8ba8ac660bd8a5f116a2ad4f169d7dd820a8`, 5,619,712 B |

## Licence

Widevine is Google's proprietary software ("All rights reserved"); the
APEX's `assets/NOTICE.html.gz` covers only the open-source parts inside it.
The emulator image it comes from is under the
[Android SDK License Agreement](https://developer.android.com/studio/terms),
which allows use "solely to develop applications for compatible
implementations of Android" (§3.1) and forbids redistributing any part of
the SDK (§3.4). Shipping it in Deckard is the project's decision, made
knowing this; a Widevine licence from Google is the only clean route.

## Verified (2026-12-02)

- `fetch.py` from an empty cache: downloads only the member, every digest
  matches; run again: served from the cache with no network.
- A changed `vendor.img` digest or a wrong APEX is refused.
- On a Zinwa Q25 (LineageOS 23.2 image 20261101): apexd activates
  `com.google.android.widevine@190250226`, `vendor.drm-widevine-hal` runs,
  `service list` has `android.hardware.drm.IDrmFactory/widevine`, and Apple
  Music signs in and opens a FairPlay license session.
