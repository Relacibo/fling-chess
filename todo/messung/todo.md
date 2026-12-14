# Todo: Messungen (Ziele, Streuung, Auswertung)

Stand: 2026-12-14. Offene Punkte zur Mess-Sandbox (`/measure/`) und zur
Auswertung mit `npm run measure:eval`.

## Zufall: gleiche Ziele für alle?

- [ ] **Ziele deterministisch würfeln statt `Math.random()`.** Heute zieht jeder
      Lauf seine eigene Folge: Startfeld und Ziel kommen in
      `src/measure/main.ts` aus `randomSquare()` / `randomPair()` /
      `randomIntent()`, alle auf `Math.random()` (80 % gerade/diagonal,
      20 % Springer, Distanz 1–7 gleichverteilt, Wiederholung ab 3 Feldern,
      Absicht schwach/mittel/stark). Zwei Personen (und zwei Läufe derselben
      Person) sehen deshalb **nie dieselben** Ziele. Verglichen wird also immer
      über unterschiedliche Zielmischungen — beim geführten Test 91 Würfe pro
      Lauf, davon 30 bzw. 16 im selben Block. Das rauscht mehr, als ein Modell-
      unterschied groß ist, und ein Ausreißer-Ziel verzerrt die Quote.
- [ ] Vorschlag: **ein Startwert (Seed) pro Einladung**, nicht pro Lauf.
      `seed = hash(invite-id)` (bzw. `hash(protocol + invite-id)`), daraus ein
      kleiner PRNG (SplitMix32/mulberry32 reicht — kein Krypto), der einmal pro
      Sitzung geseedet wird. Dann gilt:
      - gleiche Einladung → **identische Ziel-Folge** für alle Personen, die
        diesen Link bekommen → pro Wurf paarweise vergleichbar (gepaarte
        Auswertung statt Mittelwert über verschiedene Mischungen),
      - verschiedene Einladungen → verschiedene Folgen, damit sich kein Modell
        auf eine einzige Folge einstimmt,
      - Fortsetzen nach Reload bleibt reproduzierbar (Nummer des Wurfs im
        Speicher, nicht neue Zufallszahlen).
- [ ] **Seed mitschreiben:** ins Upload-JSON (neben `version` / `protocol`)
      und in `measure-eval` anzeigen und gruppieren (damit man weiß, welche Läufe
      dieselbe Folge hatten). Alte Dateien haben keinen
      Seed — dort je Wurf `from`/`target` nehmen (steht schon drin), damit die
      Auswertung weiter funktioniert.
- [ ] Protokoll-Version hochziehen, wenn sich die Folge ändert
      (`guided-v3` → `v4`, `blind-v1` → `v2`): sonst mischen sich Auswertungen
      mit unterschiedlichen Folgen.
- [ ] Entscheiden: Sollen **Blind und geführt dieselbe Folge** bekommen
      (gleicher Seed, nur anderer Ablauf)? Das würde Blind- gegen
      Geführt-Würfe pro Ziel paarweise vergleichbar machen, statt nur über
      Aggregate. Spricht wenig dagegen — der Blindtest zeigt die Ziele ohnehin.
- [ ] Auch der **freie Modus** (`?free=1`)? Dort sind die Regler das Thema,
      nicht die Zielmischung; Seed optional, aber mitschreiben kostet nichts.
- [ ] Grenze der Idee notieren: mit einer festen Folge sind es keine
      unabhängigen Stichproben mehr — für „passt das Modell allgemein?“ ist das
      schwächer, für „Modell A gegen B auf denselben Würfen“ deutlich stärker.
      Deshalb mehrere Seeds (pro Einladung) statt genau einem globalen.

## Auswertung

- [ ] Trefferquote/Fehler nach Distanz werden heute über alle Würfe gemittelt.
      Mit Seed lässt sich pro Ziel auswerten (Fehler je Ziel, Streuung aus den
      Wiederholungswürfen). Diese Streuung ist die natürliche Obergrenze dafür,
      was ein Modell überhaupt treffen kann — und die Begründung für `ε` beim
      Einrasten (`todo/physik/todo.md`, „Fehlwurf auf das nächste gültige Feld“):
      `ε` sollte deutlich unter der Streuung auf dasselbe Ziel liegen.
