#!/usr/bin/env bash
# 渲染 README 用的界面示意图。
#
# 输入：docs/mockups/index.html + mockup.js（按 crates/teamai-app 的真实布局复刻）
# 输出：docs/images/*.png（2 倍分辨率，1440x900 逻辑尺寸）
#
# 依赖：chromium（自带或 playwright 缓存均可）、curl、python3（用于拼中文字体子集链接）
#
# 用法：
#   scripts/render-mockups.sh                # 渲染全部画面（浅色主题）
#   scripts/render-mockups.sh board chat     # 只渲染指定画面
#   THEME=dark scripts/render-mockups.sh     # 渲染深色主题

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SRC="$ROOT/docs/mockups"
OUT="$ROOT/docs/images"
FONT_DIR="$SRC/fonts"

mkdir -p "$OUT" "$FONT_DIR"

# ---------------------------------------------------------------- 找浏览器

find_chrome() {
  local candidates=(
    "${CHROME:-}"
    "$(command -v chromium 2>/dev/null || true)"
    "$(command -v chromium-browser 2>/dev/null || true)"
    "$(command -v google-chrome 2>/dev/null || true)"
    "$(command -v google-chrome-stable 2>/dev/null || true)"
    /tmp/ms-playwright/chromium_headless_shell-*/chrome-linux/headless_shell
    /tmp/ms-playwright/chromium-*/chrome-linux/chrome
    /tmp/pw-browsers/chromium-*/chrome-linux64/chrome
    ~/.cache/ms-playwright/chromium_headless_shell-*/chrome-linux/headless_shell
    ~/.cache/ms-playwright/chromium-*/chrome-linux/chrome
  )
  for c in "${candidates[@]}"; do
    [ -n "$c" ] && [ -x "$c" ] && { echo "$c"; return 0; }
  done
  return 1
}

CHROME_BIN="$(find_chrome)" || {
  echo "找不到 chromium，可先用 CHROME=/path/to/chrome 指定" >&2
  exit 1
}

# ---------------------------------------------------------------- 中文字体子集

# 只把画面里真正用到的字打包成一个小 woff2，避免把 6MB 的完整字体提交进仓库。
fetch_font() {
  local weight="$1" out="$2"
  if [ -s "$out" ]; then
    echo "字体子集已存在：$(basename "$out")"
    return 0
  fi
  local text
  text="$(python3 - "$SRC/mockup.js" "$SRC/theme.css" "$SRC/index.html" <<'PY'
import sys, urllib.parse
# 画面里真正用到的字：源码里的非 ASCII 字符 + 全部可见 ASCII
seen = set()
for path in sys.argv[1:]:
    with open(path, encoding="utf-8") as fh:
        for ch in fh.read():
            if ord(ch) > 0x7F:
                seen.add(ch)
ascii_set = "".join(chr(c) for c in range(0x20, 0x7F))
print(urllib.parse.quote(ascii_set + "".join(sorted(seen)), safe=""))
PY
)"
  local url="https://fonts.googleapis.com/css2?family=Noto+Sans+SC:wght@${weight}&text=${text}"
  local css woff
  css="$(curl -sSL -A 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0 Safari/537.36' "$url")"
  woff="$(printf '%s' "$css" | grep -oE "https://fonts\.gstatic\.com/[^')\"]+" | head -1)"
  [ -n "$woff" ] || { echo "字体子集下载失败：$css" >&2; return 1; }
  curl -sSL -o "$out" "$woff"
  echo "已写入字体子集：$(basename "$out")（$(wc -c <"$out") 字节）"
}

fetch_font 400 "$FONT_DIR/noto-sans-sc-regular.woff2"
fetch_font 700 "$FONT_DIR/noto-sans-sc-bold.woff2"

# ---------------------------------------------------------------- 渲染

# 主题：light（默认，配图用）或 dark
THEME="${THEME:-light}"

SCREENS=("$@")
if [ ${#SCREENS[@]} -eq 0 ]; then
  SCREENS=(board detail chat agents settings cli)
fi

# 详情屏渲染整窗后再裁出右侧详情面板，做成特写。
crop_detail() {
  local file="$1"
  local tmp="$file.full.png"
  mv "$file" "$tmp"
  # 视口 1600x980，2 倍图即 3200x1960。
  # 取右半屏（看板右侧 + 详情面板），裁成 16:9，和其他配图排在一起不会忽高忽低。
  ffmpeg -y -i "$tmp" -vf "crop=1600:900:1600:0" "$file" >/dev/null 2>&1
  rm -f "$tmp"
}

for screen in "${SCREENS[@]}"; do
  out="$OUT/$screen.png"
  "$CHROME_BIN" \
    --headless \
    --no-sandbox \
    --disable-gpu \
    --disable-dev-shm-usage \
    --disable-crash-reporter \
    --hide-scrollbars \
    --force-device-scale-factor=2 \
    --font-render-hinting=none \
    --user-data-dir="$(mktemp -d)" \
    --window-size=1600,980 \
    --virtual-time-budget=6000 \
    --screenshot="$out" \
    "file://$SRC/index.html?s=$screen&theme=$THEME" >/dev/null 2>&1
  if [ ! -s "$out" ]; then
    echo "渲染失败：$screen" >&2
    exit 1
  fi
  case "$screen" in
    detail) crop_detail "$out" ;;
    # 终端只留上面一段，避免大片空白
    cli) ffmpeg -y -i "$out" -vf "crop=3200:1460:0:32" "$out.tmp.png" >/dev/null 2>&1 && mv "$out.tmp.png" "$out" ;;
  esac
  echo "已生成 docs/images/$screen.png（$(du -h "$out" | cut -f1)）"
done
