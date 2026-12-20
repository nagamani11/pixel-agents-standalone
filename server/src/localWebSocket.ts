import type { Server } from 'node:http';
import { WebSocketServer } from 'ws';

export function attachLocalWebSocket(server: Server, port: number, devUI: boolean): WebSocketServer {
  const sockets = new WebSocketServer({ noServer: true });
  const origins = new Set<string>();
  for (const host of ['localhost', '127.0.0.1']) {
    origins.add(`http://${host}:${port}`);
    if (devUI) origins.add(`http://${host}:5173`);
  }

  server.on('upgrade', (request, socket, head) => {
    if (!origins.has(request.headers.origin ?? '')) {
      socket.end('HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n');
      return;
    }
    sockets.handleUpgrade(request, socket, head, (ws) => sockets.emit('connection', ws, request));
  });
  return sockets;
}
