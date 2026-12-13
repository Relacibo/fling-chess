#!/usr/bin/env node
/**
 * End-to-end smoke test for the multiplayer server.
 *
 *   node scripts/ws-smoke.mjs                 # uses/starts a server on :8099
 *   ARROW_CHESS_URL=http://127.0.0.1:8080 node scripts/ws-smoke.mjs
 *
 * Uses only Node's built-in fetch and WebSocket. Starts `cargo run` itself when
 * nothing answers on the port, and stops it again. Exits non-zero on failure.
 */

import { spawn, spawnSync } from 'node:child_process';
import { createHmac } from 'node:crypto';

const PORT = Number(process.env.PORT ?? 8099);
const BASE = process.env.ARROW_CHESS_URL ?? `http://127.0.0.1:${PORT}`;
const WS_BASE = BASE.replace(/^http/, 'ws');
const TIMEOUT = 8000;
// The server signs seats; the script signs tickets with the same secret.
const SECRET = process.env.TICKET_SECRET ?? 'smoke-secret';

function ticket(game, seat) {
  const payload = Buffer.from(
    JSON.stringify({ g: game, s: seat, e: Math.floor(Date.now() / 1000) + 600 }),
  ).toString('base64url');
  const signature = createHmac('sha256', SECRET).update(payload).digest('base64url');
  return `${payload}.${signature}`;
}

const connectSeat = (game, seat, sid) =>
  connect(`/ws/${game}?ticket=${ticket(game, seat)}${sid ? `&sid=${sid}` : ''}`);

let failures = 0;

function check(condition, message) {
  if (condition) {
    console.log(`✓ ${message}`);
  } else {
    failures += 1;
    console.error(`✗ ${message}`);
  }
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function serverUp() {
  try {
    const response = await fetch(`${BASE}/api/games/does-not-exist`, {
      signal: AbortSignal.timeout(1000),
    });
    return response.status === 404;
  } catch {
    return false;
  }
}

async function waitForServer(timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await serverUp()) return true;
    await sleep(250);
  }
  return false;
}

/** Minimal websocket client with a message queue and predicate based waits. */
function connect(path) {
  return new Promise((resolve, reject) => {
    const socket = new WebSocket(`${WS_BASE}${path}`);
    const queue = [];
    const listeners = new Set();
    let closed = false;

    const client = {
      socket,
      get closed() {
        return closed;
      },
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
      send(message) {
        socket.send(JSON.stringify(message));
      },
      close() {
        closed = true;
        socket.close();
      },
    };

    socket.addEventListener('open', () => resolve(client));
    socket.addEventListener('error', () => reject(new Error(`websocket error on ${path}`)));
    socket.addEventListener('close', () => {
      closed = true;
    });
    socket.addEventListener('message', (event) => {
      const message = JSON.parse(String(event.data));
      for (const listener of [...listeners]) {
        if (listener(message)) return;
      }
      queue.push(message);
    });
  });
}

const byType = (type) => (message) => message.type === type;
const stateWith = (predicate) => (message) => message.type === 'state' && predicate(message);

async function main() {
  let spawned = null;

  if (!(await serverUp())) {
    console.log(`No server on ${BASE}, starting the game server …`);
    const root = new URL('..', import.meta.url).pathname;
    const build = spawnSync('cargo', ['build', '--quiet', '-p', 'arrow-chess-server'], {
      cwd: root,
      stdio: 'inherit',
    });
    if (build.status !== 0) {
      console.error('cargo build failed');
      process.exit(1);
    }
    spawned = spawn(`${root}target/debug/arrow-chess-server`, [], {
      env: { ...process.env, PORT: String(PORT), TICKET_SECRET: SECRET },
      stdio: ['ignore', 'ignore', 'inherit'],
    });
    if (!(await waitForServer(240_000))) {
      spawned.kill('SIGTERM');
      console.error('server did not come up');
      process.exit(1);
    }
  }
  console.log(`Server: ${BASE}`);

  const created = await fetch(`${BASE}/api/games`, { method: 'POST' });
  check(created.status === 200, 'POST /api/games answers 200');
  const { id } = await created.json();
  check(typeof id === 'string' && id.length > 0, `game created (${id})`);

  const white = await connectSeat(id, 'w');
  const whiteWelcome = await white.next(byType('welcome'));
  check(whiteWelcome.seat === 'w', 'the white ticket sits on white');
  check(whiteWelcome.state.status === 'waiting', 'game waits for the second player');

  const black = await connectSeat(id, 'b');
  const blackWelcome = await black.next(byType('welcome'));
  check(blackWelcome.seat === 'b', 'the black ticket sits on black');

  const started = await white.next(stateWith((state) => state.status === 'playing'));
  check(started.clock.w === 60_000 && started.clock.b === 60_000, 'both clocks start at 60 s');

  // e2 (52) → e4 (36) with a two field impulse at friction 0.1
  white.send({ type: 'throw', from: 52, vx: 0, vy: -9.88 });
  const forWhite = await white.next(stateWith((state) => state.last !== null && state.last.from === 52));
  const forBlack = await black.next(stateWith((state) => state.last !== null && state.last.from === 52));
  for (const [label, state] of [['white', forWhite], ['black', forBlack]]) {
    check(state.last.to === 36, `${label} sees e2 landed on e4`);
    check(state.last.thrown === true, `${label} sees it as a throw`);
    check(state.turn === 'b', `${label} sees black to move`);
    check(String(state.fen).startsWith('rnbqkbnr/pppppppp/8/8/4P3'), `${label} got the new FEN`);
  }

  // the same seat may not throw twice
  white.send({ type: 'throw', from: 51, vx: 0, vy: -9.88 });
  const rejection = await white.next(byType('error'));
  check(typeof rejection.message === 'string', `second throw by white rejected: ${rejection.message}`);

  const snapshot = await (await fetch(`${BASE}/api/games/${id}`)).json();
  check(snapshot.state.turn === 'b', 'GET /api/games/:id still says black to move');
  check(snapshot.state.last.to === 36, 'the rejected throw did not change the last move');

  // spectators may watch but not play
  const spectator = await connect(`/ws/${id}`);
  const spectatorWelcome = await spectator.next(byType('welcome'));
  check(spectatorWelcome.seat === 'spec', 'a socket without a ticket is a spectator');
  spectator.send({ type: 'drop', from: 12, to: 28 });
  const spectatorError = await spectator.next(byType('error'));
  check(
    spectatorError.message === 'Zuschauer können nicht ziehen',
    'spectator drop rejected',
  );

  // black answers with a precise drop: e7 (12) → e5 (28)
  black.send({ type: 'drop', from: 12, to: 28 });
  const dropped = await white.next(stateWith((state) => state.last !== null && state.last.from === 12));
  check(dropped.last.to === 28 && dropped.last.thrown === false, 'drop e7e5 arrived as a drop');
  check(dropped.turn === 'w', 'white to move again');

  // a missed throw keeps the turn, only the clock keeps running
  white.send({ type: 'throw', from: 56, vx: 0, vy: -16 });
  const missed = await white.next(
    stateWith((state) => state.last !== null && state.last.from === 56 && state.last.to === null),
  );
  check(missed.turn === 'w', 'a miss keeps the turn');
  check(
    String(missed.fen).startsWith('rnbqkbnr/pppp1ppp/8/4p3/4P3/8/PPPP1PPP/RNBQKBNR w'),
    `a miss leaves the position alone: ${missed.fen}`,
  );

  // white moves so the reconnect test below has a black turn to play in
  white.send({ type: 'drop', from: 51, to: 35 });
  const d4 = await white.next(stateWith((state) => state.last !== null && state.last.from === 51));
  check(d4.turn === 'b', 'white can move after a miss');

  // a live socket keeps its seat: a second one with the same ticket is refused
  const conflict = await connectSeat(id, 'b');
  const refused = await conflict.next(byType('error'));
  check(refused.fatal === true, `a live seat refuses a second socket: ${refused.message}`);
  conflict.close();

  // once the socket is gone, the ticket claims the seat again
  black.close();
  await sleep(300);
  const blackAgain = await connectSeat(id, 'b', 'tab-reload');
  const againWelcome = await blackAgain.next(byType('welcome'));
  check(againWelcome.seat === 'b', 'reconnecting with the same ticket keeps the seat');
  blackAgain.send({ type: 'drop', from: 6, to: 21 });
  const moved = await blackAgain.next(stateWith((state) => state.last !== null && state.last.from === 6));
  check(moved.last.to === 21, 'the new socket plays the seat');

  // the same tab id may replace the live socket at once (a reload)
  const reloaded = await connectSeat(id, 'b', 'tab-reload');
  const reloadWelcome = await reloaded.next(byType('welcome'));
  check(reloadWelcome.seat === 'b', 'the same tab id takes the seat over');
  blackAgain.send({ type: 'drop', from: 5, to: 21 });
  const kicked = await blackAgain.next(byType('error'));
  check(
    kicked.message === 'Dieser Sitz ist woanders verbunden',
    `the old socket is rejected: ${kicked.message}`,
  );
  reloaded.close();

  // ---- barrier: the defender draws, the throw bounces off ----
  const created2 = await fetch(`${BASE}/api/games`, { method: 'POST' });
  const { id: barrierId } = await created2.json();
  const white2 = await connectSeat(barrierId, 'w');
  await white2.next(byType('welcome'));
  const black2 = await connectSeat(barrierId, 'b');
  await black2.next(byType('welcome'));
  await white2.next(stateWith((state) => state.status === 'playing'));

  black2.send({ type: 'barrier', x1: 4, y1: 5, x2: 5, y2: 5 });
  const drawn = await white2.next(stateWith((state) => state.barrier !== null));
  check(drawn.barrier.x1 === 4 && drawn.barrier.y2 === 5, 'the defender drew a barrier');
  check(drawn.turn === 'w', 'the barrier did not change the turn');

  white2.send({ type: 'barrier', x1: 0, y1: 5, x2: 1, y2: 5 });
  const barrierRefused = await white2.next(byType('error'));
  check(
    barrierRefused.message === 'Barrieren nur in der Verteidigung',
    'the attacker may not draw a barrier',
  );

  // without the barrier e2-e4 lands on e4; the barrier reflects it onto e3
  white2.send({ type: 'throw', from: 52, vx: 0, vy: -9.88 });
  const bounced = await white2.next(
    stateWith((state) => state.last !== null && state.last.from === 52),
  );
  check(bounced.last.to === 44, `the throw bounced onto e3 (got ${bounced.last.to})`);
  check(bounced.barrier === null, 'the barrier goes with the turn');
  white2.close();
  black2.close();

  for (const client of [white, spectator]) client.close();

  if (spawned) {
    spawned.kill('SIGTERM');
    await sleep(200);
  }

  if (failures > 0) {
    console.error(`\n${failures} check(s) failed`);
    process.exit(1);
  }
  console.log('\nws smoke ok');
  process.exit(0);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
