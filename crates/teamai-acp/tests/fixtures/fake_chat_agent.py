#!/usr/bin/env python3
"""1:1 私聊测试用的 ACP agent 夹具。

与 `fake_agent.py` 不同，它不需要用户点权限：收到 prompt 后直接输出一段文本并
正常结束。这样私聊自动回复、会话续接和停止回复的测试都不需要再走权限卡片。

环境变量：
- FAKE_CHAT_REPLY：回复文本，默认「这是 1:1 私聊回复」。
- FAKE_CHAT_SLEEP_SECS：回复前等待秒数，用于测试停止回复。
- FAKE_CHAT_PROMPT_OUT：把收到的 prompt 写到这个文件。
- FAKE_CHAT_LOAD_OUT：记录 session/load 传入的会话编号。
- FAKE_CHAT_SESSION_OUT：记录 session/prompt 使用的会话编号。
"""
import json
import os
import sys
import time

SESSION_ID = "sess-chat-0001"


def send(obj):
    sys.stdout.write(json.dumps(obj, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def main():
    session_id = SESSION_ID
    while True:
        line = sys.stdin.readline()
        if not line:
            break
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        mid = msg.get("id")
        method = msg.get("method")

        if method == "initialize":
            send(
                {
                    "jsonrpc": "2.0",
                    "id": mid,
                    "result": {
                        "protocolVersion": 1,
                        "agentCapabilities": {"loadSession": True},
                        "authMethods": [],
                    },
                }
            )
        elif method == "session/new":
            session_id = SESSION_ID
            send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": session_id}})
        elif method == "session/load":
            session_id = msg.get("params", {}).get("sessionId") or SESSION_ID
            out = os.environ.get("FAKE_CHAT_LOAD_OUT")
            if out:
                with open(out, "w") as f:
                    f.write(str(session_id))
            send({"jsonrpc": "2.0", "id": mid, "result": {}})
        elif method == "session/prompt":
            params = msg.get("params", {})
            session_out = os.environ.get("FAKE_CHAT_SESSION_OUT")
            if session_out:
                with open(session_out, "w") as f:
                    f.write(str(params.get("sessionId")))
            raw_prompt = json.dumps(params.get("prompt", []), ensure_ascii=False)
            prompt_out = os.environ.get("FAKE_CHAT_PROMPT_OUT")
            if prompt_out:
                with open(prompt_out, "w") as f:
                    f.write(raw_prompt)
            # 不依赖环境变量的慢速标记：让「停止回复」测试能稳定命中运行中的状态，
            # 又不会影响同一测试二进制里的其他用例。
            if "SLOW_CHAT_TEST" in raw_prompt:
                time.sleep(5)
            sleep_secs = os.environ.get("FAKE_CHAT_SLEEP_SECS")
            if sleep_secs:
                time.sleep(float(sleep_secs))
            reply = os.environ.get("FAKE_CHAT_REPLY", "这是 1:1 私聊回复")
            send(
                {
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": session_id,
                        "update": {
                            "sessionUpdate": "agent_message_chunk",
                            "content": {"type": "text", "text": reply},
                        },
                    },
                }
            )
            send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})


if __name__ == "__main__":
    main()
