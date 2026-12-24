# PLTX binary contract

The on-disk revision is 3. Keep the extension `.pltx`. A new required codec or an incompatible change to offsets or field meanings requires a new revision. Unknown revisions must fail closed. Revision 2 files, written by Plotune Desk 1.x, share the extension and the PLTX magic bytes but use a different layout; byte 4 of such a file is 2. A reader should say so in its error. All numbers are little-endian. Offsets are absolute byte positions. Block lengths include the four-byte IEEE CRC32 stored before the block content. The checksum covers only the content. Offsets below are relative to the content unless stated otherwise.

## Catalog and time

The first 12 bytes are ASCII PLTX, u32 revision and u32 catalog block length. The catalog is a Zstandard-compressed UTF-8 JSON array of up to 65,535 channels. The array position is the channel ID. Each object has a unique string `name`. Optional fields include `unit`, `description`, `source` and `kind`. A missing kind means `numeric`. The other supported kind is `can`. Ignore unfamiliar metadata. The recorder stores the optional file creation time in Unix seconds as `created` on the first entry.

There may be a gap between the catalog block and the first block after it. Readers must ignore the bytes in the gap; every block is found through offsets.

Numeric channels can include `enum`, an array of unique finite number and string pairs, such as `[[0,"Off"],[1,"On"]]`. Preserve the numeric sample and display unknown codes numerically.

The first entry may also carry `meta`, an object of string keys and string values with free-form information about the whole recording, such as the test setup, the software version or the result. Keys are not empty. Readers ignore values that are not strings. Tools that copy a recording keep `meta` on the first entry.

The first entry may also carry `tolerance_percent`, a positive number, when numeric values were rounded to make the file smaller; pages of whole numbers and channels with `enum` or `text` stay exact. No value then differs from the original by more than this percentage of the usual range of its channel, meaning the range of the page it was written in without the smallest and largest 2% of the samples (at least one each). Without this field the values are exact. Readers need not do anything with it: the samples are ordinary binary64 numbers. Tools that copy a recording keep it on the first entry, and do not round such a recording again.

A numeric channel with `"text": true` holds text, such as notes written during a recording. Only the boolean `true` marks it; readers go by the mark, never by the channel name. It has no `enum`. Each sample is one Unicode scalar value (a code point that is not a surrogate). All samples of one text share its time, and a sample with value 0 at that time ends the text. Several texts may share a time; the 0 separates them, so tools must keep the order of samples with equal times and never drop repeated times. A text without its closing 0, as in a file cut short, is ignored. A value that is not a Unicode scalar value reads as U+FFFD. A reader that does not know the mark shows an ordinary numeric channel.

Timestamps are finite binary64 seconds on one time axis. Preserve source order at equal times. Times within a channel are nondecreasing. The next segment must start at or after the preceding maximum. Time windows include both endpoints. Numeric samples retain their binary64 bit patterns.

## Finding a page

1. Read the final 40-byte block. For a finished file its content starts with END3, a u64 root offset and u32 root length. The remaining 20 bytes describe optional indexes or are zero.
2. The root block contains up to 2,796,202 ordered 24-byte entries, each with f64 minimum, f64 maximum and u64 directory offset. An empty root is valid. Binary search for the first segment whose maximum reaches the requested start.
3. Each segment directory contains a 12-byte pointer per group of 64 channels. Read the u64 offset and u32 length at directory plus 12 times floor(ID / 64). Both fields are zero for an empty group. Directory pointers have no individual checksum. Validate bounds before following them.
4. Decompress the group index. Each 44-byte entry contains u16 local ID (ID modulo 64), u16 sample count (1 to 2,048), f64 first and last times, then a pointer for timestamps and one for values. Both pointers use the same u64 and u32 layout. Only decode pages of the requested channel that overlap the window. Trim to the exact interval.
5. The timestamp block precedes its value block. Identical timestamp arrays may share a block within the segment. Value blocks are independent. Index blocks follow the pages and precede the directory.

Zstandard frames are dictionary-free, single-segment frames with declared sizes. Limit decoded catalogs and group indexes to 16 MiB each, individual reads to 64 MiB and web offsets to safe integers. A page block including CRC and tag is at most 5 + count × sample width bytes. CRC detects accidental corruption and provides no authentication.

## Page codecs

The first content byte is an ASCII tag. The sample width is 8 for timestamps and numbers, 72 for CAN. Each page decodes independently.

- **C** repeats one sample exactly count times.
- **R** stores all samples in row order.
- **Z** transposes the count-by-width byte matrix into byte planes, then compresses with Zstandard.
- **D** is for timestamps. Interpret each binary64 pattern as u64, subtract the previous pattern modulo 2⁶⁴ starting from zero, then apply the Z transform. Decode with a wrapping prefix sum.
- **I** is for numeric values that round-trip bit-for-bit through i32. Store the i32 minimum and a u8 width of 1 to 16 bits, then pack each unsigned difference least significant bit first without gaps. Unused high bits in the final byte must be zero. Reject overflow. Negative zero is ineligible.
- **F** stores CAN data frames using the layout below.

## CAN and CAN FD

A decoded record consists of u32 ID, u16 bus, u8 flags, u8 payload length and 64 payload bytes with zero padding. IDs use up to 29 bits. From low to high the flags encode transmit, FD, extended identifier for IDs up to 0x7ff, BRS and ESI. Higher IDs imply extended format. BRS and ESI apply only to FD. Write reserved bits as zero. Lengths 0 through 8 map directly to DLC. For FD, DLC 9 through 15 map to 12, 16, 20, 24, 32, 48 and 64 bytes. Noncanonical DLC, remote requests and error frames are outside this data-frame profile.

After F store minimum ID (u32), minimum bus (u16), minimum flags (u8) and common length (u8). Follow with one u8 ID difference per frame and two bit arrays for bus and flags differences. Each array takes ceil(count / 8) bytes, low bit first. A common length of 255 means an additional length byte per frame follows the bit arrays. Concatenate payloads in frame order without padding. Restore zero padding when decoding. Use C, R or Z when differences do not fit or padding must be preserved.

## Commits and optional indexes

Each directory is followed by a 40-byte commit block. Its content is CMT3, the 24-byte root entry and the previous commit offset as u64 (zero for the first). A fixed snapshot may end here. Walk strictly decreasing offsets, then reverse the entries. A recent-window reader may stop at a maximum strictly below the lower bound. A commit marks a logical boundary. It does not guarantee physical durability. A file that is still being written, or was cut short, may end with an incomplete block after its last commit; a reader may use the newest commit whose block and chain are valid and ignore the bytes after it.

END3 bytes 16 through 19 may carry DIR3. Bytes 20 through 23 give the u32 block length of a compressed directory copy immediately before the root. It contains at most 65,536 decoded bytes in segment order. Original directories remain authoritative and accessible.

END3 bytes 24 through 35 optionally contain a pointer to an overview index. The block begins with OVR3 and has 20-byte entries of u32 channel, u32 bin count and a pointer to the level block. Each level holds u32 point count, u32 encoded time length, then encoded timestamps and numeric values using the page tags without nested checksums. The outer block has its own CRC. There are at most four points per bin.

Divide the full time span into 1,024, 4,096 or 16,384 equal bins. Each includes its left edge and excludes its right edge except at the file end. Omit empty bins. Keep the first, earliest minimum, earliest maximum and last source samples in source order, deduplicating by index. Only finite numeric channels qualify. A postprocessor may append levels, the index and a new footer after the original footer. Analysis always uses the original pages.

## Conformance

The `conformance` folder holds small synthetic files and, for each valid one, the channels and every sample a reader must return. Its README lists what each file covers.
