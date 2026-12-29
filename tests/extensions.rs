#![cfg(feature = "extensions")]

use data_encoding::BASE32_NOPAD;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::tempdir;

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_d2f")
}

fn encode(input: &Path, box_dir: &Path, flags: &[&str]) -> Output {
    let mut command = Command::new(binary());
    command.arg("encode").arg(input).arg(box_dir).args(flags);
    command.output().expect("run encode")
}

fn names(path: &Path) -> Vec<PathBuf> {
    fs::read_dir(path)
        .expect("read encoded directory")
        .map(|entry| entry.expect("read encoded entry").path())
        .collect()
}

fn decode(box_dir: &Path, output: &Path) -> Output {
    let mut command = Command::new(binary());
    command.arg("decode").arg(box_dir).arg(output);
    command.output().expect("run decode")
}

#[test]
fn adaptive_zstd_and_reed_solomon_recover_a_missing_data_and_parity_name() {
    let temp = tempdir().expect("temporary test root");
    let root = temp.path();
    let input = root.join("compressible.bin");
    let original = vec![b'Q'; 4096];
    fs::write(&input, &original).expect("write compressible sample");
    let box_dir = root.join("box");
    let result = encode(&input, &box_dir, &["--compress", "--redundancy", "4:2"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let entries = names(&box_dir);
    assert_eq!(
        entries.len(),
        5,
        "metadata + one zstd block + two parity blocks"
    );
    for entry in &entries {
        assert_eq!(fs::metadata(entry).expect("metadata").len(), 0);
    }
    let output = String::from_utf8_lossy(&result.stdout);
    assert!(output.contains("(zstd)"), "{output}");
    let data = entries
        .iter()
        .find(|path| path.file_name().unwrap().to_string_lossy().contains("-D-"))
        .unwrap();
    let parity = entries
        .iter()
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .contains("-P-00000000-")
        })
        .unwrap();
    fs::remove_file(data).expect("remove one data name");
    fs::remove_file(parity).expect("remove one parity name");
    let restored = root.join("restored.bin");
    let decoded = decode(&box_dir, &restored);
    assert!(
        decoded.status.success(),
        "{}",
        String::from_utf8_lossy(&decoded.stderr)
    );
    assert_eq!(fs::read(restored).expect("read restored sample"), original);
}

#[test]
fn parity_only_losses_and_short_final_shards_decode_correctly() {
    let temp = tempdir().expect("temporary test root");
    let root = temp.path();

    let all_parity_input = root.join("all-parity.bin");
    let all_parity_bytes = (0..500).map(|index| (index * 11) as u8).collect::<Vec<_>>();
    fs::write(&all_parity_input, &all_parity_bytes).expect("write parity-only-loss sample");
    let all_parity_box = root.join("all-parity-box");
    let encoded = encode(&all_parity_input, &all_parity_box, &["--redundancy", "1:2"]);
    assert!(
        encoded.status.success(),
        "{}",
        String::from_utf8_lossy(&encoded.stderr)
    );
    for block in names(&all_parity_box) {
        if block.file_name().unwrap().to_string_lossy().contains("-P-") {
            fs::remove_file(block).expect("remove parity name");
        }
    }
    let all_parity_output = root.join("all-parity-restored.bin");
    let decoded = decode(&all_parity_box, &all_parity_output);
    assert!(
        decoded.status.success(),
        "{}",
        String::from_utf8_lossy(&decoded.stderr)
    );
    assert_eq!(fs::read(all_parity_output).unwrap(), all_parity_bytes);

    let short_input = root.join("short-tail.bin");
    let short_bytes = (0..92 * 4 + 17)
        .map(|index| (index * 29) as u8)
        .collect::<Vec<_>>();
    fs::write(&short_input, &short_bytes).expect("write short-tail sample");
    let short_box = root.join("short-box");
    let encoded = encode(&short_input, &short_box, &["--redundancy", "4:2"]);
    assert!(
        encoded.status.success(),
        "{}",
        String::from_utf8_lossy(&encoded.stderr)
    );
    for block in names(&short_box) {
        let name = block.file_name().unwrap().to_string_lossy();
        if name.contains("-D-00000004-") || name.contains("-P-00000002-") {
            fs::remove_file(block).expect("remove short-tail shard");
        }
    }
    let short_output = root.join("short-restored.bin");
    let decoded = decode(&short_box, &short_output);
    assert!(
        decoded.status.success(),
        "{}",
        String::from_utf8_lossy(&decoded.stderr)
    );
    assert_eq!(fs::read(short_output).unwrap(), short_bytes);
}

#[test]
fn parity_is_verified_even_when_every_data_block_is_present() {
    let temp = tempdir().expect("temporary test root");
    let root = temp.path();
    let input = root.join("parity.bin");
    fs::write(
        &input,
        (0..92 * 9)
            .map(|index| (index * 37) as u8)
            .collect::<Vec<_>>(),
    )
    .expect("write parity sample");
    let box_dir = root.join("box");
    let encoded = encode(&input, &box_dir, &["--redundancy", "4:2"]);
    assert!(
        encoded.status.success(),
        "{}",
        String::from_utf8_lossy(&encoded.stderr)
    );
    let parity = names(&box_dir)
        .into_iter()
        .find(|path| path.file_name().unwrap().to_string_lossy().contains("-P-"))
        .expect("parity name");
    let name = parity.file_name().unwrap().to_string_lossy();
    let (prefix, text) = name.rsplit_once('-').expect("payload delimiter");
    let mut bytes = BASE32_NOPAD
        .decode(text.as_bytes())
        .expect("decode parity payload");
    bytes[0] ^= 1;
    let modified = box_dir.join(format!("{prefix}-{}", BASE32_NOPAD.encode(&bytes)));
    fs::rename(&parity, &modified).expect("change parity payload in filename");
    let decoded = decode(&box_dir, &root.join("should-not-exist.bin"));
    assert!(!decoded.status.success());
    assert!(String::from_utf8_lossy(&decoded.stderr).contains("parity block"));
}

#[test]
fn adaptive_compression_dry_run_needs_no_temporary_directory() {
    let temp = tempdir().expect("temporary test root");
    let root = temp.path();
    let input = root.join("dry.bin");
    fs::write(&input, vec![b'Z'; 4096]).expect("write dry-run sample");
    let output = root.join("never-created");
    let missing_tmp = root.join("missing-tmp");
    let mut command = Command::new(binary());
    command
        .arg("encode")
        .arg(&input)
        .arg(&output)
        .args(["--dry-run", "--compress"])
        .env("TMPDIR", &missing_tmp)
        .env("TMP", &missing_tmp)
        .env("TEMP", &missing_tmp);
    let result = command.output().expect("run dry-run");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!output.exists());
    assert!(!missing_tmp.exists());
    let actual_box = root.join("actual-box");
    let actual = encode(&input, &actual_box, &["--compress"]);
    assert!(
        actual.status.success(),
        "{}",
        String::from_utf8_lossy(&actual.stderr)
    );
    let dry_text = String::from_utf8_lossy(&result.stdout);
    let actual_text = String::from_utf8_lossy(&actual.stdout);
    let dry_count = dry_text
        .lines()
        .find(|line| line.contains("zero-byte files."))
        .unwrap()
        .split_whitespace()
        .nth(5)
        .unwrap();
    let actual_count = actual_text
        .lines()
        .find(|line| line.contains("zero-byte files."))
        .unwrap()
        .split_whitespace()
        .nth(4)
        .unwrap();
    assert_eq!(dry_count, actual_count);
    assert_eq!(
        dry_text
            .lines()
            .find(|line| line.starts_with("Dataset ID:"))
            .unwrap(),
        actual_text
            .lines()
            .find(|line| line.starts_with("Dataset ID:"))
            .unwrap()
    );
}

#[test]
fn adaptive_compression_keeps_raw_when_total_name_count_does_not_fall() {
    let temp = tempdir().expect("temporary test root");
    let root = temp.path();
    let input = root.join("random.bin");
    let mut state = 0x7531_aa55_1020_f00d_u64;
    let random = (0..92 * 32)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect::<Vec<_>>();
    fs::write(&input, random).expect("write incompressible sample");
    let box_dir = root.join("box");
    let encoded = encode(&input, &box_dir, &["--compress"]);
    assert!(
        encoded.status.success(),
        "{}",
        String::from_utf8_lossy(&encoded.stderr)
    );
    assert!(String::from_utf8_lossy(&encoded.stdout).contains("(raw)"));
}

#[test]
fn decoder_rejects_more_missing_shards_than_a_stripe_can_recover() {
    let temp = tempdir().expect("temporary test root");
    let root = temp.path();
    let input = root.join("stripe.bin");
    fs::write(
        &input,
        (0..92 * 4)
            .map(|index| (index * 19) as u8)
            .collect::<Vec<_>>(),
    )
    .expect("write stripe sample");
    let box_dir = root.join("box");
    let encoded = encode(&input, &box_dir, &["--redundancy", "4:2"]);
    assert!(
        encoded.status.success(),
        "{}",
        String::from_utf8_lossy(&encoded.stderr)
    );
    for block in names(&box_dir).into_iter().filter(|path| {
        let name = path.file_name().unwrap().to_string_lossy();
        name.contains("-D-") && !name.contains("-D-00000003-")
    }) {
        fs::remove_file(block).expect("remove data shard");
    }
    let output = root.join("unrecoverable.bin");
    let decoded = decode(&box_dir, &output);
    assert!(!decoded.status.success());
    assert!(String::from_utf8_lossy(&decoded.stderr).contains("exceeding parity capacity"));
    assert!(!output.exists());
}

#[cfg(unix)]
#[test]
fn known_missing_raw_block_is_rejected_before_output_file_growth() {
    let temp = tempdir().expect("temporary test root");
    let root = temp.path();
    let input = root.join("larger-than-limit.bin");
    fs::write(&input, vec![0x5a; 65_537]).expect("write large sample");
    let box_dir = root.join("box");
    let encoded = encode(&input, &box_dir, &[]);
    assert!(
        encoded.status.success(),
        "{}",
        String::from_utf8_lossy(&encoded.stderr)
    );
    let data = names(&box_dir)
        .into_iter()
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .contains("-D-00000000-")
        })
        .expect("first data block");
    fs::remove_file(data).expect("remove one data block");
    let output = root.join("must-not-exist.bin");
    let result = Command::new("sh")
        .arg("-c")
        .arg("ulimit -f 128; exec \"$1\" decode \"$2\" \"$3\"")
        .arg("sh")
        .arg(binary())
        .arg(&box_dir)
        .arg(&output)
        .output()
        .expect("run decode under a file-size limit");
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("missing"));
    assert!(!output.exists());
    assert_eq!(
        fs::read_dir(root)
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(".tmp"))
            .count(),
        0
    );
}

#[cfg(unix)]
#[test]
fn unrecoverable_redundancy_is_rejected_before_sparse_high_offset_write() {
    let temp = tempdir().expect("temporary test root");
    let root = temp.path();
    let input = root.join("larger-than-limit.bin");
    fs::write(&input, vec![0x5a; 65_537]).expect("write large sample");
    let box_dir = root.join("box");
    let encoded = encode(&input, &box_dir, &["--redundancy", "4:2"]);
    assert!(
        encoded.status.success(),
        "{}",
        String::from_utf8_lossy(&encoded.stderr)
    );
    for block in names(&box_dir) {
        let name = block.file_name().unwrap().to_string_lossy();
        if name.contains("-M-") || name.contains("-D-00000712-") {
            continue;
        }
        fs::remove_file(block).expect("remove shard to make data unrecoverable");
    }
    let output = root.join("must-not-exist.bin");
    let result = Command::new("sh")
        .arg("-c")
        .arg("ulimit -f 128; exec \"$1\" decode \"$2\" \"$3\"")
        .arg("sh")
        .arg(binary())
        .arg(&box_dir)
        .arg(&output)
        .output()
        .expect("run decode under a file-size limit");
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("exceeding parity capacity"));
    assert!(!output.exists());
    assert_eq!(
        fs::read_dir(root)
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(".tmp"))
            .count(),
        0
    );
}
