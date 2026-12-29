"""The HTTPS servers HTTPSTEST talks to in the emulator.

    python tools/tlstest/serve.py            (xtask run starts and stops it)

QEMU's user network puts the host at 10.0.2.2, so these listen on the
host's loopback and the guest reaches them there. Each serves TLS 1.3
with a chain from tools/tlstest/mkpki.py and answers any request with
one line naming itself:

  47443  good.muninn.test     RSA leaf and intermediate under the test root
  47444  ec.muninn.test       ECDSA leaf and intermediate under the test root
  47445  expired.muninn.test  expired three days ago
  47446  untrusted.muninn.test  under a root no store has
  47447  a relay to 47443 that changes one byte of the first encrypted
         record the server sends after the client's Finished - which the
         client must refuse to read

The ports are held by one of these at a time. Another worktree's suite
may be running, with certificates of its own, and this one waits for it
to end; "listening" on standard output says that they are held.

It stops by itself after an hour, so a run that is killed does not
leave it listening. What it saw goes to target/tlstest/serve.log.
"""
import os
import socket
import ssl
import sys
import threading
import time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
DIR = os.path.join(ROOT, "target", "tlstest")
LOG = open(os.path.join(DIR, "serve.log"), "a", buffering=1)


def log(text):
    LOG.write("%s %s\n" % (time.strftime("%H:%M:%S"), text))


def listener(port):
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    # On Windows SO_REUSEADDR lets a second program listen on a port the
    # first still has, and either may be given the caller. Elsewhere it
    # only passes over connections that are closing.
    if hasattr(socket, "SO_EXCLUSIVEADDRUSE"):
        s.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
    else:
        s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    try:
        s.bind(("127.0.0.1", port))
        s.listen(16)
    except OSError:
        s.close()
        raise
    return s


def all_listeners(ports, patience):
    """A listener for each port, or none: held all together or not at all."""
    end = time.time() + patience
    told = False
    while True:
        held = []
        try:
            for port in ports:
                held.append(listener(port))
            return held
        except OSError:
            for s in held:
                s.close()
            if time.time() > end:
                raise
            if not told:
                print("waiting for another suite's HTTPS servers to stop", flush=True)
                told = True
            time.sleep(1)


def serve_tls(s, label):
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.minimum_version = ssl.TLSVersion.TLSv1_3
    context.load_cert_chain(os.path.join(DIR, label + ".chain.pem"), os.path.join(DIR, label + ".key.pem"))
    body = ("muninn https test: %s\n" % label).encode()

    def one(conn, peer):
        try:
            conn.settimeout(20)
            with context.wrap_socket(conn, server_side=True) as t:
                request = b""
                while b"\r\n\r\n" not in request and len(request) < 8192:
                    chunk = t.recv(4096)
                    if not chunk:
                        break
                    request += chunk
                t.sendall(b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\nContent-Length: %d\r\n"
                          b"Connection: close\r\n\r\n" % len(body) + body)
                log("%s: %s served %s" % (label, peer, request.split(b"\r\n")[0][:80]))
        except Exception as e:
            log("%s: %s ended: %s" % (label, peer, e))

    while True:
        conn, peer = s.accept()
        threading.Thread(target=one, args=(conn, peer), daemon=True).start()


def records(buffer):
    """Whole TLS records at the front of a buffer, and what is left."""
    out = []
    while len(buffer) >= 5:
        n = 5 + int.from_bytes(buffer[3:5], "big")
        if len(buffer) < n:
            break
        out.append(buffer[:n])
        buffer = buffer[n:]
    return out, buffer


def serve_tamper(s, target):
    def one(client, peer):
        try:
            server = socket.create_connection(("127.0.0.1", target), timeout=20)
            state = {"client_records": 0, "done": False}

            def upstream():
                pending = b""
                try:
                    while True:
                        data = client.recv(65536)
                        if not data:
                            server.shutdown(socket.SHUT_WR)
                            return
                        whole, pending = records(pending + data)
                        # ChangeCipherSpec, which some clients send for
                        # middleboxes' sake, is not counted.
                        state["client_records"] += sum(1 for r in whole if r[0] != 20)
                        server.sendall(b"".join(whole))
                except OSError:
                    pass

            reader = threading.Thread(target=upstream, daemon=True)
            reader.start()
            pending = b""
            while True:
                data = server.recv(65536)
                if not data:
                    break
                whole, pending = records(pending + data)
                out = []
                for r in whole:
                    # After the client's hello and its Finished, the first
                    # encrypted record the server sends has one byte of its
                    # ciphertext changed.
                    if not state["done"] and state["client_records"] >= 2 and r[0] == 23 and len(r) > 30:
                        r = bytearray(r)
                        r[len(r) // 2] ^= 0x01
                        r = bytes(r)
                        state["done"] = True
                        log("tamper: %s changed a byte of a %d-byte record" % (peer, len(r)))
                    out.append(r)
                client.sendall(b"".join(out))
            # The server is done. Finish the client's side gracefully - FIN
            # after everything already sent - and let the reader see the
            # client hang up before the socket goes. Closing it under a
            # thread still reading it can reset the connection, and a reset
            # may discard records still on their way to the guest - the
            # changed one among them, which is the record this test is about.
            client.shutdown(socket.SHUT_WR)
            reader.join(10)
        except Exception as e:
            log("tamper: %s ended: %s" % (peer, e))
        finally:
            client.close()

    while True:
        conn, peer = s.accept()
        threading.Thread(target=one, args=(conn, peer), daemon=True).start()


def main():
    log("starting, pid %d" % os.getpid())
    try:
        held = all_listeners((47443, 47444, 47445, 47446, 47447), 600)
    except OSError as e:
        log("could not listen: %s" % e)
        print("the HTTPS servers could not listen: %s" % e, flush=True)
        sys.exit(1)
    for s, label in zip(held, ("good", "ec", "expired", "untrusted")):
        threading.Thread(target=serve_tls, args=(s, label), daemon=True).start()
    threading.Thread(target=serve_tamper, args=(held[4], 47443), daemon=True).start()
    print("listening", flush=True)
    time.sleep(int(os.environ.get("MUNINN_SERVE_SECONDS", "3600")))
    log("an hour is up - stopping")


if __name__ == "__main__":
    main()
