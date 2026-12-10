# Android's NFC screen state

`image/overlay/system/apex/com.android.nfcservices.apex` is the image's NFC
APEX with one change, `ScreenStateHelper.smali.patch`: `checkScreenState` and
`checkScreenStateProvisionMode` return Marathon's state from the
`deckard.nfc.screen` property (`protocol/bridge.md`, "Android's NFC screen
state") whenever it is set. It is re-signed with Marathon's release keys (`nfc`
for the APK, `com.android.nfcservices` for the APEX and its payload).

`patch-nfcservices.sh` rebuilds it from an image's own APEX; run it again when
the image's NFC APEX changes, or the overlay keeps the old NFC stack.
