mod format;

use format::{
    BLOCK_BYTES, BlockKind, MAX_BLOCKS, MAX_METADATA_BLOCKS, Metadata, blocks_for_size, dataset_id,
    encode_block_name, make_metadata, parity_blocks, parse_block_name, parse_metadata,
};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
#[cfg(feature = "compression")]
use std::io::BufRead;
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tempfile::{NamedTempFile, tempfile};
use thiserror::Error;

pub type Result<T> = std::result::Result<T, D2fError>;
pub use format::ReedSolomonConfig;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CompressionMode {
    #[default]
    Off,
    Adaptive,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct EncodeOptions {
    pub dry_run: bool,
    pub compression: CompressionMode,
    pub reed_solomon: Option<ReedSolomonConfig>,
}

#[derive(Debug, Error)]
pub enum D2fError {
    #[error("{action}: {source}")]
    Io {
        action: String,
        #[source]
        source: io::Error,
    },
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("invalid dataset: {0}")]
    InvalidDataset(String),
    #[error("integrity check failed: {0}")]
    Integrity(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("encoding failed; an incomplete directory may remain at {output_dir}: {source}")]
    EncodeFailed {
        output_dir: String,
        #[source]
        source: Box<D2fError>,
    },
}

#[derive(Clone, Debug)]
pub struct EncodeSummary {
    pub original_bytes: u64,
    pub stored_bytes: u64,
    pub file_count: u64,
    pub parity_blocks: u64,
    pub codec: u8,
    pub elapsed: Duration,
    pub dry_run: bool,
    pub dataset_id: String,
}

#[derive(Clone, Debug)]
pub struct DecodeSummary {
    pub original_bytes: u64,
    pub output_path: PathBuf,
    pub elapsed: Duration,
}

#[derive(Clone, Debug)]
pub struct BlockStats {
    pub total: Option<u64>,
    pub present: u64,
    pub duplicates: u64,
    pub missing: Option<u64>,
    pub missing_ranges: Vec<(u64, u64)>,
    pub more_missing_ranges: bool,
}

#[derive(Clone, Debug)]
pub struct Inspection {
    pub dataset_id: String,
    pub metadata_blocks: BlockStats,
    pub data_blocks: BlockStats,
    pub parity_blocks: BlockStats,
    pub original_name: Option<String>,
    pub original_size: Option<u64>,
    pub stored_size: Option<u64>,
    pub codec: Option<u8>,
    pub unrelated_entries: u64,
    pub issues: Vec<String>,
}

impl Inspection {
    pub fn is_complete(&self) -> bool {
        self.issues.is_empty()
            && self.metadata_blocks.missing == Some(0)
            && self.data_blocks.missing == Some(0)
            && self.metadata_blocks.duplicates == 0
            && self.data_blocks.duplicates == 0
            && self.parity_blocks.missing == Some(0)
            && self.parity_blocks.duplicates == 0
    }
}

#[derive(Debug)]
struct KindScan {
    total: u64,
    seen: Bitmap,
    duplicates: u64,
}

const SMALL_DECODE_BUFFER_LIMIT: u64 = 2 * 1024 * 1024;

#[derive(Debug)]
struct DirectoryScan {
    id: Option<String>,
    metadata: Option<KindScan>,
    metadata_payloads: Option<Vec<Option<Vec<u8>>>>,
    data: Option<KindScan>,
    data_last_payload_len: Option<usize>,
    cache_small_data: bool,
    data_buffer: Option<Vec<u8>>,
    parity: Option<KindScan>,
    issues: Vec<String>,
    omitted_issues: u64,
    unrelated_entries: u64,
}

#[derive(Debug)]
struct Bitmap {
    total: u64,
    bits: Vec<u8>,
    present: u64,
}

impl Bitmap {
    fn new(total: u64) -> Result<Self> {
        if total > MAX_BLOCKS {
            return Err(D2fError::InvalidDataset(format!(
                "block total {total} exceeds the D2F2 limit"
            )));
        }
        let byte_count = usize::try_from(total.div_ceil(8))
            .map_err(|_| D2fError::Unsupported("block bitmap is too large".to_owned()))?;
        Ok(Self {
            total,
            bits: vec![0; byte_count],
            present: 0,
        })
    }

    fn mark(&mut self, index: u64) -> Result<bool> {
        if index >= self.total {
            return Err(D2fError::InvalidDataset(format!(
                "block sequence {index} is outside total {}",
                self.total
            )));
        }
        let byte = usize::try_from(index / 8)
            .map_err(|_| D2fError::Unsupported("block index is too large".to_owned()))?;
        let mask = 1_u8 << (index % 8);
        if self.bits[byte] & mask != 0 {
            return Ok(false);
        }
        self.bits[byte] |= mask;
        self.present += 1;
        Ok(true)
    }

    fn contains(&self, index: u64) -> bool {
        if index >= self.total {
            return false;
        }
        let byte = (index / 8) as usize;
        self.bits[byte] & (1_u8 << (index % 8)) != 0
    }

    fn missing(&self) -> u64 {
        self.total - self.present
    }

    fn missing_ranges(&self) -> (Vec<(u64, u64)>, bool) {
        const SCAN_LIMIT: u64 = 1_000_000;
        const RANGE_LIMIT: usize = 16;
        let limit = self.total.min(SCAN_LIMIT);
        let mut ranges = Vec::new();
        let mut index = 0;
        let mut sampled_missing = 0;
        while index < limit {
            if self.contains(index) {
                index += 1;
                continue;
            }
            let start = index;
            while index < limit && !self.contains(index) {
                sampled_missing += 1;
                index += 1;
            }
            ranges.push((start, index - 1));
            if ranges.len() >= RANGE_LIMIT {
                break;
            }
        }
        let more = self.missing() > sampled_missing;
        (ranges, more)
    }
}

fn io_error(action: impl Into<String>, source: io::Error) -> D2fError {
    D2fError::Io {
        action: action.into(),
        source,
    }
}

fn normalized_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        normalized.push(component.as_os_str());
    }
    normalized
}

fn checked_directory(path: &Path) -> Result<PathBuf> {
    let normalized = normalized_path(path);
    let metadata = fs::symlink_metadata(&normalized)
        .map_err(|error| io_error(format!("cannot inspect {}", path.display()), error))?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
        return Err(D2fError::InvalidInput(format!(
            "{} is not a real directory",
            path.display()
        )));
    }
    Ok(normalized)
}

fn regular_zero_entry(entry: &fs::DirEntry, name: &str) -> Result<bool> {
    let metadata = entry
        .metadata()
        .map_err(|error| io_error(format!("cannot inspect encoded entry {name:?}"), error))?;
    Ok(metadata.file_type().is_file() && metadata.len() == 0)
}

fn push_scan_issue(scan: &mut DirectoryScan, issue: impl Into<String>) {
    const MAX_ISSUES: usize = 16;
    if scan.issues.len() < MAX_ISSUES {
        scan.issues.push(issue.into());
    } else {
        scan.omitted_issues += 1;
    }
}

pub fn encode_file(input: &Path, output_dir: &Path, dry_run: bool) -> Result<EncodeSummary> {
    encode_file_with_options(
        input,
        output_dir,
        EncodeOptions {
            dry_run,
            ..EncodeOptions::default()
        },
    )
}

pub fn encode_file_with_options(
    input: &Path,
    output_dir: &Path,
    options: EncodeOptions,
) -> Result<EncodeSummary> {
    let started = Instant::now();
    let source_metadata = fs::symlink_metadata(input)
        .map_err(|error| io_error(format!("cannot inspect {}", input.display()), error))?;
    if !source_metadata.file_type().is_file() {
        return Err(D2fError::InvalidInput(format!(
            "{} is not a regular file",
            input.display()
        )));
    }
    let filename = input.file_name().and_then(OsStr::to_str).ok_or_else(|| {
        D2fError::InvalidInput("source basename must be valid UTF-8 on this platform".to_owned())
    })?;
    let (original_bytes, content_hash) = hash_file(input)?;
    if options.reed_solomon.is_some() {
        #[cfg(not(feature = "parity"))]
        return Err(D2fError::Unsupported(
            "Reed-Solomon parity is unavailable; rebuild with --features parity".to_owned(),
        ));
    }
    let raw = encoding_plan(
        filename,
        original_bytes,
        original_bytes,
        content_hash,
        None,
        0,
        options.reed_solomon,
    )?;
    let (_selected_temp, codec, stored_size, stored_hash, plan) =
        if options.compression == CompressionMode::Adaptive {
            #[cfg(feature = "compression")]
            {
                let (candidate, compressed_size, compressed_hash) =
                    compress_source(input, original_bytes, content_hash, options.dry_run)?;
                let compressed = encoding_plan(
                    filename,
                    original_bytes,
                    compressed_size,
                    content_hash,
                    Some(compressed_hash),
                    1,
                    options.reed_solomon,
                )?;
                if compressed.file_count < raw.file_count {
                    (
                        candidate,
                        1,
                        compressed_size,
                        Some(compressed_hash),
                        compressed,
                    )
                } else {
                    (None, 0, original_bytes, None, raw)
                }
            }
            #[cfg(not(feature = "compression"))]
            {
                return Err(D2fError::Unsupported(
                    "adaptive compression is unavailable; rebuild with --features compression"
                        .to_owned(),
                ));
            }
        } else {
            (
                None::<NamedTempFile>,
                0_u8,
                original_bytes,
                None::<[u8; 32]>,
                raw,
            )
        };
    if options.dry_run {
        return Ok(EncodeSummary {
            original_bytes,
            stored_bytes: stored_size,
            file_count: plan.file_count,
            parity_blocks: plan.parity_count,
            codec,
            elapsed: started.elapsed(),
            dry_run: true,
            dataset_id: plan.id.clone(),
        });
    }

    fs::create_dir(output_dir)
        .map_err(|error| io_error(format!("cannot create {}", output_dir.display()), error))?;
    let stored_file = match _selected_temp.as_ref() {
        Some(file) => file
            .reopen()
            .map_err(|error| io_error("cannot reopen compressed candidate", error))?,
        None => File::open(input)
            .map_err(|error| io_error(format!("cannot reopen {}", input.display()), error))?,
    };
    let mut stored_source = BufReader::with_capacity(64 * 1024, stored_file);
    let result = write_encoded_files(
        &mut stored_source,
        output_dir,
        &plan.id,
        &plan.metadata,
        plan.metadata_blocks,
        plan.data_blocks,
        stored_size,
        stored_hash.unwrap_or(content_hash),
        options.reed_solomon,
    );
    if let Err(error) = result {
        return Err(D2fError::EncodeFailed {
            output_dir: output_dir.display().to_string(),
            source: Box::new(error),
        });
    }
    Ok(EncodeSummary {
        original_bytes,
        stored_bytes: stored_size,
        file_count: plan.file_count,
        parity_blocks: plan.parity_count,
        codec,
        elapsed: started.elapsed(),
        dry_run: false,
        dataset_id: plan.id,
    })
}

struct EncodingPlan {
    metadata: Vec<u8>,
    id: String,
    data_blocks: u64,
    parity_count: u64,
    file_count: u64,
    metadata_blocks: usize,
}

fn encoding_plan(
    filename: &str,
    original_size: u64,
    stored_size: u64,
    content_hash: [u8; 32],
    stored_hash: Option<[u8; 32]>,
    codec: u8,
    reed_solomon: Option<ReedSolomonConfig>,
) -> Result<EncodingPlan> {
    let data_blocks = blocks_for_size(stored_size)?;
    let parity_count = match reed_solomon {
        Some(config) => parity_blocks(data_blocks, config)?,
        None => 0,
    };
    let metadata = make_metadata(
        filename,
        original_size,
        stored_size,
        data_blocks,
        content_hash,
        stored_hash,
        codec,
        reed_solomon,
    )?;
    let id = dataset_id(&metadata);
    let metadata_blocks = metadata.len().div_ceil(BLOCK_BYTES);
    if metadata_blocks as u64 > MAX_METADATA_BLOCKS {
        return Err(D2fError::Unsupported(
            "metadata needs more blocks than D2F2 supports".to_owned(),
        ));
    }
    let file_count = data_blocks
        .checked_add(parity_count)
        .and_then(|count| count.checked_add(metadata_blocks as u64))
        .ok_or_else(|| D2fError::Unsupported("encoded file count overflow".to_owned()))?;
    Ok(EncodingPlan {
        metadata,
        id,
        data_blocks,
        parity_count,
        file_count,
        metadata_blocks,
    })
}

#[cfg(feature = "compression")]
fn compress_source(
    input: &Path,
    original_size: u64,
    expected_hash: [u8; 32],
    dry_run: bool,
) -> Result<(Option<NamedTempFile>, u64, [u8; 32])> {
    let mut source = File::open(input)
        .map_err(|error| io_error(format!("cannot open {}", input.display()), error))?;
    let mut candidate = if dry_run {
        None
    } else {
        Some(
            NamedTempFile::new()
                .map_err(|error| io_error("cannot create compressed candidate", error))?,
        )
    };
    let mut measured = CountingHashWriter::default();
    let writer: &mut dyn Write = match candidate.as_mut() {
        Some(file) => file.as_file_mut(),
        None => &mut measured,
    };
    let mut encoder = zstd::stream::write::Encoder::new(writer, 3)
        .map_err(|error| io_error("cannot start zstd compression", error))?;
    let mut hasher = blake3::Hasher::new();
    let mut size = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = source
            .read(&mut buffer)
            .map_err(|error| io_error("cannot read source during compression", error))?;
        if read == 0 {
            break;
        }
        size = size
            .checked_add(read as u64)
            .ok_or_else(|| D2fError::Unsupported("input size overflow".to_owned()))?;
        hasher.update(&buffer[..read]);
        encoder
            .write_all(&buffer[..read])
            .map_err(|error| io_error("cannot write compressed candidate", error))?;
    }
    encoder
        .finish()
        .map_err(|error| io_error("cannot finish zstd compression", error))?;
    if size != original_size || hasher.finalize().as_bytes() != &expected_hash {
        return Err(D2fError::Integrity(
            "source changed while it was being compressed".to_owned(),
        ));
    }
    if let Some(file) = candidate.as_mut() {
        file.as_file_mut()
            .flush()
            .map_err(|error| io_error("cannot flush compressed candidate", error))?;
        let (size, digest) = hash_file(file.path())?;
        Ok((candidate, size, digest))
    } else {
        Ok((None, measured.count, *measured.hasher.finalize().as_bytes()))
    }
}

#[cfg(feature = "compression")]
#[derive(Default)]
struct CountingHashWriter {
    count: u64,
    hasher: blake3::Hasher,
}

#[cfg(feature = "compression")]
impl Write for CountingHashWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.count = self
            .count
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| io::Error::other("compressed size overflow"))?;
        self.hasher.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn hash_file(path: &Path) -> Result<(u64, [u8; 32])> {
    let file = File::open(path)
        .map_err(|error| io_error(format!("cannot open {}", path.display()), error))?;
    let mut reader = BufReader::new(file);
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0_u8; 64 * 1024];
    let mut size = 0_u64;
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| io_error(format!("cannot read {}", path.display()), error))?;
        if read == 0 {
            break;
        }
        size = size
            .checked_add(read as u64)
            .ok_or_else(|| D2fError::Unsupported("input size overflow".to_owned()))?;
        hasher.update(&buffer[..read]);
    }
    blocks_for_size(size)?;
    Ok((size, *hasher.finalize().as_bytes()))
}

fn create_empty_file(output_dir: &Path, name: &str) -> Result<()> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output_dir.join(name))
        .map(|_| ())
        .map_err(|error| io_error(format!("cannot create encoded file {name:?}"), error))
}

fn write_encoded_files(
    source: &mut impl Read,
    output_dir: &Path,
    id: &str,
    metadata: &[u8],
    metadata_blocks: usize,
    data_blocks: u64,
    stored_size: u64,
    expected_hash: [u8; 32],
    reed_solomon: Option<ReedSolomonConfig>,
) -> Result<()> {
    for (index, chunk) in metadata.chunks(BLOCK_BYTES).enumerate() {
        let name = encode_block_name(
            id,
            BlockKind::Metadata,
            index as u64,
            metadata_blocks as u64,
            chunk,
        )?;
        create_empty_file(output_dir, &name)?;
    }

    let mut second_hash = blake3::Hasher::new();
    let mut second_size = 0_u64;
    let mut buffer = [0_u8; BLOCK_BYTES];
    if let Some(config) = reed_solomon {
        #[cfg(feature = "parity")]
        {
            let k = usize::from(config.data_shards);
            let m = usize::from(config.parity_shards);
            let codec =
                reed_solomon_erasure::galois_8::ReedSolomon::new(k, m).map_err(|error| {
                    D2fError::InvalidInput(format!("invalid Reed-Solomon parameters: {error}"))
                })?;
            let stripes = data_blocks.div_ceil(k as u64);
            for stripe in 0..stripes {
                let mut shards = vec![vec![0_u8; BLOCK_BYTES]; k + m];
                for (slot, shard) in shards.iter_mut().take(k).enumerate() {
                    let index = stripe * k as u64 + slot as u64;
                    if index >= data_blocks {
                        continue;
                    }
                    let offset = index * BLOCK_BYTES as u64;
                    let length = (stored_size - offset).min(BLOCK_BYTES as u64) as usize;
                    source.read_exact(&mut shard[..length]).map_err(|error| {
                        io_error(
                            "stored source changed or became unreadable during encode",
                            error,
                        )
                    })?;
                    second_hash.update(&shard[..length]);
                    second_size += length as u64;
                    let name = encode_block_name(
                        id,
                        BlockKind::Data,
                        index,
                        data_blocks,
                        &shard[..length],
                    )?;
                    create_empty_file(output_dir, &name)?;
                }
                codec.encode(&mut shards).map_err(|error| {
                    D2fError::Integrity(format!("cannot generate parity: {error}"))
                })?;
                for shard in 0..m {
                    let sequence = stripe * m as u64 + shard as u64;
                    let total = stripes * m as u64;
                    let name = encode_block_name(
                        id,
                        BlockKind::Parity,
                        sequence,
                        total,
                        &shards[k + shard],
                    )?;
                    create_empty_file(output_dir, &name)?;
                }
            }
        }
        #[cfg(not(feature = "parity"))]
        {
            let _ = config;
            return Err(D2fError::Unsupported(
                "Reed-Solomon parity is unavailable; rebuild with --features parity".to_owned(),
            ));
        }
    } else {
        for index in 0..data_blocks {
            let offset = index
                .checked_mul(BLOCK_BYTES as u64)
                .ok_or_else(|| D2fError::Unsupported("input offset overflow".to_owned()))?;
            let length = (stored_size - offset).min(BLOCK_BYTES as u64) as usize;
            source.read_exact(&mut buffer[..length]).map_err(|error| {
                io_error(
                    "stored source changed or became unreadable during encode",
                    error,
                )
            })?;
            second_hash.update(&buffer[..length]);
            second_size += length as u64;
            let name =
                encode_block_name(id, BlockKind::Data, index, data_blocks, &buffer[..length])?;
            create_empty_file(output_dir, &name)?;
        }
    }
    let mut extra = [0_u8; 1];
    if source
        .read(&mut extra)
        .map_err(|error| io_error("cannot check stored source length after encode", error))?
        != 0
    {
        return Err(D2fError::Integrity(
            "stored source grew while it was being encoded".to_owned(),
        ));
    }
    if second_size != stored_size || second_hash.finalize().as_bytes() != &expected_hash {
        return Err(D2fError::Integrity(
            "stored source changed while it was being encoded".to_owned(),
        ));
    }
    Ok(())
}

fn scan_directory(path: &Path, cache_small_data: bool) -> Result<DirectoryScan> {
    let path = checked_directory(path)?;
    let mut scan = DirectoryScan {
        id: None,
        metadata: None,
        metadata_payloads: None,
        data: None,
        data_last_payload_len: None,
        cache_small_data,
        data_buffer: None,
        parity: None,
        issues: Vec::new(),
        omitted_issues: 0,
        unrelated_entries: 0,
    };
    let entries = fs::read_dir(&path)
        .map_err(|error| io_error(format!("cannot read {}", path.display()), error))?;
    for entry in entries {
        let entry = entry
            .map_err(|error| io_error(format!("cannot enumerate {}", path.display()), error))?;
        let raw_name = entry.file_name();
        let name = match raw_name.to_str() {
            Some(name) => name,
            None => {
                if raw_name.to_string_lossy().starts_with("D2F2-") {
                    push_scan_issue(&mut scan, "an encoded-looking filename is not UTF-8");
                } else {
                    scan.unrelated_entries += 1;
                }
                continue;
            }
        };
        let block = match parse_block_name(name) {
            Ok(Some(block)) => block,
            Ok(None) => {
                scan.unrelated_entries += 1;
                continue;
            }
            Err(error) => {
                push_scan_issue(&mut scan, error.to_string());
                continue;
            }
        };
        match &scan.id {
            Some(id) if id != &block.id => {
                return Err(D2fError::Conflict(format!(
                    "directory mixes data sets {id} and {}",
                    block.id
                )));
            }
            None => scan.id = Some(block.id.clone()),
            _ => {}
        }
        if !regular_zero_entry(&entry, name)? {
            push_scan_issue(
                &mut scan,
                format!("encoded entry {:?} is not a regular 0 B file", name),
            );
            continue;
        }
        let existing_total = match block.kind {
            BlockKind::Metadata => scan.metadata.as_ref().map(|kind| kind.total),
            BlockKind::Data => scan.data.as_ref().map(|kind| kind.total),
            BlockKind::Parity => scan.parity.as_ref().map(|kind| kind.total),
        };
        if existing_total.is_some_and(|existing_total| existing_total != block.total) {
            let existing_total = existing_total.expect("checked above");
            push_scan_issue(
                &mut scan,
                format!(
                    "{:?} blocks declare inconsistent totals {} and {}",
                    block.kind, existing_total, block.total
                ),
            );
            continue;
        }
        let target = match block.kind {
            BlockKind::Metadata => &mut scan.metadata,
            BlockKind::Data => &mut scan.data,
            BlockKind::Parity => &mut scan.parity,
        };
        if target.is_none() {
            *target = Some(KindScan {
                total: block.total,
                seen: Bitmap::new(block.total)?,
                duplicates: 0,
            });
            if block.kind == BlockKind::Metadata {
                let count = usize::try_from(block.total).map_err(|_| {
                    D2fError::Unsupported("metadata block count is too large".to_owned())
                })?;
                scan.metadata_payloads = Some(vec![None; count]);
            }
        }
        let fresh = {
            let kind_scan = target.as_mut().expect("kind scan was initialized");
            let fresh = kind_scan.seen.mark(block.sequence)?;
            if !fresh {
                kind_scan.duplicates += 1;
            }
            fresh
        };
        let payload_len = block.payload.len();
        match block.kind {
            BlockKind::Metadata => {
                if block.sequence + 1 < block.total && payload_len != BLOCK_BYTES {
                    push_scan_issue(
                        &mut scan,
                        format!(
                            "metadata block {} has {payload_len} bytes; expected {BLOCK_BYTES}",
                            block.sequence
                        ),
                    );
                }
                if fresh {
                    let chunks = scan
                        .metadata_payloads
                        .as_mut()
                        .expect("metadata slots initialized");
                    chunks[block.sequence as usize] = Some(block.payload);
                }
            }
            BlockKind::Data => {
                if block.sequence + 1 < block.total && payload_len != BLOCK_BYTES {
                    push_scan_issue(
                        &mut scan,
                        format!(
                            "data block {} has {payload_len} bytes; expected {BLOCK_BYTES}",
                            block.sequence
                        ),
                    );
                }
                if fresh && block.sequence + 1 == block.total {
                    scan.data_last_payload_len = Some(payload_len);
                }
                if fresh && scan.cache_small_data {
                    let mut should_copy = true;
                    if scan.data_buffer.is_none() {
                        let capacity =
                            block
                                .total
                                .checked_mul(BLOCK_BYTES as u64)
                                .filter(|capacity| {
                                    *capacity <= SMALL_DECODE_BUFFER_LIMIT + BLOCK_BYTES as u64 - 1
                                });
                        match capacity.and_then(|capacity| usize::try_from(capacity).ok()) {
                            Some(capacity) => {
                                let mut buffer = Vec::new();
                                if buffer.try_reserve_exact(capacity).is_err() {
                                    scan.cache_small_data = false;
                                    should_copy = false;
                                } else {
                                    buffer.resize(capacity, 0);
                                    scan.data_buffer = Some(buffer);
                                }
                            }
                            None => {
                                scan.cache_small_data = false;
                                should_copy = false;
                            }
                        }
                    }
                    if should_copy {
                        let offset = block.sequence.checked_mul(BLOCK_BYTES as u64);
                        let bounds = offset
                            .and_then(|offset| usize::try_from(offset).ok())
                            .and_then(|offset| {
                                offset.checked_add(payload_len).map(|end| (offset, end))
                            });
                        if let Some((offset, end)) = bounds.filter(|(_, end)| {
                            scan.data_buffer
                                .as_ref()
                                .is_some_and(|buffer| *end <= buffer.len())
                        }) {
                            scan.data_buffer
                                .as_mut()
                                .expect("small data buffer initialized")
                                [offset..end]
                                .copy_from_slice(&block.payload);
                        } else {
                            scan.cache_small_data = false;
                            scan.data_buffer = None;
                        }
                    }
                }
            }
            BlockKind::Parity => {
                scan.cache_small_data = false;
                scan.data_buffer = None;
                if payload_len != BLOCK_BYTES {
                    push_scan_issue(
                        &mut scan,
                        format!(
                            "parity block {} has {payload_len} bytes; expected {BLOCK_BYTES}",
                            block.sequence
                        ),
                    );
                }
            }
        }
        let duplicate = !fresh;
        if duplicate {
            push_scan_issue(
                &mut scan,
                format!("duplicate {:?} sequence {}", block.kind, block.sequence),
            );
        }
    }
    Ok(scan)
}

fn block_stats(kind: Option<&KindScan>) -> BlockStats {
    let Some(kind) = kind else {
        return BlockStats {
            total: None,
            present: 0,
            duplicates: 0,
            missing: None,
            missing_ranges: Vec::new(),
            more_missing_ranges: false,
        };
    };
    let (missing_ranges, more_missing_ranges) = kind.seen.missing_ranges();
    BlockStats {
        total: Some(kind.total),
        present: kind.seen.present,
        duplicates: kind.duplicates,
        missing: Some(kind.seen.missing()),
        missing_ranges,
        more_missing_ranges,
    }
}

fn empty_block_stats() -> BlockStats {
    BlockStats {
        total: Some(0),
        present: 0,
        duplicates: 0,
        missing: Some(0),
        missing_ranges: Vec::new(),
        more_missing_ranges: false,
    }
}

fn load_metadata(scan: &DirectoryScan, id: &str, total: u64) -> Result<Metadata> {
    if total == 0 || total > MAX_METADATA_BLOCKS {
        return Err(D2fError::InvalidDataset(
            "metadata block count is outside the D2F2 limit".to_owned(),
        ));
    }
    let slot_count = usize::try_from(total)
        .map_err(|_| D2fError::Unsupported("metadata block count is too large".to_owned()))?;
    let kind = scan
        .metadata
        .as_ref()
        .ok_or_else(|| D2fError::InvalidDataset("metadata blocks are absent".to_owned()))?;
    if kind.total != total || kind.seen.missing() != 0 || kind.duplicates != 0 {
        return Err(D2fError::InvalidDataset(
            "metadata blocks are missing, duplicated, or have inconsistent totals".to_owned(),
        ));
    }
    let chunks = scan
        .metadata_payloads
        .as_ref()
        .ok_or_else(|| D2fError::InvalidDataset("metadata payloads are absent".to_owned()))?;
    if chunks.len() != slot_count {
        return Err(D2fError::InvalidDataset(
            "metadata block slots do not match the declared total".to_owned(),
        ));
    }
    let mut bytes = Vec::new();
    for (index, chunk) in chunks.iter().enumerate() {
        let chunk = chunk.as_ref().ok_or_else(|| {
            D2fError::InvalidDataset(format!("missing metadata block {index} of {total}"))
        })?;
        if index + 1 < slot_count && chunk.len() != BLOCK_BYTES {
            return Err(D2fError::InvalidDataset(format!(
                "metadata block {index} has {} bytes; expected {BLOCK_BYTES}",
                chunk.len()
            )));
        }
        bytes.extend_from_slice(chunk);
    }
    if dataset_id(&bytes) != id {
        return Err(D2fError::Integrity(
            "metadata dataset ID does not match its filename blocks".to_owned(),
        ));
    }
    let metadata = parse_metadata(&bytes)?;
    let expected_total = bytes.len().div_ceil(BLOCK_BYTES) as u64;
    if total != expected_total {
        return Err(D2fError::InvalidDataset(format!(
            "metadata filenames declare {total} blocks; payload needs {expected_total}"
        )));
    }
    let last_len = bytes.len() - (slot_count - 1) * BLOCK_BYTES;
    if !(1..=BLOCK_BYTES).contains(&last_len) {
        return Err(D2fError::InvalidDataset(
            "metadata block lengths do not match the payload size".to_owned(),
        ));
    }
    Ok(metadata)
}

fn expected_data_len(metadata: &Metadata, sequence: u64) -> Result<usize> {
    if sequence >= metadata.data_blocks || metadata.data_blocks == 0 {
        return Err(D2fError::InvalidDataset(format!(
            "data sequence {sequence} is outside expected total {}",
            metadata.data_blocks
        )));
    }
    let offset = sequence
        .checked_mul(BLOCK_BYTES as u64)
        .ok_or_else(|| D2fError::InvalidDataset("data block offset overflow".to_owned()))?;
    Ok((metadata.stored_size - offset).min(BLOCK_BYTES as u64) as usize)
}

fn take_small_stored_buffer(
    scan: &mut DirectoryScan,
    metadata: &Metadata,
) -> Result<Option<Vec<u8>>> {
    if metadata.reed_solomon.is_some() || metadata.stored_size > SMALL_DECODE_BUFFER_LIMIT {
        return Ok(None);
    }
    let Some(mut buffer) = scan.data_buffer.take() else {
        return Ok(None);
    };
    let capacity = metadata
        .data_blocks
        .checked_mul(BLOCK_BYTES as u64)
        .ok_or_else(|| D2fError::InvalidDataset("data buffer size overflow".to_owned()))?;
    if buffer.len() as u64 != capacity
        || capacity > SMALL_DECODE_BUFFER_LIMIT + BLOCK_BYTES as u64 - 1
    {
        return Err(D2fError::InvalidDataset(
            "small data buffer does not match metadata block count".to_owned(),
        ));
    }
    let size = usize::try_from(metadata.stored_size)
        .map_err(|_| D2fError::InvalidDataset("stored size is too large".to_owned()))?;
    if size > buffer.len() {
        return Err(D2fError::InvalidDataset(format!(
            "stored size {size} exceeds the {} byte data buffer",
            buffer.len()
        )));
    }
    buffer.truncate(size);
    Ok(Some(buffer))
}

pub fn inspect_dir(path: &Path) -> Result<Inspection> {
    let scan = scan_directory(path, false)?;
    let (inspection, _) = inspection_from_scan(&scan)?;
    Ok(inspection)
}

fn inspection_from_scan(scan: &DirectoryScan) -> Result<(Inspection, Option<Metadata>)> {
    let id = match scan.id.clone() {
        Some(id) => id,
        None => {
            let detail = scan
                .issues
                .first()
                .cloned()
                .unwrap_or_else(|| "no D2F2 blocks found".to_owned());
            return Err(D2fError::InvalidDataset(detail));
        }
    };
    let mut issues = scan.issues.clone();
    if scan.omitted_issues > 0 {
        issues.push(format!(
            "{} additional scan issues were omitted",
            scan.omitted_issues
        ));
    }
    let metadata_blocks = block_stats(scan.metadata.as_ref());
    let mut data_blocks = block_stats(scan.data.as_ref());
    let mut parity_block_stats = block_stats(scan.parity.as_ref());
    let mut original_name = None;
    let mut original_size = None;
    let mut stored_size = None;
    let mut codec = None;
    let mut parsed_metadata = None;
    let metadata_is_complete = scan
        .metadata
        .as_ref()
        .is_some_and(|kind| kind.seen.missing() == 0 && kind.duplicates == 0);
    if metadata_is_complete {
        let kind = scan.metadata.as_ref().expect("checked above");
        match load_metadata(scan, &id, kind.total) {
            Ok(metadata) => {
                original_name = Some(metadata.filename.clone());
                original_size = Some(metadata.original_size);
                stored_size = Some(metadata.stored_size);
                codec = Some(metadata.codec);
                if let Some(data) = scan.data.as_ref() {
                    if data.total != metadata.data_blocks {
                        issues.push(format!(
                            "data filenames declare {} blocks, metadata declares {}",
                            data.total, metadata.data_blocks
                        ));
                    } else {
                        data_blocks = block_stats(Some(data));
                        if metadata.data_blocks > 0 && data.seen.contains(metadata.data_blocks - 1)
                        {
                            let expected = expected_data_len(&metadata, metadata.data_blocks - 1)?;
                            if scan.data_last_payload_len != Some(expected) {
                                issues.push(format!(
                                    "last data block has {} bytes; expected {expected}",
                                    scan.data_last_payload_len.unwrap_or(0)
                                ));
                            }
                        }
                    }
                } else if metadata.data_blocks > 0 {
                    data_blocks = BlockStats {
                        total: Some(metadata.data_blocks),
                        present: 0,
                        duplicates: 0,
                        missing: Some(metadata.data_blocks),
                        missing_ranges: if metadata.data_blocks <= 1_000_000 {
                            vec![(0, metadata.data_blocks - 1)]
                        } else {
                            vec![(0, 999_999)]
                        },
                        more_missing_ranges: metadata.data_blocks > 1_000_000,
                    };
                    issues.push(format!("missing all {} data blocks", metadata.data_blocks));
                } else {
                    data_blocks = BlockStats {
                        total: Some(0),
                        present: 0,
                        duplicates: 0,
                        missing: Some(0),
                        missing_ranges: Vec::new(),
                        more_missing_ranges: false,
                    };
                }
                let expected_parity = match metadata.reed_solomon {
                    Some(config) => parity_blocks(metadata.data_blocks, config).unwrap_or(0),
                    None => 0,
                };
                if expected_parity == 0 {
                    if let Some(parity) = scan.parity.as_ref() {
                        issues.push(
                            "parity blocks are present but metadata does not enable Reed-Solomon"
                                .to_owned(),
                        );
                        parity_block_stats = block_stats(Some(parity));
                    } else {
                        parity_block_stats = empty_block_stats();
                    }
                } else if let Some(parity) = scan.parity.as_ref() {
                    parity_block_stats = block_stats(Some(parity));
                    if parity.total != expected_parity {
                        issues.push(format!("parity filenames declare {} blocks; metadata requires {expected_parity}", parity.total));
                    }
                } else {
                    parity_block_stats = BlockStats {
                        total: Some(expected_parity),
                        present: 0,
                        duplicates: 0,
                        missing: Some(expected_parity),
                        missing_ranges: if expected_parity <= 1_000_000 {
                            vec![(0, expected_parity - 1)]
                        } else {
                            vec![(0, 999_999)]
                        },
                        more_missing_ranges: expected_parity > 1_000_000,
                    };
                }
                parsed_metadata = Some(metadata);
            }
            Err(error) => issues.push(error.to_string()),
        }
    } else if let Some(metadata) = scan.metadata.as_ref() {
        if metadata.seen.missing() > 0 {
            issues.push(format!(
                "missing {} of {} metadata blocks",
                metadata.seen.missing(),
                metadata.total
            ));
        }
    } else {
        issues.push("metadata block count is unknown".to_owned());
    }
    if let Some(data) = scan.data.as_ref() {
        if data.seen.missing() > 0 {
            issues.push(format!(
                "missing {} of {} data blocks",
                data.seen.missing(),
                data.total
            ));
        }
    }
    if let Some(parity) = scan.parity.as_ref() {
        if parity.seen.missing() > 0 {
            issues.push(format!(
                "missing {} of {} parity blocks",
                parity.seen.missing(),
                parity.total
            ));
        }
    } else if parity_block_stats.total.unwrap_or(0) > 0 {
        issues.push(format!(
            "missing all {} parity blocks",
            parity_block_stats.total.unwrap_or(0)
        ));
    }
    if metadata_blocks.duplicates > 0
        || data_blocks.duplicates > 0
        || parity_block_stats.duplicates > 0
    {
        issues.push("duplicate block sequence numbers are present".to_owned());
    }
    Ok((
        Inspection {
            dataset_id: id,
            metadata_blocks,
            data_blocks,
            parity_blocks: parity_block_stats,
            original_name,
            original_size,
            stored_size,
            codec,
            unrelated_entries: scan.unrelated_entries,
            issues,
        },
        parsed_metadata,
    ))
}

pub fn decode_dir(input_dir: &Path, output_path: &Path) -> Result<DecodeSummary> {
    let started = Instant::now();
    let mut scan = scan_directory(input_dir, true)?;
    let (inspection, parsed_metadata) = inspection_from_scan(&scan)?;
    if inspection.metadata_blocks.missing != Some(0) || inspection.metadata_blocks.duplicates != 0 {
        return Err(D2fError::InvalidDataset(
            "metadata blocks are missing or duplicated".to_owned(),
        ));
    }
    let id = &inspection.dataset_id;
    let metadata = parsed_metadata.ok_or_else(|| {
        D2fError::InvalidDataset(
            inspection
                .issues
                .first()
                .cloned()
                .unwrap_or_else(|| "metadata payload is invalid".to_owned()),
        )
    })?;
    let data_total = inspection.data_blocks.total.unwrap_or(0);
    if data_total != metadata.data_blocks {
        return Err(D2fError::InvalidDataset(format!(
            "data total {data_total} does not match metadata count {}",
            metadata.data_blocks
        )));
    }
    let expected_parity = match metadata.reed_solomon {
        Some(config) => parity_blocks(metadata.data_blocks, config)?,
        None => 0,
    };
    if inspection.parity_blocks.total.unwrap_or(0) != expected_parity {
        return Err(D2fError::InvalidDataset(
            "parity total does not match metadata".to_owned(),
        ));
    }
    let hard_issues = inspection
        .issues
        .iter()
        .filter(|issue| !issue.starts_with("missing "))
        .cloned()
        .collect::<Vec<_>>();
    if !hard_issues.is_empty()
        || inspection.data_blocks.duplicates > 0
        || inspection.parity_blocks.duplicates > 0
    {
        let detail = if hard_issues.is_empty() {
            "duplicate block sequence numbers are present".to_owned()
        } else {
            hard_issues.join("; ")
        };
        return Err(D2fError::InvalidDataset(detail));
    }
    if metadata.reed_solomon.is_none() && inspection.data_blocks.missing.unwrap_or(0) > 0 {
        return Err(D2fError::InvalidDataset(format!(
            "missing {} of {} data blocks",
            inspection.data_blocks.missing.unwrap_or(0),
            metadata.data_blocks
        )));
    }
    if metadata.reed_solomon.is_some() {
        preflight_recoverability(&scan, &metadata)?;
    }
    if metadata.reed_solomon.is_some() {
        #[cfg(not(feature = "parity"))]
        return Err(D2fError::Unsupported(
            "this data set needs Reed-Solomon; rebuild with --features parity".to_owned(),
        ));
    }
    if metadata.codec == 1 {
        #[cfg(not(feature = "compression"))]
        return Err(D2fError::Unsupported(
            "this data set uses zstd; rebuild with --features compression".to_owned(),
        ));
    }
    let small_stored_buffer = take_small_stored_buffer(&mut scan, &metadata)?;
    drop(scan);
    let output_name = output_path
        .file_name()
        .ok_or_else(|| D2fError::InvalidInput("output path must include a filename".to_owned()))?;
    if output_name.is_empty() {
        return Err(D2fError::InvalidInput(
            "output path must include a filename".to_owned(),
        ));
    }
    let parent = output_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent_metadata = fs::metadata(parent).map_err(|error| {
        io_error(
            format!("cannot inspect output parent {}", parent.display()),
            error,
        )
    })?;
    if !parent_metadata.is_dir() {
        return Err(D2fError::InvalidInput(format!(
            "output parent {} is not a directory",
            parent.display()
        )));
    }
    match fs::symlink_metadata(output_path) {
        Ok(_) => {
            return Err(D2fError::Conflict(format!(
                "output path {} already exists",
                output_path.display()
            )));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(io_error(
                format!("cannot inspect output path {}", output_path.display()),
                error,
            ));
        }
    }

    let mut stored = NamedTempFile::new_in(parent).map_err(|error| {
        io_error(
            format!(
                "cannot create temporary stored file in {}",
                parent.display()
            ),
            error,
        )
    })?;
    if let Some(bytes) = small_stored_buffer {
        stored
            .as_file_mut()
            .write_all(&bytes)
            .map_err(|error| io_error("cannot write buffered stored data", error))?;
    } else {
        write_data_to_temporary(input_dir, id, &metadata, &mut stored)?;
    }
    let (stored_actual_size, stored_actual_hash) = hash_open_file(stored.as_file_mut())?;
    if stored_actual_size != metadata.stored_size
        || metadata
            .stored_hash
            .is_some_and(|expected| expected != stored_actual_hash)
    {
        return Err(D2fError::Integrity(
            "stored bytes do not match the recorded size and digest".to_owned(),
        ));
    }
    let mut temporary = if metadata.codec == 1 {
        #[cfg(feature = "compression")]
        {
            let mut output = NamedTempFile::new_in(parent).map_err(|error| {
                io_error(
                    format!("cannot create temporary output in {}", parent.display()),
                    error,
                )
            })?;
            decompress_stored(&mut stored, &mut output, metadata.original_size)?;
            output
        }
        #[cfg(not(feature = "compression"))]
        unreachable!("compression feature was checked above")
    } else {
        stored
    };
    let (actual_size, actual_hash) = if metadata.codec == 0 {
        (stored_actual_size, stored_actual_hash)
    } else {
        hash_open_file(temporary.as_file_mut())?
    };
    if actual_size != metadata.original_size || actual_hash != metadata.content_hash {
        return Err(D2fError::Integrity(format!(
            "reconstructed output has {actual_size} bytes; expected {} bytes and the recorded BLAKE3 digest",
            metadata.original_size
        )));
    }
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| io_error("cannot flush verified temporary output", error))?;
    temporary.persist_noclobber(output_path).map_err(|error| {
        if error.error.kind() == io::ErrorKind::AlreadyExists {
            D2fError::Conflict(format!(
                "output path {} already exists",
                output_path.display()
            ))
        } else {
            io_error(
                format!("cannot install output at {}", output_path.display()),
                error.error,
            )
        }
    })?;
    Ok(DecodeSummary {
        original_bytes: metadata.original_size,
        output_path: output_path.to_path_buf(),
        elapsed: started.elapsed(),
    })
}

fn write_data_to_temporary(
    input_dir: &Path,
    id: &str,
    metadata: &Metadata,
    temporary: &mut NamedTempFile,
) -> Result<()> {
    let input_dir = checked_directory(input_dir)?;
    let mut seen_data = Bitmap::new(metadata.data_blocks)?;
    let parity_total = match metadata.reed_solomon {
        Some(config) => parity_blocks(metadata.data_blocks, config)?,
        None => 0,
    };
    let mut seen_parity = Bitmap::new(parity_total)?;
    let mut parity_spool = if parity_total > 0 {
        let file = tempfile().map_err(|error| io_error("cannot create parity spool", error))?;
        Some(file)
    } else {
        None
    };
    let entries = fs::read_dir(&input_dir)
        .map_err(|error| io_error(format!("cannot read {}", input_dir.display()), error))?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            io_error(format!("cannot enumerate {}", input_dir.display()), error)
        })?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(block) = parse_block_name(&name)? else {
            continue;
        };
        if block.id != id {
            return Err(D2fError::Conflict(format!(
                "directory mixes data sets {id} and {}",
                block.id
            )));
        }
        if block.kind == BlockKind::Metadata {
            continue;
        }
        if !regular_zero_entry(&entry, &name)? {
            return Err(D2fError::InvalidDataset(format!(
                "encoded entry {:?} is not a regular 0 B file",
                name
            )));
        }
        match block.kind {
            BlockKind::Metadata => unreachable!(),
            BlockKind::Data => {
                if block.total != metadata.data_blocks {
                    return Err(D2fError::InvalidDataset(format!(
                        "data filename total {} does not match metadata count {}",
                        block.total, metadata.data_blocks
                    )));
                }
                let expected_len = expected_data_len(metadata, block.sequence)?;
                if block.payload.len() != expected_len {
                    return Err(D2fError::InvalidDataset(format!(
                        "data block {} has {} bytes; expected {expected_len}",
                        block.sequence,
                        block.payload.len()
                    )));
                }
                if !seen_data.mark(block.sequence)? {
                    return Err(D2fError::Conflict(format!(
                        "duplicate data sequence {}",
                        block.sequence
                    )));
                }
                let offset = block
                    .sequence
                    .checked_mul(BLOCK_BYTES as u64)
                    .ok_or_else(|| {
                        D2fError::InvalidDataset("data block offset overflow".to_owned())
                    })?;
                temporary
                    .as_file_mut()
                    .seek(SeekFrom::Start(offset))
                    .map_err(|error| io_error("cannot seek temporary stored file", error))?;
                temporary
                    .as_file_mut()
                    .write_all(&block.payload)
                    .map_err(|error| io_error("cannot write stored data block", error))?;
            }
            BlockKind::Parity => {
                if block.total != parity_total || parity_total == 0 {
                    return Err(D2fError::InvalidDataset(
                        "parity total does not match metadata".to_owned(),
                    ));
                }
                if block.payload.len() != BLOCK_BYTES {
                    return Err(D2fError::InvalidDataset(format!(
                        "parity block {} has {} bytes; expected {BLOCK_BYTES}",
                        block.sequence,
                        block.payload.len()
                    )));
                }
                if !seen_parity.mark(block.sequence)? {
                    return Err(D2fError::Conflict(format!(
                        "duplicate parity sequence {}",
                        block.sequence
                    )));
                }
                let offset = block
                    .sequence
                    .checked_mul(BLOCK_BYTES as u64)
                    .ok_or_else(|| {
                        D2fError::InvalidDataset("parity block offset overflow".to_owned())
                    })?;
                let spool = parity_spool
                    .as_mut()
                    .expect("positive parity total has spool");
                spool
                    .seek(SeekFrom::Start(offset))
                    .map_err(|error| io_error("cannot seek parity spool", error))?;
                spool
                    .write_all(&block.payload)
                    .map_err(|error| io_error("cannot write parity spool", error))?;
            }
        }
    }
    if let Some(config) = metadata.reed_solomon {
        #[cfg(feature = "parity")]
        {
            let k = usize::from(config.data_shards);
            let m = usize::from(config.parity_shards);
            let codec =
                reed_solomon_erasure::galois_8::ReedSolomon::new(k, m).map_err(|error| {
                    D2fError::InvalidDataset(format!("invalid Reed-Solomon parameters: {error}"))
                })?;
            let stripes = metadata.data_blocks.div_ceil(k as u64);
            for stripe in 0..stripes {
                let mut shards: Vec<Option<Vec<u8>>> = vec![None; k + m];
                let mut observed_parity = vec![None; m];
                for slot in 0..k {
                    let sequence = stripe * k as u64 + slot as u64;
                    if sequence >= metadata.data_blocks {
                        shards[slot] = Some(vec![0_u8; BLOCK_BYTES]);
                    } else if seen_data.contains(sequence) {
                        let offset = sequence * BLOCK_BYTES as u64;
                        let length = expected_data_len(metadata, sequence)?;
                        let mut bytes = vec![0_u8; BLOCK_BYTES];
                        temporary
                            .as_file_mut()
                            .seek(SeekFrom::Start(offset))
                            .map_err(|error| io_error("cannot seek stored shard", error))?;
                        temporary
                            .as_file_mut()
                            .read_exact(&mut bytes[..length])
                            .map_err(|error| io_error("cannot read stored shard", error))?;
                        shards[slot] = Some(bytes);
                    }
                }
                for parity_index in 0..m {
                    let sequence = stripe * m as u64 + parity_index as u64;
                    if seen_parity.contains(sequence) {
                        let mut bytes = vec![0_u8; BLOCK_BYTES];
                        let spool = parity_spool.as_mut().expect("parity shards have a spool");
                        spool
                            .seek(SeekFrom::Start(sequence * BLOCK_BYTES as u64))
                            .map_err(|error| io_error("cannot seek parity shard", error))?;
                        spool
                            .read_exact(&mut bytes)
                            .map_err(|error| io_error("cannot read parity shard", error))?;
                        observed_parity[parity_index] = Some(bytes.clone());
                        shards[k + parity_index] = Some(bytes);
                    }
                }
                let erased = shards.iter().filter(|shard| shard.is_none()).count();
                if erased > m {
                    return Err(D2fError::InvalidDataset(format!(
                        "stripe {stripe} has {erased} missing shards, exceeding parity capacity {m}"
                    )));
                }
                codec.reconstruct(&mut shards).map_err(|error| {
                    D2fError::Integrity(format!("cannot reconstruct stripe {stripe}: {error}"))
                })?;
                let mut complete = shards
                    .into_iter()
                    .map(|shard| shard.expect("reconstruct filled missing shard"))
                    .collect::<Vec<_>>();
                codec.encode(&mut complete).map_err(|error| {
                    D2fError::Integrity(format!(
                        "cannot verify parity for stripe {stripe}: {error}"
                    ))
                })?;
                for parity_index in 0..m {
                    if let Some(observed) = &observed_parity[parity_index] {
                        if observed != &complete[k + parity_index] {
                            return Err(D2fError::Integrity(format!(
                                "parity block {} does not match its data stripe",
                                stripe * m as u64 + parity_index as u64
                            )));
                        }
                    }
                }
                for slot in 0..k {
                    let sequence = stripe * k as u64 + slot as u64;
                    if sequence >= metadata.data_blocks {
                        continue;
                    }
                    let length = expected_data_len(metadata, sequence)?;
                    if length < BLOCK_BYTES
                        && complete[slot][length..].iter().any(|byte| *byte != 0)
                    {
                        return Err(D2fError::Integrity(format!(
                            "final data shard {sequence} has nonzero padding"
                        )));
                    }
                    if !seen_data.contains(sequence) {
                        temporary
                            .as_file_mut()
                            .seek(SeekFrom::Start(sequence * BLOCK_BYTES as u64))
                            .map_err(|error| {
                                io_error("cannot seek reconstructed data shard", error)
                            })?;
                        temporary
                            .as_file_mut()
                            .write_all(&complete[slot][..length])
                            .map_err(|error| {
                                io_error("cannot write reconstructed data shard", error)
                            })?;
                    }
                }
            }
        }
        #[cfg(not(feature = "parity"))]
        {
            let _ = config;
            return Err(D2fError::Unsupported(
                "Reed-Solomon parity is unavailable; rebuild with --features parity".to_owned(),
            ));
        }
    } else if seen_data.missing() != 0 {
        return Err(D2fError::InvalidDataset(format!(
            "missing {} of {} data blocks",
            seen_data.missing(),
            metadata.data_blocks
        )));
    }
    Ok(())
}

fn preflight_recoverability(scan: &DirectoryScan, metadata: &Metadata) -> Result<()> {
    let Some(config) = metadata.reed_solomon else {
        return Ok(());
    };
    let data = scan.data.as_ref();
    let parity = scan.parity.as_ref();
    let k = u64::from(config.data_shards);
    let m = u64::from(config.parity_shards);
    let stripes = metadata.data_blocks.div_ceil(k);
    for stripe in 0..stripes {
        let first_data = stripe * k;
        let required_data = (metadata.data_blocks - first_data).min(k);
        let mut present = 0_u64;
        for offset in 0..required_data {
            present += u64::from(data.is_some_and(|kind| kind.seen.contains(first_data + offset)));
        }
        let first_parity = stripe * m;
        for offset in 0..m {
            present +=
                u64::from(parity.is_some_and(|kind| kind.seen.contains(first_parity + offset)));
        }
        if present < required_data {
            return Err(D2fError::InvalidDataset(format!(
                "stripe {stripe} has {} observed D/P shards for {required_data} required data shards, exceeding parity capacity {}",
                present, config.parity_shards
            )));
        }
    }
    Ok(())
}

#[cfg(feature = "compression")]
fn decompress_stored(
    stored: &mut NamedTempFile,
    output: &mut NamedTempFile,
    expected_size: u64,
) -> Result<()> {
    stored
        .as_file_mut()
        .flush()
        .map_err(|error| io_error("cannot flush compressed input", error))?;
    let file = stored
        .reopen()
        .map_err(|error| io_error("cannot reopen compressed input", error))?;
    let reader = BufReader::new(file);
    let mut decoder = zstd::stream::read::Decoder::with_buffer(reader)
        .map_err(|error| D2fError::Integrity(format!("invalid zstd frame: {error}")))?;
    decoder
        .window_log_max(27)
        .map_err(|error| D2fError::Integrity(format!("cannot set zstd window limit: {error}")))?;
    let mut decoder = decoder.single_frame();
    let mut total = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = decoder
            .read(&mut buffer)
            .map_err(|error| D2fError::Integrity(format!("zstd decompression failed: {error}")))?;
        if read == 0 {
            break;
        }
        total = total
            .checked_add(read as u64)
            .ok_or_else(|| D2fError::Integrity("decompressed size overflow".to_owned()))?;
        if total > expected_size {
            return Err(D2fError::Integrity(format!(
                "zstd output exceeds recorded size {expected_size}"
            )));
        }
        output
            .as_file_mut()
            .write_all(&buffer[..read])
            .map_err(|error| io_error("cannot write decompressed output", error))?;
    }
    let mut trailing = decoder.finish();
    if !trailing
        .fill_buf()
        .map_err(|error| io_error("cannot check zstd trailing bytes", error))?
        .is_empty()
    {
        return Err(D2fError::Integrity(
            "zstd stream has trailing bytes or an extra frame".to_owned(),
        ));
    }
    if total != expected_size {
        return Err(D2fError::Integrity(format!(
            "zstd output has {total} bytes; expected {expected_size}"
        )));
    }
    Ok(())
}

fn hash_open_file(file: &mut File) -> Result<(u64, [u8; 32])> {
    file.seek(SeekFrom::Start(0))
        .map_err(|error| io_error("cannot seek temporary output", error))?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0_u8; 64 * 1024];
    let mut size = 0_u64;
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| io_error("cannot verify temporary output", error))?;
        if read == 0 {
            break;
        }
        size = size
            .checked_add(read as u64)
            .ok_or_else(|| D2fError::Integrity("output size overflow".to_owned()))?;
        hasher.update(&buffer[..read]);
    }
    Ok((size, *hasher.finalize().as_bytes()))
}
