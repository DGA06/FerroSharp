# FerroSharp

Eine leichtgewichtige IDE für C# und .NET unter Windows, geschrieben in Rust.
Gedacht für alle, denen Visual Studio mit ReSharper zu viel Arbeitsspeicher
braucht.

![FerroSharp mit geöffneter Solution](docs/screenshot.png)

## Was geht

- **Öffnen:** `.sln`, `.slnx`, `.slnf` und einzelne Projekte, auch im
  klassischen Projektformat des .NET Framework
- **Bearbeiten:** Tabs, Syntax-Highlighting für C#, XML und JSON, Suchen und
  Ersetzen, Rückgängig, automatische Einrückung und Klammern
- **Dateien:** anlegen, umbenennen und löschen (in den Papierkorb). Klassische
  Projektdateien werden dabei angepasst
- **Automatisch speichern:** 0,6 Sekunden nach der letzten Eingabe (einstellbar),
  beim Wechsel in ein anderes Programm und vor jedem Build
- **Build:** ganze Solution oder einzelnes Projekt, mit Ausgabe, anklickbarer
  Fehlerliste und Markierung im Code. Gebaut wird nur, was sich geändert hat
- **Updates:** Hinweis beim Start, Installation mit einem Klick
- **Sprachen:** Deutsch und Englisch, auch im Setup

Was sich zwischen den Versionen ändert, steht im [Changelog](CHANGELOG.md).

Noch nicht enthalten: Autovervollständigung, Gehe zu Definition, Refactorings,
Debugger, Testausführung, NuGet- und Git-Oberfläche.

### Automatisches Speichern

- Kodierung, BOM und Zeilenenden bleiben erhalten. Diffs zeigen nur, was wirklich
  geändert wurde.
- Hat ein anderes Programm die Datei geändert, zum Beispiel Git beim Wechsel des
  Branches, wird nichts überschrieben. Die IDE fragt, welche Version gelten soll.
- Dateien ohne ungespeicherte Änderungen werden einfach neu geladen.

### Nur Geändertes bauen

FerroSharp merkt sich nach jedem erfolgreichen Build den Stand aller Dateien eines
Projekts. Der nächste Build umfasst nur geänderte Projekte und die, die davon
abhängen. Gemessen mit 40 kleinen Projekten:

| Situation | vorher | jetzt |
| --- | --- | --- |
| nichts geändert | 3,6 s | 0,05 s |
| ein Projekt geändert | 3,2 s | 1,3 s |

- Der erste Build nach dem Start umfasst alle Projekte, ebenso
  „Solution neu erstellen“.
- Kann FerroSharp ein Projekt nicht sicher beurteilen, zum Beispiel wegen eigener
  Befehle vor dem Build oder unbekannter Variablen in Pfaden, wird es immer an
  MSBuild übergeben. Die Ausgabe nennt den Grund.

## Installation

`ferrosharp-setup.exe` aus dem
[neuesten Release](https://github.com/DGA06/FerroSharp/releases/latest)
herunterladen und starten. Im Setup lassen sich der Ordner ändern und eine
Verknüpfung auf dem Desktop anlegen. Vorgeschlagen wird
`%LOCALAPPDATA%\Programs\FerroSharp`. Die Installation gilt für den angemeldeten
Benutzer und braucht keine Administratorrechte.

Ein erneuter Start des Setups ändert Ordner oder Verknüpfung nachträglich.
Entfernen lässt sich FerroSharp über die Windows-Einstellungen, Projekte und
Einstellungen bleiben dabei erhalten.

Die Datei ist nicht signiert, SmartScreen kann deshalb beim ersten Start warnen.
Für die Verteilung im Netzwerk gibt es `--install --quiet`, wahlweise mit
`--dir "D:\Programme\FerroSharp"` und `--desktop` oder `--no-desktop`, sowie
`--uninstall --quiet`.

Beim Start fragt FerroSharp bei GitHub nach der neuesten Version. Abschalten lässt
sich das in den Einstellungen. Ein Update führt immer direkt zur neuesten Version,
auch wenn sie erst nach dem Hinweis erschienen ist.

## Voraussetzungen

- Windows 10 oder 11
- .NET SDK zum Bauen
- Für klassische Projekte zusätzlich die
  [Build Tools für Visual Studio](https://visualstudio.microsoft.com/de/downloads/)
  und das passende .NET Framework Developer Pack. Visual Studio selbst ist nicht
  nötig.

## Bauen und starten

```powershell
cargo build --release
```

Das Programm liegt danach unter `target\release\ferrosharp.exe`. Es ist eine
einzelne Datei ohne Installation. Optional nimmt es eine Solution als Argument:

```powershell
.\target\release\ferrosharp.exe C:\Pfad\zur\Solution.sln
```

## Einstellungen

**Datei → Einstellungen** oder Strg+Komma. Änderungen gelten sofort.

| Einstellung | Standard |
| --- | --- |
| Sprache | wie Windows, Englisch bei nicht vorhandenen Sprachen |
| Größe der Oberfläche | 100 % |
| Letzte Solution beim Start öffnen | an |
| Schriftgröße im Editor | 14 |
| Tipppause bis zum automatischen Speichern | 0,6 Sekunden |
| Ausgabe beim Start eines Builds zeigen | an |
| Beim Start nach Updates suchen | an |

Eine fest gewählte Sprache gilt auch für die Meldungen von Compiler und MSBuild,
sofern deren Sprachpaket installiert ist.

Gespeichert wird in `%APPDATA%\FerroSharp\settings.json`, zusammen mit den letzten
Sitzungen.

## Tastenkürzel

| Kürzel | Aktion |
| --- | --- |
| Strg+Umschalt+O | Solution oder Projekt öffnen |
| Strg+P, Strg+T | Datei suchen |
| Strg+Umschalt+B | Solution erstellen |
| Strg+Pause | Build abbrechen |
| F8, Umschalt+F8 | nächster, vorheriger Fehler |
| Strg+F, Strg+H | Suchen, Ersetzen |
| F3, Umschalt+F3 | nächster, vorheriger Treffer |
| Strg+G | Gehe zu Zeile |
| Strg+K, Strg+C / Strg+K, Strg+U | auskommentieren, Kommentar entfernen |
| Strg+D | Zeile oder Auswahl duplizieren |
| Strg+Tab, Strg+W | Tab wechseln, schließen |
| Strg+Mausrad | Schriftgröße |
| Strg+Komma | Einstellungen |

## Speicherverbrauch

Gemessen am 30.12.2026 mit dem Release-Build unter Windows 10 (NVIDIA-Grafik),
Wert „Arbeitsspeicher“ wie im Taskmanager:

| Situation | Arbeitsspeicher |
| --- | --- |
| 2 Projekte, 3 Tabs | 40 MB |
| 2 Projekte, 3 Tabs, nach einem Build | 41 MB |
| 150 Projekte, 21 Tabs, eine Datei mit 38.400 Zeilen | 42 MB |

Der Grafiktreiber macht einen Teil davon aus, auf anderen Rechnern kann der Wert
also abweichen. Während eines Builds kommen die Prozesse von MSBuild und Compiler
dazu.

Damit nach einem Build nichts im Speicher bleibt, beendet FerroSharp die von ihm
gestarteten MSBuild- und Compiler-Prozesse. Dafür startet der nächste Build ohne
vorgewärmten Compiler.

## Entwicklung

| Datei | Aufgabe |
| --- | --- |
| `src/document.rs` | Text, Cursor, Undo, Suche |
| `src/lexer.rs` | Syntax-Highlighting |
| `src/encoding.rs` | Kodierungen verlustfrei lesen und schreiben |
| `src/tab.rs` | automatisches Speichern und Konflikte |
| `src/solution.rs` | Solutions und Projektdateien |
| `src/build.rs` | Builds ausführen und auswerten |
| `src/incremental.rs` | erkennen, welche Projekte sich geändert haben |
| `src/install.rs`, `src/setup.rs` | Installation und Deinstallation, Fenster des Setups |
| `src/licenses.rs` | Lizenztexte für die Anzeige im Programm |
| `src/update.rs` | nach neuen Versionen suchen und sie einspielen |
| `src/settings.rs`, `src/preferences.rs` | Einstellungen speichern, Seite dafür |
| `src/i18n.rs`, `lang/*.json` | Sprachen und ihre Texte |
| `src/editor.rs`, `src/tree.rs`, `src/app.rs` | Oberfläche |

```powershell
cargo test
```

Die Tests mit echten Builds brauchen .NET SDK, Build Tools und Internet:

```powershell
cargo test -- --include-ignored
```

### Neue Sprache

1. `lang/en.json` kopieren und nach dem Sprachcode benennen, zum Beispiel
   `lang/fr.json`.
2. Die Texte übersetzen. `language.name` ist der Name in der Auswahl,
   `language.culture` das Kürzel mit Land, etwa `fr-FR`. Platzhalter wie `{path}`
   bleiben unverändert.
3. `cargo test i18n` meldet fehlende Texte und falsche Platzhalter.

Am Code ändert sich nichts, die Datei wird beim Bauen in die EXE übernommen.

### Release

1. Version in `Cargo.toml` erhöhen und im [Changelog](CHANGELOG.md) den Abschnitt
   „Unveröffentlicht“ zur neuen Version machen.
2. `.\scripts\release.ps1` baut `ferrosharp-setup.exe`.
3. Auf GitHub ein Release mit dem Tag `vX.Y.Z` und dieser Datei anlegen, die
   Einträge aus dem Changelog als Beschreibung. Installierte Versionen finden das
   Update dann von selbst.

Ändern sich die Abhängigkeiten, schreibt `.\scripts\licenses.ps1` die Liste der
Lizenztexte neu. Es bricht ab, wenn eine Bibliothek eine Lizenz hat, die noch
nicht geprüft ist.

## Lizenz

FerroSharp steht unter der [MIT-Lizenz](LICENSE). Die Lizenzen der enthaltenen
Bibliotheken und Schriften stehen in
[THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt) und im Programm unter
**Hilfe → Lizenzen**.

FerroSharp ist ein unabhängiges Projekt und steht in keiner Verbindung zu
Microsoft oder JetBrains. Visual Studio, .NET und Windows sind Marken von
Microsoft, ReSharper ist eine Marke von JetBrains.
