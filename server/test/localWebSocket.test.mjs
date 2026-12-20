import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { test } from 'node:test';
import WebSocket from 'ws';
import { attachLocalWebSocket } from '../dist/localWebSocket.js';

for (const [name, dev, origin, allowed] of [
  ['production UI', false, 'http://localhost:3001', true],
  ['development UI', true, 'http://localhost:5173', true],
  ['development origin in production', false, 'http://localhost:5173', false],
  ['unrelated origin', true, 'https://example.invalid', false],
  ['absent origin', false, undefined, false],
]) {
  test(name, async (t) => {
    const server = createServer();
    const sockets = attachLocalWebSocket(server, 3001, dev);
    server.listen(0, '127.0.0.1');
    await once(server, 'listening');
    t.after(() => { sockets.close(); server.close(); });
    const client = new WebSocket(`ws://127.0.0.1:${server.address().port}`, { origin });
    if (allowed) {
      await once(client, 'open');
      client.close();
      await once(client, 'close');
    } else {
      const [err] = await once(client, 'error');
      assert.match(err.message, /403/);
      assert.equal(sockets.clients.size, 0);
    }
  });
}
