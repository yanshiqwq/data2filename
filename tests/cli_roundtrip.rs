use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::tempdir;

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_d2f")
}

fn call_paths(prefix: &[&str], paths: &[&Path], suffix: &[&str]) -> Output {
    let mut command = Command::new(binary());
    command.args(prefix);
    for path in paths {
        command.arg(path);
    }
    command.args(suffix);
    command.output().expect("run d2f CLI")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn copy_names_only(source: &Path, destination: &Path, omit: Option<&str>) -> Vec<String> {
    fs::create_dir(destination).expect("create name-only directory");
    let mut names = fs::read_dir(source)
        .expect("read source names")
        .map(|entry| {
            entry
                .expect("read source entry")
                .file_name()
                .into_string()
                .expect("ASCII name")
        })
        .collect::<Vec<_>>();
    names.sort();
    names.reverse();
    for name in &names {
        if omit == Some(name.as_str()) {
            continue;
        }
        fs::write(destination.join(name), []).expect("create empty file from name only");
    }
    names
}

fn randomish_bytes(length: usize) -> Vec<u8> {
    let mut state = 0x8f31_9a27_d45b_61c3_u64;
    let mut bytes = Vec::with_capacity(length);
    for _ in 0..length {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        bytes.push((state >> 24) as u8);
    }
    bytes
}

fn change_first_payload_character(name: &str) -> String {
    let (prefix, payload) = name.rsplit_once('-').expect("block has payload separator");
    let mut bytes = payload.as_bytes().to_vec();
    assert!(!bytes.is_empty());
    bytes[0] = if bytes[0] == b'A' { b'B' } else { b'A' };
    format!(
        "{prefix}-{}",
        String::from_utf8(bytes).expect("Base32 is ASCII")
    )
}

#[test]
fn actual_cli_roundtrips_names_and_rejects_incomplete_or_changed_sets() {
    let temp = tempdir().expect("temporary test root");
    let root = temp.path();
    let input = root.join("猫 name_under.score.bin");
    let original = randomish_bytes(92 * 101 + 17);
    fs::write(&input, &original).expect("write pseudorandom binary sample");
    let encoded = root.join("box");
    let dry_run = call_paths(&["encode"], &[&input, &encoded], &["--dry-run"]);
    assert!(dry_run.status.success(), "{}", stderr(&dry_run));
    assert!(!encoded.exists(), "dry-run must not create its output path");
    assert!(stdout(&dry_run).contains("103 zero-byte files"));

    let result = call_paths(&["encode"], &[&input, &encoded], &[]);
    assert!(result.status.success(), "{}", stderr(&result));
    let encoded_names = fs::read_dir(&encoded)
        .expect("read encoded directory")
        .map(|entry| {
            let entry = entry.expect("read encoded entry");
            assert_eq!(entry.metadata().expect("entry metadata").len(), 0);
            let name = entry.file_name().into_string().expect("ASCII encoded name");
            assert!(name.len() <= 200);
            name
        })
        .collect::<Vec<_>>();
    assert_eq!(encoded_names.len(), 103);

    let names_only = root.join("rehomed");
    let copied_names = copy_names_only(&encoded, &names_only, None);
    assert_eq!(copied_names.len(), 103);
    let inspected = call_paths(&["inspect"], &[&names_only], &[]);
    assert!(inspected.status.success(), "{}", stderr(&inspected));
    assert!(stdout(&inspected).contains("Data blocks: 102 present / 102 total"));
    assert!(stdout(&inspected).contains("Status: complete"));

    let restored = root.join("restored.multi.bin");
    let decoded = call_paths(&["decode"], &[&names_only, &restored], &[]);
    assert!(decoded.status.success(), "{}", stderr(&decoded));
    assert_eq!(fs::read(&restored).expect("read restored file"), original);

    let missing = root.join("missing");
    let first_data = copied_names
        .iter()
        .find(|name| name.contains("-D-"))
        .expect("sample has data blocks");
    copy_names_only(&encoded, &missing, Some(first_data));
    let missing_inspect = call_paths(&["inspect"], &[&missing], &[]);
    assert!(
        missing_inspect.status.success(),
        "{}",
        stderr(&missing_inspect)
    );
    assert!(stdout(&missing_inspect).contains("missing 1 of 102 data blocks"));
    let missing_output = root.join("missing-output.bin");
    let missing_decode = call_paths(&["decode"], &[&missing, &missing_output], &[]);
    assert!(!missing_decode.status.success());
    assert!(!missing_output.exists());

    let duplicate = root.join("duplicate");
    copy_names_only(&encoded, &duplicate, None);
    let duplicate_name = change_first_payload_character(first_data);
    fs::write(duplicate.join(duplicate_name), []).expect("create conflicting duplicate block");
    let duplicate_decode = call_paths(
        &["decode"],
        &[&duplicate, &root.join("duplicate-output.bin")],
        &[],
    );
    assert!(!duplicate_decode.status.success());
    assert!(stderr(&duplicate_decode).contains("duplicate"));

    let tampered = root.join("tampered");
    fs::create_dir(&tampered).expect("create tampered set");
    for name in &copied_names {
        if name == first_data {
            fs::write(tampered.join(change_first_payload_character(name)), [])
                .expect("write modified filename");
        } else {
            fs::write(tampered.join(name), []).expect("copy zero-byte filename");
        }
    }
    let tampered_output = root.join("tampered-output.bin");
    let tampered_decode = call_paths(&["decode"], &[&tampered, &tampered_output], &[]);
    assert!(!tampered_decode.status.success());
    assert!(stderr(&tampered_decode).contains("integrity"));
    assert!(!tampered_output.exists());

    let existing_output = root.join("existing-output.bin");
    fs::write(&existing_output, b"keep this").expect("create protected target");
    let overwrite = call_paths(&["decode"], &[&encoded, &existing_output], &[]);
    assert!(!overwrite.status.success());
    assert_eq!(
        fs::read(&existing_output).expect("read existing target"),
        b"keep this"
    );

    let other_input = root.join("other.bin");
    fs::write(&other_input, b"other data set").expect("write second data set");
    let other_box = root.join("other-box");
    let other_encode = call_paths(&["encode"], &[&other_input, &other_box], &[]);
    assert!(other_encode.status.success(), "{}", stderr(&other_encode));
    let mixed = root.join("mixed");
    copy_names_only(&encoded, &mixed, None);
    let other_metadata = fs::read_dir(&other_box)
        .expect("read second data set")
        .map(|entry| {
            entry
                .expect("read second entry")
                .file_name()
                .into_string()
                .expect("ASCII name")
        })
        .find(|name| name.contains("-M-"))
        .expect("second set has metadata");
    fs::write(mixed.join(other_metadata), []).expect("mix in another data set");
    let mixed_decode = call_paths(&["decode"], &[&mixed, &root.join("mixed-output.bin")], &[]);
    assert!(!mixed_decode.status.success());
    assert!(stderr(&mixed_decode).contains("mixes data sets"));
}

#[test]
fn actual_cli_handles_empty_and_chunk_boundary_inputs() {
    let temp = tempdir().expect("temporary test root");
    let root = temp.path();
    for length in [0, 1, 91, 92, 93, 184, 185] {
        let input = root.join(format!("edge_{length}.multi.part.bin"));
        let bytes = randomish_bytes(length);
        fs::write(&input, &bytes).expect("write edge sample");
        let encoded = root.join(format!("box_{length}"));
        let encode = call_paths(&["encode"], &[&input, &encoded], &[]);
        assert!(encode.status.success(), "{}", stderr(&encode));
        if length == 92 {
            let names = fs::read_dir(&encoded)
                .expect("read one-full-block box")
                .map(|entry| {
                    entry
                        .expect("read full-block entry")
                        .file_name()
                        .into_string()
                        .expect("ASCII filename")
                })
                .collect::<Vec<_>>();
            assert!(names.iter().any(|name| name.len() == 200));
        }
        let output = root.join(format!("restored_{length}.bin"));
        let decode = call_paths(&["decode"], &[&encoded, &output], &[]);
        assert!(decode.status.success(), "{}", stderr(&decode));
        assert_eq!(fs::read(output).expect("read boundary output"), bytes);
    }
}

#[cfg(not(feature = "compression"))]
#[test]
fn optional_compression_is_explicitly_unsupported_without_its_feature() {
    let temp = tempdir().expect("temporary test root");
    let input = temp.path().join("sample.bin");
    fs::write(&input, b"sample").expect("write sample");
    let output = temp.path().join("box");
    let result = call_paths(&["encode"], &[&input, &output], &["--compress"]);
    assert!(!result.status.success());
    assert!(stderr(&result).contains("unavailable"));
    assert!(!output.exists());
}

#[cfg(not(feature = "parity"))]
#[test]
fn optional_parity_is_explicitly_unsupported_without_its_feature() {
    let temp = tempdir().expect("temporary test root");
    let input = temp.path().join("sample.bin");
    fs::write(&input, b"sample").expect("write sample");
    let output = temp.path().join("box");
    let result = call_paths(&["encode"], &[&input, &output], &["--redundancy", "4:2"]);
    assert!(!result.status.success());
    assert!(stderr(&result).contains("unavailable"));
    assert!(!output.exists());
}

#[cfg(unix)]
#[test]
fn input_directory_symlink_with_trailing_separator_is_rejected() {
    use std::os::unix::fs::symlink;

    let temp = tempdir().expect("temporary test root");
    let target = temp.path().join("target");
    let alias = temp.path().join("alias");
    fs::create_dir(&target).expect("create target directory");
    symlink(&target, &alias).expect("create directory symlink");
    let trailing = PathBuf::from(format!("{}/", alias.display()));
    let result = call_paths(&["inspect"], &[&trailing], &[]);
    assert!(!result.status.success());
    assert!(stderr(&result).contains("not a real directory"));
}
