//! Migration files are numbered at merge time; this catches a duplicate or gap before review.
use std::{fs, path::Path};

#[test]
fn migrations_are_numbered_once_contiguously_and_registered_in_order() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/store");
    let mut files: Vec<(u32, String)> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".sql"))
        .map(|name| {
            let number = name
                .split_once('_')
                .and_then(|(prefix, _)| prefix.parse().ok())
                .unwrap_or_else(|| panic!("{name} must start with NNN_"));
            (number, name)
        })
        .collect();
    files.sort();
    for pair in files.windows(2) {
        assert_ne!(
            pair[0].0, pair[1].0,
            "{} and {} share a migration number; renumber after develop's latest",
            pair[0].1, pair[1].1
        );
    }
    let store = fs::read_to_string(dir.with_extension("rs")).unwrap();
    let mut registered = store.match_indices("include_str!(\"store/");
    for (index, (number, name)) in files.iter().enumerate() {
        let expected = index as u32 + 1;
        assert_eq!(
            *number, expected,
            "{name}: expected migration {expected:03}"
        );
        let sql = fs::read_to_string(dir.join(name)).unwrap();
        assert!(
            sql.trim_end()
                .ends_with(&format!("PRAGMA user_version = {number};")),
            "{name} must end by setting user_version to {number}"
        );
        let (at, _) = registered
            .next()
            .unwrap_or_else(|| panic!("{name} is not in MIGRATIONS"));
        assert!(
            store[at..].starts_with(&format!("include_str!(\"store/{name}\")")),
            "MIGRATIONS entry {expected} is not {name}"
        );
    }
    assert!(
        registered.next().is_none(),
        "MIGRATIONS names a missing file"
    );
}
