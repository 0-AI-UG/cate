<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cate-logo.svg" />
    <img src="assets/cate-logo-light.svg" alt="Cate" width="140" />
  </picture>
</p>

<p align="center">
  <b>一块画布，装下你所有的编程 Agent。</b><br />
  Claude Code、Codex 等 Agent 并排运行，每个都有自己的 git worktree。
</p>

<p align="center">
  <a href="https://github.com/0-AI-UG/cate/releases/latest"><b>下载</b></a> ·
  <a href="https://cate.cero-ai.com">官网</a> ·
  <a href="https://cate.cero-ai.com/blog">博客</a> ·
  <a href="CHANGELOG.md">更新日志</a>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/github/license/0-AI-UG/cate?style=flat-square" alt="MIT License" /></a>
  <a href="https://github.com/0-AI-UG/cate/releases"><img src="https://img.shields.io/github/downloads/0-AI-UG/cate/total?style=flat-square" alt="Downloads" /></a>
  <a href="https://github.com/0-AI-UG/cate/stargazers"><img src="https://img.shields.io/github/stars/0-AI-UG/cate?style=flat-square" alt="Stars" /></a>
</p>

<p align="center">
  <img src="assets/cate-canvas.gif" alt="同一块 Cate 画布上的 Agent、终端、编辑器和浏览器" width="900" />
</p>

<p align="center">
  <a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a> · <a href="README.fr.md">Français</a> · <a href="README.de.md">Deutsch</a>
</p>

## 为什么用 Cate

五个 Agent 开在五个终端标签页里，很快就乱了：哪个在干活、哪个做完了、哪个在等你，根本分不清。Cate 把一个项目的所有 Agent、终端、编辑器和浏览器放在同一块可缩放的画布上。每个 Agent 有自己的 worktree、自己的一块区域，状态一眼可见。

## 安装

从 [Releases 页面](https://github.com/0-AI-UG/cate/releases/latest) 下载 macOS、Windows 或 Linux 版本，macOS 也可以用 Homebrew：

```sh
brew install --cask cate
```

打开一个文件夹，它就是一个工作区，不需要任何配置。

## 功能

- **Agent 并排工作。** 在任意终端里启动 Claude Code、Codex、OpenCode 或 Pi。Cate 显示每个 Agent 是在工作、已完成还是在等你，需要你回复时会通知你。
- **一个任务一个 worktree。** 写下任务名，Cate 就从本地分支、远程分支或打开的 PR 创建分支和 worktree。面板带着 worktree 的颜色。
- **需要处理。** 侧边栏列出所有工作区里正在等你的 Agent，点一下直接跳过去。
- **一切都在画布上。** 终端、Monaco 编辑器、浏览器、Agent 改动的审查，以及 PDF、图片和 Markdown 查看器。可以浮动、停靠成标签和分屏，或拖成独立窗口。
- **连接面板。** 从 Agent 拉一条连线到浏览器或编辑器，Agent 就能把那个面板当作上下文。
- **实时共享工作区。** 用二维码配对另一台电脑或你的 iPhone。所有人实时看到同样的终端、Agent 和布局，端到端加密。
- **本地或远程。** 打开本机文件夹、SSH 主机或 WSL 发行版。终端、git 和 Agent 都在文件所在的机器上运行。
- **重启不丢会话。** 终端恢复滚动记录，每个 Agent 接着之前的对话继续。
- **给 Agent 用的 CLI。** 在 Cate 终端里，Agent 可以用 `cate` 操作浏览器面板、读取其他终端、打开文件，以及启动或指挥其他 Agent。

其他一切都在 `Cmd+K` 里。快捷键可以在设置中修改。

## 共享和远程工作区

每个工作区在存放文件的机器上都有一个小的后台运行时。点击 **共享** 即可配对其他设备：同一网络内直连，或通过 Cate Connect 从任何地方连接。配对的设备拥有工作区的完整权限，移除设备会立即断开它。

工作区设置 → 可用性 决定退出 Cate 后的行为：跑完当前任务再停止、保持可用，或立即停止。客户端和运行时版本同步更新，旧的运行时由 Cate 自动更新。

## 参与贡献

欢迎提交 issue 和 pull request。从源码构建和贡献流程见 [CONTRIBUTING.md](CONTRIBUTING.md)，整体架构见 [docs/architecture.md](docs/architecture.md)。

如果 Cate 对你有用，点个 star 能帮更多人发现它。

## 许可证

[MIT](LICENSE)
