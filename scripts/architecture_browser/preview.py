"""Serve or publish a browser snapshot over loopback."""

from __future__ import annotations
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from websockets.asyncio.server import ServerConnection
    from websockets.http11 import Request, Response
import asyncio
import json
from http import HTTPStatus

from .comparison import validate_comparison
from .render import render


HOST = "127.0.0.1"
MAX_MESSAGE = 16 * 1024 * 1024


async def serve_canvas(comparison: dict, port: int) -> None:
    from websockets.asyncio.server import broadcast, serve

    from websockets.typing import Origin

    origin = f"http://{HOST}:{port}"
    viewers = set()

    def route(connection: ServerConnection, request: Request) -> Response | None:
        if request.headers.get("Host") != f"{HOST}:{port}":
            return connection.respond(HTTPStatus.BAD_REQUEST, "Use the loopback address.\n")
        if request.path == "/":
            response = connection.respond(HTTPStatus.OK, render(comparison))
            del response.headers["Content-Type"]
            response.headers["Content-Type"] = "text/html; charset=utf-8"
            response.headers["Cache-Control"] = "no-store"
            return response
        if request.path == "/events":
            return None
        if request.path == "/publish" and "Origin" not in request.headers:
            return None
        return connection.respond(HTTPStatus.NOT_FOUND, "Unknown route.\n")

    async def handle(connection: ServerConnection) -> None:
        nonlocal comparison
        if connection.request is None:
            raise RuntimeError("No WebSocket handshake request")
        if connection.request.path == "/events":
            viewers.add(connection)
            try:
                await connection.send(json.dumps(comparison))
                await connection.wait_closed()
            finally:
                viewers.discard(connection)
            return

        try:
            update = json.loads(await asyncio.wait_for(connection.recv(), timeout=5))
            validate_comparison(update)
        except (ValueError, TimeoutError) as error:
            await connection.send(json.dumps({"error": str(error)}))
            return
        comparison = update
        broadcast(viewers, json.dumps(comparison))
        await connection.send('{"published":true}')

    async with serve(handle, HOST, port, origins=[Origin(origin), None], process_request=route, max_size=MAX_MESSAGE):
        print(origin, flush=True)
        await asyncio.Future()


async def publish(comparison: dict, port: int) -> None:
    from websockets.asyncio.client import connect

    async with connect(f"ws://{HOST}:{port}/publish", proxy=None) as connection:
        await connection.send(json.dumps(comparison))
        reply = json.loads(await connection.recv())
        if "error" in reply:
            raise ValueError(reply["error"])
    print("Published comparison")
