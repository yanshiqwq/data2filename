use d2f::encode_file;
use std::fs;
use tempfile::tempdir;

#[test]
fn d2f2_fixed_vector_matches_format_document() {
    let temp = tempdir().expect("temporary test directory");
    let input = temp.path().join("cat.png");
    let output = temp.path().join("encoded");
    fs::write(&input, [0x00, 0x01, 0x02, 0x03]).expect("write fixed input");

    let summary = encode_file(&input, &output, false).expect("encode fixed vector");
    assert_eq!(summary.original_bytes, 4);
    assert_eq!(summary.file_count, 2);
    assert_eq!(summary.dataset_id, "HTUXBSNOSWZSWF44NW2QKXO6T4");

    let mut names = fs::read_dir(&output)
        .expect("read encoded output")
        .map(|entry| {
            let entry = entry.expect("read directory entry");
            assert_eq!(entry.metadata().expect("file metadata").len(), 0);
            entry.file_name().into_string().expect("ASCII filename")
        })
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(
        names,
        [
            "D2F2-HTUXBSNOSWZSWF44NW2QKXO6T4-D-00000000-00000001-AAAQEAY",
            "D2F2-HTUXBSNOSWZSWF44NW2QKXO6T4-M-00000000-00000001-IQZEMTICAAAAABAAAAAAAAAAAAAQAAAAAAAAAAAHAAAAB4YPLKZI7YCHSBADP533NWSP5IPCOJA4LUJSMOGYX3OOTVAESTZSMNQXILTQNZTQ",
        ]
    );
}
