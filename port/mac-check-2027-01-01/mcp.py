"""One MCP tool call (or `list`) through the release app's stdio bridge: mcp.py <app> <project> <tool> [json arguments]."""
import json, subprocess, sys

app, project, tool = sys.argv[1:4]
arguments = json.loads(sys.argv[4]) if len(sys.argv) > 4 else {}
messages = [
    {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "check", "version": "1"}}},
    {"jsonrpc": "2.0", "method": "notifications/initialized"},
    {"jsonrpc": "2.0", "id": 2, "method": "tools/list"} if tool == "list"
    else {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": tool, "arguments": arguments}},
]
p = subprocess.Popen([app, "--mcp-stdio", "--project", project], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
def send(m):
    p.stdin.write(json.dumps(m) + "\n")
    p.stdin.flush()
send(messages[0])
for line in p.stdout:
    answer = json.loads(line)
    if answer.get("id") == 1:
        send(messages[1])
        send(messages[2])
    if answer.get("id") == 2:
        result = answer.get("result", answer)
        if tool == "list":
            print([t["name"] for t in result["tools"]])
        else:
            print("\n".join(c.get("text", "") for c in result.get("content", [])) or json.dumps(result))
        break
p.stdin.close()
p.wait(10)
