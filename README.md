<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cate-logo.svg" />
    <img src="assets/cate-logo-light.svg" alt="Cate" width="140" />
  </picture>
</p>

<p align="center">
  <b>One canvas for all your coding agents.</b><br />
  Run Claude Code, Codex and other agents side by side, each on its own git worktree.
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
  <img src="assets/cate-canvas.gif" alt="Agents, terminals, editors and browsers on one Cate canvas" width="900" />
https://github.com/user-attachments/assets/989d702c-8346-46f4-866f-f2a7c7061f74
</p>

<p align="center">
  <a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a> · <a href="README.fr.md">Français</a> · <a href="README.de.md">Deutsch</a>
</p>

## Why Cate

Five agents in five terminal tabs is a mess: you lose track of which one is working, which one is done and which one is waiting for you. Cate puts every agent, terminal, editor and browser of a project on one zoomable canvas. Each agent gets its own worktree, its own corner of the canvas, and a status you can see at a glance.

## Install

Download the latest release for macOS, Windows or Linux from the [releases page](https://github.com/0-AI-UG/cate/releases/latest), or on macOS:

```sh
brew install --cask cate
```

Open a folder and it becomes a workspace. There is nothing to configure.

## Features

- **Agents side by side.** Start Claude Code, Codex, OpenCode or Pi in any terminal. Cate shows whether each one is working, finished or waiting, and notifies you when one needs an answer.
- **A worktree per task.** Name the task and Cate creates the branch and worktree, from a local branch, a remote branch or an open pull request. Panels carry the worktree's color.
- **Needs attention.** The sidebar lists every agent waiting on you, across workspaces. Click one to jump to it.
- **Everything on the canvas.** Terminals, Monaco editors, browsers, reviews of agent changes, and PDF, image and Markdown viewers. Float them, dock them into tabs and splits, or move them into their own window.
- **Connected panels.** Draw a line from a browser, editor, note or another agent to an agent, and its context flows there with the next prompt.
- **Your computers, everywhere.** Connect another computer or your iPhone once with a QR code and open every workspace on it. Everyone sees the same terminals, agents and layout, live, end-to-end encrypted.
- **Local or remote.** Open a folder on your machine, an SSH host or a WSL distro. Terminals, git and agents run where the files are.
- **Sessions survive restarts.** Terminals come back with their scrollback and each agent resumes its conversation.
- **A CLI for agents.** Inside a Cate terminal, `cate` lets an agent drive a browser panel, read another terminal, open files and start or prompt other agents.

Press `Cmd+K` for everything else. Shortcuts are rebindable in Settings.

## Connecting devices

Cate runs in the background on each computer and serves all the workspaces there. Choose **Share** to pair another one: on the same network, or from anywhere through Cate Connect. A connected device can open every workspace on that computer and use it as you, and removing it disconnects it at once.

When you quit Cate, agents finish what they are doing and then the workspace stops. Cate asks first if a command would end. Keep awake keeps everything running, and on a server workspaces just keep running. Cate keeps your computers on the same version for you.

## Contributing

Issues and pull requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) covers building from source and the workflow, and [docs/architecture.md](docs/architecture.md) explains how Cate is put together.

If Cate is useful to you, a star helps other people find it.

## License

[MIT](LICENSE)
