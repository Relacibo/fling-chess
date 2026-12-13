# Arrow Chess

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
wird mit der Wischgeschwindigkeit geworfen:

- Während des Wischens zeigt eine gestrichelte Linie vom Startfeld den Flugweg
  und einen Ring dort, wo die Figur liegen bleiben würde. Langsam wischen zeigt
  stattdessen das normale Zielfeld-Highlight (präziser Drop).
- Die Wurfgeschwindigkeit ist die Mausgeschwindigkeit der letzten ~110 ms
  (Felder/s); daraus folgt die Rutschstrecke über die Reibung. Slider
  **Reibung**: links = Glatteis (fliegt weit), rechts = Beton (bleibt kurz).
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
**automatisch losgelassen** — mit genau der Geschwindigkeit, die die Maus in
diesem Moment hatte. Wer zu lange überlegt, wirft also unkontrolliert.

0,05 s ist bewusst die Untergrenze: das ist ein Wimpernschlag, in dem man
praktisch nicht mehr ziehen kann — die Figur geht dann einfach dort hin, wo
der Cursor gerade steht (meistens gar nicht).

Die Einstellung wird ebenfalls gespeichert (`arrowchess:hold`,
`arrowchess:holdms`).

## Config

Alles Weitere steht in `src/config.ts` und lässt sich per URL überschreiben
(ohne Build):

| Schalter | Default | Bedeutung |
| --- | --- | --- |
| `target` | `highlight` | `highlight` = Zielfeld markieren, `fling` = schleudern, `arrow` = Pfeil vom Start- zum Zielfeld, `piece` = Figur folgt dem Cursor |
| `friction` | `0.5` | Reibung im Schleuder-Modus, `0` = Eis (fliegt weit), `1` = Beton (kurz) |
| `hold` | `0` | `1` = maximale Haltezeit aktiv |
| `holdms` | `600` | Haltezeit in ms (100–1500) |
| `anim` | `0` | `1` = Figur gleitet ins Feld, geschlagene Figur blendet aus |
| `hints` | `0` | `1` = Punkte/Ringe auf allen legalen Zielfeldern beim Aufnehmen |

Beispiele:

```
?target=fling&friction=0.2
?target=fling&hold=1&holdms=350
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
(30, volles Brett), Wiederholung (2× 8 auf dasselbe Ziel, mindestens 3 Felder),
Ziel auf kleinerem Brett (30, 70 %), Absicht (15). Brettgröße und Abprallen sind
fest vorgegeben, zwischen den Teilen kommt eine Pause mit „Weiter“, am Ende ein
Button zum Herunterladen (`measure-test-<name>-<datum>.json`) — mit
Einladungslink (`?invite=`) stattdessen „Ergebnis hochladen“. Der Fortschritt
bleibt beim Neuladen erhalten. Jeder Wurf trägt `protocol: "guided-v1"` und
`section`. Gespeichert wird getrennt vom freien Modus
(`arrowchess:measure:guided`).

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

Nach dem Loslassen rechnet die Seite den Wurf mit dem **heutigen** Modell
(Mausgeschwindigkeit der letzten 110 ms vor dem Loslassen, gekappt auf
16 Felder/s) und animiert ihn mit derselben Physik wie das Spiel. Die
Ruheposition markiert ein kleiner Punkt; unter 4 Feldern/s heißt das „zu
schwach“ — gespeichert wird der Wurf trotzdem. Die Statuszeile zählt den Block
(30 Würfe), die Trefferquote im Block und die Trefferquote nach Distanz.

Alles liegt in `localStorage` (`arrowchess:measure`); **Export JSON** lädt
`measure-<name>-<datum>.json` mit `{version, name, created, throws}` herunter —
genau das Format, das die Auswertung liest.

```bash
npm run measure:eval -- measure-dein-name-2026-01-01.json [weitere.json ...]
```

`scripts/measure-eval.ts` spielt jeden Ziel-Wurf (auch Wiederholungen) durch
vier Modelle und vergleicht, wo die Figur liegen bleibt; dazu eine Tabelle nach
Feldgröße (20-px-Stufen):

| Modell | Geschwindigkeit |
| --- | --- |
| `heute` | Gerade durch die letzten 110 ms vor dem Loslassen (wie `sampleVelocity` in `src/online/board.ts`, nur die Proben, die das Spiel ohne Coalescing sieht) |
| `online` | wie `heute`, aber losgelassen wie online: nach 0,5 Feldern Wischweg oder 250 ms |
| `regression` | Kleinste Quadrate über die letzten 60 ms |
| `peak` | höchste geglättete Geschwindigkeit (gleitendes 30-ms-Fenster) im ganzen Wisch, Richtung vom Start- zum Endpunkt |

Ausgegeben wird pro Modell und Distanz (1–7, Springer separat): Anzahl,
Trefferquote, mittlerer Weitenfehler (signiert, entlang der Zielrichtung),
mittlerer Seitenfehler und der Anteil „zu schwach“. Für Absicht-Würfe kommen
Mittelwert und Streuung der Geschwindigkeit pro Ansage dazu — damit sieht man,
ob „stark“ wirklich schneller ist und wie weit die Modelle auseinanderliegen.

### Messungen hochladen

Wer den geführten Test über einen Einladungslink aufruft
(`/measure/?invite=<token>`), bekommt am Ende statt nur „Datei herunterladen“
den Button **Ergebnis hochladen**: derselbe JSON-Payload wie beim Export geht an
`POST /api/measurements` (Header `Authorization: Bearer <token>`), der Server
legt ihn mit einem zusätzlichen Feld `upload` in `MEASURE_DIR` ab. Der Token
verschwindet beim Laden aus der Adresszeile, der Download bleibt als Fallback
(und nach einem Fehler) immer da. Ohne Einladungslink ändert sich nichts.

Der Server braucht dafür:

| Variable | Bedeutung |
| --- | --- |
| `MEASURE_SECRET` | HMAC-Secret der Einladungstokens. **Leer oder nicht gesetzt = keine Uploads** (Antwort 503, kein Dev-Fallback) |
| `MEASURE_DIR` | Zielverzeichnis der JSON-Dateien, Standard `./measurements`; wird beim Start angelegt (im Container `/data/measurements`) |
| `MEASURE_LINK_BASE` | Basis der gedruckten Links, Standard `https://relacibo.github.io/fling-chess` |

Einen Link erzeugt das Server-Binary selbst (liest `MEASURE_SECRET`, startet
keinen Server, gibt Token und Link aus):

```bash
cargo run --manifest-path server/Cargo.toml -- mint-measure-invite wurf-test 30
docker compose exec fling-chess arrow-chess-server mint-measure-invite wurf-test 30
```

Das zweite Argument sind die Tage bis zum Ablauf (Standard 30). Die
hochgeladenen Dateien heißen `<unix-sekunden>-<invite-id>-<zufall>.json`; pro
Invite-ID sind es höchstens 20, der Body darf 8 MB groß sein (1–2000 Würfe).
`MEASURE_DIR` muss im Container ein Volume sein, sonst sind die Uploads beim
nächsten Deploy weg (`VOLUME /data` im Image).

Der Befehl trägt die Einladung zusätzlich in `invites.json` ein (siehe
[Login und Admin-Backend](#login-und-admin-backend)), damit sie in der Verwaltung
auftaucht und widerrufen werden kann. Bequemer geht das direkt dort: ein Formular
erzeugt den Link, ein Button widerruft ihn.

## Login und Admin-Backend

Der GitHub-Login (`/auth/...`) ist für alle da und sagt nur, **wer** jemand ist;
das Admin-Backend (`/admin/...`) prüft zusätzlich die Rechte. Beides liefert
**der Spielserver selbst** aus (gleiche Origin wie die API, deshalb ohne CORS).
Kein Build-Schritt, keine Datenbank — zwei JSON-Dateien im Verzeichnis
`ADMIN_DATA`.

### OAuth-App anlegen

GitHub → Settings → Developer settings → OAuth Apps → **New OAuth App**:

| Feld | Wert |
| --- | --- |
| Homepage URL | `https://fling-chess.rcbnet.work` |
| Authorization callback URL | `https://fling-chess.rcbnet.work/auth/github/callback` |

Die Callback-URL ist genau `PUBLIC_BASE_URL` + `/auth/github/callback`. Client-ID
und Client-Secret kommen in die Umgebung. Der GitHub-Access-Token wird nur für
zwei Anfragen (`/user`, `/user/emails`) benutzt und nicht gespeichert.

### Umgebungsvariablen

| Variable | Bedeutung |
| --- | --- |
| `GITHUB_CLIENT_ID` | Client-ID der OAuth-App |
| `GITHUB_CLIENT_SECRET` | Client-Secret der OAuth-App |
| `SESSION_SECRET` | HMAC-Secret für das Session-Cookie (`fc_session`) und den OAuth-State. **Pflicht**, kein Dev-Fallback |
| `PUBLIC_BASE_URL` | Öffentliche Basis, z. B. `https://fling-chess.rcbnet.work`; bestimmt Callback-URL und die Herkunftsprüfung. Ohne Wert `http://localhost:$PORT` |
| `ADMIN_GITHUB_IDS` | Kommagetrennte numerische GitHub-IDs der Bootstrap-Admins; in der Oberfläche nicht entfernbar |
| `ADMIN_DATA` | Verzeichnis für `admins.json` und `invites.json`; Standard: neben `MEASURE_DIR` (im Container `/data/admin`), sonst `./admin-data` |

Die früheren Namen `ADMIN_BASE_URL` und `ADMIN_SECRET` werden nicht mehr
gelesen. Fehlt `GITHUB_CLIENT_ID`, `GITHUB_CLIENT_SECRET` oder `SESSION_SECRET`,
antworten alle `/auth`- und `/admin`-Routen mit **503 „Anmeldung nicht
eingerichtet“**.

### Ablauf des Logins

`GET /auth/github/login?next=<pfad>` setzt ein signiertes State-Cookie
(10 Minuten) und leitet zu GitHub; der Pfad steckt **im** signierten State, nicht
in einem eigenen Cookie. `GET /auth/github/callback` prüft den State gegen das
Cookie, tauscht den Code, liest Benutzer und bestätigte E-Mails und setzt das
Session-Cookie `fc_session` (`HttpOnly`, `SameSite=Lax`, `Path=/`, `Secure` außer
bei `http://localhost…`, 7 Tage). Es enthält nur GitHub-ID, Login und Ablauf,
keine E-Mail-Adressen. `POST /auth/logout` löscht es.

`next` darf nur ein Pfad auf dieser Instanz sein: genau ein führendes `/`, kein
`//`, kein `\`, kein Schema, keine Steuerzeichen — alles andere wird `/`. Ein
Login kann also nicht auf eine fremde Seite führen.

`SameSite=Lax` statt `Strict` ist nötig, weil der Rücksprung von GitHub eine
Navigation von einer anderen Site ist: mit `Strict` käme das State-Cookie nicht
mit. Deshalb ist die Herkunftsprüfung bei POST (siehe Sicherheit) Pflicht.

### Admin-Rechte

`/admin/...` verlangt eine Session **und** Admin-Rechte: ohne Session geht es zu
`/auth/github/login?next=<aktueller Pfad>`, mit Session aber ohne Rechte auf eine
403-Seite „Kein Zugang“. Zugelassen ist, wer mit seiner numerischen GitHub-ID in
`ADMIN_GITHUB_IDS` oder in `admins.json` steht, oder wessen **bestätigte**
E-Mail dort als E-Mail-Eintrag steht: Die Adressen werden beim Login einmal
abgefragt, ein passender Eintrag bekommt dabei die GitHub-ID — die Adresse selbst
landet nie im Cookie. Geprüft wird bei jeder Anfrage, Entfernen wirkt sofort.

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

**Einladungen** erzeugt einen `MeasureInvite`-Token mit `MEASURE_SECRET` (gleiche
Link-Basis `MEASURE_LINK_BASE` wie `mint-measure-invite`) und trägt ihn in
`invites.json` ein: Bezeichnung (max. 40 Zeichen), Gültigkeit 1–365 Tage
(Standard 30), Uploads pro Link, Status und der Link mit Kopier-Button.
**Widerrufen** setzt `revoked: true`; `POST /api/measurements` antwortet dann mit
**401**. Einladungen, die nicht in `invites.json` stehen, bleiben gültig —
`mint-measure-invite` trägt sie ab jetzt dort ein (`created_by: 0`).

**Messungen** listet die Dateien aus `MEASURE_DIR` (neueste zuerst) mit
Einladung, Name, Anzahl Würfe, Größe und Datum; `GET /admin/measurements/<datei>`
liefert die Datei als Download. Der Dateiname wird streng geprüft (nur das
Server-Format `<unix>-<invite-id>-<zufall>.json`), alles andere ist 404.

### Sicherheit

- `/auth` und `/admin` bekommen **keine CORS-Header** (die CORS-Layer liegt nur
  auf der API). Alle ändernden Requests sind POST aus einem Formular, und
  `Origin` bzw. `Referer` muss zu `PUBLIC_BASE_URL` passen, sonst 403 — bei
  `SameSite=Lax` ist das die eigentliche CSRF-Absicherung.
- Alle Werte in den Seiten werden HTML-escaped; die Seiten sind serverseitig
  gerendert, JavaScript gibt es nur für den Kopier-Button.
- `ADMIN_DATA` gehört ins Volume (`/data`), sonst sind Admins und Einladungen
  beim nächsten Deploy weg.
- **Späterer Spieler-Login:** Auf der GitHub-Pages-Domain (`relacibo.github.io`)
  kann dieses Cookie nicht mitbenutzt werden — die Seiten liegen auf einer
  anderen Domain, das Cookie wäre dort ein Third-Party-Cookie und wird von
  Browsern blockiert bzw. abgeschaltet. Dafür braucht es entweder ein eigenes
  Token (z. B. ein kurzlebiges, signiertes Ticket im `localStorage`, wie bei den
  Sitz-Tickets) oder das Frontend muss von derselben Domain ausgeliefert werden.

### Einen Bereich ergänzen

`server/src/admin/<bereich>.rs` anlegen mit einer `pub fn router() ->
Router<Admin>` (Pfade unter `/admin/...`, Handler mit `State<Admin>` und
`Extension<Session>`), dann in `server/src/admin/mod.rs` ein `mod <bereich>;` und
ein `.merge(<bereich>::router())` ergänzen — Login und Session kommen aus
`server/src/auth/`, die Rechteprüfung (`RequireAdmin`), 503- und CSRF-Prüfung,
Navigation und Layout vom Unterbau in `admin/mod.rs` und `html.rs`. Neue Daten
bekommen eine eigene JSON-Datei in `store.rs` (atomar schreiben, ein Mutex um
Lesen-Ändern-Schreiben).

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
- `src/online/board.ts` – die Brett-Klasse der Online-Seite; `src/sandbox/main.ts`
  benutzt sie mit zusätzlichen Optionen (`friction`, `factor`, `maxGesture`) für
  den Zugzeit-Turbo und entscheidet die Züge lokal.
- `src/chess/engine.ts` – kleiner vollständiger Regelteil (Rochade, en passant,
  Umwandlung, Schach/Matt/Patt), verifiziert per Perft (Startstellung, Kiwipete,
  Bauernendspiel, Umwandlungsstellung).
- `scripts/perft.ts` – der Perft-Check.
- `scripts/measure-eval.ts` – die Offline-Auswertung der Mess-Sandbox: dieselben
  Gesten durch drei Wurfmodelle, Trefferquote und Fehler pro Distanz.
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

**Entwicklung** (zwei Terminals):

```bash
# Terminal 1 – Rust-Server (Port 8080, standardmäßig)
cd server && cargo run

# Terminal 2 – Vite mit Proxy für /api und /ws
npm run dev            # http://localhost:5173/ (Spiel), /prototype.html, /sandbox/
```

**Produktion**:

```bash
npm run build          # schreibt dist/ (Spiel, Prototyp, Sandkasten)
cd server && cargo run --release
# → http://localhost:8080/  (Spiel), /prototype.html, /sandbox/
```

Der Server liefert `dist/` selbst aus, sobald der Ordner existiert (gesucht wird
`./dist` und `../dist`, damit `cd server && cargo run` genauso funktioniert).
`PORT` überschreibt den Port (Default 8080). Der Vite-Proxy zeigt auf
`http://127.0.0.1:8080`; mit `ARROW_CHESS_SERVER=http://127.0.0.1:8098 npm run dev`
lässt er sich umbiegen.

Ist Port 8080 schon belegt (auf diesem Rechner läuft dort z. B. ein
`npx serve`), einfach einen anderen nehmen — Server und Proxy müssen zusammen
passen:

```bash
PORT=8098 cargo run --release            # im server/-Ordner
ARROW_CHESS_SERVER=http://127.0.0.1:8098 npm run dev
```

### Spielen

`/` (Startseite) zeigt die Lobby mit zwei Wegen ins Spiel; `/prototype.html`
ist der alte Einzelspieler-Prototyp, `/sandbox/` der Sandkasten:

- **Gegner einladen:** `POST /api/rooms` beim Matchmaker legt eine Partie an,
  du bekommst den **weißen** Sitz und einen Link, der den **schwarzen** Sitz
  enthält („Link kopieren“ im Kopf des Bretts). Wer den Link öffnet, spielt
  Schwarz; jedes weitere Fenster ohne Ticket schaut zu.
- **Zufälliger Gegner:** `WS /queue` beim Matchmaker; sobald zwei warten,
  paart er sie und schickt beiden einen fertigen Sitz zurück.

Nach der Partie bleiben beide Wege direkt erreichbar („Neues Spiel“ /
„Zufälliger Gegner“ unter dem Brett); „Lobby“ führt zurück. Beide Seiten haben
**1:00 Minute** Bedenkzeit ohne Inkrement; die Uhr läuft serverseitig, angezeigt
wird sie lokal mitgezählt. Solange der zweite Spieler fehlt, steht „Warte auf
Gegner“.

Sitze werden nicht mehr nach „wer zuerst verbindet“ vergeben, sondern über
**signierte Tickets**: Der Matchmaker signiert `{game, seat, exp}` mit
`TICKET_SECRET`, der Spielserver prüft nur. Ein Ticket ist ein Sitz-Ausweis:

- Ein **zweiter Socket** mit demselben Ticket wird abgelehnt, solange der erste
  noch lebt (Server-Ping, 2 s auf Pong). Die zweite Seite zeigt „Sitz in einem
  anderen Fenster“ und verbindet nicht weiter.
- Antwortet der alte Socket nicht (Zombie nach Verbindungsabbruch), **übernimmt**
  der neue ihn sofort.

Tickets liegen pro Spiel **und Sitz** in `localStorage`; `sessionStorage` merkt
sich den Sitz des Tabs, damit ein Reload dorthin zurückkommt. Sie stehen nie in
der Adresszeile des Erstellers.

Gezogen wird nur per Wurf: eine Wischbewegung, losgelassen wird spätestens
nach **250 ms** (oder am Wischlimit). Klicks und langsame Züge bewegen nichts,
eine Flugbahn-Vorschau gibt es nicht. Die Zug-Hinweise (`?hints=1`) gelten auch hier. Der eigene Wurf wird
sofort lokal animiert, die Bestätigung des Servers holt den Stand danach per
FEN nach; der gegnerische Wurf wird aus `last.from/vx/vy` nachgespielt.

Der Modus ist für beide Seiten fest verdrahtet, damit Client und Server
dieselbe Bahn rechnen:

| Einstellung | Wert |
| --- | --- |
| Faktor | **1,0** (keine Zeitrampe) |
| Max. Wischweg | **0,5 Felder**, danach wird automatisch losgelassen |
| Reibung | **0,1** |
| Flugbahn-Vorschau | aus |
| Wurf-Frist | **250 ms** ab Greifen; danach wird automatisch mit der aktuellen
  Geschwindigkeit losgelassen |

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
  dieselbe Partie neu (gleiche Sitze/Tickets) mit **getauschten Farben**.
- **Kein Patt, kein Remis.** Übrig bleibt der Zeitablauf: wem die Uhr ausgeht,
  verliert.

### Protokoll

Websocket-Textframes, JSON:

```
Client → Server   {"type":"throw","from":<0..63>,"vx":<f>,"vy":<f>}
                  {"type":"drop","from":<0..63>,"to":<0..63>}
                  {"type":"promote","piece":"q"|"r"|"b"|"n"}
                  {"type":"ping"}
Server → Client   {"type":"welcome","seat":"w"|"b"|"spec","game":"<id>","state":{...}}
                  {"type":"state", <state>}
                  {"type":"error","message":"..."}
                  {"type":"pong"}
```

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
  "barrier": null
}
```

`result` ist `"1-0"` oder `"0-1"` (König geschlagen oder Zeitablauf), sonst
`null`; Remis gibt es nicht. `last.to` ist `null`, wenn der Wurf danebenging
oder blockiert wurde; `last` ist `null` vor dem ersten Zug. `promotion` ist
entweder `null` oder `{"from":52,"to":4,"color":"w"}`: dann wartet der Zug auf
ein `promote` des Spielers, dessen Farbe dort steht.

`barrier` ist `null` oder `{"x1":4,"y1":5,"x2":5,"y2":5}` (Felder 0..8) — die
Barriere der aktuellen Verteidigung. `{"type":"barrier","x1":…,"y1":…,"x2":…,"y2":…}`
setzt sie (nur der Verteidiger, nur eine pro Zug), `{"type":"rematch"}` stimmt
einer Revanche zu.

`{"type":"promote","piece":"n"}` gilt nur für den ausstehenden Zug; die FEN
zeigt den Bauern bis dahin noch auf `from`. Falscher Sitz, falscher Zug oder
Unsinn im JSON kommen als `{"type":"error"}` zurück.

HTTP am Spielserver: `POST /api/games` → `{"id":"..."}` (intern, braucht
`X-Internal-Secret`, wenn `INTERNAL_SECRET` gesetzt ist), `GET /api/games/:id` →
`{"id":"...","state":{...}}` (404 wenn unbekannt), `GET /api/health`.

Matchmaker (eigener Prozess, öffentlich unter `/api` und `/queue`):

```
POST /api/rooms   → {"game":"...","seat":"w","ws":"wss://…/ws/<id>?ticket=…",
                     "link":"https://…/?g=<id>&t=<schwarzes Ticket>"}
GET  /api/health  → {"ok":true,"queued":<n>}
WS   /queue       → {"type":"matched","game":"…","seat":"w"|"b","ws":"wss://…"}
                    {"type":"error","message":"…"}
```

### Tests

```bash
npm run flights          # Wurf-Fixtures in TypeScript
cargo test --workspace   # Perft, Fixtures, Spiel-Logik, Tickets
npm run build            # Typecheck + Build aller Seiten
npm run smoke            # Spielserver: Sitze, Wurf, Fehlwurf, Reconnect
npm run smoke:mm         # Matchmaker: Room-Link und Zufalls-Queue
```

`scripts/ws-smoke.mjs` startet sich den Server selbst auf Port 8099, legt eine
Partie an, verbindet Weiß, Schwarz und einen Zuschauer, wirft e2–e4, prüft dass
beide Sockets denselben Zug sehen, dass ein zweiter Wurf von Weiß abgelehnt wird
und dass ein Drop von Schwarz ankommt.

### Grenzen

- Alles liegt im Speicher (`HashMap`), kein DB, kein Login, keine
  Authentifizierung: wer den Link hat, kann mitspielen. Ein Neustart des Servers
  löscht alle Partien — ein alter Link öffnet dann eine neue, leere Partie mit
  derselben ID (jede unbekannte ID wird beim Verbinden angelegt).
- Reconnect über das Ticket (Reload, kurzer Verbindungsabbruch); die Seite
  verbindet automatisch neu. Ein Sitz bleibt dem Ticket zugeordnet, auch wenn
  der Socket weg ist — die Uhr läuft weiter, notfalls verliert man auf Zeit.
- Zwei gleichzeitig offene Fenster mit demselben Ticket: das zweite wird
  abgewiesen („Sitz in einem anderen Fenster“), bis das erste geschlossen ist.
- Kein Rematch mit demselben Gegner: nach der Partie gibt es einen neuen
  Challenge-Link oder die Queue. Kein Rating, keine Accounts.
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

- **Frontend (GitHub Pages):** <https://relacibo.github.io/fling-chess/> (Spiel)
  und `/sandbox/`, `/measure/`, `/prototype.html` —
  gebaut von `.github/workflows/pages.yml` bei jedem Push auf `main`. Der Build
  läuft mit `BASE_URL=/fling-chess/`; die API-Basis kommt aus den Repo-Variablen
  `VITE_API_BASE` und `VITE_WS_BASE`.
- **Spielserver + Matchmaker:** <https://fling-chess.rcbnet.work> — ein Image,
  zwei Compose-Services auf `ovilava` hinter Traefik:
  `fling-chess` (WebSocket unter `/ws/:id`) und `fling-chess-mm`
  (`/api/rooms`, `/api/health`, `/queue`). Beide bekommen
  `TICKET_SECRET`/`INTERNAL_SECRET` aus `/home/reinhard/docker/fling-chess.env`;
  `ALLOWED_ORIGINS` steht auf `https://relacibo.github.io`.
  Nur `fling-chess` bekommt zusätzlich `/home/reinhard/docker/fling-chess-admin.env`
  (`GITHUB_CLIENT_ID`, `GITHUB_CLIENT_SECRET`, `SESSION_SECRET`, `MEASURE_SECRET`,
  `PUBLIC_BASE_URL`, `ADMIN_GITHUB_IDS`) und das Volume
  `./binds/fling-chess:/data` (Messungen und Admin-Daten). Ein eigener
  Traefik-Router (`fling-chess-app`, Priorität 30) schickt `/admin`, `/auth` und
  `/api/measurements` an `fling-chess` — ohne ihn landeten sie beim Matchmaker,
  der sonst alles unter `/api` bekommt.
  Das Image `ghcr.io/relacibo/fling-chess-server:latest` baut
  `.github/workflows/server.yml` und deployt beide Services per SSH.
- **Lokal** bleibt alles relativ: Vite proxyt `/api` und `/ws` an
  `ARROW_CHESS_SERVER` (Standard `http://127.0.0.1:8080`), und der
  Release-Server liefert `dist/` selbst aus.

Pages-Build von Hand:

```bash
BASE_URL=/fling-chess/ \
VITE_API_BASE=https://fling-chess.rcbnet.work \
VITE_WS_BASE=wss://fling-chess.rcbnet.work \
npm run build
```

Der Server kennt drei Umgebungsvariablen: `PORT` (Standard 8080),
`ALLOWED_ORIGINS` (kommagetrennt; leer = jede Origin) und für Mess-Uploads
`MEASURE_SECRET`/`MEASURE_DIR` (siehe „Messungen hochladen"). Dazu kommen die
`ADMIN_*`, `GITHUB_*`- und `SESSION_SECRET`/`PUBLIC_BASE_URL` des
[Logins und Admin-Backends](#login-und-admin-backend). `GET /api/health` liefert
`{"ok":true,"games":<n>}` für Monitoring und Healthchecks.
