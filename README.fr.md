<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cate-logo.svg" />
    <img src="assets/cate-logo-light.svg" alt="Cate" width="140" />
  </picture>
</p>

<p align="center">
  <b>Un seul canevas pour tous vos agents de code.</b><br />
  Lancez Claude Code, Codex et d’autres agents côte à côte, chacun dans son propre git worktree.
</p>

<p align="center">
  <a href="https://github.com/0-AI-UG/cate/releases/latest"><b>Télécharger</b></a> ·
  <a href="https://cate.cero-ai.com">Site web</a> ·
  <a href="https://cate.cero-ai.com/blog">Blog</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/github/license/0-AI-UG/cate?style=flat-square" alt="MIT License" /></a>
  <a href="https://github.com/0-AI-UG/cate/releases"><img src="https://img.shields.io/github/downloads/0-AI-UG/cate/total?style=flat-square" alt="Downloads" /></a>
  <a href="https://github.com/0-AI-UG/cate/stargazers"><img src="https://img.shields.io/github/stars/0-AI-UG/cate?style=flat-square" alt="Stars" /></a>
</p>

<p align="center">
  <img src="assets/cate-canvas.gif" alt="Agents, terminaux, éditeurs et navigateurs sur un même canevas Cate" width="900" />
</p>

<p align="center">
  <a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a> · <a href="README.fr.md">Français</a> · <a href="README.de.md">Deutsch</a>
</p>

## Pourquoi Cate

Cinq agents dans cinq onglets de terminal, c’est vite le chaos : on ne sait plus lequel travaille, lequel a terminé et lequel vous attend. Cate réunit tous les agents, terminaux, éditeurs et navigateurs d’un projet sur un seul canevas zoomable. Chaque agent a son worktree, son coin du canevas et un état visible d’un coup d’œil.

## Installation

Téléchargez la dernière version pour macOS, Windows ou Linux sur la [page des releases](https://github.com/0-AI-UG/cate/releases/latest), ou sur macOS :

```sh
brew install --cask cate
```

Ouvrez un dossier et il devient un espace de travail. Rien à configurer.

## Fonctionnalités

- **Des agents côte à côte.** Lancez Claude Code, Codex, OpenCode ou Pi dans n’importe quel terminal. Cate indique si chacun travaille, a terminé ou attend, et vous prévient quand l’un d’eux a besoin d’une réponse.
- **Un worktree par tâche.** Nommez la tâche et Cate crée la branche et le worktree, depuis une branche locale, une branche distante ou une pull request ouverte. Les panneaux prennent la couleur de leur worktree.
- **À traiter.** La barre latérale liste tous les agents qui vous attendent, dans tous les espaces de travail. Un clic vous y amène.
- **Tout sur le canevas.** Terminaux, éditeurs Monaco, navigateurs, revues des modifications des agents, et visionneuses PDF, image et Markdown. Flottants, ancrés en onglets et en splits, ou dans leur propre fenêtre.
- **Panneaux connectés.** Tracez une connexion d’un agent vers un navigateur ou un éditeur, et l’agent reçoit ce panneau comme contexte.
- **Vos ordinateurs, partout.** Associez une seule fois un autre ordinateur ou votre iPhone avec un QR code et ouvrez tous ses espaces de travail. Tout le monde voit les mêmes terminaux, agents et dispositions, en direct, avec un chiffrement de bout en bout.
- **Local ou distant.** Ouvrez un dossier local, un hôte SSH ou une distribution WSL. Terminaux, git et agents tournent là où se trouvent les fichiers.
- **Les sessions survivent aux redémarrages.** Les terminaux reviennent avec leur historique et chaque agent reprend sa conversation.
- **Une CLI pour les agents.** Dans un terminal Cate, `cate` permet à un agent de piloter un navigateur, lire un autre terminal, ouvrir des fichiers et lancer ou relancer d’autres agents.

`Cmd+K` pour tout le reste. Les raccourcis sont modifiables dans les réglages.

## Associer des appareils

Cate tourne en arrière-plan sur chaque ordinateur et en sert tous les espaces de travail. Choisissez **Share** pour associer un autre appareil, sur le même réseau ou depuis n’importe où via Cate Connect. Un appareil associé peut ouvrir tous les espaces de cet ordinateur et l’utiliser en votre nom, et le retirer le déconnecte immédiatement.

Quand vous quittez Cate, les agents terminent leur travail, puis l’espace de travail s’arrête. Cate demande d’abord si une commande devait être interrompue. Keep awake garde tout en marche, et sur un serveur les espaces de travail continuent simplement de tourner. Cate garde vos ordinateurs à la même version pour vous.

## Contribuer

Issues et pull requests sont bienvenues. [CONTRIBUTING.md](CONTRIBUTING.md) explique comment compiler depuis les sources, et [docs/architecture.md](docs/architecture.md) comment Cate est construit.

Si Cate vous est utile, une étoile aide d’autres personnes à le trouver.

## Licence

[MIT](LICENSE)
