# Contributing to Liham

Thanks for looking. Bug reports, fixes, design work, packaging and new features are all welcome. You don't need a mail account to work on it: the demo mailbox has everything.

## Set up

You need Linux, a current stable Rust, a C compiler, CMake, Perl and a few libraries:

```sh
# Debian, Ubuntu
sudo apt install build-essential cmake perl pkg-config libfontconfig-dev libfreetype-dev \
  libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libxcb-xkb-dev
# Arch
sudo pacman -S --needed base-devel cmake perl fontconfig freetype2 wayland libxkbcommon libxkbcommon-x11 libxcb
```

Then:

```sh
cargo run -p liham -- --demo
```

The first build compiles a database, a TLS library and a UI toolkit, so it takes a while. After that a change in the app takes seconds. Debug builds optimize the dependencies and feel close to a release build.

## Find your way

| Where | What |
| --- | --- |
| `crates/engine` | Everything about mail, with no interface: IMAP sync, sending, storage, search, HTML cleaning. |
| `crates/render` | Cleaned HTML in, picture tiles out, on its own thread. |
| `crates/app` | The window, and `session.rs` for what goes on without it. `app.rs` holds the mailbox, `reader.rs` a conversation, `compose.rs` writing, `setup.rs` adding an account. |

A change you make to a mail is stored first, shown at once and sent to the server afterwards. Sync brings back what the server says. So the interface never waits for the network, and `Undo` works offline. `store.rs` and `sync.rs` are the two files to read for this.

[PRODUCT.md](PRODUCT.md) says what Liham wants to be. It settles most design questions.

## Check your change

```sh
cargo fmt --all
cargo clippy --workspace --all-targets --features liham/driver -- -D warnings
cargo test --workspace
```

If you touched syncing, sending or connections, also run the tests against real servers. They need Podman, and start a throwaway Dovecot and Mailpit on your computer:

```sh
scripts/test-servers.sh up
LIHAM_TEST_SERVERS=1 cargo test -p liham-engine --test live
scripts/test-servers.sh down
```

If you changed how something looks, add a screenshot in both light and dark. `scripts/drive.py` can click, type and take screenshots of the demo mailbox in an invisible desktop; its first lines explain how.

If you touched the store or the list, run the [benchmarks](docs/BENCHMARKS.md) before and after.

## Pull requests

- For anything big, open an issue first, so nobody works for nothing.
- One change per pull request. Say what was wrong and how you know it is fixed.
- A bug fix comes with a test when a test can catch it.
- Never put real mail, addresses or passwords in tests, issues or screenshots. Use the `.example` domains.
- New dependencies need a reason. `cargo deny check` must pass.
- Keep mail private: nothing may contact a server because a message was opened, unless the reader allowed it.

By contributing you agree that your work is under the [MIT license](LICENSE).

Be kind and assume good intent. Harassment isn't tolerated.
