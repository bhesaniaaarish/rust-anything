---
title: Install Rust Anything
description: Install rust-anything from crates.io, npm, Homebrew, Scoop, a .deb, Nix or a release binary, and the runtimes each language needs.
---

# Install

## Desktop app

[![Rustify for Apple Silicon](/brand/rustify-mac.svg){width=197 height=28}](/docs/guides/rustify)

[Open the Rustify guide](/docs/guides/rustify) to port a function, CLI or HTTP server, or check whether Rust is worth it, with Rustify 0.4.0. Rustify runs on Apple Silicon Macs today. Windows and Linux versions are planned.

## From crates.io, npm or a release

::: tabs
== cargo
```sh
cargo install rust-anything
rust-anything setup
```
== npm
```sh
npm install -g rust-anything
rust-anything setup
```
:::

npm installs the same binary, for JavaScript projects.

For macOS, Linux and Windows, see the [downloads and checksums](#release-evidence) below. In Claude Code you can also install the plugin (the MCP server and skill require the CLI on `PATH`).

```text
/plugin marketplace add erkamyaman/rust-anything
/plugin install rust-anything@rust-anything
```

## Release evidence

<!-- include: docs/install.md#release-evidence -->

## Package managers

<!-- include: docs/install.md#package-managers -->

## From source

<!-- include: docs/install.md#install -->

## Update or remove

<!-- include: docs/install.md#update-or-remove -->
