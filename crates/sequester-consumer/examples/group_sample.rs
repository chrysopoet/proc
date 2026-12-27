//! macOS worker counters with two synchronized rounds.
use sequester::{timeline::Group, Program, Start};
use sequester_process::System;
use std::{
    fs,
    time::{Duration, Instant},
};

const WORKER: &str = r#"
import mmap, pathlib, sys, time
index, mode = sys.argv[1:]
with open("data", "rb") as f:
    for phase in ["0", "1"]:
        if mode != "stagger" or phase == index:
            with mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_COPY) as data:
                for i in range(0, len(data), 4096):
                    if mode == "dirty" and index == "1":
                        data[i] = 8
                    else:
                        assert data[i] == 7
                pathlib.Path(index+phase).touch()
                while not pathlib.Path("go"+phase).exists():
                    time.sleep(.002)
        else:
            pathlib.Path(index+phase).touch()
            while not pathlib.Path("go"+phase).exists():
                time.sleep(.002)
"#;

fn main() {
    let mode = std::env::args().nth(1).unwrap();
    assert!(matches!(mode.as_str(), "shared" | "dirty" | "stagger"));
    let dir = std::env::temp_dir().join(format!("sequester-group-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let data = dir.join("data");
    fs::write(&data, vec![7; 16 << 20]).unwrap();
    let start = Instant::now();
    let system = System::default();
    let mut workers = ["0", "1"].map(|index| {
        system
            .start(
                &Start::new("python3")
                    .args(["-I", "-c", WORKER, index, mode.as_str()])
                    .dir(&dir),
            )
            .unwrap()
    });
    let mut rss = 0;
    let mut charged = 0;
    for phase in ["0", "1"] {
        for index in ["0", "1"] {
            while !dir.join(format!("{index}{phase}")).exists() {
                assert!(start.elapsed() < Duration::from_secs(8));
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        let readings = workers.each_mut().map(|worker| worker.memory().unwrap());
        let group = Group::sample(start.elapsed(), &readings, None).unwrap();
        rss = rss.max(group.resident);
        charged = charged.max(group.footprint.expect("requires macOS"));
        assert!(group.shared.is_none());
        fs::write(dir.join(format!("go{phase}")), []).unwrap();
    }
    for worker in &mut workers {
        worker.stop().unwrap();
    }
    assert!(fs::read(data).unwrap().iter().all(|&b| b == 7));
    println!(r#"{{"rss":{rss},"footprint":{charged}}}"#);
}
