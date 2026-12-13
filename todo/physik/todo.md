# Todo: Wurf-Physik, Barriere, Fehlwurf

Stand: 2026-12-13. Offene Punkte aus der Planung; Details zu Wurfmodell und
Barriere auch in Issue #2 (dort teilweise überholt, siehe unten).

## Vorgehen

1. Mess-Sandbox `/measure/` benutzen: Würfe aufnehmen, exportieren,
   `npm run measure:eval -- datei.json` auswerten.
2. Mit den Zahlen das Wurfmodell festlegen, dann erst `src/fling.ts` und
   `server/src/fling.rs` (bit-identisch) ändern, Fixtures neu erzeugen.

## Wurfmodell

- [ ] Messdaten sammeln (~150 Ziel, ~30 Absicht, 2× Wiederholung) und auswerten.
- [ ] Tempo robuster messen: `getCoalescedEvents()` im Spiel nutzen
      (`src/online/board.ts`, heute nur 1 Probe pro Frame), Regression oder Peak
      statt erster/letzter Probe der letzten 110 ms.
- [ ] Richtung vom **Anfasspunkt** (pointerdown) aus messen, nicht von der
      Feldmitte (Issue #2 ist da falsch).
- [ ] Reichweite: online max. 5,25 Felder (16 F/s, Reibung 0,1) — 6–7 Felder
      sind heute unerreichbar.
- [ ] Tempo → Weite linear oder logarithmisch statt quadratisch, damit lange
      Würfe nicht überproportional streuen.
- [ ] Zielhilfen prüfen: Strahl-Zielhilfe (±6–10°), Fangradius mit der Weite.
- [ ] Mess-Sandbox: Spalten der Distanz-Tabelle sind ungleich breit (nur Optik).

## Rand

- [ ] **Abprallen am Brettrand** wie ein V (senkrechte Komponente umdrehen,
      parallele behalten), mit Dämpfung. Heute wird die Komponente in die Wand
      nur genullt: die Figur klebt/schleift an der Wand.
      Stand: als Option `wallBounce` in `src/fling.ts` (Default aus), in der
      Mess-Sandbox an (Dämpfung 0,6, Schalter). Fürs Spiel fehlen: Wert
      festlegen, Rust-Port (`server/src/fling.rs`), Fixtures.

## Barriere

- [ ] Echt spiegeln statt Vektor negieren (heute fliegt die Figur immer auf
      derselben Bahn zurück, wirkt zufällig).
      Eigenschaft: ohne Tempoverlust landet die Figur auf dem Spiegelbild des
      gezielten Feldes → kontrollierte Umlenkung (z. B. Sf3: e5 → g5).
- [ ] Form: freie Endpunkte, Länge begrenzt (1–3 Felder?), evtl. Magnet auf
      Feldmitten/-ecken. Offen.
- [ ] Kleiner Boost beim Abprall (für den Springer-Fall)? Offen.
- [ ] Barrieren-Varianten in der Mess-Sandbox gegen aufgenommene Würfe
      nachspielen (Phase 4).

## Regeln: Fehlwurf und Barriere

- [ ] Wer geworfen hat, zeichnet **direkt danach** seine Barriere für den
      Gegnerzug (gilt, wenn der Wurf ein gültiger Zug war). Damit kein
      Wettrennen und kein Umzeichnen zwischen Versuchen → kein Blockieren.
- [ ] Ausspähen: ein Fehlwurf mit Abprall zeigt die Barriere. Akzeptieren
      (getroffen = sichtbar) oder anders lösen? Offen.
- [ ] Uhrmalus beim Fehlwurf (Höhe nach den Messungen festlegen).

## Verworfen

- Sticky-Feld (Issue #2, Punkt 1): Barriere gefällt besser.
