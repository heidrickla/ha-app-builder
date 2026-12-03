"""`app/fetch`: Home Assistant fetches one allowed host on the app's behalf."""

from __future__ import annotations

import base64
import ipaddress
import socket
from collections.abc import Collection
from typing import Any, Final, override
from urllib.parse import urljoin, urlsplit

import aiohttp
from aiohttp.abc import AbstractResolver, ResolveResult
from homeassistant.core import HomeAssistant
from homeassistant.util.ssl import get_default_context

from .errors import (
    FETCH_FAILED,
    FETCH_TIMEOUT,
    HOST_NOT_ALLOWED,
    TOO_LARGE,
    AppError,
)

MAX_BODY: Final = 64 * 1024
MAX_RESPONSE: Final = 1024 * 1024
MAX_REDIRECTS: Final = 3
TIMEOUT: Final = aiohttp.ClientTimeout(total=10)
FORWARDED_HEADERS: Final = ("accept", "accept-language", "content-type")
REDIRECT_STATUSES: Final = (301, 302, 303, 307, 308)


_SITE_LOCAL: Final = ipaddress.ip_network("fec0::/10")  # deprecated site-local


def _embedded_v4(ip: ipaddress.IPv6Address) -> list[ipaddress.IPv4Address]:
    """Every IPv4 address an IPv6 one can carry, by any of the embedding schemes."""
    value = int(ip)
    low = ipaddress.IPv4Address(value & 0xFFFFFFFF)
    found: list[ipaddress.IPv4Address] = []
    if value >> 32 == 0:  # ::/96, IPv4-compatible
        found.append(low)
    if value >> 32 == 0xFFFF:  # ::ffff:0:0/96, IPv4-mapped
        found.append(low)
    if value >> 32 == 0xFFFF << 16:  # ::ffff:0:0:0/96, IPv4-translated (SIIT)
        found.append(low)
    if ip in ipaddress.ip_network("64:ff9b::/96"):  # NAT64
        found.append(low)
    if ip.sixtofour is not None:  # 2002::/16
        found.append(ip.sixtofour)
    if ip.teredo is not None:  # 2001::/32: the server and the obfuscated client
        found.extend(ip.teredo)
    if value >> 32 & 0xFFFFFFFF in (0x00005EFE, 0x02005EFE):  # ISATAP
        found.append(low)
    return found


def public_address(address: str) -> bool:
    """Whether an address is a public unicast one.

    Loopback, link-local, private, CGNAT, multicast, unspecified and reserved ranges
    are not, nor is an IPv6 address that embeds one by any scheme (IPv4-compatible,
    IPv4-mapped, IPv4-translated, NAT64, 6to4, Teredo, ISATAP).
    """
    try:
        ip = ipaddress.ip_address(address.split("%")[0])
    except ValueError:
        return False
    if isinstance(ip, ipaddress.IPv6Address) and ip in _SITE_LOCAL:
        return False
    if isinstance(ip, ipaddress.IPv6Address) and not all(
        public_address(str(v4)) for v4 in _embedded_v4(ip)
    ):
        return False
    return ip.is_global and not ip.is_multicast


class NonPublicAddress(OSError):
    """A host resolved to an address that is not public."""


class PublicResolver(AbstractResolver):
    """Resolves through another resolver and refuses any non-public answer.

    It runs for every connection the session makes, a redirect's included, so
    what is checked is what is connected to.
    """

    def __init__(self, inner: AbstractResolver | None = None) -> None:
        self._inner = inner or aiohttp.DefaultResolver()

    @override
    async def resolve(
        self, host: str, port: int = 0, family: socket.AddressFamily = socket.AF_INET
    ) -> list[ResolveResult]:
        found = await self._inner.resolve(host, port, family)
        if not found or not all(public_address(r["host"]) for r in found):
            raise NonPublicAddress(f"`{host}` resolves to a non-public address")
        return found

    @override
    async def close(self) -> None:
        await self._inner.close()


def default_resolver() -> AbstractResolver:
    """The system's resolver, which the fetch session asks through `PublicResolver`."""
    return aiohttp.DefaultResolver()


def create_session(
    hass: HomeAssistant, resolver: AbstractResolver | None = None
) -> aiohttp.ClientSession:
    """The session fetches use: no cookies, public addresses only, its own connector."""
    connector = aiohttp.TCPConnector(
        resolver=PublicResolver(resolver),
        ssl=get_default_context(),
        use_dns_cache=False,
    )
    return aiohttp.ClientSession(
        connector=connector, cookie_jar=aiohttp.DummyCookieJar()
    )


def _looks_like_address(host: str) -> bool:
    """An IP literal, or a name whose last label could be read as a number.

    `0x7f.0.0.1` and `127.1` are not IP literals to `ipaddress` but resolve to
    loopback through the system resolver.
    """
    try:
        ipaddress.ip_address(host.strip("[]"))
    except ValueError:
        pass
    else:
        return True
    last = host.rsplit(".", 1)[-1]
    return last.isdigit() or last.startswith("0x")


def allowed_host(url: str, internet: Collection[str]) -> str:
    """The URL's host when it is one of `internet` over https; else host_not_allowed."""
    try:
        parts = urlsplit(url)
        host = (parts.hostname or "").lower()
    except ValueError as err:
        raise AppError(HOST_NOT_ALLOWED, "the URL is not valid") from err
    if parts.scheme != "https" or not host:
        raise AppError(HOST_NOT_ALLOWED, "only https URLs are fetched")
    if parts.username or parts.password:
        raise AppError(HOST_NOT_ALLOWED, "a URL carries no credentials")
    try:
        port = parts.port
    except ValueError as err:
        raise AppError(HOST_NOT_ALLOWED, "the port is not valid") from err
    if port not in (None, 443):
        raise AppError(HOST_NOT_ALLOWED, "only the default https port is used")
    if _looks_like_address(host):
        raise AppError(HOST_NOT_ALLOWED, "an IP address is not a host")
    if host not in internet:
        raise AppError(HOST_NOT_ALLOWED, f"`{host}` is not in the app's internet list")
    return host


async def _read_limited(response: aiohttp.ClientResponse) -> tuple[bytes, bool]:
    """At most MAX_RESPONSE bytes, and whether more followed."""
    content = response.content
    data = await content.read(MAX_RESPONSE + 1)
    while len(data) <= MAX_RESPONSE:
        chunk = await content.read(MAX_RESPONSE + 1 - len(data))
        if not chunk:
            break
        data += chunk
    return data[:MAX_RESPONSE], len(data) > MAX_RESPONSE


async def async_fetch(
    session: aiohttp.ClientSession,
    internet: Collection[str],
    url: str,
    method: str,
    headers: dict[str, str],
    body: str | None,
) -> dict[str, Any]:
    """Make the request under the rules of architecture section 5, on the cookie-less session."""
    payload = body.encode() if body is not None else None
    if payload is not None and len(payload) > MAX_BODY:
        raise AppError(TOO_LARGE, "the request body is over 64 KiB")
    host = allowed_host(url, internet)
    sent = {k: v for k, v in headers.items() if k.lower() in FORWARDED_HEADERS}
    current = url
    verb = method
    try:
        for _ in range(MAX_REDIRECTS + 1):
            async with session.request(
                verb,
                current,
                headers=sent,
                data=payload if verb == "POST" else None,
                allow_redirects=False,
                timeout=TIMEOUT,
            ) as response:
                if response.status in REDIRECT_STATUSES and (
                    location := response.headers.get("Location")
                ):
                    try:
                        current = urljoin(current, location)
                    except ValueError as err:
                        raise AppError(
                            HOST_NOT_ALLOWED, "a redirect names an invalid URL"
                        ) from err
                    if allowed_host(current, internet) != host:
                        raise AppError(HOST_NOT_ALLOWED, "a redirect left the host")
                    if response.status in (301, 302, 303):
                        verb, payload = "GET", None
                    continue
                data, truncated = await _read_limited(response)
                content_type = response.headers.get("Content-Type", "")
                mime = content_type.split(";", 1)[0].strip().lower()
                if mime.startswith("text/") or mime == "application/json":
                    text, encoding = data.decode("utf-8", errors="replace"), "text"
                else:
                    text, encoding = base64.b64encode(data).decode("ascii"), "base64"
                return {
                    "status": response.status,
                    "content_type": content_type,
                    "body": text,
                    "encoding": encoding,
                    "truncated": truncated,
                }
    except TimeoutError as err:
        raise AppError(
            FETCH_TIMEOUT, "the host did not answer within 10 seconds"
        ) from err
    except aiohttp.ClientConnectorError as err:
        if isinstance(err.os_error, NonPublicAddress):
            raise AppError(
                HOST_NOT_ALLOWED, "the host resolves to a non-public address"
            ) from err
        raise AppError(
            FETCH_FAILED, f"the request failed: {type(err).__name__}"
        ) from err
    except aiohttp.ClientError as err:
        raise AppError(
            FETCH_FAILED, f"the request failed: {type(err).__name__}"
        ) from err
    raise AppError(HOST_NOT_ALLOWED, "too many redirects")
