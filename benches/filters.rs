use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use std::hint::black_box;
use tessbit::{Mode, filter};

fn compare(c: &mut Criterion, name: &str, input: &[u8], mode: Mode) {
    let mut group = c.benchmark_group(name);
    group.throughput(Throughput::Bytes(input.len() as u64));

    for mode in [Mode::Pass, mode] {
        group.bench_function(mode.name(), |b| {
            b.iter(|| {
                let mut output = Vec::new();
                let filtered = filter(mode, black_box(input), &mut output).unwrap();
                black_box((filtered, output))
            });
        });
    }

    group.finish();
}

fn filters(c: &mut Criterion) {
    let logs = "INFO connecting to worker\n".repeat(7) + "ERROR connection timed out\n";
    let logs = logs.repeat(4096);
    compare(c, "logs", logs.as_bytes(), Mode::Logs);

    let records: Vec<_> = (0..4096)
        .map(|id| format!(r#"{{ "id": {id}, "status": "ok", "message": "a b" }}"#))
        .collect();
    let json = format!("[\n{}\n]", records.join(",\n"));
    compare(c, "json", json.as_bytes(), Mode::Json);

    if std::env::var_os("TESSBIT_BENCH_LONG_LINE").is_some() {
        let line = "a".repeat(8 * 1024 * 1024);
        compare(c, "long_line_8mib", line.as_bytes(), Mode::Logs);
    }
}

criterion_group!(benches, filters);
criterion_main!(benches);
