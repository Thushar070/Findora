use std::sync::mpsc;
use std::time::{Duration, Instant};
use notify::{Config, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

fn read_proc_limit(name: &str) -> String {
    std::fs::read_to_string(format!("/proc/sys/fs/inotify/{name}"))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|e| format!("err: {e}"))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!(
        "inotify limits: max_user_watches={}, max_user_instances={}, max_queued_events={}",
        read_proc_limit("max_user_watches"),
        read_proc_limit("max_user_instances"),
        read_proc_limit("max_queued_events"),
    );

    let tmp_dir = std::env::temp_dir().join("findora_exp_d");
    if tmp_dir.exists() {
        std::fs::remove_dir_all(&tmp_dir)?;
    }
    std::fs::create_dir_all(&tmp_dir)?;

    let (tx, rx) = mpsc::channel();
    let mut watcher = RecommendedWatcher::new(tx, Config::default())?;
    watcher.watch(&tmp_dir, RecursiveMode::Recursive)?;

    // 1. Directory creation (allow watch registration on new subdir to demonstrate race vs steady-state)
    let sub_dir = tmp_dir.join("sub");
    std::fs::create_dir(&sub_dir)?;
    std::thread::sleep(Duration::from_millis(50));

    // 2. File creation
    let file_a = sub_dir.join("alpha.txt");
    std::fs::write(&file_a, b"hello")?;

    // 3. File modification
    std::fs::write(&file_a, b"hello world updated")?;

    // 4. File rename
    let file_b = sub_dir.join("beta.txt");
    std::fs::rename(&file_a, &file_b)?;

    // 5. File deletion
    std::fs::remove_file(&file_b)?;

    std::thread::sleep(Duration::from_millis(150));

    let mut creates = 0usize;
    let mut modifies = 0usize;
    let mut renames = 0usize;
    let mut removes = 0usize;
    let mut other = 0usize;

    while let Ok(res) = rx.try_recv() {
        if let Ok(event) = res {
            match event.kind {
                EventKind::Create(_) => creates += 1,
                EventKind::Modify(notify::event::ModifyKind::Name(_)) => renames += 1,
                EventKind::Modify(_) => modifies += 1,
                EventKind::Remove(_) => removes += 1,
                _ => other += 1,
            }
        }
    }
    println!(
        "Basic lifecycle events observed: creates={creates}, modifies={modifies}, renames={renames}, removes={removes}, other={other}"
    );

    // 6. Burst test: 500 rapid file creations
    let t_burst = Instant::now();
    for i in 0..500 {
        std::fs::write(sub_dir.join(format!("burst_{i}.txt")), b"x")?;
    }
    std::thread::sleep(Duration::from_millis(300));
    let mut burst_events = 0usize;
    let mut rescan_events = 0usize;
    while let Ok(res) = rx.try_recv() {
        if let Ok(event) = res {
            burst_events += 1;
            if event.need_rescan() {
                rescan_events += 1;
            }
        }
    }
    println!(
        "Burst (500 files created in {:.2} ms): received {burst_events} events, rescan_flags={rescan_events}",
        t_burst.elapsed().as_secs_f64() * 1000.0
    );

    drop(watcher);
    std::fs::remove_dir_all(&tmp_dir)?;
    Ok(())
}
