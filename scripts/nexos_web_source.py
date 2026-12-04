"""Read a public, operator-authorized HTTPS source without forwarding chat data."""
import http.client
import ipaddress
import re
import socket
import ssl
from html.parser import HTMLParser
from urllib.parse import urlsplit


class VisibleText(HTMLParser):
    def __init__(self):
        super().__init__()
        self.parts = []
        self.hidden = set()

    def handle_starttag(self, tag, attrs):
        if tag in {"head", "script", "style", "noscript", "template"}:
            self.hidden.add(tag)

    def handle_endtag(self, tag):
        self.hidden.discard(tag)

    def handle_data(self, data):
        if not self.hidden:
            self.parts.append(data)


def read_web_source(url, allowed_hosts):
    parts = urlsplit(url)
    host = parts.hostname
    if (
        parts.scheme != "https" or host not in allowed_hosts
        or parts.username is not None or parts.password is not None
        or parts.port not in (443, None) or parts.query or parts.fragment
        or not re.fullmatch(r"[a-z0-9.-]+", host or "")
        or not re.fullmatch(r"/[a-zA-Z0-9._~/%+@-]*", parts.path or "/")
    ):
        raise ValueError("web_source_not_allowed")

    addresses = socket.getaddrinfo(host, 443, type=socket.SOCK_STREAM)
    if not addresses or any(not ipaddress.ip_address(a[4][0]).is_global for a in addresses):
        raise ValueError("web_source_not_allowed")
    # Use the vetted IP directly while verifying TLS against the original host.
    family, kind, protocol, _, address = addresses[0]
    with socket.socket(family, kind, protocol) as raw:
        raw.settimeout(4)
        raw.connect(address)
        with ssl.create_default_context().wrap_socket(raw, server_hostname=host) as stream:
            connection = http.client.HTTPConnection(host, timeout=4)
            connection.sock = stream
            connection.request("GET", parts.path or "/", headers={
                "User-Agent": "NexOS-Control/1.0", "Accept": "text/plain, text/html",
            })
            with connection.getresponse() as response:
                content_type = response.headers.get_content_type()
                if response.status != 200 or content_type not in {"text/plain", "text/html"}:
                    raise ValueError("web_source_unavailable")
                raw_text = response.read(64 * 1024).decode("utf-8", errors="replace")
    if content_type == "text/html":
        parser = VisibleText()
        parser.feed(raw_text)
        raw_text = " ".join(parser.parts)
    return " ".join(raw_text.split())[:3500]
