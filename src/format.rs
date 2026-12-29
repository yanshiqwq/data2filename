use crate::{D2fError, Result};
use data_encoding::BASE32_NOPAD;

pub const MAX_FILENAME_BYTES: usize = 200;
pub const FIXED_NAME_PREFIX_BYTES: usize = 52;
pub const BLOCK_BYTES: usize = 92;
pub const MAX_BLOCKS: u64 = 99_999_999;
pub const METADATA_FIXED_BYTES: usize = 60;
pub const MAX_METADATA_BYTES: usize = 1024 * 1024;
pub const MAX_METADATA_BLOCKS: u64 = ((MAX_METADATA_BYTES + BLOCK_BYTES - 1) / BLOCK_BYTES) as u64;
const MAX_PAYLOAD_CHARS: usize = MAX_FILENAME_BYTES - FIXED_NAME_PREFIX_BYTES;
const ID_BYTES: usize = 16;
const ID_CHARS: usize = 26;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BlockKind {
    Metadata,
    Data,
    Parity,
}

impl BlockKind {
    pub(crate) fn letter(self) -> char {
        match self {
            Self::Metadata => 'M',
            Self::Data => 'D',
            Self::Parity => 'P',
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReedSolomonConfig {
    pub data_shards: u16,
    pub parity_shards: u16,
}

#[derive(Clone, Debug)]
pub(crate) struct ParsedBlock {
    pub id: String,
    pub kind: BlockKind,
    pub sequence: u64,
    pub total: u64,
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug)]
pub(crate) struct Metadata {
    pub filename: String,
    pub original_size: u64,
    pub stored_size: u64,
    pub data_blocks: u64,
    pub content_hash: [u8; 32],
    pub stored_hash: Option<[u8; 32]>,
    pub codec: u8,
    pub reed_solomon: Option<ReedSolomonConfig>,
}

pub(crate) fn dataset_id(metadata: &[u8]) -> String {
    let digest = blake3::hash(metadata);
    BASE32_NOPAD.encode(&digest.as_bytes()[..ID_BYTES])
}

pub(crate) fn encode_block_name(
    id: &str,
    kind: BlockKind,
    sequence: u64,
    total: u64,
    payload: &[u8],
) -> Result<String> {
    if !is_canonical_id(id) {
        return Err(D2fError::InvalidDataset(
            "internal dataset ID is not canonical Base32".to_owned(),
        ));
    }
    if total == 0 || total > MAX_BLOCKS || sequence >= total {
        return Err(D2fError::InvalidDataset(format!(
            "block sequence {sequence} is outside total {total}"
        )));
    }
    if payload.is_empty() || payload.len() > BLOCK_BYTES {
        return Err(D2fError::InvalidDataset(format!(
            "block payload length {} is outside 1..={BLOCK_BYTES}",
            payload.len()
        )));
    }
    let encoded = BASE32_NOPAD.encode(payload);
    if encoded.len() > MAX_PAYLOAD_CHARS {
        return Err(D2fError::InvalidDataset(
            "block payload exceeds the filename component budget".to_owned(),
        ));
    }
    let name = format!(
        "D2F2-{id}-{}-{sequence:08}-{total:08}-{encoded}",
        kind.letter()
    );
    if name.len() > MAX_FILENAME_BYTES {
        return Err(D2fError::InvalidDataset(
            "encoded filename exceeds the 200-byte component budget".to_owned(),
        ));
    }
    Ok(name)
}

pub(crate) fn parse_block_name(name: &str) -> Result<Option<ParsedBlock>> {
    if !name.starts_with("D2F") {
        return Ok(None);
    }
    match name.as_bytes().get(3).copied() {
        Some(b'2') => {}
        Some(byte) if byte.is_ascii_digit() => {
            return Err(D2fError::Unsupported(format!(
                "unknown filename format version in {name:?}"
            )));
        }
        _ => return Ok(None),
    }
    if !name.starts_with("D2F2-") {
        return Err(D2fError::InvalidDataset(format!(
            "malformed D2F2 filename {name:?}"
        )));
    }
    if name.len() > MAX_FILENAME_BYTES || !name.is_ascii() {
        return Err(D2fError::InvalidDataset(format!(
            "D2F2 filename exceeds the ASCII component budget: {name:?}"
        )));
    }
    let mut fields = name.splitn(6, '-');
    let magic = fields.next();
    let id = fields.next();
    let kind = fields.next();
    let sequence = fields.next();
    let total = fields.next();
    let payload = fields.next();
    if magic != Some("D2F2")
        || fields.next().is_some()
        || id.is_none()
        || kind.is_none()
        || sequence.is_none()
        || total.is_none()
        || payload.is_none()
    {
        return Err(D2fError::InvalidDataset(format!(
            "malformed D2F2 filename {name:?}"
        )));
    }
    let id = id.expect("checked above");
    if !is_canonical_id(id) {
        return Err(D2fError::InvalidDataset(format!(
            "dataset ID is not canonical Base32 in {name:?}"
        )));
    }
    let kind = match kind.expect("checked above") {
        "M" => BlockKind::Metadata,
        "D" => BlockKind::Data,
        "P" => BlockKind::Parity,
        _ => {
            return Err(D2fError::InvalidDataset(format!(
                "unknown block kind in {name:?}"
            )));
        }
    };
    let sequence = parse_fixed_decimal(sequence.expect("checked above"), "sequence", name)?;
    let total = parse_fixed_decimal(total.expect("checked above"), "total", name)?;
    let max_total = if kind == BlockKind::Metadata {
        MAX_METADATA_BLOCKS
    } else {
        MAX_BLOCKS
    };
    if total == 0 || total > max_total || sequence >= total {
        return Err(D2fError::InvalidDataset(format!(
            "invalid {kind:?} sequence {sequence} of {total} in {name:?}"
        )));
    }
    let payload_text = payload.expect("checked above");
    if payload_text.is_empty() || payload_text.len() > MAX_PAYLOAD_CHARS {
        return Err(D2fError::InvalidDataset(format!(
            "invalid payload length in {name:?}"
        )));
    }
    let payload = BASE32_NOPAD
        .decode(payload_text.as_bytes())
        .map_err(|_| D2fError::InvalidDataset(format!("invalid Base32 payload in {name:?}")))?;
    if payload.is_empty()
        || payload.len() > BLOCK_BYTES
        || BASE32_NOPAD.encode(&payload) != payload_text
    {
        return Err(D2fError::InvalidDataset(format!(
            "non-canonical or oversized Base32 payload in {name:?}"
        )));
    }
    Ok(Some(ParsedBlock {
        id: id.to_owned(),
        kind,
        sequence,
        total,
        payload,
    }))
}

pub(crate) fn make_metadata(
    filename: &str,
    original_size: u64,
    stored_size: u64,
    data_blocks: u64,
    content_hash: [u8; 32],
    stored_hash: Option<[u8; 32]>,
    codec: u8,
    reed_solomon: Option<ReedSolomonConfig>,
) -> Result<Vec<u8>> {
    let filename_bytes = filename.as_bytes();
    if filename_bytes.is_empty()
        || filename_bytes.len() > MAX_METADATA_BYTES - METADATA_FIXED_BYTES
        || filename_bytes.contains(&0)
        || filename_bytes.contains(&b'/')
    {
        return Err(D2fError::InvalidInput(
            "the UTF-8 basename is empty, too long, or contains a forbidden path byte".to_owned(),
        ));
    }
    if codec > 1 {
        return Err(D2fError::Unsupported(format!(
            "unsupported data codec {codec}"
        )));
    }
    if (codec == 0 && (stored_size != original_size || stored_hash.is_some()))
        || (codec == 1 && stored_hash.is_none())
    {
        return Err(D2fError::InvalidDataset(
            "stored size or digest does not match the selected codec".to_owned(),
        ));
    }
    let expected_blocks = blocks_for_size(stored_size)?;
    if data_blocks != expected_blocks {
        return Err(D2fError::InvalidDataset(
            "data block count does not match original size".to_owned(),
        ));
    }
    if let Some(config) = reed_solomon {
        parity_blocks(data_blocks, config)?;
    }
    let name_len = u32::try_from(filename_bytes.len())
        .map_err(|_| D2fError::InvalidInput("the UTF-8 basename is too long".to_owned()))?;
    let extension_bytes = usize::from(codec == 1) * 40 + if reed_solomon.is_some() { 4 } else { 0 };
    let mut bytes =
        Vec::with_capacity(METADATA_FIXED_BYTES + filename_bytes.len() + extension_bytes);
    bytes.extend_from_slice(b"D2FM");
    bytes.push(2);
    bytes.push(codec);
    let flags = u16::from(reed_solomon.is_some());
    bytes.extend_from_slice(&flags.to_le_bytes());
    bytes.extend_from_slice(&original_size.to_le_bytes());
    bytes.extend_from_slice(&data_blocks.to_le_bytes());
    bytes.extend_from_slice(&name_len.to_le_bytes());
    bytes.extend_from_slice(&content_hash);
    bytes.extend_from_slice(filename_bytes);
    if codec == 1 {
        bytes.extend_from_slice(&stored_size.to_le_bytes());
        bytes.extend_from_slice(&stored_hash.expect("validated above"));
    }
    if let Some(config) = reed_solomon {
        bytes.extend_from_slice(&config.data_shards.to_le_bytes());
        bytes.extend_from_slice(&config.parity_shards.to_le_bytes());
    }
    Ok(bytes)
}

pub(crate) fn parse_metadata(bytes: &[u8]) -> Result<Metadata> {
    if bytes.len() < METADATA_FIXED_BYTES || bytes.len() > MAX_METADATA_BYTES {
        return Err(D2fError::InvalidDataset(format!(
            "metadata length {} is outside {METADATA_FIXED_BYTES}..={MAX_METADATA_BYTES}",
            bytes.len()
        )));
    }
    if &bytes[..4] != b"D2FM" {
        return Err(D2fError::InvalidDataset(
            "metadata magic is not D2FM".to_owned(),
        ));
    }
    if bytes[4] != 2 {
        return Err(D2fError::Unsupported(format!(
            "unsupported metadata version {}",
            bytes[4]
        )));
    }
    let codec = bytes[5];
    if codec > 1 {
        return Err(D2fError::Unsupported(format!(
            "unsupported data codec {codec}"
        )));
    }
    let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
    if flags & !1 != 0 {
        return Err(D2fError::Unsupported(
            "unsupported metadata flags".to_owned(),
        ));
    }
    let original_size = u64::from_le_bytes(
        bytes[8..16]
            .try_into()
            .expect("fixed metadata field has eight bytes"),
    );
    let data_blocks = u64::from_le_bytes(
        bytes[16..24]
            .try_into()
            .expect("fixed metadata field has eight bytes"),
    );
    let name_len = u32::from_le_bytes(
        bytes[24..28]
            .try_into()
            .expect("fixed metadata field has four bytes"),
    ) as usize;
    let name_end = METADATA_FIXED_BYTES
        .checked_add(name_len)
        .ok_or_else(|| D2fError::InvalidDataset("metadata length overflow".to_owned()))?;
    if name_end > bytes.len() {
        return Err(D2fError::InvalidDataset(format!(
            "metadata name length needs {name_end} bytes, found {}",
            bytes.len()
        )));
    }
    blocks_for_size(original_size)?;
    let name_bytes = &bytes[METADATA_FIXED_BYTES..name_end];
    if name_bytes.is_empty() || name_bytes.contains(&0) || name_bytes.contains(&b'/') {
        return Err(D2fError::InvalidDataset(
            "metadata basename is empty or contains a forbidden path byte".to_owned(),
        ));
    }
    let filename = std::str::from_utf8(name_bytes)
        .map_err(|_| D2fError::InvalidDataset("metadata basename is not UTF-8".to_owned()))?
        .to_owned();
    let mut content_hash = [0_u8; 32];
    content_hash.copy_from_slice(&bytes[28..60]);
    let mut cursor = name_end;
    let (stored_size, stored_hash) = if codec == 1 {
        let end = cursor
            .checked_add(40)
            .ok_or_else(|| D2fError::InvalidDataset("metadata length overflow".to_owned()))?;
        if end > bytes.len() {
            return Err(D2fError::InvalidDataset(
                "compressed metadata trailer is truncated".to_owned(),
            ));
        }
        let size = u64::from_le_bytes(
            bytes[cursor..cursor + 8]
                .try_into()
                .expect("fixed stored-size field has eight bytes"),
        );
        let mut hash = [0_u8; 32];
        hash.copy_from_slice(&bytes[cursor + 8..end]);
        cursor = end;
        (size, Some(hash))
    } else {
        (original_size, None)
    };
    let reed_solomon = if flags & 1 != 0 {
        let end = cursor
            .checked_add(4)
            .ok_or_else(|| D2fError::InvalidDataset("metadata length overflow".to_owned()))?;
        if end > bytes.len() {
            return Err(D2fError::InvalidDataset(
                "Reed-Solomon metadata trailer is truncated".to_owned(),
            ));
        }
        let config = ReedSolomonConfig {
            data_shards: u16::from_le_bytes([bytes[cursor], bytes[cursor + 1]]),
            parity_shards: u16::from_le_bytes([bytes[cursor + 2], bytes[cursor + 3]]),
        };
        cursor = end;
        Some(config)
    } else {
        None
    };
    if cursor != bytes.len() {
        return Err(D2fError::InvalidDataset(format!(
            "metadata has {} unexpected trailing bytes",
            bytes.len() - cursor
        )));
    }
    let expected_blocks = blocks_for_size(stored_size)?;
    if data_blocks != expected_blocks {
        return Err(D2fError::InvalidDataset(format!(
            "metadata declares {data_blocks} data blocks for {stored_size} stored bytes; expected {expected_blocks}"
        )));
    }
    if let Some(config) = reed_solomon {
        parity_blocks(data_blocks, config)?;
    }
    Ok(Metadata {
        filename,
        original_size,
        stored_size,
        data_blocks,
        content_hash,
        stored_hash,
        codec,
        reed_solomon,
    })
}

pub(crate) fn parity_blocks(data_blocks: u64, config: ReedSolomonConfig) -> Result<u64> {
    if config.data_shards == 0
        || config.parity_shards == 0
        || u32::from(config.data_shards) + u32::from(config.parity_shards) > 255
    {
        return Err(D2fError::InvalidDataset(
            "Reed-Solomon requires positive shard counts with k + m <= 255".to_owned(),
        ));
    }
    let k = u64::from(config.data_shards);
    let m = u64::from(config.parity_shards);
    let stripes = data_blocks / k + u64::from(data_blocks % k != 0);
    let parity = stripes
        .checked_mul(m)
        .ok_or_else(|| D2fError::Unsupported("parity block count overflow".to_owned()))?;
    if parity > MAX_BLOCKS {
        return Err(D2fError::Unsupported(format!(
            "parity needs {parity} blocks; D2F2 supports at most {MAX_BLOCKS}"
        )));
    }
    Ok(parity)
}

pub(crate) fn blocks_for_size(size: u64) -> Result<u64> {
    let block_bytes = BLOCK_BYTES as u64;
    let blocks = size / block_bytes + u64::from(size % block_bytes != 0);
    if blocks > MAX_BLOCKS {
        return Err(D2fError::Unsupported(format!(
            "input needs {blocks} data blocks; D2F2 supports at most {MAX_BLOCKS}"
        )));
    }
    Ok(blocks)
}

fn parse_fixed_decimal(text: &str, field: &str, full_name: &str) -> Result<u64> {
    if text.len() != 8 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(D2fError::InvalidDataset(format!(
            "{field} is not eight decimal digits in {full_name:?}"
        )));
    }
    text.parse::<u64>()
        .map_err(|_| D2fError::InvalidDataset(format!("{field} is outside the supported range")))
}

fn is_canonical_id(id: &str) -> bool {
    if id.len() != ID_CHARS || !id.bytes().all(is_base32_byte) {
        return false;
    }
    match BASE32_NOPAD.decode(id.as_bytes()) {
        Ok(bytes) => bytes.len() == ID_BYTES && BASE32_NOPAD.encode(&bytes) == id,
        Err(_) => false,
    }
}

fn is_base32_byte(byte: u8) -> bool {
    byte.is_ascii_uppercase() || (b'2'..=b'7').contains(&byte)
}
