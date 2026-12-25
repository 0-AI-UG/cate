<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cate-logo.svg" />
    <img src="assets/cate-logo-light.svg" alt="Cate" width="140" />
  </picture>
</p>

<p align="center">
  <b>Ein Canvas für alle deine Coding-Agents.</b><br />
  Claude Code, Codex und andere Agents nebeneinander, jeder in seinem eigenen Git-Worktree.
</p>

<p align="center">
  <a href="https://github.com/0-AI-UG/cate/releases/latest"><b>Download</b></a> ·
  <a href="https://cate.cero-ai.com">Website</a> ·
  <a href="https://cate.cero-ai.com/blog">Blog</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/github/license/0-AI-UG/cate?style=flat-square" alt="MIT License" /></a>
  <a href="https://github.com/0-AI-UG/cate/releases"><img src="https://img.shields.io/github/downloads/0-AI-UG/cate/total?style=flat-square" alt="Downloads" /></a>
  <a href="https://github.com/0-AI-UG/cate/stargazers"><img src="https://img.shields.io/github/stars/0-AI-UG/cate?style=flat-square" alt="Stars" /></a>
</p>

<p align="center">
  <img src="assets/cate-canvas.gif" alt="Agents, Terminals, Editoren und Browser auf einem Cate-Canvas" width="900" />
</p>

<p align="center">
  <a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a> · <a href="README.fr.md">Français</a> · <a href="README.de.md">Deutsch</a>
</p>

## Warum Cate

Fünf Agents in fünf Terminal-Tabs werden schnell unübersichtlich: Welcher arbeitet, welcher ist fertig, welcher wartet auf dich? Cate legt alle Agents, Terminals, Editoren und Browser eines Projekts auf einen zoombaren Canvas. Jeder Agent bekommt seinen eigenen Worktree, seinen eigenen Bereich und einen Status, den du auf einen Blick siehst.

## Installation

Lade die neueste Version für macOS, Windows oder Linux von der [Releases-Seite](https://github.com/0-AI-UG/cate/releases/latest), oder auf macOS:

```sh
brew install --cask cate
```

Öffne einen Ordner und er wird zum Workspace. Konfiguration ist nicht nötig.

## Funktionen

- **Agents nebeneinander.** Starte Claude Code, Codex, OpenCode oder Pi in einem beliebigen Terminal. Cate zeigt, ob jeder gerade arbeitet, fertig ist oder wartet, und meldet sich, wenn einer eine Antwort braucht.
- **Ein Worktree pro Aufgabe.** Gib der Aufgabe einen Namen und Cate legt Branch und Worktree an, aus einem lokalen Branch, einem Remote-Branch oder einem offenen Pull Request. Panels tragen die Farbe ihres Worktrees.
- **Braucht Aufmerksamkeit.** Die Seitenleiste listet alle Agents, die auf dich warten, über alle Workspaces hinweg. Ein Klick bringt dich hin.
- **Alles auf dem Canvas.** Terminals, Monaco-Editoren, Browser, Reviews der Agent-Änderungen sowie PDF-, Bild- und Markdown-Viewer. Frei schwebend, als Tabs und Splits angedockt oder in einem eigenen Fenster.
- **Verbundene Panels.** Zieh eine Verbindung von einem Agent zu einem Browser oder Editor und der Agent bekommt dieses Panel als Kontext.
- **Deine Computer, überall.** Kopple einen anderen Computer oder dein iPhone einmal per QR-Code und öffne alle Workspaces darauf. Alle sehen dieselben Terminals, Agents und Layouts, live und Ende-zu-Ende verschlüsselt.
- **Lokal oder remote.** Öffne einen lokalen Ordner, einen SSH-Host oder eine WSL-Distribution. Terminals, Git und Agents laufen dort, wo die Dateien liegen.
- **Sessions überstehen Neustarts.** Terminals kommen mit ihrem Verlauf zurück und jeder Agent setzt sein Gespräch fort.
- **Eine CLI für Agents.** In einem Cate-Terminal kann ein Agent mit `cate` ein Browser-Panel steuern, ein anderes Terminal lesen, Dateien öffnen und andere Agents starten oder anweisen.

Alles andere findest du unter `Cmd+K`. Tastenkürzel lassen sich in den Einstellungen ändern.

## Geräte verbinden

Cate läuft auf jedem Computer im Hintergrund und stellt alle Workspaces darauf bereit. Mit **Share** koppelst du ein weiteres Gerät, im selben Netzwerk oder von überall über Cate Connect. Ein verbundenes Gerät kann jeden Workspace auf diesem Computer öffnen und ihn in deinem Namen nutzen; entfernst du es, wird es sofort getrennt.

Wenn du Cate beendest, machen Agents ihre Arbeit fertig, danach stoppt der Workspace. Cate fragt vorher, wenn dabei ein Befehl enden würde. Mit Keep awake läuft alles weiter, und auf einem Server laufen Workspaces einfach weiter. Cate hält deine Computer für dich auf derselben Version.

## Mitmachen

Issues und Pull Requests sind willkommen. [CONTRIBUTING.md](CONTRIBUTING.md) beschreibt den Build aus dem Quellcode, [docs/architecture.md](docs/architecture.md) den Aufbau von Cate.

Wenn dir Cate hilft, hilft ein Stern anderen, es zu finden.

## Lizenz

[MIT](LICENSE)
