# Ryoku

A calm desktop browser for Windows, made by Ryo. Ryoku's own parts are written in Rust; pages are
shown by [Helium](https://github.com/imputnet/helium), a light and private build of Chromium, so
extensions from the Chrome Web Store work.

- **Search that asks several engines at once** (DuckDuckGo, Brave, Bing, Startpage, Wikipedia) and shows one list. It runs on your computer.
- **Vertical tabs, rounded pages and themes** that change without a restart.
- **uBlock Origin** built in.
- **A password vault** kept only on your computer, encrypted with Argon2id and AES-256-GCM.
- **Dark themes for any website.**
- **Sleeping tabs:** tabs out of use give their memory back.

## Download

1. Get **Ryoku-windows-x64.zip** from the [latest release](https://github.com/Ryobyte/ryoku/releases/latest). It has everything in it.
2. Unzip the whole folder somewhere you will keep it.
3. Open `Ryoku.exe`.

Ryoku is not signed, so Windows may say it protected your PC. If you trust it, choose **More info**, then **Run anyway**.

## Build it yourself

You need Windows 10 or 11 (64-bit), [Rust](https://rustup.rs) and the Visual Studio C++ Build Tools.

1. Download this repository.
2. Run `BUILD.bat`. The first time, it downloads Helium (205 MB) and checks it against a fixed SHA-256.

The browser is then `dist\Ryoku\Ryoku.exe`.

## How it fits together

| Folder | What it is |
|---|---|
| `crates/ryoku` | The program: starts the local server and Helium, applies themes, closes both |
| `crates/metasearch` | The local server: search, settings, vault, website themes |
| `crates/ui` | The pages and the built-in extension |
| `crates/browser` | The earlier version, on CEF. Not built by `BUILD.bat` |

## License

Ryoku's own code is under the [Apache License 2.0](LICENSE): use it, change it and share it, also for
money. In return, keep the [NOTICE](NOTICE) file, which credits Ryo.

Helium keeps its own license (GPL-3.0), and so does the changed copy of it in the download.

## Credits

Ryoku is based on [Helium](https://github.com/imputnet/helium) by imput and contributors (GPL-3.0),
which builds on [ungoogled-chromium](https://github.com/ungoogled-software/ungoogled-chromium) and
[Chromium](https://www.chromium.org/). Ad blocking is [uBlock Origin](https://github.com/gorhill/uBlock)
by Raymond Hill (GPL-3.0). Their authors do not make or endorse Ryoku. [CREDITS.txt](CREDITS.txt)
lists what Ryoku changes in Helium.
