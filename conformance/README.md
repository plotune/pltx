# Conformance files

Small synthetic PLTX files for testing readers. They are made by the test writer in `tests/common/mod.rs` and checked by
`tests/conformance.rs`; regenerate them with `PLTX_WRITE_CONFORMANCE=1 cargo test --test conformance`. No real recording
is used.

For each valid file, `<name>.json` holds what a reader must return: `finalized`, `ignored_tail_bytes`, the catalog
entries, and every sample of every channel. Numeric samples are `[time, value]`; JSON has no infinities or NaN, so those
values are the strings `"Infinity"`, `"-Infinity"` and `"NaN"`. CAN samples are `[time, id, bus, flags, payload hex]`.

| File | Covers |
|---|---|
| `numeric.pltx` | Four numeric channels in two segments; page codecs C, R, Z, D and I; an enum; values `-0.0` and `Infinity`; a 100-byte gap between the catalog and the first block that readers must ignore; a directory copy (DIR3). |
| `can.pltx` | CAN and CAN FD frames: the F codec (first segment) and Z (second); 11-bit and 29-bit identifiers, two buses, payloads from 0 to 64 bytes. |
| `unfinished.pltx` | No root index: three commits, then 5 bytes of an incomplete page that readers must ignore. |
| `overview.pltx` | An overview index (OVR3) with one 1,024-bin level. |
| `catalog-only.pltx` | Header and catalog only, as a recorder leaves it before the first commit. Valid, with no samples. |
| `invalid-checksum.pltx` | `numeric.pltx` with one flipped bit inside a block. Reading must fail with a checksum error. |
| `invalid-revision-2.pltx` | A revision 2 header (Plotune Desk 1.x). Opening must fail and should name revision 2. |
| `invalid-revision-4.pltx` | An unknown revision. Opening must fail. |
