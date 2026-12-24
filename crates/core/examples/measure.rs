//! In-process latency. Run with cargo run -p locker-core --release --example measure
use std::{collections::BTreeMap, fmt::Write, hint::black_box, time::Instant};

use locker_core::{
    Project,
    changes::{self, Resolution, Snapshot},
};

fn sample(n: usize, run: impl Fn()) -> (f64, f64) {
    for _ in 0..20 {
        run();
    }
    let mut durations: Vec<_> = (0..n)
        .map(|_| {
            let start = Instant::now();
            run();
            start.elapsed().as_secs_f64() * 1e6
        })
        .collect();
    durations.sort_by(f64::total_cmp);
    (durations[n / 2], durations[n * 95 / 100])
}

fn main() {
    println!("In memory, microseconds. Compare includes assembling two image maps.");
    println!("services  samples    parse+plan p50       p95    no-op p50       p95");
    for count in [1, 10, 100, 1000] {
        let mut input = String::new();
        for i in 0..count {
            writeln!(
                input,
                "[worker-{i}]\nimage='nginx:alpine'\nports=['{0}:{0}']\nenv={{MODE='test'}}",
                8000 + i
            )
            .unwrap();
            if i != 0 {
                writeln!(input, "after=['worker-{}']", (i - 1) / 2).unwrap();
            }
        }
        let samples = (100_000 / count).clamp(100, 10_000);
        let (p50, p95) = sample(samples, || {
            let project = Project::parse("bench", black_box(&input)).unwrap();
            black_box(project.plan());
        });
        let old = Project::parse("bench", &input).unwrap();
        let new = Project::parse("bench", &input).unwrap();
        let images: BTreeMap<_, _> = old
            .services()
            .keys()
            .map(|name| (name.clone(), Resolution::Known("a".repeat(64))))
            .collect();
        let files = BTreeMap::new();
        let (c50, c95) = sample(samples, || {
            let before = Snapshot {
                project: &old,
                files: &files,
                images: images.clone(),
            };
            let after = Snapshot {
                project: &new,
                files: &files,
                images: images.clone(),
            };
            black_box(changes::plan(Some(before), after, &BTreeMap::new()).unwrap());
        });
        println!("{count:8} {samples:8} {p50:17.1} {p95:9.1} {c50:12.1} {c95:9.1}");
    }
}
