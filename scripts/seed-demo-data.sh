#!/usr/bin/env bash
# 造一份演示数据，让界面截图里有内容可看。
#
# 用法：
#   scripts/seed-demo-data.sh              # 用默认数据库 ~/.teamai/teamai.db
#   TEAMAI_DB=/tmp/demo.db scripts/seed-demo-data.sh
#
# 幂等：重复跑会多出同名标签/项目时直接跳过。

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DB="${TEAMAI_DB:-$HOME/.teamai/teamai.db}"
REPO="${TEAMAI_REPO:-$ROOT}"

TEAMAI="${TEAMAI_BIN:-}"
if [ -z "$TEAMAI" ]; then
  if [ -x "$ROOT/target/release/teamai" ]; then
    TEAMAI="$ROOT/target/release/teamai"
  elif [ -x "$ROOT/target/debug/teamai" ]; then
    TEAMAI="$ROOT/target/debug/teamai"
  elif command -v teamai >/dev/null 2>&1; then
    TEAMAI="$(command -v teamai)"
  else
    echo "找不到 teamai 可执行文件，先 cargo build --release，或用 TEAMAI_BIN 指定" >&2
    exit 1
  fi
fi

mkdir -p "$(dirname "$DB")"
run() { "$TEAMAI" --db "$DB" "$@"; }

# ---------------------------------------------------------------- 项目

for spec in "teamai-web MAIN" "teamai-cli CLI" "基础设施 INFRA"; do
  name="${spec% *}"
  key="${spec#* }"
  if run project ls 2>/dev/null | grep -q "$key"; then
    echo "项目 $key 已存在，跳过"
  else
    run project new "$name" "$key" --desc "$name 的项目说明与仓库上下文" || true
  fi
done

# ---------------------------------------------------------------- 标签

for spec in "后端 #a06be0" "前端 #4c8dff" "缺陷 #f2555a" "文档 #7d8797"; do
  name="${spec% *}"
  color="${spec#* }"
  if run label ls 2>/dev/null | grep -q "$name"; then
    echo "标签 $name 已存在，跳过"
  else
    run label new "$name" --color "$color" || true
  fi
done

# ---------------------------------------------------------------- 智能体

for spec in "小码 claude-code claude-sonnet-4.6" "阿审 codex gpt-5-codex"; do
  name="${spec%% *}"
  rest="${spec#* }"
  provider="${rest%% *}"
  model="${rest#* }"
  if run agent ls 2>/dev/null | grep -q "$name"; then
    echo "智能体 $name 已存在，跳过"
  else
    run agent new "$name" --provider "$provider" --model "$model" --thinking medium || true
  fi
done

# ---------------------------------------------------------------- 任务

new_issue() {
  run issue new "$@" || true
}

new_issue "登录超时重试加上指数退避" \
  --body "并发上来时固定间隔重试会互相打，改成指数退避 + 抖动。" \
  --project MAIN --priority high --due 2026-12-28 --estimate 3 --label 后端
new_issue "看板列宽支持拖拽调整" \
  --body "列宽现在写死 284px，希望可以拖拽调整并记住每个工作区的宽度。" \
  --project MAIN --priority medium --estimate 2 --label 前端
new_issue "MCP 补齐 teamai_issue_clone 工具" \
  --body "HTTP 与 CLI 都有 clone，MCP 侧还没有，补上并对齐返回字段。" \
  --project CLI --priority high --due 2026-12-29 --estimate 2 --label 后端
new_issue "用量页按任务聚合 token 成本" \
  --body "总览之外按智能体、按任务各出一张表。" \
  --project MAIN --priority medium --estimate 2 --label 前端
new_issue "Autopilot 触发历史展示" \
  --body "触发方式、生成的任务、派发详情与失败原因都要留在历史里，方便复盘。" \
  --project MAIN --priority high --due 2026-12-30 --estimate 5 --label 后端,文档
new_issue "1:1 私聊隐藏任务不进看板" \
  --body "私聊产生的任务不进任务列表、看板、搜索与统计。" \
  --project MAIN --priority medium --estimate 3 --label 后端
new_issue "保存视图乐观锁冲突提示" \
  --body "两个人同时改同一个视图时给出明确提示，不要静默覆盖。" \
  --project MAIN --priority medium --estimate 2 --label 前端
new_issue "CLI 支持 --server 远程模式" \
  --body "本地与远程两套后端行为一致。" \
  --project CLI --priority low --estimate 1 --label 文档

echo
echo "演示数据已写入 $DB"
echo "接下来可以运行 scripts/capture-screenshots.sh 拍摄真实界面。"
