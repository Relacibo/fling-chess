#!/usr/bin/env node
/**
 * End-to-end smoke test for the multiplayer server.
 *
 *   node scripts/ws-smoke.mjs
 *   FLING_CHESS_URL=http://127.0.0.1:8080 node scripts/ws-smoke.mjs
 *
 * Uses only Node's built-in fetch and WebSocket. Starts `cargo run` itself when
 * nothing answers on the port, and stops it again. The script signs guest
 * sessions with `SESSION_SECRET`, exactly like the matchmaker does, and sends
 * the `"internal"` key derived from it as `x-internal-secret`; the server
 * decides from the `sub` who sits where. Exits non-zero on failure.
 */

import { spawn, spawnSync } from 'node:child_process';
import { createHmac } from 'node:crypto';

const PORT = Number(process.env.PORT ?? 8099);
const BASE = process.env.FLING_CHESS_URL ?? `http://127.0.0.1:${PORT}`;
const WS_BASE = BASE.replace(/^http/, 'ws');
const TIMEOUT = 8000;
const SECRET = process.env.SESSION_SECRET ?? 'smoke-session-secret';
const INVITE_SECRET = process.env.INVITE_SECRET ?? 'smoke-invite-secret';

/** `HMAC-SHA256(secret, purpose)` — the key derivation of the protocol crate. */
const derive = (secret, purpose) => createHmac('sha256', secret).update(purpose).digest();

/** What the matchmaker sends as `x-internal-secret`. */
const INTERNAL = derive(SECRET, 'internal').toString('base64url');

/**
 * A guest session: `base64url({k,sub,e})` + `.` + `base64url(hmac)`.
 *
 * The `sub` is the only thing that identifies a player, so the seat it gets is
 * the server's decision — the script cannot ask for one.
 */
function identity(sub) {
  const payload = Buffer.from(
    JSON.stringify({ k: 'guest', sub, e: Math.floor(Date.now() / 1000) + 600 }),
  ).toString('base64url');
  const signature = createHmac('sha256', derive(SECRET, 'session'))
    .update(payload)
    .digest('base64url');
  return `${payload}.${signature}`;
}

const creator = { sub: 'g:smoke-creator', token: identity('g:smoke-creator') };
const friend = { sub: 'g:smoke-friend', token: identity('g:smoke-friend') };
const watcher = { sub: 'g:smoke-watcher', token: identity('g:smoke-watcher') };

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

/** Opens the game socket and sends the identity as the first frame. */
async function connectGame(game, guest, sid) {
  const query = sid ? `?sid=${encodeURIComponent(sid)}` : '';
  const client = await connect(`/ws/${game}${query}`);
  if (guest) client.send({ type: 'auth', token: guest.token });
  return client;
}

async function createGame(guest) {
  const headers = { 'x-internal-secret': INTERNAL };
  if (guest) headers.Authorization = `Bearer ${guest.token}`;
  const response = await fetch(`${BASE}/api/games`, { method: 'POST', headers });
  check(response.status === 200, 'POST /api/games answers 200');
  return response.json();
}

/** The matchmaker's internal call: `sub` gets `seat` (or the free one). */
async function claimSeat(game, seat, sub, exact = false) {
  const response = await fetch(`${BASE}/api/games/${game}/seats`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-internal-secret': INTERNAL },
    body: JSON.stringify({ seat, sub, exact }),
  });
  return { status: response.status, body: await response.json() };
}

const byType = (type) => (message) => message.type === type;
const stateWith = (predicate) => (message) => message.type === 'state' && predicate(message);

async function main() {
  let spawned = null;

  if (!(await serverUp())) {
    console.log(`No server on ${BASE}, starting the game server …`);
    const root = new URL('..', import.meta.url).pathname;
    const build = spawnSync('cargo', ['build', '--quiet', '-p', 'fling-chess-server'], {
      cwd: root,
      stdio: 'inherit',
    });
    if (build.status !== 0) {
      console.error('cargo build failed');
      process.exit(1);
    }
    spawned = spawn(`${root}target/debug/fling-chess-server`, [], {
      env: {
        ...process.env,
        PORT: String(PORT),
        SESSION_SECRET: SECRET,
        INVITE_SECRET,
      },
      stdio: ['ignore', 'ignore', 'inherit'],
    });
    if (!(await waitForServer(240_000))) {
      spawned.kill('SIGTERM');
      console.error('server did not come up');
      process.exit(1);
    }
  }
  console.log(`Server: ${BASE}`);

  // ---- seats: the creator identity gets white, the matchmaker seats black ----
  const created = await createGame(creator);
  const { id } = created;
  check(typeof id === 'string' && id.length > 0, `game created (${id})`);
  check(created.seat === 'w', 'the creator identity gets the white seat');

  const seated = await claimSeat(id, 'b', friend.sub);
  check(
    seated.status === 200 && seated.body.seat === 'b' && seated.body.player === true,
    'the internal seat call seats the second guest on black',
  );
  const again = await claimSeat(id, 'b', creator.sub);
  check(
    again.body.seat === 'w',
    `the same sub gets its own seat back (${JSON.stringify(again.body)})`,
  );
  // exact: a taken seat is not replaced by the free other one
  const late = await claimSeat(id, 'b', watcher.sub, true);
  check(late.body.seat === null, 'an exact claim of a taken seat is a spectator');
  const nothing = await claimSeat(id, null, watcher.sub, true);
  check(nothing.body.seat === null, 'an exact claim without a seat grants nothing');

  const wrongHeader = await fetch(`${BASE}/api/games`, {
    method: 'POST',
    headers: { 'x-internal-secret': 'INTERNAL' },
  });
  check(wrongHeader.status === 403, 'the internal header is the derived key, not the secret');

  const white = await connectGame(id, creator);
  const whiteWelcome = await white.next(byType('welcome'));
  check(whiteWelcome.seat === 'w', 'the identity on seat W plays white');
  check(whiteWelcome.state.status === 'waiting', 'game waits for the second player');
  check(!('sub' in whiteWelcome), 'the welcome never leaks an identity');

  const black = await connectGame(id, friend);
  const blackWelcome = await black.next(byType('welcome'));
  check(blackWelcome.seat === 'b', 'the identity on seat B plays black');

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
  const spectator = await connectGame(id, watcher);
  const spectatorWelcome = await spectator.next(byType('welcome'));
  check(spectatorWelcome.seat === 'spec', 'a valid identity without a seat is a spectator');
  spectator.send({ type: 'drop', from: 12, to: 28 });
  const spectatorError = await spectator.next(byType('error'));
  check(
    spectatorError.message === 'Zuschauer können nicht ziehen',
    'spectator drop rejected',
  );
  spectator.send({ type: 'barrier', x1: 4, y1: 5, x2: 5, y2: 5 });
  const spectatorBarrier = await spectator.next(byType('error'));
  check(
    spectatorBarrier.message === 'Zuschauer können keine Barriere ziehen',
    'spectator barrier rejected',
  );

  // without any auth frame the socket stays a spectator as well
  const silent = await connect(`/ws/${id}`);
  const silentWelcome = await silent.next(byType('welcome'));
  check(silentWelcome.seat === 'spec', 'a socket without auth ends up as a spectator');
  silent.close();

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

  // a live socket keeps its seat: a second socket with the same identity is refused
  const conflict = await connectGame(id, friend);
  const refused = await conflict.next(byType('error'));
  check(refused.fatal === true, `a live seat refuses a second socket: ${refused.message}`);
  conflict.close();

  // once the socket is gone, the identity claims the seat again
  black.close();
  await sleep(300);
  const blackAgain = await connectGame(id, friend, 'tab-reload');
  const againWelcome = await blackAgain.next(byType('welcome'));
  check(againWelcome.seat === 'b', 'reconnecting with the same identity keeps the seat');
  blackAgain.send({ type: 'drop', from: 6, to: 21 });
  const moved = await blackAgain.next(stateWith((state) => state.last !== null && state.last.from === 6));
  check(moved.last.to === 21, 'the new socket plays the seat');

  // the same tab id may replace the live socket at once (a reload)
  const reloaded = await connectGame(id, friend, 'tab-reload');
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
  const created2 = await createGame(creator);
  const barrierId = created2.id;
  await claimSeat(barrierId, 'b', friend.sub);
  const white2 = await connectGame(barrierId, creator);
  await white2.next(byType('welcome'));
  const black2 = await connectGame(barrierId, friend);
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
