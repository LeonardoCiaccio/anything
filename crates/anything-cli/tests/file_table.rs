//! The helper that reads the file table of a drive on behalf of a program
//! that may not (Windows): this program, started a second time.
//!
//! Reading a file table takes the rights of an administrator. Without them
//! the test that needs them says so and passes, unless
//! `ANYTHING_REQUIRE_FILE_TABLE` is set, as it is where the tests are known
//! to run with those rights.
#![cfg(windows)]

use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;

use anything_core::ntfs::windows::{place_of, read_volume, read_volume_through_helper, HELPER_ARG};
use anything_core::ntfs::{NtfsError, Snapshot};

const PROGRAM: &str = env!("CARGO_BIN_EXE_anything-cli");
const PIPE: &str = "0123456789abcdef0123456789abcdef";

#[test]
fn the_helper_does_nothing_but_what_it_is_for() {
    // Anything that is not a drive letter and the name of a pipe: ended at
    // once, without a word.
    let refused: [&[&str]; 7] = [
        &[],
        &["C"],
        &["C:", PIPE],
        &["CD", PIPE],
        &["C", "0123456789abcdef"],
        &["C", r"..\..\pipe\0123456789abcdef0123456789"],
        &["C", PIPE, "more"],
    ];
    for arguments in refused {
        let output = Command::new(PROGRAM)
            .arg(HELPER_ARG)
            .args(arguments)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}");
        assert!(output.stderr.is_empty(), "{arguments:?}");
    }
    // A pipe that nobody made: nothing to hand anything to.
    let output = Command::new(PROGRAM)
        .args([HELPER_ARG, "C", PIPE])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert!(output.stdout.is_empty() && output.stderr.is_empty());
}

#[test]
fn the_helper_says_why_it_has_no_list() {
    // A drive that is none.
    let letter = ('D'..='Z')
        .rev()
        .find(|letter| !Path::new(&format!("{letter}:\\")).exists())
        .expect("a letter without a drive");
    let cancel = AtomicBool::new(false);
    match read_volume_through_helper(Path::new(PROGRAM), letter, false, &cancel) {
        Err(NtfsError::Unavailable(why)) => {
            assert!(why.contains(&format!("{letter}:")), "{why}")
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_program_that_is_no_helper_is_not_waited_for_forever() {
    // Started as the helper, a program that knows nothing of it ends
    // without connecting.
    let other = std::env::current_exe().unwrap();
    let cancel = AtomicBool::new(false);
    match read_volume_through_helper(&other, 'C', false, &cancel) {
        Err(NtfsError::Unavailable(why)) => assert!(why.contains("without a word"), "{why}"),
        other => panic!("{other:?}"),
    }
}

fn names(snapshot: &Snapshot, below: &[String]) -> Vec<String> {
    let folder = snapshot
        .find_dir(below.iter().map(String::as_str))
        .expect("the folder of the test");
    let mut names: Vec<String> = snapshot
        .children(folder)
        .map(|entry| format!("{} ({} bytes)", entry.name, entry.size))
        .collect();
    names.sort();
    names
}

#[test]
fn the_helper_hands_over_what_it_read() {
    let required =
        std::env::var_os("ANYTHING_REQUIRE_FILE_TABLE").is_some_and(|value| !value.is_empty());
    let dir = tempfile::tempdir().unwrap();
    for (name, size) in [
        ("first.txt", 5),
        ("second caf\u{e9}.bin", 70_000),
        ("third", 0),
    ] {
        std::fs::write(dir.path().join(name), vec![b'x'; size]).unwrap();
    }
    std::fs::create_dir(dir.path().join("a folder")).unwrap();
    let expected = [
        "a folder (0 bytes)",
        "first.txt (5 bytes)",
        "second caf\u{e9}.bin (70000 bytes)",
        "third (0 bytes)",
    ];

    let Some(place) = place_of(dir.path().to_str().unwrap()) else {
        assert!(!required, "the folder of the test is not on an NTFS drive");
        eprintln!("skipped: the folder of the test is not on an NTFS drive");
        return;
    };
    let cancel = AtomicBool::new(false);
    let direct = match read_volume(place.drive, &cancel) {
        Ok(snapshot) => snapshot,
        Err(e) => {
            assert!(!required, "the file table cannot be read: {e}");
            eprintln!("skipped: the file table cannot be read: {e}");
            return;
        }
    };
    assert_eq!(names(&direct, &place.below), expected);

    let handed_over =
        read_volume_through_helper(Path::new(PROGRAM), place.drive, false, &cancel).unwrap();
    assert_eq!(names(&handed_over, &place.below), expected);
    assert!(
        handed_over.len() > 1000,
        "a whole drive: {}",
        handed_over.len()
    );
}
