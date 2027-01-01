#!/usr/bin/env bash
# Start in the reader with the toolbar visible, using the default 1280x800 window and camera.
set -euo pipefail
serial="${ANDROID_SERIAL:-emulator-5554}"
pkg=io.github.chinrw.shuku.pico
[[ "$(adb -s "$serial" emu avd name | head -1 | tr -d '\r')" == "${PICO_AVD:-Shuku_OS63}" ]]
[[ "$(adb -s "$serial" shell getprop ro.product.device | tr -d '\r')" == pico_spaceos_emulator_arm64 ]]
out="${1:-$(mktemp -d)}"
mkdir -p "$out"
export ANDROID_SERIAL="$serial"
echo "Evidence: $out"
query() { pico-cli interact query --package "$pkg" -d "$serial" --compact --format json; }
read_page() {
    python3 -c 'import json,sys,re
names = [n.get("name", "") for n in json.load(sys.stdin)["data"]["controls"]]
assert sys.argv[1] in names, names
page = next(n for n in names if re.match(r"第 [0-9]+ 页", n))
zoom = next(n for n in names if n == "放大" or n.startswith("还原 "))
print(page, zoom)' "$1"
}
page="$(query | read_page 沉浸)"
pico-cli interact act --package "$pkg" -d "$serial" --text 沉浸 --action click --compact --refresh never >/dev/null
sleep 1
test "$(query | read_page 退出沉浸)" = "$page"
pico-cli capture screenshot -d "$serial" --aspect 16:9 -o "$out/before-close.png"
# Reveal the system handle, then select its close button, not the in-app exit action.
for x in 0.500 0.456; do
    pico-cli emulator input tap --source eye_hand --x "$x" --y 0.801 --hold-ms 180
    sleep 0.4
done
sleep 2
# Eye-hand can dispatch the first pinch to the previous gaze point, hiding the
# dock instead. Only retry if the original page is still the sole live control.
if query | python3 -c 'import json,sys
names = [n.get("name", "") for n in json.load(sys.stdin)["data"]["controls"]]
sys.exit(0 if len(names) == 1 and names[0].startswith("第 ") and sys.argv[1].startswith(names[0]) else 1)' "$page"; then
    pico-cli emulator input tap --source eye_hand --x 0.456 --y 0.801 --hold-ms 180
    sleep 2
fi
pico-cli capture screenshot -d "$serial" --aspect 16:9 -o "$out/after-close.png"
query > "$out/after-close.json"
test "$(read_page 沉浸 < "$out/after-close.json")" = "$page"
echo "PASS: system close returned to Shared Space on $page"
