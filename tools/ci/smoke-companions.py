"""Run the unpacked companions against the unpacked editor and its Lisp."""
import json
import os
from pathlib import Path
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'crates/romacs-vm-gui/harness'))
from romacs_mcp_client import RomacsMcp  # noqa: E402


def check_attachment(prefix, runtime):
    source = prefix / 'NOTICE'
    report = subprocess.check_output([prefix / 'bin/romacs-attach-tool', 'prepare', source,
                                      '--into', runtime / 'attachments', '--text'])
    if Path(json.loads(report)['path']).read_bytes() != source.read_bytes():
        raise SystemExit('smoke-release: attachment content changed')


def check_relay(binary, socket):
    hello = {'jsonrpc': '2.0', 'id': 1, 'method': 'agents/hello',
             'params': {'protocol': 'romacs-agents', 'version': [1, 0]}}
    with subprocess.Popen([binary, 'stdio', '--service', socket], text=True,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as relay:
        relay.stdin.write(json.dumps(hello) + '\n')
        relay.stdin.flush()
        reply = json.loads(relay.stdout.readline())
        if reply.get('id') != 1 or reply['result']['identity']['via'] != 'ssh':
            raise SystemExit(f'smoke-release: unexpected agents/hello reply {reply}')
    if relay.returncode:
        raise SystemExit(f'smoke-release: relay exited {relay.returncode}')


def check_services(bin_dir, runtime):
    serve = """(progn
      (require 'romacs-mcp)
      (require 'romacs-agent-service)
      (romacs-agent-service-start (expand-file-name "service.sock" (getenv "XDG_RUNTIME_DIR")))
      (romacs-mcp-start (expand-file-name "mcp.sock" (getenv "XDG_RUNTIME_DIR")))
      (while t (accept-process-output nil 1)))"""
    socket = runtime / 'mcp.sock'
    with subprocess.Popen([bin_dir / 'romacs', '-Q', '--batch', '--eval', serve]) as editor:
        try:
            deadline = time.monotonic() + 60
            while not socket.is_socket():
                if editor.poll() is not None or time.monotonic() >= deadline:
                    raise SystemExit('smoke-release: MCP listener did not start')
                time.sleep(0.05)
            with RomacsMcp.connect(socket, bin_dir / 'romacs-mcp') as client:
                if 'romacs_identity' not in client.tools() or not client.identity():
                    raise SystemExit('smoke-release: MCP identity unavailable')
            check_relay(bin_dir / 'romacs-relay', runtime / 'service-relay.sock')
        finally:
            editor.terminate()
            try:
                editor.wait(timeout=5)
            except subprocess.TimeoutExpired:
                editor.kill()


if __name__ == '__main__':
    prefix = Path(sys.argv[1])
    runtime = Path(os.environ['XDG_RUNTIME_DIR'])
    check_attachment(prefix, runtime)
    check_services(prefix / 'bin', runtime)
    print('smoke-release: attachment copy, MCP identity and agent relay handshake passed')
