#!/bin/sh
# Autocorrect in an Android field while the next key is already down, on the
# phone, as root, with an empty Android text field focused and Marathon's
# keyboard up (a new note in Fossify Notes):
#   ssh root@PHONE 'sh -s' < tests/device/ime-replace.sh
# Types ten misspelt words whose space lands 40 ms into the last letter's
# press and lifts 3 ms later, so DeckardIme replaces each word before
# Android has reported the cursor after its last letter. Every word must be
# corrected in place; a replacement around a stale cursor ate letters before
# the word. The field's text is what Android reports to the Shell
# (TextInput1.SetSurroundingText).
# Key geometry defaults to the Jolla Phone (2026), in touchscreen pixels:
#   KEY_PITCH, ROWS (the three letter rows and the space row), ROW_LEFT
#   (each letter row's first key centre), SPACE_X.
set -u

SESSION_USER=${SESSION_USER:-user}
KEY_PITCH=${KEY_PITCH:-103.5}
ROWS=${ROWS:-1771 1892 2013 2134}
ROW_LEFT=${ROW_LEFT:-50.25 102 205.5}
SPACE_X=${SPACE_X:-464}
WANT="I said the how the what and because tomorrow really the how "

uid=$(id -u "$SESSION_USER")
work=$(mktemp -d /run/deckard-ime-replace.XXXXXX)
trap 'kill $monitor 2>/dev/null; rm -rf "$work"' EXIT INT TERM

python3 -I - "$KEY_PITCH" "$ROWS" "$ROW_LEFT" "$SPACE_X" > "$work/script" <<'EOF'
import sys
pitch = float(sys.argv[1])
rows = [float(v) for v in sys.argv[2].split()]
lefts = [float(v) for v in sys.argv[3].split()]
space = (float(sys.argv[4]), rows[3])
pos = {}
for r, letters in enumerate(("qwertyuiop", "asdfghjkl", "zxcvbnm")):
    for i, c in enumerate(letters):
        pos[c] = (lefts[r] + i * pitch, rows[r])
out = []
for word in "i said teh jow yhe waht adn becuase tomorow realy thw hpw".split():
    for c in word[:-1]:
        out += ["down %d %d 0" % pos[c], "sleep 50", "up 0", "sleep 70"]
    out += ["down %d %d 0" % pos[word[-1]], "sleep 40", "down %d %d 1" % space,
            "sleep 3", "up 1", "sleep 30", "up 0", "sleep 150"]
print("\n".join(out))
EOF

runuser -u "$SESSION_USER" -- env XDG_RUNTIME_DIR="/run/user/$uid" \
	DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$uid/bus" \
	dbus-monitor --session "interface='org.marathonos.Shell.TextInput1',member='SetSurroundingText'" \
	> "$work/bus" 2>&1 &
monitor=$!
sleep 1
marathon-touchctl < "$work/script" > /dev/null
sleep 2
got=$(sed -n 's/^ *string "\(.*\)"$/\1/p' "$work/bus" | grep -v '^deckard\.' | tail -n 1)
if [ "$got" = "$WANT" ]; then
	echo "PASS: $got"
else
	echo "FAIL: want '$WANT', the field has '$got'"
	exit 1
fi
