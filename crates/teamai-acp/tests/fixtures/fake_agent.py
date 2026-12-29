#!/usr/bin/env python3
"""最小 ACP agent 夹具：收到 prompt 就请求一次权限，等 client 回应后再结束。

用途：稳定复现「Agent 请求权限 → Client 挂起等用户 → 回复后 Agent 继续」这条链路。
真实 agent（mcode / codex）不一定发权限请求，用这个夹具才能确定性地验证。

环境变量：
- FAKE_AGENT_OUT：把 client 的权限回应写到这个文件，便于断言。
- FAKE_AGENT_DIE_AFTER_REQUEST=1：发完权限请求就直接退出，
  用来验证「Agent 在等确认时挂掉，Client 不会永久挂起」。
"""
import json
import os
import sys
import time

SESSION_ID = "sess-fake-0001"
PERM_ID = 9001


def send(obj):
    sys.stdout.write(json.dumps(obj, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def main():
    prompt_id = None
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
            capabilities = (
                {}
                if os.environ.get("FAKE_AGENT_NO_LOAD")
                else {"loadSession": True}
            )
            send({"jsonrpc": "2.0", "id": mid, "result": {
                "protocolVersion": 1,
                "agentCapabilities": capabilities,
                "authMethods": [],
            }})
        elif method == "session/new":
            session_id = SESSION_ID
            send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": session_id}})
        elif method == "session/load":
            session_id = msg.get("params", {}).get("sessionId") or SESSION_ID
            out = os.environ.get("FAKE_AGENT_LOAD_OUT")
            if out:
                with open(out, "w") as f:
                    f.write(str(session_id))
            send({"jsonrpc": "2.0", "id": mid, "result": {}})
        elif method == "session/prompt":
            prompt_session = msg.get("params", {}).get("sessionId")
            session_out = os.environ.get("FAKE_AGENT_SESSION_OUT")
            if session_out:
                with open(session_out, "w") as f:
                    f.write(str(prompt_session))
            prompt_out = os.environ.get("FAKE_AGENT_PROMPT_OUT")
            if prompt_out:
                with open(prompt_out, "w") as f:
                    f.write(str(msg.get("params", {}).get("prompt", "")))
            # 睡一会儿再正常收尾：用来验证运行级超时。
            sleep_secs = os.environ.get("FAKE_AGENT_SLEEP_SECS")
            if sleep_secs:
                time.sleep(float(sleep_secs))
                send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
                continue
            prompt_id = mid
            send({"jsonrpc": "2.0", "id": PERM_ID, "method": "session/request_permission",
                  "params": {
                      "sessionId": session_id,
                      "toolCall": {
                          "toolCallId": "tc-1",
                          "title": "写入 perm.txt",
                          "kind": "edit",
                          "status": "pending",
                      },
                      "options": [
                          {"optionId": "allow-once", "name": "Allow once", "kind": "allow_once"},
                          {"optionId": "allow-always", "name": "Always allow", "kind": "allow_always"},
                          {"optionId": "reject-once", "name": "Reject", "kind": "reject_once"},
                      ],
                  }})
            if os.environ.get("FAKE_AGENT_DIE_AFTER_REQUEST"):
                # 撒手不管：请求发出后立刻退出，模拟 Agent 崩溃。
                return
        elif mid == PERM_ID:
            out = os.environ.get("FAKE_AGENT_OUT")
            if out:
                with open(out, "w") as f:
                    json.dump(msg.get("result"), f)
            if prompt_id is not None:
                send({"jsonrpc": "2.0", "id": prompt_id, "result": {"stopReason": "end_turn"}})
                return


if __name__ == "__main__":
    main()
