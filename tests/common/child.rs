use std::{
    io::Read,
    process::{Child, Output},
};

pub fn exact(module: &str, name: &str) -> String {
    match module.split_once("::") {
        Some((_, path)) => format!("{path}::{name}"),
        None => name.to_owned(),
    }
}

pub fn assert_ran_one(out: &Output) {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut lines = stdout.lines();
    assert!(
        out.status.success()
            && lines.any(|line| line == "running 1 test")
            && lines.any(|line| line.starts_with("test result: ok. 1 passed;")),
        "child did not run exactly one passing test: {:?}\n{stdout}{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    print!("{stdout}");
}

#[allow(dead_code)]
pub fn assert_child_ran_one(child: &mut Child) {
    let mut stdout = Vec::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut stdout)
        .unwrap();
    let status = child.wait().unwrap();
    assert_ran_one(&Output {
        status,
        stdout,
        stderr: Vec::new(),
    });
}
