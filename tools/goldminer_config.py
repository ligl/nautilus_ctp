"""Shared local Goldminer credentials configuration; no SDK access."""
import os
import re
import stat
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def config_path():
    return ROOT / "config/goldminer.local.toml"


def read_config(path):
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except OSError:
        raise ValueError(f"cannot open GM configuration as an owner-only regular file: {path}") from None
    try:
        st = os.fstat(fd)
        if (not stat.S_ISREG(st.st_mode) or st.st_uid != os.getuid()
                or st.st_mode & 0o077):
            raise ValueError(f"GM configuration must be an owner-only regular file: {path}")
        with os.fdopen(fd, "rb", closefd=False) as stream:
            try:
                settings = tomllib.load(stream)
            except (tomllib.TOMLDecodeError, UnicodeError):
                raise ValueError(f"invalid GM TOML: {path}") from None
    finally:
        os.close(fd)
    if set(settings) != {"serv_addr", "token"}:
        raise ValueError(f"expected serv_addr and token in {path}; run init-config")
    return settings


def validate_token(token):
    if not isinstance(token, str) or not token or any(c.isspace() or c == "\0" for c in token):
        raise ValueError("missing or malformed GM token")
    return token


def load_token(path=None):
    token = os.environ.get("GM_TOKEN")
    if token is None:
        path = config_path() if path is None else path
        if not path.exists():
            raise ValueError("configure GM token with init-config or set GM_TOKEN")
        token = read_config(path)["token"]
    return validate_token(token)


def parse_serv_addr(value):
    """Accept an explicit IPv4/DNS host and TCP port, not a URL."""
    if not isinstance(value, str):
        raise ValueError("GM service address must be host:port")
    match = re.fullmatch(r"([A-Za-z0-9][A-Za-z0-9.-]*):([0-9]{1,5})", value)
    if not match or not 1 <= int(match[2]) <= 65535:
        raise ValueError("GM service address must be host:port (port 1-65535)")
    return match[1], int(match[2])


def resolve_serv_addr(explicit=None, config=None):
    """CLI > environment > project-local configuration; no implicit localhost."""
    config = config_path() if config is None else config
    value = explicit if explicit is not None else os.environ.get("GM_SERV_ADDR")
    if value is None:
        if not config.is_file():
            raise ValueError("configure the Windows GM endpoint in config/goldminer.local.toml "
                             "or set GM_SERV_ADDR / --serv-addr")
        value = read_config(config)["serv_addr"]
    host, port = parse_serv_addr(value)
    return f"{host}:{port}"


def load_config(path):
    """Read and validate both fields for tools that explicitly select a file."""
    settings = read_config(path)
    host, port = parse_serv_addr(settings["serv_addr"])
    return {"serv_addr": f"{host}:{port}", "token": validate_token(settings["token"])}
