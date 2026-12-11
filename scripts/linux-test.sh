#!/bin/bash
# Try the Linux build from a Mac, in a Docker container (x86_64 Arch via OrbStack or Docker
# Desktop, built from packaging/linux-test/Dockerfile). The app runs on an X11 or a Wayland
# session inside it; you look at it with `shot` and poke it with `click`, `type` and `key`.
#
#   scripts/linux-test.sh image            build the image (slow, once)
#   scripts/linux-test.sh up               create or start the container; /src is this repo,
#                                          /work the scratch dir ($GV_SCRATCH, default
#                                          $TMPDIR/gv-linux), cargo and target live in volumes
#   scripts/linux-test.sh build            debug build of gitviber in it
#   scripts/linux-test.sh x11              Xvfb on $GV_DISPLAY (default :99), (re)start the app
#   scripts/linux-test.sh wayland          headless sway + wayvnc, (re)start the app
#   scripts/linux-test.sh shot FILE [WxH+X+Y]   screenshot of the session that ran last;
#                                          prints the file's path on this Mac
#   scripts/linux-test.sh click X Y        left click
#   scripts/linux-test.sh type TEXT...     type text
#   scripts/linux-test.sh key KEY          a key, xdotool style: Return, ctrl+a (Wayland: vncdo
#                                          names, so + becomes -: ctrl-a)
#   scripts/linux-test.sh log [TAIL ARGS]  the app's log, last 50 lines by default
#   scripts/linux-test.sh down             stop the container (volumes stay)
#
# Each session keeps its app's pid in the container, so a restart touches only that app.
set -euo pipefail
cd "$(dirname "$0")/.."

C=gv-arch
IMAGE=gv-arch-img
DISPLAY_NAME=${GV_DISPLAY:-:99}
SCRATCH=${GV_SCRATCH:-${TMPDIR:-/tmp}/gv-linux}
SCRATCH=${SCRATCH%/}
WL_ENV="XDG_RUNTIME_DIR=/tmp/xdg WAYLAND_DISPLAY=wayland-1"

die() {
  echo "linux-test.sh: $*" >&2
  exit 1
}
usage() { sed -n '2,/^set /p' "$0" | sed '$d; s/^# \{0,1\}//'; }

ex() { docker exec -u tester "$C" "$@"; }
# A live process of that name: pgrep alone also matches one that died and wasn't reaped yet.
alive() { ex pgrep -r R,S,D "$@" >/dev/null; }
exd() { docker exec -d -u tester "$C" "$@"; }

# Waits up to 10 s for a command in the container to succeed.
wait_for() {
  local i
  for i in $(seq 50); do
    ex "$@" 2>/dev/null && return 0
    sleep 0.2
  done
  die "timed out waiting for: $*"
}

image() {
  local toolchain
  toolchain=$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
  docker build --platform linux/amd64 -t "$IMAGE" \
    --build-arg "RUST_TOOLCHAIN=$toolchain" packaging/linux-test
}

up() {
  mkdir -p "$SCRATCH"
  if docker container inspect "$C" >/dev/null 2>&1; then
    docker start "$C" >/dev/null
  else
    # --init reaps the apps this script kills; a big /dev/shm is for WebKit.
    docker run -d --init --name "$C" --platform linux/amd64 --shm-size 4g \
      -v "$PWD:/src" -v "$SCRATCH:/work" -v gv-target:/target \
      -v gv-cargo:/home/tester/.cargo -v gv-rustup:/home/tester/.rustup "$IMAGE" >/dev/null
  fi
  echo "$C is up; scratch dir $SCRATCH"
}

build() {
  ex bash -c 'export PATH=$HOME/.cargo/bin:$PATH CARGO_TARGET_DIR=/target
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="${CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER:-clang}"
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="${CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS:--C link-arg=-fuse-ld=mold}"
    cd /src && cargo build -p gitviber'
}

# (Re)starts the app with the given env in the session named $1. WebKit's bubblewrap sandbox
# can't make namespaces in Docker, so it is switched off here and nowhere else.
restart_app() {
  local tag=$1
  shift
  exd env WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1 "$@" bash -c '
    pidf=/tmp/gv-app-$0.pid
    alive() { [ -d /proc/$1 ] && grep -q gitviber /proc/$1/comm && ! grep -q "^State:.Z" /proc/$1/status; }
    if [ -f $pidf ] && alive "$(cat $pidf)"; then
      kill "$(cat $pidf)"
      for _ in $(seq 25); do alive "$(cat $pidf)" || break; sleep 0.2; done
      alive "$(cat $pidf)" && kill -9 "$(cat $pidf)"
    fi
    echo $$ >$pidf
    exec /target/debug/gitviber ~/demo >/tmp/gv-app-$0.log 2>&1' "$tag"
}

x11() {
  local tag="x11-${DISPLAY_NAME#:}"
  alive -f "^Xvfb $DISPLAY_NAME " ||
    exd bash -c "exec Xvfb $DISPLAY_NAME -screen 0 1600x1000x24 >/tmp/gv-xvfb.log 2>&1"
  wait_for test -S "/tmp/.X11-unix/X${DISPLAY_NAME#:}"
  restart_app "$tag" "DISPLAY=$DISPLAY_NAME"
  ex bash -c 'echo x11 >/tmp/gv-session'
}

wayland() {
  alive -x sway-nocap ||
    exd bash -c "mkdir -p /tmp/xdg && chmod 700 /tmp/xdg && rm -f /tmp/xdg/wayland-1.lock
      export XDG_RUNTIME_DIR=/tmp/xdg WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1
      exec sway-nocap >/tmp/gv-sway.log 2>&1"
  wait_for test -S /tmp/xdg/wayland-1
  ex bash -c 'SWAYSOCK=$(ls /tmp/xdg/sway-ipc.*.sock | head -1) swaymsg output HEADLESS-1 resolution 1600x1000' >/dev/null
  alive -x wayvnc ||
    exd bash -c "export $WL_ENV; exec wayvnc 127.0.0.1 5900 >/tmp/gv-wayvnc.log 2>&1"
  restart_app wayland $WL_ENV
  ex bash -c 'echo wayland >/tmp/gv-session'
}

# Which session shot, click, type and key go to: the one x11 or wayland started last.
session() {
  ex cat /tmp/gv-session 2>/dev/null || die "no session yet; run x11 or wayland first"
}

shot() {
  local name=${1:?usage: shot FILE [WxH+X+Y]} geo=${2:-} s host
  name=$(basename "$name")
  s=$(session)
  if [ "$s" = x11 ]; then
    ex env "DISPLAY=$DISPLAY_NAME" import -window root ${geo:+-crop "$geo" +repage} "/work/$name"
  else
    if [ -n "$geo" ]; then
      geo=$(sed -En 's/^([0-9]+)x([0-9]+)\+([0-9]+)\+([0-9]+)$/\3,\4 \1x\2/p' <<<"$geo")
      [ -n "$geo" ] || die "shot: geometry must look like 800x600+0+0"
    fi
    ex env $WL_ENV grim ${geo:+-g "$geo"} "/work/$name"
  fi
  host=$(docker inspect -f '{{range .Mounts}}{{if eq .Destination "/work"}}{{.Source}}{{end}}{{end}}' "$C")
  echo "$host/$name"
}

click() {
  [ $# -eq 2 ] || die "usage: click X Y"
  if [ "$(session)" = x11 ]; then
    # Xvfb has no window manager to focus a clicked window, and gpui needs an active one for
    # some commands (a prompt's window).
    ex env "DISPLAY=$DISPLAY_NAME" bash -c 'xdotool search --onlyvisible --class gitviber windowfocus %@ 2>/dev/null
      xdotool mousemove "$0" "$1" click 1' "$1" "$2"
  else
    ex /opt/vnc/bin/vncdo -s 127.0.0.1::5900 move "$1" "$2" click 1
  fi
}

type_text() {
  [ $# -ge 1 ] || die "usage: type TEXT..."
  if [ "$(session)" = x11 ]; then
    ex env "DISPLAY=$DISPLAY_NAME" xdotool type --delay 20 -- "$*"
  else
    # wtype's keyboard exists only while it runs: the pauses let the app take focus from it
    # before the first key and see the last one before it goes.
    ex env $WL_ENV wtype -s 300 "$*" -s 300
  fi
}

key() {
  [ $# -eq 1 ] || die "usage: key KEY"
  if [ "$(session)" = x11 ]; then
    ex env "DISPLAY=$DISPLAY_NAME" xdotool key "$1"
  else
    # As for wtype: wayvnc's keyboard comes and goes with each vncdo connection.
    ex /opt/vnc/bin/vncdo -s 127.0.0.1::5900 pause 0.3 key "${1//+/-}" pause 0.3
  fi
}

log() {
  local tag=wayland
  [ "$(session)" = x11 ] && tag="x11-${DISPLAY_NAME#:}"
  ex tail "${@:--n50}" "/tmp/gv-app-$tag.log"
}

down() { docker stop "$C" >/dev/null && echo "$C stopped"; }

cmd=${1:-}
[ $# -gt 0 ] && shift
case $cmd in
  image | up | build | x11 | wayland | shot | click | key | log | down) "$cmd" "$@" ;;
  type) type_text "$@" ;;
  *) usage ;;
esac
