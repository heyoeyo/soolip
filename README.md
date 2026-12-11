# soolip

This **S**tupidly **O**ver **O**ptimized **L**auncher of **I**nsignificant **P**roportions aims to be a lightweight Wayland application launcher.

<p align="center">
  <img src="https://github.com/user-attachments/assets/a63cbfae-154a-4fc4-9046-74d11095599c" width=814 height=565 alt="Default appearance of soolip">
</p>

Typically, it should manage at least ~10x lower CPU usage than other popular launchers. Though fully usable, this is still a work-in-progress...

## Build

Building requires [cargo](https://rust-lang.org/tools/install/). From the project root folder, run:

```bash
cargo run --release
```

This will create an executable file under `target/release/soolip`. This can then be bound to a keypress (usually managed by your Wayland compositor) to quickly bring up the launcher.

### Dependencies

- Spellcheck mode requires `hunspell` to be installed on your system
- Copying out of the launcher requires `wl-copy` to be installed
- The clipboard history requires a daemon to be running (from launching with `soolip --daemon`)
- Doesn't work on Gnome (requires support for the `wlr-layer-shell-unstable-v1` protocol)

## Acknowledgements

This project is my first real go at 'agentic' coding. Most of the work was done using Sonnet 5.5 (from Claude Code), with some Qwen4 thrown in for testing. As an experiment, the agent was used to implement optimizations that would normally be avoided due to the added complexity.

This launcher is _very_ heavily inspired by [Vicinae](https://www.vicinae.com/). It's an amazing general-purpose option, but heavy on resources and has an awkward (imo) clipboard history implementation.
