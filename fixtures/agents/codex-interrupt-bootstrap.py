"""One loopback-only WebSocket peer for the pinned Codex startup-error test."""

import base64
import hashlib
import json
import socket
import struct
import sys


def read_exact(reader, count):
    value = reader.read(count)
    if len(value) != count:
        raise EOFError("Codex closed its fixture WebSocket")
    return value


def read_frame(reader):
    flags, length = read_exact(reader, 2)
    if flags & 0x70 or not flags & 0x80 or not length & 0x80:
        raise ValueError("unsupported fixture WebSocket frame")
    length &= 0x7F
    if length == 126:
        length = struct.unpack("!H", read_exact(reader, 2))[0]
    elif length == 127:
        raise ValueError("Codex fixture frame exceeds its budget")
    mask = read_exact(reader, 4)
    data = read_exact(reader, length)
    return flags & 0x0F, bytes(value ^ mask[i % 4] for i, value in enumerate(data))


def send_frame(connection, opcode, data):
    size = len(data)
    prefix = bytes([size]) if size <= 125 else bytes([126]) + struct.pack("!H", size)
    connection.sendall(bytes([0x80 | opcode]) + prefix + data)


with socket.socket() as listener:
    listener.bind(("127.0.0.1", 0))
    listener.listen(1)
    listener.settimeout(12)
    print(listener.getsockname()[1], flush=True)
    connection, address = listener.accept()
    if address[0] != "127.0.0.1":
        raise ValueError("the bootstrap fixture requires a loopback client")
    with connection, connection.makefile("rb") as reader:
        connection.settimeout(12)
        headers = {}
        request = reader.readline(4096)
        if not request.startswith(b"GET "):
            raise ValueError("expected a Codex WebSocket upgrade request")
        for _ in range(32):
            line = reader.readline(4096)
            if line == b"\r\n":
                break
            name, value = line.split(b":", 1)
            headers[name.lower()] = value.strip()
        else:
            raise ValueError("oversized Codex fixture WebSocket upgrade")
        key = headers[b"sec-websocket-key"]
        if len(base64.b64decode(key, validate=True)) != 16:
            raise ValueError("invalid fixture WebSocket key")
        accepted = base64.b64encode(hashlib.sha1(key + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11").digest())
        connection.sendall(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            b"Sec-WebSocket-Accept: " + accepted + b"\r\n\r\n"
        )
        for _ in range(64):
            try:
                opcode, payload = read_frame(reader)
            except EOFError:
                break
            if opcode == 8:
                send_frame(connection, 8, payload)
                break
            if opcode == 9:
                send_frame(connection, 10, payload)
                continue
            if opcode != 1:
                raise ValueError("expected a Codex JSON RPC text frame")
            message = json.loads(payload)
            method = message["method"]
            if "id" not in message:
                continue
            response = {"id": message["id"]}
            if method == "account/read":
                response["error"] = {"code": -32603, "message": "workspace routing discovery timed out"}
            else:
                response["result"] = {
                    "userAgent": "cate-fixture", "platformFamily": "unix", "platformOs": "macos",
                    "codexHome": sys.argv[1],
                } if method == "initialize" else {}
            send_frame(connection, 1, json.dumps(response).encode())
            print(method, flush=True)
