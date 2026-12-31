#!/usr/bin/env bash
# 拍摄桌面端真实界面，用于 README。
#
# 依赖（Linux/X11）：
#   ffmpeg      抓屏
#   xdotool     找窗口、点导航
#   Xvfb        没有显示器时用虚拟屏（USE_XVFB=1 默认开）
#
# 用法：
#   scripts/capture-screenshots.sh                    # 用虚拟屏跑一遍
#   USE_XVFB=0 scripts/capture-screenshots.sh        # 用当前桌面（自己先启动 teamai-app）
#   scripts/capture-screenshots.sh --seed             # 先造演示数据
#
# 输出：docs/images/board.png、inbox.png、chat.png、agents.png、settings.png
# （与示意图同名，真实截图会直接覆盖示意图。）

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="$ROOT/docs/images"
DB="${TEAMAI_DB:-$HOME/.teamai/teamai.db}"
REPO="${TEAMAI_REPO:-$ROOT}"
WIDTH="${WIDTH:-1600}"
HEIGHT="${HEIGHT:-980}"
USE_XVFB="${USE_XVFB:-1}"
DISPLAY_NUM="${DISPLAY_NUM:-:99}"

SEED=0
for arg in "$@"; do
  case "$arg" in
    --seed) SEED=1 ;;
  esac
done

need() {
  command -v "$1" >/dev/null 2>&1 || { echo "缺少 $1" >&2; exit 1; }
}
need ffmpeg
need xdotool

APP_BIN="${APP_BIN:-}"
if [ -z "$APP_BIN" ]; then
  for c in "$ROOT/target/release/teamai-app" "$ROOT/target/debug/teamai-app"; do
    [ -x "$c" ] && { APP_BIN="$c"; break; }
  done
fi

mkdir -p "$OUT"

if [ "$SEED" = "1" ]; then
  TEAMAI_DB="$DB" TEAMAI_REPO="$REPO" "$ROOT/scripts/seed-demo-data.sh"
fi

# ---------------------------------------------------------------- 虚拟屏

XVFB_PID=""
cleanup() {
  [ -n "$XVFB_PID" ] && kill "$XVFB_PID" 2>/dev/null || true
  [ -n "${APP_PID:-}" ] && kill "$APP_PID" 2>/dev/null || true
}
trap cleanup EXIT

if [ "$USE_XVFB" = "1" ]; then
  need Xvfb
  Xvfb "$DISPLAY_NUM" -screen 0 "${WIDTH}x${HEIGHT}x24" >/dev/null 2>&1 &
  XVFB_PID=$!
  sleep 1
  export DISPLAY="$DISPLAY_NUM"
fi

# ---------------------------------------------------------------- 启动应用

APP_PID=""
if [ -n "$APP_BIN" ]; then
  "$APP_BIN" "$DB" "$REPO" >/tmp/teamai-app.log 2>&1 &
  APP_PID=$!
else
  echo "没找到 teamai-app 可执行文件，先 cargo build --release，或用 APP_BIN 指定" >&2
  echo "也可以自己在桌面里打开 teamai-app，再跑 USE_XVFB=0 scripts/capture-screenshots.sh" >&2
  exit 1
fi

# 等窗口出现
WIN=""
for _ in $(seq 1 60); do
  WIN="$(xdotool search --name 'teamai' 2>/dev/null | head -1 || true)"
  [ -n "$WIN" ] && break
  sleep 0.5
done
[ -n "$WIN" ] || { echo "没找到应用窗口" >&2; exit 1; }

# 把窗口挪到 (0,0) 并拉到目标大小，方便按固定坐标点击
eval "$(xdotool getwindowgeometry --shell "$WIN")"
xdotool windowmove "$WIN" 0 0
xdotool windowsize "$WIN" "$WIDTH" "$HEIGHT"
sleep 1
eval "$(xdotool getwindowgeometry --shell "$WIN")"
X=$X
Y=$Y

# ---------------------------------------------------------------- 拍摄

# 左侧导航栏第 n 项（0 起）的中心坐标。
# 布局是确定的：56px 宽的导航栏，顶部内边距 16px，logo 32px，
# 之后每个按钮 38px、间距 6px（与 crates/teamai-app/src/ui_test.rs 同一套算法）。
click_nav() {
  local index="$1"
  local cx=$((X + 28))
  local cy=$((Y + 16 + 32 + 6 + 6 + 6 + index * 44 + 19))
  xdotool mousemove "$cx" "$cy" click 1
  sleep 1.5
}

shoot() {
  local name="$1"
  local file="$OUT/$name.png"
  ffmpeg -y -f x11grab -video_size "${WIDTH}x${HEIGHT}" -i "$DISPLAY" \
    -frames:v 1 -update 1 "$file" >/dev/null 2>&1
  echo "已拍摄 docs/images/$name.png"
}

click_nav 0; shoot board
click_nav 1; shoot inbox
click_nav 2; shoot chat
click_nav 4; shoot agents
click_nav 5; shoot settings

echo
echo "全部截图已写入 $OUT"
