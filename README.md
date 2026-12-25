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

<p align="center">
  <img src="assets/screenshots/review.webp" width="100%" alt="Reviewing a stream's shorts in Berber: the list, the vertical video, and its title, description and layout">
</p>

A fast desktop app for Windows, macOS and Linux, written in Rust with [GPUI](https://www.gpui.rs).
Everything runs on your machine (transcription with a local Whisper model, cutting
and rendering with ffmpeg) except the language model: bring a Claude API key, or use
the Claude Code you already have installed.

It is built for every kind of channel: just chatting, gaming, software, and more.

> Early days: Berber works from a Twitch VOD or a video file to finished shorts, but expect
> rough edges. YouTube and Kick are not supported yet.

## How it works

1. **Add a stream**: paste a Twitch VOD link or pick a video file.
2. **Let Berber work**: it transcribes the stream, finds the moments worth keeping, and cuts,
   frames, captions and titles them.
3. **Review**: watch each short, see why it was picked, then approve or reject it.
4. **Export**: approved shorts come out as vertical videos, each with its title and
   description to post with it.

### Fix the captions and the cut

<img src="assets/screenshots/captions.webp" width="100%" alt="The editor: captions next to the video, with the timeline below">

### Frame the camera and the screen

<img src="assets/screenshots/framing.webp" width="100%" alt="The framing editor: boxes for the camera and the screen, with a live preview">

### Export what you approved

<img src="assets/screenshots/approved.webp" width="100%" alt="Approved shorts, ready to export">

<sub>The stream in the screenshots is [fabrika 007](https://www.twitch.tv/videos/2951330876) by [usirin](https://www.twitch.tv/usirin), where the idea for Berber came up.</sub>

## Install

Get the package for your system from the [releases](https://github.com/pasaj-sh/berber/releases):

- **Windows**: the `setup.exe`, or the `.zip` to run it without installing.
- **macOS**: the `.dmg`, `arm64` for Apple silicon and `x86_64` for Intel. Berber is not
  notarized by Apple, so macOS blocks it the first time: open it once, then choose
  **Open Anyway** under System Settings > Privacy & Security.
- **Linux**: the `.AppImage`, or the `.tar.gz`.

On first start, Berber helps you set up what it needs: ffmpeg, yt-dlp, a speech model, and
Claude.

## Build from source

You need a recent stable [Rust](https://rustup.rs), CMake and Clang. Transcription only runs on the
GPU when you ask for it with a feature; a plain `cargo build` uses the CPU and is much slower.

Windows and Linux, with the [Vulkan SDK](https://vulkan.lunarg.com) installed:

```bash
cargo build --release --workspace --features berber-app/vulkan,berber-cli/vulkan
```

macOS:

```bash
cargo build --release --workspace --features berber-app/metal,berber-cli/metal
```

On Linux you also need the packages in
[`linux-deps`](.github/actions/linux-deps/action.yml). The app ends up at
`target/release/berber-app`.

Berber is the first shop in [pasaj](https://github.com/pasaj-sh), an arcade of small tools.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

The bundled fonts, Inter and Bricolage Grotesque, are under the SIL Open Font License 1.1;
its texts are in `crates/berber-core/assets/fonts` and in every package.

Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in this project by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
