# D2F2 filename format

D2F2 stores all recovery information in the names of ordinary zero-byte files. Each file is a single data or metadata block. The format is ASCII, case-sensitive, independent of directory order, and designed to stay within a 200-byte filename component on Windows, macOS, and Linux.

## Filename

    D2F2-<dataset-id>-<kind>-<sequence>-<total>-<payload>

| Field | Encoding | Meaning |
| --- | --- | --- |
| D2F2 | ASCII | Format version 2. Other versions are rejected. |
| dataset-id | 26 characters, RFC 4648 Base32 without padding | First 16 bytes of BLAKE3 over the complete metadata payload. |
| kind | M or D | Metadata block or original-data block. |
| sequence | 8 decimal digits, zero-based | Block position within this kind. |
| total | 8 decimal digits | Total block count for this kind. It is repeated in every filename so missing blocks remain countable even when metadata is incomplete. |
| payload | RFC 4648 Base32 without padding | Encoded block bytes. Only canonical uppercase spellings are accepted. |

The fixed prefix through the last hyphen is 52 ASCII bytes. The remainder of a filename is at most 148 characters, which carries at most 92 bytes of block data. Full data blocks therefore produce exactly 200-character names. A data set has at most 99,999,999 blocks of each kind because sequence and total use eight decimal digits.

For a file of N bytes, the number of data blocks is ceil(N / 92). An empty file has no D blocks. Each block except the last is exactly 92 bytes; the last contains the remaining 1–92 bytes. Metadata is split the same way and always has at least one M block.

## Metadata payload

Metadata is a little-endian byte sequence with this exact layout:

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 4 | ASCII magic D2FM |
| 4 | 1 | Metadata version, 2 |
| 5 | 1 | Data codec, 0 for uncompressed original bytes |
| 6 | 2 | Reserved flags, little-endian; must be zero in D2F2 core |
| 8 | 8 | Original byte length, unsigned little-endian |
| 16 | 8 | Data block count, unsigned little-endian |
| 24 | 4 | Original basename UTF-8 byte length, unsigned little-endian |
| 28 | 32 | BLAKE3 digest of the original bytes |
| 60 | variable | Original basename as UTF-8 bytes, for display only |

The metadata payload may be at most 1 MiB. Its BLAKE3 digest, truncated to 16 bytes and encoded as unpadded Base32, is the dataset-id. The basename is never used as an output path; decode always writes to the explicit destination argument.

## Validation

Every recognized encoded file must be a regular file of exactly 0 bytes. The implementation does not recurse into directories. It rejects unknown versions, invalid or non-canonical Base32, inconsistent totals, duplicate sequence numbers, missing blocks, mixed dataset IDs, unsupported metadata codecs or flags, and output that does not match the original length and BLAKE3 digest. Decode writes to a temporary file beside the requested destination, verifies the full result, then installs it without replacing an existing path.

The format detects accidental corruption and filename changes through canonical encoding, the dataset ID, and the original-content digest. The digest is not a keyed signature and does not authenticate a maliciously rewritten data set.

## Fixed vector

For the basename `cat.png` and four input bytes `00 01 02 03`, the original BLAKE3 digest in hex is `f30f5ab28fe047904037f77b6da4fea1e27241c5d132638d8bedce9d40494f32`. The 67-byte metadata payload in hex is

    4432464d020000000400000000000000010000000000000007000000f30f5ab28fe047904037f77b6da4fea1e27241c5d132638d8bedce9d40494f326361742e706e67

The dataset ID is `HTUXBSNOSWZSWF44NW2QKXO6T4`. The two zero-byte filenames are

    D2F2-HTUXBSNOSWZSWF44NW2QKXO6T4-M-00000000-00000001-IQZEMTICAAAAABAAAAAAAAAAAAAQAAAAAAAAAAAHAAAAB4YPLKZI7YCHSBADP533NWSP5IPCOJA4LUJSMOGYX3OOTVAESTZSMNQXILTQNZTQ
    D2F2-HTUXBSNOSWZSWF44NW2QKXO6T4-D-00000000-00000001-AAAQEAY
