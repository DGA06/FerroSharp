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
- **Automatisch speichern:** 0,6 Sekunden nach der letzten Eingabe, beim Wechsel
  in ein anderes Programm und vor jedem Build
- **Build:** ganze Solution oder einzelnes Projekt, mit Ausgabe, anklickbarer
  Fehlerliste und Markierung im Code

Noch nicht enthalten: Autovervollständigung, Gehe zu Definition, Refactorings,
Debugger, Testausführung, NuGet- und Git-Oberfläche.

### Automatisches Speichern

- Kodierung, BOM und Zeilenenden bleiben erhalten. Diffs zeigen nur, was wirklich
  geändert wurde.
- Hat ein anderes Programm die Datei geändert, zum Beispiel Git beim Wechsel des
  Branches, wird nichts überschrieben. Die IDE fragt, welche Version gelten soll.
- Dateien ohne ungespeicherte Änderungen werden einfach neu geladen.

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

Einstellungen und die letzten Sitzungen liegen in
`%APPDATA%\FerroSharp\settings.json`.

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
| `src/editor.rs`, `src/tree.rs`, `src/app.rs` | Oberfläche |

```powershell
cargo test
```

Die Tests mit echten Builds brauchen .NET SDK und Build Tools:

```powershell
cargo test -- --include-ignored
```
