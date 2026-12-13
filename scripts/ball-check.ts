/**
 * Checks the three release models in `src/ball.ts`:
 *
 * - the rubber band: rest, steady state under a constant cursor speed, a step
 *   response without overshoot (critically damped), the acceleration cap and
 *   the wall clamp while holding;
 * - the legacy model: bit for bit the numbers the three old copies of
 *   `sampleVelocity` produced (the reference implementation lives below);
 * - the avg model (game default): average from the first movement on, a pause
 *   before the swipe and a slow-down at the end, rest, window cap.
 *
 *   npm run ball
 */

import {
  BALL_A_MAX_MIN,
  BALL_A_MAX_MAX,
  BALL_A_MAX_STEPS,
  BALL_DEFAULT_A_MAX,
  BALL_DEFAULT_TAU_MS,
  BALL_MIN_DEADLINE_MS,
  BALL_MIN_GESTURE,
  BALL_SUBSTEP,
  AVG_START_DISTANCE,
  AVG_WINDOW_MS,
  BallDrag,
  DEFAULT_THROW_MODEL,
  averageVelocity,
  ballAMaxFromSlider,
  ballAMaxToSlider,
  createReleaseModel,
  gestureLimitFor,
  legacyVelocity,
  releaseDeadlineFor,
} from '../src/ball';
import { BAND_WIDTH_STRONG, BAND_WIDTH_WEAK, bandWidth } from '../src/band';
import { FLING_MAX_SPEED, FLING_MIN_KICK, clampImpulse } from '../src/fling';

let failures = 0;

function check(name: string, ok: boolean, detail = ''): void {
  if (ok) return;
  failures += 1;
  console.error(`✗ ${name}${detail ? `: ${detail}` : ''}`);
}

const fmt = (value: number): string => value.toFixed(4);

/* ------------------------------------------------------------------ *
 * 1. holding still is a release at rest
 * ------------------------------------------------------------------ */

{
  const ball = new BallDrag();
  ball.grab(0, 4, 4);
  const released = ball.release(300);
  check('still halten: |v| < 0.05', released.speed < 0.05, `speed ${fmt(released.speed)}`);

  // pulled away and then kept still: the ball settles on the target, no speed
  const settled = new BallDrag();
  settled.grab(0, 1, 1);
  settled.pull(0, 6, 5);
  const after = settled.release(800);
  check('still halten nach Zug: |v| < 0.05', after.speed < 0.05, `speed ${fmt(after.speed)}`);
  check(
    'still halten nach Zug: ruht am Ziel',
    Math.abs(settled.x - 6) < 1e-6 && Math.abs(settled.y - 5) < 1e-6,
    `position ${fmt(settled.x)}/${fmt(settled.y)}`,
  );
}

/* ------------------------------------------------------------------ *
 * 2. a cursor at a constant 5 fields/s drags the ball to 5 fields/s
 * ------------------------------------------------------------------ */

{
  const speed = 5;
  const ball = new BallDrag();
  ball.grab(0, 0.5, 4);
  for (let t = 2; t <= 1000; t += 2) ball.pull(t, 0.5 + (speed * t) / 1000, 4);
  const released = ball.release(1000);
  const tolerance = speed * 0.02;
  check(
    'konstantes Tempo 5 F/s: Ball-v konvergiert auf 5',
    Math.abs(released.vx - speed) <= tolerance && Math.abs(released.vy) <= 1e-9,
    `v = ${fmt(released.vx)}/${fmt(released.vy)}`,
  );
  // the ball lags the cursor by 2·v·τ = 0.4 fields, it is not glued to it
  const lag = 0.5 + speed - ball.x;
  check('Gummiband: Rückstand ≈ 2·v·τ', Math.abs(lag - 0.4) <= 0.02, `Rückstand ${fmt(lag)}`);
}

/* ------------------------------------------------------------------ *
 * 3. step response: critically damped, no overshoot
 * ------------------------------------------------------------------ */

{
  const ball = new BallDrag();
  ball.grab(0, 1, 4);
  ball.pull(0, 3, 4);
  const target = 3;
  let worst = -Infinity;
  for (let k = 0; k < 400; k++) {
    ball.advance((k + 1) * BALL_SUBSTEP * 1000);
    worst = Math.max(worst, ball.x);
  }
  check('Sprungantwort ohne Überschwingen', worst <= target + 1e-3, `max x = ${fmt(worst)}`);
  check('Sprungantwort erreicht das Ziel', Math.abs(ball.x - target) < 1e-3, `x = ${fmt(ball.x)}`);

  // same for a throw that needs the full acceleration (aMax engaged)
  const strong = new BallDrag();
  strong.grab(0, 0.5, 0.5);
  strong.pull(0, 7.5, 7.5);
  let peak = 0;
  for (let k = 0; k < 400; k++) {
    strong.advance((k + 1) * BALL_SUBSTEP * 1000);
    peak = Math.max(peak, strong.x, strong.y);
  }
  check('Sprungantwort mit aMax ohne Überschwingen', peak <= 7.5 + 1e-3, `max = ${fmt(peak)}`);
}

/* ------------------------------------------------------------------ *
 * 4. the acceleration cap holds in every substep
 * ------------------------------------------------------------------ */

{
  const aMax = BALL_A_MAX_MIN;
  const ball = new BallDrag({ aMax });
  ball.grab(0, 0.5, 0.5);
  ball.pull(0, 7.5, 7.5);
  let worst = 0;
  let peak = 0;
  for (let k = 0; k < 500; k++) {
    ball.advance((k + 1) * BALL_SUBSTEP * 1000);
    worst = Math.max(worst, ball.lastAcceleration);
    peak = Math.max(peak, ball.velocity.speed);
  }
  check('aMax wird nie überschritten', worst <= aMax + 1e-9, `max |a| = ${fmt(worst)}`);
  check('aMax bremst wirklich (Kraft greift)', peak > 0 && worst >= aMax - 1e-9, `|a| = ${fmt(worst)}`);

  // without a cap the same gesture accelerates harder (Infinity = uncapped)
  const open = new BallDrag({ aMax: Infinity });
  open.grab(0, 0.5, 0.5);
  open.pull(0, 7.5, 7.5);
  let openPeak = 0;
  for (let k = 0; k < 40; k++) {
    open.advance((k + 1) * BALL_SUBSTEP * 1000);
    openPeak = Math.max(openPeak, open.lastAcceleration);
  }
  check('ohne Deckel ist |a| größer als aMax', openPeak > aMax, `|a| = ${fmt(openPeak)}`);
}

/* ------------------------------------------------------------------ *
 * 5. wall clamp while holding: stays on the board, no bounce
 * ------------------------------------------------------------------ */

{
  const ball = new BallDrag();
  ball.grab(0, 4, 4);
  ball.pull(0, 9.5, 4); // target far outside the board
  let outside = 0;
  let bounced = 0;
  let touchSpeed: number | null = null;
  for (let k = 0; k < 250; k++) {
    ball.advance((k + 1) * BALL_SUBSTEP * 1000);
    if (ball.x > 7.5 + 1e-9) outside += 1;
    if (touchSpeed === null && ball.x >= 7.5 - 1e-12) touchSpeed = ball.vx;
    if (ball.vx < -1e-9) bounced += 1;
  }
  check('Wandklemme: Position bleibt auf dem Brett', outside === 0, `${outside} Schritte außerhalb`);
  check('Wandklemme: beim Anschlag ist die Geschwindigkeit weg', touchSpeed === 0, `vx ${fmt(touchSpeed ?? NaN)}`);
  check('Wandklemme: kein Abprallen (vx wird nie negativ)', bounced === 0, `${bounced} Schritte mit vx < 0`);
  check(
    'Wandklemme: liegt an der Wand und ruht',
    Math.abs(ball.x - 7.5) < 1e-9 && ball.vx === 0,
    `x = ${fmt(ball.x)}, vx = ${fmt(ball.vx)}`,
  );

  const other = new BallDrag();
  other.grab(0, 4, 4);
  other.pull(0, 4, -3);
  for (let k = 0; k < 250; k++) other.advance((k + 1) * BALL_SUBSTEP * 1000);
  check('Wandklemme oben', Math.abs(other.y - 0.5) < 1e-9 && other.vy === 0, `y = ${fmt(other.y)}`);
}

/* ------------------------------------------------------------------ *
 * 6. the legacy model is exactly what the three copies computed
 * ------------------------------------------------------------------ */

/** The old `sampleVelocity`, copied verbatim — unclamped and clamped. */
function oldVelocity(samples: readonly { t: number; x: number; y: number }[], now: number, cap?: number) {
  const newest = samples.at(-1);
  if (!newest || now - newest.t > 80) return { vx: 0, vy: 0, speed: 0 };
  const recent = samples.filter((sample) => now - sample.t <= 110);
  if (recent.length < 2) return { vx: 0, vy: 0, speed: 0 };
  const first = recent[0];
  const last = recent[recent.length - 1];
  const dt = (last.t - first.t) / 1000;
  if (dt <= 0.008) return { vx: 0, vy: 0, speed: 0 };
  const vx = (last.x - first.x) / dt;
  const vy = (last.y - first.y) / dt;
  return cap === undefined ? { vx, vy, speed: Math.hypot(vx, vy) } : clampImpulse(vx, vy, cap);
}

const SAMPLES = [
  { t: 0, x: 3.2, y: 6.1 },
  { t: 9, x: 3.4, y: 6.0 },
  { t: 21, x: 3.9, y: 5.7 },
  { t: 33, x: 4.5, y: 5.2 },
  { t: 47, x: 5.2, y: 4.6 },
  { t: 62, x: 6.0, y: 3.9 },
];

for (const now of [SAMPLES[SAMPLES.length - 1].t, 100, 130, 200]) {
  const raw = oldVelocity(SAMPLES, now);
  const got = legacyVelocity(SAMPLES, now);
  check(
    `legacy wie früher, ungeklemmt (Loslassen bei ${now} ms)`,
    got.vx === raw.vx && got.vy === raw.vy && got.speed === raw.speed,
    `${fmt(got.vx)}/${fmt(got.vy)} statt ${fmt(raw.vx)}/${fmt(raw.vy)}`,
  );
  // and the game's cap reproduces the old numbers bit for bit
  const want = oldVelocity(SAMPLES, now, 16);
  const capped = clampImpulse(got.vx, got.vy);
  check(
    `legacy + Deckel 16 wie früher (bei ${now} ms)`,
    capped.vx === want.vx && capped.vy === want.vy && capped.speed === want.speed,
    `${fmt(capped.vx)}/${fmt(capped.vy)} statt ${fmt(want.vx)}/${fmt(want.vy)}`,
  );
}

// a resting pointer (newest sample older than 80 ms) is a drop, not a throw
{
  const restAt = SAMPLES[SAMPLES.length - 1].t + 81;
  const got = legacyVelocity(SAMPLES, restAt);
  check('legacy: ruhender Zeiger ergibt 0', got.speed === 0, `speed ${fmt(got.speed)}`);
}
// a single sample within the window (dt too short) is a drop too
{
  const got = legacyVelocity([{ t: 0, x: 1, y: 1 }, { t: 3, x: 1.1, y: 1 }], 3);
  check('legacy: < 8 ms Fenster ergibt 0', got.speed === 0, `speed ${fmt(got.speed)}`);
}
// the model keeps at most `maxSamples` samples, like the game did (12)
{
  const model = createReleaseModel('legacy', { maxSamples: 12 });
  model.grab(0, { x: 1, y: 1 }, { x: 1, y: 1 });
  for (let t = 1; t <= 30; t++) model.pull(t, { x: 1 + t / 100, y: 1 });
  const released = model.release(30);
  // the newest 12 samples are t = 19 … 30 → (30−19)/100 fields in 11 ms
  const expected = (30 - 19) / 100 / ((30 - 19) / 1000);
  check(
    'legacy: behält die letzten 12 Proben',
    Math.abs(released.vx - expected) < 1e-9,
    `${fmt(released.vx)} statt ${fmt(expected)}`,
  );
}

/* ------------------------------------------------------------------ *
 * 7. the factory wires both models up
 * ------------------------------------------------------------------ */
{
  const ball = createReleaseModel('ball', { tauMs: BALL_DEFAULT_TAU_MS, aMax: BALL_DEFAULT_A_MAX });
  ball.grab(0, { x: 4, y: 4 }, { x: 4.4, y: 4 }); // grabbed 0.4 fields right of center
  ball.pull(100, { x: 5.4, y: 4 });
  ball.advance(800);
  // the grab offset is kept: the target is 0.4 fields left of the cursor, and
  // the ball comes to rest there
  check(
    'Modell: Greif-Offset bleibt erhalten',
    Math.abs(ball.position.x - 5) < 1e-3 && Math.abs(ball.position.y - 4) < 1e-9,
    `x = ${fmt(ball.position.x)}`,
  );

  const legacy = createReleaseModel('legacy');
  legacy.grab(0, { x: 4, y: 4 }, { x: 4.2, y: 4.1 });
  const start = legacy.position;
  check('Modell: legacy zeichnet die Figur am Start', start.x === 4 && start.y === 4);
  legacy.pull(10, { x: 6, y: 2 });
  const moved = legacy.position;
  check('Modell: legacy lässt die Figur stehen', moved.x === 4 && moved.y === 4);
  const thrown = legacy.release(10);
  check('Modell: legacy wirft mit der Zeigergeschwindigkeit', thrown.speed > 0, `speed ${fmt(thrown.speed)}`);
  // unclamped on purpose: 1.8 fields in 10 ms is 180 fields/s
  check('Modell: ungeklemmt (Deckel macht der Aufrufer)', thrown.speed > 100, `speed ${fmt(thrown.speed)}`);
}

/* ------------------------------------------------------------------ *
 * 8. the online auto-release: 0.5 fields are enough for legacy, not for the ball
 * ------------------------------------------------------------------ */

{
  /**
   * What the board does online: move the cursor at `cursorSpeed` fields/s and
   * release as soon as the travelled path reaches `limit` fields.
   */
  const runToLimit = (limit: number, cursorSpeed = 16): number => {
    const model = createReleaseModel('ball');
    model.grab(0, { x: 0.5, y: 4 }, { x: 0.5, y: 4 });
    let path = 0;
    let lastX = 0.5;
    let t = 0;
    while (path < limit && t < 2000) {
      t += 8; // a pointer sample roughly every 8 ms
      const x = 0.5 + (cursorSpeed * t) / 1000;
      path += x - lastX;
      lastX = x;
      model.pull(t, { x, y: 4 });
    }
    return model.release(t).speed;
  };

  const early = runToLimit(0.5);
  check(
    'online 0,5 Felder: Ball ist noch kein Wurf (< FLING_MIN_KICK)',
    early < FLING_MIN_KICK,
    `${fmt(early)} Felder/s`,
  );
  const minimum = runToLimit(BALL_MIN_GESTURE);
  check(
    'Auto-Release bei BALL_MIN_GESTURE (Cursor 16 F/s) wirft',
    minimum >= FLING_MIN_KICK,
    `${fmt(minimum)} Felder/s < ${FLING_MIN_KICK}`,
  );
}

/* ------------------------------------------------------------------ *
 * 9. the visible band: band length and speed at release
 * ------------------------------------------------------------------ */

{
  // the physics object itself: it also exposes the acceleration really applied
  const drag = new BallDrag();
  drag.grab(0, 4, 4);
  drag.pull(0, 4.2, 4); // a small offset: 0.2 fields
  drag.advance(700); // the ball settles on the target
  check('Band: Kraft in Ruhe unter dem Deckel', drag.tension() < 1, `r = ${fmt(drag.tension())}`);
  check('Band: am Ziel ist es (fast) zu', drag.bandLength() < 0.01, `Länge ${fmt(drag.bandLength())}`);

  // pulled far away: far beyond aMax, so the force is capped
  drag.pull(700, 7.5, 4);
  check('Band: großer Abstand ist gedeckelt (r ≥ 1)', drag.tension() >= 1, `r = ${fmt(drag.tension())}`);
  check(
    'Band: Länge ist der Abstand zum Ziel',
    Math.abs(drag.bandLength() - 3.3) < 1e-3,
    `Länge ${fmt(drag.bandLength())}`,
  );
  drag.advance(702);
  check(
    'Band: r ≥ 1 fällt mit gedeckelter Beschleunigung zusammen',
    drag.tension() >= 1 && drag.lastAcceleration <= BALL_DEFAULT_A_MAX + 1e-9,
    `r = ${fmt(drag.tension())}, |a| = ${fmt(drag.lastAcceleration)}`,
  );

  // the model that the pages use exposes the same numbers for the drawing
  const model = createReleaseModel('ball');
  model.grab(0, { x: 4, y: 4 }, { x: 4, y: 4 });
  model.pull(0, { x: 6, y: 4 });
  check(
    'Band: das Modell reicht Länge und Spannung durch',
    Math.abs(model.bandLength() - 2) < 1e-9 && model.tension() >= 1,
    `Länge ${fmt(model.bandLength())}, r ${fmt(model.tension())}`,
  );
  check(
    'Band: Ziel ist der Cursor minus Greif-Offset',
    Math.abs(model.bandTarget.x - 6) < 1e-9 && Math.abs(model.bandTarget.y - 4) < 1e-9,
    `${fmt(model.bandTarget.x)}/${fmt(model.bandTarget.y)}`,
  );
  check(
    'Band: das Modell reicht das Abwurf-Tempo durch',
    model.velocity.speed === 0,
    `${fmt(model.velocity.speed)}`,
  );

  const legacy = createReleaseModel('legacy');
  check(
    'Band: legacy hat keins',
    legacy.bandLength() === 0 && legacy.tension() === 0,
    `Länge ${legacy.bandLength()}, r ${legacy.tension()}`,
  );
}

/* ------------------------------------------------------------------ *
 * 10. band drawing: thickness = ball speed relative to the page's cap
 * ------------------------------------------------------------------ */

{
  check(
    'Banddicke: in Ruhe dick (BAND_WIDTH_WEAK)',
    bandWidth(0, FLING_MAX_SPEED) === BAND_WIDTH_WEAK,
    `${fmt(bandWidth(0, FLING_MAX_SPEED))}`,
  );
  check(
    'Banddicke: am Deckel dünn (BAND_WIDTH_STRONG)',
    Math.abs(bandWidth(FLING_MAX_SPEED, FLING_MAX_SPEED) - BAND_WIDTH_STRONG) < 1e-12 &&
      Math.abs(bandWidth(FLING_MAX_SPEED * 2, FLING_MAX_SPEED) - BAND_WIDTH_STRONG) < 1e-12,
    `${fmt(bandWidth(FLING_MAX_SPEED, FLING_MAX_SPEED))}`,
  );
  check(
    'Banddicke: dazwischen stetig dünner',
    bandWidth(4, FLING_MAX_SPEED) > bandWidth(8, FLING_MAX_SPEED) &&
      bandWidth(8, FLING_MAX_SPEED) > bandWidth(12, FLING_MAX_SPEED),
    `${fmt(bandWidth(4, FLING_MAX_SPEED))} / ${fmt(bandWidth(8, FLING_MAX_SPEED))} / ${fmt(bandWidth(12, FLING_MAX_SPEED))}`,
  );
  check(
    'Banddicke: unter der Wurfschwelle noch dick',
    bandWidth(FLING_MIN_KICK, FLING_MAX_SPEED) > (BAND_WIDTH_WEAK + BAND_WIDTH_STRONG) / 2,
    `${fmt(bandWidth(FLING_MIN_KICK, FLING_MAX_SPEED))}`,
  );
  check(
    'Banddicke: gleiches Tempo ist bei höherem Deckel (Messseite, 32) dicker',
    bandWidth(16, 32) > bandWidth(16, FLING_MAX_SPEED),
    `${fmt(bandWidth(16, 32))} statt ${fmt(bandWidth(16, FLING_MAX_SPEED))}`,
  );
  check(
    'Banddicke: ohne Deckel (0) bleibt sie dick',
    bandWidth(16, 0) === BAND_WIDTH_WEAK,
    `${fmt(bandWidth(16, 0))}`,
  );
  check(
    'Banddicke: negativ bleibt dick',
    bandWidth(-3, FLING_MAX_SPEED) === BAND_WIDTH_WEAK,
    `${fmt(bandWidth(-3, FLING_MAX_SPEED))}`,
  );
}

/* ------------------------------------------------------------------ *
 * 11. the online limits and the logarithmic aMax slider
 * ------------------------------------------------------------------ */

{
  check(
    'Grenze: 0,5 Felder werden beim Ball zu BALL_MIN_GESTURE',
    gestureLimitFor(0.5, 'ball') === BALL_MIN_GESTURE,
    `${fmt(gestureLimitFor(0.5, 'ball'))}`,
  );
  check('Grenze: legacy bleibt 0,5 Felder', gestureLimitFor(0.5, 'legacy') === 0.5);
  check('Grenze: ein größerer Wert bleibt', gestureLimitFor(3, 'ball') === 3);
  check(
    'Grenze: deaktiviert bleibt deaktiviert (Infinity, 0)',
    !Number.isFinite(gestureLimitFor(Infinity, 'ball')) && !Number.isFinite(gestureLimitFor(0, 'ball')),
  );
  check(
    'Frist: 250 ms werden beim Ball zu BALL_MIN_DEADLINE_MS',
    releaseDeadlineFor(250, 'ball') === BALL_MIN_DEADLINE_MS,
    `${releaseDeadlineFor(250, 'ball')} ms`,
  );
  check('Frist: legacy bleibt 250 ms', releaseDeadlineFor(250, 'legacy') === 250);
  check('Frist: 0 (nie) bleibt 0', releaseDeadlineFor(0, 'ball') === 0);

  check(
    'aMax-Regler: Enden sind BALL_A_MAX_MIN/MAX',
    Math.abs(ballAMaxFromSlider(0) - BALL_A_MAX_MIN) < 1e-9 &&
      Math.abs(ballAMaxFromSlider(BALL_A_MAX_STEPS) - BALL_A_MAX_MAX) < 1e-9,
  );
  check(
    'aMax-Regler: Mitte ist das geometrische Mittel',
    Math.abs(ballAMaxFromSlider(BALL_A_MAX_STEPS / 2) - Math.sqrt(BALL_A_MAX_MIN * BALL_A_MAX_MAX)) < 1e-9,
  );
  const back = ballAMaxFromSlider(ballAMaxToSlider(BALL_DEFAULT_A_MAX));
  check(
    'aMax-Regler: Hin und zurück trifft den Wert',
    Math.abs(back - BALL_DEFAULT_A_MAX) / BALL_DEFAULT_A_MAX < 0.01,
    `${fmt(back)} statt ${BALL_DEFAULT_A_MAX}`,
  );
}

/* ------------------------------------------------------------------ *
 * avg: average speed of the movement (game default)
 * ------------------------------------------------------------------ */

{
  check('avg ist der Standard', DEFAULT_THROW_MODEL === 'avg');
  const near = (a: number, b: number, eps = 1e-9): boolean => Math.abs(a - b) < eps;

  // constant 8 fields/s along x, sampled every 8 ms for 120 ms
  const steady = Array.from({ length: 16 }, (_, i) => ({ t: i * 8, x: 2 + 0.064 * i, y: 3 }));
  const v = averageVelocity(steady, 120);
  check('avg: konstantes Tempo 8 F/s', near(v.vx, 8, 1e-6) && near(v.vy, 0), `${fmt(v.vx)}, ${fmt(v.vy)}`);

  // 500 ms still on the grab point (no events), then the same swipe: the pause
  // must not count — the clock starts at the first sample ≥ AVG_START_DISTANCE
  const paused = [{ t: 0, x: 2, y: 3 }, ...steady.slice(1).map((s) => ({ ...s, t: s.t + 500 }))];
  const p = averageVelocity(paused, 620);
  check('avg: Pause vor dem Wisch zählt nicht', near(p.vx, 8, 1e-6), `${fmt(p.vx)}`);
  check('avg: Startschwelle', near(paused[1].x - paused[0].x, 0.064) && 0.064 >= AVG_START_DISTANCE);

  // fast swipe that slows down sharply in the last frames: legacy sees the slow
  // end, avg the whole swipe
  const braking = [
    { t: 0, x: 0, y: 0 },
    { t: 10, x: 0.15, y: 0 },
    { t: 20, x: 0.3, y: 0 },
    { t: 30, x: 0.45, y: 0 },
    { t: 40, x: 0.6, y: 0 },
    { t: 120, x: 0.62, y: 0 },
    { t: 140, x: 0.625, y: 0 },
  ];
  const a = averageVelocity(braking, 140);
  const l = legacyVelocity(braking, 140);
  check('avg: Abbremsen am Ende kostet weniger als bei legacy', a.speed > l.speed * 2, `avg ${fmt(a.speed)}, legacy ${fmt(l.speed)}`);
  check('avg: Wert beim Abbremsen', near(a.vx, (0.625 - 0.15) / 0.13, 1e-9), `${fmt(a.vx)}`);

  // direction = chord from the first moving sample to the newest one
  const diag = [{ t: 0, x: 4, y: 4 }, { t: 10, x: 4.1, y: 3.9 }, { t: 60, x: 4.6, y: 3.4 }];
  const d = averageVelocity(diag, 60);
  check('avg: Richtung diagonal', near(d.vx, 10, 1e-6) && near(d.vy, -10, 1e-6), `${fmt(d.vx)}, ${fmt(d.vy)}`);

  // rest: never left the grab point, a resting pointer, too short
  check('avg: nie bewegt = 0', averageVelocity([{ t: 0, x: 1, y: 1 }, { t: 50, x: 1.02, y: 1 }], 50).speed === 0);
  check('avg: ruhender Zeiger = 0', averageVelocity(steady, 120 + 81).speed === 0);
  check('avg: zu kurz = 0', averageVelocity([{ t: 0, x: 1, y: 1 }, { t: 4, x: 1.2, y: 1 }], 4).speed === 0);
  check('avg: leer = 0', averageVelocity([], 0).speed === 0);

  // a long drag only counts the last AVG_WINDOW_MS
  const long = [
    { t: 0, x: 0, y: 0 },
    { t: 10, x: 0.1, y: 0 },
    { t: 1000, x: 0.2, y: 0 },
    { t: 1000 + AVG_WINDOW_MS, x: 3.2, y: 0 },
  ];
  const w = averageVelocity(long, 1000 + AVG_WINDOW_MS);
  check('avg: Fenster begrenzt', near(w.vx, 3 / (AVG_WINDOW_MS / 1000), 1e-6), `${fmt(w.vx)}`);

  // the model ignores maxSamples (it needs the grab point) and gives the same
  const model = createReleaseModel('avg', { maxSamples: 2 });
  model.grab(steady[0].t, { x: 2.5, y: 3.5 }, steady[0]);
  for (const sample of steady.slice(1)) model.pull(sample.t, sample);
  const m = model.release(120);
  check('avg-Modell = averageVelocity, trotz maxSamples', near(m.vx, v.vx) && near(m.vy, v.vy), `${fmt(m.vx)}`);
  check('avg-Modell: Figur bleibt stehen, kein Band', model.position.x === 2.5 && model.bandLength() === 0);
}

if (failures > 0) {
  console.error(`${failures} ball check(s) failed`);
  process.exit(1);
}
console.log('ball ok (rubber band + legacy + avg release model)');
