# AGENTS.md

Notes for AI agents that read PLTX files with this tool, and for agents that change this repository.

## Reading recordings

- Start with `pltx info FILE --json`: channels (name, unit, kind), the time span and whether the file is finalized.
- Every command takes `--json`. Stdout then holds exactly one JSON object; warnings go to stderr. On failure the exit
  code is non-zero and stdout holds `{"error": {"message": ...}}`. Exit code 2 with `error.needs` means "repeat with
  the flag named there"; exit code 2 without it is a usage error (a wrong command or argument).
- FILE can be a path, an `http(s)://` URL (the server must support byte ranges) or `s3://bucket/key` (credentials from
  the standard `AWS_*` environment variables; `AWS_ENDPOINT_URL` for R2, MinIO and other S3-compatible stores).
- `--from` and `--to` are seconds from the start of the recording, or ISO 8601 dates when the recording clock is Unix
  time. Both ends are inclusive. Returned times are the times stored in the file, not offsets,
  except `min_at` and `max_at`.
- `read --json` returns at most 2,000 samples. When `truncated` is true, `total` is the full count: narrow the window,
  or write everything with `read -o out.csv` or `export`.
- An unknown channel name fails and lists the closest names in `error.suggestions`.
- `overview` (first, minimum, maximum and last per bin) is for display and for finding where something happens. Never
  compute a mean, RMS or any other statistic from overview rows: they hold at most four samples per bin. Use
  `stats`, or `read`/`export` and compute from the raw samples.
- `overview` uses the stored overview index when one matches the request (`"source": "index"`), otherwise it reads raw
  data (`"source": "scan"`). For a large remote file without a matching index it stops with exit code 2 and the
  estimated size; add `--scan` only if reading that much is acceptable.
- `stats` without `-c` summarises every numeric channel. `compare A B` gives the same numbers for two files side by
  side, matched by channel name, with `mean_diff` (B minus A) and the names found in only one file (`only_a`,
  `only_b`). `--from` and `--to` count from each file's own start.
- Use `compare A B --changed` when a recording has many channels: it keeps those that changed by 10% or more, largest
  change first, names uncertain ones in `possible`, and counts the rest in `hidden`. `--changed=2` sets another limit
  (with `=`), `--changed=0` shows every difference in the numbers except a count that only follows the length.
- `changed` names what changed most and `change_percent` by how much: `mean`, `min`, `max` or `spread` in percent of
  the larger standard deviation (it can pass 100), `samples` in finite samples per second, `value` for a constant
  channel (100, or relative to the level for single samples), `non-finite` (100) when only one file has such values,
  and `no data` (`change_percent` is null) when only one file has values. `unit_b` is there whenever the units differ;
  `changed` is `unit` when nothing else changed. The percentage says how unusual a change is for that channel, not how
  serious: one odd sample on a quiet channel ranks high.
- `possible`, next to `channels`, names the channels that changed by the limit or more but in a way that slow noise
  explains too. A fault in a part of the run, such as a valve that sticks halfway, often ends up there: look at each
  with `overview`, or compare that part with `--from` and `--to`.
  Without `--changed`, and with `--changed=0`, the channel itself has `"uncertain": true` and a `?` in the table.
- `min_at` and `max_at`, in `stats` and `compare`, are the first times of the minimum and maximum in seconds from the
  start of the recording, ready for `--from` and `--to`. The table of `compare` shows the time, rounded to a
  microsecond, when a minimum or maximum changed most.
- `compare` misses what keeps these numbers (another frequency, a shift in time) and hides a shift that is small
  against the signal's own swing, such as 30 rpm on a sweep from 0 to 3000 rpm: pick a steady part with `--from` and
  `--to`, or a lower limit. What noise explains is already taken off, but a signal that needs a tenth of the recording
  or more to change can still show without a fault, and so do counters when the lengths differ.
- In Python, `pltxfile.compare(a, b, changed=True)` returns the object of `compare --json`.
- Tables and all `compare` output round to 6 significant digits and at least two decimals; whole numbers stay exact.
  `stats --json` gives full precision.
- `info` shows the recording's `meta` (free-form strings such as test setup, software version or result; FORMAT.md)
  and marks text channels (`"text": true`, such as notes: one Unicode scalar value per sample, 0 ends a text). `stats`
  and `compare` leave text channels out unless named; CAN channels have no statistics.
- `notes list FILE` gives each note's index, time and text. `notes add FILE --at T TEXT`, `notes edit FILE INDEX
  TEXT` and `notes remove FILE INDEX` need `-o NEW` (a new file) or `--in-place`. `--in-place` writes and verifies a
  copy next to the file before it replaces it, so a failure leaves the file unchanged. It refuses a file with bytes
  after its last usable commit (use `-o`, or `finalize` first) and must never be used on a file a recorder is still
  writing. Every rewrite stores invalid characters of existing notes as U+FFFD. `add` makes a `Notes` text channel when
  the file has none; with several text channels, choose one with `-c`.
- `verify` checks every checksum, pointer and time order. A file that fails it may still be partly readable.
- `finalize` changes the file in place. Use it only on a local copy that no recorder is writing. It also adds a
  1,024-bin overview to files that have none, for the channels that gain enough from it: it is left out where
  it is more than an eighth of the channel's own size and not negligible for the file. If the tail it would drop still holds intact commits, the file is
  damaged: it stops and says so. Report that; use `--force` only when told to.
- `import`, `cut`, `merge`, `export` and `read -o` write a new local file, refuse to replace an existing one, and
  remove their output again when they fail. `merge` keeps every
  sample of every input, so samples present in two inputs appear twice; `cut` the inputs first if they overlap.
- `import`, `cut` and `merge` take `--tolerance-percent P` (above 0, at most 1): values are rounded by at most P% of
  the usual range of their channel nearby, which makes noisy recordings much smaller. Channels of whole numbers stay exact. Use it
  only when asked to: the original values cannot be recovered. `info` shows it (`tolerance_percent`; null means exact),
  `cut`, `merge` and `notes` keep it, and a rounded file cannot be rounded again.
- `import` takes units from column headers such as `speed [km/h]` or `speed (km/h)`, or from a fourth `unit` column
  in the `channel,time,value` layout; descriptions are not carried. The catalog of a file made by `cut` or `merge`
  keeps everything; `meta` stays on the first entry, and `merge` keeps the first file's value when two differ.

## Changing this repository

- Everything is in English. Commits need a DCO sign-off (`git commit -s`).
- FORMAT.md describes revision 3, which is frozen. Do not change the meaning of any byte; stop and ask instead.
- Readers must never panic or return wrong data on damaged input: return an error. `tests/read.rs` flips random bits
  and truncates files to check this; keep those tests passing.
- The crate's default features hold the reader and the writer. Network, Parquet and the command sit behind the `cli`
  feature.
- Network access exists only in `src/remote.rs`. Never print a URL's query string, a key or a signature.
- Test data is synthetic, made by `tests/common/mod.rs`, the writer tests and the C tests. Never commit a real
  recording.
- Files written by the Rust writer must stay readable by every reader that follows FORMAT.md: single-segment
  Zstandard frames with declared sizes, page blocks no larger than 5 + count × width bytes.
- Run the checks listed in CONTRIBUTING.md before proposing a change.
