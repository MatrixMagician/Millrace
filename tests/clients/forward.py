"""Makes a server on another machine appear on port 8080 of this one. usage: forward.py <address>"""

import asyncio
import sys


async def copy(reader, writer):
    try:
        while data := await reader.read(65536):
            writer.write(data)
            await writer.drain()
    except OSError:
        pass
    finally:
        writer.close()


async def connect(reader, writer):
    try:
        server_reader, server_writer = await asyncio.open_connection(sys.argv[1], 8080)
    except OSError:
        writer.close()
        return
    await asyncio.gather(copy(reader, server_writer), copy(server_reader, writer))


async def main():
    async with await asyncio.start_server(connect, "localhost", 8080) as server:
        await server.serve_forever()


asyncio.run(main())
