"""A coordinator's private stdio connection to the real acpee test daemon."""
from contextlib import contextmanager
import json
import subprocess


class Client:
    def __init__(self, process):
        self.process = process
        self.sequence = 0

    def send(self, message):
        self.process.stdin.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
        self.process.stdin.flush()

    def request(self, method, params):
        self.sequence += 1
        self.send({"id": self.sequence, "method": method, "params": params})
        for line in self.process.stdout:
            response = json.loads(line)
            if response.get("id") == self.sequence:
                if "error" in response:
                    raise RuntimeError(f"{method} failed: {response['error']}")
                return response["result"]
        raise RuntimeError(f"acpee closed while waiting for {method}")

    def call(self, name, arguments):
        result = self.request("tools/call", {"name": name, "arguments": arguments})
        text = result["content"][0]["text"]
        if result.get("isError"):
            raise RuntimeError(f"{name} failed: {text}")
        return json.loads(text)

    def supports(self, name):
        return any(tool["name"] == name for tool in self.request("tools/list", {})["tools"])


@contextmanager
def connection(binary, state, client_name):
    with subprocess.Popen([binary, "--state-dir", state, "stdio"], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, text=True) as process:
        client = Client(process)
        client.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                      "clientInfo": {"name": client_name, "version": "0"}})
        client.send({"method": "notifications/initialized"})
        yield client
