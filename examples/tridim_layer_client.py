#!/usr/bin/env python3
"""Minimal Python client for Tridim's 3D layer API.

The wire format is a big-endian u32 length followed by UTF-8 JSON. This script
uses only the standard library; it demonstrates that no Rust-specific runtime
or GPU API is required to submit a 3D layer.

Usage (start the server first; it prints the socket path it bound):
  ./target/release/tridim --config contrib/tridim.kdl run --socket /tmp/tridim.sock --demo-windows 1 &
  python3 examples/tridim_layer_client.py /tmp/tridim.sock

--probe-layers synthesises one tap per created layer, so focus/touch events
arrive immediately; without it only `layer_updated` acknowledgements are seen.

Environment:
  TRIDIM_DEMO_SECONDS  how long to rotate the cube (default 8)
"""
from __future__ import annotations

import json
import math
import os
import socket
import struct
import sys
import time

MAX_FRAME = 16 * 1024 * 1024


def send(sock: socket.socket, message: dict) -> None:
    payload = json.dumps(message, separators=(",", ":")).encode("utf-8")
    if len(payload) > MAX_FRAME:
        raise ValueError("frame too large")
    sock.sendall(struct.pack(">I", len(payload)) + payload)


def recv_exact(sock: socket.socket, n: int) -> bytes:
    out = b""
    while len(out) < n:
        chunk = sock.recv(n - len(out))
        if not chunk:
            raise EOFError("server closed")
        out += chunk
    return out


def recv(sock: socket.socket) -> dict:
    (length,) = struct.unpack(">I", recv_exact(sock, 4))
    if length > MAX_FRAME:
        raise ValueError("frame too large")
    return json.loads(recv_exact(sock, length))


def cube_scene() -> dict:
    return {
        "nodes": [
            {
                "name": "py-cube",
                "transform": {
                    "translation": [0.0, 0.0, 0.0],
                    "rotation": [0.0, 0.0, 0.0, 1.0],
                    "scale": [1.0, 1.0, 1.0],
                },
                "content": {
                    "type": "mesh",
                    "geometry": {"type": "box", "half_extents": [0.25, 0.25, 0.25]},
                    "material": {
                        "type": "pbr",
                        "base_color": {"r": 0.95, "g": 0.55, "b": 0.15, "a": 1.0},
                        "metallic": 0.1,
                        "roughness": 0.35,
                        "emissive": {"r": 0.0, "g": 0.0, "b": 0.0, "a": 1.0},
                        "double_sided": False,
                        "base_color_texture": None,
                    },
                },
                "children": [],
                "visible": True,
            }
        ],
        "camera": None,
        "environment": None,
        "assets": [],
    }


def declaration() -> dict:
    return {
        "name": "python-orbit",
        "content": {"type": "scene", **cube_scene()},
        "transform": {
            "position": [0.0, 1.35, -0.1],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "anchor": [0.5, 0.5],
            "billboard": "cylindrical",
            "scale_with_camera": False,
        },
        "input": {
            "pointer": True,
            "touch": True,
            "hover": True,
            "gesture": True,
            "keyboard": False,
            "text_input": False,
            "drag_and_drop": False,
            "pointer_lock": False,
        },
        "flags": {
            "overlay": False,
            "fullscreen": False,
            "pointer_lock": False,
            "wants_keyboard": False,
        },
        "world_size": [0.8, 0.8, 0.8],
        "bounds_hint": None,
        "z_priority": 0,
        "opacity": 1.0,
        "visible": True,
        "interactive": True,
    }


def main() -> int:
    path = sys.argv[1] if len(sys.argv) > 1 else "/tmp/tridim.sock"
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(5)
    sock.connect(path)
    sock.settimeout(0.2)
    send(
        sock,
        {
            "type": "hello",
            "client_name": "python-layer-client",
            "client_version": "1.0",
            "protocol": {"major": 1, "minor": 0},
            "capabilities": [
                "scene_description",
                "touch",
                "gesture",
                "hover",
                "camera_pose",
            ],
            "instance_key": "python-demo",
        },
    )
    welcome = recv(sock)
    print("welcome:", welcome.get("server_name"), welcome.get("protocol"))
    send(sock, {"type": "create_layer", "request_id": 1, "declaration": declaration()})
    created = recv(sock)
    print("created:", created)
    layer = created["layer"]
    seconds = float(os.environ.get("TRIDIM_DEMO_SECONDS", "8"))
    start = time.time()
    while time.time() - start < seconds:
        # Rotate the cube via the server-owned transform (the compositor owns
        # placement, the client owns local content).
        angle = (time.time() - start) * 0.8
        send(
            sock,
            {
                "type": "set_transform",
                "layer": layer,
                "transform": {
                    "position": [0.0, 1.35, -0.1],
                    "rotation": [0.0, math.sin(angle / 2), 0.0, math.cos(angle / 2)],
                    "scale": [1.0, 1.0, 1.0],
                    "anchor": [0.5, 0.5],
                    "billboard": "cylindrical",
                    "scale_with_camera": False,
                },
            },
        )
        try:
            msg = recv(sock)
        except socket.timeout:
            continue
        kind = msg.get("event", {}).get("type", msg.get("type"))
        if kind == "layer_updated":
            continue  # transform acknowledgements; too noisy to print
        print("event:", kind, msg.get("event", msg.get("layer", "")))
        if msg.get("type") == "error":
            print("server error:", msg)
            break
    send(sock, {"type": "destroy_layer", "layer": layer})
    time.sleep(0.1)
    sock.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
