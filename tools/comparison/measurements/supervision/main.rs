//! One trial per fresh Linux guest. `poet-eval` owns the repetitions.
use poet_proc::{wait_ready, Program, Readiness, Start, TreeMemory};
use poet_proc_process::System;
use process_wrap::std::{CommandWrap, ProcessGroup};
use serde_json::{json, Value};
use std::process::Command;
use std::time::{Duration, Instant};
use std::{env, fs, thread};

const POLL: Duration = Duration::from_millis(5);
const LIMIT: Duration = Duration::from_secs(3);

fn reading(name: &str, value: f64, unit: &str) -> Value {
    json!({"name":name, "kind":"number", "value":value, "unit":unit})
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let me = env::current_exe()?;
    let mode = env::args().nth(1).ok_or("missing comparator")?;
    if mode == "worker" {
        let data = vec![3u8; 24 << 20];
        fs::write("ready", std::process::id().to_string())?;
        thread::sleep(Duration::from_secs(1));
        std::hint::black_box(data);
        return Ok(());
    }
    if mode == "service" {
        let data = vec![5u8; 8 << 20];
        assert!(Command::new(me).arg("worker").status()?.success());
        std::hint::black_box(data);
        return Ok(());
    }

    let dir = tempfile::tempdir()?;
    env::set_current_dir(dir.path())?;
    let ready = || fs::read_to_string("ready").ok()?.parse::<u32>().ok();
    let mut obs = Vec::new();
    let began = Instant::now();
    match mode.as_str() {
        "poet-proc" => {
            let mut service = System::default().start(&Start::new(me).arg("service"))?;
            let state = wait_ready(
                &mut *service,
                &mut |_| ready().is_some(),
                began,
                LIMIT,
                POLL,
                &|| false,
            )?;
            let Readiness::Ready { after } = state else {
                panic!("service failed readiness")
            };
            obs.push(reading("ready_ms", after.as_secs_f64() * 1000., "ms"));
            let (stopped, peak) = service.stop_with_memory()?;
            let Some(TreeMemory::Cgroup(charge)) = peak else {
                panic!("requires delegated cgroup v2")
            };
            let sum = stopped.group_peak_memory.ok_or("missing RSS sum")?;
            assert!(charge >= 30 << 20 && sum >= 30 << 20 && stopped.group_unread == 0);
            obs.push(reading("charge", charge as f64, "bytes"));
            obs.push(reading("sum", sum as f64, "bytes"));
            obs.push(reading(
                "sum_minus_charge_mib",
                (sum as f64 - charge as f64) / 1048576.,
                "MiB",
            ));
        }
        "process-wrap" => {
            let mut service = CommandWrap::with_new(me, |cmd| {
                cmd.arg("service");
            })
            .wrap(ProcessGroup::leader())
            .spawn()?;
            while ready().is_none() {
                assert!(service.try_wait()?.is_none() && began.elapsed() < LIMIT);
                thread::sleep(POLL);
            }
            obs.push(reading(
                "ready_ms",
                began.elapsed().as_secs_f64() * 1000.,
                "ms",
            ));
            service.kill()?;
            service.wait()?;
        }
        "systemd" => {
            let mut runner = Command::new("systemd-run")
                .args([
                    "--wait",
                    "--unit=comparison",
                    "--same-dir",
                    "-p",
                    "MemoryAccounting=yes",
                ])
                .arg(me)
                .arg("service")
                .spawn()?;
            while ready().is_none() {
                assert!(runner.try_wait()?.is_none() && began.elapsed() < LIMIT);
                thread::sleep(POLL);
            }
            obs.push(reading(
                "ready_ms",
                began.elapsed().as_secs_f64() * 1000.,
                "ms",
            ));
            // Read while the service is alive. Its transient cgroup disappears on exit.
            let peak =
                fs::read_to_string("/sys/fs/cgroup/system.slice/comparison.service/memory.peak")?
                    .trim()
                    .parse::<u64>()?;
            assert!(peak >= 30 << 20 && runner.wait()?.success());
            obs.push(reading("charge_at_ready", peak as f64, "bytes"));
        }
        "hyperfine" => {
            let output = Command::new(me.with_file_name("hyperfine"))
                .args([
                    "--runs",
                    "1",
                    "--shell=none",
                    "--metrics",
                    "memory_peak_resident",
                    "--export-json",
                    "summary.json",
                ])
                .arg(format!("{} service", me.display()))
                .output()?;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let result: Value = serde_json::from_slice(&fs::read("summary.json")?)?;
            let rss = &result["results"][0]["summary"]["memory_peak_resident"];
            assert_eq!(rss["unit"], "byte");
            let bytes = rss["median"].as_f64().ok_or("missing peak RSS")?;
            assert!(bytes > 0.);
            obs.push(reading("hyperfine_rss", bytes, "bytes"));
        }
        _ => panic!("unknown comparison"),
    }
    let worker = format!("/proc/{}", ready().ok_or("missing worker PID")?);
    for _ in 0..100 {
        if !std::path::Path::new(&worker).exists() {
            break;
        }
        thread::sleep(POLL);
    }
    assert!(!std::path::Path::new(&worker).exists(), "worker survived");
    obs.push(json!({"name":"worker_gone","kind":"flag","value":true}));
    println!(
        "{}",
        json!({"measurement":"poet-proc-supervision","observations":obs})
    );
    Ok(())
}
