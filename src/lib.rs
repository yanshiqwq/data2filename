mod format;

use format::{
    BLOCK_BYTES, BlockKind, MAX_BLOCKS, MAX_METADATA_BLOCKS, Metadata, blocks_for_size, dataset_id,
    encode_block_name, make_metadata, parse_block_name, parse_metadata,
};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tempfile::NamedTempFile;
use thiserror::Error;

pub type Result<T> = std::result::Result<T, D2fError>;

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
    pub file_count: u64,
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
    pub original_name: Option<String>,
    pub original_size: Option<u64>,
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
    }
}

#[derive(Debug)]
struct KindScan {
    total: u64,
    seen: Bitmap,
    duplicates: u64,
}

#[derive(Debug)]
struct DirectoryScan {
    id: Option<String>,
    metadata: Option<KindScan>,
    data: Option<KindScan>,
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

fn regular_zero_file(path: &Path) -> Result<bool> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| io_error(format!("cannot inspect {}", path.display()), error))?;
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
    let data_blocks = blocks_for_size(original_bytes)?;
    let metadata = make_metadata(filename, original_bytes, data_blocks, content_hash)?;
    let id = dataset_id(&metadata);
    let metadata_blocks = metadata.len().div_ceil(BLOCK_BYTES);
    if metadata_blocks as u64 > MAX_METADATA_BLOCKS {
        return Err(D2fError::Unsupported(
            "metadata needs more blocks than D2F2 supports".to_owned(),
        ));
    }
    let file_count = data_blocks
        .checked_add(metadata_blocks as u64)
        .ok_or_else(|| D2fError::Unsupported("encoded file count overflow".to_owned()))?;
    if dry_run {
        return Ok(EncodeSummary {
            original_bytes,
            file_count,
            elapsed: started.elapsed(),
            dry_run: true,
            dataset_id: id,
        });
    }

    fs::create_dir(output_dir)
        .map_err(|error| io_error(format!("cannot create {}", output_dir.display()), error))?;
    let result = write_encoded_files(
        input,
        output_dir,
        &id,
        &metadata,
        metadata_blocks,
        data_blocks,
        original_bytes,
        content_hash,
    );
    if let Err(error) = result {
        return Err(D2fError::EncodeFailed {
            output_dir: output_dir.display().to_string(),
            source: Box::new(error),
        });
    }
    Ok(EncodeSummary {
        original_bytes,
        file_count,
        elapsed: started.elapsed(),
        dry_run: false,
        dataset_id: id,
    })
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
    input: &Path,
    output_dir: &Path,
    id: &str,
    metadata: &[u8],
    metadata_blocks: usize,
    data_blocks: u64,
    original_size: u64,
    expected_hash: [u8; 32],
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

    let result = (|| -> Result<()> {
        let mut source = File::open(input)
            .map_err(|error| io_error(format!("cannot reopen {}", input.display()), error))?;
        let mut second_hash = blake3::Hasher::new();
        let mut second_size = 0_u64;
        let mut buffer = [0_u8; BLOCK_BYTES];
        for index in 0..data_blocks {
            let offset = index
                .checked_mul(BLOCK_BYTES as u64)
                .ok_or_else(|| D2fError::Unsupported("input offset overflow".to_owned()))?;
            let length = (original_size - offset).min(BLOCK_BYTES as u64) as usize;
            source.read_exact(&mut buffer[..length]).map_err(|error| {
                io_error("source changed or became unreadable during encode", error)
            })?;
            second_hash.update(&buffer[..length]);
            second_size += length as u64;
            let name =
                encode_block_name(id, BlockKind::Data, index, data_blocks, &buffer[..length])?;
            create_empty_file(output_dir, &name)?;
        }
        let mut extra = [0_u8; 1];
        if source
            .read(&mut extra)
            .map_err(|error| io_error("cannot check source length after encode", error))?
            != 0
        {
            return Err(D2fError::Integrity(
                "source grew while it was being encoded".to_owned(),
            ));
        }
        if second_size != original_size || second_hash.finalize().as_bytes() != &expected_hash {
            return Err(D2fError::Integrity(
                "source changed while it was being encoded".to_owned(),
            ));
        }
        Ok(())
    })();
    result
}

fn scan_directory(path: &Path) -> Result<DirectoryScan> {
    let path = checked_directory(path)?;
    let mut scan = DirectoryScan {
        id: None,
        metadata: None,
        data: None,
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
        if !regular_zero_file(&entry.path())? {
            push_scan_issue(
                &mut scan,
                format!("encoded entry {:?} is not a regular 0 B file", name),
            );
            continue;
        }
        let existing_total = match block.kind {
            BlockKind::Metadata => scan.metadata.as_ref().map(|kind| kind.total),
            BlockKind::Data => scan.data.as_ref().map(|kind| kind.total),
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
        };
        if target.is_none() {
            *target = Some(KindScan {
                total: block.total,
                seen: Bitmap::new(block.total)?,
                duplicates: 0,
            });
        }
        let duplicate = {
            let kind_scan = target.as_mut().expect("kind scan was initialized");
            if kind_scan.seen.mark(block.sequence)? {
                false
            } else {
                kind_scan.duplicates += 1;
                true
            }
        };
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

fn load_metadata(path: &Path, id: &str, total: u64) -> Result<Metadata> {
    let path = checked_directory(path)?;
    if total == 0 || total > MAX_METADATA_BLOCKS {
        return Err(D2fError::InvalidDataset(
            "metadata block count is outside the D2F2 limit".to_owned(),
        ));
    }
    let slot_count = usize::try_from(total)
        .map_err(|_| D2fError::Unsupported("metadata block count is too large".to_owned()))?;
    let mut chunks: Vec<Option<Vec<u8>>> = vec![None; slot_count];
    let entries = fs::read_dir(&path)
        .map_err(|error| io_error(format!("cannot read {}", path.display()), error))?;
    for entry in entries {
        let entry = entry
            .map_err(|error| io_error(format!("cannot enumerate {}", path.display()), error))?;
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
        if block.kind != BlockKind::Metadata {
            continue;
        }
        if block.total != total {
            return Err(D2fError::Conflict(
                "metadata block total changed during inspection".to_owned(),
            ));
        }
        if !regular_zero_file(&entry.path())? {
            return Err(D2fError::InvalidDataset(format!(
                "metadata entry {:?} is not a regular 0 B file",
                name
            )));
        }
        let slot = &mut chunks[block.sequence as usize];
        if slot.is_some() {
            return Err(D2fError::Conflict(format!(
                "duplicate metadata sequence {}",
                block.sequence
            )));
        }
        *slot = Some(block.payload);
    }
    let mut bytes = Vec::new();
    for (index, chunk) in chunks.into_iter().enumerate() {
        let chunk = chunk.ok_or_else(|| {
            D2fError::InvalidDataset(format!("missing metadata block {index} of {total}"))
        })?;
        if index + 1 < slot_count && chunk.len() != BLOCK_BYTES {
            return Err(D2fError::InvalidDataset(format!(
                "metadata block {index} has {} bytes; expected {BLOCK_BYTES}",
                chunk.len()
            )));
        }
        bytes.extend_from_slice(&chunk);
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
    Ok((metadata.original_size - offset).min(BLOCK_BYTES as u64) as usize)
}

pub fn inspect_dir(path: &Path) -> Result<Inspection> {
    let scan = scan_directory(path)?;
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
    let mut original_name = None;
    let mut original_size = None;
    let metadata_is_complete = scan
        .metadata
        .as_ref()
        .is_some_and(|kind| kind.seen.missing() == 0 && kind.duplicates == 0);
    if metadata_is_complete {
        let kind = scan.metadata.as_ref().expect("checked above");
        match load_metadata(path, &id, kind.total) {
            Ok(metadata) => {
                original_name = Some(metadata.filename.clone());
                original_size = Some(metadata.original_size);
                if let Some(data) = scan.data.as_ref() {
                    if data.total != metadata.data_blocks {
                        issues.push(format!(
                            "data filenames declare {} blocks, metadata declares {}",
                            data.total, metadata.data_blocks
                        ));
                    } else if let Err(error) = validate_data_layout(path, &id, &metadata) {
                        issues.push(error.to_string());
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
    if metadata_blocks.duplicates > 0 || data_blocks.duplicates > 0 {
        issues.push("duplicate block sequence numbers are present".to_owned());
    }
    Ok(Inspection {
        dataset_id: id,
        metadata_blocks,
        data_blocks,
        original_name,
        original_size,
        unrelated_entries: scan.unrelated_entries,
        issues,
    })
}

fn validate_data_layout(path: &Path, id: &str, metadata: &Metadata) -> Result<()> {
    let path = checked_directory(path)?;
    let entries = fs::read_dir(&path)
        .map_err(|error| io_error(format!("cannot read {}", path.display()), error))?;
    for entry in entries {
        let entry = entry
            .map_err(|error| io_error(format!("cannot enumerate {}", path.display()), error))?;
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
        if block.kind != BlockKind::Data {
            continue;
        }
        if !regular_zero_file(&entry.path())? {
            return Err(D2fError::InvalidDataset(format!(
                "encoded entry {:?} is not a regular 0 B file",
                name
            )));
        }
        if block.total != metadata.data_blocks {
            return Err(D2fError::InvalidDataset(format!(
                "data filename total {} does not match metadata count {}",
                block.total, metadata.data_blocks
            )));
        }
        let expected = expected_data_len(metadata, block.sequence)?;
        if block.payload.len() != expected {
            return Err(D2fError::InvalidDataset(format!(
                "data block {} has {} bytes; expected {expected}",
                block.sequence,
                block.payload.len()
            )));
        }
    }
    Ok(())
}

pub fn decode_dir(input_dir: &Path, output_path: &Path) -> Result<DecodeSummary> {
    let started = Instant::now();
    let inspection = inspect_dir(input_dir)?;
    if !inspection.is_complete() {
        let detail = if inspection.issues.is_empty() {
            "dataset is incomplete".to_owned()
        } else {
            inspection.issues.join("; ")
        };
        return Err(D2fError::InvalidDataset(detail));
    }
    let id = &inspection.dataset_id;
    let metadata_total = inspection
        .metadata_blocks
        .total
        .ok_or_else(|| D2fError::InvalidDataset("metadata total is unknown".to_owned()))?;
    let metadata = load_metadata(input_dir, id, metadata_total)?;
    let data_total = inspection.data_blocks.total.unwrap_or(0);
    if data_total != metadata.data_blocks {
        return Err(D2fError::InvalidDataset(format!(
            "data total {data_total} does not match metadata count {}",
            metadata.data_blocks
        )));
    }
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

    let mut temporary = NamedTempFile::new_in(parent).map_err(|error| {
        io_error(
            format!("cannot create temporary output in {}", parent.display()),
            error,
        )
    })?;
    temporary
        .as_file_mut()
        .set_len(metadata.original_size)
        .map_err(|error| io_error("cannot size temporary output", error))?;
    write_data_to_temporary(input_dir, id, &metadata, &mut temporary)?;
    let (actual_size, actual_hash) = hash_open_file(temporary.as_file_mut())?;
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
    let mut seen = Bitmap::new(metadata.data_blocks)?;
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
        if block.kind != BlockKind::Data {
            continue;
        }
        if !regular_zero_file(&entry.path())? {
            return Err(D2fError::InvalidDataset(format!(
                "encoded entry {:?} is not a regular 0 B file",
                name
            )));
        }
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
        if !seen.mark(block.sequence)? {
            return Err(D2fError::Conflict(format!(
                "duplicate data sequence {}",
                block.sequence
            )));
        }
        let offset = block
            .sequence
            .checked_mul(BLOCK_BYTES as u64)
            .ok_or_else(|| D2fError::InvalidDataset("data block offset overflow".to_owned()))?;
        temporary
            .as_file_mut()
            .seek(SeekFrom::Start(offset))
            .map_err(|error| io_error("cannot seek temporary output", error))?;
        temporary
            .as_file_mut()
            .write_all(&block.payload)
            .map_err(|error| io_error("cannot write reconstructed data block", error))?;
    }
    if seen.missing() != 0 {
        return Err(D2fError::InvalidDataset(format!(
            "missing {} of {} data blocks",
            seen.missing(),
            metadata.data_blocks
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
