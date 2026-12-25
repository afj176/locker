"""Probe the Desktop-owned loopback gateway with hostname verification."""
import collections
import http.client
from pathlib import Path
import socket
import ssl
import sys

base = Path(sys.argv[1])
ca = base / 'keys/operator.ingress/north/local-ca.pem'
tls = ssl.create_default_context(cafile=str(ca))

def get(secure):
    with socket.create_connection(('127.0.0.1', 28443 if secure else 28480), timeout=6) as conn:
        stream = tls.wrap_socket(conn, server_hostname='crew.localhost') if secure else conn
        with stream:
            stream.sendall(b'GET / HTTP/1.1\r\nHost: crew.localhost\r\nConnection: close\r\n\r\n')
            response = http.client.HTTPResponse(stream)
            response.begin()
            return response.read().decode().strip() if response.status == 200 else str(response.status)

if sys.argv[2] in ('original', 'rotated'):
    with socket.create_connection(('127.0.0.1', 28443), timeout=5) as conn:
        with tls.wrap_socket(conn, server_hostname='crew.localhost') as stream:
            serial = stream.getpeercert()['serialNumber']
    saved = base / 'original-serial'
    if sys.argv[2] == 'original':
        saved.write_text(serial)
    else:
        assert serial != saved.read_text()
        print('Verified a new leaf for crew.localhost')
elif sys.argv[2] == 'limit':
    results = [get(True) for _ in range(5)]
    assert '429' in results and results[0] == 'blue', results
    print('Rate limit', results)
else:
    n = int(sys.argv[2])
    results = collections.Counter(get(i % 2) for i in range(20))
    assert results == collections.Counter(blue=20-n, green=n), results
    print('HTTP and verified HTTPS', dict(results))
