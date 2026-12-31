//! Agent 级 MCP 配置解析。
//!
//! 配置沿用常见 MCP 文档格式：顶层对象里放 `mcpServers`（或 `mcp`），
//! 值是 server 名到配置的映射。支持 stdio（`command`/`args`/`env`）、
//! HTTP 与 SSE（`url`/`headers`）。`enabled: false` 或 `disabled: true`
//! 的条目会被跳过后再转成 ACP `McpServer`。

use agent_client_protocol::v1::schema::{
    EnvVariable, HttpHeader, McpServer, McpServerHttp, McpServerSse, McpServerStdio,
};
use serde_json::Value;
use std::collections::HashSet;
use std::path::PathBuf;

/// 校验一份 Agent MCP 配置；错误信息可直接展示给用户。
pub fn validate_mcp_config(value: &Value) -> Result<(), String> {
    mcp_servers_from_config(value).map(|_| ())
}

/// 把 Agent 的原始 MCP 配置转换成 ACP 会话需要的 server 列表。
pub(crate) fn mcp_servers_from_config(value: &Value) -> Result<Vec<McpServer>, String> {
    let document = value
        .as_object()
        .ok_or_else(|| "MCP 配置必须是 JSON 对象".to_string())?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut found_container = false;
    for container in ["mcpServers", "mcp"] {
        let Some(raw) = document.get(container) else {
            continue;
        };
        found_container = true;
        let servers = raw
            .as_object()
            .ok_or_else(|| format!("MCP 配置的 `{container}` 必须是对象"))?;
        for (name, entry) in servers {
            if !seen.insert(name.clone()) {
                continue;
            }
            let Some(entry) = entry.as_object() else {
                return Err(format!("MCP server「{name}」必须是对象"));
            };
            if entry.get("enabled") == Some(&Value::Bool(false))
                || entry.get("disabled") == Some(&Value::Bool(true))
            {
                continue;
            }
            out.push(parse_server(name, entry)?);
        }
    }
    if !found_container && !document.is_empty() {
        return Err(
            "MCP 配置需要 `mcpServers` 或 `mcp` 字段（值为 server 名到配置的对象）".into(),
        );
    }
    Ok(out)
}

fn parse_server(
    name: &str,
    entry: &serde_json::Map<String, Value>,
) -> Result<McpServer, String> {
    let transport = entry
        .get("transport")
        .or_else(|| entry.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let has_command = entry.get("command").is_some();
    let has_url = entry.get("url").is_some();

    if has_command || (matches!(transport.as_str(), "" | "local" | "stdio") && !has_url) {
        return parse_stdio(name, entry);
    }
    if transport == "sse" {
        return parse_url_server(name, entry, true);
    }
    if has_url
        || matches!(
            transport.as_str(),
            "http" | "remote" | "streamable-http" | "streamable_http"
        )
    {
        return parse_url_server(name, entry, false);
    }
    Err(format!(
        "MCP server「{name}」无法识别传输方式；stdio 需要 command，HTTP/SSE 需要 url"
    ))
}

fn parse_stdio(
    name: &str,
    entry: &serde_json::Map<String, Value>,
) -> Result<McpServer, String> {
    let command = entry
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("MCP server「{name}」缺少 command"))?;
    let args = match entry.get("args") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                let value = item.as_str().ok_or_else(|| {
                    format!("MCP server「{name}」的 args[{index}] 必须是字符串")
                })?;
                out.push(value.to_string());
            }
            out
        }
        Some(_) => return Err(format!("MCP server「{name}」的 args 必须是数组")),
    };
    let env = parse_env(name, entry.get("env"))?;
    Ok(McpServer::Stdio(
        McpServerStdio::new(name, PathBuf::from(command))
            .args(args)
            .env(env),
    ))
}

fn parse_url_server(
    name: &str,
    entry: &serde_json::Map<String, Value>,
    sse: bool,
) -> Result<McpServer, String> {
    let url = entry
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("MCP server「{name}」缺少 url"))?;
    let headers = parse_headers(name, entry.get("headers"))?;
    if sse {
        Ok(McpServer::Sse(
            McpServerSse::new(name, url).headers(headers),
        ))
    } else {
        Ok(McpServer::Http(
            McpServerHttp::new(name, url).headers(headers),
        ))
    }
}

fn parse_env(name: &str, value: Option<&Value>) -> Result<Vec<EnvVariable>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let map = value
        .as_object()
        .ok_or_else(|| format!("MCP server「{name}」的 env 必须是对象"))?;
    let mut out = Vec::with_capacity(map.len());
    for (key, value) in map {
        let text = value.as_str().ok_or_else(|| {
            format!("MCP server「{name}」的环境变量 {key} 必须是字符串")
        })?;
        out.push(EnvVariable::new(key.clone(), text.to_string()));
    }
    Ok(out)
}

fn parse_headers(name: &str, value: Option<&Value>) -> Result<Vec<HttpHeader>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    match value {
        Value::Object(map) => {
            let mut out = Vec::with_capacity(map.len());
            for (key, value) in map {
                let text = value.as_str().ok_or_else(|| {
                    format!("MCP server「{name}」的请求头 {key} 必须是字符串")
                })?;
                out.push(HttpHeader::new(key.clone(), text.to_string()));
            }
            Ok(out)
        }
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                let key = item
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        format!("MCP server「{name}」的 headers[{index}] 缺少 name")
                    })?;
                let text = item
                    .get("value")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        format!("MCP server「{name}」的 headers[{index}] 缺少 value")
                    })?;
                out.push(HttpHeader::new(key.to_string(), text.to_string()));
            }
            Ok(out)
        }
        _ => Err(format!(
            "MCP server「{name}」的 headers 必须是对象或 name/value 数组"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn stdio与http与sse会转换成acp_server() {
        let config = json!({
            "mcpServers": {
                "local": {
                    "command": "npx",
                    "args": ["-y", "demo-mcp"],
                    "env": {"TOKEN": "secret"}
                },
                "remote": {
                    "type": "http",
                    "url": "https://example.com/mcp",
                    "headers": {"Authorization": "Bearer x"}
                },
                "events": {
                    "type": "sse",
                    "url": "https://example.com/sse",
                    "headers": [{"name": "X-Key", "value": "v"}]
                },
                "off": {
                    "command": "should-not-run",
                    "disabled": true
                }
            }
        });
        let servers = mcp_servers_from_config(&config).unwrap();
        assert_eq!(servers.len(), 3);
        match &servers[0] {
            McpServer::Stdio(server) => {
                assert_eq!(server.name, "local");
                assert_eq!(server.args, vec!["-y", "demo-mcp"]);
                assert_eq!(server.env.len(), 1);
                assert_eq!(server.env[0].name, "TOKEN");
            }
            other => panic!("应为 stdio：{other:?}"),
        }
        assert!(matches!(&servers[1], McpServer::Http(server) if server.url == "https://example.com/mcp"));
        assert!(matches!(&servers[2], McpServer::Sse(server) if server.headers.len() == 1));
    }

    #[test]
    fn 支持mcp容器并优先去重() {
        let config = json!({
            "mcpServers": {"a": {"command": "one"}},
            "mcp": {"a": {"command": "two"}, "b": {"command": "three"}}
        });
        let servers = mcp_servers_from_config(&config).unwrap();
        assert_eq!(servers.len(), 2);
        assert!(matches!(&servers[0], McpServer::Stdio(server) if server.command == PathBuf::from("one")));
        assert!(matches!(&servers[1], McpServer::Stdio(server) if server.command == PathBuf::from("three")));
    }

    #[test]
    fn 非法配置给出可读错误() {
        let bad = json!({"mcpServers": {"x": {"transport": "stdio"}}});
        let err = validate_mcp_config(&bad).unwrap_err();
        assert!(err.contains("缺少 command"), "{err}");

        let bad_shape = json!({"mcpServers": []});
        let err = validate_mcp_config(&bad_shape).unwrap_err();
        assert!(err.contains("必须是对象"), "{err}");

        let typo = json!({"mcp_servers": {}});
        let err = validate_mcp_config(&typo).unwrap_err();
        assert!(err.contains("mcpServers"), "{err}");
    }

    #[test]
    fn 空对象等价于没有server() {
        assert!(mcp_servers_from_config(&json!({})).unwrap().is_empty());
        assert!(validate_mcp_config(&json!({"mcpServers": {}})).is_ok());
    }
}
