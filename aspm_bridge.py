"""Local WebSocket server that the ASPM Bridge Chrome extension connects to.

Standard library only. The extension's service worker connects to
ws://127.0.0.1:<port>; the app pushes "run" requests down that socket and the
extension streams back progress and the final result.
"""
import base64
import hashlib
import json
import socket
import struct
import threading
import time

BRIDGE_PORT = 47821  # must match PORT in chrome-extension/background.js
WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
PING_INTERVAL = 20  # seconds; keeps the extension's service worker awake


class BridgeClient:
    """One connected Chrome profile."""

    def __init__(self, sock, client_id):
        self.sock = sock
        self.id = client_id
        self.script_ids = set()   # Apps Script projects open in this Chrome's tabs
        self.last_focus = 0.0     # when one of this Chrome's windows was last focused
        self.connected_at = time.time()
        self._lock = threading.Lock()

    def send(self, obj):
        data = json.dumps(obj).encode("utf-8")
        size = len(data)
        if size < 126:
            header = struct.pack("!BB", 0x81, size)
        elif size < 65536:
            header = struct.pack("!BBH", 0x81, 126, size)
        else:
            header = struct.pack("!BBQ", 0x81, 127, size)
        with self._lock:
            self.sock.sendall(header + data)

    def _send_frame(self, opcode, payload=b""):
        with self._lock:
            self.sock.sendall(struct.pack("!BB", 0x80 | opcode, len(payload)) + payload)


class BridgeServer:
    def __init__(self, port=BRIDGE_PORT, on_message=None, on_clients_changed=None):
        self.port = port
        self.on_message = on_message or (lambda client, msg: None)
        self.on_clients_changed = on_clients_changed or (lambda clients: None)
        self.clients = {}
        self._next_id = 1
        self._lock = threading.Lock()
        self._server = None
        self._running = False

    def start(self):
        """Raises OSError if the port is already taken."""
        server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        server.bind(("127.0.0.1", self.port))
        server.listen(5)
        self._server = server
        self._running = True
        threading.Thread(target=self._accept_loop, daemon=True).start()
        threading.Thread(target=self._ping_loop, daemon=True).start()

    def stop(self):
        self._running = False
        if self._server:
            self._server.close()
        for client in list(self.clients.values()):
            try:
                client.sock.close()
            except OSError:
                pass

    def connected(self):
        with self._lock:
            return list(self.clients.values())

    def pick_client(self, script_id):
        """Prefer a Chrome that already has the project open, else the most recently focused one."""
        clients = self.connected()
        if not clients:
            return None
        with_tab = [c for c in clients if script_id in c.script_ids]
        pool = with_tab or clients
        return max(pool, key=lambda c: (c.last_focus, c.connected_at))

    # --- internals ---------------------------------------------------------

    def _accept_loop(self):
        while self._running:
            try:
                sock, _ = self._server.accept()
            except OSError:
                break
            threading.Thread(target=self._serve, args=(sock,), daemon=True).start()

    def _ping_loop(self):
        while self._running:
            time.sleep(PING_INTERVAL)
            for client in self.connected():
                try:
                    client.send({"type": "ping"})
                except OSError:
                    pass

    def _serve(self, sock):
        try:
            if not self._handshake(sock):
                sock.close()
                return
        except (OSError, ValueError):
            sock.close()
            return

        with self._lock:
            client = BridgeClient(sock, self._next_id)
            self._next_id += 1
            self.clients[client.id] = client
        self.on_clients_changed(self.connected())
        try:
            self._read_loop(client)
        except (OSError, ConnectionError, ValueError):
            pass
        finally:
            with self._lock:
                self.clients.pop(client.id, None)
            try:
                sock.close()
            except OSError:
                pass
            self.on_clients_changed(self.connected())

    def _handshake(self, sock):
        sock.settimeout(5)
        request = b""
        while b"\r\n\r\n" not in request:
            chunk = sock.recv(1024)
            if not chunk or len(request) > 8192:
                return False
            request += chunk
        lines = request.split(b"\r\n\r\n")[0].decode("latin-1").split("\r\n")
        headers = {}
        for line in lines[1:]:
            name, _, value = line.partition(":")
            headers[name.strip().lower()] = value.strip()

        # Browsers always send Origin and web pages can't fake it, so only the
        # extension (not any website open in the browser) can talk to the app.
        origin = headers.get("origin", "")
        key = headers.get("sec-websocket-key")
        if lines[0].startswith("GET ") and headers.get("upgrade", "").lower() != "websocket":
            # Plain request: the extension checks the app is running before opening the socket
            sock.sendall(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            return False
        if not lines[0].startswith("GET ") or not key or not origin.startswith("chrome-extension://"):
            sock.sendall(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            return False

        accept = base64.b64encode(hashlib.sha1((key + WS_GUID).encode()).digest()).decode()
        sock.sendall(("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                      f"Sec-WebSocket-Accept: {accept}\r\n\r\n").encode())
        sock.settimeout(None)
        return True

    def _recv_exact(self, sock, size):
        data = b""
        while len(data) < size:
            chunk = sock.recv(size - len(data))
            if not chunk:
                raise ConnectionError("connection closed")
            data += chunk
        return data

    def _read_loop(self, client):
        sock = client.sock
        message = b""
        while True:
            b1, b2 = self._recv_exact(sock, 2)
            fin, opcode = b1 & 0x80, b1 & 0x0F
            masked, size = b2 & 0x80, b2 & 0x7F
            if size == 126:
                size = struct.unpack("!H", self._recv_exact(sock, 2))[0]
            elif size == 127:
                size = struct.unpack("!Q", self._recv_exact(sock, 8))[0]
            if not masked or size > 16 * 1024 * 1024:
                raise ValueError("invalid frame")  # clients must mask; refuse huge frames
            mask = self._recv_exact(sock, 4)
            payload = bytes(b ^ mask[i % 4] for i, b in enumerate(self._recv_exact(sock, size)))

            if opcode == 0x8:      # close
                client._send_frame(0x8)
                return
            if opcode == 0x9:      # ping
                client._send_frame(0xA, payload[:125])
                continue
            if opcode == 0xA:      # pong
                continue
            message += payload     # text (0x1) or continuation (0x0)
            if not fin:
                continue
            raw, message = message, b""
            try:
                msg = json.loads(raw.decode("utf-8"))
            except ValueError:
                continue
            self._handle(client, msg)

    def _handle(self, client, msg):
        kind = msg.get("type")
        if kind in ("hello", "tabs"):
            client.script_ids = set(msg.get("scriptIds") or [])
            client.last_focus = max(client.last_focus, (msg.get("focusedAt") or 0) / 1000)
            return
        if kind == "focus":
            client.last_focus = (msg.get("at") or 0) / 1000
            return
        if kind == "pong":
            return
        self.on_message(client, msg)
