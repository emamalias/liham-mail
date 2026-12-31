<div align="center">
  <img src="packaging/liham.png" width="96" alt="">
  <h1>Liham</h1>
  <p><strong>A fast, private mail client for Linux, written in Rust.</strong><br>
  No web view, no telemetry, no account with us. Just your mail.</p>
  <p>
    <a href="https://github.com/emamalias/liham-mail/actions/workflows/ci.yml"><img src="https://github.com/emamalias/liham-mail/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="MIT license"></a>
    <a href="CONTRIBUTING.md"><img src="https://img.shields.io/badge/contributions-welcome-brightgreen.svg" alt="Contributions welcome"></a>
  </p>
</div>

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/images/light.png">
  <img src="docs/images/dark.png" alt="Liham showing an inbox next to an open message">
</picture>

*Liham* is Filipino for "letter". It works with any IMAP and SMTP mailbox, including Gmail, iCloud, Yahoo and Fastmail through an app password.

Try it without an account. Nothing is saved and nothing is sent:

```sh
git clone https://github.com/emamalias/liham-mail && cd liham-mail
cargo run --release -p liham -- --demo
```

You need the [build libraries](CONTRIBUTING.md#set-up) first.

> [!NOTE]
> Liham is young: version 0.1, tested on Linux only. It syncs with your server, so what you delete or move there is really deleted or moved.

## Fast

| What | Result |
| --- | ---: |
| Launch until the mailbox is on screen | **149 ms** |
| Open the inbox of a 100,000-message mailbox | **1.1 ms** |
| Search those 100,000 messages for two words | **3.2 ms** |
| Processor use while idle | **0.1 %** of one core |
| Private memory with the mailbox open | **27 MB** (118 MB with shared files) |

Launch, processor and memory are for the small demo mailbox; the 1.1 ms and 3.2 ms are the encrypted store alone, without drawing. Measured on a Ryzen 7 7700. [How we measured, the slower cases, and how to run it yourself](docs/BENCHMARKS.md).

## What it does

- **All your accounts** in one inbox, or one at a time, as conversations.
- **Search** that answers while you type, also offline.
- **Look before you send, or save.** Hover an attachment to see its first page, picture or text.
- **Undo send.** Every email counts down first. Take it back, or send it right away.
- **The keyboard.** `J` and `K` to move, `E` to archive, `R` to reply, `/` to search, `Z` to undo. The rest is in Settings.
- **Desktop manners.** Light and dark, notifications that open the email, a quiet chime you can turn off.
- **New mail without the window.** Turn on *Run in the background* in Settings, and Liham keeps checking after you close it and starts when you log in.
- **Easy setup.** Type your address and Liham looks for the servers. You can also set host, port and security yourself.

<img src="docs/images/undo-send.png" alt="An email counting down, with Send now and Undo">

## Private

- Mail on your disk is encrypted with SQLCipher. The key and your passwords are only in the system keyring.
- Connections are encrypted and certificates are checked, unless you choose "None" for a server yourself.
- Messages are cleaned before they are shown: no scripts, forms or frames. The part that draws them has no network access of its own.
- Remote pictures stay blocked until you allow them, so senders can't see that you opened their mail.
- A link that shows one address and opens another asks first. Known tracking parameters are removed.

Attachments you save are ordinary unencrypted files. Nobody outside the project has audited Liham yet. [Report a security problem](SECURITY.md).

## Install

There are no packages yet, so build it:

```sh
cargo build --release -p liham
install -Dm755 target/release/liham ~/.local/bin/liham
install -Dm644 packaging/liham.desktop ~/.local/share/applications/liham.desktop
install -Dm644 packaging/liham.svg ~/.local/share/icons/hicolor/scalable/apps/liham.svg
```

It needs a Vulkan driver and a system keyring, such as GNOME Keyring or KWallet.

## How it is built

```mermaid
flowchart LR
  server[(Your mail server)] <-->|IMAP, SMTP over TLS| engine
  engine[<b>engine</b><br>sync, send, search, clean] <--> store[(Encrypted SQLite)]
  engine -->|cleaned HTML| render[<b>render</b><br>layout to pictures]
  render --> app[<b>app</b><br>the window]
  engine <--> app
```

Three crates and about 10,000 lines of Rust. The window is drawn by [GPUI](https://www.gpui.rs), the toolkit behind the Zed editor, and messages are laid out by [Blitz](https://github.com/DioxusLabs/blitz), not a browser.

## Help build it

Good places to start, roughly from small to large:

- [ ] Faster search for very common words, and faster recipient suggestions ([numbers](docs/BENCHMARKS.md#mail-store))
- [ ] Packages: AUR, Flatpak, Nix, `.deb`
- [ ] Translations: all text is English and still in the code
- [ ] A fair benchmark against other mail clients
- [ ] Formatted text when writing (today it is plain text)
- [ ] Microsoft and Google sign-in with OAuth. Outlook.com doesn't work without it
- [ ] macOS and Windows. GPUI runs there; Liham was never tried
- [ ] OpenPGP and S/MIME

Pick one, or bring your own. [CONTRIBUTING.md](CONTRIBUTING.md) gets you from clone to pull request, and the demo mailbox means you never need to use your own mail for testing. Say so in an [issue](https://github.com/emamalias/liham-mail/issues) before starting something big.

## Thanks

To the people behind GPUI, gpui-component, Blitz, rustls, SQLCipher, async-imap, lettre, mail-parser, Inter and Lucide.

[MIT](LICENSE). Bundled fonts and icons have [their own licenses](THIRD-PARTY.md).
