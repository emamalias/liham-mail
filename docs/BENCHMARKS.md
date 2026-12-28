# Benchmarks

Measured on 28 December 2026 at version 0.1.0. AMD Ryzen 7 7700, 32 GB memory, Radeon RX 9000 series, Linux 7.3, Rust 1.100, release build. Your numbers will differ; the commands below give them.

There is no comparison with other mail clients, because we haven't measured any under the same conditions. A fair one would be a welcome contribution.

## Mail store

100,000 messages with their text, in one encrypted (SQLCipher) database on disk. Median and worst of 15 runs.

| What | Median | Worst |
| --- | ---: | ---: |
| Inbox, first 400 conversations | 1.08 ms | 2.16 ms |
| Inbox, unread only | 1.14 ms | 2.77 ms |
| Folders with unread counts | 0.31 ms | 0.60 ms |
| Open a conversation | 0.04 ms | 0.18 ms |
| Search, two words, 3 results | 3.17 ms | 3.90 ms |
| Search, a very common word | 90.2 ms | 93.6 ms |
| Search, only the letter "h" | 168 ms | 169 ms |
| Suggest recipients while typing | 20.7 ms | 21.6 ms |

Storing all 100,000 messages took 23.6 s, about 4,200 a second including the search index. The messages are generated and short, so a real mailbox will be larger on disk.

```sh
cargo run --release -p liham-engine --example bench -- 100000
```

The last three rows of the table are the slow ones, and the best place to start if you like making things faster.

## The app

The demo mailbox at 1360×860 in a headless sway on the real graphics card.

| What | Result |
| --- | ---: |
| Launch until the mailbox is on screen | 149 ms (median of 9), 152 ms worst |
| Processor time to open the next conversation, all threads | 7.4 ms |
| Processor use while idle | 0.1 % of one core |
| Memory with the mailbox open | 118 MB, of which 27 MB private |
| Memory after opening 240 conversations | 132 MB, of which 32 MB private |
| Program size | 76 MB in one file, fonts and database included |

- Launch is a warm start, read from screen pixels. The demo mailbox is small and doesn't touch the keyring, so your own mail opens a little later.
- "Private" leaves out memory backed by files, such as the program itself and the graphics driver.

```sh
cargo build --release -p liham --features bench
scripts/drive.py --bench --bin target/release/liham
```

Rebuild without `--features bench` before you install: that feature lets a script control the app.
