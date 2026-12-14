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
- [x] **Blindtest** (`/measure/?test=blind`, `blind-v1`, 14.12.2026): Dame
      bewegt sich nicht, keine Rückmeldung — Gesten unabhängig vom Wurfmodell.
      Die ersten zwei Messungen (`guided-v3`, Reinhard und Christian) waren mit
      Legacy-Rückmeldung geworfen, also an Legacy angepasst.
  - [ ] Einladungslink für den Blindtest: heute `&test=blind` von Hand an den
        Link hängen; evtl. im Admin/MCP als Option beim Erzeugen.
- [x] **Schnitt statt Endtempo** (`avg`, Standard seit 13.12.2026): Tempo =
      Durchschnitt des Wischs ab 0,05 Feldern vom Anfasspunkt, höchstens
      300 ms, Richtung = Gerade Start→Ende, kein Faktor. Erste Messung
      (218 Ziel-Würfe, mit Legacy geworfen): 44 % statt 39 %, online 39 % statt
      32 %, Weitenfehler online −0,16 statt −0,93 Felder. `legacy` und `ball`
      bleiben umschaltbar.
  - [ ] Mit mehr Daten und mit Würfen, die mit `avg` geworfen wurden, neu
        prüfen (die bisherigen Gesten waren an Legacy gewöhnt); dann ggf. den
        geführten Test auf `avg` umstellen (`guided-v4`).
- [ ] Tempo robuster messen: `getCoalescedEvents()` im Spiel nutzen
      (`src/online/board.ts`, heute nur 1 Probe pro Frame), Regression oder Peak
      statt erster/letzter Probe der letzten 110 ms.
- [ ] Richtung vom **Anfasspunkt** (pointerdown) aus messen, nicht von der
      Feldmitte (Issue #2 ist da falsch).
- [ ] Reichweite: online max. 5,25 Felder (16 F/s, Reibung 0,1) — 6–7 Felder
      sind heute unerreichbar.
- [ ] Tempo → Weite linear oder logarithmisch statt quadratisch, damit lange
      Würfe nicht überproportional streuen.
      **Blindtest stützt „linear“ (Messung #3, Reinhard, 40 Würfe, 14.12.2026):**
      Die Wischdauer ist fast konstant (~65–120 ms, egal wie weit), der Wischweg
      wächst mit der Zieldistanz (≈ 0,27 × Distanz, r = 0,86) → Tempo ∝ Distanz.
      Die heutige Reibung (konstante Bremsung) braucht aber Tempo ∝ √Distanz:
      kurze Würfe sind viel zu schwach (1 Feld: 2–3,5 F/s statt 7, also unter
      `FLING_MIN_KICK`), lange passen eher. Richtung ist gut (Seitenfehler
      0,14 Felder). Nachgerechnet (vereinfacht, Faktor jeweils auf denselben
      Daten angepasst, also optimistisch):
      | Daten | heute | bester Faktor | linear Weite = c·v |
      | --- | --- | --- | --- |
      | #3 blind | 20 % | 30 % | 55 % (c ≈ 0,30 s) |
      | #1 geführt (Reinhard) | 45 % | 49 % | 55 % (c ≈ 0,21 s) |
      | #2 geführt (Christian) | 18 % | 26 % | 46 % (c ≈ 0,21 s) |
      (Modell `avg`.) **Ziel ist nicht, Blindwürfe treffen zu lassen**, sondern
      die Form der natürlichen Erwartung abzulesen (User, 14.12.2026):
      Potenzgesetz Tempo ≈ a·Distanz^p — blind p ≈ 0,84–1,02 (also Weite ∝
      Tempo^1–1,2), geführt mit Rückmeldung der heutigen Physik p ≈ 0,66–0,72
      (Weite ∝ Tempo^1,4–1,5); die heutige Physik verlangt p = 0,5 (Weite ∝
      Tempo²). Mit Rückmeldung passen sich die Leute also nur halb an → die
      Form ist die Erwartung, die Skala (a bzw. c) lernt man. Allgemeines
      Bremsgesetz a = −k·|v|^q gibt Weite ∝ v^(2−q): q = 0 heute, q = 1 linear,
      q ≈ 0,8 → v^1,2. q als Regler, Skala k als Design-Stellschraube.
      Außerdem: Distanz wird über die **Wischlänge** kodiert (Dauer fast
      konstant ~85 ms) — die Online-Grenze 0,5 Felder schneidet genau diese
      Information ab.
      Physikalisch heißt linear: geschwindigkeitsproportionale
      Bremsung (a = −v/c, Weite = v₀·c) statt konstanter Reibung. Braucht dann
      auch ein kleineres `FLING_MIN_KICK`. Mehr Blind-Messungen anderer Leute
      abwarten, c aus Blinddaten bestimmen.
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
  - [ ] **Ausprobiert, fühlt sich falsch an (13.12.2026), Standard wieder
        `legacy`.** Zwei Probleme:
        1. Mit τ = 40 ms ist der Ball leicht und kritisch gedämpft: Er hängt
           nur ~2·v·τ hinter dem Cursor (bei 16 F/s ≈ 1,3 Felder), man zieht
           ihn einfach hinter sich her.
        2. Der Flug beginnt auf dem Startfeld, die Figur war aber schon mit dem
           Ball unterwegs — beim Loslassen „teleportiert“ sie zurück.
        Gewollt war ein **sehr träger Ball, der erst Tempo aufnimmt**. Grenze
        der Physik: Wer mit Beschleunigung a auf Tempo v kommt, legt dabei
        v²/(2a) zurück (16 F/s bei a = 100 → 1,3 Felder). Träge heißt also
        immer: der Ball wandert, bevor er schnell ist. Ideen dafür:
        - Flug **ab der Ballposition** statt vom Startfeld (kein Sprung mehr).
          Braucht eine Regel gegen Hintragen, z. B. Auto-Abwurf, sobald der Ball
          das Startfeld verlässt, und der Server prüft die Startposition.
        - Ungedämpftes Band (nur Federkraft, gedeckelt), große Masse: Tempo
          sammelt sich an, statt nach kurzer Zeit dem Cursor-Tempo zu folgen.
          Ohne Dämpfung schwingt der Ball beim Stillhalten nach — beim
          Stillhalten also langsam abbremsen oder nach X ms Ruhe nullen.
        Erst entscheiden, ob der Ball überhaupt weiterverfolgt wird.
  - [ ] Offen: τ/aMax nach Messung festlegen (braucht Messdaten); Band auch
        für den Gegner zeigen?
  - [ ] Sandbox-Regler „Wischweg schrumpft“ ist mit dem Ball-Modell
        wirkungslos, weil die effektive Grenze nie unter 2 Felder fällt — der
        Regler müsste über 2 Felder hinaus zeigen oder einen Hinweis bekommen.
- [ ] Brettgröße: Tempo mit `Feldgröße^α` normieren statt linear, α aus
      `guided-v3` (Ziel bei 100 % und bei 70 %) bestimmen; `guided-v2`-Daten
      (Größe wechselt pro Wurf: 60/80/100 %) sind dafür auch brauchbar.

## Rand

- [ ] **Abprallen am Brettrand** wie ein V (senkrechte Komponente umdrehen,
      parallele behalten), mit Dämpfung. Heute wird die Komponente in die Wand
      nur genullt: die Figur klebt/schleift an der Wand.
      Stand: als Option `wallBounce` in `src/fling.ts` (Default aus), in der
      Mess-Sandbox an (Dämpfung 0,6, Schalter). Fürs Spiel fehlen: Wert
      festlegen, Rust-Port (`server/src/fling.rs`), Fixtures.

## Idee: ziehen, sobald der Gegner losgelassen hat (evtl. ohne Barriere)

Noch nicht entschieden (13.12.2026), nur notiert.

- [ ] Man darf werfen, sobald der Gegner **losgelassen** hat, nicht erst nach
      der Landung. Stand heute: Der Server rechnet den Flug beim Loslassen
      sofort aus und gibt den Zug weiter, die Uhr des Gegners läuft also schon
      während der Animation. Nur der Client sperrt bis zur Landung
      (`src/online/board.ts` `busy` beim pointerdown, `src/online/main.ts`
      `board.busy`). Server ändert sich dafür kaum, es wird eher fairer.
- [ ] Die gegnerische Figur **fliegt sichtbar weiter**, auch wenn man schon
      greift oder wirft — nicht vorzeitig landen lassen. Dass man noch nicht
      genau weiß, wo sie landet, ist **Teil des Witzes**: Sie fliegt noch, und
      man macht schon seinen Zug. Das Feld ist auf dem Server aber bereits beim
      Loslassen entschieden; nur die Animation läuft noch.
      Ein Schummler könnte das Feld aus der Websocket-Nachricht lesen; Gewinn
      nur ~0,5–1 s, hinnehmen (oder die Nachricht so bauen, dass der Client
      die Bahn erst simuliert — hilft nur gegen Gelegenheitsschummeln).
  - [ ] Offen: Darstellung, wenn der eigene Wurf mit der Figur zu tun hat, die
        noch in der Luft ist (für den Server steht sie schon auf ihrem Feld):
        z. B. das eigene Ziel ist ihr Landefeld (Schlag) oder sie steht im Weg
        (Abprall). Der eigene Flug startet erst nach Greifen + Wisch, der
        gegnerische dauert bis ~1 s — Überschneiden ist also selten, aber
        möglich. Ideen: eigene Animation wartet an der Stelle kurz, oder die
        fliegende Figur „kommt an“, sobald die eigene sie berührt.
- [ ] Ausstehende Umwandlung blockiert weiter: entweder so lassen (selten)
      oder online automatisch Dame.
- [ ] Zeitgutschrift des Flugs an den Werfer (`server/src/game.rs`, `refund`)
      wäre dann überflüssig → streichen.
- [ ] **Barriere evtl. weglassen:** Sie braucht Zeit zum Zeichnen; darf der
      Gegner sofort nach dem Loslassen werfen, wird „Barriere direkt nach dem
      eigenen Wurf zeichnen“ ein Wettrennen. Ohne Barriere entfällt auch das
      Ausspähen-Problem; zusammen mit „Fehlwurf rastet auf gültiges Feld ein“
      wird das Spiel sehr flüssig. Vorschlag: nicht löschen, sondern als
      Raum-Option (standardmäßig aus).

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
