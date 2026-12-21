<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/berber-logo-dark.svg">
    <img src="assets/berber-logo-light.svg" width="320" alt="Berber">
  </picture>
</p>

<p align="center">
  <a href="#license"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="License: MIT OR Apache-2.0"></a>
  <img src="https://img.shields.io/badge/rust-2024%20edition-orange?logo=rust" alt="Rust 2024 edition">
  <img src="https://img.shields.io/badge/UI-GPUI-black" alt="Built with GPUI">
  <img src="https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-lightgrey" alt="Windows, macOS, Linux">
  <img src="https://img.shields.io/badge/status-early%20development-yellow" alt="Status: early development">
</p>

Your stream's barber: Berber trims long livestream VODs into vertical shorts.

A fast desktop app for Windows, macOS and Linux, written in Rust with [GPUI](https://www.gpui.rs).
Everything runs on your machine (transcription with a local Whisper model, cutting
and rendering with ffmpeg) except the language model: bring a Claude API key, or use
the Claude Code you already have installed.

It is built for every kind of channel: just chatting, gaming, software, and more.

> Early days: Berber works from a Twitch VOD or a video file to finished shorts, but expect
> rough edges. YouTube and Kick are not supported yet.

## Install

Get the package for your system from the [releases](https://github.com/pasaj-sh/berber/releases):

- **Windows**: the `setup.exe`, or the `.zip` to run it without installing.
- **macOS**: the `.dmg`, `arm64` for Apple silicon and `x86_64` for Intel. Berber is not
  notarized by Apple, so macOS blocks it the first time: open it once, then choose
  **Open Anyway** under System Settings > Privacy & Security.
- **Linux**: the `.AppImage`, or the `.tar.gz`.

On first start, Berber helps you set up what it needs: ffmpeg, yt-dlp, a speech model, and
Claude.

Berber is the first shop in [pasaj](https://github.com/pasaj-sh), an arcade of small tools.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

The bundled fonts, Inter and Bricolage Grotesque, are under the SIL Open Font License 1.1;
its texts are in `crates/berber-core/assets/fonts` and in every package.

Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in this project by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
