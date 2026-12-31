# docs/images

README 用的界面配图。

| 文件 | 画面 |
|---|---|
| `board.png` | 任务看板 + 右侧任务详情（运行日志） |
| `detail.png` | 任务详情特写（看板右侧 + 详情面板，评论页签） |
| `chat.png` | 与智能体的 1:1 私聊 |
| `agents.png` | 智能体列表与 Provider 目录 |
| `settings.png` | 设置页 |
| `cli.png` | 命令行 |

## 现在这些图是怎么来的

按 `crates/teamai-app` 的真实布局复刻，用 HTML + 无头 Chromium 渲染（**浅色主题**，
配色对应 `crates/teamai-app/src/ui.rs` 的 `light` 模块）：

```bash
scripts/render-mockups.sh          # 重新渲染全部画面（浅色）
scripts/render-mockups.sh board    # 只渲染某一张
THEME=dark scripts/render-mockups.sh   # 深色主题
```

源码在 `docs/mockups/`（`theme.css` 的颜色与尺寸逐条对应 `crates/teamai-app/src/ui.rs` 的设计令牌）。
中文字体只打包画面里用到的字（`docs/mockups/fonts/*.woff2`，各 60KB 左右）。

## 换成产品实拍图

在有图形界面的机器上：

```bash
cargo build --release                       # 需要 teamai-app
scripts/seed-demo-data.sh                   # 造一份演示数据
scripts/capture-screenshots.sh               # 虚拟屏里跑一遍并拍照
```

`scripts/capture-screenshots.sh` 会用 `xdotool` 点左侧导航栏、用 `ffmpeg` 抓屏，
输出与示意图同名的文件，直接覆盖即可。若要拍已有桌面上的窗口：

```bash
USE_XVFB=0 scripts/capture-screenshots.sh
```

macOS / Windows 上手动截屏后，按同样的文件名覆盖 `docs/images/` 里的文件就行。
