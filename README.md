# Fling Chess

Prototyp fürs „schnellere Ziehen“: Die gezogene Figur klebt **nicht** am Cursor.
Sie wird zum Ghost, und das Zielfeld wird hervorgehoben — kein Pfeil, keine
Zug-Hinweise, keine Weg-Animation. Dazu ein Physik-Modus, in dem man Figuren
wie einen Bowling-Ball über das Brett schleudert.

```bash
npm install
npm run dev      # http://localhost:5173
npm run build    # typecheck + production build
npm run perft    # Move-Generator gegen bekannte Perft-Werte prüfen
npm run flights  # Wurf-Physik gegen fixtures/flights.json prüfen
npm run ball     # Wurfmodelle (Schnitt, Legacy, Gummiband) prüfen
npm run measure:eval -- datei.json   # gesammelte Würfe auswerten (siehe Mess-Sandbox)
```

Zu zweit über das Netz: siehe [Multiplayer](#multiplayer).

## Bedienung

- **Ziehen**: Figur anfassen (Hand-Cursor), Zielfeld anvisieren, loslassen. Das
  Feld unter dem Cursor wird blau markiert, sobald der Zug legal ist; alles
  andere bleibt unmarkiert.
- **Klicken**: Figur anklicken, dann Zielfeld anklicken.
- **Abbrechen**: Rechtsklick, `Esc` oder einfach irgendwo loslassen, wo der Zug
  nicht hingeht (auch außerhalb des Bretts) — die Figur muss nie zurückgelegt
  werden, es gibt kein Zurückschnappen.
- **Neu** startet neu.

## Zwei Modi (oben in der Leiste)

**Präzise** – das Zielfeld wird nur markiert, sonst passiert nichts.

**Schleudern** – die Figur **bleibt stehen**, du wischst über das Brett und sie
wird mit dem Tempo geworfen, das sie beim Loslassen hat (siehe
[Wurfmodelle](#wurfmodelle)):

- Während des Wischens zeigt eine gestrichelte Linie vom Startfeld den Flugweg
  und einen Ring dort, wo die Figur liegen bleiben würde. Langsam wischen zeigt
  stattdessen das normale Zielfeld-Highlight (präziser Drop).
- Wie schnell der Wurf ist, entscheidet das **Wurfmodell**: standardmäßig die
  durchschnittliche Mausgeschwindigkeit des Wischs (`avg`), umschaltbar auf die
  Mausgeschwindigkeit der letzten ~110 ms (`legacy`) oder versuchsweise auf
  einen Ball, den der Cursor an einem gedämpften Gummiband hinter sich herzieht
  (`ball`). Die Wurfweite folgt aus Tempo und Reibung.
  Slider **Reibung**: links = Glatteis (fliegt weit), rechts = Beton (bleibt
  kurz).
- Wo die Figur **zur Ruhe kommt**, wird entschieden: liegt sie innerhalb von
  0,8 Feldern um ein legales Zielfeld, wird sie magnetisch dorthin gezogen —
  zielen muss man also nur grob.
- **Geschlagen wird beim Zusammenstoß**: fliegt sie in eine Figur, die dieser
  Zug schlagen darf, wird die Figur geschlagen und der Flug endet dort. Eine
  Figur, die der Zug *nicht* schlagen darf, wirkt wie eine Wand (kein Zug).
  Eigene Figuren werden überflogen.
- Schachregeln gelten im Einzelspieler-Prototyp weiterhin: nur legale Züge
  werden ausgeführt (kein Selbatschach, keine blockierten Linien, Rochade,
  en passant, Umwandlung). Im Mehrspieler gilt stattdessen
  [König schlagen](#regeln).
- Zu schwach gewischt (unter 4 Feldern/s) heißt: kein Wurf, sondern ein Drop
  auf das Feld unter dem Cursor. Zu weit gewischt heißt: kein legales Feld in
  Reichweite, die Figur rutscht zurück.

Modus und Reibung werden in `localStorage` gemerkt (`arrowchess:target`,
`arrowchess:friction`).

### Haltezeit (Checkbox „Halten max“)

Im Schleuder-Modus kannst du dir eine **maximale Haltezeit** setzen
(Slider in 0,05-s-Schritten, **0,05–1,50 s**, Default 0,60 s). Der Rand des
Startfelds läuft dabei als Countdown ab; ist er leer, wird die Figur
**automatisch losgelassen** — mit genau der Geschwindigkeit, die Figur bzw.
Maus in diesem Moment hatte (im Ball-Modell: das Tempo des Balls). Wer zu lange
überlegt, wirft also unkontrolliert.

0,05 s ist bewusst die Untergrenze: das ist ein Wimpernschlag, in dem man
praktisch nicht mehr ziehen kann — die Figur geht dann einfach dort hin, wo
der Cursor gerade steht (meistens gar nicht).

Die Einstellung wird ebenfalls gespeichert (`arrowchess:hold`,
`arrowchess:holdms`).

## Wurfmodelle

Im Schleuder-Modus entscheidet ein **Wurfmodell**, welche Geschwindigkeit ein
Loslassen ergibt (`src/ball.ts`, reine Physik ohne DOM). Daraus folgt alles
Weitere unverändert: `clampImpulse` deckelt den Impuls (Spiel: 16 Felder/s), ab
`FLING_MIN_KICK` (4 Felder/s) ist es ein Wurf vom Startfeld, darunter ein
präziser Drop auf das Feld unter dem Cursor. Der Flug selbst rechnet weiter
`src/fling.ts` bzw. der Server — am Protokoll ändert sich nichts.

**`ball` (Experiment):** Die gehaltene Figur ist ein Ball, den der Cursor über ein
gedämpftes Gummiband zieht. Das Ziel ist die Cursorposition minus Greif-Offset
(beim Anfassen sitzt der Ball dort, wo die Figur ist, nichts springt), und der
Ball folgt verzögert:

```
a   = ω²·(Ziel − Position) − 2ω·Geschwindigkeit    kritisch gedämpft, ω = 1/τ
|a| wird auf aMax gedeckelt                        Proportional, aber begrenzt
v  += a·dt;  p += v·dt                             semi-implizites Euler, dt ≤ 2 ms
```

- Einheiten sind Brettfelder und Sekunden, Zeitstempel in ms auf der Uhr von
  `event.timeStamp`/`performance.now()`.
- **Weite braucht Anlauf:** Im eingeschwungenen Zustand hängt der Ball 2·v·τ
  hinter dem Cursor her, und die Kraft ist gedeckelt — ein kurzer Zuck geht
  nicht als Wurf durch, ein gleichmäßiger Zug schon.
- **Stillhalten = Ablegen:** Steht der Cursor, läuft die Simulation weiter (per
  `requestAnimationFrame`), der Ball kommt zur Ruhe, und Loslassen wirft mit
  ≈ 0 — also Drop bzw. auf der Messseite „kein Wurf“.
- **Wände:** Während des Haltens bleibt der Ball im Brettbereich
  `[0.5, 7.5]`, die Geschwindigkeitskomponente in die Wand wird 0 (kein
  Abprallen).
- **Anzeige:** Gezeichnet wird die Figur an der **Ballposition** (nicht am
  Cursor), damit man den Schwung sieht; die Flugbahn-Vorschau nutzt die
  Ball-Geschwindigkeit. Geworfen wird trotzdem vom Startfeld, weil der Server
  den Flug von dort rechnet.
- **Sichtbares Gummiband** (`src/band.ts`): Während die Figur gehalten wird,
  läuft eine Linie von der Ballposition zum Bandziel (Cursor minus
  Greif-Offset), in Feld-Einheiten über den Feldern und unter der Figur. Ihre
  **Dicke ist die Wurfstärke**: das Tempo des Balls in diesem Moment, also der
  Wurf, der beim Loslassen herauskäme, relativ zum Tempodeckel der Seite (16
  Felder/s im Spiel, `MEASURE_MAX_SPEED` = 32 auf der Messseite). 0,14 Felder in
  Ruhe, 0,04 am Deckel, dazwischen linear — dünn heißt „fester ziehen bringt
  nichts mehr“. Die Farbe ist fest (helle Linie mit dunklem Rand), weil weder
  die Federkraft noch das Tempo als Farbe taugt: die Kraft ist bei einem
  gleichmäßigen Zug klein, obwohl der Wurf schon am Deckel ist. Unter 0,05
  Feldern wird die Linie nicht gezeichnet, beim Loslassen ist sie sofort weg.
- **Online-Grenzen:** Die Online-Seite lässt nach `maxGesture` Feldern bzw.
  `flingDeadlineMs` automatisch los (0,5 Felder / 250 ms). Das passt zum
  Legacy-Modell, nicht zum Ball: mit 0,5 Feldern Anlauf erreicht er höchstens
  ~3,7 Felder/s, also nicht einmal `FLING_MIN_KICK`. Deshalb gilt im
  Ball-Modell `max(Option, BALL_MIN_GESTURE = 2 Felder)` und
  `max(Option, BALL_MIN_DEADLINE_MS = 400 ms)`; im Legacy-Modell bleibt die
  Option unverändert, und eine abgeschaltete Grenze (`Infinity` bzw. 0) bleibt
  abgeschaltet (`gestureLimitFor`/`releaseDeadlineFor` in `src/ball.ts`). Die
  Sandbox-Anzeige des Wischwegs zeigt deshalb im Ball-Modell mindestens 2
  Felder.

**`avg` (Standard):** die durchschnittliche Geschwindigkeit des Wischs — vom
ersten Mausprobenpunkt, der mindestens 0,05 Felder vom Anfasspunkt weg ist
(Stillhalten vorher zählt also nicht), bis zur neuesten Probe, höchstens über
die letzten 300 ms (`AVG_START_DISTANCE`, `AVG_WINDOW_MS`). Richtung ist die
Gerade zwischen diesen beiden Punkten. Ruht der Zeiger vor dem Loslassen länger
als 80 ms, ist es 0 (wie bei `legacy`). Kein Umrechnungsfaktor: Auf der ersten
echten Messung (218 Ziel-Würfe, `npm run measure:eval`) traf der Schnitt
44 % statt 39 % (`legacy`), mit den Online-Grenzen 39 % statt 32 %, und der
beste Faktor lag bei etwa 1. Wer kurz vor dem Loslassen abbremst, verliert
damit weniger Weite.

**`legacy`:** eine gerade Linie durch die Mausproben der letzten 110 ms vor dem
Loslassen (ruht der Zeiger länger als 80 ms, ist es 0) — das Modell vor `avg`.
Das Verhalten ist bitgleich zum alten Code (`npm run ball` prüft das). Der Ball war
kurz Standard, fühlt sich aber falsch an: Er folgt dem Cursor fast direkt, und
beim Loslassen springt die Figur zurück aufs Startfeld, weil der Flug dort
beginnt (offene Punkte in `todo/physik/todo.md`).

| Parameter | Default | Bedeutung |
| --- | --- | --- |
| `model` | `avg` | `avg` = durchschnittliche Mausgeschwindigkeit des Wischs, `legacy` = Mausgeschwindigkeit der letzten 110 ms, `ball` = Gummiband |
| `tau` | `40` | Zeitkonstante τ des Gummibands in ms (10–200): kleiner = straffer, direkter |
| `amax` | `300` | Beschleunigungsdeckel in Feldern/s² (20–3000): kleiner = weicher, weitere Würfe brauchen mehr Anlauf |

Gespeichert wird unter `arrowchess:model`, `arrowchess:tau`,
`arrowchess:amax`; im Prototyp (`/prototype.html`) stehen dafür eine
Auswahl **Wurf** (Schnitt/Legacy/Ball) und zwei Ball-Regler in der Leiste unter
dem Brett.

## Config

Alles Weitere steht in `src/config.ts` und lässt sich per URL überschreiben
(ohne Build):

| Schalter | Default | Bedeutung |
| --- | --- | --- |
| `target` | `highlight` | `highlight` = Zielfeld markieren, `fling` = schleudern, `arrow` = Pfeil vom Start- zum Zielfeld, `piece` = Figur folgt dem Cursor |
| `friction` | `0.5` | Reibung im Schleuder-Modus, `0` = Eis (fliegt weit), `1` = Beton (kurz) |
| `hold` | `0` | `1` = maximale Haltezeit aktiv |
| `holdms` | `600` | Haltezeit in ms (100–1500) |
| `model` | `avg` | Wurfmodell: `avg` (Schnitt), `legacy` (letzte 110 ms) oder `ball` (Gummiband) |
| `tau` | `40` | Ball-Modell: Zeitkonstante in ms (10–200) |
| `amax` | `300` | Ball-Modell: Beschleunigungsdeckel in Feldern/s² (20–3000) |
| `anim` | `0` | `1` = Figur gleitet ins Feld, geschlagene Figur blendet aus |
| `hints` | `0` | `1` = Punkte/Ringe auf allen legalen Zielfeldern beim Aufnehmen |

Beispiele:

```
?target=fling&friction=0.2
?target=fling&hold=1&holdms=350
?target=fling&model=legacy          # altes Wurfmodell (letzte 110 ms)
?target=fling&model=ball            # Gummiband-Ball
?target=fling&model=ball&tau=25&amax=600   # strafferes Gummiband, mehr Kraft
?target=arrow&hints=1&anim=1   # der alte Stand: Pfeil + Hinweise + Animation
?fen=r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1
```

## Zugzeit-Sandbox (`/sandbox/`)

Zum Ausprobieren, **nur im Browser** (kein Server, kein Login): Je länger der
eigene Zug dauert, desto stärker wird der Wurf multipliziert und desto kürzer
wird der Wischweg. Ist die Zugzeit abgelaufen, ist der Zug verloren.

```bash
npm run dev      # http://localhost:5173/sandbox/
npm run build    # danach liegt /sandbox/ in dist/sandbox/
```

Im Sandkasten wird **nur geworfen**: Klick-Züge und langsame Drops bewegen
nichts, stattdessen steht kurz „Nur werfen". Die Uhr startet, wenn du am Zug
bist. Der Faktor wächst mit der Zugzeit:

```
u      = min(1, Zugzeit / chargeMs)
Kurve  = (e^(k·u) − 1) / (e^k − 1)      k = 0 → linear, größer = später steil
Faktor = min + (max − min) · Kurve
Wurf   = gemessener Wisch · Faktor, gekappt auf die aktuelle Zugweite
```

- Unter dem Brett stehen Faktor, Wischweg und Zugzeit; der Balken läuft bis zum
  Zugende, der Strich darin markiert, wann der Max-Faktor erreicht ist. Während
  des Wischens zeigt der Wischweg die verbrauchte Strecke (`0,80 / 1,50 F`).
- **Max. Wischweg** (0,3–3,0 Felder): Nach dieser Wischstrecke wird die Figur
  **automatisch losgelassen** — wie ein Bowlingball, der aus der Hand rutscht.
  Danach fliegt sie frei weiter; nur Reibung, Wände und Kollisionen bremsen.
  Der Flug ist ausdrücklich **nicht** auf den Wischweg begrenzt: ein kurzer
  Wisch kann die Figur trotzdem weit tragen. Das ist die Kontrolle, die man
  abgibt.
- **Wischweg schrumpft** (Checkbox): Der erlaubte Wisch sinkt linear über die
  Zugzeit bis auf **0,25 Felder** — am Ende rutscht die Figur schon nach einem
  winzigen Zucken los.
- **Zug kann ablaufen** (Checkbox): Ist sie aus, gibt es kein automatisches
  Zugende — der Faktor bleibt einfach am Maximum und du kannst weiterwerfen.
  Der Slider **Zug vorbei nach** (0,1–20 s) steuert dann nur noch, wie schnell
  die Weite schrumpft und wie der Balken skaliert.
- **Faktor wächst mit der Zugzeit** (Checkbox): Aus heißt, ab der ersten
  Millisekunde gilt der Max-Faktor — die Rampe und der Start-Faktor sind dann
  außer Kraft. Turbo ganz aus (Checkbox darüber) heißt Faktor 1.
- Slider: `chargeMs` (Zugzeit bis Max-Faktor, 0,05–10 s in 10-ms-Schritten),
  Start-Faktor (Default 0,70), Max-Faktor (Default 12), Kurve (0–8), Reibung.
  Dazu ein Graph Faktor über Zugzeit.
- **Fehlwurf: Gegner ist dran** (Checkbox): Ein Wurf, der kein legales Feld
  trifft, gibt den Zug schon vorher ab: Figur zurück, Stellung bleibt, `turn`
  wechselt (en passant verfällt). Ohne Häkchen darfst du bis zum Zugende
  weiterwerfen.
- Alles wird in `arrowchess:sandbox` gespeichert. URL:
  `?chargems=1200&deadms=4000&expire=1&gesture=1.5&shrink=1&scale=0&min=0.7&max=8&curve=3&misspass=1&fen=<FEN>`.

**Gute Startwerte (statisch, kurzer Wisch):** Reibung `0,15`, Max-Faktor `1,6`,
Wischweg `0,7`, zeitliche Skalierung **aus** („Standard"). Die Physik sagt:
`d = (v · Faktor)² / (2 · (18 + 64·Reibung))`. Bei 4–16 Feldern/s ist der
Bereich 16× so groß wie der kürzeste Wurf — deshalb passen 1 Feld und die
volle Diagonale gleichzeitig hinein. Damit landet ein sanfter Wurf auf b2
(1 Feld diagonal), ein mittlerer auf c3/d4, ein harter auf h8 (a1–h8). Die
Zeile **Wurfweite** unter der Reibung zeigt den Bereich live an. Mit
Skalierung an und Start 1,2 → Max 1,6 kommt die große Diagonale erst nach dem
Warten dazu.

Der Sandkasten benutzt dieselbe `Board`-Klasse wie die Online-Seite und dieselbe
Physik (`src/fling.ts`), entscheidet aber lokal. Für echtes Multiplayer müsste
die Zugzeit serverseitig laufen und der Server den Faktor und die Weite genauso
rechnen — deshalb ist der Turbo dort noch nicht drin.

## Mess-Sandbox (`/measure/`)

Zum Sammeln echter Würfe, **nur im Browser** (kein Server, kein Login): Hier
wird nichts entschieden, nur gemessen. Auf einem leeren Brett steht eine Dame auf
dem Startfeld, das Zielfeld ist blau markiert; geworfen wird wie im Spiel — kein
Wischlimit, keine Zeitfrist. Jede Geste landet als Rohdaten im Speicher: alle
Pointer-Proben aus `getCoalescedEvents()` (Zeit in ms, Position in Feldern),
Start- und Endpunkt, Brettbreite und Feldgröße in Pixel (`boardPx`,
`squarePx`, `squareDevicePx`), Zeigertyp und `devicePixelRatio`. So lassen sich später verschiedene Wurfmodelle auf
**genau denselben** Gesten vergleichen.

```bash
npm run dev      # http://localhost:5173/measure/          geführter Test
                 # http://localhost:5173/measure/?free=1   freier Modus mit allen Schaltern
npm run build    # danach liegt /measure/ in dist/measure/
```

**Geführter Test (Standard, zum Verschicken):** Rechts steht nur, was als
Nächstes zu tun ist. Vier Teile, zusammen 91 Würfe (etwa 10 Minuten): Ziel
(30), Wiederholung (2× 8 auf dasselbe Ziel, mindestens 3 Felder, volles Brett),
Ziel auf kleinerem Brett (30), Absicht (15, volles Brett). Der erste Ziel-Teil
läuft bei 100 %, der zweite bei 70 % Brettgröße — fest für den ganzen Teil
(ein Wechsel bei jedem Wurf war zu irritierend); daraus lässt sich ablesen, wie
stark die Brettgröße einen Wurf prägt. Geworfen wird immer mit dem
**Legacy-Modell** — der Umschalter und die Regler des freien Modus sind hier
aus, damit alle dasselbe Modell messen; den Ball rechnet die Auswertung aus den
Rohproben nach. Die Wurfgeschwindigkeit ist
auf 32 statt 16 Felder/s gedeckelt, damit auch weite Ziele erreichbar sind
(`physics.maxSpeed` im Wurf). Loslassen ohne Bewegung (unter 0,5 Felder/s)
zählt nicht als Wurf. Brettgröße und Abprallen sind fest vorgegeben, zwischen
den Teilen kommt eine Pause mit „Weiter“, am Ende ein Button zum Herunterladen
(`measure-test-<name>-<datum>.json`) — mit Einladungslink (`?invite=`)
stattdessen „Ergebnis hochladen“. Der Fortschritt bleibt beim Neuladen
erhalten. Jeder Wurf trägt `protocol: "guided-v3"` und `section`. Gespeichert
wird getrennt vom freien Modus (`arrowchess:measure:guided`).

**Startbildschirm (beide Tests):** Auf dem echten Brett läuft in Schleife eine
Zeitlupen-Vorführung eines Wurfs, immer **b5 → g5** (für alle gleich): ein
Finger fährt auf die Dame, ein roter Punkt zeigt die gedrückte Taste, der
Finger krümmt sich beim Wischen und lässt noch in der Bewegung los (der Punkt
„ploppt“). Im normalen Test fliegt die Dame danach nach g5, im Blindtest bleibt
sie stehen. Reines SVG + CSS (`showDemo()` in `src/measure/main.ts`,
`.demo-layer` in `measure.css`); mit `prefers-reduced-motion` steht das Bild.

**Blindtest (`?test=blind`, mit Einladung `?invite=<token>&test=blind`):** wie
der geführte Test, aber **die Dame bewegt sich nicht**: kein Flug, kein
Landepunkt, kein Treffer/Daneben, keine Geschwindigkeit — nur „recorded“ und
das nächste Ziel. 40 Ziel-Würfe (1–7 Felder und Springer) auf vollem Brett.
Ohne Rückmeldung passen sich die Gesten keinem Wurfmodell an, also lassen sich
alle Modelle mit `npm run measure:eval` fair auf denselben Gesten vergleichen.
Ein stilles Loslassen zählt nicht (intern über `avg`, angezeigt wird davon
nichts). Jeder Wurf trägt `protocol: "blind-v1"`, `section: "blind"`;
gespeichert wird getrennt (`arrowchess:measure:blind`), dieselbe Einladung
kann also für beide Tests hochladen.

**Replay (`/measure/replay/`):** spielt aufgenommene Würfe auf dem Brett
nach — den Cursorweg in echter Zeit oder Zeitlupe (1×, ½×, ¼×, ⅒×), das
Loslassen und den Flug. Nur die Eingabe zählt: die gespeicherten Mausproben
laufen durch das gewählte Wurfmodell (Schnitt, Legacy, Ball) und dieselbe
Flugphysik wie im Spiel; ein zweites Modell lässt sich als schwarze Dame
daneben legen. Schalter für die Online-Grenzen (0,5 Felder / 250 ms) und für
Spielphysik (Deckel 16, kein Abprallen) statt „wie aufgenommen“. Unter 4
Feldern/s gilt der Wurf wie im Spiel als kein Wurf (die Dame bleibt stehen).
Dazu Trefferquote und mittlerer Weitenfehler pro Modell und eine Liste aller
Würfe. Quellen: die eigenen Würfe aus dem Browser (`?local=guided|blind|free`,
Link auf dem Endbildschirm beider Tests — nach dem Blindtest sieht man so zum
ersten Mal, wo die Würfe gelandet wären), eine JSON-Datei, oder für Admins eine
hochgeladene Messung (`?id=<n>`, „Replay“ in der Ergebnisliste; geladen über
`/admin/measurements/<n>` mit der Admin-Session, ohne Login gibt es einen
Login-Link). Rechenkern ohne DOM: `src/measure/replay-core.ts`.

**Freier Modus (`?free=1`):** alle Aufgaben, Regler und Schalter, wie unten
beschrieben.

Drei Aufgabentypen, oben umschaltbar:

- **Ziel** — zufälliges Startfeld, Ziel 1–7 Felder entfernt (gerade oder
  diagonal) oder ein Springer-Sprung (rund 20 %). Die Distanzen sind
  gleichmäßig gemischt, nur Ziele auf dem Brett kommen vor.
- **Absicht** — kein Ziel, stattdessen steht „schwach“, „mittel“ oder „stark“
  da; geworfen wird so, wie es dasteht.
- **Wiederholung** — 10× dasselbe Start/Ziel hintereinander: zeigt die Streuung
  der Hand.

Das Brett ist so groß wie auf der Online-Seite (volle Höhe). Der Regler
**Brettgröße** (40–100 %) verkleinert es, um dieselben Aufgaben bei anderen
Feldgrößen zu werfen; die Feldgröße steht darunter und wird pro Wurf
gespeichert. **Abprallen am Rand** (Schalter, Dämpfung 0,6) ist ein
Physik-Experiment (`wallBounce` in `src/fling.ts`, im Spiel und im Server
nicht aktiv); ob es an war, steht ebenfalls im Wurf. Jeder Abpraller wird mit
Wand, Stelle, Zeitpunkt nach dem Loslassen und Tempo gespeichert
(`liveModel.wallHits`), auf dem Brett als nummerierter Ring markiert (wie der Ruhepunkt
in der kurzen Pause bis zur nächsten Aufgabe) und in der Statuszeile genannt. Die Auswertung zeigt
pro Modell, wie viele Würfe den Rand berührt haben und wie viele Treffer erst
über den Rand kamen.

Unter **Wurfmodell** steht der Umschalter Average/Legacy/Ball und, im Ball-Modus, die
Regler **τ** (10–200 ms) und **Kraft aMax** (20–3000 Felder/s²) — in derselben
Optik wie die übrigen Regler, gespeichert unter `arrowchess:measure:model`,
`arrowchess:measure:tau`, `arrowchess:measure:amax`. Der aMax-Regler ist
**logarithmisch**: 1000 Schritte von 20 bis 3000 Felder/s², jeder Schritt
derselbe Faktor (≈ 0,5 %), also auch im unteren Bereich fein genug. Im
geführten Test ist der Block ausgeblendet (dort gilt immer Legacy, damit
`guided-v3` vergleichbar bleibt). Standard im freien Modus ist wie im Spiel
`avg`. Das **sichtbare Gummiband** aus `src/band.ts` erscheint auch hier beim
Halten (Dicke = Wurfstärke relativ zu `MEASURE_MAX_SPEED` = 32 Felder/s, siehe
[Wurfmodelle](#wurfmodelle)).

Nach dem Loslassen rechnet die Seite den Wurf mit dem eingestellten Modell
(Standard `avg`: durchschnittliche Mausgeschwindigkeit des Wischs; `legacy`:
Mausgeschwindigkeit der letzten 110 ms; `ball`: das Tempo des Balls aus
`src/ball.ts` beim Loslassen) und animiert ihn mit
derselben Physik wie das Spiel. Die Ruheposition markiert ein kleiner Punkt;
unter 4 Feldern/s heißt das „zu schwach“ — gespeichert wird der Wurf trotzdem.
Die Statuszeile zählt den Block (30 Würfe), die Trefferquote im Block und die
Trefferquote nach Distanz.

Alles liegt in `localStorage` (`arrowchess:measure`); **Export JSON** lädt
`measure-<name>-<datum>.json` mit `{version, name, created, throws}` herunter —
genau das Format, das die Auswertung liest.

```bash
npm run measure:eval -- measure-dein-name-2026-01-01.json [weitere.json ...]
```

`scripts/measure-eval.ts` spielt jeden Ziel-Wurf (auch Wiederholungen) durch
vier Modelle und vergleicht, wo die Figur liegen bleibt; dazu eine Tabelle nach
Feldgröße (20-px-Stufen) und ein Raster des Ball-Modells über τ × aMax. Jeder
Wurf trägt sein Modell samt Parametern in `physics` (`model`, `tau`, `aMax`),
und der Deckel aus `physics.maxSpeed` (16, wenn er fehlt) gilt beim
Nachrechnen für alle Modelle:

| Modell | Geschwindigkeit |
| --- | --- |
| `heute` | Gerade durch die letzten 110 ms vor dem Loslassen — die gemeinsame `legacyVelocity` aus `src/ball.ts`, also exakt das Legacy-Modell, nur die Proben, die das Spiel ohne Coalescing sieht |
| `online` | wie `heute`, aber losgelassen wie online mit dem **Legacy**-Modell: nach 0,5 Feldern Wischweg oder 250 ms (die Grenzen des Ball-Modells sind 2 Felder / 400 ms, `src/ball.ts`) |
| `schnitt` | das Standardmodell `avg` (`averageVelocity` aus `src/ball.ts`), losgelassen bei pointerup |
| `schnitt-on` | wie `schnitt`, aber mit denselben Online-Grenzen wie `online` |
| `regression` | Kleinste Quadrate über die letzten 60 ms |
| `peak` | höchste geglättete Geschwindigkeit (gleitendes 30-ms-Fenster) im ganzen Wisch, Richtung vom Start- zum Endpunkt |
| `ball τ×aMax` | das Gummiband aus `src/ball.ts` (`replayBall`), nachgerechnet für τ ∈ {20, 40, 60, 90} ms × aMax ∈ {150, 300, 600, ∞} |

Ausgegeben wird pro Modell und Distanz (1–7, Springer separat): Anzahl,
Trefferquote, mittlerer Weitenfehler (signiert, entlang der Zielrichtung),
mittlerer Seitenfehler und der Anteil „zu schwach“. Für Absicht-Würfe kommen
Mittelwert und Streuung der Geschwindigkeit pro Ansage dazu — damit sieht man,
ob „stark“ wirklich schneller ist und wie weit die Modelle auseinanderliegen.
Das Ball-Raster steht als kompakte Trefferquote-Tabelle daneben (Spalte `heute`
= Legacy, `*` markiert die Startwerte 40 ms / 300).

### Messungen hochladen

Wer den geführten Test über einen Einladungslink aufruft
(`/measure/?invite=<token>`), bekommt am Ende statt nur „Datei herunterladen“
den Button **Ergebnis hochladen**: derselbe JSON-Payload wie beim Export geht an
`POST /api/measurements` (Header `Authorization: Bearer <token>`), der Server
legt ihn mit einem zusätzlichen Feld `upload` in der Tabelle `measurements` ab.
Der Token verschwindet beim Laden aus der Adresszeile, der Download bleibt als
Fallback (und nach einem Fehler) immer da. Ohne Einladungslink ändert sich
nichts. Trägt die Einladung einen Namen, füllt die Seite das Namensfeld damit
vor (nur als Vorschlag, änderbar).

Der Server braucht dafür:

| Variable | Bedeutung |
| --- | --- |
| `INVITE_SECRET` | Secret der Einladungstokens (Schlüssel `"invite"`). **Leer oder nicht gesetzt = keine Uploads** (Antwort 503, kein Dev-Fallback) — dasselbe Secret signiert die Raumeinladungen des Matchmakers |
| `DATABASE_URL` | PostgreSQL-Verbindung (`postgres://nutzer:passwort@host:5432/db`). Leer oder nicht gesetzt = keine Uploads und keine Verwaltung (Antwort 503 „storage not configured“); das Spiel läuft weiter |
| `MEASURE_LINK_BASE` | Basis der gedruckten Links, Standard `https://fling-chess.rcbnet.work` |

Einen Link erzeugt das Server-Binary selbst (liest `INVITE_SECRET` und
`DATABASE_URL`, startet keinen Server, gibt Token und Link aus und trägt die
Einladung in die Datenbank ein):

```bash
cargo run --manifest-path server/Cargo.toml -- mint-measure-invite
docker compose exec fling-chess fling-chess-server mint-measure-invite "Anna"
```

Das optionale Argument ist der Name der eingeladenen Person (max. 40 Zeichen);
ohne Namen zählt allein die id der Einladung. Ein Ablaufdatum gibt es nicht
mehr: Der Link gilt, bis ein Admin ihn widerruft. Pro Invite-ID sind höchstens
20 Messungen erlaubt, der Body darf 8 MB groß sein (1–2000 Würfe); Zählung und
Einfügen laufen in einer Transaktion, damit zwei parallele Uploads das Limit
nicht überschreiten können. Der Body muss ein JSON-Objekt mit `version: 1` und
`throws` sein und wird als `jsonb` gespeichert.

Eine Einladung muss in der Datenbank stehen: `POST /api/measurements` antwortet
**403** für unbekannte, widerrufene und (Alt-Einladungen mit) abgelaufenem
Datum. Bequemer als über die Kommandozeile geht das direkt in der Verwaltung:
ein Formular erzeugt den Link, ein Button widerruft ihn.

## Login und Admin-Backend

Der Login über **GitHub** oder **Lichess** (`/auth/...`) ist für alle Spieler
da und sagt nur, **wer** jemand ist; das Admin-Backend (`/admin/...`) prüft
zusätzlich die Rechte und akzeptiert nur GitHub-Konten. Beides liefert **der
Spielserver selbst** aus (gleiche Origin wie die API, deshalb ohne CORS). Kein
Build-Schritt; Admins, Einladungen und Messungen liegen in PostgreSQL, das
Schema bringt der Server als Migration mit.

### OAuth-App anlegen

GitHub → Settings → Developer settings → OAuth Apps → **New OAuth App**:

| Feld | Wert |
| --- | --- |
| Homepage URL | `https://fling-chess.rcbnet.work` |
| Authorization callback URL | `https://fling-chess.rcbnet.work/auth/github/callback` |

Die Callback-URL ist genau `PUBLIC_BASE_URL` + `/auth/github/callback`. Client-ID
und Client-Secret kommen in die Umgebung. Der GitHub-Access-Token wird nur für
zwei Anfragen (`/user`, `/user/emails`) benutzt und nicht gespeichert.

**Lichess** braucht keine registrierte App: Lichess unterstützt öffentliche
Clients mit Authorization Code Flow und PKCE (`S256`), es gibt also kein
Client-Secret. `LICHESS_CLIENT_ID` ist ein beliebiger eindeutiger Name dieser
Installation; `fling-chess.rcbnet.work` reicht (die volle URL geht auch). Die
Redirect-URI in der OAuth-Anfrage ist `PUBLIC_BASE_URL` +
`/auth/lichess/callback`. Der Lichess-Token wird nur für `/api/account` benutzt
und nicht gespeichert.

### Umgebungsvariablen

| Variable | Bedeutung |
| --- | --- |
| `GITHUB_CLIENT_ID` | Client-ID der OAuth-App |
| `GITHUB_CLIENT_SECRET` | Client-Secret der OAuth-App |
| `LICHESS_CLIENT_ID` | Öffentliche Client-ID für Lichess OAuth (kein Secret), z. B. `fling-chess.rcbnet.work` (die volle URL geht auch). Fehlt sie, ist nur der Lichess-Button aus |
| `SESSION_SECRET` | Basis der Schlüssel für Session-Cookie (`fc_session`), OAuth-State und den internen Header. **Pflicht** außerhalb lokaler Entwicklung |
| `PUBLIC_BASE_URL` | Öffentliche Basis, z. B. `https://fling-chess.rcbnet.work`; bestimmt Callback-URLs, Herkunftsprüfung und ob die Dev-Fallbacks erlaubt sind. Ohne Wert `http://localhost:$PORT` |
| `ADMIN_GITHUB_IDS` | Kommagetrennte numerische GitHub-IDs der Bootstrap-Admins; in der Oberfläche nicht entfernbar (stehen nur in der Umgebung, nicht in der Datenbank) |
| `DATABASE_URL` | PostgreSQL-Verbindung, z. B. `postgres://fling:…@postgres:5432/fling`. Migrationen laufen beim Start. Fehlt sie, antworten alle `/admin`-Routen, der Kontobereich und `POST /api/measurements` mit **503 „storage not configured“**; Spiel und Login laufen dann mit stateless Sessions (`gh:`/`li:`) weiter |

Die früheren Namen `ADMIN_BASE_URL`, `ADMIN_SECRET`, `MEASURE_SECRET` und
`TICKET_SECRET` werden nicht mehr gelesen (siehe [Deployment](#deployment)).
Fehlen GitHub **und** Lichess (also `GITHUB_CLIENT_ID`/`GITHUB_CLIENT_SECRET`
und `LICHESS_CLIENT_ID`), antworten alle `/auth`- und `/admin`-Routen mit **503
„Anmeldung nicht eingerichtet“**; ist nur einer der Provider konfiguriert, geht
der andere Login mit derselben Meldung 503, `/auth/me` bleibt erreichbar und
die Lobby zeigt nur den funktionierenden Button. Ein fehlendes `SESSION_SECRET`
bricht außerhalb lokaler Entwicklung schon den Start ab.

### Ablauf des Logins

`GET /auth/github/login?next=<pfad>` setzt ein signiertes State-Cookie
(10 Minuten) und leitet zu GitHub; der Pfad steckt **im** signierten State, nicht
in einem eigenen Cookie. `GET /auth/github/callback` prüft den State gegen das
Cookie, tauscht den Code, liest Benutzer und bestätigte E-Mails und setzt das
Session-Cookie `fc_session` (`HttpOnly`, `SameSite=Lax`, `Path=/`, `Secure` außer
bei `http://localhost…`, 7 Tage). Es enthält denselben Token-Typ wie das Spiel —
mit Datenbank `{"k":"user","sub":"u:<Konto-ID>","login":"…"}`, ohne Datenbank
der alte stateless Provider-Sub `gh:<id>`, dazu der Ablauf und keine
E-Mail-Adressen; nur der Transport unterscheidet sich (Cookie statt Header bzw.
erster WebSocket-Nachricht).

`GET /auth/lichess/login?next=<pfad>` funktioniert genauso, erzeugt aber einen
PKCE-`code_verifier` (zufällig, bleibt im signierten State-Cookie) und schickt
nur dessen `S256`-Challenge zu Lichess. Der Callback tauscht Code + Verifier
gegen einen Token, liest `/api/account` und setzt das Session-Cookie
(Lichess-id `li:<id>` ohne Datenbank, sonst dasselbe `u:<Konto-ID>`).
Lichess-Konten haben keine GitHub-ID und kommen deshalb nie in den
Admin-Bereich.

`GET /auth/me` beantwortet für die Spielseite, wer im `fc_session`-Cookie
steckt (`loggedIn`, `login`, `provider`, `sub`, `exp`, `token`), ob es einen
Kontobereich gibt (`accounts`) und welche Provider konfiguriert sind
(`providers`). Das Frontend nimmt `token` für Matchmaker und Websocket (der
Cookie selbst bleibt für JavaScript unsichtbar); ohne Login spielt der Browser
wie bisher als Gast weiter. `POST /auth/logout` löscht das Cookie.

### Konto und Verbindungen (`/account.html`)

Mit `DATABASE_URL` ist jeder Login ein persistentes Konto (`users`, soft
gelöscht über `deleted_at`) mit OAuth-Verbindungen (`user_connections`): Ein
Konto hat pro Provider (`github`/`lichess`) höchstens eine Verbindung, eine
Provider-Identität gehört genau einem Konto. Der `sub` der Session ist die
Konto-ID (`u:<id>`) und bleibt beim Verknüpfen/Entfernen gleich, also behalten
Partien und Sitze dieselbe Person. Angemeldete Spieler öffnen `/account.html`
über **Account** in der Lobby:

- **Verbindung hinzufügen:** `/auth/github/link?next=/account.html` bzw.
  `/auth/lichess/link?...` durchläuft denselben OAuth-Flow wie der Login, trägt
  die Ziel-Konto-ID aber signiert im State-Cookie. Der Callback hängt die neue
  Verbindung an das angemeldete Konto (nicht an ein fremdes; bereits anders
  verknüpfte Logins werden mit `error=linked_elsewhere` abgelehnt).
- **Verbindung entfernen:** `POST /auth/account/unlink` mit
  `{"connection_id":…}` (JSON, CSRF-geschützt wie alle POSTs). Die letzte
  Verbindung wird mit **409 `last_connection`** abgelehnt; danach wird die
  Session mit dem verbleibenden Anzeigenamen neu signiert.
- **Konto löschen:** `POST /auth/account/delete` setzt `deleted_at`, löscht alle
  `user_connections` und löscht das Session-Cookie. Eine Anmeldung mit demselben
  Provider legt danach ein neues Konto an. Alte Tokens werden beim nächsten
  `/auth/me` als abgemeldet behandelt.
- `GET /auth/account` liefert die Kontodaten mit Verbindungen und den
  konfigurierten Providern. Konten brauchen `DATABASE_URL`; ohne Datenbank
  spielt der Login weiter über die alten `gh:`/`li:`-Sessions, der Kontobereich
  antwortet **503**.

`next` darf nur ein Pfad auf dieser Instanz sein: genau ein führendes `/`, kein
`//`, kein `\`, kein Schema, keine Steuerzeichen — alles andere wird `/`. Ein
Login kann also nicht auf eine fremde Seite führen.

`SameSite=Lax` statt `Strict` ist nötig, weil der Rücksprung von GitHub/Lichess
eine Navigation von einer anderen Site ist: mit `Strict` käme das State-Cookie
nicht mit. Deshalb ist die Herkunftsprüfung bei POST (siehe Sicherheit) Pflicht.

### Admin-Rechte

`/admin/...` verlangt eine Session **und** Admin-Rechte: ohne Session geht es zu
`/auth/github/login?next=<aktueller Pfad>`, mit Session aber ohne Rechte auf eine
403-Seite „Kein Zugang“. Die Rechte hängen an der GitHub-ID: bei einem Konto
(`u:<id>`) wird bei jeder Anfrage die verknüpfte GitHub-Verbindung aufgelöst
(`users`/`user_connections`), bei den alten `gh:`-Sessions direkt die ID; Admin
ist, wessen GitHub-ID in `ADMIN_GITHUB_IDS` oder der Tabelle `admins` steht —
oder wessen **bestätigte** E-Mail dort als E-Mail-Eintrag steht (die Adressen
werden beim Login einmal abgefragt, ein passender Eintrag bekommt dabei die
GitHub-ID; die Adresse selbst landet nie im Cookie). Eine **Gast-Session**
(`sub = "g:…"`) und ein Konto ohne GitHub-Verbindung haben keine GitHub-ID und
kommen deshalb nie in den Admin-Bereich; wird die GitHub-Verbindung entfernt,
wirkt das sofort. Geprüft wird bei jeder Anfrage, Entfernen wirkt sofort.

### Erster Login

Die eigene numerische GitHub-ID:

```bash
curl -s https://api.github.com/users/<login> | grep '"id"'
```

Diese ID in `ADMIN_GITHUB_IDS` eintragen (z. B. `ADMIN_GITHUB_IDS=1234567`), neu
starten, `…/admin` öffnen. Weitere Admins kommen über die Seite **Admins** dazu:
per GitHub-Benutzername (der Server holt die ID über
`https://api.github.com/users/<login>`) oder per E-Mail-Adresse. Bootstrap-IDs
sind in der Oberfläche nicht entfernbar, und niemand kann sich selbst entfernen.

### Einladungen, Messungen, Admins

Die Verwaltung hat oben drei Bereiche: **Messungen**, **Admins** und
**Schlüssel** (API-Keys für den MCP-Endpunkt, siehe unten).
„Messungen“ hat zwei Reiter, **Einladungen** (`/admin/invites`, auch die
Startseite von `/admin`) und **Ergebnisse** (`/admin/measurements`).

**Einladungen** erzeugt einen `MeasureInvite`-Token mit `INVITE_SECRET` (gleiche
Link-Basis `MEASURE_LINK_BASE` wie `mint-measure-invite`) und trägt ihn in die
Tabelle `measure_invites` ein: die id (`#b24c52c0`, überall sichtbar) und
optional der Name der eingeladenen Person (max. 40 Zeichen, füllt nur das
Namensfeld der Messseite vor). Ein Ablaufdatum gibt es nicht: Der Link gilt, bis
du ihn widerrufst.

Über der Liste steht eine Checkbox **Blind**: sie stellt alle Links der Tabelle
(einschließlich Kopier-Button) auf den Blindtest um, also `&test=blind`
angehängt, ohne Flug und ohne Rückmeldung (siehe
[Mess-Sandbox](#mess-sandbox-measure)); ohne Haken startet der geführte Test.
Ein Testmodus wird **nicht** an der Einladung gespeichert — es ist derselbe
Token, und welcher Test tatsächlich gelaufen ist, sagt das Protokoll des
hochgeladenen Ergebnisses (`guided-v3` oder `blind-v1`). Die Tabelle zeigt
Name, wer ihn erzeugt hat (GitHub-Login, `Kommandozeile` für `created_by: 0`),
das Datum, die Zahl der Uploads (verlinkt auf die gefilterte Ergebnisliste), den
Status (Aktiv/Widerrufen; Alt-Einträge mit abgelaufenem Datum sagen
„Abgelaufen“) und den Link. `mint-measure-invite [name]` auf der Kommandozeile
gibt beide Links aus.
**Widerrufen** setzt `revoked_at`; `POST /api/measurements` antwortet dann mit
**403**. Unbekannte und widerrufene Einladungen werden abgelehnt —
`mint-measure-invite` trägt seine Einladung deshalb in die Datenbank ein
(`created_by: 0`).

**Ergebnisse** listet die Zeilen aus `measurements` (neueste zuerst) mit ID,
Einladung (`#id` und Name), Protokoll, Name, Größe und Datum;
`?invite=<8 hex>` filtert auf eine Einladung (der Hinweis über der Liste führt
zurück zu allen), `GET /admin/measurements/<id>` liefert das gespeicherte JSON
als `application/json` mit
`Content-Disposition: attachment; filename="measurement-<id>.json"`. Die Route
nimmt nur die numerische ID, alles andere ist 404.

Das Schema steht in `server/migrations/` und wird beim Start angewendet
(`sqlx::migrate!`, eingebettet in das Binary); `0002_invite_name.sql` macht aus
`label` den optionalen `name` und `expires_at` nullable, ohne die schon
eingespielte `0001_init.sql` anzufassen:

- `admins` — `github_id` (unique, null bis zur E-Mail-Bindung), `login`,
  `email` (unique, klein geschrieben), `added_by`, `added_at`
  (`CHECK (github_id IS NOT NULL OR email IS NOT NULL)`)
- `measure_invites` — `id` (die Invite-ID aus dem Token), `name` (optional),
  `created_by`, `created_at`, `expires_at` (nur noch bei Alt-Einträgen gesetzt),
  `revoked_at`. Kein Testmodus: `0004_invite_blind.sql` hatte eine
  `blind`-Spalte angelegt, `0005_drop_invite_blind.sql` nimmt sie wieder weg —
  der Link ist für beide Tests derselbe
- `measurements` — `id` (bigserial), `invite_id` (FK), `created_at`,
  `protocol`, `name`, `size_bytes`, `body` (jsonb), Indizes auf `invite_id` und
  `created_at`
- `admin_keys` (`0003_admin_keys.sql`) — `github_id` (nicht der `admins`-FK:
  Bootstrap-Admins haben keine Zeile), `login`, `name`, `key_hash` (SHA-256,
  unique), `prefix` (die ersten Zeichen des Tokens für die Liste), `created_at`,
  `last_used_at`, `revoked_at`; Index auf `github_id`
- `users` + `user_connections` (`0006_users.sql`) — `users.id` (bigserial),
  `login`, `created_at`, `deleted_at` (soft delete); `user_connections` mit
  `user_id` (FK, cascade), `provider` (`github`/`lichess`), `provider_id`,
  `login`, `created_at`, `UNIQUE (provider, provider_id)` und
  `UNIQUE (user_id, provider)`

Alle Zeiten sind Unix-Sekunden in `bigint`. Sessions und Raumeinladungen bleiben
signierte Tokens ohne Tabelle; die Konten und Verbindungen stehen in der
Datenbank.

### MCP (`/mcp`)

Derselbe Server spricht MCP, damit ein Agent (Claude Code, opencode, …) die
Messungen lesen und Einladungen anlegen kann, ohne dass jemand durch die Seiten
klickt. Der Zugang ist ein **API-Schlüssel**, den ein Admin unter
`/admin/keys` anlegt: der Token wird dort genau einmal angezeigt (gespeichert ist
nur sein SHA-256 und ein kurzes Präfix `flc_…` für die Liste), „Widerrufen“
macht ihn sofort ungültig.

- **Transport:** JSON-RPC 2.0 per `POST /mcp`, ein Aufruf pro Request, ohne
  Session und ohne SSE-Stream — also die zustandslose Hälfte von MCPs
  „Streamable HTTP“, die jeder Client versteht. `GET`/`DELETE` antworten `405`
  (es gibt nichts zu pushen), Notifications `202`, JSON-RPC-Fehler kommen mit
  HTTP 200, fehlender oder unbekannter Schlüssel mit `401` + `WWW-Authenticate`.
- **Rechte:** Der Schlüssel sagt nur *wer*. Bei jedem Aufruf wird erneut geprüft,
  ob die GitHub-ID hinter dem Schlüssel noch Admin ist (`Admin::is_admin`, wie
  bei den Seiten) — wer die Rechte verliert, dessen Schlüssel sind sofort tot,
  ohne dass jemand sie anfassen muss. `last_used_at` wird bei jedem Aufruf
  mitgeschrieben.
- **Werkzeuge:**
  - `list_invites` — alle Einladungen mit Upload-Zahl und beiden Links
  - `create_invite` (optional `name`) — neue Einladung, gibt id, `link` und
    `blind_link` zurück
  - `revoke_invite` (`invite_id`)
  - `list_measurements` (`invite_id?`, `limit?`) — nur Metadaten
  - `get_measurement` (`id`) — ein Dokument mit vollem JSON-Body
  - `export_measurements` (`invite_id?`, `limit?`, Standard 10, max. 50) —
    mehrere Dokumente mit Body in einem Aufruf
- Der Endpunkt hängt am Admin-Unterbau: ohne `DATABASE_URL` antwortet er `503`
  wie die Seiten, und `create_invite` braucht `INVITE_SECRET` (sonst lässt sich
  kein Link signieren). Er läuft neben dem Admin-Router, weil er keinen
  Session-Cookie hat, sondern den Bearer-Token.

Ein Client trägt das als entfernten MCP-Server ein, zum Beispiel:

```jsonc
// Claude Code / Claude Desktop (mcpServers) oder opencode (mcp)
{
  "type": "http",
  "url": "https://fling-chess.rcbnet.work/mcp",
  "headers": { "Authorization": "Bearer flc_…" }
}
```

```
# einmal von Hand prüfen
curl -s https://fling-chess.rcbnet.work/mcp \
  -H "Authorization: Bearer flc_…" -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{}}}'
```

### Sicherheit

- `/auth` und `/admin` bekommen **keine CORS-Header** (die CORS-Layer liegt nur
  auf der API). Alle ändernden Requests sind POST aus einem Formular, und
  `Origin` bzw. `Referer` muss zu `PUBLIC_BASE_URL` passen, sonst 403 — bei
  `SameSite=Lax` ist das die eigentliche CSRF-Absicherung.
- Alle Werte in den Seiten werden HTML-escaped; die Seiten sind serverseitig
  gerendert, JavaScript gibt es nur für den Kopier-Button.
- API-Schlüssel liegen nur als SHA-256 in der Datenbank (`admin_keys`), der
  Token selbst existiert nur im Browser des Admins, einmal angezeigt. Kein
  Keychain, kein „Token nochmal zeigen“: verloren heißt widerrufen und neu
  anlegen.
- `DATABASE_URL` ist die einzige Zustandsablage: Admins, Einladungen und
  Messungen überleben ein Deploy, weil sie in PostgreSQL stehen, nicht im
  Container. Ohne Datenbank laufen nur Spiel und Login.
- **Spieler-Login auf derselben Domain:** Frontend und API laufen seit dem
  eigenen nginx-Container unter `fling-chess.rcbnet.work`, das `fc_session`-Cookie
  ist dort also kein Third-Party-Cookie mehr. Der Transport bleibt trotzdem
  getrennt: Admin-Seiten laufen über das HttpOnly-Cookie, das Spiel über
  `Authorization` bzw. die erste WebSocket-Nachricht. Beide tragen denselben
  `Session`-Token (`k`, `sub`, `login`, `e`), nur mit verschiedenen Schlüsseln
  je Aufgabe.

### Einen Bereich ergänzen

`server/src/admin/<bereich>.rs` anlegen mit einer `pub fn router() ->
Router<Admin>` (Pfade unter `/admin/...`, Handler mit `State<Admin>` und
`Extension<Session>`), dann in `server/src/admin/mod.rs` ein `mod <bereich>;` und
ein `.merge(<bereich>::router())` ergänzen — Login und Session kommen aus
`server/src/auth/`, die Rechteprüfung (`RequireAdmin`), 503- und CSRF-Prüfung,
Navigation und Layout vom Unterbau in `admin/mod.rs` und `html.rs`. Neue Daten
bekommen eine Tabelle in `server/migrations/` und ihre Queries in `db.rs`
(`sqlx::query` mit `.bind()`, keine `query!`-Makros: die brauchen beim Bauen eine
Datenbank).

## Wie es gebaut ist

- `src/main.ts` – Board, Pointer-Handling, Feld-Highlight, optionales SVG-Overlay
  für Pfeil, Flugbahn und Zug-Hinweise. Das Overlay hat `viewBox="0 0 8 8"`,
  also **1 Einheit = 1 Feld**. `pointermove` wird per `requestAnimationFrame`
  gedrosselt, die Wurfgeschwindigkeit kommt dagegen aus den rohen Pointer-Events
  (feiner aufgelöst). Die Brett-Maße werden pro Geste einmal gecacht
  (`getBoundingClientRect` pro Event würde Layout erzwingen), Positionen laufen
  über `transform`.
- `src/fling.ts` – die Wurf-Physik als reine Funktion/Klasse ohne DOM, von
  Einzelspieler **und** Mehrspieler benutzt: 4-ms-Substeps, Coulomb-Reibung
  (`18 + 64 * Reibung` Felder/s²), Wände, Kollisionen, Ruhepunkt mit 0,8 Feldern
  Fangradius. Genau dieselben Regeln stehen in `server/src/fling.rs`.
- `src/ball.ts` – die Wurfmodelle als reine, DOM-freie Klasse
  (`BallDrag` = Gummiband mit semi-implizitem Euler in 2-ms-Schritten,
  `averageVelocity` = der Schnitt des Wischs (Standard), `legacyVelocity` = die
  alte 110-ms-Schätzung, dazu die gemeinsame
  `ReleaseModel`-Schnittstelle). Brett, Prototyp, Messseite und die
  Mess-Auswertung benutzen genau diesen Code.
- `src/online/board.ts` – die Brett-Klasse der Online-Seite; `src/sandbox/main.ts`
  benutzt sie mit zusätzlichen Optionen (`friction`, `factor`, `maxGesture`) für
  den Zugzeit-Turbo und entscheidet die Züge lokal.
- `src/online/identity.ts` – Identität des Browsers: Login-Session über
  `/auth/me` (GitHub/Lichess), sonst Gast-Token (`localStorage`, Erneuerung eine
  Woche vor Ablauf); `net.ts` schickt den Token als erste Websocket-Nachricht,
  `api.ts` hält die API-Basis. `account.html`/`src/account/main.ts` sind der
  Kontobereich (Verbindungen verknüpfen/entfernen, Konto löschen).
- `src/chess/engine.ts` – kleiner vollständiger Regelteil (Rochade, en passant,
  Umwandlung, Schach/Matt/Patt), verifiziert per Perft (Startstellung, Kiwipete,
  Bauernendspiel, Umwandlungsstellung).
- `scripts/perft.ts` – der Perft-Check.
- `scripts/ball-check.ts` – prüft die Wurfmodelle: Ruhe, konstantes Tempo,
  Sprungantwort ohne Überschwingen, `aMax`, Wandklemme, dass `legacy` exakt
  die alten Zahlen liefert, und `avg` (Pause vorher, Abbremsen am Ende, Ruhe,
  Fenster) (`npm run ball`).
- `scripts/measure-eval.ts` – die Offline-Auswertung der Mess-Sandbox: dieselben
  Gesten durch mehrere Wurfmodelle, Trefferquote und Fehler pro Distanz, dazu
  das Ball-Raster über τ und aMax.
- `fixtures/flights.json` – 21 Wurf-Fälle (1- und 2-Feld-Würfe, Überschießen,
  Kollisionsschlag, Blockade, überflogene eigene Figuren, Wand, Reibungs-
  Extreme). `npm run flights` prüft sie in TypeScript, `cargo test` in Rust;
  `npm run flights:gen` schreibt die Datei aus `src/fling.ts` neu.

Brettgröße: `min(88vmin, 100dvh - 8.5rem, 660px)` — passt immer in den Viewport.

## Bewusst weggelassen

- Umwandlung wird automatisch zur Dame (kein Auswahl-Dialog).
- Im Einzelspieler: keine Uhr, keine Notationsliste, kein Sound, keine Engine.

## Multiplayer

Zwei Personen spielen über einen Link, **die Wurf-Physik rechnet der Server**:
der Client schickt nur den Impuls, das Landefeld wird aus `vx, vy` neu berechnet.
Ein Client kann also kein Zielfeld fälschen.

### Starten

**Entwicklung** (drei Terminals, weil Matchmaker und Spielserver getrennt sind):

```bash
# Terminal 1 – Rust-Spielserver (Port 8080, standardmäßig)
cd server && cargo run

# Terminal 2 – Matchmaker (Port 8081): Gast-Tokens, Räume, Queue
cd matchmaker && cargo run
# beide brauchen dasselbe SESSION_SECRET (Sessions + interner Header) und
# dasselbe INVITE_SECRET (Raumeinladungen), sonst passen die Tokens nicht
# zusammen. Lokal genügt PUBLIC_BASE_URL=http://localhost:… für die
# Dev-Fallbacks

# Terminal 3 – Vite mit Proxy für /api, /ws und /queue
FLING_CHESS_MM=http://127.0.0.1:8081 npm run dev
# → http://localhost:5173/ (Spiel), /prototype.html, /sandbox/
```

Wer nur zusehen will, braucht keinen Matchmaker: `npm run dev` allein reicht,
ein `?g=<id>`-Link öffnet die Partie dann als Zuschauer (die Lobby-Buttons
melden, dass kein Matchmaker erreichbar ist).

**Produktion**:

```bash
npm run build          # schreibt dist/ (Spiel, Prototyp, Sandkasten)
cd server && cargo run --release
# → http://localhost:8080/  (Spiel), /prototype.html, /sandbox/
```

Der Server liefert `dist/` selbst aus, sobald der Ordner existiert (gesucht wird
`./dist` und `../dist`, damit `cd server && cargo run` genauso funktioniert).
`PORT` überschreibt den Port (Default 8080). Der Vite-Proxy zeigt auf
`http://127.0.0.1:8080` und für `/api/guest`, `/api/rooms` und `/queue` auf
`FLING_CHESS_MM` (Standard: dieselbe Adresse wie `FLING_CHESS_SERVER`; lokal
also `FLING_CHESS_MM=http://127.0.0.1:8081`, wenn der Matchmaker mitläuft); mit
`FLING_CHESS_SERVER=http://127.0.0.1:8098 npm run dev` lässt er sich umbiegen.

Ist Port 8080 schon belegt (auf diesem Rechner läuft dort z. B. ein
`npx serve`), einfach einen anderen nehmen — Server und Proxy müssen zusammen
passen:

```bash
PORT=8098 cargo run --release            # im server/-Ordner
FLING_CHESS_SERVER=http://127.0.0.1:8098 npm run dev
```

### Spielen

`/` (Startseite) zeigt die Lobby mit zwei Wegen ins Spiel; `/prototype.html`
ist der alte Einzelspieler-Prototyp, `/sandbox/` der Sandkasten:

- **Gegner einladen:** `POST /api/rooms` beim Matchmaker legt eine Partie an,
  du bekommst den **weißen** Sitz und einen Link mit einer signierten
  **Raumeinladung** für den freien **schwarzen** Sitz („Link kopieren“ im Kopf
  des Bretts). Nur wer diese Einladung hat, bekommt den Sitz; wer die Spiel-ID
  kennt, kann zusehen. Ein zweiter Button kopiert einen **Zuschauer-Link** —
  der lädt ausdrücklich nur zum Zuschauen ein, auch wenn noch ein Sitz frei ist.
- **Zufälliger Gegner:** `WS /queue` beim Matchmaker; sobald zwei warten,
  paart er sie und schickt beiden ihre Partie zurück.

Nach der Partie bleiben beide Wege direkt erreichbar („Neues Spiel“ /
„Zufälliger Gegner“ unter dem Brett); „Lobby“ führt zurück. Beide Seiten haben
**1:00 Minute** Bedenkzeit ohne Inkrement; die Uhr läuft serverseitig, angezeigt
wird sie lokal mitgezählt. Solange der zweite Spieler fehlt, steht „Warte auf
Gegner“.

Sitze hängen nicht mehr an einem Sitzplatz-Ticket, sondern an einer
**Session**: In der Lobby kann man sich mit **GitHub** oder **Lichess**
anmelden (`/auth/...`, Session-Cookie `fc_session`, 7 Tage; `/auth/me` liefert
den Token fürs Spiel); ohne Login holt sich der Browser einmalig ein Gast-Token
(`POST /api/guest`, signiert mit `SESSION_SECRET`, 90 Tage gültig) und behält
es in `localStorage` (`arrowchess:identity`). Beide enthalten nur eine stabile
`sub` — `g:` + 22 Zeichen, `u:<Konto-ID>` (bzw. ohne Datenbank `gh:<id>` /
`li:<id>`) — keinen Sitz. Für das Spiel ist alles gleichwertig, die Rolle hängt
allein an der `sub`; der Login-Name wird zusätzlich für die Anzeige an den Uhren
mitgegeben (Gäste haben keinen).
Der Matchmaker sagt dem Spielserver über die interne Schnittstelle
(`x-internal-secret`, ein aus `SESSION_SECRET` abgeleiteter Schlüssel), welche
`sub` mit welchem Namen welchen Sitz bekommt, und der Spielserver merkt sich
das pro Partie:

- Der Client behauptet nie, wer er ist; er schickt nur sein Token. Welche
  Rechte (ziehen, werfen, Barriere, Umwandlung, Revanche) jemand hat, ergibt
  sich ausschließlich aus der Zuordnung `sub → Sitz`.
- **Zweiter Socket derselben `sub`:** wird abgelehnt, solange der erste noch
  lebt (Server-Ping, 2 s auf Pong). Die zweite Seite zeigt „Sitz in einem
  anderen Fenster“ und verbindet nicht weiter.
- Antwortet der alte Socket nicht (Zombie nach Verbindungsabbruch), **übernimmt**
  der neue ihn sofort; ein Reload desselben Tabs (gleiche `sid`) sowieso.
- Dieselbe `sub` bekommt immer **ihren** Sitz zurück und nie beide (außer mit
  `ALLOW_SELF_PLAY=1`, z. B. für Tests).
- Eine **Raumeinladung** gilt einen Tag und ist an Spiel und Sitz gebunden
  (`{k:"room", g, r:"W"|"B"|"spectator"}`). Sie sitzt beim ersten Beitritt eine
  `sub` auf den Sitz; danach ist sie für andere wertlos, die eigene `sub` kommt
  damit weiter hinein.

In der Adresszeile steht nur noch die Spiel-ID, im `localStorage` liegen nur
das Gast-Token und diese ID — keine Sitz-Ausweise, nichts zu fälschen, nichts,
was abläuft. „Letzte Partie fortsetzen“ merkt sich allein die ID, den Sitz
entscheidet der Server.

Gezogen wird nur per Wurf: eine Wischbewegung, losgelassen wird spätestens
nach **250 ms** (oder am Wischlimit; im Ball-Modell erst nach mindestens
**400 ms** bzw. **2 Feldern**, siehe [Wurfmodelle](#wurfmodelle)). Klicks und
langsame Züge bewegen nichts,
eine Flugbahn-Vorschau gibt es nicht. Den Impuls liefert das eingestellte
Wurfmodell — online ist das `avg` (siehe [Wurfmodelle](#wurfmodelle),
umschaltbar mit `?model=legacy` oder `?model=ball`); der Server bekommt nur `vx`/`vy` und rechnet
den Flug selbst, das Protokoll bleibt also unverändert. Die Zug-Hinweise
(`?hints=1`) gelten auch hier. Der eigene Wurf wird
sofort lokal animiert, die Bestätigung des Servers holt den Stand danach per
FEN nach; der gegnerische Wurf wird aus `last.from/vx/vy` nachgespielt.

Der Modus ist für beide Seiten fest verdrahtet, damit Client und Server
dieselbe Bahn rechnen:

| Einstellung | Wert |
| --- | --- |
| Faktor | **1,0** (keine Zeitrampe) |
| Max. Wischweg | **0,5 Felder**, danach wird automatisch losgelassen (Ball-Modell: mindestens **2 Felder**, sonst reicht der Anlauf nicht für einen Wurf) |
| Reibung | **0,1** |
| Flugbahn-Vorschau | aus |
| Wurf-Frist | **250 ms** ab Greifen; danach wird automatisch mit der aktuellen
  Geschwindigkeit losgelassen (Ball-Modell: mindestens **400 ms**) |

### Regeln

- **Schwarz sieht von Schwarz aus.** Das Brett wird für Schwarz um 180° gedreht
  (Figuren bleiben aufrecht), Bedienung und Zielfelder entsprechend gespiegelt.
- **König schlagen statt Matt.** Es gibt kein Schach und kein Matt: Ein Zug,
  der den eigenen König im Schach lässt, ist erlaubt, und wer den gegnerischen
  König schlägt, gewinnt sofort (`1-0` / `0-1`).
- **Fehlwurf: der Zug bleibt.** Kommt der Wurf auf keinem legalen Zielfeld zur
  Ruhe (zu kurz, zu weit, an einer Wand), rutscht die Figur zurück und du darfst
  erneut werfen — nur die eigene Uhr läuft weiter. So bestraft ein schlechter
  Wurf nicht zusätzlich mit Zugverlust.
- **Der Flug kostet keine Zeit.** Ein erfolgreicher Wurf bekommt die simulierte
  Flugdauer wieder auf die Uhr gutgeschrieben (maximal die Zeit, die der Zug
  bis dahin schon gedauert hat). Nur die Bedenkzeit zählt, nicht die Animation.
  Ein Fehlwurf wird nicht gutgeschrieben.
- **Barriere (Verteidigung).** Wer **nicht** am Zug ist, darf während des
  gegnerischen Zuges per Drag eine Barriere ziehen: entweder eine Kante
  zwischen zwei Ecken eines Feldes (horizontal/vertikal) oder eine Diagonale
  zwischen zwei diagonal benachbarten Feldmittelpunkten. Der Werfer sieht sie
  erst in dem Moment, in dem sein Wurf sie trifft — bis dahin ist sie auf
  seinem Brett unsichtbar (nur der Verteidiger sieht sie sofort). Ein Wurf
  prallt daran ab, ohne Geschwindigkeit zu verlieren (der
  Geschwindigkeitsvektor wird negiert). Pro gegnerischem Zug
  gibt es eine Barriere; neu ziehen ersetzt sie. Sie verschwindet, sobald der
  Zug ausgeführt ist — auch wenn der Wurf danebengeht (dann wird der Wurf
  zurückgesetzt und der Verteidiger darf sie für den nächsten Versuch neu
  ziehen).
- **Beförderung wie bei Lichess.** Erreicht ein Bauer die letzte Reihe, wartet
  der Zug: Auf dem Zielfeld erscheint die Auswahl Dame/Turm/Läufer/Springer,
  erst danach ist der Gegner dran. In der FEN steht der Bauer bis zur Auswahl
  noch auf seinem Startfeld; `state.promotion` sagt, wo er landet.
- **Revanche.** Nach der Partie können beide „Revanche" wählen; dann startet
  dieselbe Partie neu (gleiche Sitze, gleiche Sessions) mit **getauschten
  Farben**.
- **Kein Patt, kein Remis.** Übrig bleibt der Zeitablauf: wem die Uhr ausgeht,
  verliert.

### Protokoll

Websocket-Textframes, JSON. **Die erste Nachricht ist immer die Session** —
Browser können bei WebSockets keine Header setzen, und ein Token in der URL
landete in jedem Zugriffslog:

```
Client → Server   {"type":"auth","token":"<Session-Token>"}   (als erste Nachricht)
                  {"type":"throw","from":<0..63>,"vx":<f>,"vy":<f>}
                  {"type":"drop","from":<0..63>,"to":<0..63>}
                  {"type":"promote","piece":"q"|"r"|"b"|"n"}
                  {"type":"ping"}
Server → Client   {"type":"welcome","seat":"w"|"b"|"spec","game":"<id>","state":{...}}
                  {"type":"state", <state>}
                  {"type":"error","message":"..."}
                  {"type":"pong"}
```

Ohne gültige Session, ohne Sitz in dieser Partie oder ohne `auth`-Nachricht
innerhalb von **3 s** ist der Socket Zuschauer (`"seat":"spec"`). Die `welcome`
verrät keine `sub` — der Client erfährt nur seine Rolle.

`state` ist

```json
{
  "fen": "rnbqkbnr/... w KQkq - 0 1",
  "turn": "w",
  "status": "waiting|playing|over",
  "result": null,
  "clock": { "w": 60000, "b": 60000 },
  "last": { "from": 52, "to": 36, "vx": 0, "vy": -9.88, "thrown": true, "ts": 1765... },
  "promotion": null,
  "rematch": { "w": false, "b": false },
  "barrier": null,
  "colors": { "w": "w", "b": "b" },
  "players": { "w": "Alice", "b": null }
}
```

`result` ist `"1-0"` oder `"0-1"` (König geschlagen oder Zeitablauf), sonst
`null`; Remis gibt es nicht. `last.to` ist `null`, wenn der Wurf danebenging
oder blockiert wurde; `last` ist `null` vor dem ersten Zug. `promotion` ist
entweder `null` oder `{"from":52,"to":4,"color":"w"}`: dann wartet der Zug auf
ein `promote` des Spielers, dessen Farbe dort steht. `players` trägt den
Anzeigenamen je Farbe (`null` für Gäste); bei einer Revanche wandern die Namen
mit den Sitzen, also mit der Farbe. `colors` sagt, welche Farbe jeder Sitz
spielt (eine Revanche tauscht sie).

`barrier` ist `null` oder `{"x1":4,"y1":5,"x2":5,"y2":5}` (Felder 0..8) — die
Barriere der aktuellen Verteidigung. `{"type":"barrier","x1":…,"y1":…,"x2":…,"y2":…}`
setzt sie (nur der Verteidiger, nur eine pro Zug), `{"type":"rematch"}` stimmt
einer Revanche zu.

`{"type":"promote","piece":"n"}` gilt nur für den ausstehenden Zug; die FEN
zeigt den Bauern bis dahin noch auf `from`. Falscher Sitz, falscher Zug oder
Unsinn im JSON kommen als `{"type":"error"}` zurück.

HTTP am Spielserver: `POST /api/games` → `{"id":"...","seat":"w"|null}`
(intern: braucht `X-Internal-Secret` mit dem aus `SESSION_SECRET` abgeleiteten
Schlüssel; mit `Authorization: Bearer <Session>` gehört dem Ersteller sofort der
weiße Sitz — so lässt sich auch ohne Matchmaker lokal eine Partie starten),
`GET /api/games/:id` → `{"id":"...","state":{...}}` (404 wenn unbekannt),
`GET /api/health`.

Der Sitz-Endpunkt ist rein intern: `POST /api/games/:id/seats` mit
`{"seat":"w"|"b","sub":"...","name":"Alice"|null,"exact":true|false}` (ohne
`seat`: der erste freie) → `{"seat":"w"|"b"|null,"player":true|false}`. `name`
ist der Login-Name für die Uhren und fehlt bei Gästen. `null` heißt „kein Sitz“
= Zuschauer; dieselbe `sub` bekommt ihren Sitz zurück. Mit `"exact":true` wird
nie auf den anderen Sitz ausgewichen (`"seat":null` plus `exact` ist dann nur
die Frage „hat diese `sub` hier einen Sitz?“).

Matchmaker (eigener Prozess, öffentlich unter `/api` und `/queue`):

```
POST /api/guest   (Bearer = erneuern)
                  → {"token":"…","sub":"g:…","exp":<unix>}
POST /api/rooms   → {"game":"...","seat":"w","ws":"wss://…/ws/<id>",
                     "link":"https://…/?g=<id>&i=<Raumeinladung>",
                     "spectator_link":"https://…/?g=<id>&i=<Zuschauer-Einladung>"}
POST /api/rooms/<id>/join   {"invite":"<Raumeinladung aus ?i=>"} (optional)
                  → {"game":"...","seat":"w"|"b"|null,"ws":"wss://…/ws/<id>"}
GET  /api/health  → {"ok":true,"queued":<n>}
WS   /queue       (erste Nachricht: {"type":"auth","token":"…"})
                  → {"type":"matched","game":"…","seat":"w"|"b","ws":"wss://…"}
                    {"type":"error","message":"…"}
```

`POST /api/guest` ohne Token erzeugt einen neuen Gast (max. 30 pro IP und
Stunde), mit gültigem `Authorization: Bearer` gibt es ein neues Token mit
**derselben** `sub`. `/api/rooms` und `/api/rooms/<id>/join` ohne gültige
Session antworten `401`, `/queue` schließt den Socket mit Begründung.

Der Beitritt vergibt einen Sitz **nur** mit gültiger Raumeinladung für dieses
Spiel (Signatur, Art, Ablauf, Spiel-ID geprüft): `r:"W"|"B"` gibt genau diesen
Sitz, `r:"spectator"` gibt keinen. Ohne Einladung — nur Spiel-ID, abgelaufen,
falsches Spiel, Messungs-Einladung — bekommt nur einen Sitz zurück, wer dort
schon einen hat, sonst schaut man zu. Eine Sitz-Einladung ist damit eine
Einladung zum Mitspielen, kein allgemeiner Schlüssel: sobald eine `sub` den
Sitz hat, bringt sie fremden nichts mehr.

### Tests

```bash
npm run flights          # Wurf-Fixtures in TypeScript
npm run ball             # Schnitt, Legacy, Gummiband (Ruhe, Tempo, aMax, Wand, Band, Grenzen, alte Werte)
cargo test --workspace   # Perft, Fixtures, Spiel-Logik, Sessions, Einladungen
npm run build            # Typecheck + Build aller Seiten
npm run smoke            # Spielserver: Session, Sitze, Wurf, Fehlwurf, Reconnect
npm run smoke:mm         # Matchmaker: Gast-Token, Room-Link und Zufalls-Queue
```

`scripts/ws-smoke.mjs` startet sich den Server selbst auf Port 8099, signiert
zwei Gastsessions mit `SESSION_SECRET`, legt eine Partie an, setzt den zweiten
Gast über `POST /api/games/:id/seats`, verbindet beide plus einen Zuschauer,
wirft e2–e4, prüft dass beide Sockets denselben Zug sehen, dass ein zweiter Wurf
von Weiß abgelehnt wird, dass ein Zuschauer weder ziehen noch eine Barriere
ziehen kann und dass ein Reconnect mit derselben `sub` den Sitz behält.
`scripts/mm-smoke.mjs` fährt Spielserver und Matchmaker hoch und prüft
Gast-Token (ausgeben/erneuern), Raum erstellen + beitreten (Creator Weiß, Freund
per Sitz-Einladung Schwarz, Dritter Zuschauer), dass nur Spiel-ID, Zuschauer-,
Messungs- und abgelaufene Einladung keinen Sitz geben, und die Queue.

### Grenzen

- Partien liegen im Speicher (`HashMap`), Konten mit ihren OAuth-Verbindungen
  in PostgreSQL (`users`, `user_connections`); sonst gibt es keine
  Profildaten. Gäste bleiben gleichwertig. Ein Neustart des Servers löscht
  alle Partien — ein alter Link öffnet dann eine neue, leere Partie mit
  derselben ID (jede unbekannte ID wird beim Verbinden angelegt).
- Reconnect über die Session (Reload, kurzer Verbindungsabbruch); die Seite
  verbindet automatisch neu. Ein Sitz bleibt der `sub` zugeordnet, auch wenn
  der Socket weg ist — die Uhr läuft weiter, notfalls verliert man auf Zeit.
- Zwei gleichzeitig offene Fenster mit derselben Session: das zweite wird
  abgewiesen („Sitz in einem anderen Fenster“), bis das erste geschlossen ist.
- Kein Rematch mit demselben Gegner: nach der Partie gibt es einen neuen
  Challenge-Link oder die Queue. Kein Rating, keine Partiehistorie/Statistik;
  Login dient der Anzeige des Namens und dem Verknüpfen von Providern im
  Kontobereich.
- Keine Rematch-Funktion, keine Zugliste, kein Chat, keine Haltezeit-Grenze
  (die ist im Einzelspieler optional, im Netz nicht eingebaut).
- Das Brett ist für beide immer aus Weiß-Sicht (keine gespiegelte Ansicht).
- Bei Zeitablauf entscheidet der Server (Tick alle 200 ms); die Anzeige kann
  dadurch um Sekundenbruchteile danebenliegen.
- Während einer offenen Beförderung läuft die Uhr des Spielers weiter; wer sie
  verstreichen lässt, verliert auf Zeit.

## Lizenz

AGPL-3.0-or-later — siehe [LICENSE](LICENSE). Wer den Server als Dienst
anbietet und ihn verändert, muss die Änderungen unter derselben Lizenz
offenlegen.

## Deployment

- **Frontend:** <https://fling-chess.rcbnet.work> (Spiel) und `/sandbox/`,
  `/measure/`, `/prototype.html` — ein eigener nginx-Container
  (`fling-chess-web`) mit `dist/`, gebaut von `.github/workflows/web.yml` bei
  jedem Push auf `main` (nur Frontend-Pfade) als
  `ghcr.io/relacibo/fling-chess-web:latest`. Build mit `BASE_URL=/` und **ohne**
  `VITE_API_BASE`/`VITE_WS_BASE`: Frontend und API liegen auf derselben Domain,
  leere Werte heißen same-origin. Traefik verteilt die Pfade — `/api/*` und
  `/queue` an `fling-chess-mm`, `/ws`, `/auth/*`, `/admin*`, `/mcp` und
  `/api/measurements` an `fling-chess`, alles andere an `fling-chess-web`.
  nginx selbst proxyt nichts.
- **Spielserver + Matchmaker:** beide auf `ovilava` hinter Traefik:
  `fling-chess` (WebSocket unter `/ws/:id`) und `fling-chess-mm`
  (`/api/guest`, `/api/rooms`, `/api/health`, `/queue`). Beide bekommen
  `SESSION_SECRET` (Sessions, OAuth-State und der interne Header) und
  `INVITE_SECRET` (Mess- und Raumeinladungen) aus
  `/home/reinhard/docker/fling-chess.env` — die Werte müssen auf **beiden**
  Services gleich sein, sonst passen Tokens und interner Header nicht zusammen.
  `ALLOWED_ORIGINS=https://fling-chess.rcbnet.work` schadet nicht, ist für das
  eigene Frontend aber nicht mehr nötig (same-origin braucht kein CORS); der
  Matchmaker braucht zusätzlich `PUBLIC_APP_URL=https://fling-chess.rcbnet.work/`
  für die Raum-Links. Hinter Traefik setzt
  der Matchmaker `TRUST_FORWARDED=1`, damit das Gast-Limit pro IP die echte
  Client-Adresse sieht (`X-Forwarded-For`, erster Eintrag).
  Nur `fling-chess` bekommt zusätzlich `/home/reinhard/docker/fling-chess-admin.env`
  (`GITHUB_CLIENT_ID`, `GITHUB_CLIENT_SECRET`, `LICHESS_CLIENT_ID` z. B.
  `fling-chess.rcbnet.work`, `PUBLIC_BASE_URL=https://fling-chess.rcbnet.work`,
  `ADMIN_GITHUB_IDS`) und `DATABASE_URL`. Ein eigener
  Traefik-Router (`fling-chess-app`, Priorität 30) schickt `/admin`, `/auth`,
  `/mcp` und `/api/measurements` an `fling-chess` — ohne ihn landeten sie beim
  Matchmaker, der sonst alles unter `/api` bekommt.
  Das Image `ghcr.io/relacibo/fling-chess-server:latest` baut
  `.github/workflows/server.yml` und deployt beide Services per SSH (nur bei
  Änderungen an `server/`, `matchmaker/`, `protocol/`, `Cargo.*` — ein Neustart
  beendet laufende Partien).
- **Datenbank:** Der Spielserver braucht einen eigenen Postgres (Admins,
  Einladungen, Messungen und Konten mit OAuth-Verbindungen). Läuft im
  Docker-Netz schon einer, bekommt er dort eine eigene Datenbank und einen
  eigenen Nutzer — kein Superuser, kein fremdes Schema:

  ```sql
  CREATE USER fling WITH PASSWORD '…';
  CREATE DATABASE fling OWNER fling;
  ```

  `DATABASE_URL=postgres://fling:…@postgres:5432/fling` zeigt darauf; die
  Migrationen (`server/migrations/`) laufen beim Start, ein Volume im Container
  ist nicht mehr nötig — Admins, Einladungen, Messungen und Konten liegen in der
  Datenbank. Fehlt `DATABASE_URL`, startet der Server trotzdem: Spiel und Login
  gehen (stateless), `/admin`, der Kontobereich und `POST /api/measurements`
  antworten **503 „storage not configured“**. Eine gesetzte, aber nicht
  erreichbare Datenbank bricht den Start dagegen ab.
- **Lokal** bleibt alles relativ: Vite proxyt `/api` und `/ws` an
  `FLING_CHESS_SERVER` (Standard `http://127.0.0.1:8080`) und `/api/guest`,
  `/api/rooms` sowie `/queue` an `FLING_CHESS_MM` (Standard: dieselbe Adresse —
  lokal also `FLING_CHESS_MM=http://127.0.0.1:8081` setzen, wenn der Matchmaker
  mitläuft). Lokal liefert der Release-Server `dist/` noch selbst aus
  (ServeDir-Fallback), in Produktion macht das `fling-chess-web`.

Frontend-Image von Hand (dasselbe, das `.github/workflows/web.yml` baut; `/account.html` ist eine weitere statische Seite in `dist/`):

```bash
podman build -f web/Dockerfile -t fling-chess-web .
BASE_URL=/ npm run build     # ohne VITE_API_BASE/VITE_WS_BASE: same origin
```

Beide Dienste lesen **`SESSION_SECRET`** und **`INVITE_SECRET`**. Daraus werden
per HMAC-SHA256 getrennte Schlüssel abgeleitet (`"session"`, `"oauth-state"`,
`"internal"` bzw. `"invite"`), damit ein Token der einen Aufgabe nie als Token
einer anderen gilt. Fehlt einer der beiden Werte und ist `PUBLIC_BASE_URL` nicht
lokal (`http://localhost…`, `http://127.0.0.1…`), bricht der Start mit einer
Fehlermeldung ab; lokal gibt es Dev-Schlüssel mit Warnung. Ausnahme:
Mess-Uploads und Mess-Einladungen brauchen ein echtes `INVITE_SECRET`, sonst
antworten sie **503** (kein Dev-Fallback).

Der Spielserver kennt zusätzlich `PORT` (Standard 8080), `ALLOWED_ORIGINS`
(kommagetrennt; leer = jede Origin), `ALLOW_SELF_PLAY` (nur Tests: eine `sub`
darf beide Sitze halten), `DATABASE_URL` und `MEASURE_LINK_BASE` (siehe
„Messungen hochladen") und die `ADMIN_*`, `GITHUB_*`, `LICHESS_CLIENT_ID`- und
`PUBLIC_BASE_URL`-Werte des [Logins und Admin-Backends](#login-und-admin-backend).
`GET /api/health` liefert
`{"ok":true,"games":<n>}` für Monitoring und Healthchecks.

Der Matchmaker kennt zusätzlich `PORT` (Standard 8081), `GAME_URL`,
`PUBLIC_WS_BASE`, `PUBLIC_APP_URL`, `ALLOWED_ORIGINS`, `TRUST_FORWARDED` (nur
hinter dem eigenen Proxy: `X-Forwarded-For` für das Gast-Limit) und
`ALLOW_SELF_PLAY`.

Entfallen sind `TICKET_SECRET`, `IDENTITY_SECRET`, `INTERNAL_SECRET`,
`MEASURE_SECRET`, `MEASURE_DIR` und `ADMIN_DATA`; sie werden nicht mehr gelesen
(der Inhalt von `MEASURE_DIR`/`ADMIN_DATA` wird nicht migriert — alte
`admins.json`, `invites.json` und Messdateien bleiben liegen). Wer von
`MEASURE_SECRET` kommt, setzt stattdessen `INVITE_SECRET` — bestehende
Mess-Einladungslinks werden dabei ungültig (anderer Schlüssel), müssen also neu
erzeugt werden. Auch angemeldete Admins müssen sich einmal neu anmelden, weil das
Session-Cookie jetzt einen anderen Payload trägt.
