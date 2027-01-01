#!/usr/bin/env bash
# Run against an isolated library on a dedicated local PICO AVD. Never target a headset.
set -euo pipefail
cd "$(dirname "$0")"
apk="${PICO_APK:-../build/outputs/apk/debug/ShukuPico-debug.apk}"
binary="${SHUKU_TEST_BIN:-../../target/debug/shuku}"
avd="${PICO_AVD:-Shuku_OS63}"
test -f "$apk"
test -x "$binary"
# Use the same adb as the emulator and pico-cli, including inside the Nix shell.
if [[ -x "${ANDROID_HOME:-}/platform-tools/adb" ]]; then
    export PATH="$ANDROID_HOME/platform-tools:$PATH"
fi
pkg=io.github.chinrw.shuku.pico
serial="${ANDROID_SERIAL:-emulator-5554}"
export ANDROID_SERIAL="$serial"
if ! adb -s "$serial" get-state 2>/dev/null | grep -q '^device'; then
    pico-cli emulator start "$avd"
fi
device() { adb -s "$serial" "$@"; }
[[ "$(device emu avd name | head -1 | tr -d '\r')" == "$avd" ]]
[[ "$(device shell getprop ro.product.device | tr -d '\r')" == pico_spaceos_emulator_arm64 ]]
mkdir -p ../build/replays
run="$(mktemp -d "$PWD/../build/replays/shuku-pico.XXXXXX")"
echo "Evidence: $run"
mkdir "$run/books"
cp "Pico Sample.cbz" "$run/books/"
port=18357
if device reverse --list | grep -q "tcp:$port "; then echo "Port already mapped" >&2; exit 1; fi
"$binary" --content-dir "$run/books" --data-dir "$run/data" --listen "127.0.0.1:$port" >"$run/server.log" 2>&1 &
server=$!
mapped=no
moved=no
cleanup() {
    if [ "$moved" = yes ]; then pico-cli camera reset -d "$serial" --format plain || true; fi
    if [ "$mapped" = yes ]; then device reverse --remove "tcp:$port" || true; fi
    kill "$server" 2>/dev/null || true
    wait "$server" || true
}
trap cleanup EXIT
for _ in {1..30}; do
    kill -0 "$server" 2>/dev/null || { cat "$run/server.log"; exit 1; }
    if curl -fsS --noproxy '*' "http://127.0.0.1:$port/api/info" 2>/dev/null | grep -q '"archives":1'; then break; fi
    sleep 0.4
done
kill -0 "$server"
curl -fsS --noproxy '*' "http://127.0.0.1:$port/api/info" | grep -q '"archives":1'
device reverse "tcp:$port" "tcp:$port"
mapped=yes
device install -r "$apk"
device shell am start -n "$pkg/.LaunchActivity"
sleep 4
query() { pico-cli interact query --package "$pkg" -d "$serial" --compact --format json; }
act() {
    pico-cli interact act --package "$pkg" -d "$serial" --compact --refresh never --timeout-ms 150 "$@" |
        python3 -c 'import json,sys; r=json.load(sys.stdin); assert r["data"] and r["data"]["performed"],r["summary"]'
    sleep 1
}
click() { act --text "$1" --action click; }
capture() { pico-cli capture screenshot --aspect 16:9 -d "$serial" -o "$run/$1.png"; }
# A returning user lands in the last library or the server picker.
controls="$(query)"
if grep -q '"切换"' <<< "$controls"; then
    click 切换
    controls="$(query)"
fi
if grep -q '"添加服务器"' <<< "$controls"; then click 添加服务器; fi
node="$(query | python3 -c 'import json,sys; print(next(n["node"] for n in json.load(sys.stdin)["data"]["controls"] if n["role"]=="EditText"))')"
act --node "$node" --action-id 2097152 --arguments "{\"ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE\":\"127.0.0.1:$port\"}"
capture connection
click 进入书库
capture shelf
click "Pico Sample 8 页"
capture single
# Coordinates use the 6.3.1 emulator's default, straight-ahead camera.
drag() {
    python3 - "$1" "$2" "$run/drag.json" <<'PY'
import json,sys
x, target=map(float,sys.argv[1:3])
with open(sys.argv[3],"w") as f:
    json.dump([dict(x=x+(target-x)*i/12, y=0.5, atMs=i*40) for i in range(13)], f)
PY
    pico-cli emulator input drag "$run/drag.json" --source eye_hand --hold-before-ms 240 --hold-after-ms 120
}
verify_page() {
    sleep 1
    curl -fsS --noproxy '*' "http://127.0.0.1:$port/api/recent" |
        python3 -c 'import json,sys; p=json.load(sys.stdin)["items"][0]["progress"]; print("server progress",p); assert p["page"]==int(sys.argv[1]),p' "$1"
}
hold() {
    pico-cli emulator input tap --source eye_hand --x 0.51 --y 0.5 --hold-ms 950
    sleep 0.7
}
tap() {
    pico-cli emulator input tap --source eye_hand --x "$1" --y 0.5 --hold-ms 180
}
vertical() {
    echo '[{"x":0.51,"y":0.6,"atMs":0},{"x":0.51,"y":0.40,"atMs":480}]' > "$run/vertical.json"
    pico-cli emulator input drag "$run/vertical.json" --source eye_hand --hold-before-ms 200 --hold-after-ms 100
    sleep 1
}
# The visible toolbar no longer consumes the first edge pinch.
tap 0.39
verify_page 1
tap 0.64
verify_page 0
click 调节
click 极简阅读
capture settings
click 完成
capture minimal
tap 0.51
verify_page 1
tap 0.8
verify_page 2
hold
tap 0.51
sleep 1
query | grep -q '还原 200%'
capture zoom
tap 0.51
sleep 1
drag 0.40 0.58
verify_page 2
hold
vertical
click 改双页
capture shared
click 沉浸
capture full
query | grep -q '退出沉浸'
tap 0.51
sleep 1
capture hidden
moved=yes
pico-cli camera move -d "$serial" --text 'look up 55 degrees' --format plain
sleep 1
capture away
tap 0.51
verify_page 3
hold
verify_page 3
pico-cli camera reset -d "$serial" --format plain
moved=no
sleep 1
capture advanced
drag 0.6 0.38
verify_page 2
vertical
click 退出沉浸
capture returned
query | grep -q '第 3 页 第 2 页'
curl -fsS --noproxy '*' "http://127.0.0.1:$port/api/recent" > "$run/recent.json"
python3 -c 'import json,sys; p=json.load(open(sys.argv[1]))["items"][0]["progress"]; assert p["page"]==2 and not p["finished"],p' "$run/recent.json"
# Persist the spread, book order and tap mode even if the process dies in the panel.
click 调节
click 左开
click 两侧前进
device shell am force-stop "$pkg"
device shell am start -n "$pkg/.LaunchActivity"
sleep 4
click "Pico Sample 续读 3 / 8"
query | grep -q '第 2 页 第 3 页'
capture restored
click 调节
click 右开
click 右侧卧
click 柔光
click 完成
capture rotated
# Restore reader defaults so a second run starts in the same orientation and mode.
click 调节
click 正向
click 两侧前进
click 柔光
click 单页
click 完成
click 书库
click 切换
echo "PASS: isolated library, minimal center, margin and off-window, toolbar, swipe, hold zoom, pan, side lying, 2–3, stage round trip, server progress, cold-start spread and direction"
