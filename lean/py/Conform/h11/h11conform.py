"""Drivers for the differential check of the translated h11 against CPython.

Each driver returns plain data (None, bool, int, str, bytes, tuple, list), so a run of the Lean
translation and a run of CPython can be compared value for value. The drivers are translated
together with h11, so they are part of what is checked, and kept thin.
"""
from h11._connection import NEED_DATA, PAUSED, Connection
from h11._events import ConnectionClosed, Data, EndOfMessage, Request, Response
from h11._headers import get_comma_header, normalize_and_validate, set_comma_header
from h11._readers import (
    ChunkedReader,
    ContentLengthReader,
    maybe_read_from_IDLE_client,
    maybe_read_from_SEND_RESPONSE_server,
)
from h11._receivebuffer import ReceiveBuffer
from h11._state import (
    _SWITCH_CONNECT,
    _SWITCH_UPGRADE,
    CLIENT,
    DONE,
    ERROR,
    IDLE,
    SERVER,
    ConnectionState,
)
from h11._util import bytesify
from h11._writers import ChunkedWriter, ContentLengthWriter, write_any_response

NAMES = {
    "CLIENT": CLIENT,
    "SERVER": SERVER,
    "_SWITCH_UPGRADE": _SWITCH_UPGRADE,
    "_SWITCH_CONNECT": _SWITCH_CONNECT,
}
EVENTS = {
    "Request": Request,
    "Response": Response,
    "Data": Data,
    "EndOfMessage": EndOfMessage,
    "ConnectionClosed": ConnectionClosed,
}


def _err(e):
    return ("raise", type(e).__name__, str(e))


def bytesify_case(x):
    try:
        return ("ok", bytesify(x))
    except Exception as e:
        return _err(e)


def headers(items, parsed):
    try:
        h = normalize_and_validate(items, _parsed=parsed)
    except Exception as e:
        return _err(e)
    return (
        "ok",
        repr(h),
        h.raw_items(),
        list(h),
        get_comma_header(h, b"connection"),
        get_comma_header(h, b"transfer-encoding"),
        len(h),
        bool(h),
    )


def comma(items, name, new_values):
    try:
        h = normalize_and_validate(items)
        before = get_comma_header(h, name)
        h2 = set_comma_header(h, name, new_values)
        return ("ok", before, h2.raw_items(), get_comma_header(h2, name))
    except Exception as e:
        return _err(e)


def chunked_write(chunks, trailers):
    out = []
    w = ChunkedWriter()
    try:
        for c in chunks:
            w(Data(data=c), out.append)
        w(EndOfMessage(headers=trailers), out.append)
    except Exception as e:
        return (_err(e), out)
    return ("ok", out)


def length_write(length, chunks, trailers):
    out = []
    w = ContentLengthWriter(length)
    try:
        for c in chunks:
            w(Data(data=c), out.append)
        w(EndOfMessage(headers=trailers), out.append)
    except Exception as e:
        return (_err(e), out)
    return ("ok", out)


def response_write(status, headers, reason, version):
    out = []
    try:
        write_any_response(
            Response(status_code=status, headers=headers, reason=reason, http_version=version),
            out.append,
        )
    except Exception as e:
        return (_err(e), out)
    return ("ok", out)


def _read(reader, parts):
    buf = ReceiveBuffer()
    events = []
    try:
        for p in parts:
            buf += p
            while True:
                ev = reader(buf)
                if ev is None:
                    break
                events.append(repr(ev))
                if type(ev) is not Data:
                    return (events, bytes(buf))
    except Exception as e:
        events.append(_err(e))
    return (events, bytes(buf))


def chunked_read(parts):
    return _read(ChunkedReader(), parts)


def length_read(length, parts):
    return _read(ContentLengthReader(length), parts)


def request_read(parts):
    return _read(maybe_read_from_IDLE_client, parts)


def response_read(parts):
    return _read(maybe_read_from_SEND_RESPONSE_server, parts)


def state(ops):
    cs = ConnectionState()
    out = []
    for op in ops:
        kind = op[0]
        try:
            if kind == "event":
                switch = NAMES[op[3]] if op[3] is not None else None
                cs.process_event(NAMES[op[1]], EVENTS[op[2]], switch)
            elif kind == "error":
                cs.process_error(NAMES[op[1]])
            elif kind == "keep_alive_disabled":
                cs.process_keep_alive_disabled()
            elif kind == "switch_proposal":
                cs.process_client_switch_proposal(NAMES[op[1]])
            else:
                cs.start_next_cycle()
            pending = [repr(p) for p in (_SWITCH_UPGRADE, _SWITCH_CONNECT) if p in cs.pending_switch_proposals]
            out.append(("ok", repr(cs.states), cs.keep_alive, pending))
        except Exception as e:
            out.append(_err(e))
    return out


def server(parts, response_headers, body):
    """A server connection: feed request bytes, read events, answer, and read on."""
    conn = Connection(SERVER)
    log = []
    try:
        for p in parts:
            conn.receive_data(p)
            while True:
                ev = conn.next_event()
                if ev is NEED_DATA or ev is PAUSED:
                    log.append(repr(ev))
                    break
                log.append(repr(ev))
                if type(ev) is EndOfMessage:
                    sent = conn.send(Response(status_code=200, headers=response_headers))
                    log.append(sent)
                    if body:
                        log.append(conn.send(Data(data=body)))
                    log.append(conn.send(EndOfMessage()))
                    log.append(repr(conn.states))
                    if conn.our_state is DONE and conn.their_state is DONE:
                        conn.start_next_cycle()
                        log.append(repr(conn.states))
                    break
                if type(ev) is ConnectionClosed:
                    break
    except Exception as e:
        log.append(_err(e))
        log.append(repr(conn.states))
    return log
