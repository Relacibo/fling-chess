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
- [x] **Ball-Modell**: gehaltene Figur hängt an gedämpftem Gummiband zum
      Cursor, Kraft proportional, gedeckelt (`aMax`); Abwurf =
      Ballgeschwindigkeit. Altes Modell bleibt als `legacy` umschaltbar
      (`src/ball.ts`, Default τ = 40 ms, `aMax` = 300 Felder/s²).
      Weil die Kraft gedeckelt ist, braucht der Ball Anlauf: online gilt im
      Ball-Modell mindestens 2 Felder Cursorweg und 400 ms statt 0,5 Felder /
      250 ms (`BALL_MIN_GESTURE`, `BALL_MIN_DEADLINE_MS`); ein sehr kurzer
      Wisch wirft damit weniger als ein etwas längerer.
  - [x] Band sichtbar (`src/band.ts`), auf Prototyp, Sandbox und Messseite;
        verschwindet beim Loslassen. Die **Dicke zeigt die Wurfstärke**: das
        Balltempo relativ zum Tempodeckel der Seite (16 Felder/s im Spiel, 32
        auf der Messseite), dick in Ruhe, dünn am Deckel. Farbe fest — eine
        Farbe nach Kraft wäre irreführend, weil ein gleichmäßiger Zug kaum
        Kraft hat, obwohl der Wurf schon am Deckel ist. Prüfung:
        `npm run ball`.
  - [ ] Offen: τ/aMax nach Messung festlegen (braucht Messdaten); Flug vom
        Startfeld oder von der Ballposition?; Band auch für den Gegner zeigen?
  - [ ] Sandbox-Regler „Wischweg schrumpft“ ist mit dem Ball-Modell
        wirkungslos, weil die effektive Grenze nie unter 2 Felder fällt — der
        Regler müsste über 2 Felder hinaus zeigen oder einen Hinweis bekommen.
- [ ] Brettgröße: Tempo mit `Feldgröße^α` normieren statt linear, α aus
      `guided-v2` (wechselnde Brettgröße) bestimmen.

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
- [ ] **Fehlwurf auf das nächste gültige Feld einrasten** (nur online, nicht in
      der Messung): landet die Figur auf keinem gültigen Zielfeld, gilt das
      nächste gültige Feld, gemessen von der Figurmitte zum Feldrand (Figur auf
      dem Feld = Abstand 0).
      **Ziel: jeder Wurf ist ein gültiger Zug.** Das hält den Spielfluss und
      verhindert, dass man die Barriere missbraucht, um den Gegner nur noch
      danebenwerfen zu lassen — die Barriere lenkt dann nur noch auf ein
      anderes gültiges Feld um. Deshalb **immer** einrasten, ohne Höchstabstand.
      Folgen: Uhrmalus beim Fehlwurf und das Ausspähen-Problem (oben) entfallen
      weitgehend; ein Fehlwurf ist nur noch „falsches Feld“.
      - Gleichstand (gleicher Abstand zu 2+ Feldern, z. B. Ecke): **zufällig**
        eins davon. „Gleich“ heißt mit Toleranz, nicht exakt: alle Felder,
        deren Abstand höchstens ε über dem kleinsten liegt (ε z. B. 0,1–0,2
        Felder, festlegen). Sonst entscheidet bei einer Landung knapp neben
        der Ecke ein Hundertstelfeld, das niemand zielen kann. Der Zufall kommt
        vom Server (sonst könnte der Client mogeln); Fixtures brauchen dafür
        einen festen Seed.
      - Bleibt die Figur auf der Stelle oder landet wieder auf ihrem Startfeld
        (Abprall an der Barriere): Startfeld ausschließen, auch dann rastet sie
        auf das nächste gültige Feld.
      Offen:
      - Gilt das auch für ein Loslassen ohne Schwung (kein Wurf)? Vorschlag:
        nein — still loslassen bricht ab und man kann neu greifen; einrasten
        nur bei einem echten Wurf.
      - Zählen alle gültigen Ziele oder nur solche auf der Bahn (Barriere,
        Abprall)? Für „jeder Wurf gültig“ reichen alle gültigen Ziele.
      - Muss im Server passieren (`server/src/fling.rs`, Flug ist
        autoritativ), Fixtures in `scripts/flights`.
      - Verwandt mit „Fangradius mit der Weite“ unter Wurfmodell.

## Verworfen

- Sticky-Feld (Issue #2, Punkt 1): Barriere gefällt besser.
