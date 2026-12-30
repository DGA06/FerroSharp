# Changelog

Alle spürbaren Änderungen an FerroSharp stehen in dieser Datei. Der Aufbau folgt
[Keep a Changelog](https://keepachangelog.com/de/1.1.0/), die Versionsnummern
folgen [Semantic Versioning](https://semver.org/lang/de/).

## [Unveröffentlicht]

## [0.3.2] - 2026-12-30

### Geändert

- Solange die Einstellungen offen sind, ist der Projektbaum ausgeblendet.

### Behoben

- Ein Update führt immer direkt zur neuesten Version. Bisher wurde die Version
  installiert, die beim Start gefunden wurde, auch wenn es inzwischen eine neuere
  gab.

## [0.3.1] - 2026-12-30

### Behoben

- Die Seite mit den Einstellungen steht auch in breiten Fenstern in der Mitte.

## [0.3.0] - 2026-12-30

### Hinzugefügt

- Eine Seite für die Einstellungen, erreichbar über **Datei → Einstellungen** oder
  Strg+Komma. Neu einstellbar sind Sprache, Größe der Oberfläche, die Tipppause bis
  zum automatischen Speichern, ob die letzte Solution beim Start aufgeht und ob ein
  Build die Ausgabe zeigt.
- Oberfläche und Setup gibt es auch auf Englisch. Ohne eigene Wahl gilt die Sprache
  von Windows. Eine fest gewählte Sprache gilt auch für die Meldungen von Compiler
  und MSBuild.

### Geändert

- Die Suche nach Updates beim Start wird jetzt in den Einstellungen abgeschaltet
  statt im Menü **Hilfe**.
- Bei Fehlern im Build öffnet sich die Fehlerliste auch dann, wenn die Ausgabe
  ausgeblendet ist.

## [0.2.2] - 2026-12-30

### Hinzugefügt

- Das Setup hat ein eigenes Fenster. Der Ordner für die Installation ist frei
  wählbar, und auf Wunsch entsteht eine Verknüpfung auf dem Desktop. Ein erneuter
  Start des Setups ändert beides nachträglich, eine Installation im bisherigen
  Ordner wird dabei entfernt.
- `--install --quiet` versteht `--dir`, `--desktop` und `--no-desktop`.

## [0.2.1] - 2026-12-30

### Hinzugefügt

- Einträge unter „Zuletzt geöffnet“ lassen sich mit dem × daneben aus der Liste
  entfernen. Die Dateien selbst bleiben unverändert.

## [0.2.0] - 2026-12-30

### Hinzugefügt

- Installation über `ferrosharp-setup.exe`: ohne Administratorrechte, mit Eintrag
  im Startmenü und Deinstallation über die Windows-Einstellungen.
- Beim Start sucht FerroSharp im Hintergrund nach einer neueren Version und bietet
  sie in einer Leiste an. Ein Klick lädt sie, prüft die Prüfsumme und startet mit
  derselben Solution neu. Unter **Hilfe** lässt sich die Suche abschalten oder von
  Hand starten.
- Die EXE hat jetzt ein Symbol und Versionsangaben.
- FerroSharp steht unter der MIT-Lizenz. Die Lizenzen aller enthaltenen
  Bibliotheken und Schriften zeigt **Hilfe → Lizenzen**.

### Geändert

- Ein Build umfasst nur noch Projekte, die sich seit dem letzten erfolgreichen
  Build geändert haben, und die Projekte, die davon abhängen. Die Ausgabe nennt
  sie mit dem Grund. Hat sich nichts geändert, wird MSBuild gar nicht erst
  gestartet. Der erste Build nach dem Start umfasst weiterhin alle Projekte.

## [0.1.0] - 2026-12-30

### Hinzugefügt

- Öffnen von `.sln`, `.slnx`, `.slnf` und einzelnen Projekten, auch im klassischen
  Projektformat.
- Editor mit Tabs, Syntax-Highlighting für C#, XML und JSON, Suchen und Ersetzen.
- Anlegen, Umbenennen und Löschen von Dateien.
- Automatisches Speichern mit Schutz vor dem Überschreiben fremder Änderungen.
- Build der Solution oder einzelner Projekte mit anklickbarer Fehlerliste.

[Unveröffentlicht]: https://github.com/DGA06/FerroSharp/compare/v0.3.2...main
[0.3.2]: https://github.com/DGA06/FerroSharp/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/DGA06/FerroSharp/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/DGA06/FerroSharp/compare/v0.2.2...v0.3.0
[0.2.2]: https://github.com/DGA06/FerroSharp/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/DGA06/FerroSharp/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/DGA06/FerroSharp/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/DGA06/FerroSharp/tree/v0.1.0
