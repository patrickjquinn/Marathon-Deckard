# The user build

The image is compiled as userdebug. `repack.py` makes it the user build that
phones get, without compiling it again:

- the programs only debug builds have (`remove`) are taken out;
- Android's policy is its user variant, and every file of Marathon's has its
  label;
- `init` is the one without the debug switches (no `/data/local.prop`), and
  the programs with Waydroid's "ignore SELinux" patches are replaced by ones
  that use the loaded policy;
- the build properties say `user` and `release-keys`.

microG keeps working: whether its signature may be shown is compiled into
Android's system server, which stays as it was.

Marathon-Shell's `deckard-images.yml` runs it on the released images.
