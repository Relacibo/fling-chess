#!/usr/bin/env node
/**
 * Smoke test for the matchmaker: guest identities, challenge rooms, the random
 * queue.
 *
 * Starts the game server and the matchmaker itself, then:
 *   - POST /api/guest hands out a guest session; renewing keeps the `sub`.
 *   - POST /api/rooms gives a game and two links: a seat invitation for the
 *     free seat and a spectator invitation. Only the seat invitation seats
 *     somebody — the game id alone, a spectator invitation, a measurement
 *     invitation or an expired one do not.
 *   - two sockets on /queue authenticate with their first message, are paired
 *     and get playable seats.
 *
 *   node scripts/mm-smoke.mjs
 */

import { spawn, spawnSync } from 'node:child_process';
import { createHmac } from 'node:crypto';

const GAME_PORT = 8097;
const MM_PORT = 8096;
const GAME = `http://127.0.0.1:${GAME_PORT}`;
const MM = `http://127.0.0.1:${MM_PORT}`;
const SESSION_SECRET = 'mm-smoke-session-secret';
const INVITE_SECRET = 'mm-smoke-invite-secret';
const TIMEOUT = 8000;

/** `HMAC-SHA256(secret, purpose)`, the derivation of the protocol crate. */
const derive = (secret, purpose) => createHmac('sha256', secret).update(purpose).digest();
const inviteKey = derive(INVITE_SECRET, 'invite');

/** A signed invitation envelope, to test what must *not* pass. */
function signedInvite(payload) {
  const body = Buffer.from(JSON.stringify(payload)).toString('base64url');
  const signature = createHmac('sha256', inviteKey).update(body).digest('base64url');
  return `${body}.${signature}`;
}

const now = () => Math.floor(Date.now() / 1000);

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

/** A socket that sends its identity as the first frame, like the browser. */
async function connectAuthed(url, token) {
  const client = await connect(url);
  if (token) client.send({ type: 'auth', token });
  return client;
}

const byType = (type) => (message) => message.type === type;

/** POST /api/guest: a new guest, or the same `sub` renewed. */
async function guest(token) {
  const headers = {};
  if (token) headers.Authorization = `Bearer ${token}`;
  const response = await fetch(`${MM}/api/guest`, { method: 'POST', headers });
  return { status: response.status, body: await response.json().catch(() => null) };
}

async function createRoom(token) {
  const headers = { Origin: 'https://fling-chess.rcbnet.work' };
  if (token) headers.Authorization = `Bearer ${token}`;
  const response = await fetch(`${MM}/api/rooms`, { method: 'POST', headers });
  return { status: response.status, body: await response.json().catch(() => null), response };
}

async function joinRoom(game, token, invite) {
  const headers = { 'content-type': 'application/json' };
  if (token) headers.Authorization = `Bearer ${token}`;
  const response = await fetch(`${MM}/api/rooms/${game}/join`, {
    method: 'POST',
    headers,
    body: JSON.stringify(invite ? { invite } : {}),
  });
  return { status: response.status, body: await response.json().catch(() => null) };
}

/** The `?i=` invitation of a room link. */
const inviteOf = (link) => new URL(link).searchParams.get('i');

async function main() {
  const env = {
    ...process.env,
    SESSION_SECRET,
    INVITE_SECRET,
    ALLOWED_ORIGINS: 'https://fling-chess.rcbnet.work',
  };
  const root = new URL('..', import.meta.url).pathname;
  const build = spawnSync(
    'cargo',
    ['build', '--quiet', '-p', 'fling-chess-server', '-p', 'fling-matchmaker'],
    { cwd: root, stdio: 'inherit' },
  );
  if (build.status !== 0) {
    console.error('cargo build failed');
    process.exit(1);
  }
  const game = spawn(`${root}target/debug/fling-chess-server`, [], {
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

    // ---- guest identities ----
    const guestA = await guest();
    check(guestA.status === 200, 'POST /api/guest answers 200');
    check(
      typeof guestA.body.token === 'string' && guestA.body.token.includes('.'),
      'the guest token is a signed envelope',
    );
    check(/^g:[A-Za-z0-9_-]{22}$/.test(guestA.body.sub), `the sub is a random guest id (${guestA.body.sub})`);
    check(
      guestA.body.exp > Math.floor(Date.now() / 1000) + 89 * 24 * 3600,
      'the guest token lasts 90 days',
    );

    const renewed = await guest(guestA.body.token);
    check(renewed.status === 200, 'a valid token is renewed');
    check(renewed.body.sub === guestA.body.sub, 'renewal keeps the sub');

    const rejected = await guest('not-a-token.at-all');
    check(rejected.status === 401, 'a broken token is rejected instead of renewed');

    const guestB = (await guest()).body;
    const guestC = (await guest()).body;

    // ---- challenge room ----
    const anonymous = await createRoom(undefined);
    check(anonymous.status === 401, 'POST /api/rooms needs an identity');

    const roomResponse = await createRoom(guestA.body.token);
    check(roomResponse.status === 200, 'POST /api/rooms answers 200');
    check(
      roomResponse.response.headers.get('access-control-allow-origin') ===
        'https://fling-chess.rcbnet.work',
      'the matchmaker allows the deployed origin',
    );
    const room = roomResponse.body;
    check(/^[0-9a-z]{8}$/.test(room.game), `room has a game id (${room.game})`);
    check(room.seat === 'w', 'the creator gets white');
    check(room.ws.startsWith('ws://'), 'the creator gets a websocket URL');
    check(
      room.link.startsWith(`http://app.test/online.html?g=${room.game}&i=`),
      `the seat link carries the invitation (${room.link})`,
    );
    check(
      room.spectator_link.startsWith(`http://app.test/online.html?g=${room.game}&i=`),
      'the answer carries a spectator link',
    );
    check(
      inviteOf(room.link) !== inviteOf(room.spectator_link),
      'the two links carry different invitations',
    );

    const owner = await joinRoom(room.game, guestA.body.token);
    check(owner.body.seat === 'w', 'the creator joining again keeps white');
    const friend = await joinRoom(room.game, guestB.token, inviteOf(room.link));
    check(friend.status === 200 && friend.body.seat === 'b', 'the seat invitation seats the friend');
    const third = await joinRoom(room.game, guestC.token, inviteOf(room.link));
    check(third.body.seat === null, 'the same invitation does not seat a second guest');

    // a fresh room: black is free, and still nobody gets it without the seat
    // invitation
    const second = (await createRoom(guestC.token)).body;
    const withoutInvite = await joinRoom(second.game, guestA.body.token);
    check(withoutInvite.body.seat === null, 'the game id alone only watches');
    const withSpectatorInvite = await joinRoom(
      second.game,
      guestA.body.token,
      inviteOf(second.spectator_link),
    );
    check(
      withSpectatorInvite.body.seat === null,
      'a spectator invitation watches even though black is free',
    );
    const withMeasureInvite = await joinRoom(
      second.game,
      guestA.body.token,
      signedInvite({ k: 'measure', n: 'Test', i: '0a1b2c3d', e: now() + 600 }),
    );
    check(withMeasureInvite.body.seat === null, 'a measurement invitation is no room invitation');
    const expired = await joinRoom(
      second.game,
      guestA.body.token,
      signedInvite({ k: 'room', g: second.game, r: 'B', e: now() - 1 }),
    );
    check(expired.body.seat === null, 'an expired room invitation grants nothing');
    const wrongGame = await joinRoom(second.game, guestA.body.token, inviteOf(room.link));
    check(wrongGame.body.seat === null, 'an invitation for another game grants nothing');
    // and the seat invitation of the fresh room still works afterwards
    const seatedLate = await joinRoom(second.game, guestB.token, inviteOf(second.link));
    check(seatedLate.body.seat === 'b', 'the untouched seat invitation still seats black');

    const white = await connectAuthed(room.ws, guestA.body.token);
    const whiteWelcome = await white.next(byType('welcome'));
    check(whiteWelcome.seat === 'w', 'the room socket seats the creator on white');
    check(whiteWelcome.state.status === 'waiting', 'the room waits for the friend');

    const black = await connectAuthed(room.ws, guestB.token);
    const blackWelcome = await black.next(byType('welcome'));
    check(blackWelcome.seat === 'b', 'the friend plays black');
    const started = await white.next((m) => m.type === 'state' && m.status === 'playing');
    check(started.turn === 'w', 'the game starts with white');

    const watcher = await connectAuthed(room.ws, guestC.token);
    const watcherWelcome = await watcher.next(byType('welcome'));
    check(watcherWelcome.seat === 'spec', 'the third guest is a spectator');
    watcher.send({ type: 'drop', from: 12, to: 28 });
    const watcherError = await watcher.next(byType('error'));
    check(
      watcherError.message === 'Zuschauer können nicht ziehen',
      'the spectator cannot move',
    );
    watcher.close();
    white.close();
    black.close();

    // ---- random queue ----
    const queueUrl = `ws://127.0.0.1:${MM_PORT}/queue`;

    // no auth frame: closed with a reason
    const silent = await connect(queueUrl);
    const silentError = await silent.next(byType('error'));
    check(
      typeof silentError.message === 'string' && silentError.message.includes('keine Suche'),
      `the queue refuses a socket without auth: ${silentError.message}`,
    );
    silent.close();

    const a = await connectAuthed(queueUrl, guestA.body.token);
    const b = await connectAuthed(queueUrl, guestB.token);
    const [matchedA, matchedB] = await Promise.all([
      a.next(byType('matched')),
      b.next(byType('matched')),
    ]);
    check(matchedA.game === matchedB.game, 'the queue pairs one game');
    const seats = [matchedA.seat, matchedB.seat].sort().join('');
    check(seats === 'bw', 'the queue hands out white and black');

    const aWelcome = await connectAuthed(matchedA.ws, guestA.body.token).then((c) =>
      c.next(byType('welcome')),
    );
    check(aWelcome.seat === matchedA.seat, 'the queued identity gets its seat');
    a.close();
    b.close();

    // leaving the queue: a cancelled waiter is not paired any more
    const c = await connectAuthed(queueUrl, guestC.token);
    c.send({ type: 'cancel' });
    const cancelled = await c.next(byType('cancelled'));
    check(cancelled.type === 'cancelled', 'a waiting player can cancel');

    const guestD = (await guest()).body;
    const guestE = (await guest()).body;
    const d = await connectAuthed(queueUrl, guestD.token);
    const e = await connectAuthed(queueUrl, guestE.token);
    const [matchedD, matchedE] = await Promise.all([
      d.next(byType('matched')),
      e.next(byType('matched')),
    ]);
    check(matchedD.game === matchedE.game, 'the next two players pair with each other');
    check(matchedD.game !== matchedA.game, 'a fresh game for a fresh pairing');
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
