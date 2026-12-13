#!/usr/bin/env node
/**
 * Smoke test for the matchmaker: challenge rooms and the random queue.
 *
 * Starts the game server and the matchmaker itself, then:
 *   - POST /api/rooms gives a game, a white seat and a share link with the
 *     black ticket; both seats connect and the game starts.
 *   - two sockets on /queue are paired and get playable seats.
 *
 *   node scripts/mm-smoke.mjs
 */

import { spawn, spawnSync } from 'node:child_process';

const GAME_PORT = 8097;
const MM_PORT = 8096;
const GAME = `http://127.0.0.1:${GAME_PORT}`;
const MM = `http://127.0.0.1:${MM_PORT}`;
const SECRET = 'mm-smoke-secret';
const TIMEOUT = 8000;

let failures = 0;
const check = (condition, message) => {
  if (condition) console.log(`✓ ${message}`);
  else {
    failures += 1;
    console.error(`✗ ${message}`);
  }
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function up(url) {
  try {
    const response = await fetch(url, { signal: AbortSignal.timeout(800) });
    return response.ok;
  } catch {
    return false;
  }
}

async function waitFor(url, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await up(url)) return true;
    await sleep(200);
  }
  return false;
}

/** Minimal websocket client: resolves on open, collects JSON messages. */
function connect(url) {
  return new Promise((resolve, reject) => {
    const socket = new WebSocket(url);
    const queue = [];
    const listeners = new Set();
    const client = {
      socket,
      send: (message) => socket.send(JSON.stringify(message)),
      close: () => socket.close(),
      next(predicate, timeout = TIMEOUT) {
        const index = queue.findIndex(predicate);
        if (index >= 0) return Promise.resolve(queue.splice(index, 1)[0]);
        return new Promise((resolveNext, rejectNext) => {
          const timer = setTimeout(() => {
            listeners.delete(handler);
            rejectNext(new Error('timeout while waiting for a message'));
          }, timeout);
          const handler = (message) => {
            if (!predicate(message)) return false;
            clearTimeout(timer);
            listeners.delete(handler);
            resolveNext(message);
            return true;
          };
          listeners.add(handler);
        });
      },
    };
    socket.addEventListener('open', () => resolve(client));
    socket.addEventListener('error', () => reject(new Error(`websocket error on ${url}`)));
    socket.addEventListener('message', (event) => {
      const message = JSON.parse(String(event.data));
      for (const listener of [...listeners]) if (listener(message)) return;
      queue.push(message);
    });
  });
}

const byType = (type) => (message) => message.type === type;

async function main() {
  const env = {
    ...process.env,
    TICKET_SECRET: SECRET,
    INTERNAL_SECRET: 'mm-smoke-internal',
    ALLOWED_ORIGINS: 'https://relacibo.github.io',
  };
  const root = new URL('..', import.meta.url).pathname;
  const build = spawnSync(
    'cargo',
    ['build', '--quiet', '-p', 'arrow-chess-server', '-p', 'fling-matchmaker'],
    { cwd: root, stdio: 'inherit' },
  );
  if (build.status !== 0) {
    console.error('cargo build failed');
    process.exit(1);
  }
  const game = spawn(`${root}target/debug/arrow-chess-server`, [], {
    env: { ...env, PORT: String(GAME_PORT) },
    stdio: ['ignore', 'ignore', 'inherit'],
  });
  const mm = spawn(`${root}target/debug/fling-matchmaker`, [], {
    env: {
      ...env,
      PORT: String(MM_PORT),
      GAME_URL: GAME,
      PUBLIC_WS_BASE: `ws://127.0.0.1:${GAME_PORT}`,
      PUBLIC_APP_URL: 'http://app.test/online.html',
    },
    stdio: ['ignore', 'ignore', 'inherit'],
  });

  try {
    const ready =
      (await waitFor(`${GAME}/api/health`, 240_000)) &&
      (await waitFor(`${MM}/api/health`, 60_000));
    if (!ready) {
      console.error('servers did not come up');
      process.exit(1);
    }

    // ---- challenge room ----
    const roomResponse = await fetch(`${MM}/api/rooms`, {
      method: 'POST',
      headers: { Origin: 'https://relacibo.github.io' },
    });
    check(roomResponse.status === 200, 'POST /api/rooms answers 200');
    check(
      roomResponse.headers.get('access-control-allow-origin') === 'https://relacibo.github.io',
      'the matchmaker allows the Pages origin',
    );
    const room = await roomResponse.json();
    check(/^[0-9a-z]{8}$/.test(room.game), `room has a game id (${room.game})`);
    check(room.seat === 'w', 'the creator gets white');
    check(room.ws.startsWith('ws://'), 'the creator gets a websocket URL');
    check(room.link.startsWith('http://app.test/online.html?g='), 'the link points at the app');
    check(!room.link.includes(room.ws.split('ticket=')[1]), 'the link carries the black ticket, not mine');

    const white = await connect(room.ws);
    const whiteWelcome = await white.next(byType('welcome'));
    check(whiteWelcome.seat === 'w', 'the room websocket seats white');
    check(whiteWelcome.state.status === 'waiting', 'the room waits for the friend');

    const blackTicket = new URL(room.link).searchParams.get('t');
    check(Boolean(blackTicket), 'the link carries a ticket');
    const black = await connect(
      `${room.ws.split('/ws/')[0]}/ws/${room.game}?ticket=${blackTicket}`,
    );
    const blackWelcome = await black.next(byType('welcome'));
    check(blackWelcome.seat === 'b', 'the link seats black');
    const started = await white.next((m) => m.type === 'state' && m.status === 'playing');
    check(started.turn === 'w', 'the game starts with white');
    white.close();
    black.close();

    // ---- random queue ----
    const a = await connect(`ws://127.0.0.1:${MM_PORT}/queue`);
    const b = await connect(`ws://127.0.0.1:${MM_PORT}/queue`);
    const [matchedA, matchedB] = await Promise.all([
      a.next(byType('matched')),
      b.next(byType('matched')),
    ]);
    check(matchedA.game === matchedB.game, 'the queue pairs one game');
    const seats = [matchedA.seat, matchedB.seat].sort().join('');
    check(seats === 'bw', 'the queue hands out white and black');
    const aWelcome = await connect(matchedA.ws).then((c) => c.next(byType('welcome')));
    check(aWelcome.seat === matchedA.seat, 'the queued ticket works');
    a.close();
    b.close();

    // leaving the queue: a cancelled waiter is not paired any more
    const c = await connect(`ws://127.0.0.1:${MM_PORT}/queue`);
    c.send({ type: 'cancel' });
    const cancelled = await c.next(byType('cancelled'));
    check(cancelled.type === 'cancelled', 'a waiting player can cancel');
    const d = await connect(`ws://127.0.0.1:${MM_PORT}/queue`);
    const e = await connect(`ws://127.0.0.1:${MM_PORT}/queue`);
    const [matchedD, matchedE] = await Promise.all([
      d.next(byType('matched')),
      e.next(byType('matched')),
    ]);
    check(matchedD.game === matchedE.game, 'the next two players pair with each other');
    const late = await c
      .next(byType('matched'), 800)
      .then(() => true)
      .catch(() => false);
    check(!late, 'the cancelled socket is never matched');
    c.close();
    d.close();
    e.close();
  } finally {
    game.kill('SIGTERM');
    mm.kill('SIGTERM');
  }

  if (failures > 0) {
    console.error(`\n${failures} check(s) failed`);
    process.exit(1);
  }
  console.log('\nmatchmaker smoke ok');
  process.exit(0);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
