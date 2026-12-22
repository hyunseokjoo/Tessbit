use std::{path::Path, process::Command};

pub fn write_script(path: &Path, body: &str) {
    let written = Command::new("/bin/sh")
        .args([
            "-c",
            r#"printf %s "$1" > "$2" && chmod 755 "$2""#,
            "sh",
            body,
        ])
        .arg(path)
        .status()
        .unwrap();
    assert!(written.success(), "{}: {written}", path.display());
}
