<h1>
<p align="center">
  <img src="luedd-app/src-tauri/icons/128x128.png" alt="Lüdd logo" width="128">
  <br>Lüdd
</h1>
  <p align="center">
    A download manager with a desktop app, a command line tool and a browser extension.
    <br />
    Plain HTTP, HLS and DASH.
    <br />
    <a href="#about">About</a>
    ·
    <a href="#download">Download</a>
    ·
    <a href="#documentation">Documentation</a>
    ·
    <a href="CONTRIBUTING.md">Contributing</a>
    ·
    <a href="HACKING.md">Developing</a>
   ·
    <a href="README.de.md">Deutsch</a>
  </p>
</p>

## About

Lüdd downloads files and streams. Send a link from the browser with its
extension, queue it in the desktop app, or script it from the command line.

## Download

Windows: download the installer and the browser extension from the [latest release](https://github.com/tung1883/luedd/releases/latest). It is a beta and not signed, so Windows shows a warning; the release notes explain how to continue. You also need ffmpeg on your `PATH`.

To build it yourself, see [Developing Lüdd](HACKING.md).

## Documentation

- [Using Lüdd](docs/usage.md): Instagram and the browser extension.

## Contributing and Developing

Ideas and bug reports are welcome. Read
[Contributing to Lüdd](CONTRIBUTING.md) before you open a pull request, and
[Developing Lüdd](HACKING.md) to build it.

## Roadmap and Status

Lüdd works for everyday downloads. Large download lists and some sites need work.

The plan, roughly in order:

|  #  | Step | Status |
| :-: | --- | :----: |
| 1 | HTTP, HLS and DASH downloads | ✅ |
| 2 | Desktop app, command line and browser extension | ✅ |
| 3 | Instagram with a main and a fallback engine | ✅ |
| 4 | Google Drive documents | ⚠️ |
| 5 | Studocu documents | ⚠️ |
| 6 | Scribd documents | ⚠️ |
| 7 | JSON sources | ❌ |
| 8 | gallery-dl | ❌ |
| 9 | Hosts that block downloads over a VPN | ❌ |
| 10 | Settings for each plugin | ❌ |
| 11 | Short display of long links | ❌ |
| 12 | Image previews in the background | ❌ |
| 13 | A file list that loads as you scroll | ❌ |
| 14 | Download queue reliability | ⚠️ |
| 15 | Site blocker | ❌ |
| 16 | Duplicate finder | ❌ |

### Sites

#### Google Drive documents

Code is there. Check it against current pages and handle its failures with clear messages.

#### Studocu documents

Code is there. Check it against current pages.

#### Scribd documents

Code is there. Check it against current pages.

#### JSON sources

A plugin that takes a list of files from a JSON address or file and queues them.

#### gallery-dl

Use gallery-dl for the many gallery sites it already knows.

### Network

#### Hosts that block downloads over a VPN

A general method for this kind of blocking, not a fix for one host: notice the refusal, say what happened, and offer another route for that download.

### Interface

#### Settings for each plugin

Each plugin shows its own options in one place.

#### Short display of long links

Show a readable name instead of a very long address, magnet links above all. Copying still gives the full link.

### Speed

#### Image previews in the background

Make previews quietly, without slowing the window.

#### A file list that loads as you scroll

The list lags with a large download history. Load only what is visible.

### Reliability

#### Download queue reliability

Go through the queue logic again, with tests for pause, retry and restart.

### Later

#### Site blocker

Keep chosen sites from being picked up.

#### Duplicate finder

Notice files that were downloaded before, by content and not only by name.

## Related projects

Other projects by the same author:

- [Umbr](https://github.com/tung1883/umbr): Run many AI coding agents without losing grip on your system.
- [Totality](https://github.com/tung1883/totality): A fast file manager for Windows: PC drives, Mac disks, clouds, free encrypted storage.
- [Plain](https://github.com/tung1883/plain): A minimal Android phone that still gets work done.

## License

[MIT](LICENSE)
