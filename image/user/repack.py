#!/usr/bin/env python3
"""Turns an unpacked system or vendor image into Android's user build.

  repack.py <tree> <system|vendor> <files>   (root, security.selinux writable)

<files> is a directory with
  system/, vendor/   files to put in: contents only where the image has the
                     file, so its owner, mode and label stay; a new file
                     takes its directory neighbour's owner and mode
  remove             paths a user build lacks
  file_contexts      Android's and Marathon's labels (image/sepolicy)
  deckard_file_contexts   Marathon's alone
The vendor image, where files were added off Android's build, is relabelled
from file_contexts; the system image from Marathon's alone.
"""
import os, re, shutil, sys

tree, part, files = sys.argv[1].rstrip("/"), sys.argv[2], sys.argv[3]
mount = "" if part == "system" else "/vendor"


def rules(path):
    """As Android's libselinux: a path without regex characters wins, then
    the last rule that matches."""
    found = []
    for line in open(path):
        f = line.split("#")[0].split()
        if len(f) >= 2:
            exact = not re.search(r"[.^$?*+|\[({]", re.sub(r"\\.", "", f[0]))
            found.append((exact, f[1] if len(f) > 2 else "", re.compile(f[0]), f[-1]))
    return [r[1:] for r in sorted(found, key=lambda r: r[0])]


def context(rules, android, path):
    kind = "-d" if os.path.isdir(path) and not os.path.islink(path) else "-l" if os.path.islink(path) else "--"
    found = [c for k, r, c in rules if k in ("", kind) and r.fullmatch(android)]
    return found[-1] if found and found[-1] != "<<none>>" else None


def host(android):
    """The unpacked path of an Android path, None if it is the other image's."""
    if part == "vendor":
        return os.path.join(tree, android[7:]) if android.startswith("vendor/") else None
    return None if android.startswith("vendor/") else os.path.join(tree, android)


def label(path, context):
    os.setxattr(path, "security.selinux", context.encode() + b"\0", follow_symlinks=False)


contexts = rules(f"{files}/file_contexts")
for at, _, names in os.walk(f"{files}/{part}"):
    for name in names:
        src = os.path.join(at, name)
        android = os.path.relpath(src, files)
        dst = host(android)
        if os.path.exists(dst):
            with open(src, "rb") as r, open(dst, "r+b") as w:
                w.truncate()
                shutil.copyfileobj(r, w)
            print("replace", android)
        else:
            near = os.path.join(os.path.dirname(dst), sorted(os.listdir(os.path.dirname(dst)))[0])
            st = os.stat(near)
            shutil.copyfile(src, dst)
            os.chown(dst, st.st_uid, st.st_gid)
            os.chmod(dst, st.st_mode & 0o7777)
            label(dst, context(contexts, "/" + android, dst))
            print("add", android)

for line in open(f"{files}/remove"):
    path = line.split("#")[0].strip()
    target = path and host(path)
    if target and os.path.lexists(target):
        os.remove(target)
        print("remove", path)
        # Its other names: links to it.
        for name in os.listdir(os.path.dirname(target)):
            other = os.path.join(os.path.dirname(target), name)
            if os.path.islink(other) and os.readlink(other).split("/")[-1] == os.path.basename(path):
                os.remove(other)
                print("remove", other[len(tree):])

wanted = contexts if part == "vendor" else rules(f"{files}/deckard_file_contexts")
for at, dirs, names in os.walk(tree):
    for name in names + dirs:
        path = os.path.join(at, name)
        android = mount + path[len(tree):]
        new = context(wanted, android, path)
        old = os.getxattr(path, "security.selinux", follow_symlinks=False).rstrip(b"\0").decode()
        if new and new != old:
            label(path, new)
            print("label", android, old, "->", new)
        if name == "build.prop" and not os.path.islink(path):
            text = open(path).read()
            new = re.sub(r"(?m)^(ro\.(?:\w+\.)?build\.type)=userdebug$", r"\1=user", text)
            new = new.replace("-userdebug", "-user").replace("test-keys", "release-keys")
            if new != text:
                with open(path, "r+") as w:
                    w.truncate()
                    w.write(new)
                print("user", android)
            if re.search(r"userdebug|test-keys", new):
                sys.exit(f"still a debug build: {android}")
